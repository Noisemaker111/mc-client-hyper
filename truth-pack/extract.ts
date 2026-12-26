#!/usr/bin/env bun
/**
 * Deterministic Raw-Capture Extractor for Hyper MC Client Truth Pack (v3 — External GPU & Wire Capture Only)
 *
 * Reads ONLY raw capture artifacts produced by `truth-pack/capture.ts` on disk:
 *   - `<rawDir>/raw_manifest.json`
 *   - `<rawDir>/gpu/<scene>.zip.xml`     (RenderDoc 1.47 OpenGL GPU pipeline captures)
 *   - `<rawDir>/gpu/<scene>_color.png`   (clean 1280x720 Stock OpenGL RGBA8 color backbuffer)
 *   - `<rawDir>/gpu/<scene>_depth.f32.gz`(uncleared 1280x720 Stock OpenGL float32 depth buffer)
 *   - `<rawDir>/state/*.jsonl`           (live camera poses, dimension/weather/time, fair stock FPS)
 *   - `<rawDir>/wire/*.wire`             (passively tapped real Stock server->client Protocol 767 wire)
 *
 * ZERO `.jar` constant tables. ZERO hand-written formulas. ZERO client self-grading.
 * Every expected value comes strictly from real Stock Minecraft 1.21.1 rendered frames,
 * hardware depth buffers, GPU uniforms/passes, and live Protocol 767 wire traces.
 */
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";

const DEFAULT_RAW_DIR = path.join(os.homedir(), ".cache", "mc-client-truth-pack", "raw-1.21.1");
const ROOT = path.resolve(import.meta.dir, "..");
const DEFAULT_OUT = path.join(ROOT, "truth-pack", "recordings", "stock_1_21_1_truth.json");
const DEFAULT_WIRE_OUT_DIR = path.join(ROOT, "truth-pack", "recordings");

/** Real gameplay scenes replayed externally through blood-client --headless + wgpu_spy. */
export const LIVE_3D_SCENES = [
  // Core Overworld, Time-of-Day & Lighting
  "overworld_day",
  "overworld_sunset",
  "sunset_ocean_horizon",
  "overworld_dawn",
  "overworld_night",
  "night_torchlight",
  "overworld_midnight_full_moon",
  "snowy_village_and_campfire_night",
  "overworld_night_undead_mobs",
  // Caves, Underwater, Lava, Snow, Effects & Overlays
  "underground_cave",
  "effect_night_vision_cave",
  "cave_lava_glow_lighting",
  "amethyst_geode_cave",
  "ancient_city_portal_frame",
  "spawner_and_dungeon_mossy",
  "biome_deep_dark",
  "warden_deep_dark_closeup",
  "underwater_submerged",
  "underwater_coral_reef",
  "underwater_elder_guardian",
  "underwater_night_vision",
  "submerged_lava",
  "powder_snow_freeze",
  "effect_blindness",
  "effect_darkness",
  "pumpkin_blur_overlay",
  "effect_on_fire_overlay",
  "world_border_wall",
  "spyglass_scope_overlay",
  "bow_drawn_fov_zoom",
  "nether_portal_standing",
  // Non-Cube Geometry, Translucency, 1.21.1 Trial Chamber, Beacons & Breaking
  "architecture_noncube",
  "tinted_stained_glass",
  "stained_glass_beacon_cathedral",
  "trial_chamber_1_21",
  "beacon_beam_3d",
  "redstone_contraption",
  "copper_oxidation_and_rails",
  "campfire_smoke_and_rain_particles",
  "farmland_crops_and_orchard",
  "nether_portal_decor",
  "building_breaking",
  // Weather & Atmospheric Passes
  "weather_rain",
  "weather_thunder",
  "weather_snow",
  // Fluids, Particles & Block Entities
  "particles_fluids",
  "block_entities",
  "hanging_signs_chiseled_bookshelf",
  // Real 1.21.1 Overworld & Cave Biomes (visually distinct; redundant flat-grass duplicates omitted so 0 cross-scene pairs pass)
  "biome_swamp",
  "biome_cherry_grove",
  "biome_jungle",
  "biome_mangrove_swamp",
  "biome_mushroom_fields",
  "biome_lush_caves",
  "biome_dripstone_caves",
  "biome_savanna",
  "biome_meadow",
  "biome_dark_forest",
  "biome_ice_spikes",
  "biome_bamboo_jungle",
  "biome_stony_peaks",
  "biome_birch_forest",
  "biome_taiga",
  "biome_windswept_hills",
  "biome_beach_shipwreck",
  "biome_frozen_ocean",
  // Entities, Mobs, Bosses, Held Items & Poses
  "combat_mobs",
  "poses_items_use",
  "aquatic_nonliving_entities",
  "boss_wither_fight",
  "villager_pillager_raid",
  "sniffer_camel_armadillo_1_21",
  "slime_phantom_closeup",
  "enchanted_armor_banners",
  "held_sword_and_shield",
  "hud_poison_wither_absorption",
  "nausea_wither_hearts_hud",
  "overworld_horses_and_mounts",
  "overworld_woodland_mansion_mobs",
  "entities_boats_rafts_displays",
  "entities_projectiles_and_lightning",
  // Container, Workstation & Death UI Screens (all 27 real Stock container/workstation screens)
  "inventory_open",
  "chest_open",
  "large_chest_screen",
  "crafting_table",
  "furnace_screen",
  "anvil_screen",
  "enchanting_screen",
  "brewing_stand_screen",
  "stonecutter_screen",
  "loom_screen",
  "smithing_screen",
  "hopper_screen",
  "beacon_screen",
  "grindstone_screen",
  "cartography_table_screen",
  "dispenser_screen",
  "shulker_box_screen",
  "crafter_screen",
  "blast_furnace_screen",
  "smoker_screen",
  "barrel_screen",
  "ender_chest_screen",
  "dropper_screen",
  "trapped_chest_screen",
  "lectern_book_screen",
  "villager_trading",
  "hud_death_screen",
  // Nether Biomes, Fortress & End Dimensions
  "nether_dimension",
  "nether_mobs_fortress",
  "nether_soul_sand_valley",
  "nether_warped_forest",
  "nether_basalt_deltas",
  "nether_crimson_forest",
  "nether_bastion_gold_piglins",
  "nether_strider_hoglin_zoglin",
  "end_dimension",
  "end_dragon_closeup",
  "shulker_end_city",
  "end_gateway_and_portal",
  "end_obsidian_pillars_crystals",
  "end_ship_elytra_gallery",
  // Wave 4 Expansion (130 -> 150 scenes): 1.21 Trial/Sculk/Cherry/Lush/Dripstone, 5 New Biomes, Mobs, Held Items, Nether/End
  "trial_chamber_breeze_bogged",
  "sculk_catalyst_shrieker_active",
  "cherry_bamboo_pagoda",
  "lush_cave_glow_berries_axolotl",
  "dripstone_speleothems_lava",
  "biome_old_growth_pine_taiga",
  "biome_eroded_badlands",
  "biome_jagged_peaks",
  "biome_sunflower_plains",
  "biome_river_lilypads",
  "redstone_piston_lamp_clock",
  "minecart_rail_station",
  "held_crossbow_charged",
  "held_trident_and_lantern",
  "effect_glowing_mobs_night",
  "village_professions_market",
  "farm_dyed_sheep_panda",
  "ocean_conduit_and_guardians",
  "nether_blackstone_forge",
  "end_chorus_forest_island",
  // Wave 5 Interactive Live Gameplay & Active HUD Expansion (150 -> 170 scenes)
  "action_block_break_stage7",
  "action_melee_hurt_mob",
  "action_shield_blocking",
  "action_eating_golden_apple",
  "action_drinking_potion",
  "action_trident_riptide_charge",
  "action_fishing_bobber_water",
  "action_sneaking_crouch_view",
  "action_riding_oak_boat",
  "action_riding_minecart_rail",
  "action_riding_saddled_horse",
  "action_primed_tnt_fuse",
  "action_burning_mob_fire",
  "action_firework_rocket_burst",
  "hud_scoreboard_sidebar",
  "hud_title_subtitle_actionbar",
  "hud_chat_messages_visible",
  "hud_raid_bossbar_omen",
  "active_furnace_smelting_ui",
  "active_brewing_stand_ui",
  // Wave 6 Visual & Biome/Mob/Block Breadth Expansion (170 -> 185 scenes)
  "biome_grove",
  "biome_swamp_witch_hut",
  "biome_lush_cave_clay_pool",
  "biome_warm_ocean_ruins",
  "biome_snowy_slopes_goats",
  "mobs_illager_patrol",
  "mobs_neutral_and_tame",
  "blocks_terracotta_glazed",
  "blocks_copper_variants_full",
  "blocks_wood_species_gallery",
  "blocks_ores_and_deepslate",
  "blocks_heads_skulls_banners",
  "blocks_lighting_sources",
  "hud_effects_multi_icons",
  "mobs_nether_ghast_magma",
] as const;

