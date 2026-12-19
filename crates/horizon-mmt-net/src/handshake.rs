//! NeoForge 1.21.1 / FML / Fabric login & configuration custom-payload
//! handshake state machine.
//!
//! Vanilla-era flow mirrored here (1.20.2+ configuration phase, carried into
//! 1.21.1):
//! `Handshake -> Login (login custom queries) -> Configuration
//! (common and Minecraft registrations, NeoForge network queries,
//! fml:handshake for legacy FML) -> Play`.
//! Channel negotiation itself is delegated to
//! `horizon_protocol::payload_negotiation` (`Negotiation`/`Manifest`), so a
//! Horizon peer and a modded peer freeze the same accepted entry set.
//! `PacketDistributor`-style routing is modelled by [`DistributorTarget`]:
//! a payload may only be routed on a channel registered for that direction.

use std::collections::BTreeMap;

use horizon_protocol::State;
use horizon_protocol::adapter::ServerVersion;
use horizon_protocol::adapter::Session;
use horizon_protocol::buf::{Reader, Writer};
use horizon_protocol::payload_negotiation::{
    Control, Flow, Manifest, Negotiation, Phase, RegistrationPhase,
};
use serde::{Serialize, Deserialize};



/// Legacy Forge channel-list channel (`c:register`).
pub const CHANNEL_REGISTER_C: &str = "c:register";
/// Vanilla/Fabric channel-list channel.
pub const CHANNEL_REGISTER_MINECRAFT: &str = "minecraft:register";
/// NeoForge channel-list channel.
pub const CHANNEL_REGISTER_NEOFORGE: &str = "neoforge:register";
/// Legacy FML handshake channel (login phase).
pub const CHANNEL_FML_HANDSHAKE: &str = "fml:handshake";
/// Fabric registry sync channel (configuration phase).
pub const CHANNEL_FABRIC_REGISTRY_SYNC: &str = "fabric:registry/sync/direct";

/// Mod loader whose login handshake this client speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModLoader {
    NeoForge121,
    Fabric,
    /// 1.20-era FML (`fml:handshake` login queries, `neoforge:register` absent).
    FmlLegacy,
}

/// Handshake progression, mirroring `horizon_protocol::State` boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum HandshakePhase {
    /// Before the login custom-query exchange.
    Init,
    /// `State::Login`: `fml:handshake` / custom queries in flight.
    Login,
    /// `State::Configuration`: channel lists + payload negotiation.
    Configuration,
    /// `State::Play`: frozen; distributor routing allowed.
    Play,
}

impl HandshakePhase {
    pub fn protocol_state(self) -> State {
        match self {
            Self::Init => State::Handshake,
            Self::Login => State::Login,
            Self::Configuration => State::Configuration,
            Self::Play => State::Play,
        }
    }
}

/// One registered custom-payload channel (a `PayloadRegistrar` entry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelRegistration {
    pub channel: String,
    pub phase: Phase,
    pub flow: Flow,
    pub version: String,
    pub optional: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandshakeError {
    WrongPhase { expected: HandshakePhase, actual: HandshakePhase },
    DuplicateChannel { channel: String },
    InvalidChannel { channel: String },
    UnknownChannel { channel: String },
    DirectionMismatch { channel: String },
    Codec(String),
    Negotiation(String),
}

impl std::fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WrongPhase { expected, actual } => {
                write!(f, "handshake phase: wanted {expected:?}, in {actual:?}")
            }
            Self::DuplicateChannel { channel } => write!(f, "duplicate channel {channel}"),
            Self::InvalidChannel { channel } => write!(f, "invalid channel id {channel}"),
            Self::UnknownChannel { channel } => write!(f, "unregistered channel {channel}"),
            Self::DirectionMismatch { channel } => {
                write!(f, "channel {channel} not registered for this direction")
            }
            Self::Codec(m) => write!(f, "handshake codec: {m}"),
            Self::Negotiation(m) => write!(f, "negotiation: {m}"),
        }
    }
}
impl std::error::Error for HandshakeError {}

