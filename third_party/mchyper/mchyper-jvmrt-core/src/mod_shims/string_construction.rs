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
                    .ok_or_else(|| "missing String class".to_owned())?;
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
                let text = match loader.class_name_of_handle(charset, rt).as_deref() {
                    Some("sun/nio/cs/UTF_8") => decode_utf8(&bytes),
                    Some("sun/nio/cs/ISO_8859_1") => bytes.into_iter().map(char::from).collect(),
                    Some("sun/nio/cs/US_ASCII") => bytes
                        .into_iter()
                        .map(|b| {
                            if b < 128 {
                                char::from(b)
                            } else {
                                char::REPLACEMENT_CHARACTER
                            }
                        })
                        .collect(),
                    other => return Err(format!("unsupported String charset {other:?}").into()),
                };
                rt.heap
                    .initialize_string(receiver, class, text)
                    .map_err(|e| format!("String initialization: {e:?}"))?;
                Ok(None)
            },
        );
    }
    for desc in ["([C)V", "([CII)V", "([BB)V"] {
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
                    .ok_or_else(|| "missing String class".to_owned())?;
                let array = recv_handle(&args[1..])
                    .map_err(|_| loader.implicit_exception("java/lang/NullPointerException", rt))?;
                let len = array_len_of(rt, array)
                    .ok_or_else(|| "expected String backing array".to_owned())?;
                let (start, end) = if desc == "([CII)V" {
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
}
