Hermetic patch mirror of world-free `mchyper-{core,ir,jvmrt-core,aot}` crates
extracted from `Noisemaker111/mc-hyper` branch `shared/mchyper-aot-core` (`c32b360`),
licensed `LGPL-3.0-or-later`, so off-PC `compute` and open-source builds resolve
without requiring credentials for the private `mc-hyper` server repository.

The dispatch subset and its transcript checker have a newer pin in
`tools/hyper/sync-dispatch.ts`. Run `bun tools/hyper/sync-dispatch.ts --check`
with a sibling server checkout to check drift. To update, review the new
server revision, change the pin and run the tool without the check flag.
The only source rewrite is the world-free crate's Rust import name.
