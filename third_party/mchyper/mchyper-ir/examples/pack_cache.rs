//! CLI for the content-addressed pack IR cache.
//!
//! build:  pack_cache build <mods-dir> --out <cache.bin>
//! query:  pack_cache query <cache.bin> --pattern <f1|..|f12|pure|loops|all> [--limit N]
//! census: pack_cache census <cache.bin> [--top N]

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use mchyper_ir::pack_cache::{
    FLAG_F1_CANDIDATE, FLAG_F2_GRAPH_WALK, FLAG_F3_LOOP_NOTIFY, FLAG_F4_SLOT_SCAN,
    FLAG_F5_POLL_LOOP, FLAG_F6_SECTION_SCAN, FLAG_F7_GRID_REINDEX, FLAG_F8_BELT_LOOP,
    FLAG_F9_AABB_SCAN, FLAG_F10_PATH_LOOP, FLAG_F11_RECIPE_SCAN, FLAG_F12_LOOP_ALLOC,
    FLAG_HAS_BACK_EDGE, FLAG_HAS_LIST_OPS, FLAG_PURE_LOCAL, PackCache, QueryFilter,
};

fn usage() -> ! {
    eprintln!(
        "usage: pack_cache build <mods-dir> --out <cache.bin>\n\
         pack_cache query <cache.bin> --pattern <f1|f2|f3|f4|f5|f6|f7|f8|f9|f10|f11|f12|pure|loops|all> [--limit N]\n\
         pack_cache census <cache.bin> [--top N]"
    );
    std::process::exit(2);
}

fn pattern_flag(pattern: &str) -> Option<u32> {
    match pattern {
        "f1" => Some(FLAG_F1_CANDIDATE),
        "f2" => Some(FLAG_F2_GRAPH_WALK),
        "f3" => Some(FLAG_F3_LOOP_NOTIFY),
        "f4" => Some(FLAG_F4_SLOT_SCAN),
        "f5" => Some(FLAG_F5_POLL_LOOP),
        "f6" => Some(FLAG_F6_SECTION_SCAN),
        "f7" => Some(FLAG_F7_GRID_REINDEX),
        "f8" => Some(FLAG_F8_BELT_LOOP),
        "f9" => Some(FLAG_F9_AABB_SCAN),
        "f10" => Some(FLAG_F10_PATH_LOOP),
        "f11" => Some(FLAG_F11_RECIPE_SCAN),
        "f12" => Some(FLAG_F12_LOOP_ALLOC),
        "pure" => Some(FLAG_PURE_LOCAL),
        "loops" => Some(FLAG_HAS_BACK_EDGE),
        "list_ops" => Some(FLAG_HAS_LIST_OPS),
        "all" => Some(0),
        _ => None,
    }
}

/// Reads `--name value` or `--name=value` from argv after `start`.
fn opt_value(args: &[String], start: usize, name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    let mut i = start;
    while i < args.len() {
        let arg = &args[i];
        if let Some(value) = arg.strip_prefix(&prefix) {
            return Some(value.to_owned());
        }
        if arg == name {
            return args.get(i + 1).cloned();
        }
        i += 1;
    }
    None
}

fn run_build(args: &[String]) -> Result<(), String> {
    let mods_dir = args.get(2).ok_or_else(|| "missing <mods-dir>".to_owned())?;
    let out = opt_value(args, 3, "--out").ok_or_else(|| "missing --out <cache.bin>".to_owned())?;
    let out_path = PathBuf::from(&out);
    let existing = if out_path.exists() {
        Some(out_path.as_path())
    } else {
        None
    };
    let started = Instant::now();
    let (cache, stats) = PackCache::build_or_update(&PathBuf::from(mods_dir), existing)
        .map_err(|e| e.to_string())?;
    let bytes = cache.save_binary(&out_path).map_err(|e| e.to_string())?;
    let elapsed_ms = started.elapsed().as_millis();
    let cache_mb = bytes as f64 / 1_048_576.0;
    println!(
        "build: jars={} reused={} built={} methods={} cache_mb={cache_mb:.2} elapsed_ms={elapsed_ms}",
        stats.jars, stats.reused_jars, stats.built_jars, stats.methods
    );
    Ok(())
}

fn run_query(args: &[String]) -> Result<(), String> {
    let cache_path = args
        .get(2)
        .ok_or_else(|| "missing <cache.bin>".to_owned())?;
    let pattern = opt_value(args, 3, "--pattern").unwrap_or_else(|| "all".to_owned());
    let flag = pattern_flag(&pattern).ok_or_else(|| format!("unknown --pattern {pattern}"))?;
    let limit: usize = opt_value(args, 3, "--limit")
        .map(|v| v.parse::<usize>())
        .transpose()
        .map_err(|e| format!("bad --limit: {e}"))?
        .unwrap_or(10);
    let load_started = Instant::now();
    let cache = PackCache::load_binary(&PathBuf::from(cache_path)).map_err(|e| e.to_string())?;
    let load_ms = load_started.elapsed().as_micros() as f64 / 1_000.0;
    let result = cache.query(QueryFilter::flags(flag, limit));
    let query_ms = result.elapsed_us as f64 / 1_000.0;
    println!(
        "query: pattern={pattern} methods_scanned={} matches={} load_ms={load_ms:.3} query_ms={query_ms:.3}",
        result.methods_scanned, result.total_matches
    );
    Ok(())
}

fn pct(n: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        n as f64 * 100.0 / total as f64
    }
}

fn run_census(args: &[String]) -> Result<(), String> {
    let cache_path = args
        .get(2)
        .ok_or_else(|| "missing <cache.bin>".to_owned())?;
    let top: usize = opt_value(args, 3, "--top")
        .map(|v| v.parse::<usize>())
        .transpose()
        .map_err(|e| format!("bad --top: {e}"))?
        .unwrap_or(10);
    let load_started = Instant::now();
    let cache = PackCache::load_binary(&PathBuf::from(cache_path)).map_err(|e| e.to_string())?;
    let load_ms = load_started.elapsed().as_micros() as f64 / 1_000.0;
    let c = cache.census(top);
    let census_ms = c.elapsed_us as f64 / 1_000.0;
    println!(
        "census: jars={} methods={} pure={} ({:.1}%) loops={} ({:.1}%) any_opt={} ({:.1}%)",
        c.total_jars,
        c.total_methods,
        c.pure_local_methods,
        c.pure_local_pct,
        c.looped_methods,
        c.looped_pct,
        c.any_opt_candidate,
        pct(c.any_opt_candidate, c.total_methods)
    );
    println!(
        "f1={} f2={} f3={} f4={} f5={} f6={}",
        c.f1, c.f2, c.f3, c.f4, c.f5, c.f6
    );
    println!(
        "f7={} f8={} f9={} f10={} f11={} f12={}",
        c.f7, c.f8, c.f9, c.f10, c.f11, c.f12
    );
    println!("top_jars: ({})", c.top_jars.len());
    for (rank, jar) in c.top_jars.iter().enumerate() {
        println!(
            " {}. {} candidates={}",
            rank + 1,
            jar.file_name,
            jar.candidate_methods
        );
    }
    println!("load_ms={load_ms:.3} census_ms={census_ms:.3}");
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let result = match args.get(1).map(String::as_str) {
        Some("build") => run_build(&args),
        Some("query") => run_query(&args),
        Some("census") => run_census(&args),
        _ => usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("pack_cache: {message}");
            ExitCode::FAILURE
        }
    }
}
