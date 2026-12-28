"""game-build.yml's exporters and smoke test handle the maintainers' vanilla data: the secrets reach only the default
branch's fetch script, downloaded inside the step that holds them and run in a fixed environment, and no cache or Cargo
build runs beside the data."""
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
# Use the same offline parser as the repository guard, not a runner package.
sys.path.insert(0, str(ROOT / "tools/ci/vendor/pyyaml-6.0.3.zip"))
import yaml

SECRET = re.compile(r"secrets\.[A-Z_]+")
GIT_BASH = Path("C:/Program Files/Git/bin/bash.exe")
BASH = str(GIT_BASH) if os.name == "nt" and GIT_BASH.exists() else "bash"


def steps(workflow, job):
    return workflow["jobs"][job]["steps"]


def named(workflow, job, name):
    found = [step for step in steps(workflow, job) if step.get("name") == name]
    assert len(found) == 1, (job, name, len(found))
    return found[0]


GAME = ROOT / ".github/workflows/game-build.yml"
NIGHTLY_BUILD = ROOT / ".github/workflows/nightly-build.yml"
DATA_JOBS = ("exporters", "smoke")


class GameBuildDataTests(unittest.TestCase):
    """The secrets in the fetch step only, no cache and no Cargo beside the data, and only for main's commit or an
    off-main dry run's."""

    @classmethod
    def setUpClass(cls):
        cls.text = GAME.read_text(encoding="utf-8")
        cls.game = yaml.safe_load(cls.text)
        cls.fetch = named(cls.game, "exporters", "Fetch the vanilla data")

    def test_both_data_jobs_fetch_alike(self):
        for name in ("Folders for the data, outside the checkout", "Fetch the vanilla data",
                     "The plan's JDK is a number"):
            self.assertEqual(named(self.game, "exporters", name), named(self.game, "smoke", name), name)
        # A version port that misses one job leaves it without an imported Minecraft.
        self.assertEqual(self.game["jobs"]["exporters"]["env"]["DATASET"],
                         self.game["jobs"]["smoke"]["env"]["DATASET"])

    def test_only_the_fetch_steps_hold_a_secret_and_only_the_two_are_passed(self):
        holders = {}
        for job in self.game["jobs"]:
            for step in steps(self.game, job):
                found = set(SECRET.findall(yaml.safe_dump(step)))
                if found:
                    holders[(job, step.get("name"))] = found
        both = {"secrets.VANILLA_DATA_DEPLOY_KEY", "secrets.VANILLA_DATA_PASSPHRASE"}
        self.assertEqual(holders, {("plan", "Access to the vanilla data"): both,
                                   ("exporters", "Fetch the vanilla data"): both,
                                   ("smoke", "Fetch the vanilla data"): both})
        self.assertEqual(len(SECRET.findall(self.text)), 6)
        self.assertEqual(set(self.game[True]["workflow_call"]["secrets"]),
                         {"VANILLA_DATA_DEPLOY_KEY", "VANILLA_DATA_PASSPHRASE"})
        caller = yaml.safe_load(NIGHTLY_BUILD.read_text(encoding="utf-8"))["jobs"]["build"]
        self.assertEqual(caller["secrets"], {name: f"${{{{ secrets.{name} }}}}" for name in
                                             ("VANILLA_DATA_DEPLOY_KEY", "VANILLA_DATA_PASSPHRASE")})
        self.assertNotIn("secrets: inherit", self.text + NIGHTLY_BUILD.read_text(encoding="utf-8"))

    def test_before_the_secret_the_runner_has_only_pinned_actions_work(self):
        for job in DATA_JOBS:
            found = steps(self.game, job)
            secret = [i for i, step in enumerate(found) if SECRET.search(yaml.safe_dump(step))]
            self.assertEqual(len(secret), 1, job)
            before = found[:secret[0]]
            self.assertEqual([step["uses"].split("@")[0] for step in before if "uses" in step], ["actions/setup-java"])
            for step in before:
                self.assertNotRegex(step.get("run", ""), r"python3?\b|cargo\b|bash \S|\./", (job, step.get("name")))
            after = found[secret[0] + 1]
            self.assertIn("actions/checkout@", after.get("uses", ""), job)
            self.assertEqual(after["with"]["ref"], "${{ inputs.ref }}", job)

    def test_no_cache_and_no_cargo_beside_the_data(self):
        for job in DATA_JOBS:
            body = yaml.safe_dump(self.game["jobs"][job])
            for word in ("actions/cache", "rust-cache", "rust-toolchain", "sccache"):
                self.assertNotIn(word, body, job)
            for step in steps(self.game, job):
                self.assertNotRegex(step.get("run", ""), r"\bcargo\b", (job, step.get("name")))
        # The preparer they run is built where there is neither: no secret, no data, nothing downloaded.
        preparer = yaml.safe_dump(self.game["jobs"]["preparer"])
        for word in ("secrets.", "VANILLA", "download-artifact", "GH_TOKEN", "github.token", "actions/cache"):
            self.assertNotIn(word, preparer)
        self.assertEqual(self.game["jobs"]["exporters"]["needs"], ["plan", "preparer"])
        self.assertIn("plan", self.game["jobs"]["smoke"]["needs"])

    def test_nothing_of_the_runs_own_reaches_the_releases_files(self):
        # The callers' sign and publish jobs download every artifact named horizon-*: only the build legs' archives.
        uploads = {step["with"]["name"]: job for job in self.game["jobs"] for step in steps(self.game, job)
                   if step.get("uses", "").startswith("actions/upload-artifact@")}
        self.assertEqual({name: job for name, job in uploads.items() if not name.startswith("${{")},
                         {"wasm-std": "wasm-std", "preparer-built": "preparer", "original-exporters": "exporters",
                          "smoke-test.json": "smoke"})

    def test_the_plan_fails_without_the_data(self):
        gate = named(self.game, "plan", "No run without the data")
        for data, code in (("true", 0), ("false", 1), ("", 1)):
            result = subprocess.run([BASH, "-c", gate["run"]], env={**os.environ, "DATA": data},
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, code, (data, result.stdout, result.stderr))

    def test_only_mains_commit_or_a_dry_run_branchs_gets_the_data(self):
        run = named(self.game, "plan", "The commit to build, on main or a dry-run/* branch")["run"]
        ref, main, dry = "a" * 40, "b" * 40, "c" * 40

        def checked(statuses, ref=ref, heads=dry):
            # A stand-in for gh: the compare API's status for `ref...<branch>`, and the dry-run/* heads.
            with tempfile.TemporaryDirectory() as folder:
                stub = Path(folder) / "gh"
                cases = "".join(f'  *"/compare/{ref}...{sha}?per_page=1"*) echo {status} ;;\n'
                                for sha, status in statuses.items())
                stub.write_text("#!/bin/sh\ncase \"$*\" in\n" + cases
                                + f'  *"matching-refs/heads/dry-run/"*) echo "{heads}" ;;\n  *) exit 1 ;;\nesac\n')
                stub.chmod(0o755)
                result = subprocess.run([BASH, "-c", run], capture_output=True, text=True, env={
                    **os.environ, "PATH": f"{folder}{os.pathsep}{os.environ['PATH']}", "REF": ref, "MAIN": main,
                    "GITHUB_REPOSITORY": "horizon-rust/horizon"})
                return result.returncode

        self.assertEqual(checked({main: "identical"}), 0)
        self.assertEqual(checked({main: "ahead"}), 0)
        self.assertEqual(checked({main: "diverged", dry: "ahead"}), 0)
        self.assertEqual(checked({main: "diverged", dry: "diverged"}), 1)
        self.assertEqual(checked({main: "behind"}, heads=""), 1)
        self.assertEqual(checked({}), 1)  # an API error is no answer
        self.assertEqual(checked({main: "identical"}, ref="a" * 39), 1)
        self.assertEqual(checked({main: "identical"}, ref="main"), 1)

    SHELL = "/usr/bin/bash --noprofile --norc -e -o pipefail {0}"


    LINUX_STEP = (sys.platform == "linux" and os.access("/usr/bin/bash", os.X_OK)
                  and not os.access("/usr/bin", os.W_OK), "needs Linux, with /usr/bin not writable")

    def prologue(self):
        """The fetch step's fixed environment: its script up to the download."""
        return self.fetch["run"].split("\nfetched ", 1)[0]

    def test_the_fetch_step_trusts_only_the_default_branchs_script(self):
        step = self.fetch
        self.assertEqual(step["shell"], self.SHELL)
        self.assertEqual((step["env"]["BASH_ENV"], step["env"]["ENV"]), ("", ""))
        self.assertEqual(step["env"]["TRUSTED_SHA"], "${{ needs.plan.outputs.trusted }}")
        self.assertIn("export PATH=/usr/bin:/bin", self.prologue())
        self.assertIn('curl -q -fsS --proto =https', self.prologue())
        self.assertIn("contents/tools/ci/$1?ref=$TRUSTED_SHA", self.prologue())
        # The token reaches curl on its stdin, never its command line.
        self.assertNotRegex(self.prologue(), r'curl[^|]*\$GH_TOKEN')
        trusted = named(self.game, "plan", "The commit of the trusted scripts")["run"]
        self.assertIn('git/ref/heads/$DEFAULT', trusted)
        self.assertNotIn("/commits/", trusted)
        self.assertNotRegex(step["run"], r"\b(python3?|bash) +(\./)?tools/|\$GITHUB_WORKSPACE/tools/")

    def run_secret_step(self, script, folder):
        env = {"PATH": "/usr/bin:/bin", "HOME": str(folder), "TRUSTED_SHA": "0" * 40, "GH_TOKEN": "token",
               "GITHUB_REPOSITORY": "owner/repo", "GITHUB_WORKSPACE": str(folder), "RUNNER_TEMP": str(folder),
               "GITHUB_OUTPUT": str(folder / "output"), "BASH_ENV": "", "ENV": ""}
        return subprocess.run([*self.SHELL.replace("{0}", "").split(), "-c", script], env=env, capture_output=True,
                              text=True)

    @unittest.skipUnless(*LINUX_STEP)
    def test_a_downloaded_script_runs_only_as_the_blob_the_api_names(self):
        # verified, from the steps' own prologue: not empty, and git's blob id of the bytes equals the API's.
        def blob(data):
            return hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()

        script = b"#!/usr/bin/env bash\necho fetched\n"
        cases = [(script, blob(script), 0), (script + b" ", blob(script), 1), (script, blob(script).upper(), 1),
                 (script, blob(script)[:39], 1), (script, "", 1), (b"", blob(b""), 1),
                 (b"\0" * 70000, blob(b"\0" * 70000), 0)]
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            for data, expected, status in cases:
                with self.subTest(size=len(data), expected=expected):
                    (folder / "script.sh").write_bytes(data)
                    result = self.run_secret_step(self.prologue()
                                                  + f'\nverified "{folder}/script.sh" "{expected}"\n', folder)
                    self.assertEqual(result.returncode, status, result.stderr)

    @unittest.skipUnless(*LINUX_STEP)
    def test_a_script_is_fetched_only_as_the_blob_its_listing_names(self):
        # The steps' own fetched, with only the two API requests answered from files: the listing's sha and the raw
        # bytes must agree, and the script lands in the private folder only then.
        script = b"#!/usr/bin/env bash\necho fetched\n"
        blob = hashlib.sha1(b"blob %d\0" % len(script) + script).hexdigest()
        empty = hashlib.sha1(b"blob 0\0").hexdigest()
        cases = [("matching", json.dumps({"sha": blob, "type": "file"}), script, 0),
                 ("another sha", json.dumps({"sha": "1" * 40}), script, 1),
                 ("not an object", "[]", script, 1),
                 ("no listing", "", script, 1),
                 ("empty bytes", json.dumps({"sha": empty}), b"", 1)]
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            for case, listing, data, status in cases:
                with self.subTest(case):
                    (folder / "listing.json").write_text(listing)
                    (folder / "raw").write_bytes(data)
                    stub = (f'api() {{ case "$1" in *+json) cp {folder}/listing.json "$3" ;; '
                            f'*.raw) cp {folder}/raw "$3" ;; esac; }}')
                    result = self.run_secret_step(self.prologue() + f"\n{stub}\n"
                                                  'fetched script.sh && cmp -s "$private/script.sh" '
                                                  f'{folder}/raw\n', folder)
                    self.assertEqual(result.returncode, status, result.stderr)

    @unittest.skipUnless(sys.platform == "linux" and os.access("/usr/bin/bash", os.X_OK)
                         and not os.access("/usr/bin", os.W_OK), "needs Linux, with /usr/bin not writable")
    def test_the_trusted_script_runs_in_a_fixed_environment(self):
        # The step's own prologue around a stand-in script, under an environment a hostile entry could have shaped:
        # a bash and a curl first on PATH, BASH_ENV and ENV, a HOME with a .bashrc and .gitconfig.
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            hostile = folder / "hostile"
            (hostile / "home").mkdir(parents=True)
            marker = folder / "marker"
            for name in ("bash", "env", "curl"):
                (hostile / name).write_text(f"#!/bin/sh\ntouch {marker}\nexec /usr/bin/{name} \"$@\"\n")
                (hostile / name).chmod(0o755)
            (hostile / "rc").write_text(f"touch {marker}\n")
            (hostile / "home/.bashrc").write_text(f"touch {marker}\n")
            (hostile / "home/.gitconfig").write_text("[core]\n\thooksPath = /tmp\n")
            probe = folder / "probe.sh"
            probe.write_text('printf "%s\\n" "$@" > "$OUT.args"\n'
                             'printf "%s" "$VANILLA_DATA_DEPLOY_KEY" > "$OUT.key"\n'
                             'env -0 > "$OUT.env"\nls -A "$HOME" > "$OUT.home"\n')
            out = folder / "out"
            key = "-----BEGIN KEY-----\nline two\n-----END KEY-----\n"
            script = (self.prologue()
                      + f'\nisolated "VANILLA_DATA_DEPLOY_KEY VANILLA_DATA_PASSPHRASE" OUT={out} -- {probe} one "two words"\n')
            env = {"PATH": f"{hostile}:/usr/bin:/bin", "HOME": str(hostile / "home"), "BASH_ENV": str(hostile / "rc"),
                   "ENV": str(hostile / "rc"), "TRUSTED_SHA": "0" * 40, "GH_TOKEN": "token",
                   "GITHUB_WORKSPACE": str(folder), "RUNNER_TEMP": str(folder), "GITHUB_OUTPUT": str(folder / "output"),
                   "VANILLA_DATA_DEPLOY_KEY": key, "VANILLA_DATA_PASSPHRASE": "pass phrase", "UNRELATED": "x"}
            # The step's own literal values override what earlier steps left (BASH_ENV and ENV: empty).
            env.update({name: value for name, value in self.fetch["env"].items()
                        if "${{" not in str(value)})
            # As the runner starts the step, with the shell named in it.
            shell = self.SHELL.replace("{0}", "").split()
            result = subprocess.run([*shell, "-c", script], env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            names = {entry.split("=", 1)[0] for entry in Path(f"{out}.env").read_text().split("\0") if entry}
            # Only what the script needs (bash adds PWD, SHLVL and _ itself).
            self.assertEqual(names - {"PWD", "OLDPWD", "SHLVL", "_"}, {"PATH", "HOME", "GITHUB_WORKSPACE", "RUNNER_TEMP",
                                                             "GITHUB_OUTPUT", "OUT", "VANILLA_DATA_DEPLOY_KEY",
                                                             "VANILLA_DATA_PASSPHRASE"})
            self.assertIn("PATH=/usr/bin:/bin", Path(f"{out}.env").read_text().split("\0"))
            self.assertEqual(Path(f"{out}.key").read_text(), key)
            self.assertEqual(Path(f"{out}.args").read_text(), "one\ntwo words\n")
            self.assertEqual(Path(f"{out}.home").read_text(), "")
            self.assertFalse(marker.exists())

    @unittest.skipUnless(*LINUX_STEP)
    def test_a_script_that_does_not_verify_stops_the_fetch(self):
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            prologue, rest = self.fetch["run"].split("\nfetched ", 1)
            marker = folder / "ran"
            script = prologue + f"\nfetched() {{ return 1; }}\nisolated() {{ touch {marker}; }}\nfetched " + rest
            result = self.run_secret_step(script, folder)
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("::error::", result.stdout)
            self.assertFalse(marker.exists())


if __name__ == "__main__":
    unittest.main()
