//! JDK 21 heap-backed primitive accesses on `byte[]`.
//!
//! `Buffer.<clinit>` installs `ScopedMemoryAccess.getScopedMemoryAccess()` as
//! `SCOPED_MEMORY_ACCESS`; its `<clinit>` calls the private native
//! `registerNatives()` and then creates the singleton. `HeapByteBuffer` then
//! loads/stores through the public `*Unaligned` methods, passing its `hb`
//! array, `byteOffset(index)` (= `address + index`, where `address` starts at
//! `ARRAY_BASE_OFFSET` from `UNSAFE.arrayBaseOffset(byte[].class)`) and
//! `bigEndian`. In this runtime `arrayBaseOffset0` returns 0 and
//! `arrayIndexScale0` returns 1 for byte[], so that offset is the plain element index;
//! the same convention is what Netty's `PlatformDependent0` computes from its
//! `BYTE_ARRAY_BASE_OFFSET`.
//!
//! The capability registered below implements that contract at the
//! `ScopedMemoryAccess` layer (and the matching `Unsafe` unaligned layer its
//! `*Internal` methods delegate to) for one bounded case only: a non-null
//! `byte[]` base, a null session, and `[offset, offset+size)` inside the
//! array. Anything else — a raw (null) address, a non-`byte[]` base, a
//! session-backed segment, or a window past the array end — fails before any
//! element is read or written, instead of touching host memory. Index and
//! position checks stay in the original `Buffer` bytecode, so
//! `BufferUnderflowException` and the `IndexOutOfBoundsException` message
//! still come from the pinned JDK.
use super::*;
use crate::classloader::CLASS_ARRAY_BYTE;

const HEAP: &str = "java/nio/HeapByteBuffer";

/// The bounded array window a heap buffer reads from.
struct Backing {
    array: ObjHandle,
    offset: usize,
}

fn field(
    loader: &ModClassLoader,
    rt: &McRuntime,
    buffer: ObjHandle,
    name: &str,
) -> Result<JValue, ClassLoadError> {
    loader
        .get_instance_field_by_name(buffer, name, rt)
        .ok_or_else(|| ClassLoadError::NativeBridgeError(format!("{HEAP}.{name} is not readable")))
}

fn int_field(
    loader: &ModClassLoader,
    rt: &McRuntime,
    buffer: ObjHandle,
    name: &str,
) -> Result<i32, ClassLoadError> {
    field(loader, rt, buffer, name)?
        .as_i32()
        .ok_or_else(|| ClassLoadError::NativeBridgeError(format!("{HEAP}.{name} is not an int")))
}

/// Validates the receiver before the index bytecode can move `position`, so a
/// refused or inconsistent buffer leaves no side effect behind.
pub(super) fn window(
    loader: &ModClassLoader,
    rt: &McRuntime,
    buffer: ObjHandle,
) -> Result<(ObjHandle, usize), ClassLoadError> {
    let bytes = backing(loader, rt, buffer)?;
    Ok((bytes.array, bytes.offset))
}

fn backing(
    loader: &ModClassLoader,
    rt: &McRuntime,
    buffer: ObjHandle,
) -> Result<Backing, ClassLoadError> {
    if !is_null_value(field(loader, rt, buffer, "segment")?) {
        return Err(ClassLoadError::NativeBridgeError(format!(
            "{HEAP} access on a memory-segment buffer needs session liveness checks"
        )));
    }
    let array = field(loader, rt, buffer, "hb")?
        .as_ref()
        .filter(|h| !h.is_null() && rt.heap.class_id_of(*h) == Some(CLASS_ARRAY_BYTE))
        .ok_or_else(|| {
            ClassLoadError::NativeBridgeError(format!("{HEAP}.hb is not a byte array"))
        })?;
    let offset = int_field(loader, rt, buffer, "offset")?;
    let limit = int_field(loader, rt, buffer, "limit")?;
    let len = array_len_of(rt, array).unwrap_or(0);
    // Buffer invariant: the readable window [offset, offset + limit) lies in hb.
    // Every index that passes nextGetIndex(2) or checkIndex(i, 2) then has both
    // bytes inside the array.
    let inside = usize::try_from(offset)
        .ok()
        .zip(usize::try_from(limit).ok())
        .is_some_and(|(offset, limit)| offset + limit <= len);
    if !inside {
        return Err(ClassLoadError::NativeBridgeError(format!(
            "{HEAP} window offset {offset} limit {limit} exceeds array length {len}"
        )));
    }
    Ok(Backing {
        array,
        offset: offset as usize,
    })
}

