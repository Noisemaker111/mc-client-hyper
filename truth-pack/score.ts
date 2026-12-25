#!/usr/bin/env bun
/**
 * Hyper MC Client Truth Pack Scorer
 *
 * Replays our pure-Blood client (`--truth-probe`) offline against real Mojang 1.21.1
 * `client.jar` + multi-scene recorded real Stock 1.21.1 Protocol 767 wire + real Mojang 1.21.1
 * Java client ground truth (`stock_1_21_1_client.json`), and prints:
 *   Hyper MC client: N of M recorded features match
 *
 * Zero C-line counts (enforced by door's ratchet.mjs), zero thumbnail colour stats,
 * zero toy thresholds. Builders cannot edit this file or truth-pack/* (cryptographically locked by `door`).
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
      if (ent.isDirectory()) walk(full);
      else if (/\.(?:blood|c|h|wgsl|lock)$/.test(ent.name)) {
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

function buildClientBinary(pkgDir: string): { exe: string; cleanup: () => void } {
  // Always compile into a fresh temp path — never trust an unchecked binary cache that builders could swap.
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-tp-bin-"));
  const ext = process.platform === "win32" ? ".exe" : "";
  const tmpOut = path.join(tmpDir, `mc-client${ext}`).replace(/\\/g, "/");
  const cmd = process.platform === "win32"
    ? ["compute", "--here", "--", "blood", "build", "voxel_client.main", "-o", tmpOut]
    : ["blood", "build", "voxel_client.main", "-o", tmpOut];
  const r = spawnSync(cmd[0], cmd.slice(1), {
    cwd: pkgDir,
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

function runProbeOnce(exe: string, wireB64Path: string, jarPath: string): { probe: Record<string, any> | null; rc: number; err: string } {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-tp-"));
  const outJson = path.join(tmpDir, "probe.json");
  const wirePath = path.join(tmpDir, "play.wire");
  fs.writeFileSync(wirePath, Buffer.from(fs.readFileSync(wireB64Path, "utf8").trim(), "base64"));
  let probe: Record<string, any> | null = null;
  let rc = 1;
  let err = "";
  try {
    const r = spawnSync(exe, ["--truth-probe", outJson, "--assets", jarPath, "--wire", wirePath], {
      cwd: ROOT,
      encoding: "utf8",
      timeout: 30_000,
      maxBuffer: 16 * 1024 * 1024,
      windowsHide: true,
    });
    rc = r.status ?? 1;
    err = (r.stderr || r.stdout || "").trim();
    if (fs.existsSync(outJson)) probe = JSON.parse(fs.readFileSync(outJson, "utf8"));
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
  return { probe, rc, err };
}

function scoreBinary(exe: string, stock: any, wireB64Path: string, jarPath: string): { matched: number; total: number; families: Record<string, { matched: number; total: number }>; features: FeatureResult[] } {
  const { probe, rc, err: probeErr } = runProbeOnce(exe, wireB64Path, jarPath);
  const stockOw = JSON.parse(fs.readFileSync(path.join(REC_DIR, "stock_1_21_1_overworld_normal.json"), "utf8"));
  const stockNe = JSON.parse(fs.readFileSync(path.join(REC_DIR, "stock_1_21_1_nether_end.json"), "utf8"));
  const { probe: probeOw } = runProbeOnce(exe, path.join(REC_DIR, "stock_1_21_1_overworld_normal.wire.b64"), jarPath);
  const { probe: probeNe } = runProbeOnce(exe, path.join(REC_DIR, "stock_1_21_1_nether_end.wire.b64"), jarPath);

  const features: FeatureResult[] = [];
  const add = (family: string, id: string, pass: boolean, detail: string) => features.push({ id: `${family}.${id}`, family, pass, detail });

  // 1. MENUS & LOCALIZATION (25 features: en_us count + 14 real menu translations + 10 real ascii.png glyph widths)
  const pm = probe?.menus;
  add("menus", "lang_en_us_exact_count", Boolean(pm && pm.lang_count === stock.assets.lang_en_us_count),
    pm ? `blood=${pm.lang_count} vs stock=${stock.assets.lang_en_us_count}` : `probe failed (rc=${rc}: ${probeErr.slice(0, 80)})`);
  for (const [k, exp] of Object.entries<string>(stock.menus.translations)) {
    const got = pm?.translations?.[k];
    add("menus", `lang.${k.replace(/\./g, "_")}`, got === exp, `blood=${JSON.stringify(got)} vs stock=${JSON.stringify(exp)}`);
  }
  for (const [sample, expW] of Object.entries<number>(stock.menus.text_widths)) {
    const gotW = pm?.text_widths?.[sample];
    const slug = sample.toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_|_$/g, "");
    add("menus", `font_width.${slug}`, approxEq(gotW, expW, 1.0), `blood=${gotW} vs stock=${expW}`);
  }

  // 2. OVERWORLD DAYLIGHT, WIRE CHUNKS & LIGHTMAP (22 features: 6 wire + 16 exact LightTexture levels)
  const pw = probe?.wire_replay;
  const sw = stock.wire_replay;
  add("overworld", "wire.chunks_decoded_exact", Boolean(pw && pw.chunks_decoded === sw.chunks_decoded), `blood=${pw?.chunks_decoded} vs stock=${sw.chunks_decoded}`);
  add("overworld", "wire.sections_decoded_exact", Boolean(pw && pw.sections_decoded === sw.sections_decoded), `blood=${pw?.sections_decoded} vs stock=${sw.sections_decoded}`);
  add("overworld", "wire.solid_blocks_exact", Boolean(pw && pw.solid_blocks === sw.solid_blocks), `blood=${pw?.solid_blocks} vs stock=${sw.solid_blocks}`);
  add("overworld", "wire.sky_light_sections_exact", Boolean(pw && pw.sky_light_sections === sw.sky_light_sections), `blood=${pw?.sky_light_sections} vs stock=${sw.sky_light_sections}`);
  add("overworld", "wire.day_time_exact", Boolean(pw && pw.time_of_day_min === sw.time_of_day_min), `blood=${pw?.time_of_day_min} vs stock=${sw.time_of_day_min}`);
  add("overworld", "mesher.chunk_0_0_indexed_triangles", Boolean(probe?.mesher && probe.mesher.opaque_verts > 0 && probe.mesher.opaque_inds * 4 === probe.mesher.opaque_verts * 6),
    `verts=${probe?.mesher?.opaque_verts} inds=${probe?.mesher?.opaque_inds}`);
  const plc: number[] = probe?.mesher?.light_curve_16 ?? [];
  const slc: number[] = stock.lightmap.light_curve_16;
  for (let lv = 0; lv < 16; lv++) {
    add("overworld", `lightmap.level_${lv}`, approxEq(plc[lv], slc[lv], 1), `blood=${plc[lv]} vs stock=${slc[lv]}`);
  }

  // 3. NIGHT & CELESTIAL CYCLE (15 features: wire midnight + 8 celestial angles + 4 moon phases + night stars + night sky darken)
  add("night", "wire.midnight_time_exact", Boolean(pw && pw.time_of_day_max === sw.time_of_day_max), `blood=${pw?.time_of_day_max} vs stock=${sw.time_of_day_max}`);
  const scByTick = new Map<number, any>((probe?.night?.sky_cycles ?? []).map((s: any) => [s.tick, s]));
  for (const [tickStr, expAngle] of Object.entries<number>(stock.night.celestial_angles)) {
    const t = Number(tickStr);
    const sc = scByTick.get(t);
    const gotFrac = sc ? (((sc.sun_angle_rad / (2 * Math.PI)) % 1) + 1) % 1 : null;
    add("night", `celestial_angle.tick_${t}`, approxEq(gotFrac, expAngle, 0.03), `blood=${gotFrac?.toFixed(4)} vs stock=${expAngle.toFixed(4)}`);
  }
  const pMoons: number[] = probe?.night?.moon_phases_days ?? [];
  const sMoons: number[] = stock.night.moon_phases_days;
  for (let i = 0; i < sMoons.length; i++) {
    add("night", `moon_phase.day_${i}`, pMoons[i] === sMoons[i], `blood=${pMoons[i]} vs stock=${sMoons[i]}`);
  }
  const midSc = scByTick.get(18000);
  const noonSc = scByTick.get(6000);
  add("night", "stars_visible_at_midnight", Boolean(midSc && noonSc && midSc.star_brightness > 0.3 && noonSc.star_brightness < 0.05),
    `midnight=${midSc?.star_brightness} noon=${noonSc?.star_brightness}`);
  add("night", "sky_light_darkens_at_midnight", Boolean(midSc && noonSc && midSc.sky_light_scale < noonSc.sky_light_scale * 0.4),
    `midnight=${midSc?.sky_light_scale} noon=${noonSc?.sky_light_scale}`);

  // 4. WEATHER (17 features: 3 wire weather events + 12 biome precip rules + rain/thunder darkening)
  add("weather", "wire.weather_events_exact", Boolean(pw && pw.weather_events === sw.weather_events && sw.weather_events > 0), `blood=${pw?.weather_events} vs stock=${sw.weather_events}`);
  add("weather", "wire.rain_level_exact", Boolean(pw && approxEq(pw.rain_level_max, sw.rain_level_max, 0.01)), `blood=${pw?.rain_level_max} vs stock=${sw.rain_level_max}`);
  add("weather", "wire.thunder_level_exact", Boolean(pw && approxEq(pw.thunder_level_max, sw.thunder_level_max, 0.01)), `blood=${pw?.thunder_level_max} vs stock=${sw.thunder_level_max}`);
  for (const [bname, expP] of Object.entries<number>(stock.weather.biome_precip)) {
    const gotP = probe?.weather?.biome_precip?.[bname];
    add("weather", `biome_precip.${bname}`, gotP === expP, `blood=${gotP} vs stock=${expP}`);
  }
  add("weather", "rain_darkens_noon_sky", Boolean(noonSc && probe?.weather && probe.weather.rain_noon_sky_scale < noonSc.sky_light_scale),
    `rain_noon=${probe?.weather?.rain_noon_sky_scale} clear_noon=${noonSc?.sky_light_scale}`);
  add("weather", "thunder_darkens_atmosphere", Boolean(probe?.weather && probe.weather.thunder_sky_r < 0.4 && probe.weather.thunder_fog_r < 0.4),
    `sky_r=${probe?.weather?.thunder_sky_r} fog_r=${probe?.weather?.thunder_fog_r}`);

  // 5. CAVES & BLOCK LIGHT/OCCLUSION (49 features: negative-Y sections + 16 blocks x [state_id, light_emission, occlude])
  add("caves", "wire.negative_y_sections_exact", Boolean(pw && pw.neg_y_sections === sw.neg_y_sections && sw.neg_y_sections > 0),
    `blood=${pw?.neg_y_sections} vs stock=${sw.neg_y_sections}`);
  for (const [bname, sb] of Object.entries<any>(stock.caves_blocks)) {
    const pb = probe?.caves_blocks?.[bname];
    add("caves", `block_state_id.${bname}`, Boolean(pb && pb.state_id === sb.state_id), `blood=${pb?.state_id} vs stock=${sb.state_id}`);
    add("caves", `light_emission.${bname}`, Boolean(pb && pb.light_emission === sb.light_emission), `blood=${pb?.light_emission} vs stock=${sb.light_emission}`);
    add("caves", `light_opacity.${bname}`, Boolean(pb && pb.light_opacity === sb.light_opacity), `blood=${pb?.light_opacity} vs stock=${sb.light_opacity}`);
    add("caves", `can_occlude.${bname}`, Boolean(pb && pb.opaque_occluder === sb.can_occlude), `blood=${pb?.opaque_occluder} vs stock=${sb.can_occlude}`);
    add("caves", `blocks_motion.${bname}`, Boolean(pb && pb.solid_collider === sb.blocks_motion), `blood=${pb?.solid_collider} vs stock=${sb.blocks_motion}`);
  }

  // 6. INVENTORY & CONTAINERS (8 features: wire /give items + 5 vanilla container panel sizes + hotbar populated)
  add("inventory", "wire.given_items_populated", Boolean(pw && pw.inv_non_empty_slots >= 5 && pw.inv_total_items >= 114),
    `slots=${pw?.inv_non_empty_slots} items=${pw?.inv_total_items} (expected >=5 slots, >=114 items from 5 /give)`);
  const hotbar: number[][] = probe?.containers?.hotbar_slots ?? [];
  const hotbarFilled = hotbar.filter((s) => Array.isArray(s) && s[0] > 0 && s[1] > 0).length;
  add("inventory", "hotbar.synced_from_wire", hotbarFilled >= 5, `filled_hotbar_slots=${hotbarFilled} (expected >=5)`);
  add("inventory", "wire.food_exact", Boolean(pw && pw.food === sw.food), `blood=${pw?.food} vs stock=${sw.food}`);
  for (const [ck, expSz] of Object.entries<number[]>(stock.containers)) {
    if (ck === "give_items") continue;
    const gotSz = probe?.containers?.[ck];
    add("inventory", `container_size.${ck}`, approxVec(gotSz, expSz, 0.01), `blood=${JSON.stringify(gotSz)} vs stock=${JSON.stringify(expSz)}`);
  }
  const giveItems: number[][] = stock.containers.give_items ?? [];
  for (let i = 0; i < giveItems.length; i++) {
    const [expId, expCnt] = giveItems[i];
    const got = hotbar[i];
    add("inventory", `hotbar_slot_${i}.item_id_exact`, Boolean(Array.isArray(got) && got[0] === expId), `blood=${got?.[0]} vs stock=${expId}`);
    add("inventory", `hotbar_slot_${i}.stack_count_exact`, Boolean(Array.isArray(got) && got[1] === expCnt), `blood=${got?.[1]} vs stock=${expCnt}`);
  }

  // 7. COMBAT, ENTITIES & PHYSICS (37 features: wire entities/health/xp + 12 hitboxes + 8 physics + 7 raycast + 6 xp + armor + 2 bow + 3 pkt lens)
  const pc = probe?.combat;
  const sc = stock.combat;
  add("combat", "wire.entities_decoded_exact", Boolean(pw && pw.entities_decoded === sw.entities_decoded && pw.live_entities >= sw.entities_decoded),
    `blood=${pw?.entities_decoded}/${pw?.live_entities} vs stock=${sw.entities_decoded}`);
  add("combat", "wire.damage_health_exact", Boolean(pw && approxEq(pw.health_min, sw.health_min, 0.01)),
    `blood=${pw?.health_min} vs stock=${sw.health_min}`);
  add("combat", "wire.xp_level_exact", Boolean(pw && pw.xp_level_max === sw.xp_level_max),
    `blood=${pw?.xp_level_max} vs stock=${sw.xp_level_max}`);
  for (const [ename, expDim] of Object.entries<number[]>(sc.hitboxes)) {
    const gotDim = pc?.hitboxes?.[ename];
    add("combat", `hitbox.${ename}`, approxVec(gotDim, expDim, 0.02), `blood=${JSON.stringify(gotDim)} vs stock=${JSON.stringify(expDim)}`);
  }
  add("combat", "physics.walk_10_ticks", approxEq(pc?.physics?.walk_dz, sc.physics.walk_dz, 0.15), `blood=${pc?.physics?.walk_dz} vs stock=${sc.physics.walk_dz}`);
  add("combat", "physics.sprint_10_ticks", approxEq(pc?.physics?.sprint_dz, sc.physics.sprint_dz, 0.15), `blood=${pc?.physics?.sprint_dz} vs stock=${sc.physics.sprint_dz}`);
  add("combat", "physics.gravity_fall_10_ticks", approxEq(pc?.physics?.fall_dy, sc.physics.fall_dy, 0.20), `blood=${pc?.physics?.fall_dy} vs stock=${sc.physics.fall_dy}`);
  add("combat", "physics.swim_up_10_ticks", Boolean(pc?.physics?.swim_detected && approxEq(pc?.physics?.swim_up_dy, sc.physics.swim_up_dy, 0.15)),
    `blood=${pc?.physics?.swim_up_dy} vs stock=${sc.physics.swim_up_dy}`);
  add("combat", "physics.swim_fwd_10_ticks", approxEq(pc?.physics?.swim_dz, sc.physics.swim_dz, 0.15), `blood=${pc?.physics?.swim_dz} vs stock=${sc.physics.swim_dz}`);
  add("combat", "physics.fall_damage_3", approxEq(pc?.physics?.fall_dmg_3, sc.physics.fall_dmg_3, 0.01), `blood=${pc?.physics?.fall_dmg_3} vs stock=${sc.physics.fall_dmg_3}`);
  add("combat", "physics.fall_damage_10", approxEq(pc?.physics?.fall_dmg_10, sc.physics.fall_dmg_10, 0.01), `blood=${pc?.physics?.fall_dmg_10} vs stock=${sc.physics.fall_dmg_10}`);
  add("combat", "physics.fall_damage_23", approxEq(pc?.physics?.fall_dmg_23, sc.physics.fall_dmg_23, 0.01), `blood=${pc?.physics?.fall_dmg_23} vs stock=${sc.physics.fall_dmg_23}`);
  const faceNames = ["down", "up", "east", "west", "south", "north"];
  for (let i = 0; i < 6; i++) {
    const gotF = pc?.raycast?.faces_d_u_e_w_s_n?.[i];
    const expF = sc.raycast.faces_d_u_e_w_s_n[i];
    add("combat", `raycast.face_${faceNames[i]}`, gotF === expF, `blood=${gotF} vs stock=${expF}`);
  }
  add("combat", "raycast.entity_aabb_hit", Boolean(pc?.raycast?.entity_hit_ok === true), `hit=${pc?.raycast?.entity_hit_ok}`);
  const xpLevels = [0, 5, 15, 16, 30, 31];
  for (let i = 0; i < xpLevels.length; i++) {
    add("combat", `xp_needed.level_${xpLevels[i]}`, pc?.xp_curve?.[i] === sc.xp_curve[i], `blood=${pc?.xp_curve?.[i]} vs stock=${sc.xp_curve[i]}`);
  }
  add("combat", "armor_damage_reduction", approxEq(pc?.armor_dmg_10_20_8, sc.armor_dmg_10_20_8, 0.01), `blood=${pc?.armor_dmg_10_20_8} vs stock=${sc.armor_dmg_10_20_8}`);
  add("combat", "bow_draw_power_full", approxEq(pc?.bow_power_20, sc.bow_power_20, 0.01), `blood=${pc?.bow_power_20} vs stock=${sc.bow_power_20}`);
  add("combat", "bow_draw_power_half", approxEq(pc?.bow_power_10, sc.bow_power_10, 0.01), `blood=${pc?.bow_power_10} vs stock=${sc.bow_power_10}`);
  add("combat", "c2s_packet.attack_len", pc?.pkt_lens?.attack === sc.pkt_lens.attack, `blood=${pc?.pkt_lens?.attack} vs stock=${sc.pkt_lens.attack}`);
  add("combat", "c2s_packet.respawn_len", pc?.pkt_lens?.respawn === sc.pkt_lens.respawn, `blood=${pc?.pkt_lens?.respawn} vs stock=${sc.pkt_lens.respawn}`);
  add("combat", "c2s_packet.client_info_len", pc?.pkt_lens?.client_info === sc.pkt_lens.client_info, `blood=${pc?.pkt_lens?.client_info} vs stock=${sc.pkt_lens.client_info}`);

  // 8. BUILDING & BLOCK UPDATES (11 features: 2 wire block updates + 8 dig-ticks + block-pos pack roundtrip)
  add("building", "wire.block_updates_exact", Boolean(pw && pw.block_updates === sw.block_updates && sw.block_updates > 0), `blood=${pw?.block_updates} vs stock=${sw.block_updates}`);
  add("building", "wire.section_block_updates_exact", Boolean(pw && pw.section_block_updates === sw.section_block_updates && sw.section_block_updates > 0),
    `blood=${pw?.section_block_updates} vs stock=${sw.section_block_updates}`);
  for (const [dk, expT] of Object.entries<number>(stock.building.dig_ticks)) {
    const gotT = probe?.building?.dig_ticks?.[dk];
    add("building", `dig_ticks.${dk}`, gotT === expT, `blood=${gotT} vs stock=${expT}`);
  }
  add("building", "block_pos_pack_roundtrip", approxVec(probe?.building?.pack_pos_roundtrip, stock.building.pack_pos_roundtrip, 0),
    `blood=${JSON.stringify(probe?.building?.pack_pos_roundtrip)} vs stock=${JSON.stringify(stock.building.pack_pos_roundtrip)}`);

  // 9. OTHER DIMENSIONS (11 features: 2 wire respawns + 3 dims x [min_section_y, has_skylight, has_clouds])
  add("dimensions", "wire.respawns_exact", Boolean(pw && pw.respawns === sw.respawns && sw.respawns >= 2), `blood=${pw?.respawns} vs stock=${sw.respawns}`);
  const expLastDimId = sw.last_dim === "minecraft:the_end" ? 2 : sw.last_dim === "minecraft:the_nether" ? 1 : 0;
  add("dimensions", "wire.final_dimension_exact", Boolean(pw && pw.last_dim_id === expLastDimId), `blood=${pw?.last_dim_id} vs stock=${sw.last_dim} (${expLastDimId})`);
  for (const [dname, sd] of Object.entries<any>(stock.dimensions)) {
    const pd = probe?.dimensions?.[dname];
    add("dimensions", `${dname}.min_section_y`, Boolean(pd && pd.min_section_y === sd.min_section_y), `blood=${pd?.min_section_y} vs stock=${sd.min_section_y}`);
    add("dimensions", `${dname}.has_skylight`, Boolean(pd && pd.has_skylight === sd.has_skylight), `blood=${pd?.has_skylight} vs stock=${sd.has_skylight}`);
    add("dimensions", `${dname}.has_clouds`, Boolean(pd && pd.has_clouds === sd.has_clouds), `blood=${pd?.has_clouds} vs stock=${sd.has_clouds}`);
  }

  // 10. CAMERA, ASSETS & GPU INPUTS (35 features: 4 exact jar asset counts + 12 texture flags + 6 poses x 2 [fwd, right] + 7 WGSL shaders)
  const pa = probe?.assets;
  const sa = stock.assets;
  add("camera_gpu", "assets.blocks_registered_exact", Boolean(pa && pa.blockstates_parsed === sa.blocks_registered), `blood=${pa?.blockstates_parsed} vs stock=${sa.blocks_registered}`);
  add("camera_gpu", "assets.block_models_exact", Boolean(pa && pa.models_parsed === sa.block_model_files), `blood=${pa?.models_parsed} vs stock_jar=${sa.block_model_files}`);
  add("camera_gpu", "assets.block_textures_exact", Boolean(pa && pa.jar_tiles_loaded === sa.block_texture_files), `blood=${pa?.jar_tiles_loaded} vs stock_jar=${sa.block_texture_files}`);
  add("camera_gpu", "assets.animated_tiles_exact", Boolean(pa && pa.animated_tiles === sa.animated_texture_files), `blood=${pa?.animated_tiles} vs stock_jar=${sa.animated_texture_files}`);
  add("camera_gpu", "assets.entity_sheets_exact", Boolean(pa && pa.entity_sheets_loaded === sa.entity_texture_files), `blood=${pa?.entity_sheets_loaded} vs stock_jar=${sa.entity_texture_files}`);

  // 11. REAL NORMAL OVERWORLD TERRAIN SCENE (8 features: chunks, sections, neg-Y, solid blocks, skylight, opaque/cutout/translucent mesher)
  const owW = probeOw?.wire_replay;
  const sowW = stockOw.wire_replay;
  add("overworld_normal", "wire.chunks_decoded_exact", Boolean(owW && owW.chunks_decoded === sowW.chunks_decoded && sowW.chunks_decoded > 0), `blood=${owW?.chunks_decoded} vs stock=${sowW.chunks_decoded}`);
  add("overworld_normal", "wire.sections_decoded_exact", Boolean(owW && owW.sections_decoded === sowW.sections_decoded), `blood=${owW?.sections_decoded} vs stock=${sowW.sections_decoded}`);
  add("overworld_normal", "wire.neg_y_sections_exact", Boolean(owW && owW.neg_y_sections === sowW.neg_y_sections), `blood=${owW?.neg_y_sections} vs stock=${sowW.neg_y_sections}`);
  add("overworld_normal", "wire.solid_blocks_exact", Boolean(owW && owW.solid_blocks === sowW.solid_blocks && sowW.solid_blocks > 0), `blood=${owW?.solid_blocks} vs stock=${sowW.solid_blocks}`);
  add("overworld_normal", "wire.sky_light_sections_exact", Boolean(owW && owW.sky_light_sections === sowW.sky_light_sections), `blood=${owW?.sky_light_sections} vs stock=${sowW.sky_light_sections}`);
  add("overworld_normal", "mesher.opaque_indexed_triangles", Boolean(probeOw?.mesher && probeOw.mesher.opaque_verts > 0 && probeOw.mesher.opaque_inds * 4 === probeOw.mesher.opaque_verts * 6),
    `verts=${probeOw?.mesher?.opaque_verts} inds=${probeOw?.mesher?.opaque_inds}`);
  add("overworld_normal", "mesher.cutout_foliage_geometry", Boolean(probeOw?.mesher && probeOw.mesher.cutout_verts > 0), `cutout_verts=${probeOw?.mesher?.cutout_verts}`);
  add("overworld_normal", "mesher.translucent_water_geometry", Boolean(probeOw?.mesher && probeOw.mesher.translucent_verts > 0), `translucent_verts=${probeOw?.mesher?.translucent_verts}`);

  // 12. REAL NETHER & END DIMENSION SCENES (7 features: respawns, final dim, chunks, sections, solid blocks, mobs, geometry)
  const neW = probeNe?.wire_replay;
  const sneW = stockNe.wire_replay;
  add("nether_end_scenes", "wire.respawns_exact", Boolean(neW && neW.respawns === sneW.respawns && sneW.respawns >= 2), `blood=${neW?.respawns} vs stock=${sneW.respawns}`);
  add("nether_end_scenes", "wire.final_dim_end", Boolean(neW && neW.last_dim_id === 2), `blood=${neW?.last_dim_id} vs stock=${sneW.last_dim}`);
  add("nether_end_scenes", "wire.chunks_decoded_exact", Boolean(neW && neW.chunks_decoded === sneW.chunks_decoded && sneW.chunks_decoded > 0), `blood=${neW?.chunks_decoded} vs stock=${sneW.chunks_decoded}`);
  add("nether_end_scenes", "wire.sections_decoded_exact", Boolean(neW && neW.sections_decoded === sneW.sections_decoded), `blood=${neW?.sections_decoded} vs stock=${sneW.sections_decoded}`);
  add("nether_end_scenes", "wire.solid_blocks_exact", Boolean(neW && neW.solid_blocks === sneW.solid_blocks), `blood=${neW?.solid_blocks} vs stock=${sneW.solid_blocks}`);
  add("nether_end_scenes", "wire.nether_end_mobs_exact", Boolean(neW && neW.entities_decoded === sneW.entities_decoded && sneW.entities_decoded >= 3), `blood=${neW?.entities_decoded} vs stock=${sneW.entities_decoded}`);
  add("nether_end_scenes", "mesher.nether_end_geometry", Boolean(probeNe?.mesher && probeNe.mesher.opaque_verts > 0), `opaque_verts=${probeNe?.mesher?.opaque_verts}`);

  // 13. LIVE GPU FRAME RENDER TRACES ACROSS 9 REAL SCENES (38 features: Nether/End lightmap + 9 scenes x 4 real GPU draw/uniform checks)
  const gRender = probe?.gpu_render_scenes;
  const sRender = stock.gpu_render_scenes;
  add("gpu_render_scenes", "nether_lightmap_0_7_15", approxVec(gRender?.nether_light_0_7_15, sRender.nether_light_0_7_15, 1),
    `blood=${JSON.stringify(gRender?.nether_light_0_7_15)} vs stock=${JSON.stringify(sRender.nether_light_0_7_15)}`);
  add("gpu_render_scenes", "end_lightmap_0_7_15", approxVec(gRender?.end_light_0_7_15, sRender.end_light_0_7_15, 1),
    `blood=${JSON.stringify(gRender?.end_light_0_7_15)} vs stock=${JSON.stringify(sRender.end_light_0_7_15)}`);
  for (const sc of sRender.scenes) {
    const gotSc = gRender?.scenes?.[sc.id];
    for (const req of sc.requires) {
      add("gpu_render_scenes", `${sc.id}.${req}`, Boolean(gotSc?.[req] === true), `${req}=${gotSc?.[req]}`);
    }
  }
  for (const flag of ["has_real_end_sky", "has_real_survival_hud", "has_real_container_guis", "has_real_dragon_assets", "has_real_weather_textures", "has_real_particles", "has_real_moon", "has_real_sun", "has_real_clouds", "has_real_chest", "has_real_font", "has_real_destroy_stages"]) {
    add("camera_gpu", `assets.${flag}`, Boolean(pa?.[flag] === true), `${flag}=${pa?.[flag]}`);
  }
  for (const [pname, sp] of Object.entries<any>(stock.camera_poses)) {
    const pp = probe?.camera_poses?.[pname];
    add("camera_gpu", `camera.${pname}.forward`, Boolean(pp && approxEq(pp.fov_y_rad, sp.fov_y_rad, 0.002) && approxVec(pp.forward, sp.forward, 0.01)),
      `blood=${JSON.stringify(pp?.forward)} vs stock=${JSON.stringify(sp.forward)}`);
    add("camera_gpu", `camera.${pname}.right`, Boolean(pp && approxVec(pp.right, sp.right, 0.01)),
      `blood=${JSON.stringify(pp?.right)} vs stock=${JSON.stringify(sp.right)}`);
  }
  for (const sk of ["has_lightmap_wgsl", "has_end_sky_40", "has_end_tint", "has_weather_wgsl", "has_particle_wgsl", "has_hud_wgsl", "has_shadow_wgsl"]) {
    add("camera_gpu", `shader.${sk}`, Boolean(probe?.shaders?.[sk] === true), `${sk}=${probe?.shaders?.[sk]}`);
  }

  const matched = features.filter((f) => f.pass).length;
  const total = features.length;
  const families: Record<string, { matched: number; total: number }> = {};
  for (const f of features) {
    if (!families[f.family]) families[f.family] = { matched: 0, total: 0 };
    families[f.family].total++;
    if (f.pass) families[f.family].matched++;
  }
  return { matched, total, families, features };
}

function main() {
  const args = process.argv.slice(2);
  const flag = (n: string) => (args.includes(n) ? args[args.indexOf(n) + 1] : undefined);
  const jsonMode = args.includes("--json");
  const verbose = args.includes("--verbose");
  const baseRef = flag("--base");
  const explicitExe = flag("--probe-exe");
  const t0 = Date.now();

  const stock = JSON.parse(fs.readFileSync(path.join(REC_DIR, "stock_1_21_1_client.json"), "utf8"));
  const wireB64Path = path.join(REC_DIR, "stock_1_21_1_play.wire.b64");
  const jarPath = findClientJar();

  let curRes: ReturnType<typeof scoreBinary>;
  if (explicitExe) {
    curRes = scoreBinary(explicitExe, stock, wireB64Path, jarPath);
  } else {
    const built = buildClientBinary(CLIENT_PKG_DIR);
    try { curRes = scoreBinary(built.exe, stock, wireB64Path, jarPath); } finally { built.cleanup(); }
  }
  const elapsedMs = Date.now() - t0;

  if (jsonMode) {
    console.log(JSON.stringify({ client: "Hyper MC client", matched: curRes.matched, total: curRes.total, elapsed_ms: elapsedMs, families: curRes.families, features: curRes.features }));
    return;
  }

  let lost: FeatureResult[] = [];
  let baseSummary = "";
  if (baseRef && !explicitExe) {
    const hasBase = spawnSync("git", ["cat-file", "-e", `${baseRef}:blood-client/client/truth_probe.blood`], { cwd: ROOT, windowsHide: true }).status === 0;
    if (hasBase) {
      const baseWt = fs.mkdtempSync(path.join(os.tmpdir(), "mc-tp-base-"));
      const add = spawnSync("git", ["worktree", "add", "--detach", "-q", baseWt, baseRef], { cwd: ROOT, encoding: "utf8", windowsHide: true });
      if (add.status === 0) {
        try {
          const baseBuilt = buildClientBinary(path.join(baseWt, "blood-client"));
          try {
            const baseRes = scoreBinary(baseBuilt.exe, stock, wireB64Path, jarPath);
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

  const said = `Hyper MC client: ${curRes.matched} of ${curRes.total} recorded features match (${(elapsedMs / 1000).toFixed(2)}s)${baseSummary}`;
  console.log(lost.length ? `${said} (REFUSED: ${lost.length} feature(s) regressed)` : said);
  for (const [fam, st] of Object.entries(curRes.families)) {
    console.log(`  ${fam.padEnd(14)} ${st.matched}/${st.total}`);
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
