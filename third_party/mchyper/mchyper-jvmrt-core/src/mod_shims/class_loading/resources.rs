//! Enumerate actual indexed entries. URL streams reopen the exact archive
//! entry on each call and never open an arbitrary path supplied by Java.
use super::*;
use crate::classloader::{SHIM_CLASS_ENUMERATION, SHIM_CLASS_RESOURCE_URL};
use crate::platform_loader::{ClassByteSource, PlatformClassIndex};

#[derive(Clone)]
pub(super) struct Location {
    index: Arc<PlatformClassIndex>,
    source: ClassByteSource,
    external: Option<String>,
}

fn escape(path: &str) -> String {
    let mut result = String::new();
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"/:.-_~".contains(&b) {
            result.push(b as char);
        } else {
            result.push_str(&format!("%{b:02X}"));
        }
    }
    result
}

fn locations(loader: &ModClassLoader, scope: Scope, name: &str) -> Result<Vec<Location>, String> {
    let mut modules = Vec::new();
    let mut jars = Vec::new();
    for index in loader.resource_indices() {
        for (path, source) in index.resources_named(name) {
            let module = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".jmod"));
            if let Some(module) = module {
                if !name.ends_with(".class") {
                    return Err(format!(
                        "module resource visibility unresolved for {module}/{name}"
                    ));
                }
                if defining(loader, name.trim_end_matches(".class")) <= scope {
                    modules.push(Location {
                        index: index.clone(),
                        source,
                        external: Some(format!("jrt:/{module}/{}", escape(name))),
                    });
                }
                continue;
            }
            if scope != Scope::App {
                continue;
            }
            let external = if matches!(source, ClassByteSource::JarEntry { .. }) {
                let path = std::path::absolute(path).map_err(|err| err.to_string())?;
                let path = path
                    .to_str()
                    .ok_or_else(|| "non-UTF8 archive path".to_owned())?
                    .replace('\\', "/");
                Some(format!(
                    "jar:file:/{}!/{}",
                    escape(path.trim_start_matches('/')),
                    escape(name)
                ))
            } else {
                // Nested resources have a real stream, but their external URL
                // syntax depends on the mod loader's filesystem provider.
                None
            };
            jars.push(Location {
                index: index.clone(),
                source,
                external,
            });
        }
    }
    modules.extend(jars);
    Ok(modules)
}

fn location(state: &Arc<Mutex<ShimState>>, args: &[JValue]) -> Result<Location, String> {
    lock(state)
        .class_loaders
        .urls
        .get(&recv_handle(args)?)
        .cloned()
        .ok_or_else(|| "not an indexed resource URL".to_owned())
}

fn stream(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    resource: Location,
) -> Result<JValue, ClassLoadError> {
    let loc = match resource.source {
        ClassByteSource::JarEntry { entry_loc, .. } => entry_loc,
        ClassByteSource::NestedJarEntry {
            class_entry_loc, ..
        } => class_entry_loc,
    };
    if loc.uncompressed_size > 16 * 1024 * 1024 || loc.compressed_size > 16 * 1024 * 1024 {
        return Err("resource too large for in-memory stream".to_owned().into());
    }
    let bytes = resource
        .index
        .read_source(resource.source)
        .ok_or_else(|| loader.implicit_exception("java/io/IOException", rt))?;
    let data = rt
        .heap
        .alloc_instance(crate::classloader::CLASS_ARRAY_BYTE, bytes.len());
    for (i, b) in bytes.into_iter().enumerate() {
        rt.heap
            .set_field(data, i, JValue::I32(i32::from(b as i8)))
            .map_err(|e| format!("resource bytes: {e:?}"))?;
    }
    let class = "java/io/ByteArrayInputStream";
    let input = loader.new_instance(class, rt)?;
    loader.invoke_constructor(input, class, "([B)V", &[JValue::Ref(data)], rt)?;
    Ok(JValue::Ref(input))
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for (method, desc) in [
        (
            "getResources",
            "(Ljava/lang/String;)Ljava/util/Enumeration;",
        ),
        ("getResource", "(Ljava/lang/String;)Ljava/net/URL;"),
        (
            "getResourceAsStream",
            "(Ljava/lang/String;)Ljava/io/InputStream;",
        ),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            LOADER,
            method,
            desc,
            move |l, s, r, a| {
                let scope = scope_of(s, a[0])?;
                if is_null_value(a[1]) {
                    return Err(l.implicit_exception("java/lang/NullPointerException", r));
                }
                let name = str_arg(r, a, 1)?;
                let mut matches = locations(l, scope, &name)?.into_iter();
                let url = |rt: &mut McRuntime, resource| {
                    let h = rt.heap.alloc_instance(SHIM_CLASS_RESOURCE_URL, 0);
                    lock(s).class_loaders.urls.insert(h, resource);
                    JValue::Ref(h)
                };
                if method == "getResources" {
                    let values = matches.map(|v| url(r, v)).collect();
                    let enumeration = r.heap.alloc_instance(SHIM_CLASS_ENUMERATION, 0);
                    lock(s).collections.iterators.insert(enumeration.0, (values, 0));
                    return Ok(Some(JValue::Ref(enumeration)));
                }
                let Some(first) = matches.next() else {
                    return Ok(Some(JValue::Null));
                };
                if method == "getResourceAsStream" {
                    stream(l, r, first).map(Some)
                } else {
                    Ok(Some(url(r, first)))
                }
            },
        );
    }
    for (method, desc) in [
        ("hasMoreElements", "()Z"),
        ("nextElement", "()Ljava/lang/Object;"),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            "java/util/Enumeration",
            method,
            desc,
            move |l, s, r, a| {
                let h = recv_handle(a)?;
                let mut st = lock(s);
                let (items, pos) = st
                    .collections.iterators
                    .get_mut(&h.0)
                    .ok_or_else(|| "unknown resource enumeration".to_owned())?;
                if method == "hasMoreElements" {
                    return Ok(Some(JValue::I32(i32::from(*pos < items.len()))));
                }
                if let Some(value) = items.get(*pos).copied() {
                    *pos += 1;
                    Ok(Some(value))
                } else {
                    drop(st);
                    Err(l.implicit_exception("java/util/NoSuchElementException", r))
                }
            },
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        "java/net/URL",
        "openStream",
        "()Ljava/io/InputStream;",
        |l, s, r, a| stream(l, r, location(s, a)?).map(Some),
    );
    for method in ["toExternalForm", "toString"] {
        reg(
            loader,
            state,
            count,
            "java/net/URL",
            method,
            "()Ljava/lang/String;",
            |s, r, a| {
                let url = location(s, a)?
                    .external
                    .ok_or_else(|| "nested resource URL requires loader provider".to_owned())?;
                Ok(Some(JValue::Ref(r.heap.alloc_string(url))))
            },
        );
    }
}
