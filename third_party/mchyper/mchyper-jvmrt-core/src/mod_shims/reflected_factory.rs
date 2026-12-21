//! Reflective access to methods in loaded bytecode.
//! Resolve the declaring class without initialization. Only invoke initializes it.
//!
//! Parameterized lookup matches `Class.getDeclaredMethod(String, Class...)`
//! exactly, as in the JDK: the parameter types must equal the declared
//! method's parameter types (a `null` array means no parameters; a missing
//! overload, including a supertype-only match, is `NoSuchMethodException`).
//! Invocation converts arguments the way `Method.invoke` does (unboxing with
//! widening primitive conversion, reference assignability) and really
//! dispatches through the loader, including primitive-return boxing and
//! `InvocationTargetException` wrapping. Shapes the loader cannot execute
//! fail explicitly instead of returning a fabricated result.
mod constructors;

pub(super) use constructors::Constructor;

use super::*;
use crate::mod_shims::boxed_numbers::boxed_inner;
use crate::classloader::SHIM_CLASS_METHOD;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) constructors: HashMap<i32, reflected_factory::Constructor>,
    pub(super) methods: HashMap<i32, reflected_factory::Method>,
}

const METHOD: &str = "java/lang/reflect/Method";
const GET_DECLARED_METHOD_DESC: &str =
    "(Ljava/lang/String;[Ljava/lang/Class;)Ljava/lang/reflect/Method;";
const INVOKE_DESC: &str = "(Ljava/lang/Object;[Ljava/lang/Object;)Ljava/lang/Object;";

#[derive(Clone)]
pub(super) struct Method {
    owner: String,
    name: String,
    desc: String,
    public: bool,
    is_static: bool,
    accessible: bool,
}

/// Scan one field type at the start of `s`; returns it and the remainder.
fn scan_type(s: &str) -> Option<(&str, &str)> {
    let mut end = 0_usize;
    let bytes = s.as_bytes();
    while bytes.get(end) == Some(&b'[') {
        end += 1;
    }
    match bytes.get(end) {
        Some(b'L') => {
            let semi = s[end..].find(';')? + end;
            Some((&s[..=semi], &s[semi + 1..]))
        }
        Some(b'Z' | b'B' | b'C' | b'S' | b'I' | b'J' | b'F' | b'D' | b'V' | b')') => {
            Some((&s[..=end], &s[end + 1..]))
        }
        _ => None,
    }
}

fn descriptor_params(desc: &str) -> Option<Vec<String>> {
    if !desc.starts_with('(') {
        return None;
    }
    let mut rest = &desc[1..];
    let mut out = Vec::new();
    loop {
        let (ty, tail) = scan_type(rest)?;
        if ty == ")" {
            return Some(out);
        }
        out.push(ty.to_owned());
        rest = tail;
    }
}

fn descriptor_return(desc: &str) -> Option<String> {
    let close = desc.find(')')?;
    let ret = &desc[close + 1..];
    if ret.is_empty() {
        return None;
    }
    Some(ret.to_owned())
}

/// Map a `Class` mirror name as stored in this runtime to its descriptor
/// fragment (`int`/`I` -> `I`, `java/lang/String` -> `Ljava/lang/String;`,
/// `[I` stays `[I`).
fn class_mirror_fragment(name: &str) -> String {
    match name {
        "boolean" | "Z" => return "Z".into(),
        "byte" | "B" => return "B".into(),
        "char" | "C" => return "C".into(),
        "short" | "S" => return "S".into(),
        "int" | "I" => return "I".into(),
        "long" | "J" => return "J".into(),
        "float" | "F" => return "F".into(),
        "double" | "D" => return "D".into(),
        "void" | "V" => return "V".into(),
        _ => {}
    }
    if name.starts_with('[') {
        return name.to_owned();
    }
    let internal = name.replace('.', "/");
    format!("L{internal};")
}

/// Parameter types requested by `getDeclaredMethod` / `getConstructor` /
/// `getDeclaredConstructor`: `null` array means no parameters (JDK); a `null`
/// element can never match (JDK raises `NoSuchMethodException`, signaled here
/// with `None`).
fn requested_params(
    loader: &mut ModClassLoader,
    rt: &McRuntime,
    value: JValue,
    caller: &str,
) -> Result<Option<Vec<String>>, ClassLoadError> {
    if is_null_value(value) {
        return Ok(Some(Vec::new()));
    }
    let Some(array) = value.as_ref() else {
        return Err(format!("{caller} parameterTypes is not an array").into());
    };
    let Some(len) = array_len_of(rt, array) else {
        return Err(format!("{caller} parameterTypes is not an array").into());
    };
    let mut out = Vec::with_capacity(len);
    for index in 0..len {
        let Some(elem) = array_elem_of(rt, array, index) else {
            return Err(format!("{caller} parameterTypes is not an array").into());
        };
        if is_null_value(elem) {
            return Ok(None);
        }
        let Some(handle) = elem.as_ref() else {
            return Err(format!("{caller} parameter type is not a Class").into());
        };
        let Some(name) = loader.class_name_of_object(handle) else {
            return Err(format!("{caller} parameter type is not a Class").into());
        };
        out.push(class_mirror_fragment(name));
    }
    Ok(Some(out))
}

