use super::*;
use crate::mod_shims::test_support::*;
use crate::classloader::{ModClassLoader, SHIM_CLASS_BYTE_BUF};
use crate::mc_thunks::McRuntime;

#[test]
fn friendly_byte_buf_round_trips_values() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    let mut rt = McRuntime::new();
    let buf = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_BYTE_BUF, 0));
    let write_int = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/network/FriendlyByteBuf",
        "writeInt",
        "(I)Lnet/minecraft/network/FriendlyByteBuf;",
        &[buf, JValue::I32(0x1234_5678)],
    );
    assert_eq!(write_int, Some(buf));
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/network/RegistryFriendlyByteBuf",
        "writeVarInt",
        "(I)Lnet/minecraft/network/FriendlyByteBuf;",
        &[buf, JValue::I32(300)],
    );
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/network/FriendlyByteBuf",
        "writeLong",
        "(J)Lnet/minecraft/network/FriendlyByteBuf;",
        &[buf, JValue::I64(-1_234_567_890_123)],
    );
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/network/RegistryFriendlyByteBuf",
        "writeBoolean",
        "(Z)Lnet/minecraft/network/FriendlyByteBuf;",
        &[buf, JValue::I32(1)],
    );
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/network/FriendlyByteBuf",
        "writeByte",
        "(I)Lnet/minecraft/network/FriendlyByteBuf;",
        &[buf, JValue::I32(-5)],
    );
    let hello = jstr(&mut rt, "hello");
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/network/RegistryFriendlyByteBuf",
        "writeUtf",
        "(Ljava/lang/String;)Lnet/minecraft/network/FriendlyByteBuf;",
        &[buf, hello],
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/network/RegistryFriendlyByteBuf",
            "readInt",
            "()I",
            &[buf],
        ),
        Some(JValue::I32(0x1234_5678))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/network/FriendlyByteBuf",
            "readVarInt",
            "()I",
            &[buf],
        ),
        Some(JValue::I32(300))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/network/RegistryFriendlyByteBuf",
            "readLong",
            "()J",
            &[buf],
        ),
        Some(JValue::I64(-1_234_567_890_123))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/network/FriendlyByteBuf",
            "readBoolean",
            "()Z",
            &[buf],
        ),
        Some(JValue::I32(1))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/network/RegistryFriendlyByteBuf",
            "readByte",
            "()B",
            &[buf],
        ),
        Some(JValue::I32(-5))
    );
    let utf = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/network/FriendlyByteBuf",
        "readUtf",
        "()Ljava/lang/String;",
        &[buf],
    );
    assert_eq!(str_value(&rt, utf), "hello");
    let eof = loader.invoke_static(
        "net/minecraft/network/FriendlyByteBuf",
        "readInt",
        "()I",
        &[buf],
        &mut rt,
    );
    assert!(eof.is_err(), "reading past end must fail closed: {eof:?}");
}