/// `PacketDistributor` analogue: where a payload is sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DistributorTarget {
    AllPlayers,
    TrackingPlayers(i32),
    Player(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectedPacket {
    pub target: DistributorTarget,
    pub channel: String,
    pub payload: Vec<u8>,
}

/// NeoForge MinecraftRegisterPayload terminates every identifier, including the last.
pub fn encode_channel_register(channels: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    for c in channels {
        out.extend_from_slice(c.as_bytes());
        out.push(0);
    }
    out
}

fn read_count(reader: &mut Reader<'_>) -> Result<usize, HandshakeError> {
    let count = reader.varint().map_err(|e| HandshakeError::Codec(e.to_string()))?;
    usize::try_from(count).ok().filter(|n| *n <= reader.remaining())
        .ok_or_else(|| HandshakeError::Codec("invalid list size".into()))
}

fn common_register(channels: &[String]) -> Vec<u8> {
    let mut writer = Writer::new();
    writer.varint(1);
    writer.string("play");
    writer.varint(i32::try_from(channels.len()).expect("bounded channel registry"));
    for channel in channels {
        writer.string(channel);
    }
    writer.data
}

fn common_channels(bytes: &[u8]) -> Result<Vec<String>, HandshakeError> {
    let mut reader = Reader::new(bytes);
    let version = reader.varint().map_err(|e| HandshakeError::Codec(e.to_string()))?;
    let protocol = reader.string(32767).map_err(|e| HandshakeError::Codec(e.to_string()))?;
    if version != 1 || protocol != "play" {
        return Err(HandshakeError::Codec("unsupported common registration".into()));
    }
    let count = read_count(&mut reader)?;
    let mut channels = Vec::new();
    for _ in 0..count {
        let id = reader.string(32767).map_err(|e| HandshakeError::Codec(e.to_string()))?;
        if !valid_channel_id(&id) {
            return Err(HandshakeError::InvalidChannel { channel: id });
        }
        channels.push(id);
    }
    if reader.remaining() != 0 {
        return Err(HandshakeError::Codec("trailing common registration bytes".into()));
    }
    Ok(channels)
}

/// Decode a channel-list payload; empty payload yields no channels.
pub fn decode_channel_register(bytes: &[u8]) -> Result<Vec<String>, HandshakeError> {
    // NeoForge parses each field separately as a ResourceLocation. Invalid
    // fields are skipped without discarding valid neighbors.
    let mut seen = std::collections::HashSet::new();
    let mut ids = Vec::new();
    for field in bytes.split(|b| *b == 0).filter(|field| !field.is_empty()) {
        let Ok(text) = std::str::from_utf8(field) else { continue };
        let (namespace, path) = text.split_once(':').unwrap_or(("", text));
        let namespace = if namespace.is_empty() { "minecraft" } else { namespace };
        let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.');
        if namespace.bytes().all(allowed) && path.bytes().all(|b| allowed(b) || b == b'/') {
            let id = format!("{namespace}:{path}");
            if seen.insert(id.clone()) {
                ids.push(id);
            }
        }
    }
    Ok(ids)
}

fn valid_channel_id(id: &str) -> bool {
    id.split_once(':')
        .is_some_and(|(ns, path)| !ns.is_empty() && !path.is_empty())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.' | '/' | ':'))
}

/// Multi-era modded negotiation state machine for one connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModdedHandshake {
    pub(crate) builtin: Vec<String>,
    pub loader: ModLoader,
    pub server_version: ServerVersion,
    pub phase: HandshakePhase,
    channels: BTreeMap<(String, Phase), ChannelRegistration>,
    /// Channels the peer announced on a `*:register` payload.
    peer_channels: Vec<String>,
    adhoc: Vec<String>,
    common_play: Vec<String>,
    login_queries: Vec<String>,
    /// Deterministic event log, encoded by [`Self::encode_transcript`].
    transcript: Vec<String>,
}

impl ModdedHandshake {
    pub fn new(loader: ModLoader, server_version: ServerVersion) -> Self {
        let mut handshake = Self {
            loader,
            server_version,
            phase: HandshakePhase::Init,
            builtin: Vec::new(),
            channels: BTreeMap::new(),
            peer_channels: Vec::new(),
            adhoc: Vec::new(),
            common_play: Vec::new(),
            login_queries: Vec::new(),
            transcript: Vec::new(),
        };
        if loader == ModLoader::Fabric && server_version == ServerVersion::V1_21_1 {
            handshake.register_channel(CHANNEL_FABRIC_REGISTRY_SYNC, Phase::Configuration, Flow::ToClient, "1", true)
                .expect("valid built-in Fabric configuration channel");
        }
        handshake
    }

