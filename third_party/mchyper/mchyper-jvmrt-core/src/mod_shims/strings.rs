//! Shims standing in for `String`.

use super::*;
use crate::mod_shims::streams::alloc_stream;

pub(super) fn format_f64(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_owned()
    } else if value.is_infinite() {
        if value > 0.0 {
            "Infinity".to_owned()
        } else {
            "-Infinity".to_owned()
        }
    } else if value.fract() == 0.0 && value.abs() < 1.0e15 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

pub(super) fn format_integer_arg(state: &ShimState, value: JValue) -> Option<i64> {
    match value {
        JValue::I32(v) => Some(i64::from(v)),
        JValue::I64(v) => Some(v),
        JValue::F64(v) => Some(v as i64),
        JValue::Ref(handle) => state
            .boxed_numbers.boxed
            .get(&handle.0)
            .and_then(|inner| format_integer_arg(state, *inner)),
        JValue::Null => None,
    }
}

pub(super) fn format_float_arg(state: &ShimState, value: JValue) -> Option<f64> {
    match value {
        JValue::I32(v) => Some(f64::from(v)),
        JValue::I64(v) => Some(v as f64),
        JValue::F64(v) => Some(v),
        JValue::Ref(handle) => state
            .boxed_numbers.boxed
            .get(&handle.0)
            .and_then(|inner| format_float_arg(state, *inner)),
        JValue::Null => None,
    }
}

pub(super) fn group_decimal_integer(text: &str) -> String {
    let (sign, body) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let (integer, fraction) = body.split_once('.').unwrap_or((body, ""));
    let mut grouped = String::new();
    for (index, ch) in integer.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let integer: String = grouped.chars().rev().collect();
    if fraction.is_empty() {
        format!("{sign}{integer}")
    } else {
        format!("{sign}{integer}.{fraction}")
    }
}

pub(super) fn pad_formatted(text: String, width: usize, left: bool, zero: bool) -> String {
    let len = text.chars().count();
    if width <= len {
        return text;
    }
    let pad = width - len;
    if left {
        format!("{text}{}", " ".repeat(pad))
    } else if zero {
        if let Some(rest) = text.strip_prefix('-') {
            format!("-{}{rest}", "0".repeat(pad))
        } else if let Some(rest) = text.strip_prefix('+') {
            format!("+{}{rest}", "0".repeat(pad))
        } else {
            format!("{}{text}", "0".repeat(pad))
        }
    } else {
        format!("{}{text}", " ".repeat(pad))
    }
}

