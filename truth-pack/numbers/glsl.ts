/**
 * Runs vanilla's own shaders without a graphics card, read from the player's client.jar: GLSL in, a JavaScript function out.
 * What it does not know it refuses by name, so a shader is never half understood.
 *
 * Vectors are arrays and matrices arrays of their columns. A whole number divided by another is refused: here all are plain numbers.
 */
import type { Jar } from "./jar";

type Vec = number[];
type Mat = Vec[];
type Any = number | Vec | Mat | any;
interface Token { t: string; k: "id" | "num" | "op" }

const LETTER: Record<string, number> = { x: 0, y: 1, z: 2, w: 3, r: 0, g: 1, b: 2, a: 3, s: 0, t: 1, p: 2, q: 3 };
const LEVELS = [["||"], ["&&"], ["==", "!="], ["<", ">", "<=", ">="], ["+", "-"], ["*", "/"]];
const TYPE = /^(void|bool|int|float|vec[234]|ivec[234]|mat[234]|sampler2D)$/;

const isMat = (v: Any): v is Mat => Array.isArray(v) && Array.isArray(v[0]);
const each = (f: (...n: number[]) => number) => (...a: Any[]): Any => {
  const v = a.find(Array.isArray);
  return v ? v.map((_: Any, i: number) => f(...a.map((x) => (Array.isArray(x) ? x[i] : x)))) : f(...a);
};
const dot = (a: Vec, b: Vec) => a.reduce((sum, x, i) => sum + x * b[i]!, 0);
const matVec = (m: Mat, v: Vec): Vec => m[0]!.map((_, r) => m.reduce((sum, column, c) => sum + column[r]! * v[c]!, 0));
const made = (type: string, a: Any[]): Any => {
  const n = Number(type.at(-1));
  if (type === "float") return Number(a[0]);
  if (type === "int") return Math.trunc(a[0]);
  if (type.startsWith("ivec")) return made(type.slice(1), a).map(Math.trunc);
  if (type.startsWith("vec")) { const v = a.flat(); return v.length === 1 ? new Array(n).fill(v[0]) : v.slice(0, n); }
  const one = Array.from({ length: n }, (_, c) => Array.from({ length: n }, (_, r) => (c === r ? 1 : 0)));
  if (a.length === 1 && isMat(a[0])) return one.map((column, c) => column.map((x, r) => a[0][c]?.[r] ?? x));
  if (a.length === 1) return one.map((column) => column.map((x) => x * a[0]));
  const v = a.flat();
  return one.map((_, c) => v.slice(c * n, c * n + n));
};
const run = {
  made,
  op: (o: string, a: Any, b: Any): Any => {
    if (o === "*" && (isMat(a) || isMat(b))) {
      if (isMat(a) && isMat(b)) return b.map((column) => matVec(a, column));
      if (isMat(a)) return Array.isArray(b) ? matVec(a, b as Vec) : a.map((column) => column.map((x) => x * b));
      return Array.isArray(a) ? (b as Mat).map((column) => dot(a as Vec, column)) : (b as Mat).map((column) => column.map((x) => x * a));
    }
    return each(o === "+" ? (x, y) => x + y : o === "-" ? (x, y) => x - y : o === "*" ? (x, y) => x * y : (x, y) => x / y)(a, b);
  },
  read: (v: Vec, name: string) => (name.length === 1 ? v[LETTER[name]!]! : [...name].map((c) => v[LETTER[c]!]!)),
  put: (v: Vec, name: string, to: Any) => { if (name.length === 1) v[LETTER[name]!] = to; else [...name].forEach((c, i) => { v[LETTER[c]!] = to[i]; }); },
  copy: (v: Any) => (Array.isArray(v) ? v.slice() : v),
};
const KNOWN: Record<string, (...a: Any[]) => Any> = {
  abs: each(Math.abs), floor: each(Math.floor), sqrt: each(Math.sqrt), sin: each(Math.sin), cos: each(Math.cos), exp: each(Math.exp), pow: each(Math.pow), fract: each((x) => x - Math.floor(x)),
  min: each(Math.min), max: each(Math.max), mod: each((x, y) => x - y * Math.floor(x / y)), clamp: each((x, lo, hi) => Math.min(Math.max(x, lo), hi)), mix: each((a, b, t) => a * (1 - t) + b * t),
  radians: each((x) => (x * Math.PI) / 180), dot, length: (v: Vec) => Math.sqrt(dot(v, v)), normalize: (v: Vec) => { const l = Math.sqrt(dot(v, v)); return v.map((x) => x / l); },
};