    /// The version-aware session this handshake rides on, if the caller wants
    /// packet-id translation alongside channel negotiation.
    pub fn session(&self) -> Session {
        Session::new(self.server_version)
    }

    pub fn channels(&self) -> impl Iterator<Item = &ChannelRegistration> {
        self.channels.values()
    }

    pub fn peer_channels(&self) -> &[String] {
        &self.peer_channels
    }

    pub fn transcript(&self) -> &[String] {
        &self.transcript
    }

    /// `PayloadRegistrar` registration: declare one channel.
    pub fn register_channel(
        &mut self,
        channel: &str,
        phase: Phase,
        flow: Flow,
        version: &str,
        optional: bool,
    ) -> Result<(), HandshakeError> {
        if !valid_channel_id(channel) {
            return Err(HandshakeError::InvalidChannel {
                channel: channel.to_string(),
            });
        }
        if self.phase == HandshakePhase::Play {
            return Err(HandshakeError::WrongPhase {
                expected: HandshakePhase::Configuration,
                actual: self.phase,
            });
        }
        let key = (channel.to_string(), phase);
        if self.channels.contains_key(&key) {
            return Err(HandshakeError::DuplicateChannel {
                channel: channel.to_string(),
            });
        }
        self.channels.insert(
            key,
            ChannelRegistration {
                channel: channel.to_string(),
                phase,
                flow,
                version: version.to_string(),
                optional,
            },
        );
        self.transcript
            .push(format!("register {channel} {phase:?} {flow:?} v={version} optional={optional}"));
        Ok(())
    }

    fn expect(&self, expected: HandshakePhase) -> Result<(), HandshakeError> {
        if self.phase != expected {
            Err(HandshakeError::WrongPhase {
                expected,
                actual: self.phase,
            })
        } else {
            Ok(())
        }
    }

    /// Handshake intent received: enter login.
    pub fn begin_login(&mut self) -> Result<(), HandshakeError> {
        self.expect(HandshakePhase::Init)?;
        self.phase = HandshakePhase::Login;
        self.transcript.push("login-begin".to_string());
        Ok(())
    }

    /// A login-phase custom query arrived (`fml:handshake` on legacy FML,
    /// loader-specific ids on NeoForge/Fabric).
    pub fn on_login_custom_query(&mut self, channel: &str) -> Result<(), HandshakeError> {
        self.expect(HandshakePhase::Login)?;
        self.login_queries.push(channel.to_string());
        self.transcript.push(format!("login-query {channel}"));
        Ok(())
    }

    /// Login finished: enter configuration, where channel lists flow.
    pub fn begin_configuration(&mut self) -> Result<(), HandshakeError> {
        self.expect(HandshakePhase::Login)?;
        self.phase = HandshakePhase::Configuration;
        self.transcript.push("configuration-begin".to_string());
        Ok(())
    }

