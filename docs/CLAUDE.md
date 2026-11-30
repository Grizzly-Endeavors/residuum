# docs/

## Layout

| Directory | Holds | Trust |
|-----------|-------|-------|
| `systems-usage/` | How each system is intended to work, for both the agent and the user | **Authoritative.** Keep current with the code. |
| `guides/` | Task-oriented walkthroughs — how to accomplish something end to end | Current. |
| `design/` | Designs for work that is not built yet | Current intent, not current behavior. |
| `runbooks/` | Maintainer operations: build dirs, CI and the `main` ruleset, the Windows VM | Current. |

`design-philosophy.md` sits at the top level: it describes durable principles rather than any particular implementation.

## Where things go

- A system's behavior changed → update the matching file in `systems-usage/`, and its mirror under `assets/bundled-skills/residuum-system/references/`.
- Writing up work that hasn't been built → `design/`. Delete the design doc once the work ships and `systems-usage/` describes the result (git holds history).
- A document no longer describes the system → delete it cleanly rather than annotating or archiving it.

Documents describe the system as it is now. Do not leave point-in-time content — migration narration, "this replaces", or dated status notes — in live documentation.

## Other current references

- `assets/bundled-skills/residuum-system/references/` — bundled skill references, shipped in the binary and kept in sync with `systems-usage/`
- The code itself
