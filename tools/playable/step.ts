#!/usr/bin/env bun
/**
 * Plays one step of the survival evening with vanilla 1.21.1's own client and with ours, each against a fresh server,
 * the same inputs tick by tick, and lists what differs in what they send and what they then hold. Exits 0 only when
 * nothing does.
 *
 *   bun tools/playable/step.ts <ours|stock> <step>
 */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readdirSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { rcon } from "./rcon";
import { STEPS } from "./steps";
import { tap, varint, type Packet, type State } from "./wire";

const here = import.meta.dir, root = join(here, "..", "..");
const game = process.env.MC_GAME ?? join(homedir(), ".mmt", "game", "1.21.1");
const cache = join(homedir(), ".cache", "playable");
const NAME = "Steve", PASSWORD = "step";

function must(cmd: string, args: string[], cwd = root) {
  const r = spawnSync(cmd, args, { cwd, encoding: "utf8", maxBuffer: 1 << 26 });
  if (r.status !== 0) throw new Error(`${cmd} ${args.join(" ")} failed:\n${(r.stdout + r.stderr).slice(-3000)}`);
  return r.stdout;
}

/** Builds what is not built yet of the given sources, into a folder named by what they hold. */
function built(what: string, sources: string[], make: (to: string) => void) {
  const hash = createHash("sha256");
  const add = (p: string) => {
    if (p.endsWith("/")) for (const e of readdirSync(p, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      if (e.name === ".blood") continue;
      add(join(p, e.name) + (e.isDirectory() ? "/" : ""));
    }
    else hash.update(p.slice(root.length)).update(readFileSync(p));
  };
  sources.forEach(add);
  const to = join(cache, `${what}-${hash.digest("hex").slice(0, 16)}`);
  if (existsSync(to)) return to;
  const part = `${to}.${process.pid}`;
  mkdirSync(part, { recursive: true });
  make(part);
  renameSync(part, to);
  // Builds of what the sources said before are not used again.
  for (const old of readdirSync(cache)) if (old.startsWith(`${what}-`) && join(cache, old) !== to) rmSync(join(cache, old), { recursive: true, force: true });
  return to;
}

export const serverJar = () => {
  const to = join(game, "server.jar");
  if (!existsSync(to)) {
    const version = JSON.parse(must("curl", ["-sSf", "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json"])).versions.find((v: any) => v.id === "1.21.1");
    must("curl", ["-sSf", "-o", to, JSON.parse(must("curl", ["-sSf", version.url])).downloads.server.url]);
  }
  return to;
};

const vanillaClient = () => built("vanilla", [join(here, "vanilla") + "/", join(root, "truth-pack/numbers/ask") + "/", join(root, "truth-pack/numbers/ask.sh")],
  (to) => { must("bash", [join(here, "vanilla/build.sh"), to]); });
const ourClient = () => built("client", [join(root, "blood-client") + "/"], (to) => {
  const cwd = join(root, "blood-client");
  const out = join(to, "client");
  const r = spawnSync("blood", ["build", "voxel_client.main", "-o", out], { cwd, encoding: "utf8", maxBuffer: 1 << 26 });
  if (r.status === 0) return;
  if (/run blood pkg fetch|No such file or directory/i.test(r.stderr || r.stdout)) {
    must("blood", ["pkg", "fetch"], cwd);
    must("blood", ["build", "voxel_client.main", "-o", out], cwd);
    return;
  }
  throw new Error(`blood build voxel_client.main -o ${out} failed:\n${(r.stdout + r.stderr).slice(-3000)}`);
});
const javaOpts = ["--add-opens", "java.base/java.lang=ALL-UNNAMED", "-Xmx2g"];
const classpath = (classes: string) => `${classes}:${game}/client-named.jar:${game}/libs/*`;

/** Our server, built from the same commit the client takes its rules from. */
function ourServer() {
  const rev = readFileSync(join(root, "blood-client/client/package.blood"), "utf8").match(/mc-hyper\.git", rev: "([0-9a-f]{40})"/)![1]!;
  const to = join(cache, `server-${rev.slice(0, 16)}`);
  if (existsSync(to)) return join(to, "server");
  const src = join(cache, "mc-hyper");
  if (!existsSync(src)) must("git", ["clone", "-q", "https://github.com/Noisemaker111/mc-hyper.git", src]);
  must("git", ["fetch", "-q", "origin"], src);
  must("git", ["checkout", "-q", rev], src);
  must("blood", ["pkg", "fetch"], src);
  mkdirSync(`${to}.${process.pid}`, { recursive: true });
  must("blood", ["build", "mchyper_blood.main", "-o", join(`${to}.${process.pid}`, "server")], src);
  renameSync(`${to}.${process.pid}`, to);
  return join(to, "server");
}

/** A server's own jar unpacks what is inside it on its first start; ours reads the same unpacked file. */
function unpacked() {
  const to = join(cache, "stock-unpacked"), jar = join(to, "versions/1.21.1/server-1.21.1.jar");
  if (!existsSync(jar)) {
    mkdirSync(to, { recursive: true });
    must("java", ["-DbundlerMainClass=net.minecraft.data.Main", "-jar", serverJar(), "--help"], to);
  }
  return jar;
}

const freePort = () => new Promise<number>((done) => { const s = require("node:net").createServer(); s.listen(0, "127.0.0.1", () => { const p = s.address().port; s.close(() => done(p)); }); });

async function startServer(kind: string, dir: string) {
  rmSync(dir, { recursive: true, force: true });
  mkdirSync(join(dir, "versions/1.21.1"), { recursive: true });
  const port = await freePort(), console = await freePort();
  writeFileSync(join(dir, "eula.txt"), "eula=true\n");
  writeFileSync(join(dir, "server.properties"), [
    "online-mode=false", `server-port=${port}`, "level-type=minecraft\\:flat", "level-seed=1", "spawn-protection=0",
    "view-distance=4", "simulation-distance=4", "spawn-monsters=false", "spawn-animals=false", "spawn-npcs=false",
    "generate-structures=false", "enable-rcon=true", `rcon.port=${console}`, `rcon.password=${PASSWORD}`, "difficulty=normal", "",
  ].join("\n"));
  symlinkSync(unpacked(), join(dir, "versions/1.21.1/server-1.21.1.jar"));
  const cmd = kind === "stock" ? ["java", "-Xmx2g", "-jar", serverJar(), "nogui"] : [ourServer()];
  const proc = Bun.spawn(cmd, { cwd: dir, stdin: "ignore", stdout: Bun.file(join(dir, "said.txt")), stderr: Bun.file(join(dir, "err.txt")) });
  const ready = kind === "stock" ? "Done (" : "READY ";
  for (const end = Date.now() + 60_000; !readFileSync(join(dir, "said.txt"), "utf8").includes(ready); ) {
    if (Date.now() > end || proc.exitCode !== null) throw new Error(`the ${kind} server did not start: ${readFileSync(join(dir, "said.txt"), "utf8").slice(-600)}`);
    await Bun.sleep(100);
  }
  const remote = await rcon(console, PASSWORD);
  for (const command of ["gamerule spawnRadius 0", "setworldspawn 0 -60 0", "gamerule doDaylightCycle false", "gamerule doWeatherCycle false", "gamerule randomTickSpeed 0"]) await remote.run(command);
  remote.close();
  return { port, console, stop: async () => { proc.kill(9); await proc.exited; } };
}

/** Lines out of a process, one at a time, with a limit on how long one is waited for. */
function lines(stream: ReadableStream<Uint8Array>) {
  const reader = stream.getReader(), decode = new TextDecoder();
  let buf = "", ended = false;
  return async (mark: string, ms: number): Promise<string | null> => {
    const end = Date.now() + ms;
    for (;;) {
      for (let at; (at = buf.indexOf("\n")) >= 0; ) {
        const line = buf.slice(0, at); buf = buf.slice(at + 1);
        if (line.startsWith(mark)) return line.slice(mark.length);
      }
      if (ended || Date.now() > end) return null;
      const got = await Promise.race([reader.read(), Bun.sleep(end - Date.now()).then(() => null)]);
      if (got === null) return null;
      if (got.done) ended = true; else buf += decode.decode(got.value, { stream: true });
    }
  };
}

type Run = { packets: Packet[]; held: string[]; stopped?: string; from: number };

async function play(who: "vanilla" | "ours", server: string, name: string): Promise<Run> {
  const step = STEPS[name]!, dir = join(cache, "run", `${process.pid}-${who}`);
  const srv = await startServer(server, dir);
  const wire = await tap(srv.port);
  const client = who === "vanilla"
    ? ["java", ...javaOpts, "-cp", classpath(vanillaClient()), "Drive", "127.0.0.1", String(wire.port), NAME]
    : [join(ourClient(), "client"), "--puppet", "--connect", `127.0.0.1:${wire.port}`, "--user", NAME, "--assets", join(game, "client.jar"), "--width", "854", "--height", "480"];
  const proc = Bun.spawn(client, { cwd: dir, stdin: "pipe", stdout: "pipe", stderr: Bun.file(join(dir, "client-err.txt")) });
  const next = lines(proc.stdout as ReadableStream<Uint8Array>), mark = who === "vanilla" ? "" : "@";
  const run: Run = { packets: wire.packets, held: [], from: 0 };
  let tick = 0;
  const beat = async (press: string) => {
    const began = Date.now();
    wire.clock.tick = tick++;
    proc.stdin.write(`${press}\n`); proc.stdin.flush();
    let said = await next(mark, 30_000);
    while (said !== null && !said.startsWith("{")) said = await next(mark, 30_000);
    if (said === null) throw new Error(`stopped answering on tick ${tick}`);
    await Bun.sleep(Math.max(0, 50 - (Date.now() - began)));
    return said;
  };
  try {
    if (who === "vanilla" && (await next('{"ready"', 60_000)) === null) throw new Error("did not start");
    const moved = () => wire.packets.some((p) => p.to === "server" && p.state === "play" && (p.id === 0x1a || p.id === 0x1b || p.id === 0x1c));
    for (let i = 0; i < 600 && !moved(); i++) await beat("");
    if (!moved()) throw new Error("never stood in the world");
    if (step.from !== "join") {
      for (let i = 0; i < 40; i++) await beat("");
      const remote = await rcon(srv.console, PASSWORD);
      for (const command of step.setup ?? []) await remote.run(command.replaceAll("{u}", NAME));
      for (let i = 0; i < 20; i++) await beat("");
      run.from = tick;
      for (let t = 0; t < step.ticks; t++) {
        for (const [at, command] of step.during ?? []) if (at === t) await remote.run(command.replaceAll("{u}", NAME));
        run.held.push(await beat((step.press ?? []).filter(([at]) => at === t).map(([, what]) => what).join(" ")));
      }
      remote.close();
    } else for (let i = 0; i < 20; i++) await beat("");
  } catch (error) {
    run.stopped = `${(error as Error).message}; ${readFileSync(join(dir, "client-err.txt"), "utf8").trim().split("\n").filter((l, i, all) => /Exception|Caused by/.test(l) || i >= all.length - 3).slice(0, 6).join(" | ")}`;
  } finally {
    proc.kill(9);
    wire.close();
    await srv.stop();
    // A world is tens of megabytes and no run reads another's.
    if (!process.env.STEP_KEEP) rmSync(dir, { recursive: true, force: true });
  }
  return run;
}

/** Vanilla's own names for what a client sends, by stage and number: asked once of each build. */
function names(): Record<string, string> {
  const classes = vanillaClient(), kept = join(classes, "names.json");
  if (!existsSync(kept)) writeFileSync(kept, must("java", [...javaOpts, "-cp", classpath(classes), "Drive", "names"]).trim().split("\n").at(-1)!);
  return JSON.parse(readFileSync(kept, "utf8"));
}

/** Sent on a clock of its own or answering one, so never the same twice. */
const CLOCKED = new Set(["keep_alive", "pong", "ping_request"]);
/** Sent for each batch of chunks, and how many the server makes of them is its timing: held to being sent at all. */
const BATCHED = "chunk_batch_received";

function sent(run: Run, table: Record<string, string>, name: string): string[] {
  const out: string[] = [];
  // Over the whole run: a batch may end on either side of where the step begins.
  const batched = run.packets.some((p) => p.to === "server" && table[`${p.state}:${p.id}`] === BATCHED);
  let stood = "", reminded = false;
  for (const p of run.packets) {
    if (p.to !== "server") continue;
    const early = STEPS[name]!.from !== "join" && p.tick < run.from;
    const called = table[`${p.state}:${p.id}`] ?? `0x${p.id.toString(16)}`;
    if (CLOCKED.has(called)) continue;
    let body = p.body.toString("hex");
    if (p.state === "handshake") { const [, a] = varint(p.body, 0)!, [n, b] = varint(p.body, a)!; body = `${p.body.subarray(0, a).toString("hex")} to ${p.body.subarray(b, b + n)} then ${p.body.subarray(b + n + 2).toString("hex")}`; }
    if (called === BATCHED) continue;
    // Standing still, the place is said again every second, counted from whenever it was last said: held to being said at all.
    if (called.startsWith("move_player_pos")) {
      const place = p.body.subarray(0, 24).toString("hex");
      const again = called === "move_player_pos" && place === stood;
      stood = place;
      // Said again: where the player was put counts as said, though it was said before the step began.
      if (again) { reminded ||= !early; continue; }
    }
    if (early) continue;
    out.push(`sent ${p.state} ${called} ${body}`);
    if (STEPS[name]!.from === "join" && called.startsWith("move_player")) break;
  }
  if (batched) out.push(`sent play ${BATCHED}`);
  if (reminded) out.push("sent play move_player_pos (said again while still)");
  return out;
}

/** What the client holds, each time it changes. */
function held(run: Run): string[] {
  const out: string[] = [];
  for (const line of run.held) {
    const now = JSON.parse(line);
    for (const [key, value] of Object.entries(now)) {
      const said = `holds ${key} ${JSON.stringify(value, (_, v) => (typeof v === "number" ? Math.round(v * 1e4) / 1e4 : v))}`;
      if (out.findLast((l) => l.startsWith(`holds ${key} `)) !== said) out.push(said);
    }
  }
  // Each thing's own changes in order: which of two things a tick shows first is the server's timing.
  return out.sort((a, b) => a.split(" ")[1]!.localeCompare(b.split(" ")[1]!));
}

/** The lines only one side has, in order. */
function differ(a: string[], b: string[]) {
  const n = a.length, m = b.length, keep = Array.from({ length: n + 1 }, () => new Int32Array(m + 1));
  for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) keep[i]![j] = a[i] === b[j] ? keep[i + 1]![j + 1]! + 1 : Math.max(keep[i + 1]![j]!, keep[i]![j + 1]!);
  const out: string[] = [];
  for (let i = 0, j = 0; i < n || j < m; ) {
    if (i < n && j < m && a[i] === b[j]) { i++; j++; }
    else if (j >= m || (i < n && keep[i + 1]![j]! >= keep[i]![j + 1]!)) out.push(`vanilla only: ${a[i++]}`);
    else out.push(`ours only:    ${b[j++]}`);
  }
  return out;
}

if (import.meta.main) {
  const [server, name] = process.argv.slice(2);
  // Everything every step shares, built once before steps run side by side.
  if (server === "build") { mkdirSync(cache, { recursive: true }); vanillaClient(); ourClient(); ourServer(); unpacked(); process.exit(0); }
  if (!(server === "ours" || server === "stock") || !name || !STEPS[name]) { console.error("usage: step.ts <ours|stock> <step>"); process.exit(2); }
  mkdirSync(cache, { recursive: true });
  const table = names();
  const theirs = await play("vanilla", server, name), ours = await play("ours", server, name);
  // What vanilla's own client could not do on this server says nothing about ours.
  if (theirs.stopped) { console.error(`vanilla's client ${theirs.stopped.slice(0, 600)}`); process.exit(3); }
  if (process.env.STEP_WIRE) for (const [who, run] of [["vanilla", theirs], ["ours", ours]] as const) writeFileSync(`${process.env.STEP_WIRE}.${who}`, run.packets.map((p) => `${p.tick} ${p.to} ${p.state} ${p.id.toString(16)} ${p.body.length} ${p.body.subarray(0, 40).toString("hex")}`).join("\n"));
  const sends = differ(sent(theirs, table, name), sent(ours, table, name));
  const holds = STEPS[name].from === "join" ? [] : differ(held(theirs), held(ours));
  const all = [...(ours.stopped ? [`our client ${ours.stopped}`] : []), ...sends, ...holds];
  if (process.env.STEP_SHOW) writeFileSync(process.env.STEP_SHOW, ["vanilla", ...sent(theirs, table, name), ...held(theirs), "ours", ...sent(ours, table, name), ...held(ours), "differs", ...all].join("\n") + "\n");
  if (all.length === 0) { console.log(`${name} on ${server}: ${sent(theirs, table, name).length} packets and ${held(theirs).length} changes, all as vanilla's`); process.exit(0); }
  console.log(all.slice(0, 40).map((l) => l.slice(0, 160)).join("\n"));
  console.error(`${all.length} lines differ, first: ${all[0]!.slice(0, 120)}`);
  process.exit(1);
}
