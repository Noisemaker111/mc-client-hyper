"""Which jobs may run on our own runners (docs/ci-runners.md).

- horizon-light (playhorizon's and other small runners, which refuse a fork's pull request): main's own scripts only.
- horizon-checks (isolated runners; an approved fork's pull request ending in 0 runs there too): no secret and
  no token that writes.
- Neither takes a job that holds a secret or whose token can push, publish or start workflows: playhorizon is a
  partner's server, and a checks runner keeps what a fork's job left behind.
"""
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github/workflows"
LIGHT = ("horizon-light", "playhorizon-light", "playhorizon-ci")
CHECKS = ("horizon-checks",)
FORK_GUARD = "github.event.pull_request.head.repo.full_name == github.repository"
# On Windows the bash on PATH is Git's; a bare "bash" there would be WSL's (tests/test_pr_ready.py).
BASH = shutil.which("bash")


TRUSTED_WRITES = re.compile(r"^\s*(contents|actions|packages|id-token|deployments|attestations): write", re.M)


def jobs(text):
    """(name, block) for each job of a workflow, by indentation (two spaces under `jobs:`)."""
    body = text.split("\njobs:\n", 1)[1]
    parts = re.split(r"^  ([A-Za-z0-9_-]+):\n", body, flags=re.M)
    return list(zip(parts[1::2], parts[2::2]))


def triggers(text):
    head = text.split("\njobs:\n", 1)[0]
    on = re.search(r"^on:\n((?:[ #].*\n|\n)*)", head, re.M)
    return set(re.findall(r"^  ([a-z_]+):", on.group(1), re.M)) if on else set()


def runs_on(block):
    """The job's runs-on value, a folded (`>-`) one included."""
    lines = block.splitlines()
    for i, line in enumerate(lines):
        if line.strip().startswith("runs-on:"):
            value = line.split("runs-on:", 1)[1].strip()
            if value in (">-", ">", "|"):
                indent = len(line) - len(line.lstrip()) + 2
                # The folded lines right under it.
                folded = []
                for l in lines[i + 1:]:
                    if not l.startswith(" " * indent):
                        break
                    folded.append(l.strip())
                value = " ".join(folded)
            return value
    return ""


def job_if(block):
    """The job's if value, a folded (`>-`) one included, whitespace collapsed."""
    lines = block.splitlines()
    for i, line in enumerate(lines):
        if line.strip().startswith("if:"):
            value = line.split("if:", 1)[1].strip()
            if value in (">-", ">", "|"):
                indent = len(line) - len(line.lstrip()) + 2
                folded = []
                for l in lines[i + 1:]:
                    if not l.startswith(" " * indent):
                        break
                    folded.append(l.strip())
                value = " ".join(folded)
            return " ".join(value.split())
    return ""


def routed():
    """(where, triggers, workflow text, job block, runs-on, pools) for every job that can run on our runners."""
    for path in sorted(WORKFLOWS.glob("*.yml")):
        text = path.read_text()
        on = triggers(text)
        for name, block in jobs(text):
            value = runs_on(block)
            pools = {pool for pool, labels in (("light", LIGHT), ("checks", CHECKS))
                     if any(f'"{label}"' in value for label in labels)}
            if pools:
                yield f"{path.name} {name}", on, text, block, value, pools


class OwnRunnerTests(unittest.TestCase):
    def test_every_job_on_our_runners_can_go_back_to_github(self):
        count = 0
        for where, _, _, _, value, pools in routed():
            count += 1
            self.assertIn("vars.SELF_HOSTED_CI != 'off'", value, where)
            # Both labels select a GitHub-hosted or Blacksmith Ubuntu runner when our pools are disabled.
            self.assertRegex(value, r"\|\| '(?:ubuntu-(?:latest|24\.04)|blacksmith-\d+vcpu-ubuntu-2404)' \}\}$", where)
            if "checks" in pools:
                # SELF_HOSTED_CI=light: every checks job back to GitHub, the bots stay.
                self.assertIn("vars.SELF_HOSTED_CI != 'light'", value, where)
        self.assertGreater(count, 0)

    def test_light_runners_take_main_code_only(self):
        for where, on, _, block, _, pools in routed():
            if "light" not in pools:
                continue
            if "pull_request" in on:
                job_if = next((l for l in block.splitlines() if l.strip().startswith("if:")), "")
                self.assertIn(FORK_GUARD, job_if, f"{where}: a fork's pull request")
            if "pull_request_target" in on:
                # main's code only: every checkout is main's.
                self.assertEqual(block.count("uses: actions/checkout"), block.count("ref: main"), where)

    def test_no_secret_or_writing_token_on_our_runners(self):
        for where, _, text, block, _, pools in routed():
            self.assertNotIn("secrets.", block, where)
            self.assertNotIn("environment:", block, where)
            head = text.split("\njobs:\n", 1)[0]
            for part in (block, head):
                writes = {m.group(1) for m in TRUSTED_WRITES.finditer(part)}
                self.assertEqual(writes, set(), where)
            if "checks" in pools:
                # A checks runner keeps what a fork's job left: its jobs' tokens write nothing at all.
                self.assertNotRegex(block, r":\s*write", where)
                self.assertNotRegex(head, r":\s*write", where)

    def test_only_the_checks_runners_take_forks(self):
        script = (ROOT / "tools/ci/checks-runners.sh").read_text()
        self.assertIn('[ "${HORIZON_RUNNER_POOL:-}" != checks ]', script)
        self.assertIn('echo "HORIZON_RUNNER_POOL=checks"', script)
        # Only inside the branch of the runner that has the rust toolchain (the checks runner), never the light ones.
        env = script.split('echo "HORIZON_RUNNER_POOL=checks"')[0].rsplit("if [", 1)[1]
        self.assertTrue(env.startswith(' "$label" = playhorizon-ci'), env)

    def test_the_light_runners_refuse_forks_themselves(self):
        script = (ROOT / "tools/ci/checks-runners.sh").read_text()
        self.assertIn("ACTIONS_RUNNER_HOOK_JOB_STARTED=$shared/job-started.sh", script)
        self.assertIn('.pull_request.head.repo.full_name // "unknown"', script)
        self.assertIn('if [ "$head" != "${GITHUB_REPOSITORY:-}" ]', script)  # refuses unless HORIZON_RUNNER_POOL=checks


