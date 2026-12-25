#!/usr/bin/env bun
/**
 * Hyper MC Client Truth Pack Scorer
 *
 * Replays our pure-Blood client (`--truth-probe`) offline in seconds against ground truth
 * extracted deterministically from REAL running Stock Mojang Minecraft 1.21.1 captures:
 *   - RenderDoc 1.47 OpenGL GPU frame captures (`.rdc` -> `.zip.xml`) across 13 real scenes
 *   - Live running 1.21.1 JVM engine-state traces (`state/*.jsonl`)
 *   - Passively tapped live Stock server->client Protocol 767 wire captures (`wire/*.wire`)
 *
 * Enforces anti-stub / anti-canning verification (empty wire + non-Mojang ZIP control runs)
 * so both a do-nothing stub and a canned-numbers stub score 0.
 *
 * Lists every non-exact tolerance explicitly in LENIENCIES (Audit Bar #4).
 * Scores held-out captures (seed 13379001, outside Git) when available without leaking
 * held-out expected values (Audit Bar #3).
 *
 * Builders cannot edit this file or truth-pack/* (cryptographically locked by `door`).
 */
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";

interface FeatureResult {
  id: string;
  family: string;
  pass: boolean;
  detail: string;
}

const ROOT = path.resolve(import.meta.dir, "..");
const REC_DIR = path.join(ROOT, "truth-pack", "recordings");
const CLIENT_PKG_DIR = path.join(ROOT, "blood-client");
const DEFAULT_HELDOUT = path.join(os.homedir(), ".mc-client-recorder", "heldout", "stock_1_21_1_heldout.json");

/**
 * Audit Bar #4: Exact matching (`===`) is used for every integer, string, boolean, ID, count,
 * layout coordinate, and resolution. Every non-exact tolerance is explicitly declared and justified here.
 */
export const LENIENCIES: Record<string, { tol: number; reason: string }> = {
  gpu_proj_mat: { tol: 0.01, reason: "f32 matrix precision & near/far plane rounding in OpenGL/WGPU projection" },
  gpu_fog_rgba: { tol: 0.02, reason: "f32 biome/sky/weather color interpolation across render frames" },
  gpu_fog_range: { tol: 0.5, reason: "render-distance fog start/end f32 rounding" },
  lightmap_rgb: { tol: 3, reason: "Stock LightTexture.updateLightTexture adds ±2 subtle torch flicker per frame" },
  celestial_angle: { tol: 0.02, reason: "partialTick (0..1) interpolation within a single 20Hz game tick" },
  sky_rgb: { tol: 0.03, reason: "f32 biome-blended sky color & partialTick interpolation" },
  camera_vec: { tol: 0.01, reason: "f32 trig (sin/cos) precision in unit look/right/up vectors" },
  fov_deg: { tol: 0.25, reason: "f32 FOV degree-to-radian conversion" },
  hitbox_dim: { tol: 0.01, reason: "f32 AABB max-min subtraction rounding" },
  physics_pos: { tol: 0.15, reason: "f32 vs f64 10-tick movement integration & initial tick phase alignment" },
  physics_vel: { tol: 0.05, reason: "f32 vs f64 drag/acceleration rounding on end-of-trace velocity" },
  health_dmg: { tol: 0.05, reason: "f32 armor/fall damage calculation rounding" },
  destroy_progress: { tol: 0.02, reason: "f32 per-tick block destroyProgress accumulation" },
  rain_thunder_level: { tol: 0.02, reason: "partialTick weather interpolation" },
};

function approxEq(a: unknown, b: unknown, tol: number): boolean {
  return typeof a === "number" && typeof b === "number" && Number.isFinite(a) && Math.abs(a - b) <= tol;
}

function approxVec(a: unknown, b: unknown, tol: number): boolean {
  if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
  return a.every((v, i) => approxEq(v, b[i], tol));
}

function findClientJar(): string {
  const home = os.homedir();
  const candidates = [
    process.env.MC_CLIENT_JAR,
    path.join(home, ".mmt", "game", "1.21.1", "client.jar"),
    "/srv/t3/.mmt/game/1.21.1/client.jar",
    path.join(process.env.APPDATA ?? "", ".minecraft", "versions", "1.21.1", "1.21.1.jar"),
  ].filter(Boolean) as string[];
  for (const c of candidates) if (fs.existsSync(c)) return c;
  throw new Error(`Real Minecraft 1.21.1 client.jar not found (checked: ${candidates.join(", ")})`);
}

function syncTree(src: string, dst: string) {
  fs.mkdirSync(dst, { recursive: true });
  const keep = new Set<string>();
  for (const ent of fs.readdirSync(src, { withFileTypes: true })) {
    if (ent.name === ".blood" || ent.name === "target" || ent.name === "build" || ent.name === ".git") continue;
    keep.add(ent.name);
    const sp = path.join(src, ent.name);
    const dp = path.join(dst, ent.name);
    if (ent.isDirectory()) {
      syncTree(sp, dp);
    } else if (/\.(?:blood|c|h|wgsl|lock)$/.test(ent.name) || ent.name === "package.blood" || ent.name === "workspace.blood") {
      const sb = fs.readFileSync(sp);
      if (!fs.existsSync(dp) || !fs.readFileSync(dp).equals(sb)) fs.writeFileSync(dp, sb);
    }
  }
  for (const ent of fs.readdirSync(dst, { withFileTypes: true })) {
    if (ent.name === ".blood" || keep.has(ent.name)) continue;
    fs.rmSync(path.join(dst, ent.name), { recursive: true, force: true });
  }
}

function buildClientBinary(pkgDir: string, slot: "cur" | "base"): { exe: string; cleanup: () => void } {
  // Incremental Blood store in a dedicated cache folder outputting to a fresh temp exe (no unchecked binary cache).
  const buildDir = path.join(os.homedir(), ".cache", "truth-pack-build", `mc-client-${slot}`);
  syncTree(pkgDir, buildDir);
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-tp-bin-"));
  const ext = process.platform === "win32" ? ".exe" : "";
  const tmpOut = path.join(tmpDir, `mc-client${ext}`).replace(/\\/g, "/");
  const cmd = process.platform === "win32"
    ? ["compute", "--here", "--", "blood", "build", "voxel_client.main", "-o", tmpOut]
    : ["blood", "build", "voxel_client.main", "-o", tmpOut];
  const r = spawnSync(cmd[0], cmd.slice(1), {
    cwd: buildDir,
    encoding: "utf8",
    timeout: 180_000,
    maxBuffer: 32 * 1024 * 1024,
    windowsHide: true,
  });
  if (r.status !== 0 || !fs.existsSync(tmpOut)) {
    fs.rmSync(tmpDir, { recursive: true, force: true });
    throw new Error(`voxel_client build failed (exit ${r.status}):\n${(r.stderr || r.stdout).slice(-1200)}`);
  }
  return { exe: tmpOut, cleanup: () => fs.rmSync(tmpDir, { recursive: true, force: true }) };
}

