//! Class-file assembler and call helpers shared by several families' tests.

use super::*;
use crate::classloader::ModClassLoader;
use crate::mc_thunks::McRuntime;

#[derive(Clone, PartialEq)]
pub(super) enum Cp {
    Utf8(String),
    Class(u16),
    Str(u16),
    Fieldref(u16, u16),
    Methodref(u16, u16),
    InterfaceMethodref(u16, u16),
    NameAndType(u16, u16),
    MethodHandle(u8, u16),
    MethodType(u16),
    InvokeDynamic(u16, u16),
}

#[derive(Default)]
pub(super) struct CpBuilder {
    pub(super) entries: Vec<Option<Cp>>,
}

impl CpBuilder {
    pub(super) fn new() -> Self {
        Self { entries: vec![None] }
    }

    pub(super) fn push(&mut self, entry: Cp) -> u16 {
        if let Some(pos) = self
            .entries
            .iter()
            .position(|existing| existing.as_ref() == Some(&entry))
        {
            return pos as u16;
        }
        self.entries.push(Some(entry));
        (self.entries.len() - 1) as u16
    }

    pub(super) fn utf8(&mut self, text: &str) -> u16 {
        self.push(Cp::Utf8(text.to_owned()))
    }

    pub(super) fn class(&mut self, name: &str) -> u16 {
        let name_index = self.utf8(name);
        self.push(Cp::Class(name_index))
    }

    pub(super) fn string(&mut self, text: &str) -> u16 {
        let utf8_index = self.utf8(text);
        self.push(Cp::Str(utf8_index))
    }

    pub(super) fn nat(&mut self, name: &str, descriptor: &str) -> u16 {
        let name_index = self.utf8(name);
        let descriptor_index = self.utf8(descriptor);
        self.push(Cp::NameAndType(name_index, descriptor_index))
    }

    pub(super) fn fieldref(&mut self, owner: &str, name: &str, descriptor: &str) -> u16 {
        let class_index = self.class(owner);
        let nat_index = self.nat(name, descriptor);
        self.push(Cp::Fieldref(class_index, nat_index))
    }

    pub(super) fn methodref(&mut self, owner: &str, name: &str, descriptor: &str) -> u16 {
        let class_index = self.class(owner);
        let nat_index = self.nat(name, descriptor);
        self.push(Cp::Methodref(class_index, nat_index))
    }

    pub(super) fn interface_methodref(&mut self, owner: &str, name: &str, descriptor: &str) -> u16 {
        let class_index = self.class(owner);
        let nat_index = self.nat(name, descriptor);
        self.push(Cp::InterfaceMethodref(class_index, nat_index))
    }

    pub(super) fn method_handle(&mut self, kind: u8, methodref: u16) -> u16 {
        self.push(Cp::MethodHandle(kind, methodref))
    }

    pub(super) fn method_type(&mut self, descriptor: &str) -> u16 {
        let descriptor_index = self.utf8(descriptor);
        self.push(Cp::MethodType(descriptor_index))
    }

    pub(super) fn encode_table(&self, out: &mut Vec<u8>) {
        push_u2(out, self.entries.len() as u16);
        for entry in self.entries.iter().skip(1).flatten() {
            match entry {
                Cp::Utf8(text) => {
                    out.push(1);
                    push_u2(out, text.len() as u16);
                    out.extend_from_slice(text.as_bytes());
                }
                Cp::Class(index) => {
                    out.push(7);
                    push_u2(out, *index);
                }
                Cp::Str(index) => {
                    out.push(8);
                    push_u2(out, *index);
                }
                Cp::Fieldref(class_index, nat_index) => {
                    out.push(9);
                    push_u2(out, *class_index);
                    push_u2(out, *nat_index);
                }
                Cp::Methodref(class_index, nat_index) => {
                    out.push(10);
                    push_u2(out, *class_index);
                    push_u2(out, *nat_index);
                }
                Cp::InterfaceMethodref(class_index, nat_index) => {
                    out.push(11);
                    push_u2(out, *class_index);
                    push_u2(out, *nat_index);
                }
                Cp::NameAndType(name_index, descriptor_index) => {
                    out.push(12);
                    push_u2(out, *name_index);
                    push_u2(out, *descriptor_index);
                }
                Cp::MethodHandle(kind, index) => {
                    out.push(15);
                    out.push(*kind);
                    push_u2(out, *index);
                }
                Cp::MethodType(index) => {
                    out.push(16);
                    push_u2(out, *index);
                }
                Cp::InvokeDynamic(bootstrap, nat_index) => {
                    out.push(18);
                    push_u2(out, *bootstrap);
                    push_u2(out, *nat_index);
                }
            }
        }
    }
}

pub(super) struct FieldSpec {
    pub(super) access: u16,
    pub(super) name: &'static str,
    pub(super) descriptor: &'static str,
}

