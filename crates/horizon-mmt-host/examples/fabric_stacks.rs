//! Run the same slot proof through the game client's item decoder.
#[path = "../../horizon-mmt-net/examples/support/fabric.rs"]
mod fabric;

fn main() {
    let dir = std::env::args_os().nth(1).expect("registry-calls run");
    fabric::verify(std::path::Path::new(&dir), |stack, builtin, key| {
        let synced = horizon_protocol::registry::Dynamic::default();
        assert!(horizon_protocol::item::custom::permitted(stack, synced.custom_components).unwrap());
        let item = horizon_client::item_sync::from_network(stack, builtin, &synced);
        assert_eq!((&*item.item, item.count), (key, 3));
    });
    println!("Client item decoder preserved both names and counts on both connections");
}