fn is_primitive_fragment(ty: &str) -> bool {
    matches!(ty, "Z" | "B" | "C" | "S" | "I" | "J" | "F" | "D")
}

/// JLS widening primitive conversions (identity included).
fn widening_allowed(from: char, to: char) -> bool {
    if from == to {
        return true;
    }
    match from {
        'B' => matches!(to, 'S' | 'I' | 'J' | 'F' | 'D'),
        'S' | 'C' => matches!(to, 'I' | 'J' | 'F' | 'D'),
        'I' => matches!(to, 'J' | 'F' | 'D'),
        'J' => matches!(to, 'F' | 'D'),
        'F' => to == 'D',
        _ => false,
    }
}

fn wrapper_kind(class_name: &str) -> Option<char> {
    match class_name {
        "java/lang/Boolean" => Some('Z'),
        "java/lang/Byte" => Some('B'),
        "java/lang/Short" => Some('S'),
        "java/lang/Character" => Some('C'),
        "java/lang/Integer" => Some('I'),
        "java/lang/Long" => Some('J'),
        "java/lang/Float" => Some('F'),
        "java/lang/Double" => Some('D'),
        _ => None,
    }
}

fn integral_of(value: JValue) -> Option<i64> {
    match value {
        JValue::I32(v) => Some(i64::from(v)),
        JValue::I64(v) => Some(v),
        _ => None,
    }
}

fn convert_primitive(from: char, inner: JValue, to: char) -> Option<JValue> {
    if !widening_allowed(from, to) {
        return None;
    }
    match to {
        'Z' => match inner {
            JValue::I32(v) => Some(JValue::I32(i32::from(v != 0))),
            _ => None,
        },
        'B' => integral_of(inner).map(|v| JValue::I32(i32::from(v as i8))),
        'S' => integral_of(inner).map(|v| JValue::I32(i32::from(v as i16))),
        'C' => integral_of(inner).map(|v| JValue::I32((v as u16) as i32)),
        'I' => integral_of(inner).map(|v| JValue::I32(v as i32)),
        'J' => integral_of(inner).map(JValue::I64),
        'F' => match inner {
            JValue::F64(v) => Some(JValue::F64(v as f32 as f64)),
            _ => integral_of(inner).map(|v| JValue::F64(v as f32 as f64)),
        },
        'D' => match inner {
            JValue::F64(v) => Some(JValue::F64(v)),
            _ => integral_of(inner).map(|v| JValue::F64(v as f64)),
        },
        _ => None,
    }
}

/// Convert one `Method.invoke` argument to the formal parameter type.
/// `Ok(None)` means the JDK would raise `IllegalArgumentException`.
fn convert_argument(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    formal: &str,
    arg: JValue,
) -> Result<Option<JValue>, ClassLoadError> {
    if is_primitive_fragment(formal) {
        let to = formal.as_bytes()[0] as char;
        if is_null_value(arg) {
            return Ok(None);
        }
        let (from, inner, raw) = match arg {
            JValue::Ref(handle) => {
                let kind = loader
                    .class_name_of_handle(handle, rt)
                    .and_then(|name| wrapper_kind(&name));
                let Some(from) = kind else {
                    return Ok(None);
                };
                let inner = boxed_inner(rt, &lock(state), arg).map_err(ClassLoadError::from)?;
                (from, inner, false)
            }
            JValue::I32(v) => ('I', JValue::I32(v), true),
            JValue::I64(v) => ('J', JValue::I64(v), true),
            JValue::F64(v) => (if to == 'F' { 'F' } else { 'D' }, JValue::F64(v), true),
            _ => return Ok(None),
        };
        if raw && to == 'Z' {
            return Ok(match inner {
                JValue::I32(v) => Some(JValue::I32(i32::from(v != 0))),
                _ => None,
            });
        }
        return Ok(convert_primitive(from, inner, to));
    }
    // Reference or array formal.
    if is_null_value(arg) {
        return Ok(Some(arg));
    }
    let JValue::Ref(handle) = arg else {
        return Ok(None);
    };
    if formal == "Ljava/lang/Object;" {
        return Ok(Some(arg));
    }
    let target = formal.strip_prefix('L').and_then(|t| t.strip_suffix(';')).unwrap_or(formal);
    if loader.is_instance_of_name(handle, target, rt) {
        return Ok(Some(arg));
    }
    if formal.starts_with('[') {
        if rt.heap.class_id_of(handle) == Some(crate::classloader::SHIM_CLASS_OBJECT_ARRAY)
            && formal == "[Ljava/lang/Object;" {
            return Ok(Some(arg));
        }
        return Ok(None);
    }
    let Some(concrete) = loader.class_name_of_handle(handle, rt) else {
        return Err(format!("unknown reflective argument class for {formal}").into());
    };
    if let Some(target) = formal.strip_prefix('L').and_then(|t| t.strip_suffix(';')) {
        if target == "java/lang/Object" {
            return Ok(Some(arg));
        }
        if concrete == target || loader.is_assignable_from(target, &concrete) {
            return Ok(Some(arg));
        }
        // Numeric wrappers are `java/lang/Number` even where the platform
        // hierarchy for the wrapper class is not loaded.
        if target == "java/lang/Number"
            && wrapper_kind(&concrete).is_some_and(|k| k != 'Z' && k != 'C')
        {
            return Ok(Some(arg));
        }
        return Ok(None);
    }
    Err(format!("unsupported reflective argument descriptor {formal}").into())
}

