#!/usr/bin/env bun
/**
 * Honest executable parity proof for MC Client Hyper (Horizon + MMT fork).
 *
 * Usage: bun tools/hyper/prove-client.ts [--json] [--rung3 | --fabric] [--gpu-baseline=RUN --instance=PATH]
 *   default   local pillars only (sift layers+test, tier-0 bucket, tier-1 oracle-diff)
 *   --fabric  run the full game against Fabric 0.16.7 with and without a content recipe
 *   --rung3   also run the off-PC Rung-3 proof (`compute --need cpu --file -`,
 *             shared CARGO_TARGET_DIR=$HOME/.cache/mc-client-hyper/cargo-target):
 *             build `mcclient-hyper-game` + `horizon-ctl`, `--inspect-launch --json`
 *             on a temp CurseForge-style synthetic content pack with before/after
 *             SHA-256 snapshot (read-only check), then a headless boot attempt
 *             (isolated HORIZON_HOME, --game-dir, HORIZON_NO_AUDIO=1, --offscreen
 *             --control) via `timeout`.
 * Output is a <=2 KB summary (JSON with --json); full logs land in `.tmp/`.
 * Exit 0 only when every pillar is GREEN; 1 when any pillar is RED; 2 on bad args.
 * Pillars 4-5 stay RED until a real live modded-server join / real GPU ATM10
 * interactive proof exists — a headless CPU boot never turns them GREEN.
 */

import { hostContracts } from "./host-contract.ts";
import { emitTierOne } from "./emit-tier-one.ts";
import { needsCompute } from "./sift.ts";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

export const ROOT = resolve(import.meta.dir, "../..");
const MAX_BYTES = 2048;

export interface PillarResult {
  pillar: string;
  status: "GREEN" | "RED";
  detail: string;
}

export interface ProveArgs {
  json: boolean;
  rung3: boolean;
  fabric: boolean;
  baseline?: string;
  instance?: string;
}

export function parseProveArgs(args: string[]): ProveArgs {
  let json = false;
  let rung3 = false;
  let fabric = false;
  let baseline, instance;
  for (const a of args) {
    if (a === "--json") json = true;
    else if (a.startsWith("--gpu-baseline=")) baseline = a.slice("--gpu-baseline=".length);
    else if (a.startsWith("--instance=")) instance = a.slice("--instance=".length);
    else if (a === "--fabric") fabric = true;
    else if (a === "--rung3") rung3 = true;
    else throw new Error(`unknown argument '${a}' (usage: prove-client.ts [--json] [--rung3 | --fabric] [--gpu-baseline=RUN --instance=PATH])`);
  }
  if (!!baseline !== !!instance) throw new Error("--gpu-baseline and --instance must be supplied together");
  return { json, rung3: rung3 || fabric, fabric, baseline, instance };
}

function trunc(s: string, n: number): string {
  const one = s.replace(/[\r\n]+/g, " ").trim();
  return one.length <= n ? one : one.slice(0, n - 1) + "…";
}

function run(argv: string[], stdin?: string): { exitCode: number; out: string; err: string } {
  const proc = Bun.spawnSync(argv, {
    cwd: ROOT,
    stdin: stdin !== undefined ? new TextEncoder().encode(stdin) : undefined,
    stdout: "pipe",
    stderr: "pipe",
    windowsHide: true,
  });
  return { exitCode: proc.exitCode ?? 1, out: proc.stdout.toString(), err: proc.stderr.toString() };
}

/** Parse the JSON object printed by a hyper tool (stdout may carry noise lines;
 *  pack-bake-bucket --json is pretty-printed multi-line, sift is single-line). */
function parseToolJson(out: string): Record<string, unknown> | null {
  const tryParse = (s: string): Record<string, unknown> | null => {
    try {
      const v = JSON.parse(s);
      return v && typeof v === "object" ? (v as Record<string, unknown>) : null;
    } catch {
      return null;
    }
  };
  const whole = tryParse(out.trim());
  if (whole) return whole;
  const first = out.indexOf("{"), last = out.lastIndexOf("}");
  if (first >= 0 && last > first) {
    const blob = tryParse(out.slice(first, last + 1));
    if (blob) return blob;
  }
  const lines = out.split(/\r?\n/).map((l) => l.trim()).filter((l) => l.startsWith("{") && l.endsWith("}"));
  for (let i = lines.length - 1; i >= 0; i--) {
    const v = tryParse(lines[i]!);
    if (v) return v;
  }
  return null;
}

