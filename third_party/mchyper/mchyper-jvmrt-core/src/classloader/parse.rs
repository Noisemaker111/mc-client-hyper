use super::*;

pub(super) fn invalid(msg: impl Into<String>) -> ClassLoadError {
    ClassLoadError::InvalidBytecode(msg.into())
}

pub(super) fn default_value(descriptor: &str) -> JValue {
    match descriptor.chars().next() {
        Some('Z') | Some('B') | Some('C') | Some('S') | Some('I') => JValue::I32(0),
        Some('J') => JValue::I64(0),
        Some('F') | Some('D') => JValue::F64(0.0),
        _ => JValue::Null,
    }
}

/// Places call arguments into JVM local slots: `long`/`double` values
/// occupy two consecutive slots, matching the descriptor layout used by
/// explicit and implicit `lload`/`dload` instructions.
pub(super) fn bind_locals(
    descriptor: &str,
    args: &[JValue],
    max_locals: usize,
    is_static: bool,
) -> Result<Vec<JValue>, ClassLoadError> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return Err(invalid(format!("bad method descriptor: {descriptor}")));
    }
    let mut locals = vec![JValue::Null; max_locals];
    let mut i = 1_usize;
    let mut arg_index = 0_usize;
    let mut slot = 0_usize;
    if !is_static {
        if slot >= locals.len() {
            locals.resize(1, JValue::Null);
        }
        if let Some(&receiver) = args.first() {
            locals[0] = receiver;
        }
        arg_index = 1;
        slot = 1;
    }
    while i < bytes.len() && bytes[i] != b')' {
        let width = match bytes[i] {
            b'[' => {
                while i < bytes.len() && bytes[i] == b'[' {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'L' {
                    while i < bytes.len() && bytes[i] != b';' {
                        i += 1;
                    }
                }
                i += 1;
                1
            }
            b'L' => {
                while i < bytes.len() && bytes[i] != b';' {
                    i += 1;
                }
                i += 1;
                1
            }
            b'J' | b'D' => {
                i += 1;
                2
            }
            b'Z' | b'B' | b'C' | b'S' | b'I' | b'F' => {
                i += 1;
                1
            }
            other => {
                return Err(invalid(format!(
                    "bad descriptor byte {} in {descriptor}",
                    other as char
                )));
            }
        };
        if slot >= locals.len() {
            locals.resize(slot + 1, JValue::Null);
        }
        if let Some(&value) = args.get(arg_index) {
            locals[slot] = value;
        }
        arg_index += 1;
        slot += width;
    }
    if i >= bytes.len() {
        return Err(invalid(format!("unterminated descriptor: {descriptor}")));
    }
    Ok(locals)
}

/// Parses parameter field descriptors out of a JVM method descriptor.
pub(super) fn parse_descriptor_param_types(descriptor: &str) -> Vec<String> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 1_usize;
    while i < bytes.len() && bytes[i] != b')' {
        let start = i;
        match bytes[i] {
            b'[' => {
                while i < bytes.len() && bytes[i] == b'[' {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'L' {
                    while i < bytes.len() && bytes[i] != b';' {
                        i += 1;
                    }
                }
                if i < bytes.len() {
                    i += 1;
                }
            }
            b'L' => {
                while i < bytes.len() && bytes[i] != b';' {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
            }
            _ => i += 1,
        }
        if let Ok(slice) = std::str::from_utf8(&bytes[start..i]) {
            out.push(slice.to_owned());
        }
    }
    out
}

/// Number of argument values in a method descriptor (wide types are
/// one [`JValue`] word in this runtime).
pub(super) fn method_param_count(descriptor: &str) -> Result<usize, ClassLoadError> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return Err(invalid(format!("bad method descriptor: {descriptor}")));
    }
    let mut count = 0_usize;
    let mut i = 1_usize;
    while i < bytes.len() && bytes[i] != b')' {
        match bytes[i] {
            b'[' => {
                while i < bytes.len() && bytes[i] == b'[' {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'L' {
                    while i < bytes.len() && bytes[i] != b';' {
                        i += 1;
                    }
                }
                i += 1;
            }
            b'L' => {
                while i < bytes.len() && bytes[i] != b';' {
                    i += 1;
                }
                i += 1;
            }
            b'Z' | b'B' | b'C' | b'S' | b'I' | b'J' | b'F' | b'D' => i += 1,
            other => {
                return Err(invalid(format!(
                    "bad descriptor byte {} in {descriptor}",
                    other as char
                )));
            }
        }
        count += 1;
    }
    if i >= bytes.len() {
        return Err(invalid(format!("unterminated descriptor: {descriptor}")));
    }
    Ok(count)
}

