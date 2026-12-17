//! Multi-era proof: legacy Java 5/6 `jsr`/`ret` (and `wide ret`)
//! classfiles plus Java 26 (major 70) classfiles lift cleanly, and the
//! real RLCraft 1.12.2 + Fabric 1.14.4–26.2 corpora lift through
//! `PackCache` at >98% unique coded-method coverage with zero panics.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use mchyper_ir::classfile::{extract_jar_classes, lift_class_method, parse_class};
use mchyper_ir::pack_cache::PackCache;
use mchyper_ir::verify_func;

// ------------------------------------------------------- synthetic class

struct CpBuilder {
    entries: Vec<Vec<u8>>,
}

impl CpBuilder {
    fn new() -> Self {
        Self {
            entries: vec![Vec::new()],
        }
    }

    fn add(&mut self, entry: Vec<u8>) -> u16 {
        if let Some(pos) = self.entries.iter().position(|e| *e == entry) {
            return pos as u16;
        }
        self.entries.push(entry);
        (self.entries.len() - 1) as u16
    }

    fn utf8(&mut self, text: &str) -> u16 {
        let mut entry = vec![1u8];
        entry.extend_from_slice(&(text.len() as u16).to_be_bytes());
        entry.extend_from_slice(text.as_bytes());
        self.add(entry)
    }

    fn class(&mut self, name: &str) -> u16 {
        let name_idx = self.utf8(name);
        let mut entry = vec![7u8];
        entry.extend_from_slice(&name_idx.to_be_bytes());
        self.add(entry)
    }
}

fn code_attribute(code: &[u8], max_locals: u16) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&4u16.to_be_bytes()); // max_stack
    body.extend_from_slice(&max_locals.to_be_bytes());
    body.extend_from_slice(&(code.len() as u32).to_be_bytes());
    body.extend_from_slice(code);
    body.extend_from_slice(&0u16.to_be_bytes()); // exception table
    body.extend_from_slice(&0u16.to_be_bytes()); // attributes
    body
}

/// One public static coded method: `(name, descriptor, code, max_locals)`.
type MethodSpec = (&'static str, &'static str, &'static [u8], u16);

fn build_class(class_name: &str, major: u16, methods: &[MethodSpec]) -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let this_idx = cp.class(class_name);
    let super_idx = cp.class("java/lang/Object");
    let code_idx = cp.utf8("Code");
    let specs: Vec<(u16, u16, Vec<u8>)> = methods
        .iter()
        .map(|(name, desc, code, max_locals)| {
            (
                cp.utf8(name),
                cp.utf8(desc),
                code_attribute(code, *max_locals),
            )
        })
        .collect();

    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(&0xcafe_babe_u32.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes()); // minor
    out.extend_from_slice(&major.to_be_bytes());
    out.extend_from_slice(&(cp.entries.len() as u16).to_be_bytes());
    for entry in cp.entries.iter().skip(1) {
        out.extend_from_slice(entry);
    }
    out.extend_from_slice(&0x0021u16.to_be_bytes()); // public super
    out.extend_from_slice(&this_idx.to_be_bytes());
    out.extend_from_slice(&super_idx.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes()); // interfaces
    out.extend_from_slice(&0u16.to_be_bytes()); // fields
    out.extend_from_slice(&(specs.len() as u16).to_be_bytes());
    for (name_idx, desc_idx, body) in &specs {
        out.extend_from_slice(&0x0009u16.to_be_bytes()); // public static
        out.extend_from_slice(&name_idx.to_be_bytes());
        out.extend_from_slice(&desc_idx.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes()); // one attribute
        out.extend_from_slice(&code_idx.to_be_bytes());
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(body);
    }
    out.extend_from_slice(&0u16.to_be_bytes()); // class attributes
    out
}