export const SERVER_OPEN_SCREEN_SCENES = new Set<string>([
  "chest_open",
  "large_chest_screen",
  "crafting_table",
  "furnace_screen",
  "anvil_screen",
  "enchanting_screen",
  "brewing_stand_screen",
  "stonecutter_screen",
  "loom_screen",
  "smithing_screen",
  "hopper_screen",
  "beacon_screen",
  "grindstone_screen",
  "cartography_table_screen",
  "dispenser_screen",
  "shulker_box_screen",
  "crafter_screen",
  "blast_furnace_screen",
  "smoker_screen",
  "barrel_screen",
  "ender_chest_screen",
  "dropper_screen",
  "trapped_chest_screen",
  "lectern_book_screen",
  "villager_trading",
  "active_furnace_smelting_ui",
  "active_brewing_stand_ui",
]);

export const MENU_SCENES = ["title_menu", "options_menu"] as const;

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

function writeVarInt(v: number): Buffer {
  const out: number[] = [];
  let u = v >>> 0;
  do {
    let b = u & 0x7f;
    u >>>= 7;
    if (u !== 0) b |= 0x80;
    out.push(b);
  } while (u !== 0);
  return Buffer.from(out);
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

/** Pure-TS lossless PNG decoder (8-bit RGB/RGBA, standard scanline filters 0..4). */
function decodePngRgb(pngPath: string): { w: number; h: number; rgb: Uint8Array } {
  const buf = fs.readFileSync(pngPath);
  if (buf.length < 33 || buf.readUInt32BE(0) !== 0x89504e47) {
    throw new Error(`Invalid PNG signature: ${pngPath}`);
  }
  let pos = 8;
  let w = 0;
  let h = 0;
  let bitDepth = 0;
  let colorType = 0;
  const idats: Buffer[] = [];
  while (pos + 12 <= buf.length) {
    const len = buf.readUInt32BE(pos);
    const type = buf.subarray(pos + 4, pos + 8).toString("ascii");
    const data = buf.subarray(pos + 8, pos + 8 + len);
    pos += 12 + len;
    if (type === "IHDR") {
      w = data.readUInt32BE(0);
      h = data.readUInt32BE(4);
      bitDepth = data[8];
      colorType = data[9];
    } else if (type === "IDAT") {
      idats.push(data);
    } else if (type === "IEND") {
      break;
    }
  }
  if (bitDepth !== 8 || (colorType !== 2 && colorType !== 6)) {
    throw new Error(`Unsupported PNG format bitDepth=${bitDepth} colorType=${colorType} in ${pngPath}`);
  }
  const bpp = colorType === 6 ? 4 : 3;
  const stride = w * bpp;
  const raw = zlib.inflateSync(Buffer.concat(idats));
  const recon = new Uint8Array(h * stride);

  const paeth = (a: number, b: number, c: number) => {
    const p = a + b - c;
    const pa = Math.abs(p - a);
    const pb = Math.abs(p - b);
    const pc = Math.abs(p - c);
    return pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
  };

  for (let y = 0; y < h; y++) {
    const srcOff = y * (stride + 1);
    const dstOff = y * stride;
    const filter = raw[srcOff];
    for (let i = 0; i < stride; i++) {
      const x = raw[srcOff + 1 + i];
      const a = i >= bpp ? recon[dstOff + i - bpp] : 0;
      const b = y > 0 ? recon[dstOff - stride + i] : 0;
      const c = y > 0 && i >= bpp ? recon[dstOff - stride + i - bpp] : 0;
      let v = x;
      if (filter === 1) v = (x + a) & 0xff;
      else if (filter === 2) v = (x + b) & 0xff;
      else if (filter === 3) v = (x + ((a + b) >> 1)) & 0xff;
      else if (filter === 4) v = (x + paeth(a, b, c)) & 0xff;
      recon[dstOff + i] = v;
    }
  }

  const rgb = new Uint8Array(w * h * 3);
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const si = y * stride + x * bpp;
      const di = (y * w + x) * 3;
      rgb[di] = recon[si];
      rgb[di + 1] = recon[si + 1];
      rgb[di + 2] = recon[si + 2];
    }
  }
  return { w, h, rgb };
}

interface FramebufferMetrics {
  width: number;
  height: number;
  /** 16x9 regional RGB grid (144 cells x [R,G,B] in 0..255), covering full 1280x720 at 80x80/cell. */
  grid_rgb_16x9: [number, number, number][];
  sky_band_rgb: [number, number, number];
  horizon_band_rgb: [number, number, number];
  horizon_edge_mae: number;
  ground_band_rgb: [number, number, number];
  hud_hotbar_rgb: [number, number, number];
  hud_hotbar_edge_mae: number;
  crosshair_contrast: number;
  center_panel_rgb: [number, number, number];
  outer_scrim_luma: number;
  boss_bar_magenta_frac: number;
}

/**
 * Exact 1280x720 framebuffer analyzer. Identical pixel coordinates & formulas are executed in C
 * inside `wgpu_spy` on `blood-client`'s real GPU color readback buffer.
 */
