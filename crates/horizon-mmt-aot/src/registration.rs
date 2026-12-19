//! Static evidence for play registrations. This does not install packet handlers.
use super::{TYPE, literal, operand, payload_id};
use mchyper_ir::classfile::{ParsedClass, parse_class};
use serde::Serialize;

const REG: &str = "net/neoforged/neoforge/network/registration/PayloadRegistrar";
const EVENT: &str = "net/neoforged/neoforge/network/event/RegisterPayloadHandlersEvent";
const FLOW: &str = "net/minecraft/network/protocol/PacketFlow";

#[derive(Debug, Serialize)]
pub struct Declaration {
    pub id: String,
    pub version: String,
    pub flow: i32,
    pub optional: bool,
    pub owner: String,
}

fn member(class: &ParsedClass, code: &mut &[u8], opcode: u8) -> Option<(String, String, String)> {
    class.member_ref(operand(code, opcode)?)
}

fn direction(name: &str) -> Option<i32> {
    match name {
        "playToServer" => Some(0),
        "playToClient" => Some(1),
        _ => None,
    }
}

// Recognize a reflective class wrapper only when its actual side comparison
// branches around the matching registrar invocation on inequality.
fn wrapper_flow(helper: &ParsedClass, code: &[u8], message: &ParsedClass) -> Option<i32> {
    for (pos, _) in code.iter().enumerate().filter(|(_, op)| **op == 0xb9) {
        let mut branch = &code[pos..];
        let Some((interface, method, desc)) = member(helper, &mut branch, 0xb9) else {
            continue;
        };
        if desc != format!("()L{FLOW};") || !message.interfaces.contains(&interface) {
            continue;
        }
        let mut body = message
            .methods
            .iter()
            .find(|m| m.name == method && m.descriptor == desc)?
            .code
            .as_ref()?
            .code
            .as_slice();
        let actual = member(message, &mut body, 0xb2)?;
        if actual.0 != FLOW || body != [0xb0] {
            continue;
        }
        branch = branch.strip_prefix(&[1, 0])?;
        if member(helper, &mut branch, 0xb2)? != actual {
            continue;
        }
        let equals = member(helper, &mut branch, 0xb6)?;
        if equals.0 != FLOW || equals.1 != "equals" || equals.2 != "(Ljava/lang/Object;)Z" {
            return None;
        }
        let before = branch.len();
        let skip = usize::from(operand(&mut branch, 0x99)?);
        branch = branch.strip_prefix(&[0x2a, 0x2c])?;
        let get_type = member(helper, &mut branch, 0xb9)?;
        if get_type.0 != interface || get_type.2 != format!("()L{TYPE};") {
            return None;
        }
        branch = branch.strip_prefix(&[1, 0, 0x2d, 0x19, 4])?;
        let call = member(helper, &mut branch, 0xb6)?;
        if call.0 != REG || skip != before - branch.len() + 4 || !branch.starts_with(&[0x57, 0xa7])
        {
            return None;
        }
        let flow = direction(&call.1)?;
        if actual.1 != ["SERVERBOUND", "CLIENTBOUND"][flow as usize] {
            return None;
        }
        return Some(flow);
    }
    None
}

pub fn declarations(
    class_bytes: &[u8],
    mut read: impl FnMut(&str) -> Option<Vec<u8>>,
) -> Vec<Declaration> {
    let Ok(class) = parse_class(class_bytes) else {
        return vec![];
    };
    class
        .methods
        .iter()
        .filter(|m| m.descriptor == format!("(L{EVENT};)V"))
        .filter_map(|method| {
            let mut code = method.code.as_ref()?.code.as_slice();
            let arg = if method.access & 8 != 0 { 0 } else { 1 };
            code = code.strip_prefix(&[0x2a + arg])?;
            let mut version = literal(&class, &mut code)?;
            let factory = member(&class, &mut code, 0xb6)?;
            if factory
                != (
                    EVENT.into(),
                    "registrar".into(),
                    format!("(Ljava/lang/String;)L{REG};"),
                )
            {
                return None;
            }
            if matches!(code.first(), Some(0x12 | 0x13)) {
                version = literal(&class, &mut code)?;
                let call = member(&class, &mut code, 0xb6)?;
                if call != (REG.into(), "versioned".into(), factory.2) {
                    return None;
                }
            }
            let slot = code.first()?.checked_sub(0x4b)?;
            if slot > 3 {
                return None;
            }
            code = &code[1..];
            let mut out = Vec::new();
            while code != [0xb1] {
                code = code.strip_prefix(&[0x2a + slot])?;
                let (owner, flow) = if code.first() == Some(&0xb2) {
                    let field = member(&class, &mut code, 0xb2)?;
                    let codec = member(&class, &mut code, 0xb2)?;
                    if field.2 != format!("L{TYPE};")
                        || field.0 != codec.0
                        || codec.2 != "Lnet/minecraft/network/codec/StreamCodec;"
                    {
                        return None;
                    }
                    operand(&mut code, 0xba)?;
                    code = code.strip_prefix(&[0, 0])?;
                    let call = member(&class, &mut code, 0xb6)?;
                    if call.0 != REG {
                        return None;
                    }
                    code = code.strip_prefix(&[0x57])?;
                    (field.0, direction(&call.1)?)
                } else {
                    let index = if let [0x12, index, rest @ ..] = code {
                        code = rest;
                        u16::from(*index)
                    } else {
                        operand(&mut code, 0x13)?
                    };
                    let owner = class.class_name(index)?;
                    let call = member(&class, &mut code, 0xb8)?;
                    if call.2 != format!("(L{REG};Ljava/lang/Class;)V") {
                        return None;
                    }
                    let helper = parse_class(&read(&call.0)?).ok()?;
                    let msg = parse_class(&read(&owner)?).ok()?;
                    let body = helper
                        .methods
                        .iter()
                        .find(|m| m.name == call.1 && m.descriptor == call.2)?
                        .code
                        .as_ref()?;
                    (owner, wrapper_flow(&helper, &body.code, &msg)?)
                };
                out.push(Declaration {
                    id: payload_id(&owner, &mut read)?,
                    version: version.into(),
                    flow,
                    optional: false,
                    owner,
                });
            }
            Some(out)
        })
        .flatten()
        .collect()
}
