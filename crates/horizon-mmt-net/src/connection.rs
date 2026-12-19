//! Connection-local loader negotiation. A reconnect must never inherit another world's network ids.
use crate::{
    CHANNEL_FML_HANDSHAKE, CHANNEL_REGISTER_MINECRAFT, HandshakePhase, ModdedHandshake,
    encode_channel_register, frozen,
};
use horizon_protocol::{
    adapter::{ServerVersion, ids::RegistryOverrides, session::ModdedPayloadHook},
    registry::Builtin,
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
};

pub struct ConnectionHook {
    handshake: Mutex<ModdedHandshake>,
    sync: Mutex<frozen::FrozenSync>,
    root: PathBuf,
    overrides: RwLock<Option<Arc<RegistryOverrides>>>,
}

impl ConnectionHook {
    pub fn new(handshake: ModdedHandshake, root: &Path) -> Self {
        Self {
            handshake: Mutex::new(handshake),
            sync: Mutex::default(),
            root: root.to_owned(),
            overrides: RwLock::default(),
        }
    }

    fn bind(&self, sync: &frozen::FrozenSync) -> Option<()> {
        let items = sync.active().get("minecraft:item")?;
        let mut table = RegistryOverrides::default();
        let mut local = None;
        for (server, name) in &items.ids {
            // Vanilla names use the pinned version adapter, including renames.
            if name.starts_with("minecraft:") {
                continue;
            }
            if local.is_none() {
                if self.root.as_os_str().is_empty() {
                    return None;
                }
                local = Some(Builtin::load(&Builtin::find(&self.root)?).ok()?);
            }
            let id = local.as_ref()?.get("minecraft:item")?.id(name)?;
            if !table.bind_item(*server, id) {
                return None;
            }
        }
        *self.overrides.write().ok()? = Some(Arc::new(table));
        Some(())
    }
}

impl ModdedPayloadHook for ConnectionHook {
    fn registry_overrides(&self) -> Option<Arc<RegistryOverrides>> {
        self.overrides.read().ok()?.clone()
    }

    fn on_login_custom_query(
        &self,
        _: ServerVersion,
        _: i32,
        channel: &str,
        _: &[u8],
    ) -> Option<Option<Vec<u8>>> {
        let mut h = self.handshake.lock().ok()?;
        if h.phase == HandshakePhase::Init {
            h.begin_login().ok()?;
        }
        if channel == CHANNEL_FML_HANDSHAKE
            || channel.starts_with("fml:")
            || channel.starts_with("neoforge:")
            || channel.starts_with("fabric:")
        {
            h.on_login_custom_query(channel).ok()?;
            let channels: Vec<_> = h.channels().map(|c| c.channel.clone()).collect();
            return Some(Some(encode_channel_register(&channels)));
        }
        None
    }

    fn on_config_custom_payload(
        &self,
        version: ServerVersion,
        channel: &str,
        payload: &[u8],
    ) -> Option<(String, Vec<u8>)> {
        let mut h = self.handshake.lock().ok()?;
        if h.phase == HandshakePhase::Init {
            h.begin_login().ok()?;
        }
        if h.phase == HandshakePhase::Login {
            h.begin_configuration().ok()?;
        }
        match channel {
            "minecraft:unregister" => {
                h.unregister_adhoc(payload).ok()?;
                None
            }
            CHANNEL_REGISTER_MINECRAFT => {
                h.on_register_payload(channel, payload).ok()?;
                None
            }
            frozen::START | frozen::SNAPSHOT | frozen::COMPLETE
                if version == ServerVersion::V1_21_1 =>
            {
                let mut sync = self.sync.lock().ok()?;
                if !sync.receive(channel, payload).ok()? {
                    return None;
                }
                self.bind(&sync)?;
                Some((channel.to_owned(), Vec::new()))
            }
            "c:version" | "c:register" | "neoforge:register" => Some((
                channel.to_owned(),
                h.configuration_reply(channel, payload).ok()?,
            )),
            _ if version == ServerVersion::V1_21_1 && !h.builtin.is_empty() => crate::tasks::reply(&h,channel,payload),
            _ => None,
        }
    }
}