/**
 * Off-PC Rung-3 bash script. Deliberately collects every observation instead
 * of failing fast (`set +e`): a failed build must still report that inspect
 * and boot were impossible, never silently pass. Marker lines (`KEY=value`)
 * are parsed back by `parseRung3Markers`.
 */
export function buildRung3Script(mmtRoot?: string): string {
  return [
    "set +e",
    'export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/mc-client-hyper/cargo-target}"',
    'export SCCACHE_DIR="${SCCACHE_DIR:-$HOME/.cache/mc-client-hyper/sccache}"',
    'if command -v sccache >/dev/null 2>&1; then export RUSTC_WRAPPER="${RUSTC_WRAPPER:-sccache}"; fi',
    "export HORIZON_NO_AUDIO=1",
    'WORK="$(mktemp -d)"',
    'PACK="$WORK/pack"; CACHE="$WORK/cache"; HH="$WORK/horizon-home"',
    'mkdir -p "$PACK/mods" "$CACHE" "$HH"',
    "cat > \"$PACK/minecraftinstance.json\" <<'JSON'",
    '{"gameVersion":"1.21.1","baseModLoader":{"name":"neoforge-21.1.172","minecraftVersion":"1.21.1"}}',
    "JSON",
    'python3 tools/hyper/boot_inputs.py fixture "$PACK" || exit 1',
    'snapshot() { (cd "$PACK" && find . -type f | LC_ALL=C sort | xargs -r sha256sum); }',
    'BEFORE="$(snapshot)"',
    'echo "RUNG3_WORK=$WORK"',
    'echo "RUNG3_PACK=$PACK"',
    'cargo build -p horizon-mmt-bin -p horizon-ctl -p horizon-prepare >"$WORK/build.log" 2>&1',
    'built=$?; echo "BUILD_EXIT=$built"',
    'if [ "$built" != 0 ]; then tail -n 30 "$WORK/build.log"; exit "$built"; fi',
    hostContracts(mmtRoot),
    'BIN="$CARGO_TARGET_DIR/debug/mcclient-hyper-game"',
    'CTL="$CARGO_TARGET_DIR/debug/horizon-ctl"',
    '[ -x "$BIN" ] && echo "BIN_BUILT=1" || echo "BIN_BUILT=0"',
    '[ -x "$CTL" ] && echo "CTL_BUILT=1" || echo "CTL_BUILT=0"',
    'if [ -x "$BIN" ]; then',
    '  HORIZON_HYPER_CACHE="$CACHE" "$BIN" --inspect-launch --json -Xmx10240m -XX:+UseG1GC -cp bootstraplauncher.jar cpw.mods.bootstraplauncher.BootstrapLauncher --launchTarget forgeclient --gameDir "$PACK" --version neoforge-21.1.172 --username Jon --accessToken rung3-test-token >"$WORK/inspect.json" 2>"$WORK/inspect.err"',
    '  echo "INSPECT_EXIT=$?"',
    '  cat "$WORK/inspect.json"',
    '  python3 - "$WORK/inspect.json" "$PACK" "$CACHE" <<\'PY\'',
    "import json,sys,os",
    "doc=json.load(open(sys.argv[1])); pack,base=sys.argv[2],sys.argv[3]",
    "inst=doc.get('instance',{}); cache=os.path.realpath(doc.get('cache_root',''))",
    "raw=open(sys.argv[1]).read()",
    "ok = inst.get('launcher_source')=='curseforge' and inst.get('inferred_loader')=='neoforge' and inst.get('inferred_mc_version')=='1.21.1' and inst.get('has_auth_token') is True and 'rung3-test-token' not in raw and not (cache==os.path.realpath(pack) or cache.startswith(os.path.realpath(pack)+os.sep)) and cache.startswith(os.path.realpath(base))",
    "print('INSPECT_ASSERTS=' + ('PASS' if ok else 'FAIL:launcher=%s loader=%s mc=%s token=%s cache=%s' % (inst.get('launcher_source'),inst.get('inferred_loader'),inst.get('inferred_mc_version'),inst.get('has_auth_token'),cache)))",
    "PY",
    "fi",
    'AFTER="$(snapshot)"',
    'if [ "$BEFORE" = "$AFTER" ]; then echo "READONLY_OK=1"; else echo "READONLY_OK=0"; diff <(printf \'%s\\n\' "$BEFORE") <(printf \'%s\\n\' "$AFTER") | head -20; fi',
    'if [ -x "$BIN" ]; then',
    readFileSync(join(ROOT, "tools/hyper/boot-proof.sh"), "utf8").replaceAll("\r", ""),
    '  echo "BOOT_EXIT=$?"',
    '  grep -E "mcclient-hyper:|panicked|RUST_BACKTRACE|error\\[" "$WORK/boot.log" | head -8',
    '  echo "BOOT_LOG_TAIL_BEGIN"; tail -n 8 "$WORK/boot.log"; echo "BOOT_LOG_TAIL_END"',
    '  BAFTER="$(snapshot)"',
    '  if [ "$AFTER" = "$BAFTER" ]; then echo "BOOT_READONLY_OK=1"; else echo BOOT_READONLY_OK=0; diff <(echo "$AFTER") <(echo "$BAFTER") | head -20; fi',
    "fi",
    'echo "RUNG3_DONE=1"',
    "",
  ].join("\n");
}

