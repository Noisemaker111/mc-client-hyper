use horizon_mmt_aot::payload::registration::declarations;
use std::path::PathBuf;
fn main() {
    let root = PathBuf::from(std::env::args_os().nth(1).unwrap());
    let mut out = Vec::new();
    for name in std::env::args().skip(2) {
        let read = |id: &str| std::fs::read(root.join(format!("{id}.class"))).ok();
        let bytes = read(&name).unwrap();
        let entries = declarations(&bytes, read);
        assert!(!entries.is_empty(), "unresolved event handler {name}");
        for entry in &entries {
            assert!(
                declarations(&bytes, |id| if id == entry.owner { None } else { read(id) })
                    .is_empty()
            );
        }
        out.extend(entries);
    }
    println!("{}", serde_json::to_string(&out).unwrap());
}
