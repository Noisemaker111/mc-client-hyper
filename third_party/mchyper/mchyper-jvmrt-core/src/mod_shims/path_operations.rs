//! Default file-system paths. Java preserves "." and ".." until normalize().
//! We only use the loader's working directory, never per-drive host state.

use super::*;

const PATH: &str = "java/nio/file/Path";
const GET_PATH: &str = "(Ljava/lang/String;[Ljava/lang/String;)Ljava/nio/file/Path;";
const UNARY: &str = "()Ljava/nio/file/Path;";
const STRING_ARG: &str = "(Ljava/lang/String;)Ljava/nio/file/Path;";
const PATH_ARG: &str = "(Ljava/nio/file/Path;)Ljava/nio/file/Path;";
const INVALID_PATH: &str = "java/nio/file/InvalidPathException";
const REAL_PATH: &str = "([Ljava/nio/file/LinkOption;)Ljava/nio/file/Path;";

#[cfg(test)]
mod comparison;

#[derive(Clone, Copy)]
struct Syntax(char);

const HOST: Syntax = Syntax(std::path::MAIN_SEPARATOR);

fn drive(s: &str) -> bool {
    s.as_bytes().get(1) == Some(&b':') && s.as_bytes()[0].is_ascii_alphabetic()
}

impl Syntax {
    fn parse(self, input: &str) -> Result<String, String> {
        if self.0 == '/' {
            if input.contains('\0') {
                return Err(format!("Nul character not allowed: {input}"));
            }
            let mut out = input
                .split('/')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("/");
            if input.starts_with('/') {
                out.insert(0, '/');
            }
            return Ok(out);
        }

        // Windows strips extended-length prefixes before validation.
        let unc;
        let input = if let Some(tail) = input.strip_prefix(r"\\?\UNC\") {
            unc = format!(r"\\{tail}");
            unc.as_str()
        } else if let Some(tail) = input.strip_prefix(r"\\?\") {
            if !drive(tail) || !tail[2..].starts_with(['/', '\\']) {
                return Err(format!(
                    "Long path prefix can only be used with an absolute path: {tail}"
                ));
            }
            tail
        } else {
            input
        };
        let mut rest = input;
        let mut out = String::new();
        let mut unc_parts = 0;
        if input.starts_with(['/', '\\']) {
            rest = input.trim_start_matches(['/', '\\']);
            if input.len() - rest.len() >= 2 {
                unc_parts = 2;
                out.push('\\');
            }
            out.push('\\');
        } else if drive(input) {
            out.push_str(&input[..2]);
            rest = &input[2..];
            if rest.starts_with(['/', '\\']) {
                out.push('\\');
            }
        }

        let mut separator = false;
        while !rest.is_empty() {
            rest = rest.trim_start_matches(['/', '\\']);
            if rest.is_empty() {
                break;
            }
            let end = rest.find(['/', '\\']).unwrap_or(rest.len());
            let part = &rest[..end];
            let invalid = |reason: String, offset: usize| {
                let index = input[..input.len() - rest.len() + offset]
                    .encode_utf16()
                    .count();
                format!("{reason} at index {index}: {input}")
            };
            if let Some((i, c)) = part
                .char_indices()
                .find(|&(_, c)| c < ' ' || "<>:\"|?*".contains(c))
            {
                let reason = if unc_parts > 0 {
                    format!("Illegal character [{c}] in path")
                } else {
                    format!("Illegal char <{c}>")
                };
                return Err(invalid(reason, i));
            }
            if unc_parts == 0 && part.ends_with(' ') {
                return Err(invalid("Trailing char < >".to_owned(), end - 1));
            }
            if separator {
                out.push('\\');
            }
            out.push_str(part);
            if unc_parts > 0 {
                unc_parts -= 1;
                out.push('\\');
            } else {
                separator = true;
            }
            rest = &rest[end..];
        }
        match unc_parts {
            2 => Err(format!("UNC path is missing hostname: {input}")),
            1 => Err(format!("UNC path is missing sharename: {input}")),
            _ => Ok(out),
        }
    }