fn collect_invoke_args(
    rt: &McRuntime,
    value: JValue,
    caller: &str,
) -> Result<Vec<JValue>, ClassLoadError> {
    if is_null_value(value) {
        return Ok(Vec::new());
    }
    let Some(array) = value.as_ref() else {
        return Err(ClassLoadError::NativeBridgeError(format!(
            "{caller} args is not an array"
        )));
    };
    let Some(len) = array_len_of(rt, array) else {
        return Err(ClassLoadError::NativeBridgeError(format!(
            "{caller} args is not an array"
        )));
    };
    let mut out = Vec::with_capacity(len);
    for index in 0..len {
        let Some(elem) = array_elem_of(rt, array, index) else {
            return Err(ClassLoadError::NativeBridgeError(format!(
                "{caller} args is not an array"
            )));
        };
        out.push(elem);
    }
    Ok(out)
}

fn wrap_invocation_target(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    cause: ObjHandle,
) -> ClassLoadError {
    let error = loader.implicit_exception("java/lang/reflect/InvocationTargetException", rt);
    if let ClassLoadError::JavaException {
        object: wrapper, ..
    } = &error
    {
        set_object_prop(&mut lock(state), *wrapper, "cause", JValue::Ref(cause));
    }
    error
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
        "java/lang/Class",
        "getDeclaredMethod",
        GET_DECLARED_METHOD_DESC,
        |loader, state, rt, args| {
            let class = recv_handle(args)?;
            let owner = loader
                .class_name_of_object(class)
                .ok_or("getDeclaredMethod requires a class mirror".to_owned())?
                .to_owned();
            if args.len() != 3 {
                return Err("parameterized reflective lookup unsupported: bad arity"
                    .to_owned()
                    .into());
            }
            if is_null_value(args[1]) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            let name = str_arg(rt, args, 1)?;
            let params = requested_params(loader, rt, args[2], "getDeclaredMethod")?;
            let Some(params) = params else {
                return Err(loader.implicit_exception("java/lang/NoSuchMethodException", rt));
            };
            if !loader.ensure_class_loaded(&owner) {
                return Err(ClassLoadError::ClassNotFound(owner));
            }
            let Some(class) = loader.loaded_class(&owner) else {
                return Err(format!(
                    "unsupported reflective target {owner}.{name}: no loaded class"
                )
                .into());
            };
            let mut matches = class.methods.iter().filter(|m| {
                m.name == name
                    && !name.starts_with('<')
                    && descriptor_params(&m.descriptor).as_deref() == Some(params.as_slice())
            });
            let Some(method) = matches.next() else {
                return Err(loader.implicit_exception("java/lang/NoSuchMethodException", rt));
            };
            if matches.next().is_some() {
                return Err(format!(
                    "unsupported reflective target {owner}.{name}{}",
                    method.descriptor
                )
                .into());
            }
            let handle = rt.heap.alloc_instance(SHIM_CLASS_METHOD, 0);
            lock(state).reflected_factory.methods.insert(
                handle.0,
                Method {
                    owner,
                    name,
                    desc: method.descriptor.clone(),
                    public: method.is_public,
                    is_static: method.is_static,
                    accessible: false,
                },
            );
            Ok(Some(JValue::Ref(handle)))
        },
    );
    reg(
        loader,
        state,
        count,
        METHOD,
        "setAccessible",
        "(Z)V",
        |state, _, args| {
            let receiver = recv_handle(args)?;
            let mut st = lock(state);
            let method = st
                .reflected_factory.methods
                .get_mut(&receiver.0)
                .ok_or("unknown reflected method".to_owned())?;
            method.accessible = i32_arg(args, 1)? != 0;
            Ok(None)
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        METHOD,
        "invoke",
        INVOKE_DESC,
        |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let method = lock(state)
                .reflected_factory.methods
                .get(&handle.0)
                .cloned()
                .ok_or("unknown reflected method".to_owned())?;
            if !method.public && !method.accessible {
                return Err(loader.implicit_exception("java/lang/IllegalAccessException", rt));
            }
            if args.len() != 3 {
                return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
            }
            let Some(formals) = descriptor_params(&method.desc) else {
                return Err(format!(
                    "unsupported reflective target {}.{}{}",
                    method.owner, method.name, method.desc
                )
                .into());
            };
            let raw_args = collect_invoke_args(rt, args[2], "Method.invoke")?;
            if raw_args.len() != formals.len() {
                return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
            }
            // Receiver validation before initialization, as in the JDK.
            let receiver_handle = if method.is_static {
                None
            } else {
                if is_null_value(args[1]) {
                    return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
                }
                let Some(recv) = args[1].as_ref() else {
                    return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
                };
                if loader.lambda_of(recv).is_none() {
                    match loader.class_name_of_handle(recv, rt) {
                        Some(concrete) => {
                            if !loader.is_assignable_from(&method.owner, &concrete) {
                                return Err(loader
                                    .implicit_exception("java/lang/IllegalArgumentException", rt));
                            }
                        }
                        None => {
                            return Err("unsupported reflective invoke: receiver class unknown"
                                .to_owned()
                                .into());
                        }
                    }
                }
                Some(recv)
            };
            let mut call_args = Vec::with_capacity(formals.len());
            for (formal, arg) in formals.iter().zip(raw_args.iter().copied()) {
                let Some(converted) = convert_argument(loader, state, rt, formal, arg)? else {
                    return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
                };
                call_args.push(converted);
            }
            loader.ensure_initialized(&method.owner, rt)?;
            let result = if let Some(recv) = receiver_handle {
                loader.invoke_virtual(recv, &method.name, &method.desc, &call_args, rt)
            } else {
                loader.invoke_static(&method.owner, &method.name, &method.desc, &call_args, rt)
            };
            let ret = descriptor_return(&method.desc).unwrap_or_else(|| "V".to_owned());
            match result {
                Ok(Some(value)) => {
                    if ret == "V" {
                        Ok(Some(JValue::Null))
                    } else if is_primitive_fragment(&ret) {
                        Ok(Some(loader.box_primitive(&ret, value, rt)?))
                    } else {
                        Ok(Some(value))
                    }
                }
                Ok(None) => {
                    if ret == "V" || !is_primitive_fragment(&ret) {
                        Ok(Some(JValue::Null))
                    } else {
                        Err(format!(
                            "unsupported reflective invoke: {}.{}{} returned no value",
                            method.owner, method.name, method.desc
                        )
                        .into())
                    }
                }
                Err(ClassLoadError::JavaException { object, .. }) => {
                    Err(wrap_invocation_target(loader, state, rt, object))
                }
                Err(other) => Err(other),
            }
        },
    );
    for method in ["getCause", "getTargetException"] {
        reg(
            loader,
            state,
            count,
            "java/lang/reflect/InvocationTargetException",
            method,
            "()Ljava/lang/Throwable;",
            |state, _, args| {
                Ok(Some(object_prop_get(
                    &lock(state),
                    recv_handle(args)?,
                    "cause",
                )))
            },
        );
    }
    constructors::register(loader, state, count);
}

