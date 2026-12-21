//! Shims standing in for boxed primitives (`Integer`, `Long`, `Boolean`, `Character`, ...) and `Math`.

use super::*;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) boxed: HashMap<i32, JValue>,
    pub(super) boolean_constants: [Option<JValue>; 2],
}

// Both the no-loader native bridge and getstatic must see the same objects.
pub(super) fn boolean_constant(rt: &mut McRuntime, state: &mut ShimState, value: bool) -> JValue {
    let slot = usize::from(value);
    if let Some(existing) = state.boxed_numbers.boolean_constants[slot] {
        return existing;
    }
    let boxed = alloc_boxed(rt, state, SHIM_CLASS_BOOLEAN, JValue::I32(i32::from(value)));
    state.boxed_numbers.boolean_constants[slot] = Some(boxed);
    boxed
}

pub(super) fn alloc_boxed(
    rt: &mut McRuntime,
    state: &mut ShimState,
    class_id: crate::heap::ClassId,
    inner: JValue,
) -> JValue {
    let handle = rt.heap.alloc_instance(class_id, 1);
    state.boxed_numbers.boxed.insert(handle.0, inner);
    mirror_field(rt, handle, 0, inner);
    JValue::Ref(handle)
}

pub(super) fn boxed_inner(
    rt: &McRuntime,
    state: &ShimState,
    value: JValue,
) -> Result<JValue, String> {
    match value {
        JValue::I32(_) | JValue::I64(_) => Ok(value),
        JValue::Ref(handle) => {
            if let Some(inner) = state.boxed_numbers.boxed.get(&handle.0) {
                return Ok(*inner);
            }
            rt.heap
                .get_field(handle, 0)
                .map_err(|err| format!("boxed field: {err:?}"))
        }
        other => Err(format!("not a boxed value: {other:?}")),
    }
}