pub(super) fn java_string_format(
    rt: &McRuntime,
    state: &ShimState,
    format: &str,
    args: &[JValue],
) -> Result<String, String> {
    let mut chars = format.chars().peekable();
    let mut out = String::new();
    let mut arg_index = 0_usize;
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            Some('%') => {
                chars.next();
                out.push('%');
                continue;
            }
            Some('n') => {
                chars.next();
                out.push('\n');
                continue;
            }
            None => return Err("incomplete format specifier".to_owned()),
            _ => {}
        }
        let mut flags = String::new();
        while let Some(flag) = chars.peek().copied() {
            if matches!(flag, '-' | '+' | ' ' | '0' | ',' | '(' | '#') {
                flags.push(flag);
                chars.next();
            } else {
                break;
            }
        }
        let mut width_text = String::new();
        while let Some(digit) = chars.peek().copied() {
            if digit.is_ascii_digit() {
                width_text.push(digit);
                chars.next();
            } else {
                break;
            }
        }
        let width: usize = width_text.parse().unwrap_or(0);
        let mut precision: Option<usize> = None;
        if chars.peek() == Some(&'.') {
            chars.next();
            let mut precision_text = String::new();
            while let Some(digit) = chars.peek().copied() {
                if digit.is_ascii_digit() {
                    precision_text.push(digit);
                    chars.next();
                } else {
                    break;
                }
            }
            precision = Some(precision_text.parse().unwrap_or(0));
        }
        let conversion = chars
            .next()
            .ok_or_else(|| "incomplete format specifier".to_owned())?;
        let value = args.get(arg_index).copied().unwrap_or(JValue::Null);
        arg_index += 1;
        let left = flags.contains('-');
        let zero = flags.contains('0');
        let formatted = match conversion {
            's' | 'S' => {
                let mut text = stringify(rt, state, value);
                if let Some(limit) = precision {
                    text = text.chars().take(limit).collect();
                }
                if conversion == 'S' {
                    text.to_uppercase()
                } else {
                    text
                }
            }
            'd' => {
                let integer = format_integer_arg(state, value)
                    .ok_or_else(|| format!("%d argument is not integral: {value:?}"))?;
                if flags.contains('+') && integer >= 0 {
                    format!("+{integer}")
                } else if flags.contains(' ') && integer >= 0 {
                    format!(" {integer}")
                } else {
                    integer.to_string()
                }
            }
            'f' => {
                let float = format_float_arg(state, value)
                    .ok_or_else(|| format!("%f argument is not numeric: {value:?}"))?;
                let digits = precision.unwrap_or(6);
                let mut text = format!("{float:.digits$}");
                if flags.contains(',') {
                    text = group_decimal_integer(&text);
                }
                if flags.contains('+') && !text.starts_with('-') {
                    text.insert(0, '+');
                } else if flags.contains(' ') && !text.starts_with('-') {
                    text.insert(0, ' ');
                }
                text
            }
            'x' | 'X' => {
                let integer = format_integer_arg(state, value)
                    .ok_or_else(|| format!("%x argument is not integral: {value:?}"))?;
                let text = if integer < 0 {
                    format!("{:x}", integer as u64)
                } else {
                    format!("{integer:x}")
                };
                if conversion == 'X' {
                    text.to_uppercase()
                } else {
                    text
                }
            }
            'b' | 'B' => {
                let truth = match value {
                    JValue::Null => false,
                    JValue::Ref(handle) => match state.boxed_numbers.boxed.get(&handle.0) {
                        Some(JValue::I32(v)) => *v != 0,
                        Some(_) => true,
                        None => true,
                    },
                    _ => true,
                };
                let text = if truth { "true" } else { "false" };
                if conversion == 'B' {
                    text.to_uppercase()
                } else {
                    text.to_owned()
                }
            }
            'c' | 'C' => {
                let code = format_integer_arg(state, value).unwrap_or(-1);
                let text = if code >= 0 {
                    char::from_u32(code as u32)
                        .unwrap_or('\u{fffd}')
                        .to_string()
                } else {
                    stringify(rt, state, value)
                        .chars()
                        .next()
                        .unwrap_or('\u{fffd}')
                        .to_string()
                };
                if conversion == 'C' {
                    text.to_uppercase()
                } else {
                    text
                }
            }
            other => {
                return Err(format!("unsupported format conversion %{other}"));
            }
        };
        out.push_str(&pad_formatted(formatted, width, left, zero));
    }
    Ok(out)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg_ctx(loader, state, count, "java/lang/String", "charAt", "(I)C", |loader, _, rt, args| {
        let receiver = recv_handle(args)?;
        let index = i32_arg(args, 1)?;
        let text = rt.heap.java_string(receiver).map_err(|_| "charAt on non-string".to_owned())?;
        let unit = usize::try_from(index).ok().and_then(|i| text.encode_utf16().nth(i));
        unit.map(|c| Some(JValue::I32(i32::from(c))))
            .ok_or_else(|| loader.implicit_exception("java/lang/StringIndexOutOfBoundsException", rt))
    });
    reg_ctx(loader, state, count, "java/lang/String", "length", "()I", |loader, _, rt, args| {
        let receiver = recv_handle(args)?;
        let text = heap_string(rt, JValue::Ref(receiver))
            .ok_or_else(|| format!("length on non-string {:?}", loader.class_name_of_handle(receiver, rt)))?;
        Ok(Some(JValue::I32(text.encode_utf16().count() as i32)))
    });
    reg(loader, state, count, "java/lang/String", "isEmpty", "()Z", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null))
            .ok_or_else(|| "isEmpty on non-string".to_owned())?;
        Ok(Some(JValue::I32(i32::from(text.is_empty()))))
    });
    reg(loader, state, count, "java/lang/String", "isBlank", "()Z", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null))
            .ok_or_else(|| "isBlank on non-string".to_owned())?;
        Ok(Some(JValue::I32(i32::from(text.trim().is_empty()))))
    });
    reg(loader, state, count, "java/lang/String", "strip", "()Ljava/lang/String;", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null))
            .ok_or_else(|| "strip on non-string".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text.trim().to_owned()))))
    });
    reg(loader, state, count, "java/lang/String", "lines", "()Ljava/util/stream/Stream;", |state, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null))
            .ok_or_else(|| "lines on non-string".to_owned())?;
        let items: Vec<JValue> = text
            .lines()
            .map(|line| JValue::Ref(rt.heap.alloc_string(line.to_owned())))
            .collect();
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg(loader, state, count, "java/lang/String", "equals", "(Ljava/lang/Object;)Z", |state, rt, args| {
        let st = lock(state);
        let equal = values_equal(rt, &st, args.first().copied().unwrap_or(JValue::Null), args.get(1).copied().unwrap_or(JValue::Null));
        Ok(Some(JValue::I32(i32::from(equal))))
    });
    reg(loader, state, count, "java/lang/String", "equalsIgnoreCase", "(Ljava/lang/String;)Z", |_, rt, args| {
        let a = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).unwrap_or_default();
        let b = heap_string(rt, args.get(1).copied().unwrap_or(JValue::Null)).unwrap_or_default();
        Ok(Some(JValue::I32(i32::from(a.eq_ignore_ascii_case(&b) && a.to_lowercase() == b.to_lowercase()))))
    });
    reg(loader, state, count, "java/lang/String", "startsWith", "(Ljava/lang/String;)Z", |_, rt, args| {
        let a = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "startsWith on non-string".to_owned())?;
        let b = str_arg(rt, args, 1)?;
        Ok(Some(JValue::I32(i32::from(a.starts_with(&b)))))
    });
    reg(loader, state, count, "java/lang/String", "endsWith", "(Ljava/lang/String;)Z", |_, rt, args| {
        let a = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "endsWith on non-string".to_owned())?;
        let b = str_arg(rt, args, 1)?;
        Ok(Some(JValue::I32(i32::from(a.ends_with(&b)))))
    });
    reg(loader, state, count, "java/lang/String", "contains", "(Ljava/lang/CharSequence;)Z", |state, rt, args| {
        let a = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "contains on non-string".to_owned())?;
        let arg1 = args.get(1).copied().unwrap_or(JValue::Null);
        let b = heap_string(rt, arg1).unwrap_or_else(|| {
            let st = lock(state);
            stringify(rt, &st, arg1)
        });
        Ok(Some(JValue::I32(i32::from(a.contains(&b)))))
    });
    reg(loader, state, count, "java/lang/String", "substring", "(I)Ljava/lang/String;", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "substring on non-string".to_owned())?;
        let begin = i32_arg(args, 1)?;
        let chars: Vec<char> = text.chars().collect();
        if begin < 0 || begin as usize > chars.len() {
            return Err(format!("substring begin {begin} out of bounds"));
        }
        let out: String = chars[begin as usize..].iter().collect();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(out))))
    });
    reg(loader, state, count, "java/lang/String", "substring", "(II)Ljava/lang/String;", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "substring on non-string".to_owned())?;
        let begin = i32_arg(args, 1)?;
        let end = i32_arg(args, 2)?;
        let chars: Vec<char> = text.chars().collect();
        if begin < 0 || end < begin || end as usize > chars.len() {
            return Err(format!("substring [{begin}, {end}) out of bounds"));
        }
        let out: String = chars[begin as usize..end as usize].iter().collect();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(out))))
    });
    reg(loader, state, count, "java/lang/String", "concat", "(Ljava/lang/String;)Ljava/lang/String;", |_, rt, args| {
        let a = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "concat on non-string".to_owned())?;
        let b = str_arg(rt, args, 1)?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(format!("{a}{b}")))))
    });
    reg(loader, state, count, "java/lang/String", "toLowerCase", "()Ljava/lang/String;", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "toLowerCase on non-string".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text.to_lowercase()))))
    });
    reg(loader, state, count, "java/lang/String", "toUpperCase", "()Ljava/lang/String;", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "toUpperCase on non-string".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text.to_uppercase()))))
    });
    reg(loader, state, count, "java/lang/String", "hashCode", "()I", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "hashCode on non-string".to_owned())?;
        Ok(Some(JValue::I32(java_hash(&text))))
    });
    reg(loader, state, count, "java/lang/String", "valueOf", "(C)Ljava/lang/String;", |_, rt, args| {
        let unit = i32_arg(args, 0)? as u16;
        let text = String::from_utf16(&[unit])
            .map_err(|_| "String.valueOf: isolated UTF-16 surrogate unsupported".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });
    reg(loader, state, count, "java/lang/String", "valueOf", "(I)Ljava/lang/String;", |_, rt, args| {
        Ok(Some(JValue::Ref(rt.heap.alloc_string(i32_arg(args, 0)?.to_string()))))
    });
    reg(loader, state, count, "java/lang/String", "valueOf", "(J)Ljava/lang/String;", |_, rt, args| {
        Ok(Some(JValue::Ref(rt.heap.alloc_string(i64_arg(args, 0)?.to_string()))))
    });
    reg(loader, state, count, "java/lang/String", "valueOf", "(Z)Ljava/lang/String;", |_, rt, args| {
        let text = if i32_arg(args, 0)? != 0 { "true" } else { "false" };
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });
    reg(loader, state, count, "java/lang/String", "intern", "()Ljava/lang/String;", |_, rt, args| {
        let handle = recv_handle(args)?;
        let Some(text) = heap_string(rt, JValue::Ref(handle)) else {
            return Ok(Some(JValue::Ref(handle)));
        };
        let canonical = rt.heap.intern_string(text, Some(handle));
        Ok(Some(JValue::Ref(canonical)))
    });
    reg(loader, state, count, "java/lang/StringUTF16", "isBigEndian", "()Z", |_, _, _| {
        Ok(Some(JValue::I32(0)))
    });

    reg(
        loader,
        state,
        count,
        "java/lang/String",
        "format",
        "(Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;",
        |state, rt, args| {
            let format = str_arg(rt, args, 0)?;
            let values = args
                .get(1)
                .and_then(|value| value.as_ref())
                .map(|handle| array_values(rt, handle))
                .unwrap_or_default();
            let st = lock(state);
            let text = java_string_format(rt, &st, &format, &values)?;
            drop(st);
            Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/lang/String",
        "format",
        "(Ljava/util/Locale;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;",
        |state, rt, args| {
            let format = str_arg(rt, args, 1)?;
            let values = args
                .get(2)
                .and_then(|value| value.as_ref())
                .map(|handle| array_values(rt, handle))
                .unwrap_or_default();
            let st = lock(state);
            let text = java_string_format(rt, &st, &format, &values)?;
            drop(st);
            Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
        },
    );

    reg(
        loader,
        state,
        count,
        "java/lang/String",
        "toLowerCase",
        "(Ljava/util/Locale;)Ljava/lang/String;",
        |_, rt, args| {
            let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null))
                .ok_or_else(|| "toLowerCase(Locale) on non-string".to_owned())?;
            Ok(Some(JValue::Ref(rt.heap.alloc_string(text.to_lowercase()))))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/lang/String",
        "toUpperCase",
        "(Ljava/util/Locale;)Ljava/lang/String;",
        |_, rt, args| {
            let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null))
                .ok_or_else(|| "toUpperCase(Locale) on non-string".to_owned())?;
            Ok(Some(JValue::Ref(rt.heap.alloc_string(text.to_uppercase()))))
        },
    );
}