#[test]
fn synthetic_legacy_java6_jsr_ret_and_java26_classfiles_lift_cleanly() {
    // Java 5 (major 49) class exercising every legacy subroutine form:
    // `sub`     jsr -> subroutine (astore_1; iconst_1; pop; ret 1); return
    // `subw`    jsr_w -> subroutine (astore_1; ret 1); return
    // `wide`    iconst_1; astore_1; wide ret 1
    // `retint`  jsr; iconst_5; ireturn   |   subroutine: astore_1; ret 1
    const SUB: &[u8] = &[
        0xa8, 0x00, 0x08, // 0: jsr 8
        0xb1, // 3: return
        0x00, 0x00, 0x00, 0x00, // 4..8: nop padding
        0x36, 0x01, // 8: astore_1 (consume dummy return address)
        0x04, // 10: iconst_1
        0x57, // 11: pop
        0xa9, 0x01, // 12: ret 1
    ];
    const SUBW: &[u8] = &[
        0xc9, 0x00, 0x00, 0x00, 0x09, // 0: jsr_w 9
        0xb1, // 5: return
        0x00, 0x00, 0x00, // 6..9: nop padding
        0x36, 0x01, // 9: astore_1
        0xa9, 0x01, // 11: ret 1
    ];
    const WIDE: &[u8] = &[
        0x04, // 0: iconst_1
        0x4c, // 1: astore_1
        0xc4, 0xa9, 0x00, 0x01, // 2: wide ret 1
    ];
    const RETINT: &[u8] = &[
        0xa8, 0x00, 0x09, // 0: jsr 9
        0x08, // 3: iconst_5
        0xac, // 4: ireturn
        0x00, 0x00, 0x00, 0x00, // 5..9: nop padding
        0x4c, // 9: astore_1
        0xa9, 0x01, // 10: ret 1
    ];
    let legacy = build_class(
        "LegacySub",
        49,
        &[
            ("sub", "()V", SUB, 2),
            ("subw", "()V", SUBW, 2),
            ("wide", "()V", WIDE, 2),
            ("retint", "()I", RETINT, 2),
        ],
    );
    let parsed = parse_class(&legacy).expect("major 49 class parses");
    assert_eq!(parsed.version, (0, 49), "legacy major version preserved");
    for name in ["sub", "subw", "wide", "retint"] {
        let func =
            lift_class_method(&parsed, name).unwrap_or_else(|e| panic!("legacy {name} lifts: {e}"));
        assert_eq!(verify_func(&func), Ok(()), "legacy {name} verifies");
        assert!(!func.blocks.is_empty(), "legacy {name} has blocks");
    }

    // Java 26 (major 70, Minecraft 26.x): plain coded method.
    const VAL: &[u8] = &[0x10, 42, 0xac]; // bipush 42; ireturn
    let modern = build_class("Modern26", 70, &[("val", "()I", VAL, 1)]);
    let parsed = parse_class(&modern).expect("major 70 class parses");
    assert_eq!(
        parsed.version,
        (0, 70),
        "major 70 version preserved, not rejected"
    );
    let first = parsed.method("val").expect("val present");
    let first_version = parsed.version;
    assert_eq!(first_version.1, 70);
    assert!(first.code.is_some(), "val is coded");
    let func = lift_class_method(&parsed, "val").expect("major 70 method lifts");
    assert_eq!(verify_func(&func), Ok(()), "major 70 method verifies");

    // Legacy majors 45..52 are likewise accepted by the parser.
    for major in [45u16, 46, 47, 48, 49, 50, 51, 52] {
        let bytes = build_class("LegacyMajors", major, &[("val", "()I", VAL, 1)]);
        let parsed = parse_class(&bytes).expect("legacy major parses");
        assert_eq!(parsed.version, (0, major));
        let func = lift_class_method(&parsed, "val").expect("legacy major lifts");
        assert_eq!(verify_func(&func), Ok(()));
    }
}

// ---------------------------------------------------------- real corpora

