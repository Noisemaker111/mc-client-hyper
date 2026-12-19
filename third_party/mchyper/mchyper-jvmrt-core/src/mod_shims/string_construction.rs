//! Construct the same heap representation for bytecode-created and literal
//! strings. The package-private compact constructor is used by JDK replace.
use super::*;

const STRING: &str = "java/lang/String";

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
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
                        1 if len % 2 == 0 => units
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