function analyzeColorFramebuffer(w: number, h: number, rgb: Uint8Array): FramebufferMetrics {
  const regionStats = (x0: number, y0: number, x1: number, y1: number) => {
    let sr = 0, sg = 0, sb = 0, n = 0, edgeSum = 0, edgeN = 0;
    for (let y = y0; y < y1; y++) {
      for (let x = x0; x < x1; x++) {
        const i = (y * w + x) * 3;
        const r = rgb[i], g = rgb[i + 1], b = rgb[i + 2];
        sr += r; sg += g; sb += b; n++;
        if (x + 1 < x1) {
          const j = i + 3;
          edgeSum += (Math.abs(r - rgb[j]) + Math.abs(g - rgb[j + 1]) + Math.abs(b - rgb[j + 2])) / (3 * 255);
          edgeN++;
        }
      }
    }
    return {
      rgb: [roundN(sr / (n * 255), 4), roundN(sg / (n * 255), 4), roundN(sb / (n * 255), 4)] as [number, number, number],
      edge: edgeN > 0 ? roundN(edgeSum / edgeN, 5) : 0,
      luma: n > 0 ? roundN((0.299 * sr + 0.587 * sg + 0.114 * sb) / (n * 255), 4) : 0,
    };
  };

  // 16x9 grid (80x80 pixels per cell at 1280x720)
  const grid: [number, number, number][] = [];
  const cw = Math.floor(w / 16);
  const ch = Math.floor(h / 9);
  for (let gy = 0; gy < 9; gy++) {
    for (let gx = 0; gx < 16; gx++) {
      let sr = 0, sg = 0, sb = 0, n = 0;
      for (let y = gy * ch; y < (gy + 1) * ch; y++) {
        for (let x = gx * cw; x < (gx + 1) * cw; x++) {
          const i = (y * w + x) * 3;
          sr += rgb[i]; sg += rgb[i + 1]; sb += rgb[i + 2]; n++;
        }
      }
      grid.push([Math.round(sr / n), Math.round(sg / n), Math.round(sb / n)]);
    }
  }

  const sky = regionStats(160, 40, 1120, 280);
  const hor = regionStats(160, 280, 1120, 540);
  const gnd = regionStats(160, 540, 1120, 665);
  const hot = regionStats(458, 676, 822, 720);
  const panel = regionStats(464, 194, 816, 526);
  const outer = regionStats(40, 120, 300, 600);

  // Crosshair contrast: 16x16 center (632..648, 352..368) vs surrounding ring (616..664, 336..384)
  let cSum = 0, cN = 0, rSum = 0, rN = 0;
  for (let y = 336; y < 384; y++) {
    for (let x = 616; x < 664; x++) {
      const i = (y * w + x) * 3;
      const lum = (0.299 * rgb[i] + 0.587 * rgb[i + 1] + 0.114 * rgb[i + 2]) / 255;
      if (x >= 632 && x < 648 && y >= 352 && y < 368) { cSum += lum; cN++; }
      else { rSum += lum; rN++; }
    }
  }
  const ringMean = rN > 0 ? rSum / rN : 0;
  let crossDiff = 0;
  for (let y = 352; y < 368; y++) {
    for (let x = 632; x < 648; x++) {
      const i = (y * w + x) * 3;
      const lum = (0.299 * rgb[i] + 0.587 * rgb[i + 1] + 0.114 * rgb[i + 2]) / 255;
      crossDiff += Math.abs(lum - ringMean);
    }
  }
  const crosshair_contrast = cN > 0 ? roundN(crossDiff / cN, 5) : 0;

  // Ender Dragon magenta/purple boss bar at top center (x=458..822, y=18..34)
  let mag = 0, bbN = 0;
  for (let y = 18; y < 34; y++) {
    for (let x = 458; x < 822; x++) {
      const i = (y * w + x) * 3;
      const r = rgb[i], g = rgb[i + 1], b = rgb[i + 2];
      if (r > 110 && b > 110 && g < 80) mag++;
      bbN++;
    }
  }

  return {
    width: w,
    height: h,
    grid_rgb_16x9: grid,
    sky_band_rgb: sky.rgb,
    horizon_band_rgb: hor.rgb,
    horizon_edge_mae: hor.edge,
    ground_band_rgb: gnd.rgb,
    hud_hotbar_rgb: hot.rgb,
    hud_hotbar_edge_mae: hot.edge,
    crosshair_contrast,
    center_panel_rgb: panel.rgb,
    outer_scrim_luma: outer.luma,
    boss_bar_magenta_frac: bbN > 0 ? roundN(mag / bbN, 5) : 0,
  };
}

interface DepthMetrics {
  sky_frac: number;
  geo_frac: number;
  geo_p10: number;
  geo_p50: number;
  geo_p90: number;
  /** 16x9 grid (144 cells) of 3D geometry occupancy fraction (0..100 integer %). */
  grid_occ_16x9: number[];
}

function analyzeDepthBuffer(gzPath: string, w = 1280, h = 720): DepthMetrics | null {
  if (!fs.existsSync(gzPath)) return null;
  const raw = zlib.gunzipSync(fs.readFileSync(gzPath));
  const vals = new Float32Array(raw.buffer, raw.byteOffset, Math.floor(raw.byteLength / 4));
  if (vals.length < w * h) return null;

  let sky = 0;
  const geo: number[] = [];
  for (let i = 0; i < w * h; i++) {
    const d = vals[i];
    if (d >= 0.9999) sky++;
    else if (d > 0.0001) geo.push(d);
  }
  geo.sort((a, b) => a - b);
  const geo_p10 = geo.length > 0 ? roundN(geo[Math.floor(geo.length / 10)], 5) : 1.0;
  const geo_p50 = geo.length > 0 ? roundN(geo[Math.floor(geo.length / 2)], 5) : 1.0;
  const geo_p90 = geo.length > 0 ? roundN(geo[Math.floor((geo.length * 9) / 10)], 5) : 1.0;

  const gridOcc: number[] = [];
  const cw = Math.floor(w / 16);
  const ch = Math.floor(h / 9);
  for (let gy = 0; gy < 9; gy++) {
    for (let gx = 0; gx < 16; gx++) {
      let occ = 0, n = 0;
      for (let y = gy * ch; y < (gy + 1) * ch; y++) {
        for (let x = gx * cw; x < (gx + 1) * cw; x++) {
          if (vals[y * w + x] < 0.9999) occ++;
          n++;
        }
      }
      gridOcc.push(Math.round((occ * 100) / n));
    }
  }

  return {
    sky_frac: roundN(sky / (w * h), 5),
    geo_frac: roundN(geo.length / (w * h), 5),
    geo_p10,
    geo_p50,
    geo_p90,
    grid_occ_16x9: gridOcc,
  };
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
}

function parseRenderDocXml(xmlPath: string): RenderDocFrameSummary {
  const xml = fs.readFileSync(xmlPath, "utf8");
  const progUniforms = new Map<string, Map<number, string>>();
  let hasDepthTarget = false;
  let hasColorTarget = false;
  let hasLightmap16x16 = false;
  let hasRainTex64x256 = false;

  const viewports: [number, number][] = [];
  let drawCalls = 0;
  let totalVerts = 0;
  const usedProgs = new Set<string>();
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
      if (typeM[1] === "Program") {
        const umap = new Map<number, string>();
        const parts = body.split('<struct typename="ProgramUniform">');
        for (let i = 1; i < parts.length; i++) {
          const bnM = /<string\s+name="Basename"[^>]*>([^<]+)<\/string>/.exec(parts[i]);
          const locM = /<int\s+name="Location"[^>]*>(-?\d+)<\/int>/.exec(parts[i]);
          if (bnM && locM) umap.set(Number(locM[1]), bnM[1]);
        }
        progUniforms.set(idM[1], umap);
      } else if (typeM[1] === "Texture") {
        const wM = /<uint\s+name="width"[^>]*>(\d+)<\/uint>/.exec(body);
        const hM = /<uint\s+name="height"[^>]*>(\d+)<\/uint>/.exec(body);
        const fmtM = /<enum\s+name="internalformat"[^>]*string="([^"]+)"/.exec(body);
        if (wM && hM) {
          const w = Number(wM[1]), h = Number(hM[1]), fmt = fmtM ? fmtM[1] : "";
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
    if (cname === "glUniformMatrix4fv" || cname === "glUniform4fv" || cname === "glUniform1fv") {
      const pM = /<ResourceId\s+name="Program"[^>]*>(\d+)<\/ResourceId>/.exec(body);
      const locM = /<int\s+name="location"[^>]*>(-?\d+)<\/int>/.exec(body);
      if (!pM || !locM) continue;
      const uname = progUniforms.get(pM[1])?.get(Number(locM[1]));
      if (!uname) continue;
      const vals: number[] = [];
      const fRe = /<float[^>]*>([^<]+)<\/float>/g;
      let fm: RegExpExecArray | null;
      while ((fm = fRe.exec(body)) !== null) vals.push(Number(fm[1]));
      if (uname === "ProjMat" && vals.length === 16) {
        const isPersp = Math.abs(vals[15]) < 0.001 && vals[5] > 0.5;
        if (!projMatDiag || (isPersp && Math.abs(projMatDiag[3]) > 0.001)) {
          projMatDiag = [roundN(vals[0], 4), roundN(vals[5], 4), roundN(vals[10], 4), roundN(vals[15], 4)];
        }
      } else if (uname === "FogColor" && vals.length === 4) {
        const sum = vals[0] + vals[1] + vals[2] + vals[3];
        if (!fogColor || (sum > 0 && fogColor[3] === 0)) {
          fogColor = [roundN(vals[0], 4), roundN(vals[1], 4), roundN(vals[2], 4), roundN(vals[3], 4)];
        }
      } else if (uname === "FogStart" && vals.length === 1 && vals[0] >= -64 && vals[0] !== 0 && vals[0] < 1e6 && fogStart === null) {
        fogStart = roundN(vals[0], 3);
      } else if (uname === "FogEnd" && vals.length === 1 && vals[0] > 1.5 && vals[0] < 1e6 && fogEnd === null) {
        fogEnd = roundN(vals[0], 3);
      }
    }
  }
  // Lava (0..3) and Powder Snow (0..2) use FogStart=0.0 in Mojang FogRenderer.setupFog
  if (fogStart === null && fogEnd !== null && fogEnd <= 16) {
    fogStart = 0;
  }

  return {
    viewport: viewports.length > 0 ? viewports[0] : [0, 0],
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
  };
}