/// Unique coded methods (first coded overload per class+name) in a jar
/// directory, counted in parallel across jars.
fn coded_unique_count(jar_paths: &[PathBuf]) -> usize {
    let threads = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .max(1);
    let chunk = jar_paths.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let handles: Vec<_> = jar_paths
            .chunks(chunk)
            .map(|chunk| {
                scope.spawn(move || {
                    let mut total = 0usize;
                    for jar in chunk {
                        let Ok(bytes) = std::fs::read(jar) else {
                            continue;
                        };
                        let Ok(entries) = extract_jar_classes(&bytes) else {
                            continue;
                        };
                        for (_name, class_bytes) in &entries {
                            let Ok(parsed) = parse_class(class_bytes) else {
                                continue;
                            };
                            let mut seen: HashSet<&str> = HashSet::new();
                            total += parsed
                                .methods
                                .iter()
                                .filter(|m| m.code.is_some() && seen.insert(m.name.as_str()))
                                .count();
                        }
                    }
                    total
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("count thread"))
            .sum()
    })
}

#[test]
fn real_multi_era_packs_rlcraft_1_12_2_and_fabric_1_14_to_26_2() {
    let eras: &[(&str, PathBuf)] = &[
        (
            "1.12.2-rlcraft",
            PathBuf::from("/srv/t3/.mmt/packs/rlcraft-2.9.3/server/mods"),
        ),
        (
            "1.14.4-fabric",
            PathBuf::from("/srv/t3/.mmt/exposure/jars/fabric-1.14.4"),
        ),
        (
            "1.16.5-fabric",
            PathBuf::from("/srv/t3/.mmt/exposure/jars/fabric-1.16.5"),
        ),
        (
            "1.20.1-fabric",
            PathBuf::from("/srv/t3/.mmt/exposure/jars/fabric-1.20.1"),
        ),
        (
            "26.2-fabric",
            PathBuf::from("/srv/t3/.mmt/exposure/jars/fabric-26.2"),
        ),
    ];
    if eras.iter().any(|(_, dir)| !dir.is_dir()) {
        eprintln!("SKIP real multi-era corpora absent (/srv/t3/.mmt not present)");
        return;
    }
    eprintln!("era | jars | classes | lifted | skipped | f1 | any_opt | elapsed_ms");
    for (era, dir) in eras {
        let started = Instant::now();
        let (cache, stats) = PackCache::build_or_update(dir, None)
            .unwrap_or_else(|e| panic!("{era} PackCache build: {e}"));
        let census = cache.census(0);
        let classes: u32 = cache.jars.iter().map(|j| j.class_count).sum();
        let lifted: u32 = cache.jars.iter().map(|j| j.lifted_count).sum();
        let skipped: u32 = cache.jars.iter().map(|j| j.skipped_count).sum();
        assert_eq!(usize::try_from(lifted).unwrap_or(0), stats.methods);
        assert_eq!(stats.jars, cache.jars.len());
        eprintln!(
            "{era} | {} | {classes} | {lifted} | {skipped} | {} | {} | {}",
            stats.jars, census.f1, census.any_opt_candidate, stats.elapsed_ms
        );
        assert!(lifted > 0, "{era} lifts a non-zero method count");
        assert!(classes > 0, "{era} class census is non-zero");

        {
            let jar_paths: Vec<PathBuf> = std::fs::read_dir(dir)
                .expect("read era dir")
                .filter_map(|entry| entry.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "jar"))
                .collect();
            let coded = coded_unique_count(&jar_paths);
            let rate = 100.0 * f64::from(lifted) / coded.max(1) as f64;
            eprintln!("{era} unique-coded lift rate: {lifted}/{coded} = {rate:.2}%");
            assert!(coded > 0, "{era} has coded methods");
            assert!(rate > 98.0, "{era} lift rate {rate:.2}% must exceed 98%");
        }
        eprintln!("{era} wall_ms={}", started.elapsed().as_millis());
        let _ = Path::new(dir);
    }
}
