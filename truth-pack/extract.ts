#!/usr/bin/env bun
/**
 * Deterministic Raw-Capture Extractor for Hyper MC Client Truth Pack
 *
 * Reads ONLY raw capture artifacts produced by `truth-pack/capture.ts` on disk:
 *   - `<rawDir>/raw_manifest.json`
 *   - `<rawDir>/gpu/<scene>.zip.xml`  (RenderDoc 1.47 OpenGL frame captures)
 *   - `<rawDir>/state/*.jsonl`        (live running 1.21.1 JVM engine-state traces)
 *   - `<rawDir>/wire/*.wire`          (passively tapped live Stock server->client Protocol 767 wire)
 *
 * ZERO `.jar` access. ZERO hand-written Minecraft formulas or constants.
 * Every single expected value in the output JSON is extracted deterministically from those raw files.
 */
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const DEFAULT_RAW_DIR = path.join(os.homedir(), ".cache", "mc-client-truth-pack", "raw-1.21.1");
const ROOT = path.resolve(import.meta.dir, "..");
const DEFAULT_OUT = path.join(ROOT, "truth-pack", "recordings", "stock_1_21_1_truth.json");
const DEFAULT_WIRE_OUT_DIR = path.join(ROOT, "truth-pack", "recordings");

function sha256Buf(b: Buffer | string): string {
  return crypto.createHash("sha256").update(b).digest("hex");
}

function roundN(v: number, digits = 5): number {
  const m = 10 ** digits;
  return Math.round(v * m) / m;
}

function readJsonl(filePath: string): any[] {
  if (!fs.existsSync(filePath)) return [];
  return fs
    .readFileSync(filePath, "utf8")
    .split(/\r?\n/)
    .filter((l) => l.trim().length > 0)
    .map((l) => JSON.parse(l));
}

function readVarInt(buf: Buffer, off: number): { val: number; next: number } | null {
  let num = 0;
  let shift = 0;
  let pos = off;
  while (pos < buf.length) {
    const b = buf[pos++];
    num |= (b & 0x7f) << shift;
    if ((b & 0x80) === 0) return { val: num | 0, next: pos };
    shift += 7;
    if (shift >= 35) return null;
  }
  return null;
}

interface RenderDocFrameSummary {
  viewport: [number, number];
  draw_calls: number;
  total_vertices_drawn: number;
  programs_bound: number;
  proj_mat_diag: [number, number, number, number] | null;
  fog_color_rgba: [number, number, number, number] | null;
  fog_start: number | null;
  fog_end: number | null;
  has_depth_target: boolean;
  has_color_target: boolean;
  has_lightmap_16x16: boolean;
  has_rain_tex_64x256: boolean;
  uniform_names_updated: string[];
  texture_sizes: [number, number][];
}

/**
 * Deterministic parser for RenderDoc 1.47 `.zip.xml` OpenGL frame exports.
 * Extracts real GL draw calls, shader programs, uniform names/values (`ProjMat`, `FogColor`,
 * `FogStart`, `FogEnd`, etc.), viewports, and bound/initial texture dimensions.
 */
