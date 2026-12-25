#!/usr/bin/env bun
/**
 * Hyper MC Client Truth Pack Scorer
 *
 * Replays locked real Stock Minecraft 1.21.1 recordings (client.jar + recorded Protocol 767
 * wire trace + exact pose/physics/mesher/HUD/shader state) against our pure-Blood client build
 * in seconds and prints:
 *   Hyper MC client: N of M recorded features match
 *
 * Builders cannot edit this file or truth-pack/recordings/* (refused by `door`).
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

  const rec = JSON.parse(fs.readFileSync(path.join(REC_DIR, "vanilla_1_21_1_features.json"), "utf8"));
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

  // 1. All 1060 real Mojang blockstates
  add(
    "assets.blockstates_1060",
    Boolean(a && a.blockstates_parsed === rec.assets.blockstates_parsed),
    a ? `blockstates=${a.blockstates_parsed}/${rec.assets.blockstates_parsed}` : `probe failed (rc=${rc}: ${probeErr.slice(0, 120)})`,
  );

  // 2. Real Mojang block models & elements
  add(
    "assets.models_and_elements",
    Boolean(a && a.models_parsed >= rec.assets.min_models_parsed && a.elements_baked >= rec.assets.min_elements_baked && a.multipart_models_baked >= rec.assets.min_multipart_models),
    a ? `models=${a.models_parsed} elements=${a.elements_baked} multiparts=${a.multipart_models_baked}` : "missing",
  );

  // 3. Real Mojang dynamic atlas + animated tiles
  add(
    "assets.animated_tiles_and_atlas",
    Boolean(a && a.jar_tiles_loaded >= rec.assets.min_jar_tiles && a.animated_tiles >= rec.assets.min_animated_tiles),
    a ? `jar_tiles=${a.jar_tiles_loaded} animated=${a.animated_tiles}` : "missing",
  );

  // 4. All real Mojang HUD, sky, dragon, weather, particle, container textures
  add(
    "assets.mojang_textures_and_hud",
    Boolean(a && a.has_real_end_sky && a.has_real_survival_hud && a.has_real_container_guis && a.has_real_dragon_assets &&
      a.has_real_weather_textures && a.has_real_particles && a.has_real_moon && a.has_real_chest && a.has_real_destroy_stages),
    a ? `end_sky=${a.has_real_end_sky} hud=${a.has_real_survival_hud} dragon=${a.has_real_dragon_assets}` : "missing",
  );

  // 5. Protocol 767 Stock ChunkData (0x27) replay
  add(
    "wire.protocol_767_chunks_decoded",
    Boolean(w && w.chunks_decoded >= rec.wire_replay.min_chunks && w.sections_decoded >= rec.wire_replay.min_sections && w.solid_blocks >= rec.wire_replay.min_solid_blocks),
    w ? `chunks=${w.chunks_decoded} sections=${w.sections_decoded} solid=${w.solid_blocks}` : "missing",
  );

  // 6. Protocol 767 SkyLight sections decoded
  add(
    "wire.protocol_767_sky_light",
    Boolean(w && w.sky_light_sections >= rec.wire_replay.min_sky_light_sections),
    w ? `sky_light_sections=${w.sky_light_sections}` : "missing",
  );

  // 7. Protocol 767 SetTime (0x64) + SetHealth (0x5d) + SetExperience (0x5c)
  add(
    "wire.protocol_767_time_and_vitals",
    Boolean(w && w.time_of_day >= 0 && approxEq(w.health, 20.0, 0.01) && w.food === 20 && w.xp_level >= 0),
    w ? `tod=${w.time_of_day} health=${w.health} food=${w.food} xp=${w.xp_level}` : "missing",
  );

  // 8. Protocol 767 AddEntity (0x01)
  add(
    "wire.protocol_767_entities_decoded",
    Boolean(w && w.entities_decoded >= 1 && w.live_entities >= 1),
    w ? `entities_decoded=${w.entities_decoded} live=${w.live_entities}` : "missing",
  );

  // 9. Protocol 767 ContainerSetContent (0x13) empty survival inventory -> held-item 1:1 sync
  add(
    "wire.protocol_767_inventory_held_sync",
    Boolean(w && w.held_sync_empty === true),
    w ? `held_sync_empty=${w.held_sync_empty}` : "missing",
  );

  // 10. 3-pass voxel mesher on decoded Stock chunk
  add(
    "mesher.real_chunk_3pass_geometry",
    Boolean(m && m.opaque_verts >= rec.mesher.min_opaque_verts && m.opaque_inds >= rec.mesher.min_opaque_inds && m.greedy_quads >= rec.mesher.min_greedy_quads),
    m ? `op_verts=${m.opaque_verts} op_inds=${m.opaque_inds} greedy=${m.greedy_quads}` : "missing",
  );

  // 11. Vanilla 1.21.1 DimensionType / LightTexture brightness curve
  const lc = m?.light_curve_0_7_15;
  add(
    "mesher.vanilla_light_curve",
    Boolean(Array.isArray(lc) && lc[0] === 0 && lc[1] >= 35 && lc[1] <= 55 && lc[2] === 255),
    lc ? `light_0_7_15=${JSON.stringify(lc)}` : "missing",
  );

  // 12. Vanilla 70 deg FOV camera & 1080p aspect
  add(
    "camera.vanilla_fov_70_projection",
    Boolean(c && approxEq(c.fov_y_rad, 1.2217305, 0.002) && approxEq(c.aspect, 16 / 9, 0.002) &&
      Array.isArray(c.forward) && approxEq(c.forward[1], Math.sin(-0.25), 0.01)),
    c ? `fov_rad=${c.fov_y_rad} aspect=${c.aspect}` : "missing",
  );

  // 13. PlayerPhysics walk & sprint speed
  add(
    "physics.walk_and_sprint_speed",
    Boolean(p && p.walk_dz < -1.5 && p.sprint_dz < p.walk_dz - 0.3),
    p ? `walk_dz=${p.walk_dz} sprint_dz=${p.sprint_dz}` : "missing",
  );

  // 14. PlayerPhysics gravity fall
  add(
    "physics.gravity_fall",
    Boolean(p && p.fall_dy < -2.0),
    p ? `fall_dy=${p.fall_dy}` : "missing",
  );

  // 15. PlayerPhysics water swimming buoyancy
  add(
    "physics.water_swimming_buoyancy",
    Boolean(p && p.swim_detected === true && p.swim_up_dy > 0.5 && p.swim_dz < -0.5),
    p ? `in_water=${p.swim_detected} up_dy=${p.swim_up_dy} dz=${p.swim_dz}` : "missing",
  );

  // 16. Amanatides-Woo DDA voxel raycast
  add(
    "raycast.voxel_dda_hit",
    Boolean(r && r.block_hit_ok === true && r.block_hit_y === 63 && r.block_hit_face === 1),
    r ? `hit=${r.block_hit_ok} y=${r.block_hit_y} face=${r.block_hit_face}` : "missing",
  );

  // 17. Entity AABB raycast, Dragon hitbox, Attack/Respawn Protocol 767 packets
  add(
    "combat.entity_aabb_raycast_and_packets",
    Boolean(r && r.entity_hit_ok === true && Array.isArray(r.dragon_hitbox) &&
      approxEq(r.dragon_hitbox[0], 4.0, 0.01) && approxEq(r.dragon_hitbox[1], 4.0, 0.01) &&
      r.attack_pkt_len === 3 && r.respawn_pkt_len === 1),
    r ? `ent_hit=${r.entity_hit_ok} id=${r.entity_hit_id} atk_len=${r.attack_pkt_len}` : "missing",
  );

  // 18. Mojang ascii.png + space.json HUD layout
  add(
    "hud.ascii_font_and_layout",
    Boolean(h && h.hud_verts >= 100 && h.hud_inds >= 150 && h.text_width_hello > 80),
    h ? `hud_verts=${h.hud_verts} text_w=${h.text_width_hello}` : "missing",
  );

  // 19. Pure-Blood WGSL Vanilla LightTexture + End sky 40/255 + End tint
  add(
    "shaders.vanilla_lightmap_and_end_sky",
    Boolean(h && h.has_lightmap_wgsl === true && h.has_end_sky_40 === true && h.has_end_tint === true),
    h ? `lightmap=${h.has_lightmap_wgsl} end40=${h.has_end_sky_40} end_tint=${h.has_end_tint}` : "missing",
  );

  // 20. Pure-Blood C FFI budget (<= 800 non-vendored C lines)
  const cLines = countNonVendoredCLines();
  add(
    "client.pure_blood_c_budget",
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
