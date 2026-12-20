//! Construct the same heap representation for bytecode-created and literal
//! strings. The package-private compact constructor is used by JDK replace.
use super::*;

const STRING: &str = "java/lang/String";

// Java replaces an encoded surrogate (ED A0..BF xx) as one malformed
// sequence. Rust's lossy UTF-8 conversion replaces each of its bytes.
fn decode_utf8(mut bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    while let Err(error) = std::str::from_utf8(bytes) {
        let (prefix, malformed) = bytes.split_at(error.valid_up_to());
        text.push_str(std::str::from_utf8(prefix).unwrap());
        text.push(char::REPLACEMENT_CHARACTER);
        let skip = match malformed {
            [0xed, 0xa0..=0xbf, 0x80..=0xbf, ..] => 3,
            [0xed, 0xa0..=0xbf, ..] => 2,
            _ => error.error_len().unwrap_or(malformed.len()),
        };
        bytes = &malformed[skip..];
    }
    text.push_str(std::str::from_utf8(bytes).unwrap());
    text
}

fn finish(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    args: &[JValue],
    text: String,
) -> Result<Option<JValue>, ClassLoadError> {
    let receiver = recv_handle(args)?;
    // Heap `JavaString` objects report `CLASS_STRING`; a loaded
    // `java/lang/String` class carries its loader-assigned id instead.
    let class = loader
        .class_id_of(STRING)
        .unwrap_or(crate::heap::CLASS_STRING);
    rt.heap
        .initialize_string(receiver, class, text)
        .map_err(|e| format!("String initialization: {e:?}"))?;
    Ok(None)
}

