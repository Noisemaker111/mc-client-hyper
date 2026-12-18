//! Live engine seam wiring: plugs the installed [`crate::session::ModpackSession`]
//! into Horizon's Wave 2-2 inversion-of-control hooks:
//! - `horizon_protocol::adapter::session::register_modded_payload_hook` (always enabled)
//! - `horizon_client::mod_content::register_extra_content_mods` (behind `client-seam`)

use std::sync::Arc;

use horizon_mmt_net::{
    CHANNEL_FML_HANDSHAKE, CHANNEL_REGISTER_C, CHANNEL_REGISTER_MINECRAFT,
    CHANNEL_REGISTER_NEOFORGE, HandshakePhase, RegistryKind, encode_channel_register,
};
use horizon_protocol::adapter::{
    ServerVersion,
    session::{ModdedPayloadHook, register_modded_payload_hook},
};

use crate::shared;

struct MmtPayloadHook;

fn parse_registry_kind(name: &str) -> Option<RegistryKind> {
    let trimmed = name.strip_prefix("minecraft:").unwrap_or(name);
    match trimmed {
        "block" => Some(RegistryKind::Block),
        "block_state" => Some(RegistryKind::BlockState),
        "item" => Some(RegistryKind::Item),
        "entity_type" => Some(RegistryKind::EntityType),
        "menu" => Some(RegistryKind::Menu),
        "block_entity_type" => Some(RegistryKind::BlockEntityType),
        "mob_effect" => Some(RegistryKind::MobEffect),
        "sound_event" => Some(RegistryKind::SoundEvent),
        _ => None,
    }
}

impl ModdedPayloadHook for MmtPayloadHook {
    fn on_login_custom_query(
        &self,
        _version: ServerVersion,
        _tx_id: i32,
        channel: &str,
        _payload: &[u8],
    ) -> Option<Option<Vec<u8>>> {
        let mut state = shared().lock();
        let session = state.session.as_mut()?;
        if session.handshake.phase == HandshakePhase::Init {
            let _ = session.handshake.begin_login();
        }
        if channel == CHANNEL_FML_HANDSHAKE
            || channel.starts_with("fml:")
            || channel.starts_with("neoforge:")
            || channel.starts_with("fabric:")
        {
            let _ = session.handshake.on_login_custom_query(channel);
            let channels: Vec<String> = session
                .handshake
                .channels()
                .map(|c| c.channel.clone())
                .collect();
            return Some(Some(encode_channel_register(&channels)));
        }
        None
    }

    fn on_config_custom_payload(
        &self,
        _version: ServerVersion,
        channel: &str,
        payload: &[u8],
    ) -> Option<(String, Vec<u8>)> {
        let mut state = shared().lock();
        let session = state.session.as_mut()?;
        if matches!(
            channel,
            CHANNEL_REGISTER_C | CHANNEL_REGISTER_MINECRAFT | CHANNEL_REGISTER_NEOFORGE
        ) {
            if session.handshake.phase == HandshakePhase::Init {
                let _ = session.handshake.begin_login();
            }
            if session.handshake.phase == HandshakePhase::Login {
                let _ = session.handshake.begin_configuration();
            }
            let _ = session.handshake.on_register_payload(channel, payload);
            let channels: Vec<String> = session
                .handshake
                .channels()
                .map(|c| c.channel.clone())
                .collect();
            return Some((channel.to_string(), encode_channel_register(&channels)));
        }
        None
    }

    fn remap_registry_id(&self, _version: ServerVersion, registry: &str, id: i32) -> Option<i32> {
        let kind = parse_registry_kind(registry)?;
        let state = shared().lock();
        let session = state.session.as_ref()?;
        session.remap.to_local(kind, id).ok()
    }
}

#[cfg(feature = "client-seam")]
fn extra_content_mods_provider(_base: &std::path::Path) -> Vec<horizon_client::mod_content::ContentMod> {
    let state = shared().lock();
    let Some(session) = state.session.as_ref() else {
        return Vec::new();
    };
    session
        .content_mods
        .iter()
        .filter_map(|per_jar| {
            let primary_ns = per_jar.namespaces.first()?.clone();
            let mut content = horizon_mod_package::content::Content::declared(&primary_ns);
            content.blocks = per_jar.blocks.clone();
            content.items = per_jar.items.clone();
            Some(horizon_client::mod_content::ContentMod {
                id: primary_ns,
                content,
                jars: Vec::new(),
            })
        })
        .collect()
}

/// Register MC Client Hyper's live protocol & content-mod providers with Horizon's
/// inversion-of-control engine hooks. Safe to call once before `horizon_game::main()`.
pub fn install_engine_seams() {
    register_modded_payload_hook(Arc::new(MmtPayloadHook));
    #[cfg(feature = "client-seam")]
    horizon_client::mod_content::register_extra_content_mods(extra_content_mods_provider);
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_protocol::adapter::session::modded_payload_hook;

    #[test]
    fn install_engine_seams_registers_protocol_hook() {
        install_engine_seams();
        assert!(modded_payload_hook().is_some());
        assert_eq!(parse_registry_kind("minecraft:block"), Some(RegistryKind::Block));
        assert_eq!(parse_registry_kind("item"), Some(RegistryKind::Item));
        assert_eq!(parse_registry_kind("unknown"), None);
    }
}
