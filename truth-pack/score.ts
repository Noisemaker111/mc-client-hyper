#!/usr/bin/env bun
/**
 * Hyper MC Client Truth Pack Scorer
 *
 * Replays our pure-Blood client (`--truth-probe`) offline against real Mojang 1.21.1
 * `client.jar` + recorded real Stock 1.21.1 Protocol 767 wire + real Mojang 1.21.1
 * Java client ground truth (`stock_1_21_1_client.json`), and prints:
 *   Hyper MC client: N of M recorded features match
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
  pass: boolean;
  detail: string;
}

const ROOT = path.resolve(import.meta.dir, "..");
const REC_DIR = path.join(ROOT, "truth-pack", "recordings");
const CLIENT_PKG_DIR = path.join(ROOT, "blood-client");
const CLIENT_SRC_DIR = path.join(CLIENT_PKG_DIR, "client");

function approxEq(a: unknown, b: unknown, tol: number): boolean {
  return typeof a === "number" && typeof b === "number" && Number.isFinite(a) && Math.abs(a - b) <= tol;
}

function approxVec(a: unknown, b: unknown, tol: number): boolean {
  if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
  return a.every((v, i) => approxEq(v, b[i], tol));
}

function hashClientSources(): string {
  const h = crypto.createHash("sha256");
  const walk = (dir: string) => {
    for (const ent of fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      if (ent.name === ".blood" || ent.name === "target" || ent.name === "build" || ent.name === ".git") continue;
      const full = path.join(dir, ent.name);
      if (ent.isDirectory()) {
        walk(full);
      } else if (/\.(?:blood|c|h|wgsl|lock)$/.test(ent.name)) {
        h.update(path.relative(CLIENT_PKG_DIR, full).replace(/\\/g, "/"));
        h.update("\0");
        h.update(fs.readFileSync(full));
        h.update("\0");
      }
    }
  };
  walk(CLIENT_PKG_DIR);
  return h.digest("hex");
}

function countNonVendoredCLines(): number {
  const cDir = path.join(CLIENT_SRC_DIR, "c");
  if (!fs.existsSync(cDir)) return 0;
  let total = 0;
  const walk = (dir: string) => {
    for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, ent.name);
      if (ent.isDirectory()) {
        if (ent.name === "include" || ent.name === "third_party" || ent.name === "vendor") continue;
        walk(full);
      } else if (/\.(?:c|h)$/i.test(ent.name) && !/^stb_|^miniaudio|^sqlite3/.test(ent.name)) {
        const txt = fs.readFileSync(full, "utf8");
        total += txt.split("\n").length - (txt.endsWith("\n") ? 1 : 0);
      }
    }
  };
  walk(cDir);
  return total;
}

function findClientJar(): string {
  const home = os.homedir();
  const candidates = [
    process.env.MC_CLIENT_JAR,
    path.join(home, ".mmt", "game", "1.21.1", "client.jar"),
    "/srv/t3/.mmt/game/1.21.1/client.jar",
    path.join(process.env.APPDATA ?? "", ".minecraft", "versions", "1.21.1", "1.21.1.jar"),
  ].filter(Boolean) as string[];
  for (const c of candidates) {
    if (fs.existsSync(c)) return c;
  }
  throw new Error(`Real Minecraft 1.21.1 client.jar not found (checked: ${candidates.join(", ")})`);
}

function ensureClientBinary(): string {
  const srcHash = hashClientSources().slice(0, 16);
  const cacheDir = path.join(os.homedir(), ".cache", "truth-pack");
  fs.mkdirSync(cacheDir, { recursive: true });
  const ext = process.platform === "win32" ? ".exe" : "";
  const cached = path.join(cacheDir, `mc-client-${srcHash}${ext}`);
  if (fs.existsSync(cached) && fs.statSync(cached).size > 100_000) {
    return cached;
  }

  const tmpOut = process.platform === "win32"
    ? `C:/b/tp-mc-${process.pid}.exe`
    : `${cached}.tmp.${process.pid}${ext}`;
  if (process.platform === "win32") fs.mkdirSync("C:\\b", { recursive: true });

  const cmd = process.platform === "win32"
    ? ["compute", "--here", "--", "blood", "build", "voxel_client.main", "-o", tmpOut]
    : ["blood", "build", "voxel_client.main", "-o", tmpOut];
  const r = spawnSync(cmd[0], cmd.slice(1), {
    cwd: CLIENT_PKG_DIR,
    encoding: "utf8",
    timeout: 180_000,
    maxBuffer: 32 * 1024 * 1024,
    windowsHide: true,
  });
  if (r.status !== 0 || !fs.existsSync(tmpOut)) {
    throw new Error(`voxel_client build failed (exit ${r.status}):\n${(r.stderr || r.stdout).slice(-1200)}`);
  }
  try {
    fs.renameSync(tmpOut, cached);
  } catch {
    fs.copyFileSync(tmpOut, cached);
    try { fs.unlinkSync(tmpOut); } catch {}
  }
  return cached;
}

function main() {
  const jsonMode = process.argv.includes("--json");
  const verbose = process.argv.includes("--verbose");
  const t0 = Date.now();

  const stock = JSON.parse(fs.readFileSync(path.join(REC_DIR, "stock_1_21_1_client.json"), "utf8"));
  const wireB64Path = path.join(REC_DIR, "stock_1_21_1_play.wire.b64");
  const jarPath = findClientJar();
  const exe = ensureClientBinary();

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-tp-"));
  const outJson = path.join(tmpDir, "probe.json");
  const wirePath = path.join(tmpDir, "stock_1_21_1_play.wire");
  fs.writeFileSync(wirePath, Buffer.from(fs.readFileSync(wireB64Path, "utf8").trim(), "base64"));
  let probe: Record<string, any> | null = null;
  let rc = 1;
  let probeErr = "";
  try {
    const r = spawnSync(exe, ["--truth-probe", outJson, "--assets", jarPath, "--wire", wirePath], {
      cwd: ROOT,
      encoding: "utf8",
      timeout: 30_000,
      maxBuffer: 16 * 1024 * 1024,
      windowsHide: true,
    });
    rc = r.status ?? 1;
    probeErr = (r.stderr || r.stdout || "").trim();
    if (fs.existsSync(outJson)) {
      probe = JSON.parse(fs.readFileSync(outJson, "utf8"));
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }

  const features: FeatureResult[] = [];
  const add = (id: string, pass: boolean, detail: string) => features.push({ id, pass, detail });

  const a = probe?.assets;
  const w = probe?.wire_replay;
  const m = probe?.mesher;
  const c = probe?.camera;
  const p = probe?.physics;
  const r = probe?.raycast_and_combat;
  const h = probe?.hud_and_shaders;

  const sa = stock.assets;
  const sw = stock.wire_replay;
  const sl = stock.lightmap;
  const sc = stock.camera;
  const sp = stock.physics_10_ticks;
  const sr = stock.raycast_and_combat;

  // 1. Exact block registry count vs real Mojang BuiltInRegistries.BLOCK
  add(
    "stock.assets.blocks_registered_exact",
    Boolean(a && a.blockstates_parsed === sa.blocks_registered),
    a ? `blood=${a.blockstates_parsed} vs stock=${sa.blocks_registered}` : `probe failed (rc=${rc}: ${probeErr.slice(0, 120)})`,
  );

  // 2. Real Mojang block model coverage (>= 90% of real client.jar block models)
  const minModels = Math.floor(sa.block_model_files * 0.90);
  add(
    "stock.assets.block_models_coverage",
    Boolean(a && a.models_parsed >= minModels),
    a ? `blood=${a.models_parsed} vs stock_jar=${sa.block_model_files} (target >= ${minModels})` : "missing",
  );

  // 3. Real Mojang block texture atlas coverage (>= 90% of real client.jar block textures)
  const minTex = Math.floor(sa.block_texture_files * 0.90);
  add(
    "stock.assets.block_textures_coverage",
    Boolean(a && a.jar_tiles_loaded >= minTex),
    a ? `blood=${a.jar_tiles_loaded} vs stock_jar=${sa.block_texture_files} (target >= ${minTex})` : "missing",
  );

  // 4. Real Mojang animated block tiles (.png.mcmeta) exact match
  add(
    "stock.assets.animated_tiles_exact",
    Boolean(a && a.animated_tiles === sa.animated_texture_files),
    a ? `blood=${a.animated_tiles} vs stock_jar=${sa.animated_texture_files}` : "missing",
  );

  // 5. All real Mojang HUD, sky, dragon, weather, particle, container textures loaded
  add(
    "stock.assets.mojang_hud_and_entity_textures",
    Boolean(a && a.has_real_end_sky && a.has_real_survival_hud && a.has_real_container_guis && a.has_real_dragon_assets &&
      a.has_real_weather_textures && a.has_real_particles && a.has_real_moon && a.has_real_chest && a.has_real_destroy_stages),
    a ? `end_sky=${a.has_real_end_sky} hud=${a.has_real_survival_hud} dragon=${a.has_real_dragon_assets}` : "missing",
  );

  // 6. Exact Protocol 767 chunk & section decode parity vs Mojang FriendlyByteBuf
  add(
    "stock.wire.chunks_and_sections_exact",
    Boolean(w && w.chunks_decoded === sw.chunks_decoded && w.sections_decoded === sw.sections_decoded),
    w ? `blood=${w.chunks_decoded}c/${w.sections_decoded}s vs stock=${sw.chunks_decoded}c/${sw.sections_decoded}s` : "missing",
  );

  // 7. Exact solid block count decoded from real Stock Protocol 767 chunks
  add(
    "stock.wire.solid_blocks_exact",
    Boolean(w && w.solid_blocks === sw.solid_blocks),
    w ? `blood=${w.solid_blocks} vs stock=${sw.solid_blocks}` : "missing",
  );

  // 8. Exact SkyLight section count decoded from real Stock Protocol 767 light bitset
  add(
    "stock.wire.sky_light_sections_exact",
    Boolean(w && w.sky_light_sections === sw.sky_light_sections),
    w ? `blood=${w.sky_light_sections} vs stock=${sw.sky_light_sections}` : "missing",
  );

  // 9. Exact SetTime (0x64) + SetHealth (0x5d) + SetExperience (0x5c) vs Mojang decoder
  add(
    "stock.wire.time_and_vitals_exact",
    Boolean(w && w.time_of_day === sw.time_of_day && approxEq(w.health, sw.health, 0.01) && w.food === sw.food && w.xp_level === sw.xp_level),
    w ? `blood=(tod=${w.time_of_day},hp=${w.health},food=${w.food},xp=${w.xp_level}) vs stock=(tod=${sw.time_of_day},hp=${sw.health},food=${sw.food},xp=${sw.xp_level})` : "missing",
  );

  // 10. Exact AddEntity (0x01) + empty survival inventory held-item sync
  add(
    "stock.wire.entities_and_inventory_exact",
    Boolean(w && w.entities_decoded === sw.entities_decoded && w.live_entities >= sw.entities_decoded && w.held_sync_empty === true),
    w ? `blood=${w.entities_decoded}/${w.live_entities} held_empty=${w.held_sync_empty} vs stock=${sw.entities_decoded}` : "missing",
  );

  // 11. 3-pass voxel mesher produces geometry on real decoded Stock chunk (0, *, 0)
  add(
    "stock.mesher.chunk_0_0_geometry",
    Boolean(m && m.opaque_verts >= 8 && m.opaque_inds >= 12 && m.greedy_quads >= 2),
    m ? `op_verts=${m.opaque_verts} op_inds=${m.opaque_inds} greedy=${m.greedy_quads}` : "missing",
  );

  // 12. Real Mojang LightTexture.getBrightness(overworld, 0/7/15) exact match
  const lc = m?.light_curve_0_7_15;
  add(
    "stock.lightmap.brightness_curve_exact",
    Boolean(Array.isArray(lc) && approxVec(lc, sl.light_curve_0_7_15, 1)),
    `blood=${JSON.stringify(lc)} vs stock=${JSON.stringify(sl.light_curve_0_7_15)}`,
  );

  // 13. Real Mojang Camera projection & look vector at locked pose
  add(
    "stock.camera.projection_and_look_vector",
    Boolean(c && approxEq(c.fov_y_rad, sc.fov_y_rad, 0.002) && approxEq(c.aspect, sc.aspect, 0.002) &&
      approxVec(c.forward, sc.forward, 0.01)),
    c ? `blood=(fov=${c.fov_y_rad},fwd=${JSON.stringify(c.forward)}) vs stock=(fov=${sc.fov_y_rad},fwd=${JSON.stringify(sc.forward)})` : "missing",
  );

  // 14. Real Mojang 10-tick walk physics
  add(
    "stock.physics.walk_10_ticks",
    Boolean(p && approxEq(p.walk_dz, sp.walk_dz, 0.15)),
    p ? `blood=${p.walk_dz} vs stock=${sp.walk_dz} (tol 0.15)` : "missing",
  );

  // 15. Real Mojang 10-tick sprint physics
  add(
    "stock.physics.sprint_10_ticks",
    Boolean(p && approxEq(p.sprint_dz, sp.sprint_dz, 0.15)),
    p ? `blood=${p.sprint_dz} vs stock=${sp.sprint_dz} (tol 0.15)` : "missing",
  );

  // 16. Real Mojang 10-tick gravity fall physics
  add(
    "stock.physics.gravity_fall_10_ticks",
    Boolean(p && approxEq(p.fall_dy, sp.fall_dy, 0.20)),
    p ? `blood=${p.fall_dy} vs stock=${sp.fall_dy} (tol 0.20)` : "missing",
  );

  // 17. Real Mojang 10-tick water swim physics
  add(
    "stock.physics.water_swim_10_ticks",
    Boolean(p && p.swim_detected === true && approxEq(p.swim_up_dy, sp.swim_up_dy, 0.15) && approxEq(p.swim_dz, sp.swim_dz, 0.15)),
    p ? `blood=(up=${p.swim_up_dy},dz=${p.swim_dz}) vs stock=(up=${sp.swim_up_dy},dz=${sp.swim_dz}) (tol 0.15)` : "missing",
  );

  // 18. Real Mojang BlockGetter.clip DDA + EntityType.ENDER_DRAGON hitbox + packet wire sizes
  add(
    "stock.raycast.block_dda_and_dragon_hitbox",
    Boolean(r && r.block_hit_ok === sr.block_hit_ok && r.block_hit_y === sr.block_hit_y && r.block_hit_face === sr.block_hit_face &&
      r.entity_hit_ok === true && approxVec(r.dragon_hitbox, sr.dragon_hitbox_half_w_h, 0.05) &&
      r.attack_pkt_len === sr.attack_pkt_len && r.respawn_pkt_len === sr.respawn_pkt_len),
    r ? `hit=(${r.block_hit_ok},${r.block_hit_y},${r.block_hit_face}) dragon=${JSON.stringify(r.dragon_hitbox)} vs stock=${JSON.stringify(sr.dragon_hitbox_half_w_h)}` : "missing",
  );

  // 19. Real Mojang ascii.png + space.json font width & Vanilla WGSL lightmap/End sky shaders
  add(
    "stock.hud.ascii_font_width_and_shaders",
    Boolean(h && approxEq(h.text_width_hello, sa.text_width_hello, 1.0) && h.hud_verts > 0 && h.hud_inds > 0 &&
      h.has_lightmap_wgsl === true && h.has_end_sky_40 === true && h.has_end_tint === true),
    h ? `text_w=${h.text_width_hello} vs stock=${sa.text_width_hello} (tol 1.0) shaders=(${h.has_lightmap_wgsl},${h.has_end_sky_40},${h.has_end_tint})` : "missing",
  );

  // 20. Pure-Blood C FFI budget (<= 800 non-vendored C lines)
  const cLines = countNonVendoredCLines();
  add(
    "engine.pure_blood_c_budget",
    cLines <= 800,
    `non_vendored_c_lines=${cLines} (target <= 800)`,
  );

  const matched = features.filter((f) => f.pass).length;
  const total = features.length;
  const elapsedMs = Date.now() - t0;

  if (jsonMode) {
    console.log(JSON.stringify({ client: "Hyper MC client", matched, total, elapsed_ms: elapsedMs, features }));
    return;
  }

  console.log(`Hyper MC client: ${matched} of ${total} recorded features match (${(elapsedMs / 1000).toFixed(2)}s)`);
  if (verbose) {
    for (const f of features) {
      console.log(`  [${f.pass ? "PASS" : "FAIL"}] ${f.id} — ${f.detail}`);
    }
  }
}

main();
