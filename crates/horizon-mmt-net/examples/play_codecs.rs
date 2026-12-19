use horizon_protocol::buf::{Reader, Writer, pack_block_pos, unpack_block_pos};
use serde_json::Value;

fn main() {
    let values: Vec<Value> =
        serde_json::from_slice(&std::fs::read(std::env::args_os().nth(1).unwrap()).unwrap())
            .unwrap();
    assert_eq!(values.len(), 12);
    let mut results = serde_json::Map::new();
    for row in &values {
        let hex = row["hex"].as_str().unwrap();
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        let mut r = Reader::new(&bytes);
        let mut w = Writer::new();
        for field in row["fields"].as_array().unwrap() {
            match field.as_str().unwrap() {
                "int" => {
                    assert_eq!(r.i32().unwrap(), 0x01020304);
                    w.i32(0x01020304);
                }
                "boolean" => {
                    assert!(r.bool().unwrap());
                    w.bool(true);
                }
                "java.util.UUID" => {
                    let uuid = (1234u128 << 64) | u128::from((-5678i64) as u64);
                    assert_eq!(r.uuid().unwrap(), uuid);
                    w.uuid(uuid);
                }
                "net.minecraft.core.BlockPos" => {
                    let pos = [-19, 93, 8 + w.data.len() as i32];
                    assert_eq!(unpack_block_pos(r.i64().unwrap()), pos);
                    w.i64(pack_block_pos(pos));
                }
                "net.minecraft.core.Direction" => {
                    assert_eq!(r.varint().unwrap(), 4);
                    w.varint(4);
                }
                "net.minecraft.nbt.CompoundTag" => {
                    let tag = r.nbt().unwrap();
                    w.nbt(&tag);
                }
                other => panic!("unsupported field {other}"),
            }
        }
        assert_eq!(r.remaining(), 0);
        if !row["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "net.minecraft.nbt.CompoundTag")
        {
            assert_eq!(w.data, bytes, "{}", row["id"]);
        }
        results.insert(
            row["id"].as_str().unwrap().to_owned(),
            Value::String(w.data.iter().map(|b| format!("{b:02x}")).collect()),
        );
    }
    std::fs::write(
        std::env::args_os().nth(2).unwrap(),
        serde_json::to_vec(&results).unwrap(),
    )
    .unwrap();
    println!(
        "{} stock Play bodies decoded and re-encoded in Horizon",
        values.len()
    );
}
