#!/usr/bin/env python3
"""Mechanical 1:1 Vanilla 1.21.1 visual parity gate for blood-client/.

Fails pre-land in `door` if knockoff shortcuts are reintroduced:
  - Homemade 5x7 ALL-CAPS bitmap font helpers (`push_text_5x7`, `glyph_5x7`, `glyph_row`)
  - Missing official Mojang `font/ascii.png`, `player/slim/alex.png`, or `dragon_eyes.png`
  - Fake orange/sepia lightmap wash or bright neon purple End skybox
  - Missing Vanilla `LightTexture` (`vanilla_lightmap`), `40.0 / 255.0` End sky scaling,
    or exact `ClientLevel.getShade` directional face multipliers (1.0 / 0.8 / 0.6 / 0.5)
  - Custom directional shadows turned on by default (opt-in `--shadows` only)
  - Hotbar / first-person held-item sync (`resolve_held_item_synced`) removed
"""

from __future__ import annotations

import argparse
from pathlib import Path
import re
import sys

FORBIDDEN_BLOOD_PATTERNS: list[tuple[str, str]] = [
    (
        r"\bpush_text_5x7(?:_colored)?\b",
        "forbidden homemade 5x7 font helper (use real Mojang ascii.png via push_mc_text)",
    ),
    (
        r"\bglyph_5x7\b",
        "forbidden homemade 5x7 glyph bitmap table (use real Mojang ascii.png)",
    ),
    (
        r"\bglyph_row\b",
        "forbidden homemade 5x7 glyph row helper (use real Mojang ascii.png)",
    ),
]

FORBIDDEN_SHADER_PATTERNS: list[tuple[str, str]] = [
    (
        r"vec3<f32>\(\s*1\.30\s*,\s*0\.74\s*,\s*0\.28\s*\)",
        "forbidden fake orange blocklight wash (must use exact Vanilla LightTexture curve)",
    ),
    (
        r"vec3<f32>\(\s*1\.42\s*,\s*0\.80\s*,\s*0\.30\s*\)",
        "forbidden fake orange held-torch wash (must use exact Vanilla LightTexture curve)",
    ),
    (
        r"vec3<f32>\(\s*0\.42\s*,\s*0\.30\s*,\s*0\.56\s*\)",
        "forbidden bright neon purple End sky tint (must sample end_sky.png * (40.0 / 255.0))",
    ),
]

REQUIRED_FILE_PATTERNS: list[tuple[str, str, str]] = [
    (
        "blood-client/client/atlas.blood",
        r"assets/minecraft/textures/font/ascii\.png",
        "must load official Mojang 128x128 font/ascii.png from client.jar",
    ),
    (
        "blood-client/client/atlas.blood",
        r"assets/minecraft/textures/entity/player/slim/alex\.png",
        "must load official Mojang slim/alex.png player skin from client.jar",
    ),
    (
        "blood-client/client/atlas.blood",
        r"assets/minecraft/textures/entity/enderdragon/dragon_eyes\.png",
        "must load official Mojang dragon_eyes.png emissive layer from client.jar",
    ),
    (
        "blood-client/client/hud.blood",
        r"\bfn\s+push_mc_text\b",
        "must render HUD/chat/bossbar/nameplate text via Mojang ascii.png push_mc_text",
    ),
    (
        "blood-client/client/containers.blood",
        r"\bpush_mc_text\(",
        "must render container titles and stack counts via Mojang ascii.png push_mc_text",
    ),
    (
        "blood-client/client/shaders.blood",
        r"\bfn\s+vanilla_lightmap\b",
        "must compute Vanilla 1.21.1 LightTexture in pure-Blood WGSL shader",
    ),
    (
        "blood-client/client/shaders.blood",
        r"40\.0\s*/\s*255\.0",
        "must multiply tiled End skybox cube by exact Vanilla 40/255 brightness",
    ),
    (
        "blood-client/client/mesher.blood",
        r"4\.0(?:f32)?\s*-\s*3\.0(?:f32)?\s*\*",
        "must use exact Vanilla DimensionType/LightTexture brightness curve l / (4 - 3*l)",
    ),
    (
        "blood-client/client/mesher.blood",
        r"0\.50?f32[\s\S]{0,200}0\.60?f32[\s\S]{0,200}0\.80?f32",
        "must preserve exact Vanilla ClientLevel.getShade directional face multipliers (1.0/0.8/0.6/0.5)",
    ),
    (
        "blood-client/client/main.blood",
        r"\bfn\s+resolve_held_item_synced\b",
        "must keep first-person held item and selected hotbar slot 1:1 synchronized",
    ),
    (
        "blood-client/client/atlas.blood",
        r"assets/minecraft/font/include/space\.json",
        "must parse official Mojang font/include/space.json advances from client.jar",
    ),
    (
        "blood-client/client/models.blood",
        r"assets/minecraft/models/item/handheld\.json",
        "must parse official Mojang display.firstperson_righthand transforms from client.jar",
    ),
    (
        "blood-client/client/shaders.blood",
        r"0\.99\s*,\s*1\.12\s*,\s*1\.0",
        "must preserve exact Vanilla LightTexture forceBrightLightmap End tint (0.99, 1.12, 1.0)",
    ),
    (
        "blood-client/client/entities.blood",
        r"\bDEFAULT_SKINS_Y\b",
        "must give a player with no skin one of vanilla's default skins, slim-armed ones included",
    ),
]


