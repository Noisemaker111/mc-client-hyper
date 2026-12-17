import { describe, expect, test } from "bun:test";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { buildShovelMap, findCollisions, parseDependencies, parsePackageName, parseWorkspaceMembers } from "./shovel.ts";

describe("shovel parsing", () => {
  test("parses workspace members", () => {
    const toml = '[workspace]\nmembers = [\n  "crates/a",\n  "crates/b",\n]\nresolver = "2"\n';
    expect(parseWorkspaceMembers(toml)).toEqual(["crates/a", "crates/b"]);
  });

  test("parses package name and shipped deps only (no dev-deps)", () => {
    const toml = [
      '[package]',
      'name = "demo"',
      "",
      "[dependencies]",
      'serde = { version = "1" }',
      'horizon-mmt = { path = "../horizon-mmt" }',
      "",
      "[dev-dependencies]",
      'horizon-client = { path = "../horizon-client" }',
    ].join("\n");
    expect(parsePackageName(toml)).toBe("demo");
    expect(parseDependencies(toml)).toEqual(["serde", "horizon-mmt"]);
  });

  test("finds exact-dir collisions, ignores nested members", () => {
    const collisions = findCollisions([
      { crate: "a", dir: "crates/a" },
      { crate: "b", dir: "crates/a" },
      { crate: "inner", dir: "crates/a/inner-tests" },
    ]);
    expect(collisions).toEqual([{ dir: "crates/a", crates: ["a", "b"] }]);
  });
});

describe("shovel map on a fixture workspace", () => {
  test("builds a disjoint layer/dep map", () => {
    const root = join(tmpdir(), `hyper-shovel-test-${process.pid}`);
    rmSync(root, { recursive: true, force: true });
    mkdirSync(join(root, "crates", "horizon-mmt"), { recursive: true });
    mkdirSync(join(root, "crates", "horizon-mmt-cli"), { recursive: true });
    mkdirSync(join(root, "tools"), { recursive: true });
    writeFileSync(
      join(root, "Cargo.toml"),
      '[workspace]\nmembers = ["crates/horizon-mmt", "crates/horizon-mmt-cli"]\n[workspace.package]\nedition = "2021"\n',
    );
    writeFileSync(
      join(root, "tools", "layers.json"),
      JSON.stringify({ crates: { "horizon-mmt": "platform", "horizon-mmt-cli": "tool" }, workspaces: ["Cargo.toml"] }),
    );
    writeFileSync(join(root, "crates", "horizon-mmt", "Cargo.toml"), '[package]\nname = "horizon-mmt"\n[dependencies]\nserde = "1"\n');
    writeFileSync(
      join(root, "crates", "horizon-mmt-cli", "Cargo.toml"),
      '[package]\nname = "horizon-mmt-cli"\n[dependencies]\nhorizon-mmt = { path = "../horizon-mmt" }\n',
    );

    const map = buildShovelMap(root);
    expect(map.missingLayers).toEqual([]);
    expect(map.collisions).toEqual([]);
    expect(map.crates).toEqual([
      { crate: "horizon-mmt", layer: "platform", dir: "crates/horizon-mmt", deps: [] },
      { crate: "horizon-mmt-cli", layer: "tool", dir: "crates/horizon-mmt-cli", deps: ["horizon-mmt"] },
    ]);
    rmSync(root, { recursive: true, force: true });
  });
});