    /// Reply to the common networking exchange using the local, optional clientbound play set.
    pub fn configuration_reply(&mut self, channel: &str, bytes: &[u8]) -> Result<Vec<u8>, HandshakeError> {
        self.expect(HandshakePhase::Configuration)?;
        if channel == CHANNEL_REGISTER_NEOFORGE {
            // The server sends an empty ModdedNetworkQueryPayload map, not a channel list.
            if bytes != [0] {
                return Err(HandshakeError::Codec("expected empty NeoForge query".into()));
            }
            let mut writer = Writer::new();
            writer.varint(2);
            for (ordinal, phase) in [(1, Phase::Play), (4, Phase::Configuration)] {
                let entries: Vec<_> = self.channels().filter(|c| c.phase == phase).collect();
                writer.varint(ordinal);
                writer.varint(i32::try_from(entries.len()).expect("bounded registry"));
                for entry in entries {
                    writer.string(&entry.channel);
                    writer.string(&entry.version);
                    writer.bool(entry.flow != Flow::Bidirectional);
                    match entry.flow {
                        Flow::ToClient => writer.varint(1),
                        Flow::ToServer => writer.varint(0),
                        Flow::Bidirectional => {}
                    }
                    writer.bool(entry.optional);
                }
            }
            self.transcript.push("neoforge-query".into());
            return Ok(writer.data);
        }
        if channel == "c:version" {
            let mut reader = Reader::new(bytes);
            let mut compatible = false;
            for _ in 0..read_count(&mut reader)? {
                compatible |= reader.varint().map_err(|e| HandshakeError::Codec(e.to_string()))? == 1;
            }
            if !compatible || reader.remaining() != 0 {
                return Err(HandshakeError::Codec("incompatible common version".into()));
            }
            self.transcript.push("common-version 1".into());
            return Ok(vec![1, 1]);
        }
        self.on_register_payload(channel, bytes)?;
        let local: Vec<_> = self.channels().filter(|entry| channel != CHANNEL_REGISTER_C
            || (entry.optional && entry.phase == Phase::Play && entry.flow != Flow::ToServer))
            .map(|entry| entry.channel.clone()).collect();
        Ok(if channel == CHANNEL_REGISTER_C {
            common_register(&local)
        } else {
            encode_channel_register(&local)
        })
    }

    fn refresh_peer_channels(&mut self) {
        let mut seen = std::collections::HashSet::new();
        self.peer_channels = self.adhoc.iter().chain(&self.common_play)
            .filter(|id| seen.insert(*id)).cloned().collect();
    }

    pub fn unregister_adhoc(&mut self, bytes: &[u8]) -> Result<(), HandshakeError> {
        let removed: std::collections::HashSet<_> = decode_channel_register(bytes)?.into_iter().collect();
        self.adhoc.retain(|id| !removed.contains(id));
        self.refresh_peer_channels();
        Ok(())
    }

    /// Decode the format selected by the channel before committing any peer state.
    pub fn on_register_payload(&mut self, list_channel: &str, bytes: &[u8]) -> Result<Vec<String>, HandshakeError> {
        self.expect(HandshakePhase::Configuration)?;
        if !matches!(
            list_channel,
            CHANNEL_REGISTER_C | CHANNEL_REGISTER_MINECRAFT
        ) {
            return Err(HandshakeError::InvalidChannel {
                channel: list_channel.to_string(),
            });
        }
        let channels = if list_channel == CHANNEL_REGISTER_C {
            common_channels(bytes)?
        } else {
            decode_channel_register(bytes)?
        };
        // NetworkRegistry replaces common channels per protocol, independently of ad hoc registrations.
        if list_channel == CHANNEL_REGISTER_C {
            self.common_play.clone_from(&channels);
        } else {
            self.adhoc.extend(channels.iter().cloned());
            let mut seen = std::collections::HashSet::new();
            self.adhoc.retain(|id| seen.insert(id.clone()));
        }
        self.refresh_peer_channels();
        self.transcript
            .push(format!("register-payload {list_channel} {}", channels.join(",")));
        Ok(channels)
    }

    /// Build the `horizon_protocol` negotiation manifest from local channels.
    pub fn manifest(&self) -> Result<Manifest, HandshakeError> {
        let mut b = Manifest::builder();
        for reg in self.channels.values() {
            let phase = match reg.phase {
                Phase::Configuration => RegistrationPhase::Configuration,
                Phase::Play => RegistrationPhase::Play,
            };
            b.register(phase, &reg.channel, reg.flow, &reg.version, reg.optional)
                .map_err(|e| HandshakeError::Negotiation(e.to_string()))?;
        }
        b.finish().map_err(|e| HandshakeError::Negotiation(e.to_string()))
    }

    /// Drive one `payload_negotiation` control exchange.
    pub fn negotiate(
        &mut self,
        negotiation: &mut Negotiation,
        control: Control,
    ) -> Result<Option<Control>, HandshakeError> {
        self.expect(HandshakePhase::Configuration)?;
        negotiation
            .receive(control)
            .map_err(|e| HandshakeError::Negotiation(e.to_string()))
    }