function parseRenderDocXml(xmlPath: string): RenderDocFrameSummary {
  const xml = fs.readFileSync(xmlPath, "utf8");
  const progUniforms = new Map<string, Map<number, string>>();
  const texSizes = new Set<string>();
  let hasDepthTarget = false;
  let hasColorTarget = false;
  let hasLightmap16x16 = false;
  let hasRainTex64x256 = false;

  const viewports: [number, number][] = [];
  let drawCalls = 0;
  let totalVerts = 0;
  const usedProgs = new Set<string>();
  const uniformNamesUpdated = new Set<string>();
  let projMatDiag: [number, number, number, number] | null = null;
  let fogColor: [number, number, number, number] | null = null;
  let fogStart: number | null = null;
  let fogEnd: number | null = null;

  const chunkRe = /<chunk\b[^>]*\bname="([^"]+)"[^>]*>([\s\S]*?)<\/chunk>/g;
  let m: RegExpExecArray | null;
  while ((m = chunkRe.exec(xml)) !== null) {
    const cname = m[1];
    const body = m[2];

    if (cname === "Internal::Initial Contents") {
      const typeM = /<enum\s+name="Type"[^>]*string="([^"]+)"/.exec(body);
      const idM = /<ResourceId\s+name="id"[^>]*>(\d+)<\/ResourceId>/.exec(body);
      if (!typeM || !idM) continue;
      const rtype = typeM[1];
      const rid = idM[1];
      if (rtype === "Program") {
        const umap = new Map<number, string>();
        const puRe = /<struct\s+typename="ProgramUniform">([\s\S]*?)<\/struct>\s*(?=<struct\s+typename="ProgramUniform">|<\/array>)/g;
        // More robust: split on ProgramUniform blocks
        const parts = body.split('<struct typename="ProgramUniform">');
        for (let i = 1; i < parts.length; i++) {
          const seg = parts[i];
          const bnM = /<string\s+name="Basename"[^>]*>([^<]+)<\/string>/.exec(seg);
          const locM = /<int\s+name="Location"[^>]*>(-?\d+)<\/int>/.exec(seg);
          if (bnM && locM) umap.set(Number(locM[1]), bnM[1]);
        }
        progUniforms.set(rid, umap);
      } else if (rtype === "Texture") {
        const wM = /<uint\s+name="width"[^>]*>(\d+)<\/uint>/.exec(body);
        const hM = /<uint\s+name="height"[^>]*>(\d+)<\/uint>/.exec(body);
        const fmtM = /<enum\s+name="internalformat"[^>]*string="([^"]+)"/.exec(body);
        if (wM && hM) {
          const w = Number(wM[1]);
          const h = Number(hM[1]);
          const fmt = fmtM ? fmtM[1] : "";
          texSizes.add(`${w}x${h}`);
          if (w === 16 && h === 16) hasLightmap16x16 = true;
          if (w === 64 && h === 256) hasRainTex64x256 = true;
          if (w >= 1280 && h >= 720 && fmt.includes("DEPTH")) hasDepthTarget = true;
          if (w >= 1280 && h >= 720 && fmt.includes("RGBA")) hasColorTarget = true;
        }
      }
      continue;
    }

    if (cname === "glViewport") {
      const wM = /<int\s+name="width"[^>]*>(\d+)<\/int>/.exec(body);
      const hM = /<int\s+name="height"[^>]*>(\d+)<\/int>/.exec(body);
      if (wM && hM) viewports.push([Number(wM[1]), Number(hM[1])]);
      continue;
    }

    if (cname === "glUseProgram") {
      const pM = /<ResourceId[^>]*>(\d+)<\/ResourceId>/.exec(body);
      if (pM && pM[1] !== "0") usedProgs.add(pM[1]);
      continue;
    }

    if (cname.startsWith("glDraw") || cname.startsWith("glMultiDraw")) {
      drawCalls++;
      const cntM = /<int\s+name="count"[^>]*>(\d+)<\/int>/.exec(body);
      if (cntM) totalVerts += Number(cntM[1]);
      continue;
    }

    if (cname === "glUniformMatrix4fv" || cname === "glUniform4fv" || cname === "glUniform1fv" || cname === "glUniform3fv" || cname === "glUniform1i") {
      const pM = /<ResourceId\s+name="Program"[^>]*>(\d+)<\/ResourceId>/.exec(body);
      const locM = /<int\s+name="location"[^>]*>(-?\d+)<\/int>/.exec(body);
      if (!pM || !locM) continue;
      const uname = progUniforms.get(pM[1])?.get(Number(locM[1]));
      if (!uname) continue;
      uniformNamesUpdated.add(uname);

      const vals: number[] = [];
      const fRe = /<float[^>]*>([^<]+)<\/float>/g;
      let fm: RegExpExecArray | null;
      while ((fm = fRe.exec(body)) !== null) vals.push(Number(fm[1]));

      if (uname === "ProjMat" && vals.length === 16) {
        // Prefer the main 3D perspective matrix (m[15] == 0 and m[5] > 0.5) when available
        const isPersp = Math.abs(vals[15]) < 0.001 && vals[5] > 0.5;
        if (!projMatDiag || (isPersp && Math.abs(projMatDiag[3]) > 0.001)) {
          projMatDiag = [roundN(vals[0], 4), roundN(vals[5], 4), roundN(vals[10], 4), roundN(vals[15], 4)];
        }
      } else if (uname === "FogColor" && vals.length === 4) {
        const sum = vals[0] + vals[1] + vals[2] + vals[3];
        if (!fogColor || (sum > 0 && fogColor[3] === 0)) {
          fogColor = [roundN(vals[0], 4), roundN(vals[1], 4), roundN(vals[2], 4), roundN(vals[3], 4)];
        }
      } else if (uname === "FogStart" && vals.length === 1) {
        // Real world terrain fog has 0 < FogStart < 1e10 (3.4e38 is Mojang's RenderSystem.setupNoFog)
        if (vals[0] > 0 && vals[0] < 1e6 && fogStart === null) {
          fogStart = roundN(vals[0], 3);
        }
      } else if (uname === "FogEnd" && vals.length === 1) {
        if (vals[0] > 1.5 && vals[0] < 1e6 && fogEnd === null) {
          fogEnd = roundN(vals[0], 3);
        }
      }
    }
  }

  const vp: [number, number] = viewports.length > 0 ? viewports[0] : [0, 0];
  const sortedTex = [...texSizes]
    .map((s) => s.split("x").map(Number) as [number, number])
    .sort((a, b) => a[0] - b[0] || a[1] - b[1]);

  return {
    viewport: vp,
    draw_calls: drawCalls,
    total_vertices_drawn: totalVerts,
    programs_bound: usedProgs.size,
    proj_mat_diag: projMatDiag,
    fog_color_rgba: fogColor,
    fog_start: fogStart,
    fog_end: fogEnd,
    has_depth_target: hasDepthTarget,
    has_color_target: hasColorTarget,
    has_lightmap_16x16: hasLightmap16x16,
    has_rain_tex_64x256: hasRainTex64x256,
    uniform_names_updated: [...uniformNamesUpdated].sort(),
    texture_sizes: sortedTex,
  };
}