    // Called on parsed text. UNC roots include the separator after the share.
    fn root(self, path: &str) -> &str {
        if self.0 == '\\' {
            if path.starts_with(r"\\") {
                return &path[..path
                    .match_indices('\\')
                    .nth(3)
                    .map_or(path.len(), |(i, _)| i + 1)];
            }
            if drive(path) {
                return if path[2..].starts_with('\\') {
                    &path[..3]
                } else {
                    &path[..2]
                };
            }
        }
        if path.starts_with(self.0) {
            &path[..1]
        } else {
            ""
        }
    }

    fn absolute(self, path: &str) -> bool {
        if self.0 == '/' {
            path.starts_with('/')
        } else {
            self.root(path).len() > 2
        }
    }

    // None preserves the receiver's identity. A drive-relative prefix (C:)
    // permits leading parents, whereas a directory-relative root (\) does not.
    fn normalize(self, path: &str) -> Option<String> {
        let root = self.root(path);
        let tail = &path[root.len()..];
        let mut names = Vec::new();
        let mut changed = false;
        for name in tail.split(self.0) {
            match name {
                "." => changed = true,
                ".." if names.last().is_some_and(|n| *n != "..") => {
                    names.pop();
                    changed = true;
                }
                ".." if root.ends_with(self.0) => changed = true,
                _ => names.push(name),
            }
        }
        changed.then(|| format!("{root}{}", names.join(&self.0.to_string())))
    }

    fn parent(self, path: &str) -> Option<&str> {
        let root = self.root(path);
        if path == root {
            return None;
        }
        match path.rfind(self.0) {
            Some(i) if i >= root.len() => Some(&path[..i]),
            _ => (!root.is_empty()).then_some(root),
        }
    }

    fn file_name(self, path: &str) -> Option<&str> {
        let tail = &path[self.root(path).len()..];
        if !path.is_empty() && tail.is_empty() {
            None
        } else {
            tail.rsplit(self.0).next()
        }
    }

    // None means Path.resolve(Path) must return the other object unchanged.
    fn resolve(self, base: &str, other: &str) -> Option<String> {
        if self.absolute(other) {
            return None;
        }
        let root = self.root(base);
        let other_root = self.root(other);
        if other_root == "\\" {
            return Some(format!("{}{other}", root.trim_end_matches('\\')));
        }
        if !other_root.is_empty()
            && !root
                .strip_suffix('\\')
                .is_some_and(|r| r.eq_ignore_ascii_case(other_root))
        {
            return None;
        }
        let tail = &other[other_root.len()..];
        if base == root || base.ends_with(self.0) || other.is_empty() {
            Some(format!("{base}{tail}"))
        } else {
            Some(format!("{base}{}{tail}", self.0))
        }
    }

    fn make_absolute(self, path: &str, cwd: &str) -> Result<String, String> {
        if !self.absolute(cwd) {
            return Err("Path.toAbsolutePath requires absolute user.dir".to_owned());
        }
        if drive(path)
            && path.len() == 2
            && self
                .root(cwd)
                .strip_suffix('\\')
                .is_some_and(|d| d.eq_ignore_ascii_case(path))
        {
            return Ok(cwd.to_owned());
        }
        self.resolve(cwd, path).ok_or_else(|| {
            format!(
                "unsupported Path.toAbsolutePath: no working directory for {}",
                self.root(path)
            )
        })
    }
}

// Before System properties are initialized, use the same process directory
// as the snapshot. Avoid initializing unrelated JDK metadata from disk.
fn working_directory(st: &ShimState, rt: &McRuntime) -> Result<String, String> {
    if let Some(props) = st.system.system_properties {
        return st
            .collections.maps
            .get(&props.0)
            .and_then(|m| m.get(&string_key("user.dir")))
            .and_then(|v| heap_string(rt, *v))
            .ok_or_else(|| "missing user.dir".to_owned());
    }
    std::env::current_dir()
        .map_err(|err| format!("reading user.dir: {err}"))?
        .into_os_string()
        .into_string()
        .map_err(|_| "non-Unicode user.dir".to_owned())
}