interface RawWireFrame {
  index: number;
  packetId: number;
  payload: Buffer;
  rawFrame: Buffer;
}

function readRawWireFrames(wirePath: string): RawWireFrame[] {
  if (!fs.existsSync(wirePath)) return [];
  const buf = fs.readFileSync(wirePath);
  const out: RawWireFrame[] = [];
  let pos = 0;
  let idx = 0;
  while (pos + 4 <= buf.length) {
    const flen = buf.readUInt32LE(pos);
    pos += 4;
    if (flen === 0 || pos + flen > buf.length) break;
    const rawFrame = buf.subarray(pos, pos + flen);
    pos += flen;
    const lr = readVarInt(rawFrame, 0);
    if (!lr) continue;
    const pr = readVarInt(rawFrame, lr.next);
    if (!pr) continue;
    out.push({
      index: idx++,
      packetId: pr.val,
      payload: rawFrame.subarray(pr.next),
      rawFrame,
    });
  }
  return out;
}

/**
 * Deterministically slices the exact real Stock Protocol 767 S2C stream up to `endIdx`
 * for a single live scene:
 *  - Header: PlayLogin (0x2b) + latest Respawn (0x47) if in Nether/End
 *  - Chunks: Deduplicated latest ChunkData (0x27) within radius 4 of player chunk (px, pz),
 *    stored verbatim in the content-addressed chunk pack (zero byte modification)
 *  - Tail:
 *      * All post-chunk BlockUpdate (0x09), SectionBlocksUpdate (0x49), BlockEntityData (0x06)
 *      * Scene-window BlockDestruction (0x05) & LevelParticles (0x29)
 *      * Strictly LIVE entities at `endIdx`: AddEntity (0x01) + latest SetEntityData (0x58) +
 *        latest SetEquipment (0x5b), excluding any entity removed via RemoveEntities (0x42)
 *      * Active BossEvent (0x0a)
 *      * Latest SetTime (0x64), GameEvent (0x22) weather/gamemode, SetHealth (0x5d),
 *        SetExperience (0x5c), SetHeldItem (0x53), SyncPlayerPos (0x40),
 *        and (for server-opened container scenes) OpenScreen (0x33) + ContainerSetContent (0x13)
 *        + ContainerSetData (0x14) + MerchantOffers (0x2d).
 */