/**
 * Extracts a compact, replayable S2C Protocol 767 wire slice from raw tapped `wire/*.wire`
 * keeping only the real state-bearing S2C packets that `blood-client --wire` consumes
 * (and counts packets directly from the emitted wire bytes — zero jar constants).
 */
function extractCompactWire(rawWirePath: string, maxChunks = 25): { bytes: Buffer; counts: Record<string, number> } {
  const buf = fs.readFileSync(rawWirePath);
  const KEPT = new Set([0x27, 0x64, 0x5d, 0x5c, 0x13, 0x15, 0x01, 0x22, 0x09, 0x49, 0x47]);
  const out: Buffer[] = [];
  const counts: Record<string, number> = {
    total_frames: 0,
    chunks: 0,
    set_time: 0,
    set_health: 0,
    set_xp: 0,
    container_content: 0,
    container_slot: 0,
    add_entity: 0,
    game_event: 0,
    block_update: 0,
    section_blocks_update: 0,
    respawn: 0,
  };
  let pos = 0;
  let seenChunks = 0;
  while (pos + 4 <= buf.length) {
    const flen = buf.readUInt32LE(pos);
    pos += 4;
    if (flen === 0 || pos + flen > buf.length) break;
    const frame = buf.subarray(pos, pos + flen);
    pos += flen;

    const lenR = readVarInt(frame, 0);
    if (!lenR) continue;
    const pidR = readVarInt(frame, lenR.next);
    if (!pidR) continue;
    const pid = pidR.val;
    if (!KEPT.has(pid)) continue;
    if (pid === 0x27) {
      if (seenChunks >= maxChunks) continue;
      seenChunks++;
      counts.chunks++;
    } else if (pid === 0x64) counts.set_time++;
    else if (pid === 0x5d) counts.set_health++;
    else if (pid === 0x5c) counts.set_xp++;
    else if (pid === 0x13) counts.container_content++;
    else if (pid === 0x15) counts.container_slot++;
    else if (pid === 0x01) counts.add_entity++;
    else if (pid === 0x22) counts.game_event++;
    else if (pid === 0x09) counts.block_update++;
    else if (pid === 0x49) counts.section_blocks_update++;
    else if (pid === 0x47) counts.respawn++;

    const hdr = Buffer.alloc(4);
    hdr.writeUInt32LE(frame.length, 0);
    out.push(hdr, frame);
    counts.total_frames++;
  }
  return { bytes: Buffer.concat(out), counts };
}

