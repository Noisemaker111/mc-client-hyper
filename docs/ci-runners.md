# CI runners

GitHub runs Horizon's checks and holds its pull requests. GitLab keeps the issue and merge-request history from the days Horizon was hosted there.

GitHub gives the organisation 20 hosted jobs at a time, shared by every pull request, every push to main and the
bots. On 2026-11-03 that pool had 283–351 jobs waiting (median wait 43–55 minutes) for jobs that work 1–18
minutes, and the bots' two small runners had 327–371 waiting. Since then (the maintainer's decision: "use everything
we have to the max") every job that can runs on our own machines, and GitHub's pool keeps only what can't move.

| Runner | Machine | Labels | Takes |
| --- | --- | --- | --- |
| `vps-checks-1`, `vps-checks-2` | the CI VPS (14 vCPU, 62 GB, no GPU), isolated user `gha` | `horizon-checks` | `mod-registry`, `telemetry-server`; `checks`' `verify` only with `SELF_HOSTED_CI=all` |
| `vps-light-1`…`-8` | the CI VPS | `horizon-light` | The bots, as playhorizon's light runners below |
| `playhorizon-light-1`…`-12` | playhorizon (partner's server, 8 vCPU) | `horizon-light`, `playhorizon-light` | The bots that run main's own scripts: `nightly build`'s `answer` |
| `playhorizon-ci-1`, `playhorizon-ci-2` | playhorizon | `playhorizon-ci` | Nothing routed since 2026-11-03 (they took `checks` of this repository's own pull requests with the old `SELF_HOSTED_CI=all`) |
| `playhorizon-horizon` | playhorizon, when registered | `horizon-game` | No job routed; no current repository runner advertises this label |
| `z2-parity-main` | z2-mini Linux, dedicated service user | `horizon-parity-main` | `parity-main` on pushes to `main` and trusted manual dispatches |
| `ludovics-mac-mini*` | Mac mini, gone since 2026-12 | `horizon-release`, `horizon-nightly` | Any remaining Mac-only job waits for a Mac; the game's macOS builds run on GitHub's `macos-15` |

The parity service has a private, read-only copy of the imported Minecraft data. Its systemd unit hides all user homes,
has no access to SSH, Bitwarden or agent-vault files, denies private and tailnet network ranges, and runs a root-owned
job-start hook. The hook accepts only this repository's `main` ref and trusted push, schedule or manual-dispatch events,
so a workflow edited on a fork cannot use the data runner. It never publishes the data or a workspace artifact
containing it. ludodesktop (the maintainer's desktop) runs no Horizon CI since 2026-11-17 (his decision): its
runners were removed. playhorizon's runners are installed by `tools/ci/checks-runners.sh`. Every persistent checkout
(playhorizon's and the z2 service's) is kept small by [`tools/ci/git-slim.sh`](../tools/ci/git-slim.sh) before a job or
while the runner is idle.

Blacksmith's runners (outside GitHub's 20-job pool) took over from GitHub's on 2026-11-17 for jobs that hold no
secret and neither publish nor release: `checks`' `verify` ([below](#verify-on-blacksmith)) and the bots whenever `SELF_HOSTED_CI=off` sends them away from ours.

## What stays on GitHub, and why

- **Every job that holds a secret, or whose token can push, tag, publish or start workflows** (`contents: write`,
  `actions: write`): `release`'s and `launcher`'s `decide` (they choose the commit a release builds and start the
  build), `nightly build`'s `pick`, `sign` and `publish`, `launcher`'s `sign` and `publish`, `nightly command` (it
  writes the set of pull requests the Nightly holds), `native hook stamp` (it pushes a branch). playhorizon is a
  partner's server that the partner can reach, and a checks runner keeps what a fork's job left behind: neither may
  decide or sign what players download. `tests/test_ci_runners.py` pins it.
- **Release builds**: Linux on Blacksmith's `blacksmith-16vcpu-ubuntu-2204` (GitHub's Ubuntu 22.04 image, glibc
  2.35 baseline; players' binaries must link against its older glibc, and our Linux machines have newer ones;
  Blacksmith lists the 22.04 image as deprecated with no removal date, and a retired pool would leave jobs queued
  and hold later Nightlies, so the way back is changing the five labels in game-build.yml and prebuilt-game-build.yml
  back to `ubuntu-22.04`, together with the runner pins and allowlists in tests/test_nightly.py that require the
  Blacksmith label, then cancelling any Nightly already queued on the retired pool and starting a new one from the
  corrected revision: a queued run keeps its old workflow revision, and the train starts no new build while one
  waits), Windows on `windows-latest` (no Windows machine), macOS on `macos-15` (no Mac since
  2026-12). The secret-holding `exporters` and `smoke` jobs stay on GitHub's `ubuntu-24.04` for the vanilla data's two
  secrets, by the rules in [vanilla data in CI](#vanilla-data-in-ci); `smoke` still
  executes the Blacksmith-built Linux archive against the private resources, so Blacksmith is trusted for the
  archive's contents, not only for producing the release bytes.

- **Native Clippy**: `checks` lints `horizon-client --no-default-features`, `horizon-threads`, `horizon-perf-format`,
  `horizon-perf-share` and `horizon-server` on `windows-latest` and Blacksmith's `blacksmith-6vcpu-macos-15`, with all
  targets and warnings denied.
  These two jobs start only after Linux `verify-lint` passes, skip documentation-only pull requests and run no tests or
  release builds. Their result feeds the required `verify` aggregate: a failure or cancellation blocks it, while a
  skipped job passes. Main and manual runs also lint; main saves the per-OS Rust caches that pull requests read. Hosted
  runners keep untrusted builds away from the Mac mini's game files and signing setup; their tokens are read-only.
  The merge queue skips `verify-lint` and therefore its native jobs too; each queued pull request was already linted.

## verify on Blacksmith

`checks`' `verify` runs on Blacksmith's runners (blacksmith.sh sponsors our minutes) for every pull request, forks'
included, the whole merge queue and main's pushes: ~100 runs an hour on 2026-11-03, more than the CI VPS's two checks
runners could take. They are GitHub's image on faster machines, outside GitHub's 20-job pool, so `verify` is one job
per part, side by side, each on a size that fits it:

| Job | Runner | Merge queue |
| --- | --- | --- |
| `verify (which parts run)` (`verify-scope`): `tools/ci/rust_changes.py`'s answers for the launcher and Rust parts, so a change that doesn't reach a part never starts its runner | 2 vCPU | yes |
| `verify (tree and Python tests)` (`verify-tree`) | 8 vCPU: the Python tests run one module per process (`tools/ci/unittest_parallel.py`) | yes |
| `verify (format and lint)` (`verify-lint`), when `verify-scope` finds a Rust change (always on main's pushes) | 16 vCPU: clippy keeps them busy | no |
| `verify (server build lint)` (`verify-server`), when `verify-scope` finds a Rust change | 4 vCPU: its clippy keeps about two cores busy | no |
| `verify (launcher)` (`verify-launcher`), when `verify-scope` (`rust_changes.py --launcher`) says the change reaches it | 8 vCPU | no |
| `verify (Rust tests)` (`verify-test`), when `verify-scope` finds a Rust change | 16 vCPU: a cold build folder compiles the workspace | yes |
| `verify (mod API)` (`verify-mod-api`), when `verify-scope` says the change can reach the mod API: the comparison and the surface report run on pull requests only; elsewhere it builds the generator to warm its disk | 4 vCPU: the generator and the comparison use one core; only its compiles use more (8 vCPU ran at ~13%) | yes |
| `verify (Windows Wasm cache)` (`verify-windows-wasm-cache`), also runs chunk-store tests; on pull requests changing `crates/horizon-mod-wasm/`, `crates/horizon-chunk-store/`, workspace Cargo configuration, the Rust toolchain pin, the workflow, or the selector | GitHub's `windows-latest`, x64 MSVC | no |

Only `verify` is required, and it waits for all the parts. `SELF_HOSTED_CI=all` sends the Linux parts to our checks
runners. The Windows part runs the `horizon-mod-wasm` `module_cache` tests and the `horizon-chunk-store` tests on a
fresh GitHub runner without a build cache. The chunk-store step runs its non-ignored tests, the `power_cut_windows` checker
tests included, with `CARGO_PROFILE_TEST_OPT_LEVEL=2` so the crash and fault campaigns fit the job's budget. `verify`
accepts a skipped part when `verify-scope` answers exactly `false`
or the event excludes that part. A failed or cancelled `verify-scope` fails `verify`. The Linux build parts end with a
`load probe:` line (`tools/ci/load_probe.sh`: cores, load, CPU and memory use, seconds) for choosing runner sizes; its
`peak` is the job's cgroup peak, file cache included, so it reads higher than the memory the processes held.

The sizes came from those lines and the step times of 39 pull requests' runs on 2026-11-20. A size halved halves a
minute's price (Blacksmith bills by vCPU, 2 vCPU and 8 GB at a time; 4 vCPU has 16 GB, 8 vCPU 32 GB), and only the
compiles in a part slow down on fewer cores. The sticky disks' keys don't name the size, so a resized part keeps its
build folder.

Each Linux Rust job keeps its Cargo build folder between runs on a Blacksmith sticky disk, as the VPS keeps its own
(`tools/ci/build_folder.sh`): one disk per job, so jobs that ran side by side don't replace each other's build. A
checkout dates every file now; the script gives each file whose Git object is the one the disk's last job saw that
job's date back (`tools/ci/source_mtimes.py`), so Cargo rebuilds only what changed, and empties a disk past 50 GB
(`MAX_TARGET_GB`). A failed or cancelled job leaves its disk as it found it. Only main's pushes and the merge queue
ask to save the disks (`SAVE_BUILD_DISK` in `ci.yml`); pull requests and [try runs](#try-runs) say `commit: false`,
build on main's latest and discard what they add. The organisation's branch-protected caches setting also refuses,
on Blacksmith's side, a pull request's save ("... not a trusted trigger" in its logs) and that of a run on any other
branch than main ("... is not the default branch"), the merge queue's excepted: its save is accepted (run
44622983852). So a pull request's disks are warm only once main has pushed since the job's disk was created, and a
fork's copy of the workflow cannot write this repository's disks. Forks' pull requests mount main's disks as well:
until 2026-11-17 they had a set of their own that nothing could save, so each built the whole workspace (7-10 minutes
per Rust part, against ~2 for a branch here).
Because no pull request can save a disk, `verify (mod API)` keeps there what pull requests trust: each saved run's
mod API snapshot of its commit (`mod-points-snapshots`, the newest 30, a name kept from the job's earlier name), which a
pull request whose `HEAD^1` is stored compares with instead of building the base
(`tools/check_mod_api_unchanged.py --snapshots`).

## Try runs

The way to compile and test a branch of this repository without a pull request, and without building on your own PC:
push the branch, then start `checks` on it. Only who can push here (the organisation's owners, and their agents) can
start one; a fork can't. Prefer it to a local build.

```sh
git push origin HEAD:try/<name>                               # any branch here works; try/ starts nothing by itself
gh workflow run checks --ref try/<name>                       # Linux: verify's parts
gh workflow run checks --ref try/<name> -f windows=true       # and the game for Windows x64, the launcher's tests there
gh run list --workflow checks --branch try/<name> --limit 1   # its id; then gh run watch <id>
gh run download <id> -n horizon-windows-x64                   # the Windows game, for 3 days
git push origin --delete try/<name>                           # when done
```

- **Linux**: verify's parts on Blacksmith, as for a push to main: the whole workspace's tests, clippy, the server build,
  the launcher, the Python tests and the whole history's tree check. Not the mod API comparison (pull requests only).
  They mount main's disks and never save them, so a branch near main takes about as long as a pull request: 7 minutes
  on 2026-11-19, the tree check of the whole history the slowest part. The Windows job took 48: 28 for the game, 4 for
  the folder, 15 for the launcher's tests.
- **Windows x64** (`-f windows=true`, `windows-x64`, on `windows-latest` as the release build): the game built as
  `game-build.yml` builds it, uploaded as the artifact `horizon-windows-x64` (kept 3 days): `horizon-client.exe`,
  `horizon-ctl.exe`, `horizon-prepare.exe`, `horizon-server.exe`, `horizon-wasm-std.wasm` and DXC. No exporters (they
  are compiled from Minecraft's jars on the Mac mini), so point it at resources an installed Horizon already prepared
  (`--resources`). Then the Wasm cache and launcher tests run. It builds from scratch, with no Rust cache read or
  saved. The repository is public: anyone signed in to GitHub can download the artifact for its 3 days, so a try run
  is no private channel.
- `-f arm64=true` adds the Windows ARM64 job (about 90 minutes) and `-f jfr=true` the JFR analysis on the Linux game
  runner; every hand-started run ran both before the inputs existed.
- No job of a try run holds a secret; verify's parts and the Windows x64 job save no disk or cache
  (`tests/test_ci_runners.py`). Runs of one commit share a concurrency group: a second waits for the first.
- A try run reports `verify` on the branch's commit, as a pull request's run of that commit does. It is no proof for
  a pull request: it skips the mod API comparison, and the merge queue still needs its own green `verify` on the
  queue's commit, which a try run cannot give.
- The run uses the branch's own copy of `ci.yml`: a branch from before 2026-11-19 has no inputs and always starts the
  ARM64 and JFR jobs. Rebase it on main first.

## Testbox

`testbox.yml` gives a maintainer a Blacksmith runner for building, linting and testing local changes before pushing:
`blacksmith testbox warmup testbox.yml --ref testbox/<name> --idle-timeout 5`. The CLI syncs unpushed code to the
runner and runs commands there over SSH, so the job runs code nobody reviewed. It therefore runs only on `testbox/*`
branches and fails on any other ref: on main or a tag it could write Actions cache entries that release builds
restore, and on a branch another workflow builds (`launcher-*`) entries that a build holding a secret restores.
Cargo's settings (the build folder, mold, no incremental compilation, `HORIZON_NO_AUDIO`, `HORIZON_TELEMETRY_URL=off`)
are in the runner's `~/.cargo/config.toml`, so they reach only processes Cargo starts. The build folder is verify-test's
sticky disk (`-verify-test-own`), mounted without saving: a session starts from what main's pushes and the merge queue
last built, and nothing it builds reaches that disk or the next session (`commit: false` is the action's request at
the job's end; a session with sudo could ask otherwise, as a [try run](#try-runs) of unreviewed code already could). The settings match verify-test's (runner
size, checkout path, toolchain, rustflags, no incremental compilation), so `cargo test --locked --workspace --lib --bins
--tests` rebuilds only the workspace crates the session's tree changed and those above them (plus
`horizon-mod-host`, which embeds the commit). The CLI copies changed files with their laptop dates, so a `cargo` wrapper
in `~/.local/bin` first dates files that differ from `HEAD` and predate the session now: an edit made before main's
last build would otherwise look already built. A `-p` selection resolves
other features for shared dependencies and rebuilds those once (`-p horizon-client-lib --lib`: ~170 crates, 2.5 min on
2026-12-10). After the checkout the job refreshes Git's index, because the CLI's sync (`git reset --hard`) would
otherwise rewrite, and so date now, every file whose restored date the index did not know.

A session ends after its idle timeout or at the job's 120-minute limit, whichever comes first. The idle timeout
(`--idle-timeout`) counts minutes with neither a `testbox run` nor an open SSH connection to the runner: a command
still running, a copy over SSH or a forgotten interactive session keeps the session alive, and billed, until the limit.
Billing stops with the session, so the limit costs nothing in normal use and only caps a session that keeps running.
It is 120 rather than 60 because a release build starts cold (verify-test's disk holds only the test build): a cold
release build of the game, the server and the bots took 9 minutes on 2026-11-22, and comparing a branch with its base
builds twice.

## Vanilla data in CI

`.github/workflows/game-build.yml` (the Nightly's builds) needs the data twice: `exporters` compiles our exporter
classes against the pinned jars, and `smoke` prepares resources for the Linux build's 1500-frame smoke run. Both run on
GitHub's own `ubuntu-24.04`, not Blacksmith's. The data comes encrypted from the maintainers' private
`horizon-rust/vanilla-data`.

- **Access.** `plan` asks whether the secrets are set and resolves the default branch's commit, then checks through the
  API, by SHA, that the commit to build is main's or one a `dry-run/*` branch holds (what `tools/ci/nightly.py`
  builds). Anything else, or no secrets, fails the plan, and nothing is built. The secrets reach the build only from
  `nightly-build.yml`, by name.
- **The step with the secrets** downloads `tools/ci/fetch-vanilla-data.sh` at main's commit, checks it against the blob
  id the API names, and runs it in a fixed environment. The runner has only the JDK's pinned action before it and the
  checkout right after it.
- **No cache, no Cargo.** Neither job restores or saves a cache entry. `horizon-prepare` is built by `preparer`, with
  no secret and no data; `smoke` runs the Linux archive's own. The built commit's preparer, game and Python tools
  run beside the data.
- **What leaves the runner.** `exporters` uploads only our classes and their manifest (anything else fails the job);
  `smoke` uploads `smoke-test.json`.

`tests/test_ci_game_data.py` pins all of it.

## Which jobs, and when

The repository variable `SELF_HOSTED_CI` decides, from the next job queued (queued jobs keep the runner they asked
for):

| `SELF_HOSTED_CI` | Bots (`horizon-light`) | `checks`, `mod-registry`, `telemetry-server` (`horizon-checks`) |
| --- | --- | --- |
| unset (default) | ours | `verify`: Blacksmith's; the rest ours, forks' pull requests excepted |
| `all` | ours | ours, every pull request, `verify` included |
| `light` | ours | Blacksmith's |
| `off` | Blacksmith's | Blacksmith's |

```sh
gh variable set SELF_HOSTED_CI --body light --repo horizon-rust/horizon   # or all, off
gh variable delete SELF_HOSTED_CI --repo horizon-rust/horizon             # the default
```

It is `light` since 2026-11-17, when the desktop's runners were removed. Set `light` when the CI VPS is down, `off`
when playhorizon is down or moves: the bots would wait for it. Back to the default when they return.

## Forks

An approved fork's pull request runs `verify` on Blacksmith's runners, like this repository's own, on main's sticky
disks, which it cannot write ([above](#verify-on-blacksmith)). It ran on the CI VPS for numbers ending in 0 until
2026-11-17, and waited there 30 to 150 minutes when the VPS's two checks runners ran back to back. `mod-registry` and
`telemetry-server` check the head repository and run a fork's on Blacksmith's.

`SELF_HOSTED_CI` cannot move a fork's run (it sees no repository variable): with `all`, its `verify` still runs on
Blacksmith's. When our checks runners are off or paused, jobs waiting for them wait until they are back. What to do then:
[operations.md](operations.md#self-hosted-runners-are-offline).

A fork's pull request is code nobody here wrote. Its own copy of the workflows could name any of our labels, so only the
checks runners may take it:

1. The checks runners are an isolated system user on the CI VPS (`gha`: no sudo, no logins, no SSH keys, `/home`
   invisible, the rest of the system read-only, no GPU or device), and their jobs' tokens write nothing and see no
   secret (`tests/test_ci_runners.py`).
2. The light runners take main's own scripts only: the bots run on `issue_comment`,
   `schedule` and main's pushes, which always run main's workflow and main's scripts, never the pull request's
   (each workflow's header says how). The test
   pins it.
3. A fork's pull request runs its *own* copy of the workflows, so it could name the light labels anyway. Before
   every job, the runners' `job-started.sh` (`ACTIONS_RUNNER_HOOK_JOB_STARTED`) fails any pull request event whose
   head repository isn't this one, before a line of it is on disk, unless the runner's `.env` sets
   `HORIZON_RUNNER_POOL=checks` (only the checks runners do, the light ones never).
4. The repository asks a maintainer to approve the runs of every outside contributor's pull request (Settings →
   Actions → "Require approval for all external contributors").

## On the CI VPS

A VPS lent for CI since 2026-11-15 (Ubuntu 26.04, 14 vCPU, 62 GB, 400 GB, no GPU). Every runner is a system service
(`gha-runner-checks-<n>`, `gha-runner-light-<n>`) run by the isolated user `gha` (no sudo, no logins, `/home` hidden,
the rest of the system read-only), inside `gha.slice` (memory ≤ 56 GB). The before-job hook is `job-started.sh` from
`tools/ci/checks-runners.sh` unchanged. The two checks runners have `CARGO_BUILD_JOBS=7`, their own rustup homes and
build folders (`/var/lib/gha/checks-<n>/target`, emptied past 40 GB), one shared cargo home and Python 3.13. The eight
light runners have no Rust. No parity runner: without a GPU the game would render on the CPU.

## On playhorizon

Installed by `tools/ci/checks-runners.sh` (run it there; it reads the registration token on stdin, so the token never
touches the disk or the screen):

```sh
gh api -X POST repos/horizon-rust/horizon/actions/runners/registration-token --jq .token |
  ssh ludovic@playhorizon 'bash ~/horizon-install/checks-runners.sh install'
ssh ludovic@playhorizon 'bash ~/horizon-install/checks-runners.sh status'
```

- Each runner is a systemd user service (`horizon-runner-ci-<n>`, `horizon-runner-light-<n>`) in
  `~/.actions-runners/horizon-{ci,light}-<n>`, with its own work folder and `HOME`. `LIGHT_RUNNERS` (default 12) and
  `CI_RUNNERS` (default 2) say how many.
- All of them run nice and pinned to CPUs 4–7, inside `horizon-ci.slice` (the CPU quota and memory cap of all CI on
  the machine, `linux-runner.sh`). The checks runners have their own `horizon-ci-checks.slice` (memory ≤ 16 GB).
  CPUs 0–3 stay for `tools/remote.sh` runs, benchmarks and the servers.
- `job-started.sh`, before every job: refuses a fork's pull request unless `HORIZON_RUNNER_POOL=checks`; empties a cargo build folder over 40 GB
  (`MAX_TARGET_GB`); collects a checkout's `.git` over 1.5 GB with `git-slim.sh` (`git gc --prune=now`, installed beside
  the hook; it also folds many packs and removes the `tmp_pack_*` of cut-short fetches) and drops one still over 4 GB
  (`MAX_GIT_GB`), which the checkout then clones again; removes the runner's diagnostic logs older than a day.
  actions/checkout turns gc off in a persistent checkout and every job's fetch adds a pack: on 2026-11-03 each light
  runner's checkout held 6822 packs, 50 GB; on 2026-11-09 the desktop's checks runners held 1051 packs (111 GB in one).
- The checks runners share one cargo home (`~/.actions-runners/ci-shared/cargo`: registry and git sources). Each has
  its own rustup home and its own build folder (`CARGO_TARGET_DIR`, outside the checkout). `CARGO_BUILD_JOBS=4`.
- Python is the host's 3.13 (`ci-shared/bin/python3`); the apt packages the jobs need are installed by the script, so
  the jobs skip their `apt-get`, `setup-python` and build cache steps there (those run on Blacksmith's runners only,
  `startsWith(runner.name, 'blacksmith-')`).