const SCOPED: &str = "jdk/internal/misc/ScopedMemoryAccess";
const UNSAFE: &str = "jdk/internal/misc/Unsafe";
const SESSION_DESC: &str = "Ljdk/internal/foreign/MemorySessionImpl;";

fn bridge_err(message: String) -> ClassLoadError {
    ClassLoadError::NativeBridgeError(message)
}

/// The one window this capability serves: a non-null `byte[]` and a fully
/// in-bounds `[offset, offset + size)`. Validated before any read or write,
/// so a refused access mutates nothing.
fn byte_window(
    rt: &McRuntime,
    who: &str,
    base: JValue,
    offset: i64,
    size: usize,
) -> Result<(ObjHandle, usize), ClassLoadError> {
    let array = base.as_ref().filter(|h| !h.is_null()).ok_or_else(|| {
        bridge_err(format!(
            "{who}: null base is a raw address, which heap windows refuse"
        ))
    })?;
    if rt.heap.class_id_of(array) != Some(CLASS_ARRAY_BYTE) {
        return Err(bridge_err(format!("{who}: base is not a byte array")));
    }
    let start = usize::try_from(offset)
        .map_err(|_| bridge_err(format!("{who}: negative offset {offset}")))?;
    let len = array_len_of(rt, array).unwrap_or(0);
    let inside = start.checked_add(size).is_some_and(|end| end <= len);
    if !inside {
        return Err(bridge_err(format!(
            "{who}: window offset {offset} size {size} exceeds byte array length {len}"
        )));
    }
    Ok((array, start))
}

fn read_bytes(
    rt: &McRuntime,
    who: &str,
    base: JValue,
    offset: i64,
    size: usize,
) -> Result<Vec<u8>, ClassLoadError> {
    let (array, start) = byte_window(rt, who, base, offset, size)?;
    (start..start + size)
        .map(|i| {
            array_elem_of(rt, array, i)
                .and_then(JValue::as_i32)
                .map(|b| b as u8)
                .ok_or_else(|| bridge_err(format!("{who}: byte {i} is outside the array")))
        })
        .collect()
}

fn write_bytes(
    rt: &mut McRuntime,
    who: &str,
    base: JValue,
    offset: i64,
    bytes: &[u8],
) -> Result<(), ClassLoadError> {
    // The full window is validated first; writes below cannot fall outside it.
    let (array, start) = byte_window(rt, who, base, offset, bytes.len())?;
    for (i, &byte) in bytes.iter().enumerate() {
        // `bastore` stores the signed byte; readers mask to `u8`.
        rt.heap
            .set_field(array, start + i, JValue::I32(i32::from(byte as i8)))
            .map_err(|e| bridge_err(format!("{who}: byte {}: {e:?}", start + i)))?;
    }
    Ok(())
}

fn unpack(bytes: &[u8], big_endian: bool) -> u64 {
    let mut padded = [0u8; 8];
    if big_endian {
        padded[8 - bytes.len()..].copy_from_slice(bytes);
        u64::from_be_bytes(padded)
    } else {
        padded[..bytes.len()].copy_from_slice(bytes);
        u64::from_le_bytes(padded)
    }
}

fn pack(value: u64, size: usize, big_endian: bool) -> Vec<u8> {
    if big_endian {
        value.to_be_bytes()[8 - size..].to_vec()
    } else {
        value.to_le_bytes()[..size].to_vec()
    }
}

fn native_big_endian() -> bool {
    // Pinned JDK runs on Windows x86_64 (little-endian); `cfg!` keeps this
    // tied to the actual target rather than to a guessed host order.
    cfg!(target_endian = "big")
}

fn session_none(args: &[JValue], who: &str) -> Result<(), ClassLoadError> {
    match args.get(1) {
        Some(value) if is_null_value(*value) => Ok(()),
        _ => Err(bridge_err(format!(
            "{who}: session-backed access needs session liveness checks"
        ))),
    }
}