pub(super) struct MethodSpec {
    pub(super) access: u16,
    pub(super) name: &'static str,
    pub(super) descriptor: &'static str,
    pub(super) max_stack: u16,
    pub(super) max_locals: u16,
    pub(super) code: Vec<u8>,
}

pub(super) fn push_u2(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

pub(super) fn push_u4(out: &mut Vec<u8>, value: [u8; 4]) {
    out.extend_from_slice(&value);
}

pub(super) fn ref_code(op: u8, index: u16) -> Vec<u8> {
    vec![op, (index >> 8) as u8, (index & 0xFF) as u8]
}

pub(super) fn iface_code(index: u16, count: u8) -> Vec<u8> {
    vec![0xB9, (index >> 8) as u8, (index & 0xFF) as u8, count, 0]
}

pub(super) fn ldc_code(index: u16) -> Vec<u8> {
    if index < 256 {
        vec![0x12, index as u8]
    } else {
        vec![0x13, (index >> 8) as u8, (index & 0xFF) as u8]
    }
}

pub(super) fn invokedy_code(index: u16) -> Vec<u8> {
    vec![0xBA, (index >> 8) as u8, (index & 0xFF) as u8, 0, 0]
}

pub(super) fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_class(
    cp: &mut CpBuilder,
    name: &str,
    super_name: &str,
    fields: Vec<FieldSpec>,
    methods: Vec<MethodSpec>,
    bootstraps: Vec<(u16, Vec<u16>)>,
) -> Vec<u8> {
    let this_index = cp.class(name);
    let super_index = cp.class(super_name);
    let code_index = cp.utf8("Code");
    let field_refs: Vec<(u16, u16, u16)> = fields
        .iter()
        .map(|field| (field.access, cp.utf8(field.name), cp.utf8(field.descriptor)))
        .collect();
    let method_refs: Vec<(u16, u16, u16)> = methods
        .iter()
        .map(|method| {
            (
                method.access,
                cp.utf8(method.name),
                cp.utf8(method.descriptor),
            )
        })
        .collect();
    let bootstrap_name_index = if bootstraps.is_empty() {
        0
    } else {
        cp.utf8("BootstrapMethods")
    };
    let mut out: Vec<u8> = Vec::new();
    push_u4(&mut out, [0xCA, 0xFE, 0xBA, 0xBE]);
    push_u2(&mut out, 0);
    push_u2(&mut out, 65);
    cp.encode_table(&mut out);
    push_u2(&mut out, 0x0021);
    push_u2(&mut out, this_index);
    push_u2(&mut out, super_index);
    push_u2(&mut out, 0);
    push_u2(&mut out, field_refs.len() as u16);
    for (access, name_index, descriptor_index) in &field_refs {
        push_u2(&mut out, *access);
        push_u2(&mut out, *name_index);
        push_u2(&mut out, *descriptor_index);
        push_u2(&mut out, 0);
    }
    push_u2(&mut out, method_refs.len() as u16);
    for (method, (access, name_index, descriptor_index)) in methods.iter().zip(&method_refs) {
        push_u2(&mut out, *access);
        push_u2(&mut out, *name_index);
        push_u2(&mut out, *descriptor_index);
        push_u2(&mut out, 1);
        push_u2(&mut out, code_index);
        push_u4(&mut out, (12 + method.code.len() as u32).to_be_bytes());
        push_u2(&mut out, method.max_stack);
        push_u2(&mut out, method.max_locals);
        push_u4(&mut out, (method.code.len() as u32).to_be_bytes());
        out.extend_from_slice(&method.code);
        push_u2(&mut out, 0);
        push_u2(&mut out, 0);
    }
    if bootstraps.is_empty() {
        push_u2(&mut out, 0);
    } else {
        push_u2(&mut out, 1);
        push_u2(&mut out, bootstrap_name_index);
        let payload_len: u32 = bootstraps
            .iter()
            .map(|(_, args)| 4 + 2 * args.len() as u32)
            .sum::<u32>()
            + 2;
        push_u4(&mut out, payload_len.to_be_bytes());
        push_u2(&mut out, bootstraps.len() as u16);
        for (handle_index, args) in &bootstraps {
            push_u2(&mut out, *handle_index);
            push_u2(&mut out, args.len() as u16);
            for arg in args {
                push_u2(&mut out, *arg);
            }
        }
    }
    out
}

pub(super) fn jstr(rt: &mut McRuntime, text: &str) -> JValue {
    JValue::Ref(rt.heap.alloc_string(text))
}

pub(super) fn call_shim(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    owner: &str,
    name: &str,
    descriptor: &str,
    args: &[JValue],
) -> Option<JValue> {
    loader
        .invoke_static(owner, name, descriptor, args, rt)
        .unwrap_or_else(|err| panic!("{owner}.{name}{descriptor}: {err}"))
}

pub(super) fn str_value(rt: &McRuntime, value: Option<JValue>) -> String {
    match value {
        Some(JValue::Ref(handle)) => rt.heap.java_string(handle).expect("string").to_owned(),
        other => panic!("not a string: {other:?}"),
    }
}