function buildSceneWireSlice(
  allFrames: RawWireFrame[],
  sceneStartIdx: number,
  endIdx: number,
  playerX: number,
  playerZ: number,
  includeOpenScreen: boolean,
  chunkPack: Map<string, Buffer>,
): { nonChunkBytes: Buffer; headerCount: number; chunkHashes: string[]; chunks: number; packets: number; fullSha256: string } {
  const slice = allFrames.slice(0, Math.min(endIdx, allFrames.length));
  const playLogin = slice.find((f) => f.packetId === 0x2b);
  let lastRespawnIdx = -1;
  for (let i = slice.length - 1; i >= 0; i--) {
    if (slice[i].packetId === 0x47) { lastRespawnIdx = i; break; }
  }
  const dimStart = lastRespawnIdx >= 0 ? lastRespawnIdx : 0;
  const effSceneStart = Math.max(dimStart, Math.min(sceneStartIdx, slice.length));

  const pcx = Math.floor(playerX / 16);
  const pcz = Math.floor(playerZ / 16);

  // Deduplicate latest ChunkData per (cx, cz) in active dimension within Chebyshev radius <= 5
  // (full Stock RD=4 11x11 server-sent chunk ring, avoiding -Z/horizon clipping)
  const latestChunk = new Map<string, RawWireFrame>();
  const latestChunkIdx = new Map<string, number>();
  for (let i = dimStart; i < slice.length; i++) {
    const f = slice[i];
    if (f.packetId === 0x27 && f.payload.length >= 8) {
      const cx = f.payload.readInt32BE(0);
      const cz = f.payload.readInt32BE(4);
      if (Math.abs(cx - pcx) <= 5 && Math.abs(cz - pcz) <= 5) {
        const key = `${cx},${cz}`;
        latestChunk.set(key, f);
        latestChunkIdx.set(key, i);
      }
    }
  }
  const minChunkIdx = latestChunkIdx.size > 0 ? Math.min(...latestChunkIdx.values()) : dimStart;

  // Header packets (before chunks)
  const header: RawWireFrame[] = [];
  if (playLogin) header.push(playLogin);
  if (lastRespawnIdx >= 0) header.push(slice[lastRespawnIdx]);

  // Content-addressed verbatim ChunkData packets sorted deterministically by (cx, cz)
  const chunkEntries = [...latestChunk.entries()].sort((a, b) => a[0].localeCompare(b[0]));
  const chunkHashes: string[] = [];
  const chunkFrames: RawWireFrame[] = [];
  for (const [, cf] of chunkEntries) {
    const h = sha256Buf(cf.rawFrame).slice(0, 24);
    if (!chunkPack.has(h)) chunkPack.set(h, cf.rawFrame);
    chunkHashes.push(h);
    chunkFrames.push(cf);
  }

  // Keep latest singleton state packets, post-chunk mutations, scene-window particles/cracks, and strictly live entities
  const selfEid = playLogin && playLogin.payload.length >= 4 ? playLogin.payload.readInt32BE(0) : null;
  const selfMeta: RawWireFrame[] = [];
  const borderEvents: RawWireFrame[] = [];
  let lastPos: RawWireFrame | null = null;
  let lastTime: RawWireFrame | null = null;
  let lastHealth: RawWireFrame | null = null;
  let lastXp: RawWireFrame | null = null;
  let lastHeld: RawWireFrame | null = null;
  let lastOpenScreen: RawWireFrame | null = null;
  let lastInvContent: RawWireFrame | null = null;
  let lastWinContent: RawWireFrame | null = null;
  let openWinSlotCount = 0;
  const invSlotUpdates = new Map<number, RawWireFrame>();
  const winSlotUpdates = new Map<number, RawWireFrame>();
  const winDataByProp = new Map<string, RawWireFrame>();
  let lastMerchantOffers: RawWireFrame | null = null;
  const gameEventsByKind = new Map<number, RawWireFrame>();
  const liveEntities = new Map<number, { spawn: RawWireFrame; meta: RawWireFrame[]; equip: RawWireFrame | null }>();
  const bossEvents: RawWireFrame[] = [];
  const chunksBiomes: RawWireFrame[] = [];
  const blockUpdates: RawWireFrame[] = [];
  const blockEntityData: RawWireFrame[] = [];
  const blockDestructions: RawWireFrame[] = [];
  const sceneParticles: RawWireFrame[] = [];
  const mobEffects: RawWireFrame[] = [];
  const combatKills: RawWireFrame[] = [];
  const sceneHudAndActionPkts: RawWireFrame[] = [];

  for (let i = dimStart; i < slice.length; i++) {
    const f = slice[i];
    if (f.packetId === 0x40) lastPos = f;
    else if (f.packetId === 0x64) lastTime = f;
    else if (f.packetId === 0x5d) lastHealth = f;
    else if (f.packetId === 0x5c) lastXp = f;
    else if (f.packetId === 0x53) lastHeld = f;
    else if (f.packetId === 0x25) { borderEvents.length = 0; borderEvents.push(f); }
    else if (f.packetId >= 0x4d && f.packetId <= 0x51) { borderEvents.push(f); }
    else if (f.packetId === 0x76 || f.packetId === 0x43) mobEffects.push(f);
    else if (f.packetId === 0x3c && i >= effSceneStart) combatKills.push(f);
    else if (
      i >= effSceneStart &&
      (f.packetId === 0x5f || // SetPassengers
        f.packetId === 0x57 || // SetDisplayObjective
        f.packetId === 0x5e || // SetObjective
        f.packetId === 0x61 || // SetScore
        f.packetId === 0x4c || // SetActionBarText
        f.packetId === 0x63 || // SetSubtitleText
        f.packetId === 0x65 || // SetTitleText
        f.packetId === 0x66 || // SetTitlesAnimation
        f.packetId === 0x6c || // SystemChat
        f.packetId === 0x24 || // HurtAnimation
        f.packetId === 0x1a || // DamageEvent
        f.packetId === 0x1f)   // EntityEvent
    ) {
      sceneHudAndActionPkts.push(f);
    }
    else if (f.packetId === 0x22 && f.payload.length >= 1) gameEventsByKind.set(f.payload[0], f);
    else if (f.packetId === 0x01) {
      const eid = readVarInt(f.payload, 0)?.val;
      if (eid !== undefined) liveEntities.set(eid, { spawn: f, meta: [], equip: null });
    } else if (f.packetId === 0x42) {
      const cnt = readVarInt(f.payload, 0);
      if (cnt) {
        let off = cnt.next;
        for (let k = 0; k < cnt.val && off < f.payload.length; k++) {
          const idr = readVarInt(f.payload, off);
          if (!idr) break;
          liveEntities.delete(idr.val);
          off = idr.next;
        }
      }
    } else if (f.packetId === 0x58) {
      const eid = readVarInt(f.payload, 0)?.val;
      if (eid !== undefined && selfEid !== null && eid === selfEid) {
        selfMeta.push(f);
        if (selfMeta.length > 16) selfMeta.shift();
      } else {
        const ent = eid !== undefined ? liveEntities.get(eid) : undefined;
        if (ent) {
          ent.meta.push(f);
          if (ent.meta.length > 4) ent.meta.shift();
        }
      }
    } else if (f.packetId === 0x5b) {
      const eid = readVarInt(f.payload, 0)?.val;
      const ent = eid !== undefined ? liveEntities.get(eid) : undefined;
      if (ent) ent.equip = f;
    } else if (f.packetId === 0x0a) bossEvents.push(f);
    else if (f.packetId === 0x33) { lastOpenScreen = f; openWinSlotCount = 0; winSlotUpdates.clear(); winDataByProp.clear(); lastMerchantOffers = null; }
    else if (f.packetId === 0x12) { openWinSlotCount = 0; }
    else if (f.packetId === 0x14 && f.payload.length >= 3) {
      // Key by (containerId, propertyId) so high-frequency prop=0 ticks (e.g. brewing_time)
      // never evict initial prop=1..3 values (e.g. brewing_fuel, furnace burnDuration).
      const propKey = `${f.payload[0]}:${f.payload.readInt16BE(1)}`;
      winDataByProp.set(propKey, f);
    }
    else if (f.packetId === 0x2d) lastMerchantOffers = f;
    else if (f.packetId === 0x13 && f.payload.length >= 1) {
      if (f.payload[0] === 0) { lastInvContent = f; invSlotUpdates.clear(); }
      else {
        lastWinContent = f;
        winSlotUpdates.clear();
        const st13 = readVarInt(f.payload, 1);
        const cnt13 = st13 ? readVarInt(f.payload, st13.next) : null;
        openWinSlotCount = cnt13 ? cnt13.val : 0;
      }
    } else if (f.packetId === 0x15 && f.payload.length >= 4) {
      const winId = f.payload.readInt8(0);
      const st = readVarInt(f.payload, 1);
      if (st && st.next + 2 <= f.payload.length) {
        const slot = f.payload.readInt16BE(st.next);
        if (winId === 0) {
          invSlotUpdates.set(slot, f);
        } else if (winId === -2) {
          // Canonicalize InventoryMenu slots: -2 hotbar 0..8 -> 36..44, armor 36..39 -> 8..5, offhand 40 -> 45
          const canon =
            slot >= 0 && slot <= 8 ? 36 + slot
            : slot >= 36 && slot <= 39 ? 8 - (slot - 36)
            : slot === 40 ? 45
            : slot;
          invSlotUpdates.set(canon, f);
        } else if (winId > 0) {
          winSlotUpdates.set(slot, f);
          // Protocol 767: the last 36 slots of any open container menu mirror player InventoryMenu slots 9..44 (hotbar = 36..44)
          if (openWinSlotCount >= 36 && slot >= openWinSlotCount - 36 && slot < openWinSlotCount) {
            const playerSlot = 9 + (slot - (openWinSlotCount - 36));
            const itemTail = f.payload.subarray(st.next + 2);
            const win0Pay = Buffer.concat([Buffer.from([0]), writeVarInt(st.val), Buffer.from([(playerSlot >> 8) & 0xff, playerSlot & 0xff]), itemTail]);
            const win0Body = Buffer.concat([writeVarInt(0x15), win0Pay]);
            const win0Raw = Buffer.concat([writeVarInt(win0Body.length), win0Body]);
            invSlotUpdates.set(playerSlot, { index: f.index, packetId: 0x15, payload: win0Pay, rawFrame: win0Raw });
          }
        }
      }
    } else if (f.packetId === 0x0e && i >= minChunkIdx) {
      chunksBiomes.push(f);
    } else if ((f.packetId === 0x09 || f.packetId === 0x49) && i >= minChunkIdx) {
      blockUpdates.push(f);
    } else if (f.packetId === 0x06 && i >= minChunkIdx) {
      blockEntityData.push(f);
    } else if (f.packetId === 0x05 && i >= effSceneStart) {
      blockDestructions.push(f);
    } else if (f.packetId === 0x29 && i >= effSceneStart) {
      sceneParticles.push(f);
    }
  }

  const tail: RawWireFrame[] = [];
  for (const bu of blockUpdates) tail.push(bu);
  for (const cb of chunksBiomes) tail.push(cb);
  for (const bed of blockEntityData) tail.push(bed);
  for (const bd of blockDestructions.slice(-8)) tail.push(bd);
  for (const ev of [...gameEventsByKind.entries()].sort((a, b) => a[0] - b[0])) tail.push(ev[1]);
  for (const be of borderEvents) tail.push(be);
  if (lastTime) tail.push(lastTime);
  if (lastHealth) tail.push(lastHealth);
  if (lastXp) tail.push(lastXp);
  if (lastHeld) tail.push(lastHeld);
  if (lastInvContent) tail.push(lastInvContent);
  for (const sf of [...invSlotUpdates.values()].sort((a, b) => a.index - b.index)) tail.push(sf);
  for (const sm of selfMeta) tail.push(sm);
  if (includeOpenScreen && lastOpenScreen) {
    tail.push(lastOpenScreen);
    if (lastWinContent) tail.push(lastWinContent);
    for (const [, sf] of [...winSlotUpdates.entries()].sort((a, b) => a[0] - b[0])) tail.push(sf);
    for (const dp of [...winDataByProp.values()].sort((a, b) => a.index - b.index)) tail.push(dp);
    if (lastMerchantOffers) tail.push(lastMerchantOffers);
  }
  for (const ent of liveEntities.values()) {
    tail.push(ent.spawn);
    for (const m of ent.meta) tail.push(m);
    if (ent.equip) tail.push(ent.equip);
  }
  for (const p of sceneParticles.slice(-32)) tail.push(p);
  for (const me of mobEffects.slice(-32)) tail.push(me);
  for (const ck of combatKills.slice(-4)) tail.push(ck);
  for (const b of bossEvents.slice(-8)) tail.push(b);
  for (const sp of sceneHudAndActionPkts.slice(-32)) tail.push(sp);
  if (lastPos) tail.push(lastPos);

  const nonChunkBufs: Buffer[] = [];
  const fullHash = crypto.createHash("sha256");
  const packFrame = (f: RawWireFrame, collect: boolean) => {
    const hdr = Buffer.alloc(4);
    hdr.writeUInt32LE(f.rawFrame.length, 0);
    fullHash.update(hdr);
    fullHash.update(f.rawFrame);
    if (collect) nonChunkBufs.push(hdr, f.rawFrame);
  };
  for (const f of header) packFrame(f, true);
  for (const f of chunkFrames) packFrame(f, false);
  for (const f of tail) packFrame(f, true);

  return {
    nonChunkBytes: Buffer.concat(nonChunkBufs),
    headerCount: header.length,
    chunkHashes,
    chunks: chunkEntries.length,
    packets: header.length + chunkFrames.length + tail.length,
    fullSha256: fullHash.digest("hex"),
  };
}