    /// Finish configuration: freeze channels and enter play.
    pub fn finish_configuration(&mut self, negotiation: &mut Negotiation) -> Result<Vec<String>, HandshakeError> {
        self.expect(HandshakePhase::Configuration)?;
        negotiation
            .finish_without_offer()
            .map_err(|e| HandshakeError::Negotiation(e.to_string()))?;
        let accepted: Vec<String> = negotiation
            .accepted()
            .map(|entries| entries.iter().map(|e| e.id().to_string()).collect())
            .unwrap_or_default();
        self.phase = HandshakePhase::Play;
        self.transcript
            .push(format!("configuration-finish accepted={}", accepted.join(",")));
        Ok(accepted)
    }

    /// `PacketDistributor` routing: only channels registered for the
    /// direction of travel may carry play payloads.
    pub fn route(
        &self,
        target: &DistributorTarget,
        channel: &str,
        payload: Vec<u8>,
        to_client: bool,
    ) -> Result<DirectedPacket, HandshakeError> {
        self.expect(HandshakePhase::Play)?;
        let phase = Phase::Play;
        let reg = self
            .channels
            .get(&(channel.to_string(), phase))
            .ok_or_else(|| HandshakeError::UnknownChannel {
                channel: channel.to_string(),
            })?;
        let allowed = matches!(
            (to_client, reg.flow),
            (true, Flow::ToClient | Flow::Bidirectional)
                | (false, Flow::ToServer | Flow::Bidirectional)
        );
        if !allowed {
            return Err(HandshakeError::DirectionMismatch {
                channel: channel.to_string(),
            });
        }
        Ok(DirectedPacket {
            target: target.clone(),
            channel: channel.to_string(),
            payload,
        })
    }

    /// Deterministic transcript encoding: VarInt event count, then each
    /// event as a length-prefixed string. `decode_transcript` inverts it.
    pub fn encode_transcript(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.varint(self.transcript.len() as i32);
        for e in &self.transcript {
            w.string(e);
        }
        w.data
    }

