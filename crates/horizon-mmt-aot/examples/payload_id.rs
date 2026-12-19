use horizon_mmt_aot::payload::payload_id;
use std::path::PathBuf;

fn main() {
    let root = PathBuf::from(std::env::args_os().nth(1).unwrap());
    let owner = std::env::args().nth(2).unwrap();
    let expected = std::env::args().nth(3).unwrap();
    let read = |name: &str| std::fs::read(root.join(format!("{name}.class"))).ok();
    let actual = payload_id(&owner, read).expect("unresolved payload");
    assert_eq!(actual, expected);
    assert!(payload_id(&owner, |name| if name == owner { read(name) } else { None }).is_none());
    println!("{owner} -> {actual}, unresolved without its namespace factory");
}
