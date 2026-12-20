//! Connection-local loader negotiation. A reconnect must never inherit another world's network ids.
use crate::{
    CHANNEL_FABRIC_REGISTRY_SYNC, CHANNEL_FML_HANDSHAKE, CHANNEL_REGISTER_MINECRAFT,
    HandshakePhase, ModLoader, ModdedHandshake, encode_channel_register, fabric, frozen,
};
use horizon_protocol::{
    adapter::{ServerVersion, ids::RegistryOverrides, session::ModdedPayloadHook},
    registry::Builtin,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
};

pub type BlockLayouts = BTreeMap<String, mchyper_jvmrt_core::mc_thunks::ModdedBlockStateLayout>;

/// Registry identities observed while running the installed mod entrypoints.
#[derive(Default)]
pub struct InstalledRegistries {
    pub layouts: BlockLayouts,
    pub entries: BTreeSet<(String, String)>,
}

pub struct ConnectionHook {
    handshake: Mutex<ModdedHandshake>,
    sync: Mutex<frozen::FrozenSync>,
    fabric: Mutex<fabric::Transfer>,
    root: PathBuf,
    installed: Arc<InstalledRegistries>,
    overrides: RwLock<Option<Arc<RegistryOverrides>>>,
}

impl ConnectionHook {
    pub fn new(handshake: ModdedHandshake, root: &Path) -> Self {
        Self::with_installed_registries(handshake, root, Arc::default())
    }

    pub fn with_installed_registries(
        handshake: ModdedHandshake,
        root: &Path,
        installed: Arc<InstalledRegistries>,
    ) -> Self {
        Self {
            handshake: Mutex::new(handshake),
            sync: Mutex::default(),
            fabric: Mutex::default(),
            root: root.to_owned(),
            installed,
            overrides: RwLock::default(),
        }
    }

    fn bind(
        &self,
        items: &frozen::Snapshot,
        blocks: Option<&frozen::Snapshot>,
    ) -> Result<(), String> {
        let mut table = RegistryOverrides::default();
        let mut local = None;
        for (server, name) in &items.ids {
            // Vanilla names use the pinned version adapter, including renames.
            if name.starts_with("minecraft:") {
                continue;
            }
            if local.is_none() {
                let path = (!self.root.as_os_str().is_empty())
                    .then(|| Builtin::find(&self.root))
                    .flatten()
                    .ok_or("Missing prepared client registries")?;
                local = Some(Builtin::load(&path).map_err(|e| e.to_string())?);
            }
            let id = local
                .as_ref()
                .and_then(|builtin| builtin.get("minecraft:item"))
                .and_then(|registry| registry.id(name))
                .ok_or_else(|| format!("Server item {name} is missing from the client registry"))?;
            if !table.bind_item(*server, id) {
                return Err(format!("Conflicting registry binding for {name}"));
            }
        }
        if let Some(blocks) = blocks {
            fabric::bind_blocks(&self.root, blocks, &self.installed.layouts, &mut table)?;
        }
        *self
            .overrides
            .write()
            .map_err(|_| "Registry lock poisoned")? = Some(Arc::new(table));
        Ok(())
    }
}

impl ModdedPayloadHook for ConnectionHook {
    fn registry_overrides(&self) -> Option<Arc<RegistryOverrides>> {
        self.overrides.read().ok()?.clone()
    }

    fn validate_configuration(&self, finishing: bool) -> horizon_protocol::Result<()> {
        self.fabric
            .lock()
            .map_err(|_| horizon_protocol::Error::new("Registry lock poisoned"))?
            .validate(finishing)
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
                if h.loader == ModLoader::Fabric
                    && version == ServerVersion::V1_21_1
                    && !std::mem::replace(&mut self.fabric.lock().ok()?.advertised, true)
                {
                    return Some((
                        channel.to_owned(),
                        // Fabric separates channels with NUL, with no terminator.
                        CHANNEL_FABRIC_REGISTRY_SYNC.as_bytes().to_vec(),
                    ));
                }
                None
            }
            CHANNEL_FABRIC_REGISTRY_SYNC
                if h.loader == ModLoader::Fabric && version == ServerVersion::V1_21_1 =>
            {
                // The peer cannot play on stale IDs after a new transfer begins.
                *self.overrides.write().ok()? = None;
                self.fabric
                    .lock()
                    .ok()?
                    .receive(payload, |tables| {
                        tables.validate_providers(&self.installed.entries)?;
                        self.bind(&tables.items, Some(&tables.blocks))
                    })
                    .then(|| (fabric::COMPLETE.to_owned(), Vec::new()))
            }
            frozen::START | frozen::SNAPSHOT | frozen::COMPLETE
                if h.loader == ModLoader::NeoForge121 && version == ServerVersion::V1_21_1 =>
            {
                let mut sync = self.sync.lock().ok()?;
                if !sync.receive(channel, payload).ok()? {
                    return None;
                }
                self.bind(sync.active().get("minecraft:item")?, None).ok()?;
                Some((channel.to_owned(), Vec::new()))
            }
            "c:version" | "c:register" | "neoforge:register" => Some((
                channel.to_owned(),
                h.configuration_reply(channel, payload).ok()?,
            )),
            _ if version == ServerVersion::V1_21_1 && !h.builtin.is_empty() => {
                crate::tasks::reply(&h, channel, payload)
            }
            _ => None,
        }
    }
}
