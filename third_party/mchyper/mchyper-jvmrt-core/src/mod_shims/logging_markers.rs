//! Named SLF4J markers for the Log4j 2.22.1 provider. The provider aliases
//! detached markers and canonical markers. Reference edges belong to the
//! loader and point from the more specific marker to its parents.
use super::*;
use crate::classloader::SHIM_CLASS_LOG_MARKER;
use std::collections::{HashMap, HashSet};

const FACTORY: &str = "org/slf4j/MarkerFactory";
const MARKER: &str = "org/slf4j/Marker";
const GET: &str = "(Ljava/lang/String;)Lorg/slf4j/Marker;";
const ADD: &str = "(Lorg/slf4j/Marker;)V";
const TEST: &str = "(Lorg/slf4j/Marker;)Z";
const BY_NAME: &str = "(Ljava/lang/String;)Z";

#[derive(Default)]
pub(super) struct Markers {
    names: HashMap<String, ObjHandle>,
    values: HashMap<ObjHandle, (JValue, Vec<ObjHandle>)>,
}

impl Markers {
    fn contains(&self, root: ObjHandle, target: ObjHandle) -> bool {
        let mut pending = vec![root];
        let mut seen = HashSet::new();
        while let Some(handle) = pending.pop() {
            if handle == target {
                return true;
            }
            if seen.insert(handle) {
                pending.extend(&self.values[&handle].1);
            }
        }
        false
    }
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for method in ["getMarker", "getDetachedMarker"] {
        reg_ctx(
            loader,
            state,
            count,
            FACTORY,
            method,
            GET,
            |loader, state, rt, args| {
                let value = args
                    .first()
                    .copied()
                    .ok_or_else(|| "missing marker name".to_owned())?;
                if is_null_value(value) {
                    return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
                }
                let name = str_arg(rt, args, 0)?;
                let markers = &mut lock(state).logging_markers;
                if let Some(&handle) = markers.names.get(&name) {
                    return Ok(Some(JValue::Ref(handle)));
                }
                let handle = rt.heap.alloc_instance(SHIM_CLASS_LOG_MARKER, 0);
                markers.names.insert(name, handle);
                markers.values.insert(handle, (value, Vec::new()));
                Ok(Some(JValue::Ref(handle)))
            },
        );
    }
    for (method, desc) in [
        ("add", ADD),
        ("contains", TEST),
        ("contains", BY_NAME),
        ("getName", "()Ljava/lang/String;"),
        ("hasChildren", "()Z"),
        ("hasReferences", "()Z"),
        ("hashCode", "()I"),
        ("remove", TEST),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            MARKER,
            method,
            desc,
            move |loader, state, rt, args| {
                let handle = recv_handle(args)?;
                let markers = &mut lock(state).logging_markers;
                let (name, parents) = markers
                    .values
                    .get(&handle)
                    .ok_or_else(|| "unknown marker".to_owned())?;
                let flag = |value: bool| Ok(Some(JValue::I32(i32::from(value))));
                match method {
                    "getName" => return Ok(Some(*name)),
                    "hashCode" => {
                        let text = heap_string(rt, *name)
                            .ok_or_else(|| "invalid marker name".to_owned())?;
                        return Ok(Some(JValue::I32(java_hash(&text).wrapping_add(31))));
                    }
                    "hasReferences" | "hasChildren" => return flag(!parents.is_empty()),
                    _ => {}
                }
                let arg = args
                    .get(1)
                    .copied()
                    .ok_or_else(|| "missing marker argument".to_owned())?;
                if is_null_value(arg) {
                    if method == "remove" || desc == BY_NAME {
                        return flag(false);
                    }
                    return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
                }
                if desc == BY_NAME {
                    let key = str_arg(rt, args, 1)?;
                    return flag(
                        markers
                            .names
                            .get(&key)
                            .is_some_and(|&target| markers.contains(handle, target)),
                    );
                }
                let target = arg
                    .as_ref()
                    .filter(|h| markers.values.contains_key(h))
                    .ok_or_else(|| "foreign marker".to_owned())?;
                if method == "contains" {
                    return flag(markers.contains(handle, target));
                }
                if method == "add" {
                    if !parents.contains(&target) && !markers.contains(target, handle) {
                        markers.values.get_mut(&handle).unwrap().1.push(target);
                    }
                    return Ok(None);
                }
                let parents = &mut markers.values.get_mut(&handle).unwrap().1;
                let before = parents.len();
                parents.retain(|&h| h != target);
                flag(before != parents.len())
            },
        );
    }
}

#[test]
fn markers_match_pinned_provider_identity_and_transitive_membership() {
    let mut rt = McRuntime::new();
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    let mut get = |text: &str, method| {
        let arg = JValue::Ref(rt.heap.alloc_string(text));
        loader
            .invoke_static(FACTORY, method, GET, &[arg], &mut rt)
            .unwrap()
            .unwrap()
    };
    let a = get("a", "getMarker");
    assert_eq!(a, get("a", "getDetachedMarker"));
    let b = get("b", "getMarker");
    let c = get("c", "getMarker");
    let key = JValue::Ref(rt.heap.alloc_string("c"));
    let mut call = |value: JValue, name, desc, args: &[JValue]| {
        loader.invoke_virtual(value.as_ref().unwrap(), name, desc, args, &mut rt)
    };
    let yes = Some(JValue::I32(1));
    let no = Some(JValue::I32(0));
    assert_eq!(
        call(a, "hashCode", "()I", &[]).unwrap(),
        Some(JValue::I32(128))
    );
    assert_eq!(call(a, "contains", TEST, &[a]).unwrap(), yes);
    assert_eq!(call(a, "contains", BY_NAME, &[key]).unwrap(), no);
    call(a, "add", ADD, &[b]).unwrap();
    call(a, "add", ADD, &[b]).unwrap();
    call(b, "add", ADD, &[c]).unwrap();
    assert_eq!(call(a, "contains", BY_NAME, &[key]).unwrap(), yes);
    assert_eq!(call(a, "remove", TEST, &[c]).unwrap(), no);
    assert!(call(a, "add", ADD, &[key]).is_err());
    assert_eq!(call(a, "remove", TEST, &[b]).unwrap(), yes);
    assert_eq!(call(a, "hasReferences", "()Z", &[]).unwrap(), no);
    assert_eq!(call(a, "contains", BY_NAME, &[JValue::Null]).unwrap(), no);
    assert!(
        matches!(call(a,"contains",TEST,&[JValue::Null]),Err(ClassLoadError::JavaException{class,..}) if class=="java/lang/IllegalArgumentException")
    );
}