/// Parameter type substrings of a method descriptor (e.g. `I`, `J`,
/// `Ljava/lang/String;`), for bit-decoding trampoline arguments.
pub(crate) fn descriptor_param_types(descriptor: &str) -> Result<Vec<String>, ClassLoadError> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return Err(invalid(format!("bad method descriptor: {descriptor}")));
    }
    let mut out = Vec::new();
    let mut i = 1usize;
    while i < bytes.len() && bytes[i] != b')' {
        let start = i;
        match bytes[i] {
            b'[' => {
                while i < bytes.len() && bytes[i] == b'[' {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'L' {
                    while i < bytes.len() && bytes[i] != b';' {
                        i += 1;
                    }
                }
                i += 1;
            }
            b'L' => {
                while i < bytes.len() && bytes[i] != b';' {
                    i += 1;
                }
                i += 1;
            }
            b'Z' | b'B' | b'C' | b'S' | b'I' | b'J' | b'F' | b'D' => i += 1,
            other => {
                return Err(invalid(format!(
                    "bad descriptor byte {} in {descriptor}",
                    other as char
                )));
            }
        }
        if i > bytes.len() {
            return Err(invalid(format!("unterminated descriptor: {descriptor}")));
        }
        out.push(descriptor[start..i].to_owned());
    }
    if i >= bytes.len() {
        return Err(invalid(format!("unterminated descriptor: {descriptor}")));
    }
    Ok(out)
}

pub(super) fn method_return_type(descriptor: &str) -> Result<char, ClassLoadError> {
    let ret = descriptor
        .rsplit(')')
        .next()
        .and_then(|tail| tail.chars().next())
        .ok_or_else(|| invalid(format!("bad method descriptor: {descriptor}")))?;
    Ok(ret)
}

pub(super) fn cp_utf8(cp: &[CpEntry], index: u16) -> Result<String, ClassLoadError> {
    match cp.get(usize::from(index)) {
        Some(CpEntry::Utf8(text)) => Ok(text.clone()),
        slot => Err(invalid(format!(
            "constant pool index {index} is not Utf8: {slot:?}"
        ))),
    }
}

pub(crate) fn cp_class_name(cp: &[CpEntry], index: u16) -> Result<String, ClassLoadError> {
    match cp.get(usize::from(index)) {
        Some(CpEntry::Class { name_index }) => cp_utf8(cp, *name_index),
        slot => Err(invalid(format!(
            "constant pool index {index} is not a Class: {slot:?}"
        ))),
    }
}

pub(super) fn cp_name_and_type(cp: &[CpEntry], index: u16) -> Result<(String, String), ClassLoadError> {
    match cp.get(usize::from(index)) {
        Some(CpEntry::NameAndType {
            name_index,
            descriptor_index,
        }) => Ok((cp_utf8(cp, *name_index)?, cp_utf8(cp, *descriptor_index)?)),
        slot => Err(invalid(format!(
            "constant pool index {index} is not a NameAndType: {slot:?}"
        ))),
    }
}