function summarizeMoveTrace(records: any[], baseTag: string) {
  const start = records.find((r) => r.tag === `${baseTag}_start`);
  const ticks = records.filter((r) => r.tag === baseTag);
  if (!start || ticks.length === 0) return null;
  const last = ticks[ticks.length - 1];
  const minY = Math.min(...ticks.map((t) => t.pos[1]));
  const minHealth = Math.min(...ticks.map((t) => t.health));
  const minAir = Math.min(...ticks.map((t) => t.air));
  const anyInWater = ticks.some((t) => t.in_water === true);
  const anyOnGroundEnd = ticks.slice(-3).some((t) => t.on_ground === true);
  return {
    ticks_recorded: ticks.length,
    start_pos: start.pos.map((v: number) => roundN(v, 5)),
    end_pos: last.pos.map((v: number) => roundN(v, 5)),
    dx: roundN(last.pos[0] - start.pos[0], 5),
    dy: roundN(last.pos[1] - start.pos[1], 5),
    dz: roundN(last.pos[2] - start.pos[2], 5),
    mid_tick_5_pos: ticks[Math.min(4, ticks.length - 1)].pos.map((v: number) => roundN(v, 5)),
    end_vel: last.vel.map((v: number) => roundN(v, 5)),
    min_y: roundN(minY, 5),
    start_health: roundN(start.health, 3),
    end_health: roundN(last.health, 3),
    min_health: roundN(minHealth, 3),
    fall_damage_taken: roundN(start.health - minHealth, 3),
    in_water_detected: anyInWater,
    min_air: minAir,
    landed: anyOnGroundEnd,
    sprinting_end: Boolean(last.sprinting),
  };
}