pub(super) fn normalized_text(path: &str) -> String {
    HOST.normalize(path).unwrap_or_else(|| path.to_owned())
}

fn absolute_path(
    loader: &ModClassLoader,
    st: &ShimState,
    rt: &McRuntime,
    path: &str,
) -> Result<String, String> {
    let cwd = match &loader.isolated_root {
        Some(root) => root.to_str().ok_or("non-Unicode isolated root")?.to_owned(),
        None => working_directory(st, rt)?,
    };
    HOST.make_absolute(path, &HOST.parse(&cwd)?)
}

/// Keep the Java text and the in-memory NBT file key in sync.
pub(super) fn alloc_path(st: &mut ShimState, rt: &mut McRuntime, text: String) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_PATH, 0);
    let string = rt.heap.alloc_string(text.clone());
    set_object_prop(st, handle, "path", JValue::Ref(string));
    st.filesystem.files.insert(handle.0, text);
    JValue::Ref(handle)
}

fn path_text(st: &ShimState, rt: &McRuntime, handle: ObjHandle) -> Result<String, String> {
    if rt.heap.class_id_of(handle) != Some(SHIM_CLASS_PATH) {
        return Err("unsupported Path provider".to_owned());
    }
    let key = st.filesystem.files.get(&handle.0);
    let prop = object_prop_get(st, handle, "path");
    if !is_null_value(prop) {
        let text = heap_string(rt, prop).ok_or_else(|| "Path text is not a string".to_owned())?;
        if key == Some(&text) {
            return Ok(text);
        }
        return HOST.parse(&text);
    }
    HOST.parse(key.ok_or_else(|| "missing Path text".to_owned())?)
}

