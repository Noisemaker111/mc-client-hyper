//! Proof for dynamic/multipart/OBJ/CTM/fluid extraction and baking (Wave 3-2).
//! Synthetic multipart/OBJ/CTM/fluid jars are built and asserted on every run;
//! the live ATM10 scan skips cleanly where the instance is absent.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use horizon_assets::blockstate::BlockStateDefinition;
use horizon_mmt_assets::dynamic_models::*;

// ------------------------------------------------------------- synthetic jar

fn synthetic_jar(path: &Path) {
    let mut writer = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    let add = |w: &mut zip::ZipWriter<std::fs::File>, name: &str, body: &str| {
        w.start_file(name, opts).unwrap();
        w.write_all(body.as_bytes()).unwrap();
    };
    // multipart blockstate: unconditional base + facing part (north|east) +
    // OR(north, AND(south, powered=true)) + negated part
    add(&mut writer, "assets/synth/blockstates/pipe.json", r##"{
        "multipart": [
            {"apply": {"model": "synth:block/pipe_base"}},
            {"when": {"facing": "north|east"}, "apply": {"model": "synth:block/pipe_cap"}},
            {"when": {"OR": [{"facing": "north"}, {"AND": [{"facing": "south"}, {"powered": "true"}]}]}, "apply": {"model": "synth:block/pipe_cap"}},
            {"when": {"facing": "!south"}, "apply": {"model": "synth:block/pipe_ring"}}
        ]}"##);
    add(&mut writer, "assets/synth/models/block/pipe_base.json",
        r##"{"parent":"block/cube_all","textures":{"all":"synth:block/base"}}"##);
    add(&mut writer, "assets/synth/models/block/pipe_cap.json",
        r##"{"textures":{"all":"synth:block/cap"},"elements":[{"from":[0,8,0],"to":[16,16,16],"faces":{"up":{"texture":"#all"}}}]}"##);
    add(&mut writer, "assets/synth/models/block/pipe_ring.json",
        r##"{"textures":{"all":"synth:block/ring"},"elements":[{"from":[4,0,4],"to":[12,16,12],"faces":{"north":{"texture":"#all"},"south":{"texture":"#all"}}}]}"##);
    // composite loader
    add(&mut writer, "assets/synth/models/block/combo.json",
        r##"{"loader":"neoforge:composite","textures":{"all":"synth:block/base"},"children":{"a":{"parent":"synth:block/pipe_cap"},"b":{"parent":"synth:block/pipe_ring"}}}"##);
    // elements loader
    add(&mut writer, "assets/synth/models/block/panel.json",
        r##"{"loader":"neoforge:elements","textures":{"all":"synth:block/panel"},"elements":[{"from":[0,0,7],"to":[16,16,9],"faces":{"north":{"texture":"#all"},"south":{"texture":"#all"}}}]}"##);
    // obj loader + obj/mtl (quad + triangle, sprite + slot materials)
    add(&mut writer, "assets/synth/models/block/gadget.json",
        r##"{"loader":"neoforge:obj","model":"synth:models/gadget.obj","textures":{"lid":"synth:block/base"}}"##);
    add(&mut writer, "assets/synth/models/gadget.obj",
        "mtllib gadget.mtl\nv 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nusemtl lid\nf 1/1 2/2 3/3 4/4\nusemtl ext\nf 1/1 2/2 3/3\n");
    add(&mut writer, "assets/synth/models/gadget.mtl",
        "newmtl lid\nmap_Kd #lid\nnewmtl ext\nmap_Kd synth:block/ext\n");
    // fluid_container + separate_transforms item models
    add(&mut writer, "assets/synth/models/item/tank.json",
        r##"{"type":"neoforge:fluid_container","fluid":"synth:brine","cover_is_mask":false,"flip_gas":true,"textures":{"base":"synth:item/tank","fluid":"synth:item/tank_fluid","cover":"synth:item/tank_cover","particle":"synth:item/tank"}}"##);
    add(&mut writer, "assets/synth/models/item/multi.json",
        r##"{"type":"neoforge:separate_transforms","models":{"gui":"synth:block/pipe_cap","ground":{"model":"synth:block/pipe_ring"}}}"##);
    // CTM: mcmeta ctm + athena, fusion mcmeta, ctm/ properties
    add(&mut writer, "assets/synth/textures/block/base.png.mcmeta",
        r##"{"ctm":{"method":"connected","tiles":["synth:block/base","synth:block/base_edge"]},"athena":{"method":"vertical"}}"##);
    add(&mut writer, "assets/synth/textures/block/cap.png.mcmeta",
        r##"{"fusion":{"method":"ctm","connect":"block"}}"##);
    add(&mut writer, "assets/synth/ctm/ring.properties", "method=ctm\ntiles=synth:block/ring\nconnect=block\n");
    // fluids: string tint + int tint/luminosity
    add(&mut writer, "data/synth/fluids/brine.json",
        r##"{"still_texture":"synth:fluid/brine_still","flowing_texture":"synth:fluid/brine_flow","overlay_texture":"synth:fluid/brine_overlay","tint_color":"#7FE0C0","luminosity":3}"##);
    add(&mut writer, "data/synth/fluids/glow.json",
        r##"{"textures":{"still":"synth:fluid/glow_still","flowing":"synth:fluid/glow_flow"},"tint":12345,"luminance":12}"##);
    writer.finish().unwrap();
}

fn temp_jar(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mcclient-dynmodels-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("synth.jar");
    synthetic_jar(&path);
    path
}

#[test]
fn multipart_conditions_states_and_baking_are_exact() {
    let def = BlockStateDefinition::from_json(
        r##"{"multipart":[
            {"apply":{"model":"synth:block/base"}},
            {"when":{"facing":"north|east"},"apply":{"model":"synth:block/cap"}},
            {"when":{"OR":[{"facing":"south"},{"AND":[{"powered":"true"}]}]},"apply":{"model":"synth:block/ring"}}
        ]}"##,
    )
    .unwrap();
    let props = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>();

    // unconditional + north cap; OR branch armed by powered=true on any facing
    let north = selected_variants(&def, &props(&[("facing", "north"), ("powered", "true")]));
    let models: Vec<&str> = north.iter().map(|v| v.model_id.as_str()).collect();
    assert_eq!(models, ["synth:block/base", "synth:block/cap", "synth:block/ring"]);
    let west = selected_variants(&def, &props(&[("facing", "west")]));
    assert_eq!(west.len(), 1, "only the unconditional part: {west:?}");
    let south = selected_variants(&def, &props(&[("facing", "south")]));
    assert_eq!(south.len(), 2, "base + OR-south ring: {south:?}");
    assert!(condition_matches(def.multipart.as_ref().unwrap()[1].condition.as_ref(), &props(&[("facing", "east")])));

    let states = representative_states(&def);
    assert_eq!(states.len(), 3, "empty + facing=north + powered=true: {states:?}");

    // negated terms
    let neg = BlockStateDefinition::from_json(
        r##"{"multipart":[{"when":{"facing":"!south"},"apply":{"model":"synth:block/base"}}]}"##,
    )
    .unwrap();
    assert_eq!(selected_variants(&neg, &props(&[("facing", "north")])).len(), 1);
    assert_eq!(selected_variants(&neg, &props(&[("facing", "south")])).len(), 0);
    assert_eq!(selected_variants(&neg, &props(&[])).len(), 0, "absent property never matches");
}

#[test]
fn synthetic_jar_extracts_multipart_loaders_ctm_and_fluids_with_parity() {
    let jar = temp_jar("multipart-obj-ctm-fluid");
    let report = extract_from_jar(&jar).expect("extract synthetic jar");

    // multipart: pipe states baked with exact unions, horizon parity clean
    assert!(report.multipart_block_ids().contains(&"synth:pipe".to_string()));
    let pipe_bakes: Vec<_> = report.multipart_bakes.iter().filter(|b| b.block_id == "synth:pipe").collect();
    assert!(pipe_bakes.len() >= 2, "representative pipe states: {}", pipe_bakes.len());
    for bake in &pipe_bakes {
        assert!(bake.parity_ok, "{bake:?}");
        assert_eq!(bake.quads.len(), bake.horizon_quad_count);
    }
    // unconditional state: base cube only (6) — the negated facing part does
    // not match an absent property
    let unconditional = pipe_bakes.iter().find(|b| b.properties.is_empty()).expect("empty state");
    assert_eq!(unconditional.quads.len(), 6, "{unconditional:?}");
    // north state adds the cap (1)
    let north = pipe_bakes.iter().find(|b| b.properties.get("facing").map(String::as_str) == Some("north")).expect("north state");
    assert!(north.quads.len() > unconditional.quads.len(), "{north:?}");

    // loaders
    let by_id = |id: &str| report.loader_models.iter().find(|l| l.model_id == id).unwrap_or_else(|| panic!("loader model {id} missing: {:?}", report.loader_models.iter().map(|l| &l.model_id).collect::<Vec<_>>()));
    let combo = by_id("synth:block/combo");
    assert_eq!(combo.kind, LoaderKind::Composite);
    assert_eq!(combo.referenced_models, ["synth:block/pipe_cap", "synth:block/pipe_ring"]);
    assert!(combo.parity_ok, "{combo:?}");

    let panel = by_id("synth:block/panel");
    assert_eq!(panel.kind, LoaderKind::Elements);
    assert_eq!(panel.quads.len(), 2);
    assert!(panel.parity_ok, "{panel:?}");

    let gadget = by_id("synth:block/gadget");
    assert_eq!(gadget.kind, LoaderKind::Obj);
    let obj = gadget.obj.as_ref().expect("obj bake present");
    assert_eq!(obj.direct_faces, 2);
    assert_eq!(obj.horizon_quads, 2, "horizon-assets obj bake agrees with direct parse");
    assert!(obj.parity_ok, "{obj:?}");
    assert!(obj.direct_texture_ids.contains(&"synth:block/base".to_string()), "{obj:?}");
    assert!(obj.direct_texture_ids.contains(&"synth:block/ext".to_string()), "{obj:?}");

    let tank = by_id("synth:item/tank");
    assert_eq!(tank.kind, LoaderKind::FluidContainer);
    let fc = tank.fluid_container.as_ref().expect("fluid container spec");
    assert_eq!(fc.fluid, "synth:brine");
    assert!(!fc.cover_is_mask && fc.flip_gas);
    assert_eq!(fc.base.as_deref(), Some("synth:item/tank"));
    assert_eq!(fc.fluid_texture.as_deref(), Some("synth:item/tank_fluid"));

    let multi = by_id("synth:item/multi");
    assert_eq!(multi.kind, LoaderKind::SeparateTransforms);
    let mut multi_refs = multi.referenced_models.clone();
    multi_refs.sort();
    assert_eq!(multi_refs, ["synth:block/pipe_cap", "synth:block/pipe_ring"]);

    // CTM
    assert!(report.ctm_specs.iter().any(|s| s.texture_id == "synth:block/base" && s.kind == CtmKind::Ctm && s.method.as_deref() == Some("connected")));
    assert!(report.ctm_specs.iter().any(|s| s.texture_id == "synth:block/base" && s.kind == CtmKind::Athena));
    assert!(report.ctm_specs.iter().any(|s| s.texture_id == "synth:block/cap" && s.kind == CtmKind::Fusion));
    let ring = report.ctm_specs.iter().find(|s| s.kind == CtmKind::Properties).expect("properties ctm");
    assert_eq!(ring.method.as_deref(), Some("ctm"));
    assert!(ring.tiles.iter().any(|t| t.contains("ring")));

    // fluids
    let brine = report.fluids.iter().find(|f| f.fluid_id == "synth:brine").expect("brine fluid");
    assert_eq!(brine.still_texture.as_deref(), Some("synth:fluid/brine_still"));
    assert_eq!(brine.flowing_texture.as_deref(), Some("synth:fluid/brine_flow"));
    assert_eq!(brine.overlay_texture.as_deref(), Some("synth:fluid/brine_overlay"));
    assert_eq!(brine.tint_color, Some(0xFF7F_E0C0));
    assert_eq!(brine.luminosity, Some(3));
    let glow = report.fluids.iter().find(|f| f.fluid_id == "synth:glow").expect("glow fluid");
    assert_eq!(glow.still_texture.as_deref(), Some("synth:fluid/glow_still"));
    assert_eq!(glow.tint_color, Some(12345));
    assert_eq!(glow.luminosity, Some(12));

    let _ = std::fs::remove_file(&jar);
}

#[test]
fn extract_from_entries_needs_no_jar_on_disk() {
    let mut entries: BTreeMap<String, String> = BTreeMap::new();
    entries.insert(
        "data/x/fluids/wet.json".into(),
        r##"{"still_texture":"x:w_still","flowing_texture":"x:w_flow","tint_color":16711680}"##.into(),
    );
    entries.insert(
        "assets/x/textures/block/wet.png.mcmeta".into(),
        r##"{"ctm":{"tiles":["x:block/wet"]}}"##.into(),
    );
    let report = extract_from_entries(&entries).unwrap();
    assert_eq!(report.fluids.len(), 1);
    assert_eq!(report.fluids[0].fluid_id, "x:wet");
    assert_eq!(report.fluids[0].tint_color, Some(16711680));
    assert_eq!(report.ctm_specs.len(), 1);
    assert_eq!(report.ctm_specs[0].texture_id, "x:block/wet");
}

#[test]
fn live_atm10_jars_extract_dynamic_models_when_present() {
    let mods_dir = std::env::var_os("HORIZON_MMT_ATM10_MODS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(r"C:\Users\you\curseforge\minecraft\Instances\All the Mods 10 - ATM10\mods")
        });
    if !mods_dir.is_dir() {
        eprintln!("ATM10 mods dir absent under {} — skipping live scan", mods_dir.display());
        return;
    }
    let mut jars: Vec<PathBuf> = std::fs::read_dir(&mods_dir)
        .expect("read ATM10 mods dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("jar")))
        .collect();
    jars.sort();
    assert!(!jars.is_empty());

    let (mut multipart_blocks, mut loader_models, mut ctm, mut fluids, mut quads) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut kinds = std::collections::BTreeSet::new();
    for jar in &jars {
        let Ok(report) = extract_from_jar(jar) else { continue };
        multipart_blocks += report.multipart_block_ids().len();
        loader_models += report.loader_models.len();
        ctm += report.ctm_specs.len();
        fluids += report.fluids.len();
        quads += report.multipart_bakes.iter().map(|b| b.quads.len()).sum::<usize>();
        kinds.extend(report.loader_kinds());
        eprintln!(
            "{} multipart={:?} loaders={} ctm={} fluids={} parity_fail={}",
            jar.file_name().unwrap_or_default().to_string_lossy(),
            report.multipart_block_ids(),
            report.loader_models.len(),
            report.ctm_specs.len(),
            report.fluids.len(),
            report.parity_failures(),
        );
    }
    eprintln!("ATM10 dynamic totals: multipart_blocks={multipart_blocks} loaders={loader_models} kinds={kinds:?} ctm={ctm} fluids={fluids} quads={quads}");
    assert!(multipart_blocks > 0, "real ATM10 pack has multipart blockstates");
    assert!(quads > 0, "multipart bakes produced quads");
    assert!(loader_models > 0 || ctm > 0 || fluids > 0, "pack carries some dynamic model surface");
}
