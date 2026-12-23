# Legacy Horizon Rust Mirror (Reference Only)

This directory is a frozen reference mirror for the stopped Horizon Rust fork. Active client development lives in [`blood-client/`](../../blood-client/README.md), paired with `mc-hyper/blood-server/` (`mchyper-blood`) and `mc-hyper/blood-jvm/` / `blood-mod-aot/`. Do not add features here.

## Provenance

Hermetic patch mirror of world-free `mchyper-{core,ir,jvmrt-core,aot}` crates
extracted from `Noisemaker111/mc-hyper` branch `shared/mchyper-aot-core` (`c32b360`),
licensed `LGPL-3.0-or-later`, originally vendored so off-PC `compute` and open-source
Rust builds resolved without credentials for the private `mc-hyper` repository.