def check_repo(root: Path) -> list[str]:
    """Return a list of visual parity violation messages (empty == pass)."""
    errors: list[str] = []
    client_dir = root / "blood-client" / "client"
    if not client_dir.is_dir():
        return [f"missing blood-client source directory: {client_dir}"]

    # 1. Forbid homemade 5x7 font helpers across all .blood sources.
    for path in sorted(client_dir.rglob("*.blood")):
        if not path.is_file() or ".blood" in path.parts:
            continue
        rel = path.relative_to(root).as_posix()
        text = path.read_text(encoding="utf-8", errors="replace")
        for pattern, reason in FORBIDDEN_BLOOD_PATTERNS:
            for match in re.finditer(pattern, text):
                line = text.count("\n", 0, match.start()) + 1
                errors.append(f"{rel}:{line}: {reason}")

    # 2. Forbid knockoff shader color washes & neon End sky in shaders.blood and wgpu_shim.c,
    #    and forbid embedding WGSL shader strings back into C.
    for rel_sh in ("blood-client/client/shaders.blood", "blood-client/client/c/wgpu_shim.c"):
        sh_path = root / rel_sh
        if not sh_path.is_file():
            errors.append(f"missing {rel_sh}")
            continue
        sh_text = sh_path.read_text(encoding="utf-8", errors="replace")
        for pattern, reason in FORBIDDEN_SHADER_PATTERNS:
            for match in re.finditer(pattern, sh_text):
                line = sh_text.count("\n", 0, match.start()) + 1
                errors.append(f"{rel_sh}:{line}: {reason}")
        if rel_sh.endswith("wgpu_shim.c") and re.search(r"\b(?:SKY|VOXEL|HUD|SHADOW|WEATHER|PARTICLE)_WGSL\b", sh_text):
            errors.append(f"{rel_sh}: WGSL shaders must live in pure Blood (shaders.blood), not C")

    # 3. Forbid enabling custom non-Vanilla directional shadows by default.
    main_path = root / "blood-client" / "client" / "main.blood"
    if main_path.is_file():
        main_text = main_path.read_text(encoding="utf-8", errors="replace")
        if re.search(r"\blet\s+enable_shadows(?:\s*:\s*bool)?\s*=\s*true\b", main_text):
            errors.append(
                "blood-client/client/main.blood: enable_shadows must default to false (1:1 Vanilla LightTexture + smooth AO; use opt-in --shadows)"
            )

    # 4. Enforce required Vanilla 1.21.1 reference hooks.
    for rel, pattern, reason in REQUIRED_FILE_PATTERNS:
        target = root / rel
        if not target.is_file():
            errors.append(f"missing {rel}: {reason}")
            continue
        text = target.read_text(encoding="utf-8", errors="replace")
        if not re.search(pattern, text):
            errors.append(f"{rel}: {reason}")

    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parent.parent,
        help="Repository root directory",
    )
    args = parser.parse_args(argv)
    errors = check_repo(args.root)
    if errors:
        print(
            f"blood-client Vanilla 1.21.1 visual parity gate FAILED ({len(errors)} issue(s)):",
            file=sys.stderr,
        )
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1
    total_gates = len(REQUIRED_FILE_PATTERNS) + len(FORBIDDEN_BLOOD_PATTERNS) + len(FORBIDDEN_SHADER_PATTERNS) + 1
    print(f"blood-client Vanilla 1.21.1 visual parity gate OK ({total_gates}/{total_gates} checks passed)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