fn bytes_arg(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    args: &[JValue],
    index: usize,
) -> Result<Vec<u8>, ClassLoadError> {
    let handle = recv_handle(args.get(index..).unwrap_or_default())
        .map_err(|_| loader.implicit_exception("java/lang/NullPointerException", rt))?;
    let len = array_len_of(rt, handle).ok_or_else(|| "expected byte array".to_owned())?;
    (0..len)
        .map(|i| {
            array_elem_of(rt, handle, i)
                .and_then(JValue::as_i32)
                .map(|v| v as u8)
                .ok_or_else(|| "invalid byte element".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(ClassLoadError::from)
}

fn checked_range(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    start: i32,
    slice_len: usize,
    count: i32,
) -> Result<(usize, usize), ClassLoadError> {
    if start < 0 || count < 0 || i64::from(start) + i64::from(count) > slice_len as i64 {
        return Err(loader.implicit_exception("java/lang/StringIndexOutOfBoundsException", rt));
    }
    Ok((start as usize, start as usize + count as usize))
}

fn decode_coder(bytes: &[u8], coder: i32) -> Result<String, String> {
    match coder {
        0 => Ok(bytes.iter().map(|b| char::from(*b)).collect()),
        1 if bytes.len().is_multiple_of(2) => {
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect();
            String::from_utf16(&units).map_err(|_| "unpaired UTF-16 surrogate in String".to_owned())
        }
        _ => Err(format!("unsupported String coder {coder}")),
    }
}

fn charset_text(charset: Option<&str>, bytes: &[u8]) -> Result<String, String> {
    match charset {
        Some("sun/nio/cs/UTF_8") => Ok(decode_utf8(bytes)),
        Some("sun/nio/cs/ISO_8859_1") => Ok(bytes.iter().map(|b| char::from(*b)).collect()),
        Some("sun/nio/cs/US_ASCII") => Ok(bytes
            .iter()
            .map(|b| {
                if *b < 128 {
                    char::from(*b)
                } else {
                    char::REPLACEMENT_CHARACTER
                }
            })
            .collect()),
        other => Err(format!("unsupported String charset {other:?}")),
    }
}

fn array_i32s(rt: &McRuntime, handle: ObjHandle) -> Result<Vec<i32>, String> {
    let len = array_len_of(rt, handle).ok_or_else(|| "expected array".to_owned())?;
    (0..len)
        .map(|i| {
            array_elem_of(rt, handle, i)
                .and_then(JValue::as_i32)
                .ok_or_else(|| "invalid array element".to_owned())
        })
        .collect()
}

/// Text of a (possibly not yet materialized) `java/lang/String` argument:
/// the heap payload when present, otherwise the stock `value`/`coder`
/// fields of an instance produced by unshimmed JDK bytecode.
fn instance_string_text(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    handle: ObjHandle,
) -> Result<String, ClassLoadError> {
    if let Some(text) = heap_string(rt, JValue::Ref(handle)) {
        return Ok(text);
    }
    let value_slot = loader
        .field_slot_by_name(STRING, "value")
        .ok_or_else(|| "missing String.value field".to_owned())?;
    let coder_slot = loader
        .field_slot_by_name(STRING, "coder")
        .ok_or_else(|| "missing String.coder field".to_owned())?;
    let value = rt
        .heap
        .get_field(handle, value_slot)
        .map_err(|e| format!("String value field: {e:?}"))?;
    let array = value
        .as_ref()
        .filter(|h| !h.is_null())
        .ok_or_else(|| "missing String value array".to_owned())?;
    let coder = rt
        .heap
        .get_field(handle, coder_slot)
        .ok()
        .and_then(|v| v.as_i32())
        .ok_or_else(|| "invalid String coder field".to_owned())?;
    decode_coder(&byte_values(rt, array)?, coder).map_err(ClassLoadError::from)
}

fn byte_values(rt: &McRuntime, handle: ObjHandle) -> Result<Vec<u8>, String> {
    array_i32s(rt, handle).map(|values| values.into_iter().map(|v| v as u8).collect())
}

/// Text of a `StringBuilder`/`StringBuffer` argument. Shim-built builders
/// keep their units in `ShimState`; builders produced by real JDK bytecode
/// (e.g. `StringBuffer` inside `StringWriter`) keep the stock
/// `value`/`coder`/`count` fields, decoded exactly as the stock
/// `String(AbstractStringBuilder, Void)` constructor does.
fn builder_text(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    handle: ObjHandle,
) -> Result<String, ClassLoadError> {
    let shim_units = lock(state).builders.get(&handle.0).cloned();
    if let Some(units) = shim_units {
        return String::from_utf16(&units)
            .map_err(|_| "unpaired UTF-16 surrogate in String".to_owned().into());
    }
    let value_slot = loader
        .field_slot_by_name("java/lang/AbstractStringBuilder", "value")
        .ok_or_else(|| "missing AbstractStringBuilder.value field".to_owned())?;
    let coder_slot = loader
        .field_slot_by_name("java/lang/AbstractStringBuilder", "coder")
        .ok_or_else(|| "missing AbstractStringBuilder.coder field".to_owned())?;
    let count_slot = loader
        .field_slot_by_name("java/lang/AbstractStringBuilder", "count")
        .ok_or_else(|| "missing AbstractStringBuilder.count field".to_owned())?;
    let value = rt
        .heap
        .get_field(handle, value_slot)
        .map_err(|e| format!("builder value field: {e:?}"))?;
    let array = value
        .as_ref()
        .filter(|h| !h.is_null())
        .ok_or_else(|| "missing builder value array".to_owned())?;
    let count = rt
        .heap
        .get_field(handle, count_slot)
        .ok()
        .and_then(|v| v.as_i32())
        .ok_or_else(|| "invalid builder count field".to_owned())?;
    let coder = rt
        .heap
        .get_field(handle, coder_slot)
        .ok()
        .and_then(|v| v.as_i32())
        .ok_or_else(|| "invalid builder coder field".to_owned())?;
    if count < 0 {
        return Err("negative builder count".to_owned().into());
    }
    let bytes = byte_values(rt, array)?;
    match coder {
        0 => {
            let count = count as usize;
            if count > bytes.len() {
                return Err("builder count exceeds value array".to_owned().into());
            }
            Ok(bytes[..count].iter().map(|b| char::from(*b)).collect())
        }
        1 => {
            let byte_count = 2 * count as usize;
            if byte_count > bytes.len() {
                return Err("builder count exceeds value array".to_owned().into());
            }
            decode_coder(&bytes[..byte_count], 1).map_err(ClassLoadError::from)
        }
        _ => Err(format!("unsupported builder coder {coder}").into()),
    }
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for (desc, ranged) in [
        ("([BLjava/nio/charset/Charset;)V", false),
        ("([BIILjava/nio/charset/Charset;)V", true),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            STRING,
            "<init>",
            desc,
            move |loader, _, rt, args| {
                let receiver = recv_handle(args)?;
                let class = loader
                    .class_id_of(STRING)
                    .unwrap_or(crate::heap::CLASS_STRING);
                let charset =
                    recv_handle(args.get(if ranged { 4 } else { 2 }..).unwrap_or_default())
                        .map_err(|_| {
                            loader.implicit_exception("java/lang/NullPointerException", rt)
                        })?;
                let array = recv_handle(&args[1..])
                    .map_err(|_| loader.implicit_exception("java/lang/NullPointerException", rt))?;
                if rt.heap.class_id_of(array) != Some(crate::classloader::CLASS_ARRAY_BYTE) {
                    return Err("String requires a byte array".to_owned().into());
                }
                let len = array_len_of(rt, array).ok_or_else(|| "missing byte array".to_owned())?;
                let (start, end) = if ranged {
                    let start = i32_arg(args, 2)?;
                    let size = i32_arg(args, 3)?;
                    if start < 0 || size < 0 || start as usize + size as usize > len {
                        return Err(loader
                            .implicit_exception("java/lang/StringIndexOutOfBoundsException", rt));
                    }
                    (start as usize, start as usize + size as usize)
                } else {
                    (0, len)
                };
                let bytes = (start..end)
                    .map(|i| {
                        array_elem_of(rt, array, i)
                            .and_then(JValue::as_i32)
                            .map(|v| v as u8)
                            .ok_or_else(|| "invalid byte element".to_owned())
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let text =
                    charset_text(loader.class_name_of_handle(charset, rt).as_deref(), &bytes)?;
                rt.heap
                    .initialize_string(receiver, class, text)
                    .map_err(|e| format!("String initialization: {e:?}"))?;
                Ok(None)
            },
        );
    }
    for desc in ["([C)V", "([CII)V", "([CIILjava/lang/Void;)V", "([BB)V"] {
        reg_ctx(
            loader,
            state,
            count,
            STRING,
            "<init>",
            desc,
            move |loader, _, rt, args| {
                let receiver = recv_handle(args)?;
                let class = loader
                    .class_id_of(STRING)
                    .unwrap_or(crate::heap::CLASS_STRING);
                let array = recv_handle(&args[1..])
                    .map_err(|_| loader.implicit_exception("java/lang/NullPointerException", rt))?;
                let len = array_len_of(rt, array)
                    .ok_or_else(|| "expected String backing array".to_owned())?;
                let (start, end) = if desc == "([CII)V" || desc == "([CIILjava/lang/Void;)V" {
                    let offset = i32_arg(args, 2)?;
                    let size = i32_arg(args, 3)?;
                    if offset < 0 || size < 0 || offset as usize + size as usize > len {
                        return Err(loader
                            .implicit_exception("java/lang/StringIndexOutOfBoundsException", rt));
                    }
                    (offset as usize, offset as usize + size as usize)
                } else {
                    (0, len)
                };
                let units = (start..end)
                    .map(|i| {
                        array_elem_of(rt, array, i)
                            .and_then(JValue::as_i32)
                            .map(|n| n as u16)
                            .ok_or_else(|| "invalid String array element".to_owned())
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let units = if desc == "([BB)V" {
                    match i32_arg(args, 2)? {
                        0 => units.into_iter().map(|n| n & 0xff).collect(),
                        1 if len.is_multiple_of(2) => units
                            .chunks_exact(2)
                            .map(|p| u16::from_le_bytes([p[0] as u8, p[1] as u8]))
                            .collect(),
                        _ => return Err("invalid compact String encoding".to_owned().into()),
                    }
                } else {
                    units
                };
                let text = String::from_utf16(&units)
                    .map_err(|_| "unpaired UTF-16 surrogate in String".to_owned())?;
                rt.heap
                    .initialize_string(receiver, class, text)
                    .map_err(|e| format!("String initialization: {e:?}"))?;
                Ok(None)
            },
        );
    }
    // `String(byte[] bytes, int hibyte, int offset, int count)`. Stock JDK
    // internals such as FloatToDecimal/DoubleToDecimal build their result
    // this way (hibyte 0, offset 0), so the result must materialize here
    // rather than as a field-only instance.
    reg_ctx(
        loader,
        state,
        count,
        STRING,
        "<init>",
        "([BIII)V",
        |loader, _, rt, args| {
            let bytes = bytes_arg(loader, rt, args, 1)?;
            let hibyte = i32_arg(args, 2)?;
            let (start, end) = checked_range(
                loader,
                rt,
                i32_arg(args, 3)?,
                bytes.len(),
                i32_arg(args, 4)?,
            )?;
            let units: Vec<u16> = (start..end)
                .map(|i| (((hibyte as u8) as u16) << 8) | u16::from(bytes[i]))
                .collect();
            let text = String::from_utf16(&units)
                .map_err(|_| "unpaired UTF-16 surrogate in String".to_owned())?;
            finish(loader, rt, args, text)
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        STRING,
        "<init>",
        "()V",
        |loader, _, rt, args| finish(loader, rt, args, String::new()),
    );
    reg_ctx(
        loader,
        state,
        count,
        STRING,
        "<init>",
        "(Ljava/lang/String;)V",
        |loader, _, rt, args| {
            let source = recv_handle(args.get(1..).unwrap_or_default())
                .map_err(|_| loader.implicit_exception("java/lang/NullPointerException", rt))?;
            let text = instance_string_text(loader, rt, source)?;
            finish(loader, rt, args, text)
        },
    );
    for desc in [
        "(Ljava/lang/StringBuilder;)V",
        "(Ljava/lang/StringBuffer;)V",
        "(Ljava/lang/AbstractStringBuilder;Ljava/lang/Void;)V",
    ] {
        reg_ctx(
            loader,
            state,
            count,
            STRING,
            "<init>",
            desc,
            |loader, state, rt, args| {
                let source = recv_handle(args.get(1..).unwrap_or_default())
                    .map_err(|_| loader.implicit_exception("java/lang/NullPointerException", rt))?;
                let text = builder_text(loader, state, rt, source)?;
                finish(loader, rt, args, text)
            },
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        STRING,
        "<init>",
        "([III)V",
        |loader, _, rt, args| {
            let source = recv_handle(args.get(1..).unwrap_or_default())
                .map_err(|_| loader.implicit_exception("java/lang/NullPointerException", rt))?;
            let len =
                array_len_of(rt, source).ok_or_else(|| "expected code point array".to_owned())?;
            let (start, end) =
                checked_range(loader, rt, i32_arg(args, 2)?, len, i32_arg(args, 3)?)?;
            let mut text = String::with_capacity(end - start);
            for i in start..end {
                let code_point = array_elem_of(rt, source, i)
                    .and_then(JValue::as_i32)
                    .ok_or_else(|| "invalid code point element".to_owned())?;
                let ch = u32::try_from(code_point)
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or_else(|| {
                        loader.implicit_exception("java/lang/IllegalArgumentException", rt)
                    })?;
                text.push(ch);
            }
            finish(loader, rt, args, text)
        },
    );
    // Private stock delegate used by the public charset constructors.
    reg_ctx(
        loader,
        state,
        count,
        STRING,
        "<init>",
        "(Ljava/nio/charset/Charset;[BII)V",
        |loader, _, rt, args| {
            let charset = recv_handle(args.get(1..).unwrap_or_default())
                .map_err(|_| loader.implicit_exception("java/lang/NullPointerException", rt))?;
            let bytes = bytes_arg(loader, rt, args, 2)?;
            let (start, end) = checked_range(
                loader,
                rt,
                i32_arg(args, 3)?,
                bytes.len(),
                i32_arg(args, 4)?,
            )?;
            let text = charset_text(
                loader.class_name_of_handle(charset, rt).as_deref(),
                &bytes[start..end],
            )?;
            finish(loader, rt, args, text)
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (ModClassLoader, McRuntime) {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        (loader, McRuntime::new())
    }

    #[test]
    #[ignore = "requires MCHYPER_JDK"]
    fn configuration_numbers_round_trip_on_selected_jdk() {
        let (mut loader, mut rt) = setup();
        let home = std::path::PathBuf::from(std::env::var_os("MCHYPER_JDK").unwrap());
        loader.set_platform_index(Arc::new(
            crate::platform_loader::PlatformClassIndex::from_jars(vec![
                home.join("jmods/java.base.jmod"),
            ]),
        ));
        loader.capture_platform_init_errors();
        for (value, expected) in [
            (1.0, "1.0"),
            (1.5, "1.5"),
            (0.15, "0.15"),
            (0.25, "0.25"),
            (-0.0, "-0.0"),
            (0.1, "0.1"),
            (3.5e-6, "3.5E-6"),
        ] {
            let string = loader
                .invoke_static(
                    "java/lang/Float",
                    "toString",
                    "(F)Ljava/lang/String;",
                    &[JValue::F64(f64::from(value as f32))],
                    &mut rt,
                )
                .unwrap()
                .unwrap();
            assert_eq!(heap_string(&rt, string).as_deref(), Some(expected));
            let parsed = loader.invoke_static(
                "java/lang/Float",
                "parseFloat",
                "(Ljava/lang/String;)F",
                &[string],
                &mut rt,
            );
            assert_eq!(parsed.unwrap(), Some(JValue::F64(f64::from(value as f32))));
        }
        let invalid = JValue::Ref(rt.heap.alloc_string("0.0.0"));
        assert_java_exception(
            loader
                .invoke_static(
                    "java/lang/Float",
                    "parseFloat",
                    "(Ljava/lang/String;)F",
                    &[invalid],
                    &mut rt,
                )
                .unwrap_err(),
            "java/lang/NumberFormatException",
        );
        assert!(
            loader.platform_init_errors().is_empty(),
            "{:?}",
            loader.platform_init_errors()
        );
    }

    fn array(loader: &mut ModClassLoader, rt: &mut McRuntime, values: &[i32]) -> JValue {
        let elements: Vec<JValue> = values.iter().map(|v| JValue::I32(*v)).collect();
        JValue::Ref(loader.alloc_object_array(rt, &elements))
    }

    fn construct(
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        descriptor: &str,
        args: &[JValue],
    ) -> Result<ObjHandle, ClassLoadError> {
        let class = loader
            .class_id_of(STRING)
            .unwrap_or(crate::heap::CLASS_STRING);
        let handle = rt.heap.alloc_instance(class, 4);
        loader.invoke_constructor(handle, STRING, descriptor, args, rt)?;
        Ok(handle)
    }

    fn text_and_length(
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        handle: ObjHandle,
    ) -> (String, i32) {
        let length = loader
            .invoke_virtual(handle, "length", "()I", &[], rt)
            .unwrap()
            .unwrap()
            .as_i32()
            .unwrap();
        (heap_string(rt, JValue::Ref(handle)).unwrap(), length)
    }

    fn assert_java_exception(error: ClassLoadError, class: &str) {
        assert!(
            matches!(error, ClassLoadError::JavaException { class: ref c, .. } if c == class),
            "expected {class}, got {error:?}"
        );
    }

    #[test]
    fn byte_hibyte_ctor_materializes_both_supplier_shapes() {
        let (mut loader, mut rt) = setup();
        // FloatToDecimal.charsToString shape: hibyte 0, offset 0.
        let digits = array(
            &mut loader,
            &mut rt,
            &[b'1' as i32, b'.' as i32, b'5' as i32, b'0' as i32],
        );
        let handle = construct(
            &mut loader,
            &mut rt,
            "([BIII)V",
            &[digits, JValue::I32(0), JValue::I32(0), JValue::I32(4)],
        )
        .unwrap();
        assert_eq!(
            text_and_length(&mut loader, &mut rt, handle),
            ("1.50".to_owned(), 4)
        );
        // Independent caller shape: nonzero hibyte and offset.
        let bytes = array(&mut loader, &mut rt, &[9, 0, 65]);
        let handle = construct(
            &mut loader,
            &mut rt,
            "([BIII)V",
            &[bytes, JValue::I32(1), JValue::I32(1), JValue::I32(2)],
        )
        .unwrap();
        assert_eq!(
            text_and_length(&mut loader, &mut rt, handle),
            ("\u{100}\u{141}".to_owned(), 2)
        );
        // Hibyte is a Java byte: 256 truncates to 0, as on stock JDK 21.
        let bytes = array(&mut loader, &mut rt, &[65]);
        let handle = construct(
            &mut loader,
            &mut rt,
            "([BIII)V",
            &[bytes, JValue::I32(256), JValue::I32(0), JValue::I32(1)],
        )
        .unwrap();
        assert_eq!(
            text_and_length(&mut loader, &mut rt, handle),
            ("A".to_owned(), 1)
        );
    }

    #[test]
    fn byte_hibyte_ctor_rejects_null_and_out_of_range() {
        let (mut loader, mut rt) = setup();
        let error = construct(
            &mut loader,
            &mut rt,
            "([BIII)V",
            &[JValue::Null, JValue::I32(0), JValue::I32(0), JValue::I32(0)],
        )
        .unwrap_err();
        assert_java_exception(error, "java/lang/NullPointerException");
        let bytes = array(&mut loader, &mut rt, &[1]);
        let error = construct(
            &mut loader,
            &mut rt,
            "([BIII)V",
            &[bytes, JValue::I32(0), JValue::I32(0), JValue::I32(2)],
        )
        .unwrap_err();
        assert_java_exception(error, "java/lang/StringIndexOutOfBoundsException");
        let error = construct(
            &mut loader,
            &mut rt,
            "([BIII)V",
            &[
                bytes.clone(),
                JValue::I32(0),
                JValue::I32(0),
                JValue::I32(-1),
            ],
        )
        .unwrap_err();
        assert_java_exception(error, "java/lang/StringIndexOutOfBoundsException");
    }

    #[test]
    fn empty_copy_and_code_point_ctors_materialize() {
        let (mut loader, mut rt) = setup();
        let handle = construct(&mut loader, &mut rt, "()V", &[]).unwrap();
        assert_eq!(
            text_and_length(&mut loader, &mut rt, handle),
            (String::new(), 0)
        );
        let original = JValue::Ref(rt.heap.alloc_string("héllo"));
        let handle = construct(&mut loader, &mut rt, "(Ljava/lang/String;)V", &[original]).unwrap();
        assert_eq!(
            text_and_length(&mut loader, &mut rt, handle),
            ("héllo".to_owned(), 5)
        );
        let error = construct(
            &mut loader,
            &mut rt,
            "(Ljava/lang/String;)V",
            &[JValue::Null],
        )
        .unwrap_err();
        assert_java_exception(error, "java/lang/NullPointerException");
        let points = array(&mut loader, &mut rt, &[0x41, 0x1F600, 0xE9]);
        let handle = construct(
            &mut loader,
            &mut rt,
            "([III)V",
            &[points, JValue::I32(0), JValue::I32(3)],
        )
        .unwrap();
        assert_eq!(
            text_and_length(&mut loader, &mut rt, handle),
            ("A\u{1F600}é".to_owned(), 4)
        );
        let bad = array(&mut loader, &mut rt, &[0x110000]);
        let error = construct(
            &mut loader,
            &mut rt,
            "([III)V",
            &[bad, JValue::I32(0), JValue::I32(1)],
        )
        .unwrap_err();
        assert_java_exception(error, "java/lang/IllegalArgumentException");
    }

    #[test]
    fn builder_ctors_materialize_from_shim_builder() {
        let (mut loader, mut rt) = setup();
        let builder_class = loader
            .class_id_of("java/lang/StringBuilder")
            .unwrap_or(ClassId::OBJECT);
        let builder = rt.heap.alloc_instance(builder_class, 0);
        let initial = JValue::Ref(rt.heap.alloc_string("héllo"));
        loader
            .invoke_constructor(
                builder,
                "java/lang/StringBuilder",
                "(Ljava/lang/String;)V",
                &[initial],
                &mut rt,
            )
            .unwrap();
        for (descriptor, args) in [
            ("(Ljava/lang/StringBuilder;)V", vec![JValue::Ref(builder)]),
            (
                "(Ljava/lang/AbstractStringBuilder;Ljava/lang/Void;)V",
                vec![JValue::Ref(builder), JValue::Null],
            ),
        ] {
            let handle = construct(&mut loader, &mut rt, descriptor, &args).unwrap();
            assert_eq!(
                text_and_length(&mut loader, &mut rt, handle),
                ("héllo".to_owned(), 5),
                "{descriptor}"
            );
        }
        let error = construct(
            &mut loader,
            &mut rt,
            "(Ljava/lang/AbstractStringBuilder;Ljava/lang/Void;)V",
            &[JValue::Null, JValue::Null],
        )
        .unwrap_err();
        assert_java_exception(error, "java/lang/NullPointerException");
    }

    #[test]
    fn char_void_ctor_matches_ranged_char_ctor() {
        let (mut loader, mut rt) = setup();
        let chars = array(
            &mut loader,
            &mut rt,
            &[b'a' as i32, b'b' as i32, b'c' as i32],
        );
        let handle = construct(
            &mut loader,
            &mut rt,
            "([CIILjava/lang/Void;)V",
            &[chars, JValue::I32(1), JValue::I32(2), JValue::Null],
        )
        .unwrap();
        assert_eq!(
            text_and_length(&mut loader, &mut rt, handle),
            ("bc".to_owned(), 2)
        );
    }
}