fn parse_path(
    loader: &mut ModClassLoader,
    st: &mut ShimState,
    rt: &mut McRuntime,
    input: &str,
) -> Result<String, ClassLoadError> {
    HOST.parse(input).map_err(|message| {
        let error = loader.implicit_exception(INVALID_PATH, rt);
        let ClassLoadError::JavaException { object, .. } = error else {
            return error;
        };
        let text = rt.heap.alloc_string(message.clone());
        mirror_field(rt, object, 0, JValue::Ref(text));
        st.exceptions.exceptions
            .insert(object.0, (INVALID_PATH.to_owned(), message));
        loader.thrown(object, rt)
    })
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
        "java/nio/file/FileSystem",
        "getPath",
        GET_PATH,
        |loader, state, rt, args| {
            let [_, first, more] = args else {
                return Err("getPath requires first and more".to_owned().into());
            };
            if is_null_value(*first) || is_null_value(*more) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            let mut input = str_arg(rt, args, 1)?;
            let array = more
                .as_ref()
                .ok_or_else(|| "missing path array".to_owned())?;
            // anewarray uses ClassId(8), native object arrays use the shim ID.
            let Ok(crate::heap::HeapObject::Instance {
                fields,
                class_id: SHIM_CLASS_OBJECT_ARRAY | ClassId(8),
            }) = rt.heap.object(array)
            else {
                return Err("getPath requires a String[]".to_owned().into());
            };
            for &value in fields {
                if is_null_value(value) {
                    return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
                }
                let part =
                    heap_string(rt, value).ok_or_else(|| "invalid path element".to_owned())?;
                if !part.is_empty() {
                    if !input.is_empty() {
                        input.push(HOST.0);
                    }
                    input.push_str(&part);
                }
            }
            let mut st = lock(state);
            let text = parse_path(loader, &mut st, rt, &input)?;
            Ok(Some(alloc_path(&mut st, rt, text)))
        },
    );
    reg(
        loader,
        state,
        count,
        PATH,
        "toString",
        "()Ljava/lang/String;",
        |state, rt, args| {
            let text = path_text(&lock(state), rt, recv_handle(args)?)?;
            Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
        },
    );
    for name in ["getFileName", "getParent", "normalize", "toAbsolutePath"] {
        reg_ctx(
            loader,
            state,
            count,
            PATH,
            name,
            UNARY,
            move |loader, state, rt, args| {
                let mut st = lock(state);
                let path = path_text(&st, rt, recv_handle(args)?)?;
                let result = match name {
                    "getFileName" if path.is_empty() => return Ok(Some(args[0])),
                    "getFileName" => HOST.file_name(&path).map(str::to_owned),
                    "getParent" => HOST.parent(&path).map(str::to_owned),
                    "normalize" => match HOST.normalize(&path) {
                        Some(text) => Some(text),
                        None => return Ok(Some(args[0])),
                    },
                    _ if HOST.absolute(&path) => return Ok(Some(args[0])),
                    _ => Some(absolute_path(loader, &st, rt, &path)?),
                };
                Ok(Some(
                    result.map_or(JValue::Null, |s| alloc_path(&mut st, rt, s)),
                ))
            },
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        PATH,
        "toRealPath",
        REAL_PATH,
        |loader, state, rt, args| {
            let [_, options] = args else {
                return Err("Path.toRealPath requires LinkOption[]".to_owned().into());
            };
            if is_null_value(*options) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            let array = options
                .as_ref()
                .ok_or_else(|| "expected LinkOption[]".to_owned())?;
            let Ok(crate::heap::HeapObject::Instance {
                fields,
                class_id: SHIM_CLASS_OBJECT_ARRAY | ClassId(8),
            }) = rt.heap.object(array)
            else {
                return Err("expected LinkOption[]".to_owned().into());
            };
            for &option in fields {
                if is_null_value(option) {
                    return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
                }
                if loader.get_static("java/nio/file/LinkOption", "NOFOLLOW_LINKS") != Some(option) {
                    return Err("unsupported isolated LinkOption".to_owned().into());
                }
            }
            // Only the mounted, link-free Windows namespace has verified lookup
            // semantics. In particular, never canonicalize a host path here.
            if !cfg!(windows) || loader.isolated_root.is_none() {
                return Err(
                    "Path.toRealPath requires an isolated Windows directory provider"
                        .to_owned()
                        .into(),
                );
            }
            let st = lock(state);
            let path = path_text(&st, rt, recv_handle(args)?)?;
            let absolute = if HOST.absolute(&path) {
                path
            } else {
                absolute_path(loader, &st, rt, &path)?
            };
            drop(st);
            let text = directories::real_path(loader, state, rt, &absolute)?;
            Ok(Some(alloc_path(&mut lock(state), rt, text)))
        },
    );
    for desc in [PATH_ARG, STRING_ARG] {
        reg_ctx(
            loader,
            state,
            count,
            PATH,
            "resolve",
            desc,
            move |loader, state, rt, args| {
                let [receiver, value] = args else {
                    return Err("Path.resolve requires one argument".to_owned().into());
                };
                if is_null_value(*value) {
                    return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
                }
                let mut st = lock(state);
                let base = path_text(&st, rt, recv_handle(args)?)?;
                let child = if desc == STRING_ARG {
                    let input = str_arg(rt, args, 1)?;
                    parse_path(loader, &mut st, rt, &input)?
                } else {
                    let handle = value.as_ref().ok_or_else(|| "expected Path".to_owned())?;
                    if rt.heap.class_id_of(handle) != Some(SHIM_CLASS_PATH) {
                        return Err(loader
                            .implicit_exception("java/nio/file/ProviderMismatchException", rt));
                    }
                    path_text(&st, rt, handle)?
                };
                if child.is_empty() {
                    return Ok(Some(*receiver));
                }
                match HOST.resolve(&base, &child) {
                    None if desc == PATH_ARG => Ok(Some(*value)),
                    result => Ok(Some(alloc_path(&mut st, rt, result.unwrap_or(child)))),
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_keeps_relative_parents_and_stops_at_roots() {
        let win = Syntax('\\');
        for (path, expected) in [
            ("", None),
            (r"..\..", None),
            (r".hidden\...\a.b", None),
            (r"a\b\..\..\..", Some("..")),
            (r"..\a\.\..\..\b", Some(r"..\..\b")),
            (r".\a\..", Some("")),
            (r"C:.\x", Some("C:x")),
            (r"C:a\..\..", Some("C:..")),
            (r"C:\..\a\..", Some(r"C:\")),
            (r"\..\x", Some(r"\x")),
            (r"\\server\share\..\x", Some(r"\\server\share\x")),
        ] {
            assert_eq!(win.normalize(path).as_deref(), expected, "{path}");
        }
        let unix = Syntax('/');
        assert_eq!(unix.normalize("/a/../../b").as_deref(), Some("/b"));
        assert_eq!(unix.normalize("C:/../b").as_deref(), Some("b"));
    }

    #[test]
    fn normalize_preserves_identity_and_updates_file_keys_without_a_mount() {
        let mut loader = ModClassLoader::new();
        let (_, state) = register_default_mod_shims_with_state(&mut loader);
        let mut rt = McRuntime::new();
        let text = HOST.parse("unknown/./../x").unwrap();
        let path = alloc_path(&mut lock(&state), &mut rt, text.clone());
        let mut normalize = |p: JValue| {
            loader
                .invoke_virtual(p.as_ref().unwrap(), "normalize", UNARY, &[], &mut rt)
                .unwrap()
                .unwrap()
        };
        let result = normalize(path);
        assert_ne!(result, path);
        assert_eq!(normalize(result), result);
        let original = path.as_ref().unwrap();
        assert_eq!(lock(&state).filesystem.files[&original.0], text);
        assert_eq!(lock(&state).filesystem.files[&result.as_ref().unwrap().0], "x");
        let empty = alloc_object_array(&mut rt, &[]);
        assert!(matches!(
            loader.invoke_virtual(original, "toRealPath", REAL_PATH, &[empty], &mut rt),
            Err(ClassLoadError::NativeBridgeError(reason)) if reason.contains("isolated")
        ));
    }

    #[cfg(windows)]
    #[test]
    fn real_path_rejects_escapes_foreign_options_and_unknown_entries() {
        let mut loader = ModClassLoader::new();
        loader.use_isolated_game_directory(r"C:\Isolated".into());
        let (_, state) = register_default_mod_shims_with_state(&mut loader);
        let mut rt = McRuntime::new();
        let empty = alloc_object_array(&mut rt, &[]);
        let fake = JValue::Ref(rt.heap.alloc_string("NOFOLLOW_LINKS"));
        let foreign = alloc_object_array(&mut rt, &[fake]);
        let mut lookup = |name: &str, options| {
            let p = alloc_path(&mut lock(&state), &mut rt, name.to_owned());
            loader.invoke_virtual(
                p.as_ref().unwrap(),
                "toRealPath",
                REAL_PATH,
                &[options],
                &mut rt,
            )
        };
        for (name, options) in [
            (r"..\Isolated\config", empty),
            (r"C:\Isolated-other\config", empty),
            (r"D:\Isolated\config", empty),
            (r"\\server\share\config", empty),
            ("config", foreign),
            ("config", fake),
        ] {
            assert!(
                matches!(
                    lookup(name, options),
                    Err(ClassLoadError::NativeBridgeError(_))
                ),
                "{name}"
            );
        }
        assert!(matches!(
            lookup(r"config\unmounted-link", empty),
            Err(ClassLoadError::JavaException { class, .. }) if class == "java/nio/file/NoSuchFileException"
        ));
        let dir = lookup(r"c:\isolated\CONFIG", empty)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        assert_eq!(rendered(&mut loader, &mut rt, dir), r"C:\Isolated\config");
    }

    // Microsoft JDK 21.0.13 on Windows. Exercise these vectors on Unix CI too.
    #[test]
    fn windows_roots_and_relative_components() {
        let win = Syntax('\\');
        assert_eq!(win.parse(r"\\?\C:\game\mods").unwrap(), r"C:\game\mods");
        assert_eq!(
            win.parse(r"\\?\UNC\host\share\a").unwrap(),
            r"\\host\share\a"
        );
        assert!(win.parse(r"\\?\rel").is_err());
        for (input, expected, parent, name) in [
            ("", "", None, Some("")),
            ("config", "config", None, Some("config")),
            ("a//./b/../", r"a\.\b\..", Some(r"a\.\b"), Some("..")),
            ("C:/", r"C:\", None, None),
            ("C:/one/", r"C:\one", Some(r"C:\"), Some("one")),
            ("C:child", "C:child", Some("C:"), Some("child")),
            ("C:", "C:", None, None),
            ("/one", r"\one", Some(r"\"), Some("one")),
            ("//host/share", r"\\host\share\", None, None),
            (
                "//host/share/file",
                r"\\host\share\file",
                Some(r"\\host\share\"),
                Some("file"),
            ),
        ] {
            let path = win.parse(input).unwrap();
            assert_eq!(path, expected);
            assert_eq!(win.parent(&path), parent, "{input}");
            assert_eq!(win.file_name(&path), name, "{input}");
        }
        let cwd = r"C:\game\mods";
        for (child, expected) in [
            ("", cwd),
            ("c:other", r"C:\game\mods\other"),
            ("C:", r"C:\game\mods\"),
            ("/x", r"C:\x"),
            ("D:/x", r"D:\x"),
            ("D:foo", "D:foo"),
            ("a//b/", r"C:\game\mods\a\b"),
            ("../x", r"C:\game\mods\..\x"),
        ] {
            let other = win.parse(child).unwrap();
            assert_eq!(win.resolve(cwd, &other).unwrap_or(other), expected);
        }
        assert_eq!(win.make_absolute("C:", cwd).unwrap(), cwd);
        assert_eq!(win.make_absolute(r"\one", cwd).unwrap(), r"C:\one");
        assert_eq!(
            win.make_absolute("c:child", cwd).unwrap(),
            r"C:\game\mods\child"
        );
        assert!(win.make_absolute("D:child", cwd).is_err());
        for (input, message) in [
            ("📦?", "Illegal char <?> at index 2: 📦?"),
            ("a /b", "Trailing char < > at index 1: a /b"),
            ("//host", "UNC path is missing sharename: //host"),
        ] {
            assert_eq!(win.parse(input).unwrap_err(), message);
        }
    }

    #[test]
    fn unix_preserves_windows_punctuation_and_backslashes() {
        let unix = Syntax('/');
        let path = unix.parse(r"//a//C:\one?/../").unwrap();
        assert_eq!(path, r"/a/C:\one?/..");
        assert_eq!(unix.parent(&path), Some(r"/a/C:\one?"));
        assert_eq!(unix.parent("/a"), Some("/"));
        assert_eq!(unix.file_name("/"), None);
        assert_eq!(unix.resolve(&path, "/other"), None);
        assert_eq!(unix.make_absolute("./x", "/tmp").unwrap(), "/tmp/./x");
        assert!(unix.parse("a\0b").is_err());
    }

    fn rendered(loader: &mut ModClassLoader, rt: &mut McRuntime, path: ObjHandle) -> String {
        let text = loader
            .invoke_virtual(path, "toString", "()Ljava/lang/String;", &[], rt)
            .unwrap()
            .unwrap();
        heap_string(rt, text).unwrap()
    }

    #[test]
    fn legacy_handles_and_loader_working_directory() {
        let mut rt = McRuntime::new();
        let mut st = ShimState::default();
        let dir = if cfg!(windows) { r"C:\game" } else { "/game" };
        let props = rt.heap.alloc_instance(crate::heap::CLASS_HASH_MAP, 0);
        st.system.system_properties = Some(props);
        st.collections.maps.entry(props.0).or_default().insert(
            string_key("user.dir"),
            JValue::Ref(rt.heap.alloc_string(dir)),
        );
        assert_eq!(working_directory(&st, &rt).unwrap(), dir);
        let legacy = rt.heap.alloc_instance(SHIM_CLASS_PATH, 0);
        st.filesystem.files.insert(legacy.0, "base//leaf".to_owned());
        assert_eq!(
            path_text(&st, &rt, legacy).unwrap(),
            ["base", "leaf"].join(std::path::MAIN_SEPARATOR_STR)
        );
        let text = rt.heap.alloc_string("config/");
        set_object_prop(&mut st, legacy, "path", JValue::Ref(text));
        assert_eq!(path_text(&st, &rt, legacy).unwrap(), "config");
    }

    #[test]
    fn paths_round_trip_through_both_overloads_and_file_keys() {
        let mut loader = ModClassLoader::new();
        let (_, state) = register_default_mod_shims_with_state(&mut loader);
        let mut rt = McRuntime::new();
        let fs = loader
            .invoke_static(
                "java/nio/file/FileSystems",
                "getDefault",
                "()Ljava/nio/file/FileSystem;",
                &[],
                &mut rt,
            )
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        let first = JValue::Ref(rt.heap.alloc_string("base/"));
        let parts = [
            JValue::Ref(rt.heap.alloc_string("")),
            JValue::Ref(rt.heap.alloc_string("leaf")),
        ];
        let more = alloc_object_array(&mut rt, &parts);
        let bad_parts = alloc_object_array(&mut rt, &[JValue::Null]);
        assert!(matches!(
            loader.invoke_virtual(fs, "getPath", GET_PATH, &[first, bad_parts], &mut rt),
            Err(ClassLoadError::JavaException { class, .. }) if class == "java/lang/NullPointerException"
        ));
        let base = loader
            .invoke_virtual(fs, "getPath", GET_PATH, &[first, more], &mut rt)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        let child = JValue::Ref(rt.heap.alloc_string("../config//item/"));
        let joined = loader
            .invoke_virtual(base, "resolve", STRING_ARG, &[child], &mut rt)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        let expected = ["base", "leaf", "..", "config", "item"].join(std::path::MAIN_SEPARATOR_STR);
        assert_eq!(rendered(&mut loader, &mut rt, joined), expected);
        assert_eq!(lock(&state).filesystem.files[&joined.0], expected);

        let mut unary = |path, name| {
            loader
                .invoke_virtual(path, name, UNARY, &[], &mut rt)
                .unwrap()
                .unwrap()
        };
        let parent = unary(joined, "getParent").as_ref().unwrap();
        let name = unary(joined, "getFileName");
        assert_eq!(unary(name.as_ref().unwrap(), "getParent"), JValue::Null);
        let absolute = unary(joined, "toAbsolutePath");
        let abs_handle = absolute.as_ref().unwrap();
        assert_eq!(unary(abs_handle, "toAbsolutePath"), absolute);
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(
            rendered(&mut loader, &mut rt, abs_handle),
            cwd.join(&expected).to_str().unwrap()
        );
        let rebuilt = loader
            .invoke_virtual(parent, "resolve", PATH_ARG, &[name], &mut rt)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        assert_eq!(rendered(&mut loader, &mut rt, rebuilt), expected);
        assert_eq!(
            loader
                .invoke_virtual(base, "resolve", PATH_ARG, &[absolute], &mut rt)
                .unwrap(),
            Some(absolute)
        );
        let empty = JValue::Ref(rt.heap.alloc_string(""));
        assert_eq!(
            loader
                .invoke_virtual(base, "resolve", STRING_ARG, &[empty], &mut rt)
                .unwrap(),
            Some(JValue::Ref(base))
        );

        let invalid = JValue::Ref(rt.heap.alloc_string("a\0b"));
        for (desc, value, expected_class) in [
            (STRING_ARG, invalid, INVALID_PATH),
            (STRING_ARG, JValue::Null, "java/lang/NullPointerException"),
            (PATH_ARG, JValue::Null, "java/lang/NullPointerException"),
            (PATH_ARG, first, "java/nio/file/ProviderMismatchException"),
        ] {
            let error = loader
                .invoke_virtual(base, "resolve", desc, &[value], &mut rt)
                .unwrap_err();
            assert!(
                matches!(error, ClassLoadError::JavaException { class, .. } if class == expected_class)
            );
        }
        let missing = rt.heap.alloc_instance(SHIM_CLASS_PATH, 0);
        assert!(matches!(
            loader.invoke_virtual(missing, "getParent", UNARY, &[], &mut rt),
            Err(ClassLoadError::NativeBridgeError(_))
        ));
        assert_eq!(
            rendered(&mut loader, &mut rt, base),
            ["base", "leaf"].join(std::path::MAIN_SEPARATOR_STR)
        );
    }
}
