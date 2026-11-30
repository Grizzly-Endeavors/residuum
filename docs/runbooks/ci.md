# CI maintenance

## Pipeline architecture

Checks run once at their stage:

- **`pre-commit` (<10s):** `gitleaks` staged secret scan, wholly-staged Rust/web formatting (including `web/scripts/**`, never mutating unstaged edits), offline `cargo deny check licenses bans sources` on staged manifests, `scripts/ci-failures*` and `scripts/stress-issues*` fixture tests when staged, and `dbg!()` / `#[allow(...)]` staged-diff blocks (`ACMR`). No `pre-push` hook: pushing is instant.
- **Merge queue (`ci.yml` → `CI gate`, ~4–6m):** builds `web/dist` once (`Web Build`) and fans out the `web-dist` artifact to Rust (`fmt --check`, Linux + Windows `clippy`, `cargo shear`, `cargo-nextest`, `ts-rs` generated types) and Web (`format:check`, `lint`, `svelte-check` + SW `tsc`, `vitest`, `@critical` Playwright smoke with zero inline `axe-core`), plus conditional Windows tests (on `DEPS_PATHS_RE` changes), Docker source build (`docker/`), and `actionlint` (`.github/workflows/`). On PR events, `ci.yml` runs only `Changes` and passes `CI gate` immediately.
- **Release (`release.yml`):** verifies non-`-test` tags are ancestors of `origin/main` (already cleared `CI gate`), builds `web/dist` once, builds cross-platform binaries (+ macOS chat app when `mac/` changed) and the multi-arch Docker image, and creates the GitHub Release only after Docker succeeds.
- **Nightly (`nightly-stress.yml`, 07:23 UTC on `main`):** builds `web/dist` once, then runs `rust-stress` (3 rounds under CPU load), `rust-nightly-audit` (`cargo deny check advisories`, `rustdoc -D warnings`, Pebble Docker tests, `scripts/check-crate-isolation.sh` on `lab-runners-fast`), `cross-clippy-linux` (`aarch64-unknown-linux-gnu`), `cross-clippy-macos` (`aarch64-apple-darwin`), and `web-nightly` (1× full Playwright `e2e:fast` across 2 shards + standalone `e2e:a11y` on shard 1). Every failure auto-files or updates an `investigate` issue via `scripts/stress-issues.sh`.

## The `main` ruleset

`.github/rulesets/main.json` is the ruleset as it should be: it refuses pushes, force pushes and deletion of `main`, requires a PR, and merges only through the merge queue (up to five PRs per batch) once `CI gate` passes. A change made in the repository settings is lost at the next apply, so change the file.

Apply a change after its PR merges:

```bash
id=$(gh api repos/Grizzly-Endeavors/residuum/rulesets --jq '.[] | select(.name == "main") | .id')
gh api --method PUT "repos/Grizzly-Endeavors/residuum/rulesets/$id" --input .github/rulesets/main.json
```

A repository without the ruleset gets it with `gh api --method POST repos/Grizzly-Endeavors/residuum/rulesets --input .github/rulesets/main.json`. The flow also needs auto-merge allowed and head branches deleted on merge:

```bash
gh api --method PATCH repos/Grizzly-Endeavors/residuum -F allow_auto_merge=true -F delete_branch_on_merge=true
```

## Build caching on the runners

- The lab runners' `github-runner` image sets `RUSTC_WRAPPER=sccache` with an S3-compatible shared store. That configuration lives with the runner pools in grizzly-platform.
- `rust-checks.yml`, `nightly-stress.yml` (`rust-stress`, `rust-nightly-audit`, `cross-clippy-linux`, `cross-clippy-macos`), `release.yml` (`build`), and `cross-compile.yml` (`cross-check`) set `CARGO_INCREMENTAL=0`, because sccache does not cache incrementally compiled crates and CI checkouts are fresh anyway.
- Checkouts sit at the fixed path `/home/runner/_work/residuum/residuum`. **No CI job may set `CARGO_TARGET_DIR`**: sccache hashes its value, so a per-job target dir misses every crate.
- Local builds keep incremental compilation; reuse there comes from the build-dir pool ([build-dirs.md](./build-dirs.md)), not sccache.

The measurements behind these choices, and how to repeat them after an sccache upgrade, are in [docs/archive/sccache-workspace-caching.md](../archive/sccache-workspace-caching.md).

## Reading CI metrics

The `rust-lint` and `rust-test` job summaries print `sccache --show-stats`; `rust-test`, `Web Critical Smoke`, and `Web Nightly` shards also print a CPU table (`scripts/ci-cpu-report.sh`). Job summaries are not readable through `gh` or the API, so each table is also written to the job log between `===== BEGIN CI METRICS (<job>) =====` and `===== END CI METRICS (<job>) =====`:

```bash
gh run view <run-id> --log | sed -n '/BEGIN CI METRICS/,/END CI METRICS/p'
gh api repos/Grizzly-Endeavors/residuum/actions/jobs/<job-id>/logs   # one job
```

## `just ci-failures`

`just ci-failures [pr|branch|tag|commit]` lists every failure of the latest runs, grouped by job and step, including runs still in progress and, for a PR, its latest merge queue batch. Each failure is flagged:

- `touched` — the change edits a file the failure names.
- `seen elsewhere` — the same failure appeared on another branch or tag in the last 14 days.
- `likely flake` — not touched but seen elsewhere: check `main` before treating it as this change's.

Failed jobs' logs are cached under `target/ci-failures-cache/`. `just ci-failures-test` checks the log parser and batch selection against `scripts/ci-failures-fixtures/`.
