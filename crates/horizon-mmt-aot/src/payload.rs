//! Resolve literal payload type initializers without loading the mod into a JVM.
//! A type declaration alone does not register a handler or specify its direction.
use mchyper_ir::classfile::{CpEntry, ParsedClass, parse_class};

const TYPE: &str = "net/minecraft/network/protocol/common/custom/CustomPacketPayload$Type";
const LOCATION: &str = "net/minecraft/resources/ResourceLocation";
const FACTORY: &str =
    "(Ljava/lang/String;Ljava/lang/String;)Lnet/minecraft/resources/ResourceLocation;";

fn operand(code: &mut &[u8], opcode: u8) -> Option<u16> {
    let [op, hi, lo, rest @ ..] = *code else {
        return None;
    };
    if *op != opcode {
        return None;
    }
    *code = rest;
    Some(u16::from_be_bytes([*hi, *lo]))
}

fn literal<'a>(class: &'a ParsedClass, code: &mut &[u8]) -> Option<&'a str> {
    let index = if let [0x12, index, rest @ ..] = *code {
        *code = rest;
        u16::from(*index)
    } else {
        operand(code, 0x13)?
    };
    let CpEntry::String(index) = *class.cp.get(usize::from(index))? else {
        return None;
    };
    class.utf8(index)
}

fn factory(class: &ParsedClass, code: &mut &[u8]) -> Option<()> {
    let (owner, name, descriptor) = class.member_ref(operand(code, 0xb8)?)?;
    (owner == LOCATION && name == "fromNamespaceAndPath" && descriptor == FACTORY).then_some(())
}

/// Recognize a straight-line Type initializer with a literal location or a
/// constant-namespace factory. Unrecognized expressions remain unresolved.
pub fn payload_id(owner: &str, mut read: impl FnMut(&str) -> Option<Vec<u8>>) -> Option<String> {
    let class = parse_class(&read(owner)?).ok()?;
    if class.name != owner {
        return None;
    }
    let mut code = class.method("<clinit>")?.code.as_ref()?.code.as_slice();
    if class.class_name(operand(&mut code, 0xbb)?)? != TYPE {
        return None;
    }
    code = code.strip_prefix(&[0x59])?;
    let first = literal(&class, &mut code)?;
    let id = if matches!(code.first(), Some(0x12 | 0x13)) {
        let path = literal(&class, &mut code)?;
        factory(&class, &mut code)?;
        format!("{first}:{path}")
    } else {
        let (target, name, descriptor) = class.member_ref(operand(&mut code, 0xb8)?)?;
        if descriptor != "(Ljava/lang/String;)Lnet/minecraft/resources/ResourceLocation;" {
            return None;
        }
        if target == LOCATION && name == "parse" {
            if first.contains(':') {
                first.to_owned()
            } else {
                format!("minecraft:{first}")
            }
        } else {
            let helper = parse_class(&read(&target)?).ok()?;
            if helper.name != target {
                return None;
            }
            let method = helper
                .methods
                .iter()
                .find(|m| m.name == name && m.descriptor == descriptor && m.access & 8 != 0)?;
            let mut body = method.code.as_ref()?.code.as_slice();
            let namespace = literal(&helper, &mut body)?;
            body = body.strip_prefix(&[0x2a])?;
            factory(&helper, &mut body)?;
            if body != [0xb0] {
                return None;
            }
            format!("{namespace}:{first}")
        }
    };
    let (target, name, desc) = class.member_ref(operand(&mut code, 0xb7)?)?;
    if target != TYPE || name != "<init>" || desc != "(Lnet/minecraft/resources/ResourceLocation;)V"
    {
        return None;
    }
    let (target, _, desc) = class.member_ref(operand(&mut code, 0xb3)?)?;
    (target == owner && desc == format!("L{TYPE};")).then_some(id)
}

#[path = "registration.rs"]
pub mod registration;
