//! Multi-era modded network negotiation over `horizon-protocol`.
//!
//! Three pieces, one connection lifecycle:
//!
//! * [`extractor`] — general ZIP + Java constant-pool wire-surface discovery
//!   from real mod jars (zero hardcoded mod names): finds
//!   `CustomPacketPayload` / `PayloadRegistrar` / `PacketDistributor` refs.
//! * [`handshake`] — NeoForge 1.21.1 / FML / Fabric login & configuration
//!   channel negotiation state machine (`c:register`, `minecraft:register`,
//!   `neoforge:register`, `fml:handshake`) on top of
//!   `horizon_protocol::payload_negotiation`, with `PacketDistributor`
//!   routing once channels freeze.
//! * [`remap`] — [`remap::ModdedRegistryRemap`]: server-assigned modded
//!   registry ids above vanilla's pinned range are allocated onto Horizon's
//!   local ids deterministically per [`horizon_protocol::adapter::ServerVersion`],
//!   with `encode -> remap -> decode == original` conservation.
//!
//! The `mmt-layer` route (1.7.10 -> 26.3) is available through the
//! `horizon-mmt` dependency for cache-key/version derivation by callers.

pub mod connection;
pub mod extractor;
pub mod fabric;
pub mod frozen;
pub mod handshake;
pub mod remap;
pub mod tasks;

pub use extractor::{
    ExtractorError, JarLoader, JarWireSurface, WIRE_PATTERNS, extract_wire_surface,
    extract_wire_surface_from_bytes, extract_wire_surface_from_reader, parse_class_refs,
};
pub use handshake::{
    ChannelRegistration, DirectedPacket, DistributorTarget, HandshakeError, HandshakePhase,
    ModLoader, ModdedHandshake, CHANNEL_FABRIC_REGISTRY_SYNC, CHANNEL_FML_HANDSHAKE,
    CHANNEL_REGISTER_C, CHANNEL_REGISTER_MINECRAFT, CHANNEL_REGISTER_NEOFORGE,
    decode_channel_register, encode_channel_register,
};
pub use remap::{ModdedRegistryRemap, RegistryEntry, RegistryKind, RemapError};
