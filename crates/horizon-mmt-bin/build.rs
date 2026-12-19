//! Use the same guest stack reservation as the upstream game executables.
#[path = "../../packaging/executable_link.rs"]
mod executable_link;

fn main() {
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    for argument in executable_link::arguments(&os, &env) {
        println!("cargo:rustc-link-arg-bin=mcclient-hyper-game={argument}");
    }
}