export function parseRung3Markers(text: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const line of text.split(/\r?\n/)) {
    const m = line.trim().match(/^(FABRIC_RECIPE|FABRIC_REMOVED|STOCK_CRAFT|STOCK_PLACE|CONTROL_READY|PREPARE_EXIT|BUILD_EXIT|BIN_BUILT|CTL_BUILT|INSPECT_EXIT|INSPECT_ASSERTS|READONLY_OK|BOOT_EXIT|BOOT_READONLY_OK|RUNG3_DONE)=(.*)$/);
    if (m) out[m[1]!] = m[2]!.trim();
  }
  return out;
}

export function gpuPassed(exit: number, output: string): boolean {
  const lines = new Set(output.split(/\r?\n/));
  return exit === 0 && ["ATM10_PACK", "ENGINE_TIER1_CONTENT", "FRAME_CHANGE", "RUST_CRAFT", "RUST_PLACE",
    "RUST_REJOIN", "ROLLBACK", "BOOT_READONLY_OK", "GPU_PAIR"].every(key => lines.has(key + "=1"));
}

export function fabricPassed(m: Record<string, string>): boolean {
  return m.FABRIC_RECIPE === "1" && m.FABRIC_REMOVED === "1"
    && m.STOCK_CRAFT === "1" && m.STOCK_PLACE === "1"
    && m.BOOT_EXIT === "0" && m.BOOT_READONLY_OK === "1"
    && m.RUNG3_DONE === "1" && !m.RUNG3_ERROR;
}

function seamPresent(rel: string, needle: string): boolean {
  const p = join(ROOT, rel);
  return existsSync(p) && readFileSync(p, "utf8").includes(needle);
}

function emit(pillars: PillarResult[], json: boolean, rung3: boolean, elapsedMs: number): void {
  const playable = pillars.every((p) => p.status === "GREEN");
  const build = (cap: number): string =>
    json
      ? JSON.stringify({ playable, rung3, elapsedMs, pillars: pillars.map((p) => ({ pillar: p.pillar, status: p.status, detail: trunc(p.detail, cap) })) })
      : [
          `MC Client Hyper parity proof — playable=${playable ? "YES" : "NO"} rung3=${rung3} (${elapsedMs}ms)`,
          ...pillars.map((p) => `  [${p.status}] ${p.pillar} — ${trunc(p.detail, cap)}`),
        ].join("\n");
  let out = build(240);
  if (Buffer.byteLength(out) > MAX_BYTES) out = build(110);
  if (Buffer.byteLength(out) > MAX_BYTES) out = build(48);
  console.log(out);
}