#[cfg(test)]
mod tests {
    use super::*;

    // ----- minimal class-file builder for demo/ReflTarget -----

    #[derive(Clone, PartialEq)]
    enum CpE {
        Utf8(String),
        Class(u16),
        String(u16),
        Nat(u16, u16),
        Field(u16, u16),
        Method(u16, u16),
    }

    struct CpB {
        entries: Vec<CpE>,
        code_attr: u16,
    }

    impl CpB {
        fn new() -> Self {
            let mut b = Self {
                entries: Vec::new(),
                code_attr: 0,
            };
            b.code_attr = b.utf8("Code");
            b
        }
        fn push(&mut self, e: CpE) -> u16 {
            if let Some(i) = self.entries.iter().position(|x| *x == e) {
                return (i + 1) as u16;
            }
            self.entries.push(e);
            self.entries.len() as u16
        }
        fn utf8(&mut self, s: &str) -> u16 {
            self.push(CpE::Utf8(s.to_owned()))
        }
        fn class(&mut self, name: &str) -> u16 {
            let n = self.utf8(name);
            self.push(CpE::Class(n))
        }
        fn string(&mut self, s: &str) -> u16 {
            let n = self.utf8(s);
            self.push(CpE::String(n))
        }
        fn nat(&mut self, name: &str, desc: &str) -> u16 {
            let (n, d) = (self.utf8(name), self.utf8(desc));
            self.push(CpE::Nat(n, d))
        }
        fn field(&mut self, owner: &str, name: &str, desc: &str) -> u16 {
            let c = self.class(owner);
            let n = self.nat(name, desc);
            self.push(CpE::Field(c, n))
        }
        fn method(&mut self, owner: &str, name: &str, desc: &str) -> u16 {
            let c = self.class(owner);
            let n = self.nat(name, desc);
            self.push(CpE::Method(c, n))
        }
        fn encode(&self, out: &mut Vec<u8>) {
            out.extend_from_slice(&((self.entries.len() + 1) as u16).to_be_bytes());
            for e in &self.entries {
                match e {
                    CpE::Utf8(s) => {
                        out.push(1);
                        out.extend_from_slice(&(s.len() as u16).to_be_bytes());
                        out.extend_from_slice(s.as_bytes());
                    }
                    CpE::Class(n) => {
                        out.push(7);
                        out.extend_from_slice(&n.to_be_bytes());
                    }
                    CpE::String(n) => {
                        out.push(8);
                        out.extend_from_slice(&n.to_be_bytes());
                    }
                    CpE::Nat(a, b) => {
                        out.push(12);
                        out.extend_from_slice(&a.to_be_bytes());
                        out.extend_from_slice(&b.to_be_bytes());
                    }
                    CpE::Field(a, b) => {
                        out.push(9);
                        out.extend_from_slice(&a.to_be_bytes());
                        out.extend_from_slice(&b.to_be_bytes());
                    }
                    CpE::Method(a, b) => {
                        out.push(10);
                        out.extend_from_slice(&a.to_be_bytes());
                        out.extend_from_slice(&b.to_be_bytes());
                    }
                }
            }
        }
    }