pub(super) fn alloc_boxed_character(rt: &mut McRuntime, state: &mut ShimState, code: i32) -> JValue {
    alloc_boxed(
        rt,
        state,
        SHIM_CLASS_CHARACTER,
        JValue::I32(code & 0xFFFF),
    )
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {

    // ---- java/lang/Math ----
    reg(loader, state, count, "java/lang/Math", "min", "(II)I", |_, _, args| {
        Ok(Some(JValue::I32(i32_arg(args, 0)?.min(i32_arg(args, 1)?))))
    });
    reg(loader, state, count, "java/lang/Math", "max", "(II)I", |_, _, args| {
        Ok(Some(JValue::I32(i32_arg(args, 0)?.max(i32_arg(args, 1)?))))
    });
    reg(loader, state, count, "java/lang/Math", "abs", "(I)I", |_, _, args| {
        Ok(Some(JValue::I32(i32_arg(args, 0)?.wrapping_abs())))
    });
    reg(loader, state, count, "java/lang/Math", "min", "(JJ)J", |_, _, args| {
        Ok(Some(JValue::I64(i64_arg(args, 0)?.min(i64_arg(args, 1)?))))
    });
    reg(loader, state, count, "java/lang/Math", "max", "(JJ)J", |_, _, args| {
        Ok(Some(JValue::I64(i64_arg(args, 0)?.max(i64_arg(args, 1)?))))
    });
    reg(loader, state, count, "java/lang/Math", "abs", "(J)J", |_, _, args| {
        Ok(Some(JValue::I64(i64_arg(args, 0)?.wrapping_abs())))
    });
    reg(loader, state, count, "java/lang/Math", "min", "(DD)D", |_, _, args| {
        Ok(Some(JValue::F64(f64_arg(args, 0)?.min(f64_arg(args, 1)?))))
    });
    reg(loader, state, count, "java/lang/Math", "max", "(DD)D", |_, _, args| {
        Ok(Some(JValue::F64(f64_arg(args, 0)?.max(f64_arg(args, 1)?))))
    });
    reg(loader, state, count, "java/lang/Math", "min", "(FF)F", |_, _, args| {
        Ok(Some(JValue::F64(f64::from(f32_arg(args, 0)?.min(f32_arg(args, 1)?)))))
    });
    reg(loader, state, count, "java/lang/Math", "max", "(FF)F", |_, _, args| {
        Ok(Some(JValue::F64(f64::from(f32_arg(args, 0)?.max(f32_arg(args, 1)?)))))
    });
    let math_d = |loader: &mut ModClassLoader, count: &mut usize, name: &str, kind: u8| {
        for owner in ["java/lang/Math", "java/lang/StrictMath"] {
            reg(loader, state, count, owner, name, "(D)D", move |_, _, args| {
                let value = match args.first() {
                    Some(JValue::F64(float_value)) => *float_value,
                    Some(JValue::I32(int_value)) => f64::from(*int_value),
                    Some(JValue::I64(long_value)) => *long_value as f64,
                    slot => return Err(format!("Math arg not double: {slot:?}")),
                };
                let out = match kind {
                    0 => value.floor(),
                    1 => value.ceil(),
                    2 => value.sqrt(),
                    3 => value.sin(),
                    4 => value.cos(),
                    5 => value.tan(),
                    6 => value.asin(),
                    7 => value.acos(),
                    8 => value.atan(),
                    9 => value.exp(),
                    10 => value.ln(),
                    11 => value.log10(),
                    12 => value.cbrt(),
                    13 => value.sinh(),
                    14 => value.cosh(),
                    15 => value.tanh(),
                    _ => value.round_ties_even(),
                };
                Ok(Some(JValue::F64(out)))
            });
        }
    };
    math_d(loader, count, "floor", 0);
    math_d(loader, count, "ceil", 1);
    math_d(loader, count, "sqrt", 2);
    math_d(loader, count, "sin", 3);
    math_d(loader, count, "cos", 4);
    math_d(loader, count, "tan", 5);
    math_d(loader, count, "asin", 6);
    math_d(loader, count, "acos", 7);
    math_d(loader, count, "atan", 8);
    math_d(loader, count, "exp", 9);
    math_d(loader, count, "log", 10);
    math_d(loader, count, "log10", 11);
    math_d(loader, count, "cbrt", 12);
    math_d(loader, count, "sinh", 13);
    math_d(loader, count, "cosh", 14);
    math_d(loader, count, "tanh", 15);
    math_d(loader, count, "rint", 16);
    for owner in ["java/lang/Math", "java/lang/StrictMath"] {
        reg(loader, state, count, owner, "atan2", "(DD)D", |_, _, args| {
            Ok(Some(JValue::F64(f64_arg(args, 0)?.atan2(f64_arg(args, 1)?))))
        });
        reg(loader, state, count, owner, "hypot", "(DD)D", |_, _, args| {
            Ok(Some(JValue::F64(f64_arg(args, 0)?.hypot(f64_arg(args, 1)?))))
        });
        reg(loader, state, count, owner, "pow", "(DD)D", |_, _, args| {
            Ok(Some(JValue::F64(f64_arg(args, 0)?.powf(f64_arg(args, 1)?))))
        });
    }
    reg(loader, state, count, "java/lang/Math", "abs", "(D)D", |_, _, args| {
        Ok(Some(JValue::F64(f64_arg(args, 0)?.abs())))
    });
    reg(loader, state, count, "java/lang/Math", "abs", "(F)F", |_, _, args| {
        Ok(Some(JValue::F64(f64_arg(args, 0)?.abs())))
    });
    reg(loader, state, count, "java/lang/Math", "round", "(D)J", |_, _, args| {
        let value = f64_arg(args, 0)?;
        let out = if value.is_nan() { 0_i64 } else { (value + 0.5).floor() as i64 };
        Ok(Some(JValue::I64(out)))
    });
    reg(loader, state, count, "java/lang/Math", "round", "(F)I", |_, _, args| {
        let value = f64_arg(args, 0)?;
        let out = if value.is_nan() { 0_i32 } else { (value + 0.5).floor() as i32 };
        Ok(Some(JValue::I32(out)))
    });
    for (name, quotient) in [("floorDiv", true), ("floorMod", false)] {
        reg_ctx(loader, state, count, "java/lang/Math", name, "(II)I", move |loader, _, rt, args| {
            let x = i32_arg(args, 0)?;
            let y = i32_arg(args, 1)?;
            if y == 0 {
                return Err(loader.implicit_exception("java/lang/ArithmeticException", rt));
            }
            // Java rounds toward negative infinity even for negative divisors.
            let rem = x.wrapping_rem(y);
            let adjust = rem != 0 && (x ^ y) < 0;
            let result = if quotient {
                x.wrapping_div(y) - i32::from(adjust)
            } else if adjust {
                rem + y
            } else {
                rem
            };
            Ok(Some(JValue::I32(result)))
        });
    }
    reg(loader, state, count, "java/lang/Math", "clamp", "(III)I", |_, _, args| {
        let value = i32_arg(args, 0)?;
        let min = i32_arg(args, 1)?;
        let max = i32_arg(args, 2)?;
        if min > max {
            return Err("Math.clamp min > max".to_owned());
        }
        Ok(Some(JValue::I32(value.clamp(min, max))))
    });

    // ---- java/lang/Integer, Long, Boolean ----
    reg(loader, state, count, "java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;", |state, rt, args| {
        let mut st = lock(state);
        Ok(Some(alloc_boxed(rt, &mut st, SHIM_CLASS_INTEGER, JValue::I32(i32_arg(args, 0)?))))
    });
    reg(loader, state, count, "java/lang/Integer", "intValue", "()I", |state, rt, args| {
        let st = lock(state);
        let inner = boxed_inner(rt, &st, args.first().copied().unwrap_or(JValue::Null))?;
        match inner {
            JValue::I32(value) => Ok(Some(JValue::I32(value))),
            JValue::I64(value) => Ok(Some(JValue::I32(value as i32))),
            other => Err(format!("intValue on {other:?}")),
        }
    });
    reg(loader, state, count, "java/lang/Integer", "parseInt", "(Ljava/lang/String;)I", |_, rt, args| {
        let text = str_arg(rt, args, 0)?;
        text.parse::<i32>().map(|value| Some(JValue::I32(value))).map_err(|_| format!("parseInt: {text:?}"))
    });
    reg(loader, state, count, "java/lang/Integer", "compare", "(II)I", |_, _, args| {
        Ok(Some(JValue::I32(i32_arg(args, 0)?.cmp(&i32_arg(args, 1)?) as i32)))
    });
    reg(loader, state, count, "java/lang/Integer", "toString", "(I)Ljava/lang/String;", |_, rt, args| {
        Ok(Some(JValue::Ref(rt.heap.alloc_string(i32_arg(args, 0)?.to_string()))))
    });
    reg(loader, state, count, "java/lang/Long", "valueOf", "(J)Ljava/lang/Long;", |state, rt, args| {
        let mut st = lock(state);
        Ok(Some(alloc_boxed(rt, &mut st, SHIM_CLASS_LONG, JValue::I64(i64_arg(args, 0)?))))
    });
    reg(loader, state, count, "java/lang/Long", "longValue", "()J", |state, rt, args| {
        let st = lock(state);
        let inner = boxed_inner(rt, &st, args.first().copied().unwrap_or(JValue::Null))?;
        match inner {
            JValue::I64(value) => Ok(Some(JValue::I64(value))),
            JValue::I32(value) => Ok(Some(JValue::I64(i64::from(value)))),
            other => Err(format!("longValue on {other:?}")),
        }
    });
    reg(loader, state, count, "java/lang/Long", "compare", "(JJ)I", |_, _, args| {
        Ok(Some(JValue::I32(i64_arg(args, 0)?.cmp(&i64_arg(args, 1)?) as i32)))
    });
    reg(loader, state, count, "java/lang/Boolean", "valueOf", "(Z)Ljava/lang/Boolean;", |state, rt, args| {
        Ok(Some(boolean_constant(rt, &mut lock(state), i32_arg(args, 0)? != 0)))
    });
    reg(loader, state, count, "java/lang/Boolean", "booleanValue", "()Z", |state, rt, args| {
        let st = lock(state);
        let inner = boxed_inner(rt, &st, args.first().copied().unwrap_or(JValue::Null))?;
        let truth = match inner {
            JValue::I32(value) => value != 0,
            JValue::I64(value) => value != 0,
            other => return Err(format!("booleanValue on {other:?}")),
        };
        Ok(Some(JValue::I32(i32::from(truth))))
    });
    reg(loader, state, count, "java/lang/Character", "valueOf", "(C)Ljava/lang/Character;", |state, rt, args| {
        let code = i32_arg(args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_boxed_character(rt, &mut st, code)))
    });
    reg(loader, state, count, "java/lang/Character", "charValue", "()C", |state, rt, args| {
        let st = lock(state);
        let inner = boxed_inner(rt, &st, args.first().copied().unwrap_or(JValue::Null))?;
        match inner {
            JValue::I32(value) => Ok(Some(JValue::I32(value & 0xFFFF))),
            JValue::I64(value) => Ok(Some(JValue::I32((value as i32) & 0xFFFF))),
            other => Err(format!("charValue on {other:?}")),
        }
    });
    reg(loader, state, count, "java/lang/Character", "isDigit", "(I)Z", |_, _, args| {
        let code = i32_arg(args, 0)?;
        let is_digit = u32::try_from(code).ok().and_then(char::from_u32).is_some_and(|ch| ch.is_numeric());
        Ok(Some(JValue::I32(i32::from(is_digit))))
    });
    reg(loader, state, count, "java/lang/Float", "floatToRawIntBits", "(F)I", |_, _, args| {
        Ok(Some(JValue::I32((f32_arg(args, 0)?).to_bits() as i32)))
    });
    reg(loader, state, count, "java/lang/Float", "intBitsToFloat", "(I)F", |_, _, args| {
        Ok(Some(JValue::F64(f64::from(f32::from_bits(i32_arg(args, 0)? as u32)))))
    });
    reg(loader, state, count, "java/lang/Double", "doubleToRawLongBits", "(D)J", |_, _, args| {
        Ok(Some(JValue::I64((f64_arg(args, 0)?).to_bits() as i64)))
    });
    reg(loader, state, count, "java/lang/Double", "longBitsToDouble", "(J)D", |_, _, args| {
        Ok(Some(JValue::F64(f64::from_bits(i64_arg(args, 0)? as u64))))
    });
    for (owner, field, name) in [
        ("java/lang/Boolean", "TYPE", "boolean"),
        ("java/lang/Integer", "TYPE", "int"),
        ("java/lang/Long", "TYPE", "long"),
        ("java/lang/Double", "TYPE", "double"),
        ("java/lang/Float", "TYPE", "float"),
        ("java/lang/Byte", "TYPE", "byte"),
        ("java/lang/Short", "TYPE", "short"),
        ("java/lang/Character", "TYPE", "char"),
        ("java/lang/Void", "TYPE", "void"),
    ] {
        loader.register_context_field(owner, field, "Ljava/lang/Class;", Arc::new(move |loader, rt| {
            loader.class_object_for_name(name, rt)
        }));
    }
}

#[cfg(test)]
mod tests;