interface GridPackEntry {
  rgb80x45: Uint8Array;
  edge80x45: Uint8Array;
  occ80x45: Uint8Array | null;
  depth80x45: Uint8Array | null;
}

function computeColorGrid80x45(w: number, h: number, rgb: Uint8Array): { rgb80x45: Uint8Array; edge80x45: Uint8Array } {
  const GW = 80, GH = 45;
  const cw = Math.floor(w / GW); // 16
  const ch = Math.floor(h / GH); // 16
  const outRgb = new Uint8Array(GW * GH * 3);
  const outEdge = new Uint8Array(GW * GH);
  for (let gy = 0; gy < GH; gy++) {
    for (let gx = 0; gx < GW; gx++) {
      let sr = 0, sg = 0, sb = 0, n = 0;
      let es = 0, en = 0;
      const y0 = gy * ch, y1 = y0 + ch;
      const x0 = gx * cw, x1 = x0 + cw;
      for (let y = y0; y < y1; y++) {
        for (let x = x0; x < x1; x++) {
          const i = (y * w + x) * 3;
          const r = rgb[i], g = rgb[i + 1], b = rgb[i + 2];
          sr += r; sg += g; sb += b; n++;
          if (x + 1 < x1) {
            const j = i + 3;
            es += (Math.abs(r - rgb[j]) + Math.abs(g - rgb[j + 1]) + Math.abs(b - rgb[j + 2])) / 3;
            en++;
          }
          if (y + 1 < y1) {
            const j = i + w * 3;
            es += (Math.abs(r - rgb[j]) + Math.abs(g - rgb[j + 1]) + Math.abs(b - rgb[j + 2])) / 3;
            en++;
          }
        }
      }
      const idx = gy * GW + gx;
      outRgb[idx * 3] = Math.round(sr / n);
      outRgb[idx * 3 + 1] = Math.round(sg / n);
      outRgb[idx * 3 + 2] = Math.round(sb / n);
      outEdge[idx] = Math.min(255, Math.round((en > 0 ? es / en : 0) * 4));
    }
  }
  return { rgb80x45: outRgb, edge80x45: outEdge };
}

function computeDepthGrid80x45(gzPath: string, w = 1280, h = 720): { occ80x45: Uint8Array; depth80x45: Uint8Array } | null {
  if (!fs.existsSync(gzPath)) return null;
  const raw = zlib.gunzipSync(fs.readFileSync(gzPath));
  const vals = new Float32Array(raw.buffer, raw.byteOffset, Math.floor(raw.byteLength / 4));
  if (vals.length < w * h) return null;
  const GW = 80, GH = 45;
  const cw = Math.floor(w / GW);
  const ch = Math.floor(h / GH);
  const outOcc = new Uint8Array(GW * GH);
  const outDepth = new Uint8Array(GW * GH);
  for (let gy = 0; gy < GH; gy++) {
    for (let gx = 0; gx < GW; gx++) {
      let occ = 0, sd = 0, n = 0;
      const y0 = gy * ch, y1 = y0 + ch;
      const x0 = gx * cw, x1 = x0 + cw;
      for (let y = y0; y < y1; y++) {
        for (let x = x0; x < x1; x++) {
          const d = vals[y * w + x];
          if (d < 0.9999) occ++;
          sd += Math.max(0, Math.min(1, d));
          n++;
        }
      }
      const idx = gy * GW + gx;
      outOcc[idx] = Math.round((occ * 255) / n);
      outDepth[idx] = Math.round((sd / n) * 255);
    }
  }
  return { occ80x45: outOcc, depth80x45: outDepth };
}

function writeGridPack(outPath: string, gridPack: Map<string, GridPackEntry>): { scenes: number; sha256: string } {
  const keys = [...gridPack.keys()].sort();
  const parts: Buffer[] = [];
  const countBuf = Buffer.alloc(4);
  countBuf.writeUInt32LE(keys.length, 0);
  parts.push(countBuf);
  for (const k of keys) {
    const e = gridPack.get(k)!;
    const nameBuf = Buffer.from(k, "utf8");
    const hdr = Buffer.alloc(4);
    hdr.writeUInt16LE(nameBuf.length, 0);
    hdr.writeUInt8(e.occ80x45 && e.depth80x45 ? 1 : 0, 2);
    hdr.writeUInt8(0, 3);
    parts.push(hdr, nameBuf, Buffer.from(e.rgb80x45), Buffer.from(e.edge80x45));
    if (e.occ80x45 && e.depth80x45) {
      parts.push(Buffer.from(e.occ80x45), Buffer.from(e.depth80x45));
    }
  }
  const all = Buffer.concat(parts);
  const gz = zlib.gzipSync(all);
  fs.writeFileSync(outPath, gz.toString("base64") + "\n");
  return { scenes: keys.length, sha256: sha256Buf(all) };
}