    struct M {
        access: u16,
        name: &'static str,
        desc: &'static str,
        code: Vec<u8>,
        stack: u16,
        locals: u16,
    }

    fn ldc(idx: u16) -> Vec<u8> {
        if idx < 256 {
            vec![0x12, idx as u8]
        } else {
            let mut v = vec![0x13];
            v.extend_from_slice(&idx.to_be_bytes());
            v
        }
    }

    fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
        parts.iter().flatten().copied().collect()
    }

    fn refc(op: u8, idx: u16) -> Vec<u8> {
        let mut v = vec![op];
        v.extend_from_slice(&idx.to_be_bytes());
        v
    }

    fn target_bytes() -> Vec<u8> {
        let mut cp = CpB::new();
        let this_class = cp.class("demo/ReflTarget");
        let super_class = cp.class("java/lang/Object");
        let object_init = cp.method("java/lang/Object", "<init>", "()V");
        let state_field = cp.field("demo/ReflTarget", "STATE", "I");
        let str_none = cp.string("none");
        let str_int = cp.string("int");
        let str_boom = cp.string("boom-x");
        let ise_class = cp.class("java/lang/IllegalStateException");
        let ise_init = cp.method(
            "java/lang/IllegalStateException",
            "<init>",
            "(Ljava/lang/String;)V",
        );
        let _ = cp.utf8("STATE");
        let methods = vec![
            M {
                access: 0x0001,
                name: "<init>",
                desc: "()V",
                code: cat(&[vec![0x2A], refc(0xB7, object_init), vec![0xB1]]),
                stack: 1,
                locals: 1,
            },
            M {
                access: 0x0008,
                name: "<clinit>",
                desc: "()V",
                code: cat(&[vec![0x10, 41], refc(0xB3, state_field), vec![0xB1]]),
                stack: 1,
                locals: 0,
            },
            M {
                access: 0x0009,
                name: "pick",
                desc: "()Ljava/lang/String;",
                code: cat(&[ldc(str_none), vec![0xB0]]),
                stack: 1,
                locals: 0,
            },
            M {
                access: 0x0009,
                name: "pick",
                desc: "(Ljava/lang/String;)Ljava/lang/String;",
                code: vec![0x2A, 0xB0],
                stack: 1,
                locals: 1,
            },
            M {
                access: 0x0009,
                name: "pick",
                desc: "(I)Ljava/lang/String;",
                code: cat(&[ldc(str_int), vec![0xB0]]),
                stack: 1,
                locals: 1,
            },
            M {
                access: 0x0009,
                name: "pick",
                desc: "(Ljava/lang/String;I)Ljava/lang/String;",
                code: vec![0x2A, 0xB0],
                stack: 1,
                locals: 2,
            },
            M {
                access: 0x0009,
                name: "add",
                desc: "(II)I",
                code: vec![0x1A, 0x1B, 0x60, 0xAC],
                stack: 2,
                locals: 2,
            },
            M {
                access: 0x0009,
                name: "widen",
                desc: "(J)J",
                code: vec![0x1E, 0xAD],
                stack: 2,
                locals: 2,
            },
            M {
                access: 0x0009,
                name: "boom",
                desc: "(Ljava/lang/String;)V",
                code: cat(&[
                    refc(0xBB, ise_class),
                    vec![0x59],
                    ldc(str_boom),
                    refc(0xB7, ise_init),
                    vec![0xBF],
                ]),
                stack: 3,
                locals: 1,
            },
            M {
                access: 0x000A,
                name: "hidden",
                desc: "(Ljava/lang/String;)Ljava/lang/String;",
                code: vec![0x2A, 0xB0],
                stack: 1,
                locals: 1,
            },
            M {
                access: 0x0001,
                name: "inst",
                desc: "(Ljava/lang/String;)Ljava/lang/String;",
                code: vec![0x2B, 0xB0],
                stack: 1,
                locals: 2,
            },
            M {
                access: 0x0009,
                name: "state",
                desc: "()I",
                code: cat(&[refc(0xB2, state_field), vec![0xAC]]),
                stack: 1,
                locals: 0,
            },
        ];
        let name_idx: Vec<u16> = methods.iter().map(|m| cp.utf8(m.name)).collect();
        let desc_idx: Vec<u16> = methods.iter().map(|m| cp.utf8(m.desc)).collect();
        let state_name = cp.utf8("STATE");
        let state_desc = cp.utf8("I");
        let mut out = Vec::new();
        out.extend_from_slice(&[0xCA, 0xFE, 0xBA, 0xBE]);
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&52u16.to_be_bytes());
        cp.encode(&mut out);
        out.extend_from_slice(&0x0021u16.to_be_bytes());
        out.extend_from_slice(&this_class.to_be_bytes());
        out.extend_from_slice(&super_class.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&0x0009u16.to_be_bytes());
        out.extend_from_slice(&state_name.to_be_bytes());
        out.extend_from_slice(&state_desc.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&(methods.len() as u16).to_be_bytes());
        for (i, m) in methods.iter().enumerate() {
            out.extend_from_slice(&m.access.to_be_bytes());
            out.extend_from_slice(&name_idx[i].to_be_bytes());
            out.extend_from_slice(&desc_idx[i].to_be_bytes());
            out.extend_from_slice(&1u16.to_be_bytes());
            out.extend_from_slice(&cp.code_attr.to_be_bytes());
            out.extend_from_slice(&(12 + m.code.len() as u32).to_be_bytes());
            out.extend_from_slice(&m.stack.to_be_bytes());
            out.extend_from_slice(&m.locals.to_be_bytes());
            out.extend_from_slice(&(m.code.len() as u32).to_be_bytes());
            out.extend_from_slice(&m.code);
            out.extend_from_slice(&0u16.to_be_bytes());
            out.extend_from_slice(&0u16.to_be_bytes());
        }
        out.extend_from_slice(&0u16.to_be_bytes());
        out
    }

    fn setup() -> (ModClassLoader, McRuntime) {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader
            .define_class_bytes(&target_bytes())
            .expect("define demo/ReflTarget");
        (loader, McRuntime::new())
    }

    fn mirror(loader: &mut ModClassLoader, rt: &mut McRuntime, name: &str) -> JValue {
        loader.class_object_for_name(name, rt)
    }

    fn lookup(
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        name: &str,
        params: &[&str],
    ) -> Result<JValue, ClassLoadError> {
        let owner = mirror(loader, rt, "demo/ReflTarget");
        let elems: Vec<JValue> = params.iter().map(|p| mirror(loader, rt, p)).collect();
        let array = alloc_object_array(rt, &elems);
        let name_val = JValue::Ref(rt.heap.alloc_string(name.to_owned()));
        loader
            .invoke_static(
                "java/lang/Class",
                "getDeclaredMethod",
                GET_DECLARED_METHOD_DESC,
                &[owner, name_val, array],
                rt,
            )
            .map(|v| v.unwrap_or(JValue::Null))
    }

    fn invoke(
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        method: JValue,
        receiver: JValue,
        args: &[JValue],
    ) -> Result<JValue, ClassLoadError> {
        let array = alloc_object_array(rt, args);
        loader
            .invoke_static(
                METHOD,
                "invoke",
                INVOKE_DESC,
                &[method, receiver, array],
                rt,
            )
            .map(|v| v.unwrap_or(JValue::Null))
    }

    fn boxed_int(loader: &mut ModClassLoader, rt: &mut McRuntime, v: i32) -> JValue {
        loader
            .invoke_static(
                "java/lang/Integer",
                "valueOf",
                "(I)Ljava/lang/Integer;",
                &[JValue::I32(v)],
                rt,
            )
            .expect("Integer.valueOf")
            .unwrap()
    }

    fn jstr(rt: &mut McRuntime, s: &str) -> JValue {
        JValue::Ref(rt.heap.alloc_string(s.to_owned()))
    }

    fn invoke_str(
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        method: JValue,
        receiver: JValue,
        args: &[JValue],
    ) -> String {
        let v = invoke(loader, rt, method, receiver, args).unwrap();
        str_of(rt, v)
    }

    fn str_of(rt: &McRuntime, v: JValue) -> String {
        match v {
            JValue::Ref(h) => rt.heap.java_string(h).expect("string").to_owned(),
            other => panic!("not a string: {other:?}"),
        }
    }

    fn exc_class(err: &ClassLoadError) -> &str {
        match err {
            ClassLoadError::JavaException { class, .. } => class,
            other => panic!("expected java exception, got {other:?}"),
        }
    }

    #[test]
    fn lookup_distinguishes_overloads_and_invoke_passes_args() {
        let (mut loader, mut rt) = setup();
        // no-arg overload
        let m = lookup(&mut loader, &mut rt, "pick", &[]).expect("pick()");
        assert_eq!(
            invoke_str(&mut loader, &mut rt, m, JValue::Null, &[]),
            "none"
        );
        // String overload returns its argument (state control: arg really passed)
        let m = lookup(&mut loader, &mut rt, "pick", &["java/lang/String"]).expect("pick(String)");
        let arg = jstr(&mut rt, "hi");
        assert_eq!(
            invoke_str(&mut loader, &mut rt, m, JValue::Null, &[arg]),
            "hi"
        );
        // int overload via both primitive mirror spellings
        for prim in ["int", "I"] {
            let m = lookup(&mut loader, &mut rt, "pick", &[prim]).expect("pick(int)");
            let seven = boxed_int(&mut loader, &mut rt, 7);
            assert_eq!(
                invoke_str(&mut loader, &mut rt, m, JValue::Null, &[seven]),
                "int"
            );
        }
        // multi-parameter overload: String,int
        let m = lookup(&mut loader, &mut rt, "pick", &["java/lang/String", "int"])
            .expect("pick(String,int)");
        let arg = jstr(&mut rt, "both");
        let three = boxed_int(&mut loader, &mut rt, 3);
        assert_eq!(
            invoke_str(&mut loader, &mut rt, m, JValue::Null, &[arg, three]),
            "both"
        );
    }

    #[test]
    fn missing_overloads_are_no_such_method() {
        let (mut loader, mut rt) = setup();
        for (name, params) in [
            ("pick", vec!["long"]),
            ("pick", vec!["java/lang/Object"]),
            ("pick", vec!["[Ljava/lang/String;"]),
            ("nosuch", vec![]),
            ("<init>", vec!["java/lang/String"]),
            ("state", vec!["java/lang/String"]),
        ] {
            let err = lookup(&mut loader, &mut rt, name, &params).unwrap_err();
            assert_eq!(
                exc_class(&err),
                "java/lang/NoSuchMethodException",
                "{name} {params:?}"
            );
        }
        // null name -> NullPointerException (JDK)
        let owner = mirror(&mut loader, &mut rt, "demo/ReflTarget");
        let array = alloc_object_array(&mut rt, &[]);
        let err = loader
            .invoke_static(
                "java/lang/Class",
                "getDeclaredMethod",
                GET_DECLARED_METHOD_DESC,
                &[owner, JValue::Null, array],
                &mut rt,
            )
            .unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/NullPointerException");
        // null parameterTypes array -> no-arg lookup (JDK)
        let owner = mirror(&mut loader, &mut rt, "demo/ReflTarget");
        let name_val = JValue::Ref(rt.heap.alloc_string("pick".to_owned()));
        let m = loader
            .invoke_static(
                "java/lang/Class",
                "getDeclaredMethod",
                GET_DECLARED_METHOD_DESC,
                &[owner, name_val, JValue::Null],
                &mut rt,
            )
            .expect("null params array")
            .unwrap();
        assert_eq!(
            invoke_str(&mut loader, &mut rt, m, JValue::Null, &[]),
            "none"
        );
        // null element -> NoSuchMethodException (JDK)
        let owner = mirror(&mut loader, &mut rt, "demo/ReflTarget");
        let array = alloc_object_array(&mut rt, &[JValue::Null]);
        let name_val = JValue::Ref(rt.heap.alloc_string("pick".to_owned()));
        let err = loader
            .invoke_static(
                "java/lang/Class",
                "getDeclaredMethod",
                GET_DECLARED_METHOD_DESC,
                &[owner, name_val, array],
                &mut rt,
            )
            .unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/NoSuchMethodException");
    }

    #[test]
    fn invoke_checks_access_args_receiver_and_wrapping() {
        let (mut loader, mut rt) = setup();
        // private method without setAccessible -> IllegalAccessException
        let m = lookup(&mut loader, &mut rt, "hidden", &["java/lang/String"]).unwrap();
        let arg = JValue::Ref(rt.heap.alloc_string("q".to_owned()));
        let err = invoke(&mut loader, &mut rt, m, JValue::Null, &[arg]).unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/IllegalAccessException");
        // after setAccessible(true) the same call works (state control)
        loader
            .invoke_static(
                METHOD,
                "setAccessible",
                "(Z)V",
                &[m, JValue::I32(1)],
                &mut rt,
            )
            .unwrap();
        let arg = jstr(&mut rt, "q");
        assert_eq!(
            invoke_str(&mut loader, &mut rt, m, JValue::Null, &[arg]),
            "q"
        );

        // wrong arg count -> IllegalArgumentException
        let m = lookup(&mut loader, &mut rt, "pick", &["java/lang/String"]).unwrap();
        let err = invoke(&mut loader, &mut rt, m, JValue::Null, &[]).unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/IllegalArgumentException");
        // wrong arg type (Integer for String) -> IllegalArgumentException
        let one = boxed_int(&mut loader, &mut rt, 1);
        let err = invoke(&mut loader, &mut rt, m, JValue::Null, &[one]).unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/IllegalArgumentException");
        // null for a reference formal is passed through (pick returns it)
        assert_eq!(
            invoke(&mut loader, &mut rt, m, JValue::Null, &[JValue::Null]).unwrap(),
            JValue::Null
        );
    }

    #[test]
    fn invoke_primitive_args_widen_and_results_box() {
        let (mut loader, mut rt) = setup();
        // add(II)I with boxed Integers; result boxed back to Integer
        let m = lookup(&mut loader, &mut rt, "add", &["int", "int"]).unwrap();
        let (a, b) = (
            boxed_int(&mut loader, &mut rt, 2),
            boxed_int(&mut loader, &mut rt, 3),
        );
        let r = invoke(&mut loader, &mut rt, m, JValue::Null, &[a, b]).unwrap();
        let JValue::Ref(h) = r else {
            panic!("boxed int expected, got {r:?}")
        };
        assert_eq!(
            loader.class_name_of_handle(h, &rt).as_deref(),
            Some("java/lang/Integer")
        );
        assert_eq!(rt.heap.get_field(h, 0).unwrap(), JValue::I32(5));
        // widen(Integer) to long formal succeeds and boxes to Long
        let m = lookup(&mut loader, &mut rt, "widen", &["long"]).unwrap();
        let a = boxed_int(&mut loader, &mut rt, 5);
        let r = invoke(&mut loader, &mut rt, m, JValue::Null, &[a]).unwrap();
        let JValue::Ref(h) = r else {
            panic!("boxed long expected, got {r:?}")
        };
        assert_eq!(
            loader.class_name_of_handle(h, &rt).as_deref(),
            Some("java/lang/Long")
        );
        assert_eq!(rt.heap.get_field(h, 0).unwrap(), JValue::I64(5));
        // Long for int formal is narrowing -> IllegalArgumentException (JDK)
        let m = lookup(&mut loader, &mut rt, "add", &["int", "int"]).unwrap();
        let long_arg = loader
            .invoke_static(
                "java/lang/Long",
                "valueOf",
                "(J)Ljava/lang/Long;",
                &[JValue::I64(5)],
                &mut rt,
            )
            .expect("Long.valueOf")
            .unwrap();
        let one = boxed_int(&mut loader, &mut rt, 1);
        let err = invoke(&mut loader, &mut rt, m, JValue::Null, &[long_arg, one]).unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/IllegalArgumentException");
        // null for int formal -> IllegalArgumentException (JDK)
        let one = boxed_int(&mut loader, &mut rt, 1);
        let err = invoke(&mut loader, &mut rt, m, JValue::Null, &[JValue::Null, one]).unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/IllegalArgumentException");
    }

    #[test]
    fn invoke_instance_receiver_and_exception_wrapping() {
        let (mut loader, mut rt) = setup();
        let m = lookup(&mut loader, &mut rt, "inst", &["java/lang/String"]).unwrap();
        // null receiver -> NullPointerException
        let x = jstr(&mut rt, "x");
        let err = invoke(&mut loader, &mut rt, m, JValue::Null, &[x]).unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/NullPointerException");
        // wrong receiver type -> IllegalArgumentException
        let recv = jstr(&mut rt, "x");
        let x = jstr(&mut rt, "x");
        let err = invoke(&mut loader, &mut rt, m, recv, &[x]).unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/IllegalArgumentException");
        // correct receiver works and receives its argument
        let inst = loader.new_instance("demo/ReflTarget", &mut rt).unwrap();
        let mine = jstr(&mut rt, "mine");
        let r = invoke(&mut loader, &mut rt, m, JValue::Ref(inst), &[mine]).unwrap();
        assert_eq!(str_of(&rt, r), "mine");
        // throwing target -> InvocationTargetException carrying the cause
        let m = lookup(&mut loader, &mut rt, "boom", &["java/lang/String"]).unwrap();
        let z = jstr(&mut rt, "z");
        let err = invoke(&mut loader, &mut rt, m, JValue::Null, &[z]).unwrap_err();
        assert_eq!(
            exc_class(&err),
            "java/lang/reflect/InvocationTargetException"
        );
        let ClassLoadError::JavaException {
            object: wrapper, ..
        } = err
        else {
            panic!("wrapper")
        };
        let cause = loader
            .invoke_static(
                "java/lang/reflect/InvocationTargetException",
                "getCause",
                "()Ljava/lang/Throwable;",
                &[JValue::Ref(wrapper)],
                &mut rt,
            )
            .expect("getCause")
            .unwrap();
        let JValue::Ref(ch) = cause else {
            panic!("cause ref expected, got {cause:?}")
        };
        assert_eq!(
            loader.class_name_of_handle(ch, &rt).as_deref(),
            Some("java/lang/IllegalStateException")
        );
    }

    #[test]
    fn lookup_does_not_initialize_but_invoke_does() {
        let (mut loader, mut rt) = setup();
        let m = lookup(&mut loader, &mut rt, "pick", &["java/lang/String"]).unwrap();
        assert_eq!(
            loader.get_static("demo/ReflTarget", "STATE"),
            Some(JValue::I32(0))
        );
        let x = jstr(&mut rt, "x");
        let _ = invoke(&mut loader, &mut rt, m, JValue::Null, &[x]).unwrap();
        assert_eq!(
            loader.get_static("demo/ReflTarget", "STATE"),
            Some(JValue::I32(41))
        );
        let sm = lookup(&mut loader, &mut rt, "state", &[]).unwrap();
        let r = invoke(&mut loader, &mut rt, sm, JValue::Null, &[]).unwrap();
        let JValue::Ref(h) = r else {
            panic!("boxed state expected")
        };
        assert_eq!(rt.heap.get_field(h, 0).unwrap(), JValue::I32(41));
    }
}
