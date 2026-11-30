# Contributing to Residuum

Thanks for your interest in contributing. This document covers the workflow and standards for getting changes merged.

## Getting Started

1. Fork the repository and clone your fork.
2. Install [Rust](https://rustup.rs/) (rustup picks up the version pinned in `rust-toolchain.toml`) and [Node.js](https://nodejs.org/) (the versions in `web/package.json`'s `engines`; see [web/CONTRIBUTING.md](web/CONTRIBUTING.md#prerequisites)).
3. Build the web frontend. The `residuum` binary embeds it, so `cargo build` fails without it (the member crates under `crates/` build without it):
   ```bash
   cd web && npm install && npm run build && cd ..
   ```
4. Build and test:
   ```bash
   cargo build
   cargo test --quiet
   ```
5. Install the git hooks:
   ```bash
   .githooks/install.sh
   ```

With [`just`](https://github.com/casey/just), `just setup` installs the git hooks and web dependencies (`hooks` + `web-install`; run `just web-build` to build `web/dist`, or let any Rust `just` recipe build it automatically when needed), and `just` lists every recipe. Every recipe wraps a command you can run by hand, so `just` is optional. The ones you'll reach for:

- `just test-crate <crate> <filter>` / `just test <filter>` — narrow iteration for one member crate or the root crate (uses `cargo-nextest` when installed, falling back to `cargo test --quiet`)
- `just web-test <file>` — targeted Vitest unit/component tests
- `just web-mock` — the web UI against a mock API, no backend needed
- `just web-e2e-visual` — on-demand Playwright visual comparisons when editing styles
- `just ci-failures` — every failure in your branch's latest CI runs
- `just check` — local convenience aggregate (web checks, Rust checks, `actionlint`), not required before pushing

Rust builds lease a warm target dir from a pool shared by every worktree; see [docs/runbooks/build-dirs.md](docs/runbooks/build-dirs.md). Use `just clean` rather than `cargo clean`.

## Branch & PR Workflow

1. Branch from `main` with a prefixed name: `feat/`, `fix/`, `refactor/`, `docs/`, `ci/` or `chore/`.
2. Commit often. `pre-commit` checks each commit, pushing is instant (no `pre-push` hook), and the merge queue runs the single blocking gate ([Quality Gates](#quality-gates)).
3. Push and open a PR against `main`, with `closes #N` in the PR body for each issue it closes.
4. Enqueue it with `gh pr merge <n> --auto` (or "Merge when ready").

### Merging

`main` changes only through the GitHub merge queue. The ruleset in [`.github/rulesets/main.json`](.github/rulesets/main.json) refuses direct and force pushes, and merges a PR only through the queue once its `CI gate` check passes. No approvals are required.

- The queue merges your PR onto the tip of `main` together with any PRs ahead of it, runs the lean blocking gate on that batch, and merges the batch only when it passes.
- On the PR itself, `ci.yml` runs only `Changes` and passes `CI gate` immediately so the PR can enter the merge queue.
- Put `closes #N` in the PR body. The queue writes the merge commit message, and a keyword in a comment closes nothing.
- Check status with `gh pr view <n> --json state,autoMergeRequest,statusCheckRollup`, or see the queue at https://github.com/Grizzly-Endeavors/residuum/queue/main.
- A PR ejected from the queue (failed batch, conflict, or a four-hour timeout) stays out until re-enqueued. Fix the cause (`just ci-failures <n>`), push, and enqueue again.
- CI runs on self-hosted runners, so a fork's PR runs no checks until a maintainer enqueues it. Maintainers: read the whole diff, including `.github/`, before enqueueing a fork's PR.
- Admins can merge past the queue with `gh pr merge <n> --merge --admin`, for emergencies such as broken CI.

Changing the ruleset itself: [docs/runbooks/ci.md](docs/runbooks/ci.md).

### Rust Toolchain

`rust-toolchain.toml` pins the Rust version for every build: your machine, CI and releases. A toolchain bump is its own PR, with fixes for any new lints.

### Cross-Platform Checks

Releases build Linux x86_64 and aarch64, macOS aarch64 and Windows x86_64 (`x86_64-pc-windows-gnu`).

- Every Rust merge queue batch gates on clippy for `x86_64-pc-windows-gnu`; `just cross-clippy` runs it locally.
- In the merge queue, `cross-compile.yml` runs the full test suite on Windows (`Tests (Windows)`) when a batch changes `Cargo.toml`, `Cargo.lock`, `build.rs`, `rust-toolchain.toml`, a member's `Cargo.toml`, or `.github/workflows/cross-compile.yml`.
- `aarch64-unknown-linux-gnu` and `aarch64-apple-darwin` clippy run nightly in `nightly-stress.yml` (auto-filing `investigate` issues on failure). On a PR (non-gating), `cross-compile.yml` runs Windows tests plus both `aarch64` clippy jobs when any of the files above change, when the PR has the `cross-compile` label, or when dispatched with `gh workflow run cross-compile.yml --ref <branch>`.
- Add the `cross-compile` label when a change touches `unsafe`/FFI, `cfg(target_os)`/`cfg(windows)`/`cfg(unix)` branches, filesystem paths, process spawning, signals or permissions.
- To run code on real Windows, use the VM harness: [docs/runbooks/windows-harness.md](docs/runbooks/windows-harness.md).

## Code Standards

### Quality Gates

Do not bypass the hooks: `--no-verify` is forbidden. If a hook fails, fix the issue.

**pre-commit (<10s)**, on what is staged:
- `gitleaks` staged secret scan (`gitleaks protect --staged --no-banner --redact`).
- `rustfmt` and Prettier formatting on wholly-staged Rust and web files (including `web/scripts/**`), re-staged automatically without mutating unstaged edits. Partially-staged files are checked from the staged blob without touching disk and refused if unformatted.
- Offline `cargo deny check licenses bans sources` when a manifest (`Cargo.toml`, `Cargo.lock`, or `deny.toml`) is staged (needs `cargo install --locked cargo-deny`).
- Fixture tests for `scripts/ci-failures*` and `scripts/stress-issues*` when those scripts are staged.
- Blocks `dbg!()` and `#[allow(...)]` in staged Rust diffs (`ACMR`).

**commit-msg** and **post-commit**:
- `commit-msg` advises on subject style (warns on >72 chars, trailing period, or missing conventional prefix) and fails only if a non-merge subject is under 10 characters.
- `post-commit` auto-commits changes inside `specs/` to its local-only git repo (`sync: <subject>`) when `specs/.git` exists.

**No `pre-push` hook:** pushing is instant, and the merge queue is the single blocking gate. While iterating, run only the narrow test for what you changed (`just test-crate <crate> <filter>`, `cd web && npx vitest run <file>`, or `just web-e2e-visual` on demand when editing styles); `just shear` verifies the pinned `cargo-shear` version and checks unused dependencies locally (it does not install `cargo-shear`).

**Check recording**: when a machine has the `check-run` recorder on `PATH`, the `pre-commit` hook and the `just` recipes that run a check, test suite or build report each run to it under the check's id, with `CHECK_RUN_STAGE` set to `commit` or `manual` (the default for a recipe run by hand). The CI steps that map to each id and the damage level of each part of the product are in `check-runs.toml`, along with the checks whose kind or paths differ from what the recorder works out from the id and the directory the check ran in. The hook calls `check_run <id> <command>` and the recipes call `scripts/record-check <id> -- <command>`; with no recorder installed both run the command as it is. A new check gets an id; it needs an entry in `check-runs.toml` only when its kind is not clear from the id or it reads fewer paths than its directory.

| Stage | Runs on | What it runs |
|-------|---------|--------------|
| pre-commit | every commit (<10s) | `gitleaks` staged secret scan, wholly-staged Rust/web formatting (including `web/scripts/**`), offline `cargo deny check licenses bans sources` on staged manifests, `ci-failures`/`stress-issues` fixture tests when staged, `dbg!()` and `#[allow(...)]` staged-diff blocks (`ACMR`) |
| commit-msg / post-commit | every commit | Subject length/style check (fails only under 10 chars); auto-syncs local `specs/` repo if present |
| Push | every push (instant) | No `pre-push` hook |
| PR (`ci.yml`) | every push to a PR | `Changes` diff check only; `CI gate` passes immediately so the PR can enter the merge queue |
| Merge queue (`ci.yml`) | every batch (~4–6m) | Build-once `web/dist` artifact fanned out to Rust (`fmt --check`, Linux + Windows `clippy`, `cargo shear`, `cargo-nextest`, `ts-rs` generated types) and Web (`format:check`, `lint`, `svelte-check` + SW `tsc`, `vitest`, `@critical` Playwright smoke with zero inline `axe-core`); conditional Windows tests (`Cargo.toml`, `Cargo.lock`, `build.rs`, `rust-toolchain.toml`, member manifests, `cross-compile.yml`), Docker source build (`docker/`), and `actionlint` (`.github/workflows/`) |
| Nightly (`nightly-stress.yml`) | `main`, 07:23 UTC | Shared `web/dist` build; Rust stress (3 rounds under CPU load); `rust-nightly-audit` (`cargo deny check advisories`, `rustdoc -D warnings`, Pebble Docker tests, `scripts/check-crate-isolation.sh` on `lab-runners-fast`); `cross-clippy-linux` + `cross-clippy-macos`; 1× full Playwright regression (2 shards) + standalone `e2e:a11y` sweep. Auto-files `investigate` issues on failure; gates nothing |
| Release (`release.yml`) | a `v*` tag | Verifies non-`-test` tag is on `origin/main` (already gated), builds `web/dist` once, builds cross-platform binaries (+ macOS chat app when `mac/` changed) and Docker image, publishes GitHub Release only after Docker succeeds |

`CI gate` is the only required check. After a red run, `just ci-failures` lists every failure with `touched` and `likely flake` flags; [docs/runbooks/ci.md](docs/runbooks/ci.md) explains them.

### Style

- **Error messages**: lowercase, no trailing period, with context (`"failed to parse config at {path}"`, not `"parse error"`)
- **No silent failures**: every error is visible to the user, not buried in debug logs
- **Comments**: clear the bar — only document specific facts about external systems not under our control or interface contracts at public/opacity boundaries not expressed by types; no narrating code, bug history, or design rationales
- **Visibility**: private-first; add `pub(crate)` or `pub` only when needed
- **Async-first**: sync only for trivial or CPU-bound work

### Testing

Tests are required for new functionality.

- **Unit tests** go in `#[cfg(test)] mod tests` at the bottom of the file.
- **Integration tests** are modules of the one test binary in `tests/it/`: add a file and a `mod` line in `tests/it/main.rs`. Modules share a process, so a test never changes environment variables, the current directory or the global tracing subscriber. Member crates have no `tests/` directory; tests spanning several crates are `it` modules.
- **Filters** match a test's path, and a member crate's paths start below the crate: `residuum-memory`'s search tests are `search::tests::…`, so run them with `just test-crate memory search::`, not `just test memory::`.
- **Shared helpers** live in the lowest crate that can hold them, in a `testing` module behind that crate's `test-support` feature.
- **Golden files** in `crates/tools/golden/` hold the default agent's system prompt and tool list as the model receives them, so a change to prompt or tool text shows up as a diff in review. When you change that text on purpose, run `just golden-update` and commit the rewritten files with the change.

#### Waiting in tests

A test waits on the event it checks, never on elapsed time: a duration that holds on an idle machine fails when several builds share it. Fix a flaky test by making it wait on an event the code exposes (adding the signal when there is none), never by widening a timeout, adding a sleep, or rerunning.

Test code waits through `residuum_core::testing::{wait, gate, clock}` and `residuum_bus::testing`, never `tokio::time::sleep`, `tokio::time::timeout`, `std::thread::sleep` or wiremock's `set_delay`. A source scan (`testing::source_scan`) enforces this, with a tiny permanent exemption list in `src/testing/source_scan.rs` (`WALL_CLOCK_ALLOWED`).

| You need… | Use |
|---|---|
| Something to arrive on a channel or watch | `wait::next`, `next_matching`, `next_where`, `watch_until`; `residuum_bus::testing::next_event` for a bus subscriber; `wait::until` to poll state with no channel |
| A state to last while you look at it | Hold the call at a `gate::Gate`: `until_held(1)`, look, `release(1)`. `GatedModel` / `GatedProvider` and the scripted stream's `Step::Hold` gate the model |
| Background work to have happened | The signal the code gives for it; add one if there is none |
| Something *not* to happen | A positive sync point first (`bus_barrier`, a sentinel file, a stop, a pending count at zero), then `wait::drain` or the current state |
| Timer-driven code with no real I/O | `#[tokio::test(start_paused = true)]` with `clock::elapse`; `clock::within` to check something doesn't complete |
| A child-process timeout to fire | Real clock until the child shows it started, then `tokio::time::pause()` and `advance` past the timeout |

Every wait runs under `wait::HANG_GUARD`, the suite's only deadline; don't shorten it or add another. Don't leave a paused clock running on its own while a child process runs: on Windows a blocking pipe read holds the clock still.

Write fake executables with `residuum_core::testing::script::write_executable`. Writing and executing a script in-process fails with "Text file busy" when another test thread forks at the wrong moment; the source scan rejects `chmod` and execute-bit modes in test code.

Use `just stress <filter>` (`-p residuum-<crate>` for a member) on demand to prove a flaky-test fix under load; routine stress runs happen in the nightly schedule (which files each failure as an `investigate` issue titled `Nightly stress: <test>`), not before pushing. A failure under load only means the test waits on time.

#### Lints in tests

- `clippy.toml` allows `unwrap`, `expect`, `panic` and `dbg!` in `#[cfg(test)]` and `#[test]` code. Don't add `#[expect]` for them there: it's never fulfilled and fails the build.
- Code behind `#[cfg(any(test, feature = "test-support"))]` is production code to `cargo clippy --all-features`, so it needs `#[expect(clippy::…, reason = "test-support helper: …")]`.
- `tests/it/` modules need `#![expect(clippy::tests_outside_test_module, reason = "...")]`, and their top-level helpers need their own suppressions.

### Lint Denials

The lint table is `[workspace.lints]` in the root `Cargo.toml`; every crate inherits it with `[lints] workspace = true`. Clippy pedantic is on, with a long deny list. The ones you'll meet most:

- `unsafe_code` (`deny`, not `forbid`, so a genuine FFI boundary can carry a scoped `#[expect]`)
- `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `dbg_macro`, `exit`
- `indexing_slicing`, `string_slice`
- `missing_errors_doc`, `missing_panics_doc`, `must_use_candidate`
- `print_stderr` (residuum is a daemon; diagnostics go through `tracing`)
- `allow_attributes`: use `#[expect(lint, reason = "...")]`, never `#[allow]`

Lint levels are not relaxed without the maintainer's approval.

## Workspace layout

One Cargo workspace. The root `Cargo.toml` is the workspace manifest and the `residuum` package: the library, the binary, `build.rs`, the embedded `web/dist` and the integration tests. The lower layers are member crates in `crates/<dir>/`, named `residuum-<dir>`. `cargo build`, `cargo test` and `cargo clippy` from the root cover every package; `-p residuum-<dir>` narrows to one.

### The crates

| crate | holds | depends on (besides core and config) |
|---|---|---|
| `residuum-core` | filesystem and spawn utilities, `time`, diagnostics, `build_info`, `process`, shared test helpers | — |
| `residuum-config` | config loading and resolution, the secret store, `agent_keys`, `WorkspaceLayout`, `channels` | core only |
| `residuum-skills` | the skill index, `SKILL.md` parsing, skill state | — |
| `residuum-inference` | providers, failover, embeddings, the System One client, tool-call result types | — |
| `residuum-tracing-service` | OTEL trace export, sanitizing, bug reports | — |
| `residuum-memory` | observer and reflector, search, vector and episode stores, the wiki index | inference |
| `residuum-mcp` | the MCP client and server registry | inference |
| `residuum-net` | `tunnel`, `remote_access`, `pairing`, `workbench`, shared request guards | — |
| `residuum-bus` | the topic broker and the payloads it carries | inference, memory |
| `residuum-workspace` | identity files, bootstrapping, team files, the change feed, `inbox` | bus, inference, mcp |
| `residuum-checkpoints` | the workspace checkpoint history | bus, workspace |
| `residuum-protocol` | WebSocket frames and their conversions from bus events | bus, inference, workspace (and not core or config) |
| `residuum-proactivity` | `pulse` (heartbeats) and `actions` (scheduled actions) | bus |
| `residuum-notify` | notification channels (ntfy, webhook, inbox, native macOS/Windows) and their router | bus, workspace |
| `residuum-agent` | the turn loop, context assembly, the `Tool` trait and registry, `subconscious` | bus, inference, memory, mcp, skills, workspace |
| `residuum-background` | agent sessions, agent messaging, the team router, the session tool factory trait | agent and most layers below |
| `residuum-a2a` | the A2A listener, caller keys, agent cards, outbound client, `diagnostics_dispatch` | agent, background, proactivity, net, … |
| `residuum-tools` | the agent's tools, their registration, the main and session registries | a2a, background, agent, … |
| `residuum-interfaces` | the Discord, Telegram and Teams adapters, webhooks, Teams app setup | background, net, … |
| `residuum-hub` | the agent host, the hub's HTTP app and web routes, `launch`, `update`, `features`, `config_watcher` | interfaces, a2a, protocol, … |
| `residuum-gateway` | a running agent's event loop, startup, reload, routes and WebSocket; `GatewayLauncher` | every other member |
| `residuum` (root) | the binary, `commands`, `daemon`, `wiring`, `logging`, `setup_wizard`, `BUILD_INFO`, the facade, the source and manifest scans | every member |

Each crate's `Cargo.toml` is the full, exact list of what it depends on.

### Dependency rules

- **Dependencies point down.** No member depends on the root or a crate above it. Shared code lives in the lowest crate that uses it. When a lower crate needs something from above, it takes a trait or a parameter (inference's `NoticeSink`, which the bus implements).
- **No cycles, dev-dependencies included.** Cargo accepts a dev-dependency cycle silently and compiles the crate twice, so its types stop unifying.
- **`test-support` is enabled only from `[dev-dependencies]`**, never from `[dependencies]`, a target table or a `[features]` entry, so no test helper reaches the release binary. (A crate's own `test-support` may turn on a dependency's, as inference's turns on `residuum-core/test-support`.) A package that depends on a crate with `test-support` turns it on in its `[dev-dependencies]`.
- **`test-support` code compiles two ways**: with the feature in other crates' tests, and with `cfg(test)` in its own. An external crate it needs is declared both as an optional dependency the feature enables and in `[dev-dependencies]` (see config's `tempfile`).
- **Every external dependency is declared once**, in `[workspace.dependencies]`, and named `{ workspace = true }` in each package, adding features where needed. Members are declared with a path and a version (`deny.toml` rejects a path without one). Target-specific dependencies go in each crate's target table.
- **Every member** inherits `version`, `edition`, `license` and `publish`, sets `[lints] workspace = true`, is named `residuum-<dir>` with a lowercase-and-hyphens `<dir>`, and sets no `[lib] name` (the default log filter `residuum=debug` matches library names starting with `residuum_`).
- **A test binary that builds an HTTP client installs the TLS provider**: reqwest panics with "No provider set" otherwise. Such a crate includes `crates/core/src/testing/crypto.rs` by `#[path]` under `#[cfg(test)]`, dev-depends on `ctor` and `rustls`, and lists them in `[package.metadata.cargo-shear] ignored`, because `cargo shear` can't see a use in a file included from another crate.
- **Dependencies are used or removed.** `cargo shear` fails on unused entries and unlinked source files. A use it can't see goes in `[package.metadata.cargo-shear] ignored` with a comment saying why.
- **Files outside a crate.** A file a member embeds from outside its own directory and outside `assets/` (`residuum-net` embeds `web/src/styles/tokens.css`; `residuum-hub` embeds `web/app-shell-csp.txt` and, in a test, `.github/workflows/release.yml`) needs an entry in `RUST_PATHS_RE` in `.github/workflows/ci.yml`, or CI runs no Rust checks for a change to it alone. `testing::source_scan` (`files_embedded_from_outside_a_crate_run_its_checks`) fails, saying what to add, when an entry is missing.

### Where the rules are enforced

- `testing::manifest_scan` (a root test) reads every manifest and fails, naming the file and key, on a broken naming, inheritance, `test-support`, or cycle rule. It runs in the root test suite in the merge queue (or locally via `just test testing::manifest_scan`).
- `testing::source_scan` covers `src/`, `tests/` and every member: test waits, executable scripts, bare spawns, unordered collections in request assembly, build-version reads outside `src/lib.rs`, CLI no-proxy clients, and files embedded from outside a crate.
- Nightly's `rust-nightly-audit` job (`scripts/check-crate-isolation.sh`, on `lab-runners-fast`; runnable locally with `just crate-isolation`) checks each member alone, and the root without dev-dependency features, so a crate that compiles only because another enables a feature for it fails.

A new member needs: its `Cargo.toml` written to these rules, an entry in `[workspace.dependencies]`, dependency lines in the crates that use it, its alias in `src/lib.rs`, its line in `docs/systems-usage/hub.md` ("Logging"), and the `RUST_PATHS_RE` entry above for any file it embeds from outside.

### The root facade

`src/lib.rs` gives each member crate, or each module of one the root names on its own, one alias: `pub use residuum_memory as memory;`, `pub use residuum_config::agent_keys;`.

- A name at the root is either a local module or exactly one alias. Aliases name a whole crate or a whole module, never a single item, and nothing glob-imports another crate (a local item silently shadows a glob).
- Root code names members' items through the aliases (`crate::memory::…`, `crate::agent_keys::…`). Core's `testing` has no alias because the root has its own `testing`, so root tests write `residuum_core::testing::…`.
- Member crates name each other by crate (`residuum_config::Config`).
- Every alias is `pub`. A module only tests use gets no alias; tests name its crate directly (`residuum_net::workbench`).

### Public API

1. A crate's API is what its `lib.rs` exports. A module is public only when callers name it as a namespace (`residuum_config::paths`) or the language needs a path (a serde `with` module); inside it, only items used across the boundary are `pub`.
2. Prefer moving code to the crate that uses it over widening an item for one caller.
3. No blanket `pub` to get the build through.
4. Types with invariants keep private fields and offer methods. Plain data types (serde payloads, config, protocol and status types) have `pub` fields.
5. An item that moves crates keeps its visibility and is not re-exported from its old home; callers import it from the new path.
6. A `#[cfg(test)]` item another crate's tests use becomes `#[cfg(any(test, feature = "test-support"))] pub`. Production code is never put behind the feature.
7. A newly public item gets `# Errors`, `# Panics` and `#[must_use]` as the lints ask.

When the compiler says an item is private to the crate that needs it, take the first that applies:

1. **Move the caller's code in** when it only uses the item to reach the crate's internals; it becomes a function of the lower crate and the item stays private.
2. **Make a field `pub`** on a plain data type.
3. **Add a getter** for a field of a type with invariants; writes go through a method that keeps the invariant.
4. **Make the item `pub`** at the narrowest path, re-exported from the crate root or a public namespace module.
5. **A test-only item** follows rule 6 above.

A PR that widens items lists each one in its description: path, kind, which step applied, and its callers outside the crate.

## Releases

Releases use [CalVer](https://calver.org/), `YYYY.0M.0D` (e.g. `v2026.03.02`), with `-2`, `-3` for same-day follow-ups. Pushing a matching tag builds the cross-platform binaries and creates the GitHub release. The `Cargo.toml` version is independent of release tags.

## Architecture

[docs/systems-usage/](docs/systems-usage/) is the authoritative reference for how each subsystem works. [docs/design-philosophy.md](docs/design-philosophy.md) covers the principles behind it, and [docs/](docs/) describes the rest of the documentation. Maintainer operations are in [docs/runbooks/](docs/runbooks/).

## License

By contributing, you agree that your contributions will be licensed under the MIT License.