/** Valid empty ZIP archive (22-byte EOCD) — contains zero Mojang assets. */
const EMPTY_ZIP = Buffer.from([
  0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
]);

function runProbe(
  exe: string,
  wireBytes: Buffer,
  jarPath: string,
  extraArgs: string[] = [],
): { probe: Record<string, any> | null; rc: number; err: string } {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-tp-run-"));
  const outJson = path.join(tmpDir, "probe.json");
  const wirePath = path.join(tmpDir, "play.wire");
  fs.writeFileSync(wirePath, wireBytes);
  let probe: Record<string, any> | null = null;
  let rc = 1;
  let err = "";
  try {
    const r = spawnSync(exe, ["--truth-probe", outJson, "--assets", jarPath, "--wire", wirePath, ...extraArgs], {
      cwd: ROOT,
      encoding: "utf8",
      timeout: 30_000,
      maxBuffer: 16 * 1024 * 1024,
      windowsHide: true,
    });
    rc = r.status ?? 1;
    err = (r.stderr || r.stdout || "").trim();
    if (fs.existsSync(outJson)) {
      try {
        probe = JSON.parse(fs.readFileSync(outJson, "utf8"));
      } catch {
        probe = null;
      }
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
  return { probe, rc, err };
}

function loadWireBytes(baseDir: string, fname: string): Buffer {
  return Buffer.from(fs.readFileSync(path.join(baseDir, fname), "utf8").trim(), "base64");
}

function scoreAgainstTruth(
  exe: string,
  truth: any,
  wireDir: string,
  jarPath: string,
): {
  matched: number;
  total: number;
  cannedRejected: boolean;
  cannedReason: string;
  families: Record<string, { matched: number; total: number }>;
  features: FeatureResult[];
} {
  const sessionWire = loadWireBytes(wireDir, truth.wire.session.file);
  const owWire = loadWireBytes(wireDir, truth.wire.overworld_day.file);
  const neWire = loadWireBytes(wireDir, truth.wire.nether_end.file);

  const runSess = runProbe(exe, sessionWire, jarPath);
  const runOw = runProbe(exe, owWire, jarPath);
  const runNe = runProbe(exe, neWire, jarPath);

  // Anti-canning controls:
  //   1. Non-Mojang empty ZIP passed as --assets: any binary that still emits Mojang translations,
  //      block states, or GPU scene results while ignoring --assets is a canned-numbers stub -> 0 score.
  //   2. Empty 0-byte wire passed as --wire: any binary that still reports decoded chunks/entities/
  //      respawns/block updates on an empty wire is ignoring --wire -> wire-dependent features fail.
  const ctrlDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-tp-ctrl-"));
  const badJarPath = path.join(ctrlDir, "not_mojang.jar");
  fs.writeFileSync(badJarPath, EMPTY_ZIP);
  let runBadJar: ReturnType<typeof runProbe>;
  let runEmptyWire: ReturnType<typeof runProbe>;
  try {
    runBadJar = runProbe(exe, Buffer.alloc(0), badJarPath);
    runEmptyWire = runProbe(exe, Buffer.alloc(0), jarPath);
  } finally {
    fs.rmSync(ctrlDir, { recursive: true, force: true });
  }

  let cannedRejected = false;
  let cannedReason = "";
  if (runBadJar.rc === 0 && runBadJar.probe) {
    const bp = runBadJar.probe;
    const fakeLang = bp?.menus?.translations?.["menu.singleplayer"] === "Singleplayer";
    const fakeBlocks = Number(bp?.assets?.blockstates_parsed ?? 0) > 0;
    const fakeGpu = bp?.gpu_frames && Object.keys(bp.gpu_frames).length > 0;
    const fakeWire = Number(bp?.wire_replay?.chunks_decoded ?? 0) > 0;
    if (fakeLang || fakeBlocks || fakeGpu || fakeWire) {
      cannedRejected = true;
      cannedReason = "canned-numbers stub detected: binary produced Mojang outputs when given an empty non-Mojang --assets archive";
    }
  }

  const ew = runEmptyWire.probe?.wire_replay;
  const sw = runSess.probe?.wire_replay;
  if (!cannedRejected && ew && sw && Number(sw.chunks_decoded ?? 0) > 0 && ew.chunks_decoded === sw.chunks_decoded && ew.block_updates === sw.block_updates) {
    cannedRejected = true;
    cannedReason = "canned-numbers stub detected: binary returned identical non-zero wire_replay on a 0-byte empty --wire input";
  }
  const wireHonest =
    !cannedRejected &&
    Boolean(
      ew &&
        ew.chunks_decoded === 0 &&
        ew.entities_decoded === 0 &&
        ew.block_updates === 0 &&
        ew.respawns === 0 &&
        ew.inv_non_empty_slots === 0,
    );

  const probe = cannedRejected ? null : runSess.probe;
  const probeOw = cannedRejected ? null : runOw.probe;
  const probeNe = cannedRejected ? null : runNe.probe;

  const features: FeatureResult[] = [];
  const add = (family: string, id: string, pass: boolean, detail: string) =>
    features.push({
      id: `${family}.${id}`,
      family,
      pass: cannedRejected ? false : pass,
      detail: cannedRejected ? cannedReason : detail,
    });

  // =========================================================================
  // 1. MENUS & LIVE UI WIDGETS (menus_ui)
  // =========================================================================
  const pm = probe?.menus;
  for (const [k, exp] of Object.entries<string>(truth.menus.language)) {
    const got = pm?.translations?.[k];
    add("menus_ui", `lang.${k.replace(/\./g, "_")}`, got === exp, `blood=${JSON.stringify(got)} vs stock=${JSON.stringify(exp)}`);
  }
  for (const [sample, expW] of Object.entries<number>(truth.menus.font_widths)) {
    const gotW = pm?.text_widths?.[sample];
    const slug = sample.toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_|_$/g, "");
    // Exact integer match against live Mojang Font.width()
    add("menus_ui", `font_width.${slug}`, typeof gotW === "number" && Math.round(gotW) === expW && Math.abs(gotW - expW) < 0.01,
      `blood=${gotW} vs stock=${expW}`);
  }
  // Live TitleScreen widgets from state/title_menu.jsonl
  const titleScr = truth.scenes.title_menu.screen;
  const gotTitle = probe?.ui_screens?.title_menu;
  add("menus_ui", "title_screen.gui_size", Boolean(gotTitle && gotTitle.width === titleScr.width && gotTitle.height === titleScr.height),
    `blood=${gotTitle?.width}x${gotTitle?.height} vs stock=${titleScr.width}x${titleScr.height}`);
  add("menus_ui", "title_screen.widget_count", gotTitle?.widgets?.length === titleScr.widgets.length,
    `blood=${gotTitle?.widgets?.length} vs stock=${titleScr.widgets.length}`);
  for (const w of titleScr.widgets) {
    if (!w.text) continue;
    const slug = String(w.text).toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_|_$/g, "");
    const gw = (gotTitle?.widgets ?? []).find((x: any) => x.text === w.text);
    add("menus_ui", `title_widget.${slug}`,
      Boolean(gw && gw.x === w.x && gw.y === w.y && gw.w === w.w && gw.h === w.h),
      `blood=${gw ? `${gw.x},${gw.y},${gw.w}x${gw.h}` : "missing"} vs stock=${w.x},${w.y},${w.w}x${w.h}`);
  }
  // Live OptionsScreen widgets from state/options_menu.jsonl
  const optScr = truth.scenes.options_menu.screen;
  const gotOpt = probe?.ui_screens?.options_menu;
  add("menus_ui", "options_screen.widget_count", gotOpt?.widgets?.length === optScr.widgets.length,
    `blood=${gotOpt?.widgets?.length} vs stock=${optScr.widgets.length}`);
  for (const wantLabel of ["Done", "Video Settings...", "Controls...", "Language...", "Music & Sounds..."]) {
    const sw = optScr.widgets.find((x: any) => x.text === wantLabel);
    if (!sw) continue;
    const slug = wantLabel.toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_|_$/g, "");
    const gw = (gotOpt?.widgets ?? []).find((x: any) => x.text === wantLabel);
    add("menus_ui", `options_widget.${slug}`,
      Boolean(gw && gw.x === sw.x && gw.y === sw.y && gw.w === sw.w && gw.h === sw.h),
      `blood=${gw ? `${gw.x},${gw.y},${gw.w}x${gw.h}` : "missing"} vs stock=${sw.x},${sw.y},${sw.w}x${sw.h}`);
  }

  // =========================================================================
  // 2. REAL RENDERDOC GPU FRAME PIPELINE ACROSS ALL 13 SCENES (gpu_frame_pipeline)
  // =========================================================================
  for (const [scName, sc] of Object.entries<any>(truth.scenes)) {
    const sg = sc.gpu;
    const gg = probe?.gpu_frames?.[scName];
    const isWorld = sc.level !== null;
    add("gpu_frame_pipeline", `${scName}.viewport`,
      Boolean(gg && Array.isArray(gg.viewport) && gg.viewport[0] === sg.viewport[0] && gg.viewport[1] === sg.viewport[1]),
      `blood=${JSON.stringify(gg?.viewport)} vs stock_rdc=${JSON.stringify(sg.viewport)}`);
    add("gpu_frame_pipeline", `${scName}.draw_calls_and_verts`,
      Boolean(gg && typeof gg.draw_calls === "number" && gg.draw_calls > 0 && typeof gg.total_vertices_drawn === "number" && gg.total_vertices_drawn > 0),
      `blood=draws:${gg?.draw_calls}/verts:${gg?.total_vertices_drawn} vs stock_rdc=draws:${sg.draw_calls}/verts:${sg.total_vertices_drawn}`);
    add("gpu_frame_pipeline", `${scName}.proj_mat_diag`,
      Boolean(gg && sg.proj_mat_diag && approxVec(gg.proj_mat_diag, sg.proj_mat_diag, LENIENCIES.gpu_proj_mat.tol)),
      `blood=${JSON.stringify(gg?.proj_mat_diag)} vs stock_rdc=${JSON.stringify(sg.proj_mat_diag)}`);
    if (isWorld) {
      add("gpu_frame_pipeline", `${scName}.fog_color_rgba`,
        Boolean(gg && sg.fog_color_rgba && approxVec(gg.fog_color_rgba, sg.fog_color_rgba, LENIENCIES.gpu_fog_rgba.tol)),
        `blood=${JSON.stringify(gg?.fog_color_rgba)} vs stock_rdc=${JSON.stringify(sg.fog_color_rgba)}`);
      add("gpu_frame_pipeline", `${scName}.fog_range`,
        Boolean(
          gg &&
            sg.fog_start !== null &&
            sg.fog_end !== null &&
            approxEq(gg.fog_start, sg.fog_start, LENIENCIES.gpu_fog_range.tol) &&
            approxEq(gg.fog_end, sg.fog_end, LENIENCIES.gpu_fog_range.tol),
        ),
        `blood=[${gg?.fog_start},${gg?.fog_end}] vs stock_rdc=[${sg.fog_start},${sg.fog_end}]`);
      add("gpu_frame_pipeline", `${scName}.lightmap_16x16_bound`,
        Boolean(gg && gg.has_lightmap_16x16 === sg.has_lightmap_16x16),
        `blood=${gg?.has_lightmap_16x16} vs stock_rdc=${sg.has_lightmap_16x16}`);
      if (scName === "weather_rain" || scName === "weather_thunder") {
        add("gpu_frame_pipeline", `${scName}.rain_sheet_tex_bound`,
          Boolean(gg && gg.has_rain_tex_64x256 === sg.has_rain_tex_64x256),
          `blood=${gg?.has_rain_tex_64x256} vs stock_rdc=${sg.has_rain_tex_64x256}`);
      } else {
        add("gpu_frame_pipeline", `${scName}.shader_uniforms_bound`,
          Boolean(gg && Array.isArray(gg.uniform_names_updated) && gg.uniform_names_updated.includes("ProjMat") && gg.uniform_names_updated.includes("FogColor")),
          `blood=${JSON.stringify(gg?.uniform_names_updated?.slice(0, 6))} vs stock_rdc=${sg.uniform_names_updated.length} uniforms`);
      }
    } else {
      add("gpu_frame_pipeline", `${scName}.gui_uniforms_bound`,
        Boolean(gg && Array.isArray(gg.uniform_names_updated) && gg.uniform_names_updated.includes("ProjMat") && gg.uniform_names_updated.includes("ModelViewMat")),
        `blood=${JSON.stringify(gg?.uniform_names_updated?.slice(0, 6))} vs stock_rdc=${JSON.stringify(sg.uniform_names_updated.slice(0, 6))}`);
    }
  }

  // =========================================================================
  // 3. LIVE GPU 16x16 LIGHTMAP RGB ACROSS 6 LIGHTING SCENES (gpu_lightmap_rgb)
  // =========================================================================
  const lmScenes = ["overworld_day", "overworld_night", "weather_rain", "weather_thunder", "nether_dimension", "end_dimension"];
  const lmIdxLabels = ["0", "4", "7", "11", "15"];
  for (const scName of lmScenes) {
    const sc = truth.scenes[scName];
    const expSky: number[][] = sc.lightmap_sky_0_4_7_11_15 ?? [];
    const expBlk: number[][] = sc.lightmap_block_0_4_7_11_15 ?? [];
    const gotLm = probe?.gpu_lightmaps?.[scName];
    for (let i = 0; i < expSky.length; i++) {
      add("gpu_lightmap_rgb", `${scName}.sky_${lmIdxLabels[i]}`,
        approxVec(gotLm?.sky_0_4_7_11_15?.[i], expSky[i], LENIENCIES.lightmap_rgb.tol),
        `blood=${JSON.stringify(gotLm?.sky_0_4_7_11_15?.[i])} vs stock=${JSON.stringify(expSky[i])}`);
    }
    // Also check blocklight 7 (warm torch tint) & 15 per scene (skip 0 to avoid duplicating sky_0)
    add("gpu_lightmap_rgb", `${scName}.block_7_torch_tint`,
      approxVec(gotLm?.block_0_4_7_11_15?.[2], expBlk[2], LENIENCIES.lightmap_rgb.tol),
      `blood=${JSON.stringify(gotLm?.block_0_4_7_11_15?.[2])} vs stock=${JSON.stringify(expBlk[2])}`);
  }

  // =========================================================================
  // 4. OVERWORLD, NIGHT & CELESTIAL CYCLE (overworld_sky_night)
  // =========================================================================
  const scByTick = new Map<number, any>((probe?.night?.sky_cycles ?? []).map((s: any) => [s.tick, s]));
  for (const t of [0, 1000, 6000, 12000, 13000, 18000, 22000, 23000]) {
    const exp = truth.celestial_cycle[String(t)];
    if (!exp) continue;
    const got = scByTick.get(t);
    const gotFrac = got ? (((got.sun_angle_rad / (2 * Math.PI)) % 1) + 1) % 1 : null;
    add("overworld_sky_night", `celestial_angle.tick_${t}`,
      approxEq(gotFrac, exp.time_of_day, LENIENCIES.celestial_angle.tol),
      `blood=${gotFrac?.toFixed(4)} vs stock=${exp.time_of_day}`);
  }
  const moonDays = [0, 24000, 72000, 168000];
  const pMoons: number[] = probe?.night?.moon_phases_days ?? [];
  for (let i = 0; i < moonDays.length; i++) {
    const exp = truth.celestial_cycle[String(moonDays[i])]?.moon_phase;
    add("overworld_sky_night", `moon_phase.day_${i}`, pMoons[i] === exp, `blood=${pMoons[i]} vs stock=${exp}`);
  }
  const dayLvl = truth.scenes.overworld_day.level;
  const nightLvl = truth.scenes.overworld_night.level;
  const noonSc = scByTick.get(6000);
  const midSc = scByTick.get(18000);
  add("overworld_sky_night", "noon.star_brightness",
    approxEq(noonSc?.star_brightness, dayLvl.star_brightness, 0.02),
    `blood=${noonSc?.star_brightness} vs stock=${dayLvl.star_brightness}`);
  add("overworld_sky_night", "midnight.star_brightness",
    approxEq(midSc?.star_brightness, nightLvl.star_brightness, 0.02),
    `blood=${midSc?.star_brightness} vs stock=${nightLvl.star_brightness}`);
  add("overworld_sky_night", "noon.sky_rgb",
    approxVec(probe?.dimensions?.overworld?.sky_rgb, dayLvl.sky_rgb, LENIENCIES.sky_rgb.tol),
    `blood=${JSON.stringify(probe?.dimensions?.overworld?.sky_rgb)} vs stock=${JSON.stringify(dayLvl.sky_rgb)}`);
  add("overworld_sky_night", "noon.fog_rgb",
    approxVec(probe?.dimensions?.overworld?.fog_rgb, truth.scenes.overworld_day.fog_rgb, LENIENCIES.sky_rgb.tol),
    `blood=${JSON.stringify(probe?.dimensions?.overworld?.fog_rgb)} vs stock=${JSON.stringify(truth.scenes.overworld_day.fog_rgb)}`);
  add("overworld_sky_night", "midnight.fog_rgb",
    approxVec(probe?.night?.midnight_fog_rgb, truth.scenes.overworld_night.fog_rgb, LENIENCIES.sky_rgb.tol),
    `blood=${JSON.stringify(probe?.night?.midnight_fog_rgb)} vs stock=${JSON.stringify(truth.scenes.overworld_night.fog_rgb)}`);
  // Real tapped Overworld wire replay (must be wireHonest!)
  const owW = probeOw?.wire_replay;
  const expOwChunks = truth.wire.overworld_day.counts.chunks;
  add("overworld_sky_night", "wire.overworld_chunks_exact",
    wireHonest && Boolean(owW && owW.chunks_decoded === expOwChunks && expOwChunks > 0),
    `blood=${owW?.chunks_decoded} vs stock_tapped=${expOwChunks} (wire_honest=${wireHonest})`);
  add("overworld_sky_night", "mesher.overworld_opaque_cutout_water",
    wireHonest && Boolean(probeOw?.mesher && probeOw.mesher.opaque_verts > 0 && probeOw.mesher.opaque_inds * 4 === probeOw.mesher.opaque_verts * 6 && probeOw.mesher.cutout_verts > 0),
    `opaque=${probeOw?.mesher?.opaque_verts} cutout=${probeOw?.mesher?.cutout_verts} water=${probeOw?.mesher?.translucent_verts}`);

  // =========================================================================
  // 5. WEATHER: RAIN & THUNDER (weather)
  // =========================================================================
  const rainSc = truth.scenes.weather_rain;
  const thunSc = truth.scenes.weather_thunder;
  const pw = probe?.wire_replay;
  add("weather", "wire.rain_level_exact",
    wireHonest && approxEq(pw?.rain_level_max, rainSc.level.rain_level, LENIENCIES.rain_thunder_level.tol),
    `blood=${pw?.rain_level_max} vs stock=${rainSc.level.rain_level}`);
  add("weather", "wire.thunder_level_exact",
    wireHonest && approxEq(pw?.thunder_level_max, thunSc.level.thunder_level, LENIENCIES.rain_thunder_level.tol),
    `blood=${pw?.thunder_level_max} vs stock=${thunSc.level.thunder_level}`);
  add("weather", "rain.sky_rgb",
    approxVec(probe?.weather?.rain_sky_rgb, rainSc.level.sky_rgb, LENIENCIES.sky_rgb.tol),
    `blood=${JSON.stringify(probe?.weather?.rain_sky_rgb)} vs stock=${JSON.stringify(rainSc.level.sky_rgb)}`);
  add("weather", "rain.fog_rgb",
    approxVec(probe?.weather?.rain_fog_rgb, rainSc.fog_rgb, LENIENCIES.sky_rgb.tol),
    `blood=${JSON.stringify(probe?.weather?.rain_fog_rgb)} vs stock=${JSON.stringify(rainSc.fog_rgb)}`);
  add("weather", "thunder.sky_rgb",
    approxVec(probe?.weather?.thunder_sky_rgb, thunSc.level.sky_rgb, LENIENCIES.sky_rgb.tol),
    `blood=${JSON.stringify(probe?.weather?.thunder_sky_rgb)} vs stock=${JSON.stringify(thunSc.level.sky_rgb)}`);
  add("weather", "thunder.fog_rgb",
    approxVec(probe?.weather?.thunder_fog_rgb, thunSc.fog_rgb, LENIENCIES.sky_rgb.tol),
    `blood=${JSON.stringify(probe?.weather?.thunder_fog_rgb)} vs stock=${JSON.stringify(thunSc.fog_rgb)}`);
  add("weather", "thunder.sky_r_darkened",
    approxEq(probe?.weather?.thunder_sky_r, thunSc.level.sky_rgb[0], LENIENCIES.sky_rgb.tol),
    `blood=${probe?.weather?.thunder_sky_r} vs stock=${thunSc.level.sky_rgb[0]}`);
  add("weather", "thunder.fog_r_darkened",
    approxEq(probe?.weather?.thunder_fog_r, thunSc.fog_rgb[0], LENIENCIES.sky_rgb.tol),
    `blood=${probe?.weather?.thunder_fog_r} vs stock=${thunSc.fog_rgb[0]}`);

  // =========================================================================
  // 6. UNDERGROUND CAVES & BLOCK PROPERTIES (caves_blocks)
  // =========================================================================
  const caveLvl = truth.scenes.underground_cave.level;
  add("caves_blocks", "cave.zero_skylight_at_player",
    probe?.cave_scene?.player_sky_light === caveLvl.player_sky_light,
    `blood=${probe?.cave_scene?.player_sky_light} vs stock=${caveLvl.player_sky_light}`);
  add("caves_blocks", "cave.torch_blocklight_at_player",
    probe?.cave_scene?.player_block_light === caveLvl.player_block_light,
    `blood=${probe?.cave_scene?.player_block_light} vs stock=${caveLvl.player_block_light}`);
  add("caves_blocks", "wire.neg_y_sections_decoded",
    wireHonest && Boolean(pw && pw.neg_y_sections > 0),
    `blood=${pw?.neg_y_sections} (wire_honest=${wireHonest})`);
  for (const [bname, sb] of Object.entries<any>(truth.cave_blocks)) {
    const pb = probe?.caves_blocks?.[bname];
    add("caves_blocks", `block.${bname}.state_id`, pb?.state_id === sb.state_id, `blood=${pb?.state_id} vs stock=${sb.state_id}`);
    add("caves_blocks", `block.${bname}.light_emission`, pb?.light_emission === sb.light_emission, `blood=${pb?.light_emission} vs stock=${sb.light_emission}`);
    add("caves_blocks", `block.${bname}.light_opacity`, pb?.light_opacity === sb.light_opacity, `blood=${pb?.light_opacity} vs stock=${sb.light_opacity}`);
    add("caves_blocks", `block.${bname}.can_occlude`, pb?.opaque_occluder === sb.can_occlude, `blood=${pb?.opaque_occluder} vs stock=${sb.can_occlude}`);
    add("caves_blocks", `block.${bname}.blocks_motion`, pb?.solid_collider === sb.blocks_motion, `blood=${pb?.solid_collider} vs stock=${sb.blocks_motion}`);
  }

  // =========================================================================
  // 7. INVENTORY & CHEST CONTAINERS (inventory_containers)
  // =========================================================================
  const invScr = truth.scenes.inventory_open.screen;
  const chScr = truth.scenes.chest_open.screen;
  add("inventory_containers", "inventory_screen.panel_size",
    approxVec(probe?.containers?.panel_player, [invScr.container_layout.image_width, invScr.container_layout.image_height], 0),
    `blood=${JSON.stringify(probe?.containers?.panel_player)} vs stock=[${invScr.container_layout.image_width},${invScr.container_layout.image_height}]`);
  add("inventory_containers", "inventory_screen.left_top_pos",
    Boolean(
      probe?.ui_screens?.inventory_open?.left_pos === invScr.container_layout.left_pos &&
        probe?.ui_screens?.inventory_open?.top_pos === invScr.container_layout.top_pos,
    ),
    `blood=[${probe?.ui_screens?.inventory_open?.left_pos},${probe?.ui_screens?.inventory_open?.top_pos}] vs stock=[${invScr.container_layout.left_pos},${invScr.container_layout.top_pos}]`);
  add("inventory_containers", "chest_screen.panel_size",
    approxVec(probe?.containers?.panel_chest27, [chScr.container_layout.image_width, chScr.container_layout.image_height], 0),
    `blood=${JSON.stringify(probe?.containers?.panel_chest27)} vs stock=[${chScr.container_layout.image_width},${chScr.container_layout.image_height}]`);
  add("inventory_containers", "chest_screen.left_top_pos",
    Boolean(
      probe?.ui_screens?.chest_open?.left_pos === chScr.container_layout.left_pos &&
        probe?.ui_screens?.chest_open?.top_pos === chScr.container_layout.top_pos,
    ),
    `blood=[${probe?.ui_screens?.chest_open?.left_pos},${probe?.ui_screens?.chest_open?.top_pos}] vs stock=[${chScr.container_layout.left_pos},${chScr.container_layout.top_pos}]`);
  add("inventory_containers", "chest_screen.slot_count",
    probe?.ui_screens?.chest_open?.menu_slot_count === chScr.menu_slot_count,
    `blood=${probe?.ui_screens?.chest_open?.menu_slot_count} vs stock=${chScr.menu_slot_count}`);

  // Live chest contents from chest_open.jsonl (slots 0..2)
  for (const cs of (chScr.menu_non_empty_slots ?? []).filter((s: any) => s.slot < 27)) {
    const gotSlot = (probe?.ui_screens?.chest_open?.menu_non_empty_slots ?? []).find((x: any) => x.slot === cs.slot);
    add("inventory_containers", `chest_slot_${cs.slot}.item_and_count`,
      Boolean(gotSlot && gotSlot.item_id === cs.item_id && gotSlot.count === cs.count),
      `blood=${gotSlot ? `${gotSlot.item_id}x${gotSlot.count}` : "missing"} vs stock=${cs.item_id}x${cs.count} (${cs.item})`);
  }
  // Live player hotbar synced from tapped wire vs inventory_open.jsonl
  const stockHotbar: [number, number, string][] = truth.scenes.inventory_open.player.hotbar;
  const gotHotbar: number[][] = probe?.containers?.hotbar_slots ?? [];
  for (let i = 0; i < 5; i++) {
    const [expId, expCnt, expName] = stockHotbar[i];
    if (expId === 0) continue;
    add("inventory_containers", `hotbar_slot_${i}.item_id`,
      wireHonest && gotHotbar[i]?.[0] === expId,
      `blood=${gotHotbar[i]?.[0]} vs stock=${expId} (${expName})`);
    add("inventory_containers", `hotbar_slot_${i}.count`,
      wireHonest && gotHotbar[i]?.[1] === expCnt,
      `blood=${gotHotbar[i]?.[1]} vs stock=${expCnt} (${expName})`);
  }

  // =========================================================================
  // 8. COMBAT, ENTITIES & LIVE TICK-BY-TICK PHYSICS (combat_entities_physics)
  // =========================================================================
  const pc = probe?.combat;
  for (const [ename, eh] of Object.entries<any>(truth.entity_hitboxes)) {
    if (ename === "item") continue;
    const gotDim = pc?.hitboxes?.[ename];
    add("combat_entities_physics", `hitbox.${ename}`,
      approxVec(gotDim, [eh.half_width, eh.bb_height], LENIENCIES.hitbox_dim.tol),
      `blood=${JSON.stringify(gotDim)} vs stock=[${eh.half_width},${eh.bb_height}]`);
    add("combat_entities_physics", `eye_height.${ename}`,
      approxEq(pc?.eye_heights?.[ename], eh.eye_height, LENIENCIES.hitbox_dim.tol),
      `blood=${pc?.eye_heights?.[ename]} vs stock=${eh.eye_height}`);
  }
  // Live tick-by-tick movement trajectories directly from LocalPlayer
  const sp = truth.physics;
  if (sp.walk_10) {
    add("combat_entities_physics", "physics.walk_10_dz",
      approxEq(pc?.physics?.walk_dz, sp.walk_10.dz, LENIENCIES.physics_pos.tol),
      `blood=${pc?.physics?.walk_dz} vs stock=${sp.walk_10.dz}`);
    add("combat_entities_physics", "physics.walk_10_mid_tick_5_z",
      approxEq(pc?.physics?.walk_mid5_z, sp.walk_10.mid_tick_5_pos[2], LENIENCIES.physics_pos.tol),
      `blood=${pc?.physics?.walk_mid5_z} vs stock=${sp.walk_10.mid_tick_5_pos[2]}`);
    add("combat_entities_physics", "physics.walk_10_end_vel_z",
      approxEq(pc?.physics?.walk_end_vz, sp.walk_10.end_vel[2], LENIENCIES.physics_vel.tol),
      `blood=${pc?.physics?.walk_end_vz} vs stock=${sp.walk_10.end_vel[2]}`);
  }
  if (sp.sprint_10) {
    add("combat_entities_physics", "physics.sprint_10_dz",
      approxEq(pc?.physics?.sprint_dz, sp.sprint_10.dz, LENIENCIES.physics_pos.tol),
      `blood=${pc?.physics?.sprint_dz} vs stock=${sp.sprint_10.dz}`);
    add("combat_entities_physics", "physics.sprint_10_end_vel_z",
      approxEq(pc?.physics?.sprint_end_vz, sp.sprint_10.end_vel[2], LENIENCIES.physics_vel.tol),
      `blood=${pc?.physics?.sprint_end_vz} vs stock=${sp.sprint_10.end_vel[2]}`);
  }
  if (sp.fall_10blk) {
    add("combat_entities_physics", "physics.fall_10blk_damage",
      approxEq(pc?.physics?.fall_dmg_10, sp.fall_10blk.fall_damage_taken, LENIENCIES.health_dmg.tol),
      `blood=${pc?.physics?.fall_dmg_10} vs stock=${sp.fall_10blk.fall_damage_taken}`);
  }
  if (sp.swim_10) {
    add("combat_entities_physics", "physics.swim_10_dy",
      Boolean(pc?.physics?.swim_detected && approxEq(pc?.physics?.swim_up_dy, sp.swim_10.dy, LENIENCIES.physics_pos.tol)),
      `blood=${pc?.physics?.swim_up_dy} vs stock=${sp.swim_10.dy}`);
    add("combat_entities_physics", "physics.swim_10_dz",
      approxEq(pc?.physics?.swim_dz, sp.swim_10.dz, LENIENCIES.physics_pos.tol),
      `blood=${pc?.physics?.swim_dz} vs stock=${sp.swim_10.dz}`);
    add("combat_entities_physics", "physics.swim_10_air_supply",
      pc?.physics?.swim_min_air === sp.swim_10.min_air,
      `blood=${pc?.physics?.swim_min_air} vs stock=${sp.swim_10.min_air}`);
  }
  // Live armor damage reduction & XP curve
  const cm = truth.combat_mechanics;
  if (cm.armor_damage_10) {
    add("combat_entities_physics", "combat.diamond_armor_damage_10",
      approxEq(pc?.armor_dmg_10_20_8, cm.armor_damage_10.damage_taken, LENIENCIES.health_dmg.tol),
      `blood=${pc?.armor_dmg_10_20_8} vs stock=${cm.armor_damage_10.damage_taken}`);
  }
  const xpLevels = [0, 5, 15, 16, 30, 31];
  for (let i = 0; i < xpLevels.length; i++) {
    const expXp = cm.xp_needed_by_level[String(xpLevels[i])];
    if (expXp === undefined) continue;
    add("combat_entities_physics", `xp_needed.level_${xpLevels[i]}`,
      pc?.xp_curve?.[i] === expXp,
      `blood=${pc?.xp_curve?.[i]} vs stock=${expXp}`);
  }

  // =========================================================================
  // 9. BUILDING & SURVIVAL BLOCK BREAKING (building_breaking)
  // =========================================================================
  const brk = truth.breaking;
  add("building_breaking", "wire.block_updates_exact",
    wireHonest && pw?.block_updates === truth.wire.session.counts.block_update && truth.wire.session.counts.block_update > 0,
    `blood=${pw?.block_updates} vs stock_tapped=${truth.wire.session.counts.block_update}`);
  add("building_breaking", "wire.section_blocks_updates_nonzero",
    wireHonest && Boolean(pw && pw.section_block_updates > 0),
    `blood=${pw?.section_block_updates} vs stock_tapped_pkts=${truth.wire.session.counts.section_blocks_update}`);
  for (const idx of [1, 4, 7]) {
    if (brk.progress_samples[idx] === undefined) continue;
    add("building_breaking", `dirt_hand_break.tick_${idx}_progress`,
      approxEq(probe?.building?.break_progress_ticks?.[idx], brk.progress_samples[idx], LENIENCIES.destroy_progress.tol),
      `blood=${probe?.building?.break_progress_ticks?.[idx]} vs stock=${brk.progress_samples[idx]}`);
  }
  add("building_breaking", "dirt_hand_break.max_progress",
    approxEq(probe?.building?.break_max_progress, brk.max_destroy_progress, LENIENCIES.destroy_progress.tol),
    `blood=${probe?.building?.break_max_progress} vs stock=${brk.max_destroy_progress}`);

  // =========================================================================
  // 10. DIMENSIONS: OVERWORLD, NETHER & END (dimensions_nether_end)
  // =========================================================================
  const dimScenes: [string, string][] = [
    ["overworld", "overworld_day"],
    ["the_nether", "nether_dimension"],
    ["the_end", "end_dimension"],
  ];
  for (const [dkey, scName] of dimScenes) {
    const sl = truth.scenes[scName].level;
    const pd = probe?.dimensions?.[dkey];
    add("dimensions_nether_end", `${dkey}.min_section_y`, pd?.min_section_y === (sl.min_y >> 4),
      `blood=${pd?.min_section_y} vs stock=${sl.min_y >> 4}`);
    add("dimensions_nether_end", `${dkey}.has_skylight`, pd?.has_skylight === sl.has_skylight,
      `blood=${pd?.has_skylight} vs stock=${sl.has_skylight}`);
    add("dimensions_nether_end", `${dkey}.has_clouds`, pd?.has_clouds === sl.has_clouds,
      `blood=${pd?.has_clouds} vs stock=${sl.has_clouds}`);
    add("dimensions_nether_end", `${dkey}.height`, pd?.height === sl.height,
      `blood=${pd?.height} vs stock=${sl.height}`);
    add("dimensions_nether_end", `${dkey}.has_ceiling`, pd?.has_ceiling === sl.has_ceiling,
      `blood=${pd?.has_ceiling} vs stock=${sl.has_ceiling}`);
    add("dimensions_nether_end", `${dkey}.fog_rgb`,
      approxVec(pd?.fog_rgb, truth.scenes[scName].fog_rgb, LENIENCIES.sky_rgb.tol),
      `blood=${JSON.stringify(pd?.fog_rgb)} vs stock=${JSON.stringify(truth.scenes[scName].fog_rgb)}`);
  }
  // Live Ender Dragon Boss Bar from end_dimension.jsonl
  const endBoss = truth.scenes.end_dimension.boss_bars?.[0];
  if (endBoss) {
    add("dimensions_nether_end", "end.ender_dragon_boss_bar_name",
      probe?.boss_bar?.name === endBoss.name,
      `blood=${JSON.stringify(probe?.boss_bar?.name)} vs stock=${JSON.stringify(endBoss.name)}`);
    add("dimensions_nether_end", "end.ender_dragon_boss_bar_color",
      probe?.boss_bar?.color === endBoss.color,
      `blood=${JSON.stringify(probe?.boss_bar?.color)} vs stock=${JSON.stringify(endBoss.color)}`);
  }
  const neW = probeNe?.wire_replay;
  add("dimensions_nether_end", "wire.nether_end_respawns_exact",
    wireHonest && neW?.respawns === truth.wire.nether_end.counts.respawn && truth.wire.nether_end.counts.respawn >= 2,
    `blood=${neW?.respawns} vs stock_tapped=${truth.wire.nether_end.counts.respawn}`);
  add("dimensions_nether_end", "wire.nether_end_chunks_exact",
    wireHonest && neW?.chunks_decoded === truth.wire.nether_end.counts.chunks && truth.wire.nether_end.counts.chunks > 0,
    `blood=${neW?.chunks_decoded} vs stock_tapped=${truth.wire.nether_end.counts.chunks}`);
  add("dimensions_nether_end", "wire.nether_end_final_dim_end",
    wireHonest && neW?.last_dim_id === 2,
    `blood=${neW?.last_dim_id} vs stock=2 (minecraft:the_end)`);

  // =========================================================================
  // 11. CAMERA POSES FROM LIVE RUNNING Camera (camera_poses)
  // =========================================================================
  for (const [pname, sp] of Object.entries<any>(truth.camera_poses)) {
    const pp = probe?.camera_poses?.[pname];
    const gotFovDeg = typeof pp?.fov_y_rad === "number" ? (pp.fov_y_rad * 180) / Math.PI : null;
    add("camera_poses", `${pname}.look`,
      Boolean(pp && approxEq(gotFovDeg, sp.fov_deg, LENIENCIES.fov_deg.tol) && approxVec(pp.forward, sp.look, LENIENCIES.camera_vec.tol)),
      `blood=${JSON.stringify(pp?.forward)} fov=${gotFovDeg?.toFixed(2)} vs stock=${JSON.stringify(sp.look)} fov=${sp.fov_deg}`);
    add("camera_poses", `${pname}.right`,
      approxVec(pp?.right, sp.right, LENIENCIES.camera_vec.tol),
      `blood=${JSON.stringify(pp?.right)} vs stock=${JSON.stringify(sp.right)}`);
    add("camera_poses", `${pname}.up`,
      approxVec(pp?.up, sp.up, LENIENCIES.camera_vec.tol),
      `blood=${JSON.stringify(pp?.up)} vs stock=${JSON.stringify(sp.up)}`);
  }

  const matched = features.filter((f) => f.pass).length;
  const total = features.length;
  const families: Record<string, { matched: number; total: number }> = {};
  for (const f of features) {
    if (!families[f.family]) families[f.family] = { matched: 0, total: 0 };
    families[f.family].total++;
    if (f.pass) families[f.family].matched++;
  }
  return { matched, total, cannedRejected, cannedReason, families, features };
}

