//! JDK 21 `HeapByteBuffer.getShort` reads two bytes of its own heap array.
//!
//! The original bytecode loads them through `Buffer.SCOPED_MEMORY_ACCESS`, which
//! stays null here because `ScopedMemoryAccess.<clinit>` needs the VM-registered
//! natives behind `registerNatives`. Only that final unaligned load is native:
//! the index step still runs the original `Buffer.nextGetIndex` or
//! `Buffer.checkIndex` bytecode, so position updates, `BufferUnderflowException`
//! and the `IndexOutOfBoundsException` message come from the pinned JDK.
//! Segment-backed buffers need session liveness checks and are refused before
//! any state changes. Direct buffers never reach this class.
use super::*;
use crate::classloader::CLASS_ARRAY_BYTE;

const HEAP: &str = "java/nio/HeapByteBuffer";

/// The bounded array window a heap buffer reads from.
struct Backing {
    array: ObjHandle,
    offset: usize,
    big_endian: bool,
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
        big_endian: field(loader, rt, buffer, "bigEndian")?.as_i32() != Some(0),
    })
}

fn load(
    rt: &McRuntime,
    backing: &Backing,
    index: Option<JValue>,
) -> Result<JValue, ClassLoadError> {
    let at = index
        .and_then(JValue::as_i32)
        .and_then(|i| usize::try_from(i).ok())
        .ok_or_else(|| {
            ClassLoadError::NativeBridgeError(format!("{HEAP} index check returned no index"))
        })?
        + backing.offset;
    // The interpreter stores array elements as ints; a JVM bastore keeps the low byte.
    let byte = |i: usize| {
        array_elem_of(rt, backing.array, i)
            .and_then(JValue::as_i32)
            .map(|b| b as u8)
            .ok_or_else(|| {
                ClassLoadError::NativeBridgeError(format!("{HEAP} byte {i} is outside hb"))
            })
    };
    let pair = [byte(at)?, byte(at + 1)?];
    let value = if backing.big_endian {
        i16::from_be_bytes(pair)
    } else {
        i16::from_le_bytes(pair)
    };
    Ok(JValue::I32(i32::from(value)))
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg_ctx(
        loader,
        state,
        count,
        HEAP,
        "getShort",
        "()S",
        |loader, _, rt, args| {
            let buffer = recv_handle(args)?;
            let backing = backing(loader, rt, buffer)?;
            let index =
                loader.invoke_virtual(buffer, "nextGetIndex", "(I)I", &[JValue::I32(2)], rt)?;
            load(rt, &backing, index).map(Some)
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        HEAP,
        "getShort",
        "(I)S",
        |loader, _, rt, args| {
            let buffer = recv_handle(args)?;
            let backing = backing(loader, rt, buffer)?;
            let index = loader.invoke_virtual(
                buffer,
                "checkIndex",
                "(II)I",
                &[JValue::I32(i32_arg(args, 1)?), JValue::I32(2)],
                rt,
            )?;
            load(rt, &backing, index).map(Some)
        },
    );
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
        loader
            .registered_shim_keys()
            .iter()
            .any(|(owner, name, _)| owner == HEAP && name == "getShort")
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
        // The unbound getChar path must still expose the missing native.
        let err = loader
            .invoke_static("BufferCaller", "control", "()I", &[], &mut rt)
            .unwrap_err();
        assert!(format!("{err:?}").contains("getCharUnaligned"), "{err:?}");
    }
}