function main(): void {
  let args: ProveArgs;
  try {
    args = parseProveArgs(process.argv.slice(2));
  } catch (e) {
    console.error(e instanceof Error ? e.message : String(e));
    process.exit(2);
  }
  const started = performance.now();
  mkdirSync(join(ROOT, ".tmp"), { recursive: true });

  // --- local tools (each already bounds its own stdout; logs live in .tmp/) ---
  const layersRun = run(["bun", "tools/hyper/sift.ts", "layers", "--json"]);
  const layers = parseToolJson(layersRun.out);
  const layersOk = layersRun.exitCode === 0 && layers?.ok === true;

  const testRun = run(["bun", "tools/hyper/sift.ts", "test", "--json"]);
  const test = parseToolJson(testRun.out);
  const testOk = testRun.exitCode === 0 && test?.ok === true;

  const bucketRun = run([...(needsCompute() ? ["compute"] : []), "bun", "tools/hyper/pack-bake-bucket.ts", "--tier", "0", "--json"]);
  const bucket = parseToolJson(bucketRun.out) as Record<string, any> | null;
  const bucketPass = bucketRun.exitCode === 0 && bucket?.pass === true;
  const hops = bucket?.hmod?.mmt_route_hops;
  const targetMc = bucket?.hmod?.horizon_target_mc;

  let oracleError = "";
  let oracleRun = {exitCode: 1, out: "", err: ""};
  try {
    const out = emitTierOne();
    oracleRun = run(["bun", "tools/hyper/oracle-diff.ts", "--all", "--tier", "1", "--json", "--out", out]);
  } catch (error) {
    oracleError = String(error);
  }
  const oracle = parseToolJson(oracleRun.out);
  const oracleOk = oracleRun.exitCode === 0 && oracle?.ok === true;
  const divergences = typeof oracle?.totalDivergences === "number" ? oracle.totalDivergences : "unknown";

  // --- optional off-PC Rung-3 ---
  let rung3Markers: Record<string, string> | null = null;
  let bootLogHasSession = false;
  let bootSessionSkippedZip = false;
  let bootResourcesMissing = false;
  if (args.rung3) {
    const script = (args.fabric ? "export FABRIC_REFERENCE=1 STOCK_PLAY=1\n" : "") + buildRung3Script();
    const remote = run(["compute", "--need", "cpu", "--file", "-"], script);
    const combined = remote.out + "\n--- STDERR ---\n" + remote.err;
    writeFileSync(join(ROOT, ".tmp", "hyper-prove-rung3.log"), combined);
    rung3Markers = parseRung3Markers(combined);
    bootLogHasSession = /mcclient-hyper: \[/.test(combined) && !/MMT session preparation skipped/.test(combined);
    bootSessionSkippedZip = combined.includes("MMT session preparation skipped") && combined.includes("invalid Zip archive");
    bootResourcesMissing = combined.includes("horizon-resources.json");
    if (remote.exitCode !== 0) {
      rung3Markers.RUNG3_ERROR = `compute exit=${remote.exitCode} (see .tmp/hyper-prove-rung3.log)`;
    }
  }

  const contentModSeam = seamPresent("crates/horizon-client/src/mod_content.rs", "register_extra_content_mods");
  const protocolSeam = seamPresent("crates/horizon-protocol/src/adapter/session.rs", "trait ModdedPayloadHook");
  const hostSeam = seamPresent("crates/horizon-mmt-host/src/seams.rs", "install_engine_seams");

  const pillars: PillarResult[] = [];

  // Pillar 1: layers + tests + live MMT 1.7.10->26.3 routing (via tier-0 hmod hops).
  const routingOk = bucketPass && typeof hops === "number" && hops >= 10 && targetMc === "26.3";
  pillars.push({
    pillar: "1. sift layers+tests + mmt-layer 1.7.10->26.3 routing",
    status: layersOk && testOk && routingOk ? "GREEN" : "RED",
    detail:
      `layers=${layersOk ? "ok" : `FAIL(exit=${layersRun.exitCode}${Array.isArray(layers?.steps) ? `: ${(layers.steps as { step: string; ok: boolean }[]).filter((s) => !s.ok).map((s) => s.step).join(",") || "?"}` : ""}; see .tmp/hyper-sift-layers.log)`} tests=${testOk ? "ok" : `FAIL(errors=${test?.totalErrors ?? "?"},exit=${testRun.exitCode}; see .tmp/hyper-sift-test.log)`} ` +
      `routing=${routingOk ? `ok hops=${hops}->${targetMc}` : `unproven (tier0 pass=${bucketPass}, hops=${hops ?? "?"}, target=${targetMc ?? "?"})`}`,
  });

  // Pillar 2: tier-0 bake/manifest + tier-1 oracle vs frozen golden facts.
  pillars.push({
    pillar: "2. pack-bake tier0 + oracle-diff tier1 (ATM10 Tier-1 golden)",
    status: bucketPass && oracleOk ? "GREEN" : "RED",
    detail: oracleError || `tier0=${bucketPass ? "pass" : "FAIL"}; tier1 missing outputs=${Array.isArray(oracle?.missingOutputs) ? oracle.missingOutputs.join(",") || "none" : "unknown"}; measured divergences=${divergences} (see .tmp/oracle-diff.log)`,
  });

  // Pillar 3: engine ContentMod seam + host install + off-PC build/inspect/boot.
  if (!args.rung3) {
    pillars.push({
      pillar: "3. ContentMod + horizon-mmt-host seam + mcclient-hyper-game boot/inspect",
      status: "RED",
      detail: `not verified this run (seams in source: contentmod=${contentModSeam} host=${hostSeam}; source != boot proof) — rerun with --rung3 for off-PC build+inspect+boot`,
    });
  } else if (rung3Markers?.RUNG3_ERROR) {
    pillars.push({
      pillar: "3. ContentMod + horizon-mmt-host seam + mcclient-hyper-game boot/inspect",
      status: "RED",
      detail: `${rung3Markers.RUNG3_ERROR}; seams: contentmod=${contentModSeam} host=${hostSeam}`,
    });
  } else {
    const m = rung3Markers ?? {};
    const buildOk = m.BUILD_EXIT === "0" && m.BIN_BUILT === "1";
    const inspectOk = m.INSPECT_EXIT === "0" && (m.INSPECT_ASSERTS ?? "").startsWith("PASS");
    const readonlyOk = m.READONLY_OK === "1";
    const bootOk = m.BOOT_EXIT === "0" && m.CONTROL_READY === "1" && m.PREPARE_EXIT === "0"
      && m.BOOT_READONLY_OK === "1" && bootLogHasSession && m.CTL_BUILT === "1";
    pillars.push({
      pillar: "3. ContentMod + horizon-mmt-host seam + mcclient-hyper-game boot/inspect",
      status: buildOk && inspectOk && readonlyOk && bootOk ? "GREEN" : "RED",
      detail:
        `off-PC build=${m.BUILD_EXIT ?? "?"} bin=${m.BIN_BUILT ?? "?"} ctl=${m.CTL_BUILT ?? "?"} inspect=${m.INSPECT_ASSERTS ?? `exit=${m.INSPECT_EXIT ?? "?"}`} ` +
        `readonly=${readonlyOk ? "ok" : "FAIL"} boot_exit=${m.BOOT_EXIT ?? "?"} prepare=${m.PREPARE_EXIT ?? "?"} control=${m.CONTROL_READY ?? "?"} session_mounted=${bootLogHasSession}${bootSessionSkippedZip ? " (skipped: placeholder jars invalid Zip)" : ""}${bootResourcesMissing ? " boot_blocker: missing horizon-resources.json (needs horizon-prepare/--resources)" : ""} boot_readonly=${m.BOOT_READONLY_OK ?? "?"}; full: .tmp/hyper-prove-rung3.log`,
    });
  }

  const joined = args.fabric && protocolSeam && hostSeam && pillars[2]?.status === "GREEN"
    && fabricPassed(rung3Markers ?? {});
  pillars.push({
    pillar: "4. Live Fabric server join and content recipe",
    status: joined ? "GREEN" : "RED",
    detail: joined
      ? "1.21.1 Fabric 0.16.7 gave a diamond only with the recipe installed. Custom payload behavior remains untested."
      : "Needs a fresh --fabric run with successful crafting, placement, recipe removal and unchanged instance.",
  });

  let gpu = false;
  if (args.baseline && args.instance) {
    const result = run(["python", "-u", "tools/hyper/windows_play.py", args.baseline,
      "--instance", args.instance, "--atm10"]);
    writeFileSync(join(ROOT, ".tmp", "gpu-pair.log"), result.out + result.err);
    gpu = gpuPassed(result.exitCode, result.out);
  }
  pillars.push({
    pillar: "5. ATM10 client copy on physical GPU with vanilla Rust host and stock rollback",
    status: gpu ? "GREEN" : "RED",
    detail: gpu ? "Pack models and recipes checked. Rendered placement, restart and stock reopen passed. NeoForge server join remains untested."
      : args.baseline ? "GPU or pack comparison failed. See .tmp/gpu-pair.log."
      : "Requires a fresh Windows run with --gpu-baseline=RUN and --instance=PATH.",
  });

  const elapsedMs = Math.round(performance.now() - started);
  emit(pillars, args.json, args.rung3, elapsedMs);
  process.exit(pillars.every((p) => p.status === "GREEN") ? 0 : 1);
}

if (import.meta.main) main();