/// Resolves a field/method/interface-method reference pool entry to
/// `(class name, member name, descriptor)`.
pub(crate) fn cp_member_ref(cp: &[CpEntry], index: u16) -> Result<(String, String, String), ClassLoadError> {
    let (class_index, nat_index) = match cp.get(usize::from(index)) {
        Some(CpEntry::Fieldref {
            class_index,
            name_and_type_index,
        })
        | Some(CpEntry::Methodref {
            class_index,
            name_and_type_index,
        })
        | Some(CpEntry::InterfaceMethodref {
            class_index,
            name_and_type_index,
        }) => (*class_index, *name_and_type_index),
        slot => {
            return Err(invalid(format!(
                "constant pool index {index} is not a member reference: {slot:?}"
            )));
        }
    };
    let owner = cp_class_name(cp, class_index)?;
    let (name, descriptor) = cp_name_and_type(cp, nat_index)?;
    Ok((owner, name, descriptor))
}

pub(super) struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ClassLoadError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| invalid("classfile length overflow"))?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| invalid("truncated classfile"))?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, ClassLoadError> {
        Ok(self.take(1)?[0])
    }

    pub(super) fn u16(&mut self) -> Result<u16, ClassLoadError> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, ClassLoadError> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i32(&mut self) -> Result<i32, ClassLoadError> {
        Ok(self.u32()? as i32)
    }

    fn i64(&mut self) -> Result<i64, ClassLoadError> {
        let b = self.take(8)?;
        Ok(i64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn field_annotations(&mut self, cp: &[CpEntry]) -> Result<Vec<u8>, ClassLoadError> {
        let count = self.u16()?;
        let mut annotations = Vec::new();
        for _ in 0..count {
            let name = cp_utf8(cp, self.u16()?)?;
            let len = self.u32()? as usize;
            let payload = self.take(len)?;
            if name == "RuntimeVisibleAnnotations" {
                annotations = payload.to_vec();
            }
        }
        Ok(annotations)
    }
}

/// Parses a JVM `.class` file into a [`LoadedClass`]. The pool,
/// fields, interfaces, and every method's `Code` attribute are
/// extracted; malformed input fails closed with
/// [`ClassLoadError::InvalidBytecode`].
pub fn parse_jvm_class(bytes: &[u8]) -> Result<LoadedClass, ClassLoadError> {
    let mut cur = Cursor::new(bytes);
    if cur.u32()? != 0xCAFE_BABE {
        return Err(invalid("bad classfile magic"));
    }
    let minor = cur.u16()?;
    let major = cur.u16()?;
    if major >= 56 && !matches!(minor, 0 | u16::MAX) {
        return Err(invalid(format!("invalid classfile version {major}.{minor}")));
    }
    let cp_count = usize::from(cur.u16()?);
    let mut cp: Vec<CpEntry> = vec![CpEntry::Unused];
    while cp.len() < cp_count {
        let entry_pos = cp.len();
        let tag = cur.u8()?;
        let entry = match tag {
            1 => {
                let len = usize::from(cur.u16()?);
                let raw = cur.take(len)?;
                CpEntry::Utf8(String::from_utf8_lossy(raw).into_owned())
            }
            3 => CpEntry::Integer(cur.i32()?),
            4 => CpEntry::Float(f32::from_bits(cur.u32()?)),
            5 => CpEntry::Long(cur.i64()?),
            6 => CpEntry::Double(f64::from_bits(cur.i64()? as u64)),
            7 => CpEntry::Class {
                name_index: cur.u16()?,
            },
            8 => CpEntry::String {
                string_index: cur.u16()?,
            },
            9 => CpEntry::Fieldref {
                class_index: cur.u16()?,
                name_and_type_index: cur.u16()?,
            },
            10 => CpEntry::Methodref {
                class_index: cur.u16()?,
                name_and_type_index: cur.u16()?,
            },
            11 => CpEntry::InterfaceMethodref {
                class_index: cur.u16()?,
                name_and_type_index: cur.u16()?,
            },
            12 => CpEntry::NameAndType {
                name_index: cur.u16()?,
                descriptor_index: cur.u16()?,
            },
            15 => CpEntry::MethodHandle {
                kind: cur.u8()?,
                index: cur.u16()?,
            },
            16 => CpEntry::MethodType {
                descriptor_index: cur.u16()?,
            },
            17 | 18 => {
                let bootstrap = cur.u16()?;
                let index = cur.u16()?;
                if tag == 17 {
                    CpEntry::Dynamic { bootstrap, index }
                } else {
                    CpEntry::InvokeDynamic { bootstrap, index }
                }
            }
            19 => CpEntry::Module { index: cur.u16()? },
            20 => CpEntry::Package { index: cur.u16()? },
            other => return Err(invalid(format!("unknown constant pool tag {other}"))),
        };
        cp.push(entry);
        if matches!(cp[entry_pos], CpEntry::Long(_) | CpEntry::Double(_)) {
            cp.push(CpEntry::Unused);
        }
    }
    let access_flags = cur.u16()?;
    let this_index = cur.u16()?;
    let super_index = cur.u16()?;
    let name = cp_class_name(&cp, this_index)?;
    let super_name = if super_index == 0 {
        None
    } else {
        Some(cp_class_name(&cp, super_index)?)
    };
    let interface_count = usize::from(cur.u16()?);
    let mut interfaces = Vec::with_capacity(interface_count);
    for _ in 0..interface_count {
        interfaces.push(cp_class_name(&cp, cur.u16()?)?);
    }
    let mut fields = Vec::new();
    let field_count = usize::from(cur.u16()?);
    for _ in 0..field_count {
        let access = cur.u16()?;
        let field_name = cp_utf8(&cp, cur.u16()?)?;
        let descriptor = cp_utf8(&cp, cur.u16()?)?;
        fields.push(FieldMeta {
            visible_annotations: cur.field_annotations(&cp)?,
            access_flags: access,
            name: field_name,
            descriptor,
            is_static: access & 0x0008 != 0,
        });
    }
    let mut methods = Vec::new();
    let mut annotation_defaults = BTreeMap::new();
    let method_count = usize::from(cur.u16()?);
    for _ in 0..method_count {
        let access = cur.u16()?;
        let method_name = cp_utf8(&cp, cur.u16()?)?;
        let descriptor = cp_utf8(&cp, cur.u16()?)?;
        let attr_count = usize::from(cur.u16()?);
        let mut max_locals = 0_u16;
        let mut code: Vec<u8> = Vec::new();
        let mut exception_table: Vec<ExceptionHandler> = Vec::new();
        for _ in 0..attr_count {
            let attr_name = cp_utf8(&cp, cur.u16()?)?;
            let len = cur.u32()? as usize;
            let payload = cur.take(len)?;
            if attr_name == "AnnotationDefault" {
                let value = parse_element_value(&mut Cursor::new(payload), &cp, 0).unwrap_or(AnnVal::Other);
                annotation_defaults.insert(method_name.clone(), value);
            } else if attr_name == "Code" {
                let mut code_cur = Cursor::new(payload);
                code_cur.u16()?; // max_stack
                max_locals = code_cur.u16()?;
                let code_len = code_cur.u32()? as usize;
                code = code_cur.take(code_len)?.to_vec();
                let exc_count = usize::from(code_cur.u16()?);
                for _ in 0..exc_count {
                    let start_pc = code_cur.u16()?;
                    let end_pc = code_cur.u16()?;
                    let handler_pc = code_cur.u16()?;
                    let catch_index = code_cur.u16()?;
                    let catch_type = if catch_index == 0 {
                        None
                    } else {
                        Some(cp_class_name(&cp, catch_index)?)
                    };
                    exception_table.push(ExceptionHandler {
                        start_pc,
                        end_pc,
                        handler_pc,
                        catch_type,
                    });
                }
            }
        }
        methods.push(MethodCode {
            access_flags: access,
            is_public: access & 0x0001 != 0,
            name: method_name,
            descriptor,
            is_static: access & 0x0008 != 0,
            max_locals,
            code: code.into(),
            exception_table: exception_table.into(),
        });
    }
    let mut bootstrap_methods: Vec<BootstrapMethod> = Vec::new();
    let mut visible_annotations = Vec::new();
    let mut visible_type_annotations = Vec::new();
    let mut mod_annotation_id: Option<String> = None;
    let mut module_providers = Vec::new();
    let mut inner_access_flags = None;
    let class_attr_count = cur.u16()?;
    for _ in 0..class_attr_count {
        let attr_name = cp_utf8(&cp, cur.u16()?)?;
        let len = cur.u32()? as usize;
        let payload = cur.take(len)?;
        if attr_name == "Module" {
            // JVMS 4.7.25. Only provides entries participate in discovery.
            let mut module = Cursor::new(payload);
            module.take(6)?;
            let requires = usize::from(module.u16()?);
            module.take(requires * 6)?;
            for _ in 0..2 {
                for _ in 0..module.u16()? {
                    module.take(4)?;
                    let targets = usize::from(module.u16()?);
                    module.take(targets * 2)?;
                }
            }
            let uses = usize::from(module.u16()?);
            module.take(uses * 2)?;
            for _ in 0..module.u16()? {
                let service = cp_class_name(&cp, module.u16()?)?;
                for _ in 0..module.u16()? {
                    module_providers.push((service.clone(), cp_class_name(&cp, module.u16()?)?));
                }
            }
        } else if attr_name == "InnerClasses" {
            // Reflection uses the declaring class's InnerClasses entry for
            // nested visibility and static, which are absent from the header.
            let mut inner = Cursor::new(payload);
            for _ in 0..inner.u16()? {
                let class_index = inner.u16()?;
                inner.take(4)?;
                let flags = inner.u16()?;
                if class_index == this_index {
                    inner_access_flags = Some(flags);
                }
            }
        } else if attr_name == "BootstrapMethods" {
            let mut boot_cur = Cursor::new(payload);
            let boot_count = boot_cur.u16()?;
            for _ in 0..boot_count {
                let method_handle_index = boot_cur.u16()?;
                let arg_count = usize::from(boot_cur.u16()?);
                let mut arguments = Vec::with_capacity(arg_count);
                for _ in 0..arg_count {
                    arguments.push(boot_cur.u16()?);
                }
                bootstrap_methods.push(BootstrapMethod {
                    method_handle_index,
                    arguments,
                });
            }
        } else if attr_name == "RuntimeVisibleAnnotations" {
            visible_annotations = payload.to_vec();
            mod_annotation_id = parse_mod_annotation_id(payload, &cp);
        } else if attr_name == "RuntimeVisibleTypeAnnotations" {
            visible_type_annotations = payload.to_vec();
        }
    }
    let mut instance_field_slots = BTreeMap::new();
    let mut slot = 0_usize;
    for field in &fields {
        if !field.is_static {
            instance_field_slots.insert(field.name.clone(), slot);
            slot += 1;
        }
    }
    let mut vtable = BTreeMap::new();
    for method in &methods {
        if !method.is_static && method.name != "<init>" && method.name != "<clinit>" {
            vtable.insert(
                (method.name.clone(), method.descriptor.clone()),
                name.clone(),
            );
        }
    }
    Ok(LoadedClass {
        preview_major: (major >= 56 && minor == u16::MAX).then_some(major),
        access_flags,
        inner_access_flags,
        visible_annotations,
        visible_type_annotations,
        module_providers,
        annotation_defaults,
        name,
        super_name,
        interfaces,
        const_pool: Arc::new(cp),
        fields,
        methods,
        instance_field_slots,
        vtable,
        bootstrap_methods: Arc::new(bootstrap_methods),
        raw_bytes: Some(Arc::from(bytes)),
        mod_annotation_id,
    })
}

pub(super) fn parse_mod_annotation_id(payload: &[u8], cp: &[CpEntry]) -> Option<String> {
    let mut cur = Cursor::new(payload);
    let count = cur.u16().ok()?;
    for _ in 0..count {
        if let Some(found) = parse_one_annotation(&mut cur, cp, 0)? {
            return Some(found);
        }
    }
    None
}

pub(super) fn parse_one_annotation(
    cur: &mut Cursor<'_>,
    cp: &[CpEntry],
    depth: u8,
) -> Option<Option<String>> {
    if depth > 8 {
        return None;
    }
    let type_idx = cur.u16().ok()?;
    let desc = cp_utf8(cp, type_idx).ok()?;
    let is_mod_ann = matches!(
        desc.as_str(),
        "Lnet/neoforged/fml/common/Mod;" | "Lnet/minecraftforge/fml/common/Mod;"
    );
    let pair_count = cur.u16().ok()?;
    let mut found_id: Option<String> = None;
    let mut dist_values: Option<Vec<String>> = None;
    for _ in 0..pair_count {
        let name_idx = cur.u16().ok()?;
        let elem_name = cp_utf8(cp, name_idx).ok()?;
        let val = parse_element_value(cur, cp, depth + 1)?;
        if is_mod_ann
            && elem_name == "value"
            && let AnnVal::Str(ref id) = val
            && !id.is_empty()
        {
            found_id = Some(id.clone());
        } else if is_mod_ann && elem_name == "dist" {
            dist_values = match val {
                AnnVal::Enum(_, name) => Some(vec![name]),
                AnnVal::Array(values) => values.into_iter().map(|v| match v {
                    AnnVal::Enum(_, name) => Some(name),
                    _ => None,
                }).collect(),
                _ => None,
            };
        }
    }
    if let Some(ref dists) = dist_values
        && !dists.is_empty()
        && !dists.iter().any(|d| d == "DEDICATED_SERVER")
    {
        return Some(None);
    }
    Some(found_id)
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum AnnVal {
    Class(String),
    Enum(String, String),
    Int(i32),
    Str(String),
    Array(Vec<AnnVal>),
    Long(i64),
    Float(f32),
    Double(f64),
    Other,
}

pub(super) fn parse_element_value(
    cur: &mut Cursor<'_>,
    cp: &[CpEntry],
    depth: u8,
) -> Option<AnnVal> {
    if depth > 10 {
        return None;
    }
    let tag = cur.u8().ok()?;
    match tag {
        b's' => {
            let idx = cur.u16().ok()?;
            Some(cp_utf8(cp, idx).ok().map_or(AnnVal::Other, AnnVal::Str))
        }
        b'B' | b'C' | b'I' | b'S' | b'Z' => {
            match cp.get(usize::from(cur.u16().ok()?))? {
                CpEntry::Integer(value) => Some(AnnVal::Int(*value)),
                _ => None,
            }
        }
        b'c' => Some(AnnVal::Class(cp_utf8(cp, cur.u16().ok()?).ok()?)),
        b'D' | b'F' | b'J' => match (tag, cp.get(usize::from(cur.u16().ok()?))?) {
            (b'D', CpEntry::Double(value)) => Some(AnnVal::Double(*value)),
            (b'F', CpEntry::Float(value)) => Some(AnnVal::Float(*value)),
            (b'J', CpEntry::Long(value)) => Some(AnnVal::Long(*value)),
            _ => None,
        },
        b'e' => {
            let type_idx = cur.u16().ok()?;
            let const_idx = cur.u16().ok()?;
            Some(AnnVal::Enum(cp_utf8(cp, type_idx).ok()?, cp_utf8(cp, const_idx).ok()?))
        }
        b'@' => {
            let _ = parse_one_annotation(cur, cp, depth + 1)?;
            Some(AnnVal::Other)
        }
        b'[' => {
            let n = cur.u16().ok()?;
            (0..n).map(|_| parse_element_value(cur, cp, depth + 1))
                .collect::<Option<Vec<_>>>().map(AnnVal::Array)
        }
        _ => None,
    }
}

