#!/usr/bin/env python3
"""Unit tests for tools/check_blood_client_parity.py."""

from __future__ import annotations

from pathlib import Path
import shutil
import sys
import tempfile
import unittest

REPO_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO_ROOT / "tools"))
import check_blood_client_parity as gate  # noqa: E402


class TestCheckBloodClientParity(unittest.TestCase):
    def test_current_repo_passes(self) -> None:
        errors = gate.check_repo(REPO_ROOT)
        self.assertEqual(errors, [], f"unexpected parity gate errors: {errors}")

    def _copy_minimal_client(self, dst: Path) -> None:
        src_client = REPO_ROOT / "blood-client" / "client"
        dst_client = dst / "blood-client" / "client"
        shutil.copytree(src_client, dst_client, ignore=shutil.ignore_patterns(".blood", "build"))

    def test_rejects_homemade_5x7_font_helper(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._copy_minimal_client(root)
            hud = root / "blood-client" / "client" / "hud.blood"
            hud.write_text(
                hud.read_text(encoding="utf-8") + "\nfn push_text_5x7() {}\n",
                encoding="utf-8",
            )
            errors = gate.check_repo(root)
            self.assertTrue(
                any("push_text_5x7" in e or "homemade 5x7" in e for e in errors),
                f"expected 5x7 font rejection, got: {errors}",
            )

    def test_rejects_fake_orange_wash_and_neon_end_sky(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._copy_minimal_client(root)
            sh = root / "blood-client" / "client" / "shaders.blood"
            sh.write_text(
                sh.read_text(encoding="utf-8")
                + "\n// vec3<f32>(1.30, 0.74, 0.28)\n// vec3<f32>(0.42, 0.30, 0.56)\n",
                encoding="utf-8",
            )
            errors = gate.check_repo(root)
            self.assertTrue(any("orange blocklight wash" in e for e in errors), errors)
            self.assertTrue(any("neon purple End sky" in e for e in errors), errors)

    def test_rejects_shadows_enabled_by_default(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._copy_minimal_client(root)
            main_f = root / "blood-client" / "client" / "main.blood"
            txt = main_f.read_text(encoding="utf-8").replace(
                "let enable_shadows = false",
                "let enable_shadows = true",
                1,
            )
            main_f.write_text(txt, encoding="utf-8")
            errors = gate.check_repo(root)
            self.assertTrue(any("enable_shadows" in e for e in errors), errors)


if __name__ == "__main__":
    unittest.main()