fn scoped_get(
    rt: &McRuntime,
    args: &[JValue],
    who: &str,
    size: usize,
    big_endian: Option<bool>,
) -> Result<u64, ClassLoadError> {
    recv_handle(args).map_err(|e| bridge_err(format!("{who}: {e}")))?;
    session_none(args, who)?;
    let big_endian = match big_endian {
        Some(big) => big,
        None => i32_arg(args, 4)
            .map(|v| v != 0)
            .map_err(|e| bridge_err(format!("{who}: {e}")))?,
    };
    let bytes = read_bytes(
        rt,
        who,
        args[2],
        i64_arg(args, 3).map_err(|e| bridge_err(format!("{who}: {e}")))?,
        size,
    )?;
    Ok(unpack(&bytes, big_endian))
}

fn scoped_put(
    rt: &mut McRuntime,
    args: &[JValue],
    who: &str,
    size: usize,
    value: u64,
    big_endian: Option<bool>,
) -> Result<(), ClassLoadError> {
    recv_handle(args).map_err(|e| bridge_err(format!("{who}: {e}")))?;
    session_none(args, who)?;
    let big_endian = match big_endian {
        Some(big) => big,
        None => i32_arg(args, 5)
            .map(|v| v != 0)
            .map_err(|e| bridge_err(format!("{who}: {e}")))?,
    };
    write_bytes(
        rt,
        who,
        args[2],
        i64_arg(args, 3).map_err(|e| bridge_err(format!("{who}: {e}")))?,
        &pack(value, size, big_endian),
    )
}

fn unsafe_get(
    rt: &McRuntime,
    args: &[JValue],
    who: &str,
    size: usize,
    big_endian: Option<bool>,
) -> Result<u64, ClassLoadError> {
    recv_handle(args).map_err(|e| bridge_err(format!("{who}: {e}")))?;
    let big_endian = match big_endian {
        Some(big) => big,
        None => i32_arg(args, 3)
            .map(|v| v != 0)
            .map_err(|e| bridge_err(format!("{who}: {e}")))?,
    };
    let bytes = read_bytes(
        rt,
        who,
        args[1],
        i64_arg(args, 2).map_err(|e| bridge_err(format!("{who}: {e}")))?,
        size,
    )?;
    Ok(unpack(&bytes, big_endian))
}

fn unsafe_put(
    rt: &mut McRuntime,
    args: &[JValue],
    who: &str,
    size: usize,
    value: u64,
    big_endian: Option<bool>,
) -> Result<(), ClassLoadError> {
    recv_handle(args).map_err(|e| bridge_err(format!("{who}: {e}")))?;
    let big_endian = match big_endian {
        Some(big) => big,
        None => i32_arg(args, 4)
            .map(|v| v != 0)
            .map_err(|e| bridge_err(format!("{who}: {e}")))?,
    };
    write_bytes(
        rt,
        who,
        args[1],
        i64_arg(args, 2).map_err(|e| bridge_err(format!("{who}: {e}")))?,
        &pack(value, size, big_endian),
    )
}

