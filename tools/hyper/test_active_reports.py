"""Regression tests for distinguishing an installed overlay from unused cache files."""
import tempfile
import unittest
from pathlib import Path

from windows_play import active_reports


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


if __name__ == "__main__":
    unittest.main()