class InstallRustTests(unittest.TestCase):
    """tools/ci/install_rust.sh with stand-ins for rustup, sudo and apt-get: apt beside rustup, always reaped, bounded,
    and either one's failure fails the step."""

    STAND_INS = {
        "rustup": 'echo "rustup $*"\nexit "${FAKE_RUSTUP:-0}"\n',
        "sudo": 'echo "sudo $*"\nexec "$@"\n',
        "apt-get": 'echo "apt-get $*"\nsleep "${FAKE_APT_SLEEP:-0}"\nexit "${FAKE_APT:-0}"\n',
    }

    def install(self, *packages, **env):
        if not BASH:
            self.skipTest("no bash")
        with tempfile.TemporaryDirectory() as scratch:
            for name, body in self.STAND_INS.items():
                path = Path(scratch) / name
                path.write_text("#!/usr/bin/env bash\n" + body, newline="\n")
                path.chmod(0o755)
            env = {**os.environ, "HOSTED": "true", **env, "PATH": scratch + os.pathsep + os.environ["PATH"]}
            return subprocess.run([BASH, str(ROOT / "tools/ci/install_rust.sh"), *packages], env=env,
                                  capture_output=True, text=True, timeout=60)

    def test_both_succeed(self):
        result = self.install("libudev-dev", "mold")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("rustup toolchain install stable", result.stdout)
        install = "apt-get install -y --no-install-recommends -o Dpkg::Use-Pty=false libudev-dev mold"
        self.assertIn(install, result.stdout)
        self.assertIn("::group::apt-get (exit 0)", result.stdout)
        # The bound runs as root, so it can stop apt-get and the dpkg it starts, not only sudo.
        self.assertIn("sudo timeout -k 30 300 apt-get update", result.stdout)
        self.assertIn(f"sudo timeout -k 30 300 {install}", result.stdout)

    def test_update_fetches_only_binary_indexes(self):
        # #20384: translations, AppStream Components, command-not-found and deb-src Sources are not inputs to the
        # binary install, so the bounded update switches each off; the install invocation itself stays unchanged.
        result = self.install("libudev-dev")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        lines = result.stdout.splitlines()
        updates = [line for line in lines if "apt-get update" in line]
        installs = [line for line in lines if "apt-get install" in line]
        self.assertTrue(updates, result.stdout)
        self.assertTrue(installs, result.stdout)
        for option in ("-o Acquire::Languages=none",
                       "-o Acquire::IndexTargets::deb::DEP-11::DefaultEnabled=false",
                       "-o Acquire::IndexTargets::deb::CNF::DefaultEnabled=false",
                       "-o Acquire::IndexTargets::deb-src::Sources::DefaultEnabled=false"):
            self.assertTrue(all(option in line for line in updates), updates)
            self.assertTrue(all(option not in line for line in installs), installs)

    def test_a_rustup_failure_still_reaps_apt_and_shows_it(self):
        result = self.install("libudev-dev", FAKE_RUSTUP="3", FAKE_APT_SLEEP="1")
        self.assertEqual(result.returncode, 3, result.stdout + result.stderr)
        self.assertIn("::group::apt-get (exit 0)", result.stdout)
        self.assertIn("apt-get install -y --no-install-recommends -o Dpkg::Use-Pty=false libudev-dev", result.stdout)

    def test_an_apt_failure_fails_the_step(self):
        result = self.install("libudev-dev", FAKE_APT="5")
        self.assertEqual(result.returncode, 5, result.stdout + result.stderr)
        self.assertIn("::group::apt-get (exit 5)", result.stdout)

    def test_a_stalled_apt_is_stopped(self):
        result = self.install("libudev-dev", FAKE_APT_SLEEP="40", APT_TIMEOUT="1")
        self.assertEqual(result.returncode, 124, result.stdout + result.stderr)
        self.assertIn("::group::apt-get (exit 124)", result.stdout)

    def test_no_apt_off_blacksmith(self):
        result = self.install("libudev-dev", HOSTED="false")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotIn("apt-get", result.stdout)


if __name__ == "__main__":
    unittest.main()
