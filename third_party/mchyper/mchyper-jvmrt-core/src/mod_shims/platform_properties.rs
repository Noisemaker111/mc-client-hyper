//! Collect only the host properties needed by the platform bytecode. No JVM
//! process, command line, environment dump, or writes to the game instance.
use std::{collections::HashMap, env, path::Path};

type Properties = HashMap<&'static str, String>;

pub(super) fn snapshot(java_home: Option<&Path>) -> Result<Properties, String> {
    let cwd = env::current_dir().map_err(|e| format!("reading user.dir: {e}"))?;
    let mut tmp = env::temp_dir();
    if cfg!(windows) {
        tmp.push("");
    }
    let mut p = Properties::from([
        (
            "line.separator",
            if cfg!(windows) { "\r\n" } else { "\n" }.into(),
        ),
        ("file.separator", std::path::MAIN_SEPARATOR_STR.into()),
        (
            "path.separator",
            if cfg!(windows) { ";" } else { ":" }.into(),
        ),
        (
            "os.arch",
            if cfg!(target_arch = "x86_64") {
                "amd64"
            } else {
                env::consts::ARCH
            }
            .into(),
        ),
        (
            "user.dir",
            cwd.to_str().ok_or("non-Unicode user.dir")?.into(),
        ),
        (
            "java.io.tmpdir",
            tmp.to_str().ok_or("non-Unicode temp directory")?.into(),
        ),
        ("file.encoding", "UTF-8".into()),
    ]);
    if let Some(home) = env::home_dir() {
        p.insert(
            "user.home",
            home.to_str().ok_or("non-Unicode user.home")?.into(),
        );
    }
    if let Ok(name) = env::var(if cfg!(windows) { "USERNAME" } else { "USER" }) {
        p.insert("user.name", name);
    }
    if let Some(home) = java_home {
        let home = std::path::absolute(home).map_err(|e| e.to_string())?;
        p.insert(
            "java.home",
            home.to_str().ok_or("non-Unicode java.home")?.into(),
        );
        if let Ok(release) = std::fs::read_to_string(home.join("release"))
            && let Some(version) = release
                .lines()
                .find_map(|s| s.strip_prefix("JAVA_VERSION=\"")?.strip_suffix('"'))
            && let Some(major) = version
                .split('.')
                .next()
                .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            p.insert("java.version", version.into());
            p.insert("java.specification.version", major.into());
        }
    }
    host(&mut p);
    Ok(p)
}

#[cfg(windows)]
fn host(p: &mut Properties) {
    #[repr(C)]
    struct Version {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        service_pack: [u16; 128],
        service_pack_major: u16,
        service_pack_minor: u16,
        suite_mask: u16,
        product_type: u8,
        reserved: u8,
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(version: *mut Version) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetACP() -> u32;
        fn GetLocaleInfoEx(name: *const u16, kind: u32, data: *mut u16, size: i32) -> i32;
    }
    // SAFETY: OSVERSIONINFOEXW has a C layout of scalar fields, including
    // the inline 128-WCHAR buffer. All-zero is valid and size selects EX.
    let mut v: Version = unsafe { std::mem::zeroed() };
    v.size = std::mem::size_of::<Version>() as u32;
    // SAFETY: writable, correctly sized structure for the duration of the call.
    if unsafe { RtlGetVersion(&mut v) } == 0 {
        p.insert("os.version", format!("{}.{}", v.major, v.minor));
        p.insert(
            "os.name",
            match (v.major, v.product_type, v.build) {
                (10, 1, 22000..) => "Windows 11",
                (10, 1, _) => "Windows 10",
                _ => "Windows",
            }
            .into(),
        );
    }
    // SAFETY: GetACP has no arguments or preconditions.
    let encoding = match unsafe { GetACP() } {
        65001 => "UTF-8".to_owned(),
        page => format!("Cp{page}"),
    };
    p.insert("native.encoding", encoding.clone());
    p.insert("sun.jnu.encoding", encoding);
    for (key, kind) in [("user.language", 0x59), ("user.country", 0x5a)] {
        let mut data = [0u16; 32];
        // SAFETY: null selects the user locale. The size is in WCHARs and
        // the returned count includes the trailing NUL.
        let n = unsafe {
            GetLocaleInfoEx(std::ptr::null(), kind, data.as_mut_ptr(), data.len() as i32)
        };
        if n > 1
            && let Ok(value) = String::from_utf16(&data[..n as usize - 1])
        {
            p.insert(key, value);
        }
    }
}

#[cfg(not(windows))]
fn host(p: &mut Properties) {
    p.insert(
        "os.name",
        if cfg!(target_os = "macos") {
            "Mac OS X"
        } else {
            "Linux"
        }
        .into(),
    );
    if let Ok(version) = std::fs::read_to_string("/proc/sys/kernel/osrelease") {
        p.insert("os.version", version.trim_end().into());
    }
    for key in ["native.encoding", "sun.jnu.encoding"] {
        p.insert(key, "UTF-8".into());
    }
    if let Some(locale) = ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .find_map(|name| env::var(name).ok().filter(|v| !v.is_empty()))
        && let Some((language, country)) = locale
            .split(['.', '@'])
            .next()
            .and_then(|s| s.split_once('_'))
    {
        p.insert("user.language", language.into());
        p.insert("user.country", country.into());
    }
}
