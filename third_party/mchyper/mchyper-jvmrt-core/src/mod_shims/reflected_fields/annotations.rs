//! Walk only the framing of RuntimeVisibleAnnotations. Delegate values,
//! defaults and identity to the loader used by Field.getAnnotation.
use super::*;
use crate::classloader::CpEntry;

fn word(data: &mut &[u8]) -> Option<u16> {
    let (bytes, rest) = data.split_first_chunk()?;
    *data = rest;
    Some(u16::from_be_bytes(*bytes))
}

fn skip_pairs(data: &mut &[u8], depth: u8) -> Option<()> {
    for _ in 0..word(data)? {
        word(data)?;
        skip_value(data, depth)?;
    }
    Some(())
}

fn skip_value(data: &mut &[u8], depth: u8) -> Option<()> {
    if depth > 10 {
        return None;
    }
    match data.split_off_first()? {
        b'[' => {
            for _ in 0..word(data)? {
                skip_value(data, depth + 1)?;
            }
        }
        b'@' => {
            word(data)?;
            skip_pairs(data, depth + 1)?;
        }
        b'e' => {
            word(data)?;
            word(data)?;
        }
        b'B' | b'C' | b'D' | b'F' | b'I' | b'J' | b'S' | b'Z' | b'c' | b's' => {
            word(data)?;
        }
        _ => return None,
    }
    Some(())
}

fn names(mut data: &[u8], cp: &[CpEntry]) -> Option<Vec<String>> {
    let mut result = Vec::new();
    if !data.is_empty() {
        for _ in 0..word(&mut data)? {
            let CpEntry::Utf8(desc) = cp.get(usize::from(word(&mut data)?))? else {
                return None;
            };
            let ty = desc.strip_prefix('L')?.strip_suffix(';')?;
            if result.iter().any(|name| name == ty) {
                return None;
            }
            result.push(ty.to_owned());
            skip_pairs(&mut data, 0)?;
        }
    }
    data.is_empty().then_some(result)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for method in ["getAnnotations", "getDeclaredAnnotations"] {
        reg_ctx(
            loader,
            state,
            count,
            FIELD,
            method,
            "()[Ljava/lang/annotation/Annotation;",
            |loader, _, rt, args| {
                let mirror = recv_handle(args)?;
                let (owner, name) = identity(loader, rt, mirror)?;
                let field = metadata(loader, rt, mirror, &owner, &name)?;
                let class = loader
                    .declared_class(&owner)
                    .ok_or_else(|| ClassLoadError::ClassNotFound(owner.clone()))?;
                if class.fields.iter().filter(|f| f.name == name).count() != 1 {
                    return Err(format!("ambiguous annotation owner {owner}.{name}").into());
                }
                let types =
                    names(&field.visible_annotations, &class.const_pool).ok_or_else(|| {
                        loader.implicit_exception("java/lang/annotation/AnnotationFormatError", rt)
                    })?;
                let mut annotations = Vec::new();
                for ty in types {
                    let value = loader.reflected_annotation(&owner, Some(&name), &ty, false, rt)?;
                    if is_null_value(value) {
                        return Err(format!("missing field annotation {owner}.{name} {ty}").into());
                    }
                    annotations.push(value);
                }
                Ok(Some(alloc_object_array(rt, &annotations)))
            },
        );
    }
}