export type Sample = (texture: string, uv: Vec) => Vec;
/** One stage: given its inputs and uniforms by name, everything it has set when `main` is done, or null where it draws nothing. */
export type Stage = (given: Record<string, Any>, sample: Sample) => Record<string, Any> | null;

/** `core/rendertype_end_portal.fsh`, with whatever it borrows. */
export function vanillaShader(jar: Jar, file: string): Stage {
  const source = (path: string): string => {
    const raw = jar.read(`assets/minecraft/shaders/${path}`);
    if (!raw) throw new Error(`vanilla's shader ${path} is not in the jar`);
    return raw.toString("utf8").replace(/^#moj_import <(.+)>.*$/gm, (_, name) => source(`include/${name}`)).replace(/^#version.*$/gm, "");
  };
  const text = source(file), tokens: Token[] = [];
  const pattern = /\s+|\/\/[^\n]*|\/\*[\s\S]*?\*\/|(\d+\.\d*(?:e[+-]?\d+)?|\.\d+|\d+)|([A-Za-z_]\w*)|(<=|>=|==|!=|&&|\|\||\+\+|--|[-+*/]=|[-+*/!<>=()[\]{},;.?:])/y;
  while (pattern.lastIndex < text.length) {
    const at = pattern.lastIndex, m = pattern.exec(text);
    if (!m) throw new Error(`${file} holds a letter this does not read: ${text.slice(at, at + 30)}`);
    if (m[1]) tokens.push({ t: m[1], k: "num" }); else if (m[2]) tokens.push({ t: m[2], k: "id" }); else if (m[3]) tokens.push({ t: m[3], k: "op" });
  }
  let p = 0;
  const fail = (what: string): never => { throw new Error(`${file}: ${what} is not something this runs: ...${tokens.slice(Math.max(0, p - 8), p + 8).map((t) => t.t).join(" ")}...`); };
  const peek = (t: string) => tokens[p]?.t === t;
  const take = (t?: string) => { const got = tokens[p]; if (!got || (t !== undefined && got.t !== t)) return fail(`"${got?.t}" where "${t}" belongs`); p++; return got.t; };
  const maybe = (t: string) => peek(t) && (p++, true);
  const functions = new Set<string>();
  let own: Set<string>[] = []; // names a function has of its own, block by block; all others are the stage's
  const name = (n: string) => (own.some((s) => s.has(n)) ? `${n}_` : `all.${n}`);

  const list = (end: string) => { const got: string[] = []; while (!peek(end)) { got.push(expression()); if (!maybe(",")) break; } take(end); return got; };
  const primary = (): string => {
    const { t, k } = tokens[p]!;
    p++;
    if (k === "num") return String(Number(t));
    if (t === "(") { const e = expression(); take(")"); return `(${e})`; }
    if (k !== "id") return fail(`"${t}"`);
    if (t === "true" || t === "false") return t;
    if (TYPE.test(t) && maybe("[")) { take("]"); take("("); return `[${list(")").join()}]`; }
    if (!maybe("(")) return name(t);
    if (t === "texture" || t === "textureProj") {
      const which = take(); take(",");
      const [at] = list(")");
      return t === "texture" ? `sample("${which}",${at})` : `sample("${which}",((v)=>[v[0]/v.at(-1),v[1]/v.at(-1)])(${at}))`;
    }
    const a = list(")").join();
    if (TYPE.test(t)) return `run.made("${t}",[${a}])`;
    if (functions.has(t)) return `${t}$(${a})`;
    return t in KNOWN ? `known.${t}(${a})` : fail(`the function ${t}`);
  };
  /** A value, and how to put another in its place. */
  const place = (): { js: string; put?: (to: string) => string } => {
    let js = primary(), put: ((to: string) => string) | undefined = /^[\w.]+$/.test(js) ? (to) => `${js}=${to}` : undefined;
    for (;;) {
      if (maybe(".")) { const of = take(), whole = js; js = `run.read(${whole},"${of}")`; put = (to) => `run.put(${whole},"${of}",${to})`; }
      else if (maybe("[")) { const i = expression(); take("]"); js = `${js}[${i}]`; const at = js; put = (to) => `${at}=${to}`; }
      else return { js, put };
    }
  };
  const unary = (): string => (maybe("-") ? `run.op("*",-1,${unary()})` : maybe("!") ? `(!${unary()})` : place().js);
  const binary = (level: number): string => {
    if (level === LEVELS.length) return unary();
    let a = binary(level + 1);
    while (LEVELS[level]!.includes(tokens[p]?.t ?? "")) {
      const whole = () => /^\d+$/.test(tokens[p - 1]!.t), before = whole(), o = take(), b = binary(level + 1);
      if (o === "/" && before && whole()) fail("dividing whole numbers");
      a = level < 4 ? `(${a}${o === "==" || o === "!=" ? `${o}=` : o}${b})` : `run.op("${o}",${a},${b})`;
    }
    return a;
  };
  const expression = (): string => { const c = binary(0); if (!maybe("?")) return c; const yes = expression(); take(":"); return `(${c}?${yes}:${expression()})`; };
  const simple = (): string => {
    maybe("const");
    if (TYPE.test(tokens[p]!.t) && tokens[p + 1]!.k === "id") {
      const type = take(), n = take(), v = maybe("=") ? `run.copy(${expression()})` : `run.made("${type}",[0])`;
      own.at(-1)!.add(n);
      return `let ${n}_=${v}`;
    }
    const to = place();
    if (maybe("++")) return to.put!(`${to.js}+1`);
    const o = tokens[p]!.t;
    if (!/^[-+*/]?=$/.test(o)) return to.js;
    p++;
    const v = expression();
    return to.put ? to.put(o === "=" ? `run.copy(${v})` : `run.op("${o[0]}",${to.js},${v})`) : fail("a place to put it");
  };
  const block = (): string => { if (!peek("{")) return statement(); take("{"); own.push(new Set()); let js = "{"; while (!peek("}")) js += statement(); take("}"); own.pop(); return `${js}}`; };
  const statement = (): string => {
    if (peek("{")) return block();
    if (maybe("if")) { take("("); const c = expression(); take(")"); const yes = block(); return `if(${c})${yes}${maybe("else") ? `else ${block()}` : ""}`; }
    if (maybe("for")) {
      take("("); own.push(new Set());
      const a = simple(); take(";"); const c = expression(); take(";"); const n = simple(); take(")");
      const js = `for(${a};${c};${n})${block()}`; own.pop(); return js;
    }
    const js = maybe("return") ? (peek(";") ? "return" : `return ${expression()}`) : maybe("discard") ? "throw gone" : simple();
    take(";");
    return `${js};`;
  };

  let js = '"use strict";const gone={};', constants = "";
  while (p < tokens.length) {
    if (maybe("uniform") || maybe("in") || maybe("out") || maybe("flat")) { while (take() !== ";"); continue; }
    if (maybe("const")) { take(); if (maybe("[")) take("]"); const n = take(); take("="); constants += `all.${n}=${expression()};`; take(";"); continue; }
    if (!TYPE.test(take())) { p--; fail(`"${tokens[p]!.t}"`); }
    const n = take(), given = new Set<string>(); take("(");
    while (!maybe(")")) { maybe("in"); take(); given.add(take()); maybe(","); }
    functions.add(n); own = [given];
    js += `function ${n}$(${[...given].map((g) => `${g}_`).join()})${block()}`;
    own = [];
  }
  // The functions read what the stage holds, so they are made for each run of it.
  return new Function("run", "known", "given", "sample", `${js}const all={...given};${constants}try{main$();}catch(e){if(e===gone)return null;throw e;}return all;`).bind(null, run, KNOWN) as Stage;
}