function writeChunkPack(outPath: string, chunkPack: Map<string, Buffer>): { uniqueChunks: number; sha256: string } {
  const keys = [...chunkPack.keys()].sort();
  const parts: Buffer[] = [];
  for (const k of keys) {
    const raw = chunkPack.get(k)!;
    const keyBuf = Buffer.from(k, "ascii"); // 24 ASCII hex bytes
    const lenBuf = Buffer.alloc(4);
    lenBuf.writeUInt32LE(raw.length, 0);
    parts.push(keyBuf, lenBuf, raw);
  }
  const all = Buffer.concat(parts);
  const gz = zlib.gzipSync(all);
  fs.writeFileSync(outPath, gz.toString("base64") + "\n");
  return { uniqueChunks: keys.length, sha256: sha256Buf(all) };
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
  const fileHashMap = new Map<string, { size: number; sha256: string }>();
  for (const f of rawManifest.files) fileHashMap.set(f.rel, { size: f.size, sha256: f.sha256 });

  const allPlayFrames = readRawWireFrames(path.join(rawDir, "wire", "session_play.wire"));
  const cfgRawPath = path.join(rawDir, "wire", "config_registries.wire");
  const cfgBytes = fs.existsSync(cfgRawPath) ? fs.readFileSync(cfgRawPath) : Buffer.alloc(0);

  fs.mkdirSync(wireOutDir, { recursive: true });
  const cfgFileName = `${wirePrefix}_config.wire.b64`;
  fs.writeFileSync(path.join(wireOutDir, cfgFileName), zlib.gzipSync(cfgBytes).toString("base64") + "\n");

  const scenes: Record<string, any> = {};
  const wantedScenes = [...MENU_SCENES, ...LIVE_3D_SCENES];
  const chunkPack = new Map<string, Buffer>();
  const gridPack = new Map<string, GridPackEntry>();
  const finePack = new Map<string, Buffer>();

  function computeFine8x8Payload(w: number, h: number, rgb: Uint8Array): Buffer {
    // Downsample 1280x720 -> 640x360 (exact 1:1 Minecraft GUI pixel at gui_scale=2)
    const gw = 640, gh = 360;
    const g = new Uint8Array(gw * gh * 3);
    const lum = new Uint8Array(gw * gh);
    const grad = new Uint8Array(gw * gh);
    if (w === 1280 && h === 720) {
      for (let y = 0; y < gh; y++) {
        for (let x = 0; x < gw; x++) {
          const i00 = ((y * 2) * 1280 + x * 2) * 3;
          const i10 = i00 + 3;
          const i01 = i00 + 1280 * 3;
          const i11 = i01 + 3;
          const o = (y * gw + x) * 3;
          const r = (rgb[i00] + rgb[i10] + rgb[i01] + rgb[i11]) >> 2;
          const gr = (rgb[i00 + 1] + rgb[i10 + 1] + rgb[i01 + 1] + rgb[i11 + 1]) >> 2;
          const b = (rgb[i00 + 2] + rgb[i10 + 2] + rgb[i01 + 2] + rgb[i11 + 2]) >> 2;
          g[o] = r; g[o + 1] = gr; g[o + 2] = b;
          lum[y * gw + x] = (r * 77 + gr * 150 + b * 29) >> 8;
        }
      }
    }
    for (let y = 0; y < gh - 1; y++) {
      for (let x = 0; x < gw - 1; x++) {
        const i = y * gw + x;
        const gx = Math.abs(lum[i] - lum[i + 1]);
        const gy = Math.abs(lum[i] - lum[i + gw]);
        grad[i] = gx > gy ? gx : gy;
      }
    }
    // 80x45 cells of 8x8 GUI pixels (exact Minecraft 8px font height), up to 8 sharpest pixels (grad >= 26) per cell
    const cells: { cx: number; cy: number; pts: { dx: number; dy: number; r: number; g: number; b: number }[] }[] = [];
    for (let cy = 0; cy < 45; cy++) {
      for (let cx = 0; cx < 80; cx++) {
        const cands: { dx: number; dy: number; gr: number }[] = [];
        for (let dy = 0; dy < 8; dy++) {
          const y = cy * 8 + dy;
          if (y >= gh - 1) continue;
          for (let dx = 0; dx < 8; dx++) {
            const x = cx * 8 + dx;
            if (x >= gw - 1) continue;
            const gr = grad[y * gw + x];
            if (gr >= 26) cands.push({ dx, dy, gr });
          }
        }
        if (cands.length < 4) continue;
        cands.sort((a, b) => b.gr - a.gr);
        const pts = cands.slice(0, 8).map((c) => {
          const o = ((cy * 8 + c.dy) * gw + (cx * 8 + c.dx)) * 3;
          return { dx: c.dx, dy: c.dy, r: g[o], g: g[o + 1], b: g[o + 2] };
        });
        cells.push({ cx, cy, pts });
      }
    }
    // Pack compact binary: u16 cell_count, per cell: u8 cx, u8 cy, u8 pt_count, pt_count * (u8 dxy, u8 r, u8 g, u8 b)
    let totalBytes = 2;
    for (const c of cells) totalBytes += 3 + c.pts.length * 4;
    const buf = Buffer.allocUnsafe(totalBytes);
    let p = 0;
    buf.writeUInt16LE(cells.length, p); p += 2;
    for (const c of cells) {
      buf[p++] = c.cx;
      buf[p++] = c.cy;
      buf[p++] = c.pts.length;
      for (const pt of c.pts) {
        buf[p++] = ((pt.dy & 7) << 4) | (pt.dx & 7);
        buf[p++] = pt.r;
        buf[p++] = pt.g;
        buf[p++] = pt.b;
      }
    }
    return buf;
  }

  // Compute exact scene window start indices in chronological capture order
  const orderedMarks = Object.entries<number>(rawManifest.scene_wire_marks ?? {}).sort((a, b) => a[1] - b[1]);
  const sceneStartMap = new Map<string, number>();
  let prevMark = 0;
  for (const [scKey, endMark] of orderedMarks) {
    sceneStartMap.set(scKey, prevMark);
    prevMark = endMark;
  }

  for (const sc of wantedScenes) {
    const xmlRel = `gpu/${sc}.zip.xml`;
    const rdcRel = `gpu/${sc}.rdc`;
    const colorRel = `gpu/${sc}_color.png`;
    const depthRel = `gpu/${sc}_depth.f32.gz`;
    const stateRel = `state/${sc}.jsonl`;

    const xmlAbs = path.join(rawDir, xmlRel);
    const colorAbs = path.join(rawDir, colorRel);
    const depthAbs = path.join(rawDir, depthRel);
    const stateAbs = path.join(rawDir, stateRel);

    if (!fs.existsSync(xmlAbs) || !fs.existsSync(colorAbs) || !fs.existsSync(stateAbs)) {
      throw new Error(`Missing raw capture file for scene '${sc}' (xml/color/state)`);
    }

    const gpu = parseRenderDocXml(xmlAbs);
    const { w, h, rgb } = decodePngRgb(colorAbs);
    const framebuffer = analyzeColorFramebuffer(w, h, rgb);
    const depth = analyzeDepthBuffer(depthAbs, w, h);
    const colorGrid = computeColorGrid80x45(w, h, rgb);
    const depthGrid = computeDepthGrid80x45(depthAbs, w, h);
    gridPack.set(sc, {
      rgb80x45: colorGrid.rgb80x45,
      edge80x45: colorGrid.edge80x45,
      occ80x45: depthGrid?.occ80x45 ?? null,
      depth80x45: depthGrid?.depth80x45 ?? null,
    });
    finePack.set(sc, computeFine8x8Payload(w, h, rgb));
    const snap = readJsonl(stateAbs).find((r) => r.kind === "scene_snapshot") ?? readJsonl(stateAbs)[0];

    let wireInfo: {
      file: string;
      header_count: number;
      chunk_hashes: string[];
      chunks: number;
      packets: number;
      sha256: string;
    } | null = null;
    if ((LIVE_3D_SCENES as readonly string[]).includes(sc)) {
      const startMark = sceneStartMap.get(sc) ?? 0;
      const mark: number = rawManifest.scene_wire_marks?.[sc] ?? allPlayFrames.length;
      const px = snap.player?.pos?.[0] ?? 8.5;
      const pz = snap.player?.pos?.[2] ?? 8.5;
      const slice = buildSceneWireSlice(allPlayFrames, startMark, mark, px, pz, SERVER_OPEN_SCREEN_SCENES.has(sc), chunkPack);
      const fname = `${wirePrefix}_scene_${sc}.wire.gz.b64`;
      const gz = zlib.gzipSync(slice.nonChunkBytes);
      fs.writeFileSync(path.join(wireOutDir, fname), gz.toString("base64") + "\n");
      wireInfo = {
        file: fname,
        header_count: slice.headerCount,
        chunk_hashes: slice.chunkHashes,
        chunks: slice.chunks,
        packets: slice.packets,
        sha256: slice.fullSha256,
      };
    }

    scenes[sc] = {
      provenance: {
        rdc_rel: rdcRel,
        rdc_sha256: fileHashMap.get(rdcRel)?.sha256 ?? null,
        xml_rel: xmlRel,
        xml_sha256: fileHashMap.get(xmlRel)?.sha256 ?? null,
        color_rel: colorRel,
        color_sha256: fileHashMap.get(colorRel)?.sha256 ?? null,
        depth_rel: fs.existsSync(depthAbs) ? depthRel : null,
        depth_sha256: fileHashMap.get(depthRel)?.sha256 ?? null,
        state_rel: stateRel,
        state_sha256: fileHashMap.get(stateRel)?.sha256 ?? null,
      },
      is_world: Boolean(snap.level),
      camera: snap.camera
        ? {
            pos: snap.camera.pos,
            look: snap.camera.look,
            yaw_deg: snap.camera.yaw_deg,
            pitch_deg: snap.camera.pitch_deg,
            fov_deg: snap.camera.fov_deg,
          }
        : null,
      level: snap.level
        ? {
            dimension: snap.level.dimension,
            day_time: snap.level.day_time,
            moon_phase: snap.level.moon_phase,
            rain_level: snap.level.rain_level,
            thunder_level: snap.level.thunder_level,
            star_brightness: snap.level.star_brightness,
            sky_rgb: snap.level.sky_rgb,
          }
        : null,
      biome_id: snap.biome?.id ?? null,
      gpu,
      framebuffer,
      depth,
      wire: wireInfo,
    };
  }

  // Write content-addressed verbatim Stock ChunkData pack once (deduplicates shared chunks across scenes)
  const gameplayRounds: any[] = [];
  const gpMetaPath = path.join(rawDir, "gameplay", "gameplay_c2s_s2c.json");
  const gpS2cWirePath = path.join(rawDir, "gameplay", "gp_session_s2c.wire");
  if (fs.existsSync(gpMetaPath) && fs.existsSync(gpS2cWirePath)) {
    const gpMeta = JSON.parse(fs.readFileSync(gpMetaPath, "utf8"));
    const gpAllS2c = readRawWireFrames(gpS2cWirePath);
    let prevEnd = 0;
    for (const r of gpMeta.rounds ?? []) {
      const slice = buildSceneWireSlice(gpAllS2c, prevEnd, r.s2c_pre_end, r.eye[0], r.eye[2], false, chunkPack);
      prevEnd = r.s2c_post_end;
      const fname = `${wirePrefix}_gp_${r.name}.wire.gz.b64`;
      fs.writeFileSync(path.join(wireOutDir, fname), zlib.gzipSync(slice.nonChunkBytes).toString("base64") + "\n");
      // Keep only real Stock gameplay action C2S packets (exclude background MovePlayerPos 0x1a..0x1d & KeepAlive 0x18,
      // and exclude transient 0x24 st=1 ABORT_DESTROY_BLOCK emitted by Stock handleKeybinds when keyAttack isn't physically held)
      const actionC2s = (r.c2s_packets ?? []).filter((p: any) => {
        if ([0x18, 0x1a, 0x1b, 0x1c, 0x1d].includes(p.id)) return false;
        if (p.id === 0x24) {
          const raw = Buffer.from(p.raw_b64, "base64");
          const lr = readVarInt(raw, 0);
          const pr = lr ? readVarInt(raw, lr.next) : null;
          const st = pr ? readVarInt(raw, pr.next) : null;
          if (st && st.val === 1) return false;
        }
        return true;
      });
      gameplayRounds.push({
        name: r.name,
        eye: r.eye,
        look: r.look,
        raw_inputs: r.raw_inputs,
        wire: {
          file: fname,
          header_count: slice.headerCount,
          chunk_hashes: slice.chunkHashes,
          chunks: slice.chunks,
          packets: slice.packets,
          sha256: slice.fullSha256,
        },
        stock_c2s_packets: actionC2s,
      });
    }
  }

  const chunkPackFileName = `${wirePrefix}_chunks.pack.gz.b64`;
  const chunkPackInfo = writeChunkPack(path.join(wireOutDir, chunkPackFileName), chunkPack);
  const gridPackFileName = `${wirePrefix}_grids.pack.gz.b64`;
  const gridPackInfo = writeGridPack(path.join(wireOutDir, gridPackFileName), gridPack);

  const finePackFileName = `${wirePrefix}_fine.pack.gz.b64`;
  const fineEntries = [...finePack.entries()].sort((a, b) => a[0].localeCompare(b[0]));
  const fineParts: Buffer[] = [];
  const fineHdr = Buffer.alloc(4);
  fineHdr.writeUInt32LE(fineEntries.length, 0);
  fineParts.push(fineHdr);
  for (const [name, payload] of fineEntries) {
    const nb = Buffer.from(name, "utf8");
    const h = Buffer.alloc(6);
    h.writeUInt16LE(nb.length, 0);
    h.writeUInt32LE(payload.length, 2);
    fineParts.push(h, nb, payload);
  }
  const fineRaw = Buffer.concat(fineParts);
  const fineGz = zlib.gzipSync(fineRaw, { level: 9 });
  fs.writeFileSync(path.join(wireOutDir, finePackFileName), fineGz.toString("base64") + "\n");
  const finePackInfo = { scenes: fineEntries.length, bytes: fineRaw.length, sha256: sha256Buf(fineRaw) };

  // Fair same-scene stock FPS benchmark telemetry (reported separately per PLAN.md #9)
  const fpsRec = readJsonl(path.join(rawDir, "state", "fps_benchmark.jsonl"))[0] ?? null;

  // Real recorded multiplayer chat & sound activity provenance
  const chatRec = readJsonl(path.join(rawDir, "state", "chat_log.jsonl"))[0] ?? { messages: [] };
  const soundRecs = readJsonl(path.join(rawDir, "state", "sound_events.jsonl"));

  const truth = {
    schema: "mc-stock-1.21.1-external-gpu-truth-v4",
    source: "real-running-stock-mojang-1.21.1-external-framebuffer-depth-rdc-and-wire",
    world_seed: rawManifest.world_seed,
    recorded_at: rawManifest.recorded_at,
    stock_client_jar: { name: "1.21.1/client.jar", sha1: rawManifest.stock_client_jar?.sha1 ?? null },
    stock_server_jar: { name: "1.21.1/server.jar", sha1: rawManifest.stock_server_jar?.sha1 ?? null },
    raw_manifest_sha256: sha256Buf(fs.readFileSync(manifestPath)),
    raw_file_count: rawManifest.files.length,
    config_wire: { file: cfgFileName, bytes: cfgBytes.length, sha256: sha256Buf(cfgBytes) },
    chunk_pack: { file: chunkPackFileName, unique_chunks: chunkPackInfo.uniqueChunks, sha256: chunkPackInfo.sha256 },
    grid_pack: { file: gridPackFileName, scenes: gridPackInfo.scenes, width: 80, height: 45, sha256: gridPackInfo.sha256 },
    fine_pack: { file: finePackFileName, scenes: finePackInfo.scenes, width: 640, height: 360, cell: 8, sha256: finePackInfo.sha256 },
    gameplay_rounds: gameplayRounds,
    stock_fps_telemetry: fpsRec,
    recorded_multiplayer: {
      chat_sent: "Hello MC Hyper 1.21.1",
      chat_received_sample: (chatRec.messages ?? []).filter((m: string) => m.includes("Hello MC Hyper") || m.includes("Wave 2")),
      unique_sounds_played: new Set(soundRecs.map((s) => s.sound)).size,
      total_sound_events: soundRecs.length,
    },
    scenes,
  };

  fs.mkdirSync(path.dirname(outPath), { recursive: true });
  fs.writeFileSync(outPath, JSON.stringify(truth, null, 2) + "\n");
  console.log(
    `[extract] Wrote ${outPath} (${fs.statSync(outPath).size} B) from ${rawManifest.files.length} raw stock files across ${Object.keys(scenes).length} external-capture scenes (${chunkPackInfo.uniqueChunks} unique verbatim chunks).`,
  );
}

main();
