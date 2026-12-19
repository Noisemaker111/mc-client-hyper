"""Regression tests for distinguishing an installed overlay from unused cache files."""
import tempfile
import unittest
from pathlib import Path

from windows_play import active_reports, check_registered_frames


class ActiveReports(unittest.TestCase):
    def test_installed_root_only(self):
        with tempfile.TemporaryDirectory() as folder:
            work = Path(folder)
            cache = work / "cache" / "current"
            active = cache / "engine/mod-content/active"
            stale = work / "cache" / "stale/engine/mod-content/old"
            for root in [active, stale]:
                root.mkdir(parents=True)
                (root / "registries.json").write_text("{}")
            launch = f"mcclient-hyper: [curseforge] neoforge 1.21.1 | cache {cache}\n"
            def report(root):
                return f"Horizon: content from 2 mod(s) in {root}\n"
            log = work / "boot.log"
            log.write_text((launch + report(active)) * 3)
            self.assertEqual(active_reports(work, 3), {(active / "registries.json").resolve()})
            for wrong in [launch, launch + report(stale), launch + report(active.with_name("active-tables")),
                          launch + launch + report(active), report(active)]:
                log.write_text(wrong)
                with self.assertRaises(RuntimeError):
                    active_reports(work, 1)


class RegisteredFrames(unittest.TestCase):
    def test_every_view_is_required(self):
        from PIL import Image

        with tempfile.TemporaryDirectory() as folder:
            work = Path(folder)
            sky = Image.new("RGB", (640, 360), "skyblue")
            sky.save(work / "custom-before.png")
            model = sky.copy()
            areas = [(180, 110, 320, 250), (430, 290, 610, 345), (290, 340, 310, 360)]
            for area in areas:
                model.paste("green", area)
            files = [work / (tag + ".png") for tag in ("custom-after", "item_rejoin", "fabric_reopen")]
            for file in files:
                model.save(file)
            check_registered_frames(work)
            for file in files:
                for area in areas:
                    with self.subTest(file=file.name, area=area):
                        broken = model.copy()
                        broken.paste("magenta", area)
                        broken.save(file)
                        with self.assertRaisesRegex(RuntimeError, "Jar model missing"):
                            check_registered_frames(work)
                model.save(file)
            model.save(work / "custom-before.png")
            with self.assertRaisesRegex(RuntimeError, "already visible"):
                check_registered_frames(work)


if __name__ == "__main__":
    unittest.main()