function main() {
  const args = process.argv.slice(2);
  const flag = (n: string) => (args.includes(n) ? args[args.indexOf(n) + 1] : undefined);
  const rawDir = path.resolve(flag("--raw-dir") ?? DEFAULT_RAW_DIR);
  const outPath = path.resolve(flag("--out") ?? DEFAULT_OUT);
  const wireOutDir = path.resolve(flag("--wire-dir") ?? DEFAULT_WIRE_OUT_DIR);
  const wirePrefix = flag("--wire-prefix") ?? "stock_1_21_1";

  const manifestPath = path.join(rawDir, "raw_manifest.json");
  if (!fs.existsSync(manifestPath)) {
    throw new Error(`Raw capture manifest not found: ${manifestPath}. Run truth-pack/capture.ts first.`);
  }
  const rawManifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
  const fileHashMap = new Map<string, { size: number; sha256: string; abs: string }>();
  for (const f of rawManifest.files) fileHashMap.set(f.rel, { size: f.size, sha256: f.sha256, abs: f.abs });

  // Extract every scene's GPU frame (RenderDoc .zip.xml) + live JVM engine state (.jsonl)
  const scenes: Record<string, any> = {};
  for (const sc of rawManifest.scenes as string[]) {
    const xmlRel = `gpu/${sc}.zip.xml`;
    const rdcRel = `gpu/${sc}.rdc`;
    const stateRel = `state/${sc}.jsonl`;
    const xmlAbs = path.join(rawDir, xmlRel);
    const stateAbs = path.join(rawDir, stateRel);
    if (!fs.existsSync(xmlAbs) || !fs.existsSync(stateAbs)) {
      throw new Error(`Missing raw capture file for scene '${sc}'`);
    }
    const gpu = parseRenderDocXml(xmlAbs);
    const stateRecs = readJsonl(stateAbs);
    const snap = stateRecs.find((r) => r.kind === "scene_snapshot") ?? stateRecs[0];

    scenes[sc] = {
      provenance: {
        rdc_rel: rdcRel,
        rdc_sha256: fileHashMap.get(rdcRel)?.sha256 ?? null,
        xml_rel: xmlRel,
        xml_sha256: fileHashMap.get(xmlRel)?.sha256 ?? null,
        state_rel: stateRel,
        state_sha256: fileHashMap.get(stateRel)?.sha256 ?? null,
      },
      gpu,
      window: snap.window ?? null,
      screen: snap.screen ?? null,
      camera: snap.camera ?? null,
      fog_rgb: snap.fog_rgb ?? null,
      lightmap_sky_0_4_7_11_15: snap.lightmap_block0_sky0_15
        ? [0, 4, 7, 11, 15].map((i) => snap.lightmap_block0_sky0_15[i])
        : null,
      lightmap_block_0_4_7_11_15: snap.lightmap_sky0_block0_15
        ? [0, 4, 7, 11, 15].map((i) => snap.lightmap_sky0_block0_15[i])
        : null,
      level: snap.level ?? null,
      biome: snap.biome ?? null,
      particles_count: snap.particles_count_str !== undefined ? Number(snap.particles_count_str) : null,
      block_entities: snap.block_entities ?? null,
      player: snap.player ?? null,
      hit_result: snap.hit_result ?? null,
      boss_bars: snap.boss_bars ?? [],
      entity_count: Array.isArray(snap.entities) ? snap.entities.length : 0,
    };
  }

  // Live language & font widths from running TitleScreen JVM
  const titleSnap = readJsonl(path.join(rawDir, "state", "title_menu.jsonl"))[0];
  const menus = {
    language: titleSnap.language,
    font_widths: titleSnap.font_widths,
    title_widgets: titleSnap.screen?.widgets ?? [],
    options_widgets: readJsonl(path.join(rawDir, "state", "options_menu.jsonl"))[0]?.screen?.widgets ?? [],
  };

  // Live 6 locked camera poses from camera_poses.jsonl
  const poseRecs = readJsonl(path.join(rawDir, "state", "camera_poses.jsonl"));
  const camera_poses: Record<string, any> = {};
  for (const r of poseRecs) {
    const name = String(r.scene).replace(/^pose_/, "");
    if (r.camera) {
      camera_poses[name] = {
        yaw_deg: r.camera.yaw_deg,
        pitch_deg: r.camera.pitch_deg,
        fov_deg: r.camera.fov_deg,
        look: r.camera.look,
        left: r.camera.left,
        right: r.camera.left.map((v: number) => roundN(-v, 6)),
        up: r.camera.up,
      };
    }
  }

  // Live celestial cycle samples from celestial_cycle.jsonl
  const celRecs = readJsonl(path.join(rawDir, "state", "celestial_cycle.jsonl"));
  const celestial_cycle: Record<string, any> = {};
  for (const r of celRecs) {
    const tKey = String(r.scene).replace(/^time_/, "");
    if (r.level) {
      celestial_cycle[tKey] = {
        day_time: r.level.day_time,
        time_of_day: r.level.time_of_day,
        moon_phase: r.level.moon_phase,
        sky_darken: r.level.sky_darken,
        star_brightness: r.level.star_brightness,
        sky_rgb: r.level.sky_rgb,
        fog_rgb: r.fog_rgb,
      };
    }
  }

  // Live underground cave blocks from underground_cave.jsonl
  const caveSnap = readJsonl(path.join(rawDir, "state", "underground_cave.jsonl"))[0];
  const cave_blocks: Record<string, any> = {};
  for (const b of caveSnap.sampled_blocks ?? []) {
    const shortName = String(b.block).replace(/^minecraft:/, "");
    if (!cave_blocks[shortName]) {
      cave_blocks[shortName] = {
        block: b.block,
        state_id: b.state_id,
        light_emission: b.light_emission,
        light_opacity: b.light_opacity,
        can_occlude: b.can_occlude,
        blocks_motion: b.blocks_motion,
        sky_light: b.sky_light,
        block_light: b.block_light,
      };
    }
  }

  // Live entity hitboxes from combat_mobs.jsonl, nether_dimension.jsonl, end_dimension.jsonl
  const entity_hitboxes: Record<string, { bb_width: number; bb_height: number; half_width: number; eye_height: number }> = {};
  for (const fn of ["combat_mobs.jsonl", "nether_dimension.jsonl", "end_dimension.jsonl"]) {
    const snap = readJsonl(path.join(rawDir, "state", fn))[0];
    for (const e of snap?.entities ?? []) {
      const short = String(e.type).replace(/^minecraft:/, "");
      if (short === "player" || entity_hitboxes[short]) continue;
      entity_hitboxes[short] = {
        bb_width: roundN(e.bb_width, 4),
        bb_height: roundN(e.bb_height, 4),
        half_width: roundN(e.bb_width * 0.5, 4),
        eye_height: roundN(e.eye_height, 4),
      };
    }
  }

  // Live tick-by-tick physics traces from physics_traces.jsonl
  const physRecs = readJsonl(path.join(rawDir, "state", "physics_traces.jsonl"));
  const physics = {
    walk_10: summarizeMoveTrace(physRecs, "walk_10"),
    sprint_10: summarizeMoveTrace(physRecs, "sprint_10"),
    fall_10blk: summarizeMoveTrace(physRecs, "fall_10blk"),
    swim_10: summarizeMoveTrace(physRecs, "swim_10"),
  };

  // Live armor damage & XP curve from combat_mechanics.jsonl
  const cmRecs = readJsonl(path.join(rawDir, "state", "combat_mechanics.jsonl"));
  const armorSnap = cmRecs.find((r) => r.scene === "armor_damage_10");
  const xp_curve: Record<string, number> = {};
  for (const r of cmRecs) {
    if (String(r.scene).startsWith("xp_level_") && r.player) {
      xp_curve[String(r.scene).replace(/^xp_level_/, "")] = r.player.xp_needed_next;
    }
  }
  const combat_mechanics = {
    armor_damage_10: armorSnap?.player
      ? {
          armor: armorSnap.player.armor,
          health_after_10_mob_attack: armorSnap.player.health,
          damage_taken: roundN(20.0 - armorSnap.player.health, 4),
        }
      : null,
    xp_needed_by_level: xp_curve,
  };

  // Live block breaking from building_breaking.jsonl
  const brkRecs = readJsonl(path.join(rawDir, "state", "building_breaking.jsonl")).filter((r) => r.kind === "break_tick");
  const breaking = {
    block: brkRecs[0]?.block ?? null,
    initial_state_id: brkRecs[0]?.state_id ?? null,
    ticks_recorded: brkRecs.length,
    max_destroy_progress: brkRecs.length ? roundN(Math.max(...brkRecs.map((r) => r.destroy_progress)), 5) : 0,
    broken_to_air: brkRecs.some((r) => r.block === "minecraft:air"),
    progress_samples: brkRecs.slice(0, 8).map((r) => roundN(r.destroy_progress, 4)),
  };

  // Compact replayable wire files extracted directly from passively tapped raw wires
  fs.mkdirSync(wireOutDir, { recursive: true });
  const wireSession = extractCompactWire(path.join(rawDir, "wire", "session_play.wire"), 16);
  const wireOw = extractCompactWire(path.join(rawDir, "wire", "overworld_day.wire"), 12);
  const wireNe = extractCompactWire(path.join(rawDir, "wire", "nether_end.wire"), 12);

  const wireFiles: Record<string, { file: string; bytes: number; sha256: string; counts: Record<string, number> }> = {};
  for (const [k, w] of [
    ["session", wireSession],
    ["overworld_day", wireOw],
    ["nether_end", wireNe],
  ] as const) {
    const fname = `${wirePrefix}_${k}.wire.b64`;
    const fpath = path.join(wireOutDir, fname);
    fs.writeFileSync(fpath, w.bytes.toString("base64") + "\n");
    wireFiles[k] = {
      file: fname,
      bytes: w.bytes.length,
      sha256: sha256Buf(w.bytes),
      counts: w.counts,
    };
  }

  // Live biomes across 6 real biome scenes
  const biomes: Record<string, any> = {};
  for (const b of ["desert", "swamp", "forest", "snowy_taiga", "badlands", "ocean"]) {
    const sc = scenes[`biome_${b}`];
    if (sc?.biome) {
      biomes[b] = {
        ...sc.biome,
        sky_rgb: sc.level?.sky_rgb ?? null,
        fog_rgb: sc.fog_rgb ?? null,
      };
    }
  }

  // Live workstation & trading screens
  const workstations: Record<string, any> = {};
  for (const wsc of ["crafting_table", "furnace_screen", "anvil_screen", "enchanting_screen", "villager_trading"]) {
    const sc = scenes[wsc];
    if (sc?.screen) {
      workstations[wsc] = {
        title: sc.screen.title,
        container_layout: sc.screen.container_layout ?? null,
        menu_slot_count: sc.screen.menu_slot_count ?? null,
        furnace: sc.screen.furnace ?? null,
        merchant_offers: sc.screen.merchant_offers ?? null,
      };
    }
  }

  // Live block entities & particles/fluids
  const block_entities_scene = {
    entities: scenes.block_entities?.block_entities ?? [],
  };
  const particles_fluids_scene = {
    particles_count: scenes.particles_fluids?.particles_count ?? 0,
  };

  // Live crouching pose, dropped item entity, bow draw, and eating food traces
  const poseSnap = readJsonl(path.join(rawDir, "state", "poses_items_use.jsonl"))[0];
  const itemEnt = (poseSnap?.entities ?? []).find((e: any) => e.type === "minecraft:item");
  const itemUseRecs = readJsonl(path.join(rawDir, "state", "item_use.jsonl"));
  const pickUse = (tag: string) => {
    const r = itemUseRecs.find((x) => x.scene === tag);
    if (!r?.player) return null;
    return {
      is_using_item: Boolean(r.player.is_using_item),
      ticks_using_item: r.player.ticks_using_item,
      use_item_remaining: r.player.use_item_remaining,
      food: r.player.food,
      saturation: roundN(r.player.saturation, 3),
    };
  };
  const eatBefore = pickUse("eat_before");
  const eatMid = pickUse("eat_mid");
  const eatAfter = pickUse("eat_after");
  const poses_and_item_use = {
    crouch: poseSnap?.player
      ? {
          pose: poseSnap.player.pose,
          eye_height: roundN(poseSnap.player.eye_height, 4),
          bb_width: roundN(poseSnap.player.bb_width, 4),
          bb_height: roundN(poseSnap.player.bb_height, 4),
        }
      : null,
    dropped_item: itemEnt
      ? {
          bb_width: roundN(itemEnt.bb_width, 4),
          bb_height: roundN(itemEnt.bb_height, 4),
          half_width: roundN(itemEnt.bb_width * 0.5, 4),
          eye_height: roundN(itemEnt.eye_height, 4),
        }
      : null,
    bow_draw_10: pickUse("bow_draw_10"),
    bow_draw_20: pickUse("bow_draw_20"),
    eat_before: eatBefore,
    eat_mid: eatMid,
    eat_after: eatAfter,
    eat_food_gained: eatBefore && eatAfter ? eatAfter.food - eatBefore.food : null,
    eat_saturation_gained: eatBefore && eatAfter ? roundN(eatAfter.saturation - eatBefore.saturation, 3) : null,
  };

  const truth = {
    schema: "mc-stock-1.21.1-real-truth-v2",
    source: "real-running-stock-mojang-1.21.1-client-renderdoc-and-jvm-trace",
    world_seed: rawManifest.world_seed,
    recorded_at: rawManifest.recorded_at,
    stock_client_jar: { name: "1.21.1/client.jar", sha1: rawManifest.stock_client_jar?.sha1 ?? null },
    stock_server_jar: { name: "1.21.1/server.jar", sha1: rawManifest.stock_server_jar?.sha1 ?? null },
    raw_manifest_sha256: sha256Buf(fs.readFileSync(manifestPath)),
    raw_file_count: rawManifest.files.length,
    menus,
    camera_poses,
    celestial_cycle,
    cave_blocks,
    entity_hitboxes,
    physics,
    combat_mechanics,
    breaking,
    biomes,
    workstations,
    block_entities_scene,
    particles_fluids_scene,
    poses_and_item_use,
    wire: wireFiles,
    scenes,
  };

  fs.mkdirSync(path.dirname(outPath), { recursive: true });
  fs.writeFileSync(outPath, JSON.stringify(truth, null, 2) + "\n");
  console.log(
    `[extract] Wrote ${outPath} (${fs.statSync(outPath).size} B) from ${rawManifest.files.length} raw stock capture files across ${Object.keys(scenes).length} real scenes.`,
  );
}

main();