fn as_short(v: u64) -> JValue {
    JValue::I32(i32::from(v as u16 as i16))
}
fn as_char(v: u64) -> JValue {
    JValue::I32(i32::from(v as u16))
}
fn as_int(v: u64) -> JValue {
    JValue::I32(v as u32 as i32)
}
fn as_long(v: u64) -> JValue {
    JValue::I64(v as i64)
}
fn as_byte(v: u64) -> JValue {
    JValue::I32(i32::from(v as u8 as i8))
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    // `ScopedMemoryAccess.<clinit>` calls this before creating the singleton
    // `Buffer` stores. The natives it names are the shims registered here and
    // below, in the shim table ahead of class initialization, so the VM
    // registration step itself has no further work; returning normally lets
    // the original `<clinit>` bytecode run to completion.
    reg_ctx(
        loader,
        state,
        count,
        SCOPED,
        "registerNatives",
        "()V",
        |_, _, _, _| Ok(None),
    );

    // HeapByteBuffer's primitive loads/stores. The `boolean` is `bigEndian`
    // from the buffer; `getFloat`/`getDouble` ride the int/long forms.
    for (name, size, conv) in [
        ("Short", 2usize, as_short as fn(u64) -> JValue),
        ("Char", 2, as_char),
        ("Int", 4, as_int),
        ("Long", 8, as_long),
    ] {
        let get_desc = format!(
            "({SESSION_DESC}Ljava/lang/Object;JZ){}",
            match size {
                2 if name == "Short" => "S",
                2 => "C",
                4 => "I",
                _ => "J",
            }
        );
        let who = format!("{SCOPED}.get{name}Unaligned");
        reg_ctx(
            loader,
            state,
            count,
            SCOPED,
            &format!("get{name}Unaligned"),
            &get_desc,
            move |_, _, rt, args| scoped_get(rt, args, &who, size, None).map(|v| Some(conv(v))),
        );
        let value_desc = match size {
            2 if name == "Short" => "S",
            2 => "C",
            4 => "I",
            _ => "J",
        };
        let put_desc = format!("({SESSION_DESC}Ljava/lang/Object;J{value_desc}Z)V");
        let who = format!("{SCOPED}.put{name}Unaligned");
        reg_ctx(
            loader,
            state,
            count,
            SCOPED,
            &format!("put{name}Unaligned"),
            &put_desc,
            move |_, _, rt, args| {
                let value = if size == 8 {
                    i64_arg(args, 4).map_err(|e| bridge_err(format!("{who}: {e}")))? as u64
                } else {
                    i32_arg(args, 4).map_err(|e| bridge_err(format!("{who}: {e}")))? as u32 as u64
                };
                scoped_put(rt, args, &who, size, value, None).map(|()| None)
            },
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        SCOPED,
        "getByte",
        &format!("({SESSION_DESC}Ljava/lang/Object;J)B"),
        |_, _, rt, args| {
            scoped_get(
                rt,
                args,
                &format!("{SCOPED}.getByte"),
                1,
                Some(native_big_endian()),
            )
            .map(|v| Some(as_byte(v)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        SCOPED,
        "putByte",
        &format!("({SESSION_DESC}Ljava/lang/Object;JB)V"),
        |_, _, rt, args| {
            let value =
                i32_arg(args, 4).map_err(|e| bridge_err(format!("putByte: {e}")))? as u32 as u64;
            scoped_put(
                rt,
                args,
                &format!("{SCOPED}.putByte"),
                1,
                value,
                Some(native_big_endian()),
            )
            .map(|()| None)
        },
    );

    // The `Unsafe` unaligned forms `ScopedMemoryAccess.*Internal` delegate
    // to, and that direct JDK callers use. The two-arg forms are native-order.
    for (name, size, conv) in [
        ("Short", 2usize, as_short as fn(u64) -> JValue),
        ("Char", 2, as_char),
        ("Int", 4, as_int),
        ("Long", 8, as_long),
    ] {
        let ret = match size {
            2 if name == "Short" => "S",
            2 => "C",
            4 => "I",
            _ => "J",
        };
        let who = format!("{UNSAFE}.get{name}Unaligned");
        reg_ctx(
            loader,
            state,
            count,
            UNSAFE,
            &format!("get{name}Unaligned"),
            &format!("(Ljava/lang/Object;JZ){ret}"),
            move |_, _, rt, args| unsafe_get(rt, args, &who, size, None).map(|v| Some(conv(v))),
        );
        let who = format!("{UNSAFE}.get{name}Unaligned");
        reg_ctx(
            loader,
            state,
            count,
            UNSAFE,
            &format!("get{name}Unaligned"),
            &format!("(Ljava/lang/Object;J){ret}"),
            move |_, _, rt, args| {
                unsafe_get(rt, args, &who, size, Some(native_big_endian())).map(|v| Some(conv(v)))
            },
        );
        let value_desc = match size {
            2 if name == "Short" => "S",
            2 => "C",
            4 => "I",
            _ => "J",
        };
        let who = format!("{UNSAFE}.put{name}Unaligned");
        reg_ctx(
            loader,
            state,
            count,
            UNSAFE,
            &format!("put{name}Unaligned"),
            &format!("(Ljava/lang/Object;J{value_desc}Z)V"),
            move |_, _, rt, args| {
                let value = if size == 8 {
                    i64_arg(args, 3).map_err(|e| bridge_err(format!("{who}: {e}")))? as u64
                } else {
                    i32_arg(args, 3).map_err(|e| bridge_err(format!("{who}: {e}")))? as u32 as u64
                };
                unsafe_put(rt, args, &who, size, value, None).map(|()| None)
            },
        );
        let who = format!("{UNSAFE}.put{name}Unaligned");
        reg_ctx(
            loader,
            state,
            count,
            UNSAFE,
            &format!("put{name}Unaligned"),
            &format!("(Ljava/lang/Object;J{value_desc})V"),
            move |_, _, rt, args| {
                let value = if size == 8 {
                    i64_arg(args, 3).map_err(|e| bridge_err(format!("{who}: {e}")))? as u64
                } else {
                    i32_arg(args, 3).map_err(|e| bridge_err(format!("{who}: {e}")))? as u32 as u64
                };
                unsafe_put(rt, args, &who, size, value, Some(native_big_endian())).map(|()| None)
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_loader::PlatformClassIndex;
    use std::{fs, path::PathBuf, process::Command};

    // Two independent callers of the same JDK method: the JDK's own annotation
    // parser (big-endian relative reads with lengths that must stay in sync),
    // and buffer code with array offsets, both byte orders, absolute reads and
    // a read-only view. Each step packs (value << 16) | position.

    // Microsoft OpenJDK 21.0.13.0.2+1 (java.base.jmod sha256 ac2ca58d…b80).
    const STOCK: [i32; 17] = [
        7,
        11,
        -2147483645,
        -131067,
        8388611,
        -8454140,
        1006,
        301989891,
        -131072,
        2147352576,
        16908290,
        33423360,
        2001,
        2000,
        2000,
        1,
        4660,
    ];

    fn run(home: &std::path::Path, dir: &std::path::Path, tool: &str, args: &[&str]) -> String {
        let output = Command::new(
            home.join("bin")
                .join(format!("{tool}{}", std::env::consts::EXE_SUFFIX)),
        )
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn loader(home: &std::path::Path, dir: &std::path::Path) -> ModClassLoader {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(vec![
            home.join("jmods/java.base.jmod"),
        ])));
        loader.capture_platform_init_errors();
        for name in ["Holder", "AnnotationCaller", "BufferCaller"] {
            loader
                .define_class_bytes(&fs::read(dir.join(format!("{name}.class"))).unwrap())
                .unwrap();
        }
        loader
    }

    fn registered(loader: &ModClassLoader) -> bool {
        let keys = loader.registered_shim_keys();
        keys.iter()
            .any(|(owner, name, _)| owner == SCOPED && name == "getShortUnaligned")
            && keys
                .iter()
                .any(|(owner, name, _)| owner == UNSAFE && name == "getIntUnaligned")
    }

    #[test]
    #[ignore = "set MCHYPER_JDK to the JDK 21 used by the pack probe"]
    fn heap_short_reads_match_selected_jdk() {
        let home = PathBuf::from(std::env::var_os("MCHYPER_JDK").unwrap());
        let dir = std::env::temp_dir().join(format!("mchyper-heap-short-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(
            dir.join("HeapShortCalls.java"),
            oracle_source("HeapShortCalls"),
        )
        .unwrap();
        run(&home, &dir, "javac", &["-proc:none", "HeapShortCalls.java"]);
        for name in ["Missing", "Gone"] {
            fs::remove_file(dir.join(format!("{name}.class"))).unwrap();
        }
        let stock: Vec<i32> = run(&home, &dir, "java", &["-cp", ".", "HeapShortCalls"])
            .lines()
            .map(|s| s.parse().unwrap())
            .collect();
        assert_eq!(stock, STOCK);

        let mut loader = loader(&home, &dir);
        fs::remove_dir_all(dir).unwrap();
        assert!(registered(&loader));
        let mut rt = McRuntime::new();
        let calls = (1..=2)
            .map(|step| ("AnnotationCaller", step))
            .chain((1..=14).map(|step| ("BufferCaller", step)));
        for ((caller, step), expected) in calls.zip(STOCK) {
            assert_eq!(
                loader.invoke_static(caller, "probe", "(I)I", &[JValue::I32(step)], &mut rt),
                Ok(Some(JValue::I32(expected))),
                "{caller} step {step}"
            );
        }
        // The sibling char read goes through the same Scoped capability and
        // now matches stock (4660 is the last STOCK entry), and neither
        // ScopedMemoryAccess nor Buffer initialization is left in error.
        assert_eq!(
            loader.invoke_static("BufferCaller", "control", "()I", &[], &mut rt),
            Ok(Some(JValue::I32(STOCK[16])))
        );
        assert!(
            !loader
                .platform_init_errors()
                .iter()
                .any(|(owner, _)| owner == SCOPED || owner == "java/nio/Buffer"),
            "{:?}",
            loader.platform_init_errors()
        );
    }

    // Microsoft OpenJDK 21.0.13.0.2+1 on Windows x86_64: Buffer2 steps 1-8
    // (HeapByteBuffer purely through ByteBuffer), then Direct steps 1-12
    // (ScopedMemoryAccess and Unsafe unaligned calls on a byte[]). Direct
    // offsets add `UNSAFE.arrayBaseOffset(byte[].class)`: 16 on stock JDK
    // 21, 0 under the `arrayBaseOffset0` shim here, so both worlds address
    // the same element.
    const PRIMITIVE_STOCK: [i32; 24] = [
        67372044, 50462980, 287454020, 67372044, 43981, 1074397184, 1643, 201, 2241348, 287453952,
        67372044, 16909060, 43981, 4660, 195948557, 1145324748, -128, 287454020, 1432778632,
        -17254, 1248, 9, -1, 2,
    ];

    const PRIMITIVE_SOURCE: &str = r#"import java.nio.*;
import jdk.internal.misc.ScopedMemoryAccess;
import jdk.internal.misc.Unsafe;

class Buffer2 {
    static int fold(long v) { return (int) (v ^ (v >>> 32)); }
    static int probe(int step) {
        byte[] data = {0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15};
        switch (step) {
        case 1: { ByteBuffer b = ByteBuffer.wrap(data); return fold(b.getLong()) + b.position(); }
        case 2: { ByteBuffer b = ByteBuffer.wrap(data).order(ByteOrder.LITTLE_ENDIAN); return Float.floatToRawIntBits(b.getFloat()) + b.position(); }
        case 3: { ByteBuffer b = ByteBuffer.wrap(data); b.putInt(0, 0x11223344); return data[0]<<24 | (data[1]&0xff)<<16 | (data[2]&0xff)<<8 | (data[3]&0xff); }
        case 4: { ByteBuffer b = ByteBuffer.wrap(data).order(ByteOrder.LITTLE_ENDIAN); b.putLong(0x0102030405060708L); return fold(b.getLong(0)); }
        case 5: { ByteBuffer b = ByteBuffer.wrap(data, 2, 12).slice(); b.putChar(1, '\uABCD'); return b.getChar(1); }
        case 6: { ByteBuffer b = ByteBuffer.wrap(data); b.putDouble(0, 3.25); return fold(Double.doubleToRawLongBits(b.getDouble(0))); }
        case 7: { ByteBuffer b = ByteBuffer.wrap(data, 0, 8); try { b.putInt(6, 0x7e57); return -1; }
                  catch (IndexOutOfBoundsException e) { return (data[6]<<8 | (data[7]&0xff)) + 100; } }
        case 8: { ByteBuffer b = ByteBuffer.wrap(data).asReadOnlyBuffer(); try { b.putShort(0, (short)0x1234); return -1; }
                  catch (ReadOnlyBufferException e) { return (data[0]<<8 | (data[1]&0xff)) + 200; } }
        default: throw new AssertionError();
        }
    }
}

class Direct {
    static final ScopedMemoryAccess SCOPED = ScopedMemoryAccess.getScopedMemoryAccess();
    static final Unsafe UNSAFE = Unsafe.getUnsafe();
    static final long BASE = UNSAFE.arrayBaseOffset(byte[].class);
    static int fold(long v) { return (int) (v ^ (v >>> 32)); }
    static byte[] filled() { byte[] a = new byte[16]; for (int i=0;i<16;i++) a[i]=(byte)(i+1); return a; }
    static int[] ints() { return new int[] {0x11223344, 0x55667788}; }
    static int probe(int step) {
        byte[] a = filled();
        switch (step) {
        case 1: SCOPED.putIntUnaligned(null, a, BASE + 1, 0x11223344, true); return SCOPED.getIntUnaligned(null, a, BASE + 1, true) ^ a[1]<<24;
        case 2: SCOPED.putIntUnaligned(null, a, BASE + 2, 0x11223344, false); return SCOPED.getIntUnaligned(null, a, BASE + 2, false) ^ (a[2]&0xff);
        case 3: SCOPED.putLongUnaligned(null, a, BASE + 3, 0x0102030405060708L, true); return fold(SCOPED.getLongUnaligned(null, a, BASE + 3, true));
        case 4: SCOPED.putLongUnaligned(null, a, BASE + 4, 0x0102030405060708L, false); return fold(SCOPED.getLongUnaligned(null, a, BASE + 4, false)) ^ SCOPED.getIntUnaligned(null, a, BASE + 4, false);
        case 5: SCOPED.putShortUnaligned(null, a, BASE + 0, (short)0xABCD, true); return SCOPED.getCharUnaligned(null, a, BASE + 0, true);
        case 6: SCOPED.putCharUnaligned(null, a, BASE + 6, '\u1234', false); return SCOPED.getShortUnaligned(null, a, BASE + 6, false);
        case 7: UNSAFE.putIntUnaligned(a, BASE + 4, 0x0BADF00D, true); return SCOPED.getIntUnaligned(null, a, BASE + 4, true);
        case 8: { long v = 0x1122334455667788L; UNSAFE.putLongUnaligned(a, BASE + 0, v); return fold(UNSAFE.getLongUnaligned(a, BASE + 0)); }
        case 9: SCOPED.putByte(null, a, BASE + 5, (byte)0x80); return SCOPED.getByte(null, a, BASE + 5);
        case 10: SCOPED.putIntUnaligned(null, a, BASE + 8, 0x11223344, true); return UNSAFE.getShortUnaligned(a, BASE + 8, true) << 16 | UNSAFE.getShortUnaligned(a, BASE + 10, true);
        case 11: SCOPED.putIntUnaligned(null, a, BASE + 12, 0x55667788, false); return SCOPED.getIntUnaligned(null, a, BASE + 12, false);
        case 13: return 1000*UNSAFE.arrayIndexScale(byte[].class)+100*UNSAFE.arrayIndexScale(char[].class)
                       +10*UNSAFE.arrayIndexScale(int[].class)+UNSAFE.arrayIndexScale(long[].class);
        case 14: {byte[] b=filled(); b[9]=0; return java.util.Arrays.mismatch(a,b);}
        case 15: return "0123456789".compareTo("012345678:");
        case 16: {
            int caught=0;
            try { UNSAFE.arrayIndexScale(String.class); } catch (NoClassDefFoundError expected) { caught++; }
            try { UNSAFE.arrayIndexScale(null); } catch (NullPointerException expected) { caught++; }
            return caught;
        }
        case 12: UNSAFE.putShortUnaligned(a, BASE + 15-1, (short)0x9ABC, false); return a[14]<<8 | (a[15]&0xff);
        default: throw new AssertionError();
        }
    }
    static void failPutOutOfRange(byte[] a) { SCOPED.putIntUnaligned(null, a, BASE + 14, 0x7e57, false); }
    static int failGetRaw(byte[] a) { return SCOPED.getIntUnaligned(null, a, BASE + 0, false); }
    static int failGetWrongType(Object o) { return SCOPED.getIntUnaligned(null, o, 0, false); }
    static void failUnsafePutWrongType(Object o) { UNSAFE.putIntUnaligned(o, 0, 0x7e57, true); }
}

public class PrimitiveCalls {
    public static void main(String[] args) {
        for (int i=1;i<=8;i++) System.out.println(Buffer2.probe(i));
        for (int i=1;i<=16;i++) System.out.println(Direct.probe(i));
    }
}
"#;

    #[test]
    #[ignore = "set MCHYPER_JDK to the JDK 21 used by the pack probe"]
    fn heap_primitive_windows_match_selected_jdk() {
        let home = PathBuf::from(std::env::var_os("MCHYPER_JDK").unwrap());
        let dir = std::env::temp_dir().join(format!("mchyper-heap-prim-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("PrimitiveCalls.java"), PRIMITIVE_SOURCE).unwrap();
        run(
            &home,
            &dir,
            "javac",
            &[
                "-proc:none",
                "--add-exports",
                "java.base/jdk.internal.misc=ALL-UNNAMED",
                "PrimitiveCalls.java",
            ],
        );
        let stock: Vec<i32> = run(
            &home,
            &dir,
            "java",
            &[
                "--add-exports",
                "java.base/jdk.internal.misc=ALL-UNNAMED",
                "--add-opens",
                "java.base/jdk.internal.misc=ALL-UNNAMED",
                "-cp",
                ".",
                "PrimitiveCalls",
            ],
        )
        .lines()
        .map(|s| s.parse().unwrap())
        .collect();
        assert_eq!(stock, PRIMITIVE_STOCK);

        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(vec![
            home.join("jmods/java.base.jmod"),
        ])));
        loader.capture_platform_init_errors();
        for name in ["Buffer2", "Direct", "PrimitiveCalls"] {
            loader
                .define_class_bytes(&fs::read(dir.join(format!("{name}.class"))).unwrap())
                .unwrap();
        }
        fs::remove_dir_all(&dir).unwrap();
        assert!(registered(&loader));
        let mut rt = McRuntime::new();
        let calls = (1..=8)
            .map(|step| ("Buffer2", step))
            .chain((1..=16).map(|step| ("Direct", step)));
        for ((caller, step), expected) in calls.zip(PRIMITIVE_STOCK) {
            assert_eq!(
                loader.invoke_static(caller, "probe", "(I)I", &[JValue::I32(step)], &mut rt),
                Ok(Some(JValue::I32(expected))),
                "{caller} step {step}"
            );
        }

        // Refusals the stock JDK would turn into a raw read/write: in this
        // runtime they fail before any element changes.
        let filled = loader
            .invoke_static("Direct", "filled", "()[B", &[], &mut rt)
            .unwrap()
            .and_then(|v| v.as_ref())
            .unwrap();
        let snapshot = |rt: &McRuntime| {
            (0..16)
                .map(|i| array_elem_of(rt, filled, i).and_then(JValue::as_i32))
                .collect::<Vec<_>>()
        };
        let before = snapshot(&rt);
        let err = loader
            .invoke_static(
                "Direct",
                "failPutOutOfRange",
                "([B)V",
                &[JValue::Ref(filled)],
                &mut rt,
            )
            .unwrap_err();
        assert!(
            format!("{err:?}").contains("exceeds byte array length"),
            "{err:?}"
        );
        assert_eq!(snapshot(&rt), before, "out-of-range put must not mutate");

        let err = loader
            .invoke_static("Direct", "failGetRaw", "([B)I", &[JValue::Null], &mut rt)
            .unwrap_err();
        assert!(format!("{err:?}").contains("raw address"), "{err:?}");

        let ints = loader
            .invoke_static("Direct", "ints", "()[I", &[], &mut rt)
            .unwrap()
            .and_then(|v| v.as_ref())
            .unwrap();
        let err = loader
            .invoke_static(
                "Direct",
                "failGetWrongType",
                "(Ljava/lang/Object;)I",
                &[JValue::Ref(ints)],
                &mut rt,
            )
            .unwrap_err();
        assert!(format!("{err:?}").contains("not a byte array"), "{err:?}");
        assert_eq!(
            array_elem_of(&rt, ints, 0).and_then(JValue::as_i32),
            Some(0x11223344)
        );

        let err = loader
            .invoke_static(
                "Direct",
                "failUnsafePutWrongType",
                "(Ljava/lang/Object;)V",
                &[JValue::Ref(ints)],
                &mut rt,
            )
            .unwrap_err();
        assert!(format!("{err:?}").contains("not a byte array"), "{err:?}");
        assert_eq!(
            array_elem_of(&rt, ints, 0).and_then(JValue::as_i32),
            Some(0x11223344)
        );

        let err = loader
            .invoke_static(
                "Direct",
                "failUnsafePutWrongType",
                "(Ljava/lang/Object;)V",
                &[JValue::Null],
                &mut rt,
            )
            .unwrap_err();
        assert!(format!("{err:?}").contains("raw address"), "{err:?}");
    }
}