    pub fn decode_transcript(bytes: &[u8]) -> Result<Vec<String>, HandshakeError> {
        let mut r = Reader::new(bytes);
        let count = r.varint().map_err(|e| HandshakeError::Codec(e.to_string()))?;
        if count < 0 {
            return Err(HandshakeError::Codec("negative event count".to_string()));
        }
        let mut out = Vec::with_capacity(count as usize);
        for _ in 0..count {
            out.push(r.string(32767).map_err(|e| HandshakeError::Codec(e.to_string()))?);
        }
        if r.remaining() != 0 {
            return Err(HandshakeError::Codec("trailing transcript bytes".to_string()));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn neoforge_handshake() -> ModdedHandshake {
        let mut h = ModdedHandshake::new(ModLoader::NeoForge121, ServerVersion::V1_21_1);
        h.register_channel("demo_mod:teleport", Phase::Play, Flow::Bidirectional, "1", false)
            .unwrap();
        h.register_channel("demo_mod:config_sync", Phase::Configuration, Flow::ToClient, "2", true)
            .unwrap();
        h
    }

    fn drive_to_play(h: &mut ModdedHandshake) {
        h.begin_login().unwrap();
        h.on_login_custom_query("neoforge:register").unwrap();
        h.begin_configuration().unwrap();
        let list = common_register(&["demo_mod:teleport".to_string(), "c:register".to_string()]);
        h.on_register_payload(CHANNEL_REGISTER_C, &list).unwrap();
        let manifest = h.manifest().unwrap();
        let mut neg = Negotiation::new(manifest);
        neg.receive(Control::Query).unwrap();
        // Peer offers the same manifest back.
        let peer = h.manifest().unwrap();
        h.negotiate(&mut neg, Control::Offer(peer)).unwrap();
        h.finish_configuration(&mut neg).unwrap();
    }

    #[test]
    fn common_replacement_preserves_independent_adhoc_channels() {
        let mut h = ModdedHandshake::new(ModLoader::NeoForge121, ServerVersion::V1_21_1);
        h.begin_login().unwrap();
        h.begin_configuration().unwrap();
        for _ in 0..2 {
            h.configuration_reply(CHANNEL_REGISTER_MINECRAFT, b"a:one\0a:two\0").unwrap();
        }
        h.configuration_reply(CHANNEL_REGISTER_C, &common_register(&["a:two".into(), "a:three".into()])).unwrap();
        assert_eq!(h.peer_channels(), ["a:one", "a:two", "a:three"]);
        h.unregister_adhoc(b"a:two\0").unwrap();
        assert_eq!(h.peer_channels(), ["a:one", "a:two", "a:three"]);
        h.configuration_reply(CHANNEL_REGISTER_C, &common_register(&["a:four".into()])).unwrap();
        assert_eq!(encode_channel_register(h.peer_channels()), b"a:one\0a:four\0");
        for invalid in [&[1, 2][..], &[1, 1, 0], &[2, 1]] {
            let before = h.clone();
            assert!(h.configuration_reply("c:version", invalid).is_err());
            assert_eq!(before, h);
        }
    }

    #[test]
    fn neoforge_handshake_round_trip_and_distributor_routing() {
        let mut h = neoforge_handshake();
        drive_to_play(&mut h);
        assert_eq!(h.phase, HandshakePhase::Play);
        assert_eq!(h.peer_channels(), ["demo_mod:teleport", "c:register"]);

        let pkt = h
            .route(&DistributorTarget::AllPlayers, "demo_mod:teleport", vec![1, 2, 3], true)
            .unwrap();
        assert_eq!(pkt.payload, vec![1, 2, 3]);
        assert!(matches!(
            h.route(&DistributorTarget::AllPlayers, "demo_mod:missing", vec![], true),
            Err(HandshakeError::UnknownChannel { .. })
        ));
        assert!(matches!(
            h.route(&DistributorTarget::AllPlayers, "demo_mod:config_sync", vec![], true),
            Err(HandshakeError::UnknownChannel { .. })
        ));

        // Transcript conservation: encode -> decode == original events.
        let decoded = ModdedHandshake::decode_transcript(&h.encode_transcript()).unwrap();
        assert_eq!(decoded, h.transcript().to_vec());
    }

    #[test]
    fn channel_register_codec_round_trips() {
        let channels = vec![
            "c:register".to_string(),
            "neoforge:register".to_string(),
            "demo_mod:teleport".to_string(),
        ];
        assert_eq!(decode_channel_register(&encode_channel_register(&channels)).unwrap(), channels);
        assert_eq!(decode_channel_register(&[]).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn wrong_phase_and_bad_channel_are_refused() {
        let mut h = neoforge_handshake();
        assert!(matches!(
            h.on_register_payload(CHANNEL_REGISTER_C, b"demo_mod:teleport"),
            Err(HandshakeError::WrongPhase { .. })
        ));
        assert!(matches!(
            h.register_channel("no-colon", Phase::Play, Flow::Bidirectional, "1", false),
            Err(HandshakeError::InvalidChannel { .. })
        ));
        assert!(matches!(
            h.register_channel("demo_mod:teleport", Phase::Play, Flow::Bidirectional, "1", false),
            Err(HandshakeError::DuplicateChannel { .. })
        ));
    }

    #[test]
    fn direction_mismatch_is_refused_in_play() {
        let mut h = ModdedHandshake::new(ModLoader::Fabric, ServerVersion::V1_21_1);
        h.register_channel("demo_mod:push", Phase::Play, Flow::ToClient, "1", false).unwrap();
        drive_to_play(&mut h);
        assert!(matches!(
            h.route(&DistributorTarget::Player("Sam".into()), "demo_mod:push", vec![], false),
            Err(HandshakeError::DirectionMismatch { .. })
        ));
        assert!(h.route(&DistributorTarget::Player("Sam".into()), "demo_mod:push", vec![9], true).is_ok());
    }

    #[test]
    fn fabric_and_legacy_fml_loaders_drive_same_machine() {
        for loader in [ModLoader::Fabric, ModLoader::FmlLegacy] {
            let mut h = ModdedHandshake::new(loader, ServerVersion::V1_20_6);
            h.register_channel("demo_mod:thing", Phase::Play, Flow::Bidirectional, "1", true).unwrap();
            drive_to_play(&mut h);
            assert_eq!(h.phase, HandshakePhase::Play, "{loader:?}");
            // Session tracks the same multi-era version.
            assert_eq!(h.session().version, ServerVersion::V1_20_6);
        }
    }
}
