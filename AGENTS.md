# AGENTS.md | Residuum - Personal Agent Framework

Repo-specific rules for coding agents working in Residuum; `CLAUDE.md` imports this file. Shared operating philosophy, error-handling discipline, comment bar, and commit rules live in `~/Projects/AGENTS.md` and apply in full. [CONTRIBUTING.md](./CONTRIBUTING.md) has the deeper reference.

## Key References

- [Design Philosophy](./docs/design-philosophy.md) — durable product principles, including visibility, recovery, and avoiding unmotivated guards
- [Systems Usage](./docs/systems-usage/) — authoritative reference for how each subsystem works today
- [Guides](./docs/guides/) — task-oriented walkthroughs
- [Design](./docs/design/) — active designs for unbuilt work (deleted once shipped; git holds history)
- [Hub](./docs/systems-usage/hub.md) — one process hosts every agent; `~/.residuum/` holds `hub/`, shared `team/`, and one directory per agent
- [Workspace layout](./CONTRIBUTING.md#workspace-layout) — member crates, dependency rules, and invariants
- [Runbooks](./docs/runbooks/) — build dirs, CI and the `main` ruleset, Windows VM harness

**Web interface:** the Residuum web app lives in `web/` (Svelte 5 SPA); see [web/CLAUDE.md](./web/CLAUDE.md). Do not confuse it with `relay/web/`, the marketing site in a separate repository.

## Workspace & Build

One Cargo workspace: root `Cargo.toml` is the workspace manifest and the `residuum` package (binary, CLI, daemon, embedded `web/dist`, integration tests), and member crates live in `crates/<dir>/` named `residuum-<dir>`. Dependencies point down only.

- **Direct crate names everywhere:** both root and member crates import members by crate name (`residuum_memory::…`, `residuum_config::Config`); there is no root facade in `src/lib.rs`.
- **Debug/test builds need no web build:** `build.rs` does not require `web/dist` for debug or test builds; run `just web-build` only for release builds or serving the real UI.
- **Target dir pool:** Rust builds lease a warm target dir via `target-pool` on `PATH` ([docs/runbooks/build-dirs.md](./docs/runbooks/build-dirs.md)); use `just clean`, never `cargo clean`, in the main checkout.

## Commands

`just` lists every recipe. While iterating, run only the narrow check for what you changed; let `pre-commit` and the merge queue run the full gate.

| Command | What it does |
|---|---|
| `just test-crate <crate> <filter>` | Targeted tests for one member crate (uses `cargo-nextest` when installed) |
| `just test <filter>` | Targeted root or workspace tests |
| `npx vitest run <file>` | Targeted Vitest unit/component test (run from `web/`) |
| `just web-e2e-visual` | On-demand Playwright visual comparisons in Docker when editing styles |
| `just types` | Regenerate `web/src/lib/generated/` TypeScript types after changing an exported Rust type |
| `just golden-update` | Regenerate `crates/tools/golden/` after intentional prompt or tool-list changes |
| `just cross-clippy` | Clippy for Windows (`x86_64-pc-windows-gnu`) from Linux |
| `just stress <filter>` | Prove a flaky-test fix locally (`cargo nextest run --stress-count 5`) |
| `just check` | Optional local aggregate (web checks, Rust checks, `actionlint`); not required before pushing |

## Hooks, CI & Releases

Install hooks with `just hooks`.

- **`pre-commit` (<10s, only git hook):** runs `gitleaks` on staged additions, formats wholly-staged Rust and web files (and rejects unformatted partially-staged files without touching unstaged edits), runs offline `cargo deny check licenses bans sources` on staged manifests, and blocks `dbg!()` and `#[allow(...)]` in staged Rust diffs (`ACMR`). There is no `pre-push`, `commit-msg`, or `post-commit` hook.
- **Merge queue (`ci.yml` → `CI gate`):** the single blocking gate. Builds `web/dist` once and fans it out to Rust (`fmt --check`, Linux + Windows `clippy`, `cargo shear`, `cargo-nextest`, `ts-rs` generated types) and Web (`format:check`, `lint`, `svelte-check` + SW `tsc`, `vitest`, `@critical` Playwright smoke with zero inline `axe-core`), plus conditional Windows tests, Docker build, and `actionlint`.
- **Nightly (`nightly-stress.yml`, `Nightly` workflow):** runs off the critical path on `main` (no nightly stress job) — `rust-nightly-audit` (`cargo deny check advisories`, `rustdoc -D warnings`, Pebble Docker tests, `scripts/check-crate-isolation.sh`), `aarch64` Linux/macOS clippy, and 1× full Playwright regression + standalone `e2e:a11y`, filing `Nightly failed: <job>` `investigate` issues on failure.
- **Inspecting red CI:** use `gh run view <id> --log-failed` (there is no `ci-failures` script). Fix failures caused by your change; file or update an `investigate` issue for unrelated flakes.
- **Releases:** CalVer (`YYYY.0M.0D`) tags such as `v2026.03.02` (`-N` for same-day follow-ups); `Cargo.toml` version is independent.

## Cross-Platform & Lints

Releases target Linux x86_64/aarch64, macOS aarch64, and Windows x86_64 (`x86_64-pc-windows-gnu`). Use `std::ffi::c_char` in FFI signatures (never `i8`/`u8`), run `just cross-clippy` when touching platform code, and add the `cross-compile` PR label for `unsafe`/FFI, `cfg(target_os)`/`cfg(unix)`, paths, process spawning, signals, or permissions. Real Windows testing: [docs/runbooks/windows-harness.md](./docs/runbooks/windows-harness.md).

`rust-toolchain.toml` pins Rust; bumping it is its own PR. `[workspace.lints]` in root `Cargo.toml` enforces production safety denies including `unsafe_code`, `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `string_slice`, `todo`, `unimplemented`, `dbg_macro`, `exit`, `print_stderr` (daemon diagnostics go through `tracing`), and `allow_attributes`. `missing_errors_doc`, `missing_panics_doc`, `tests_outside_test_module`, `must_use_candidate`, `missing_assert_message`, `too_many_lines`, and pure-style restriction lints are not denied.

- Suppress with scoped `#[expect(lint, reason = "...")]`, never `#[allow]`.
- `unwrap`, `expect`, `panic`, and `dbg!` are already allowed in `#[cfg(test)]`/`#[test]` by `clippy.toml` (adding `#[expect]` there fails as unfulfilled); `#[cfg(any(test, feature = "test-support"))]` compiles as production code and needs its own `#[expect]`.

## Testing & Design Philosophy

- Unit tests live in `#[cfg(test)] mod tests` at the bottom of the file; cross-crate integration tests are modules in `tests/it/` (shared process — never mutate env vars, cwd, or the global tracing subscriber).
- Member test filters start below the crate (`just test-crate memory search::`); shared test helpers live in `crates/*/src/testing` behind `test-support` (enabled only from `[dev-dependencies]`).
- Tests wait on events via `residuum_core::testing::{wait, gate, clock}` and `residuum_bus::testing` (enforced by `testing::source_scan`), never on elapsed time; prove flaky-test fixes locally with `just stress <filter>`. Web test boundaries live in [web/CONTRIBUTING.md](./web/CONTRIBUTING.md#testing).
- **Design philosophy:** make failures visible, degraded/recoverable, and interruptible before adding hard caps or guards — see [docs/design-philosophy.md](./docs/design-philosophy.md).

## Debugging & Git Workflow

- **Logs & tracing:** configured in `hub/config.toml` (`[tracing] log_level`, default `debug`, overridden by `RUST_LOG` using crate targets like `residuum::daemon=trace` or `residuum_memory=trace`). Inspect with `residuum logs [--watch] [--level warn] [--agent <name>] [--module <m>]`, manage export with `residuum tracing status | otel add <url> | dump | stream start|stop | sanitize on|off | error-reporting on|off`, or capture a trace with `residuum bug-report -m "description"`.
- **Merge queue only:** never push to `main`, merge locally, or use `gh pr merge --admin` unless Bear explicitly asks for that specific merge. Put `closes #N` in the PR body (the queue writes the merge commit), enqueue with `gh pr merge <n> --auto`, and wait until `gh pr view <n> --json state` reports `MERGED`.
- **Ejected or fork PRs:** an ejected PR stays out until re-enqueued after fixing the failure (`gh run view <id> --log-failed`) and pushing. Fork PRs run no checks until enqueued — read the full diff before enqueueing a fork PR.