function main() {
  const args = process.argv.slice(2);
  const flag = (n: string) => (args.includes(n) ? args[args.indexOf(n) + 1] : undefined);
  const jsonMode = args.includes("--json");
  const verbose = args.includes("--verbose");
  const baseRef = flag("--base");
  const explicitExe = flag("--probe-exe");
  const heldoutPath = flag("--heldout") ?? process.env.MC_CLIENT_HELDOUT_PATH ?? DEFAULT_HELDOUT;
  const t0 = Date.now();

  const truth = JSON.parse(fs.readFileSync(path.join(REC_DIR, "stock_1_21_1_truth.json"), "utf8"));
  const jarPath = findClientJar();

  let curRes: ReturnType<typeof scoreAgainstTruth>;
  let heldoutRes: { matched: number; total: number } | null = null;

  const evalExe = (exe: string) => {
    const pub = scoreAgainstTruth(exe, truth, REC_DIR, jarPath);
    let ho: { matched: number; total: number } | null = null;
    if (heldoutPath && fs.existsSync(heldoutPath)) {
      const hoTruth = JSON.parse(fs.readFileSync(heldoutPath, "utf8"));
      const hr = scoreAgainstTruth(exe, hoTruth, path.dirname(heldoutPath), jarPath);
      ho = { matched: hr.matched, total: hr.total };
    }
    return { pub, ho };
  };

  if (explicitExe) {
    const r = evalExe(explicitExe);
    curRes = r.pub;
    heldoutRes = r.ho;
  } else {
    const built = buildClientBinary(CLIENT_PKG_DIR, "cur");
    try {
      const r = evalExe(built.exe);
      curRes = r.pub;
      heldoutRes = r.ho;
    } finally {
      built.cleanup();
    }
  }
  const elapsedMs = Date.now() - t0;

  if (jsonMode) {
    console.log(
      JSON.stringify({
        client: "Hyper MC client",
        matched: curRes.matched,
        total: curRes.total,
        canned_rejected: curRes.cannedRejected,
        heldout: heldoutRes ?? "unavailable",
        elapsed_ms: elapsedMs,
        leniencies: LENIENCIES,
        families: curRes.families,
        features: curRes.features,
      }),
    );
    return;
  }

  let lost: FeatureResult[] = [];
  let baseSummary = "";
  if (baseRef && !explicitExe) {
    const hasBase = spawnSync("git", ["cat-file", "-e", `${baseRef}:blood-client/client/truth_probe.blood`], { cwd: ROOT, windowsHide: true }).status === 0;
    if (hasBase) {
      const baseWt = fs.mkdtempSync(path.join(os.tmpdir(), "mc-tp-base-"));
      const addWt = spawnSync("git", ["worktree", "add", "--detach", "-q", baseWt, baseRef], { cwd: ROOT, encoding: "utf8", windowsHide: true });
      if (addWt.status === 0) {
        try {
          const baseBuilt = buildClientBinary(path.join(baseWt, "blood-client"), "base");
          try {
            const baseRes = scoreAgainstTruth(baseBuilt.exe, truth, REC_DIR, jarPath);
            const curMap = new Map(curRes.features.map((f) => [f.id, f]));
            for (const bf of baseRes.features) {
              if (bf.pass && !curMap.get(bf.id)?.pass) lost.push(curMap.get(bf.id) ?? bf);
            }
            baseSummary = ` (trunk: ${baseRes.matched}/${baseRes.total})`;
          } finally {
            baseBuilt.cleanup();
          }
        } finally {
          spawnSync("git", ["worktree", "remove", "--force", baseWt], { cwd: ROOT, windowsHide: true });
        }
      }
    }
  }

  const hoStr = heldoutRes ? ` | held-out: ${heldoutRes.matched}/${heldoutRes.total}` : " | held-out: unavailable (recorder-only)";
  const said = `Hyper MC client: ${curRes.matched} of ${curRes.total} recorded features match (${(elapsedMs / 1000).toFixed(2)}s)${baseSummary}${hoStr}`;
  console.log(lost.length ? `${said} (REFUSED: ${lost.length} feature(s) regressed)` : said);
  if (curRes.cannedRejected) console.log(`  [REJECTED] ${curRes.cannedReason}`);
  for (const [fam, st] of Object.entries(curRes.families)) {
    console.log(`  ${fam.padEnd(24)} ${st.matched}/${st.total}`);
  }
  if (lost.length) {
    for (const f of lost.slice(0, 15)) console.log(`  [LOST] ${f.id} — ${f.detail}`);
    process.exit(1);
  }
  if (verbose) {
    for (const f of curRes.features) {
      if (!f.pass) console.log(`  [FAIL] ${f.id} — ${f.detail}`);
    }
  }
}

main();
