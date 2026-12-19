#[path = "support/fabric.rs"]
mod fabric;
fn main() {
    let dir = std::env::args_os().nth(1).expect("registry-calls run");
    fabric::verify(std::path::Path::new(&dir), |_, _, _| {});
}
