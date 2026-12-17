# Residuum — Visual System

Dark stone surfaces, one blue vein for accent and focus, and compact, quiet density. Grouping comes from surface tone and spacing rather than boxes. Color is spent on state: what is working, what needs the user, what failed.

## Tokens

Every value lives in `src/styles/tokens.css`, the only stylesheet allowed to spell out literal colors, font sizes, z-indexes, durations and easing curves. Stylelint enforces this for every other stylesheet and component. Reference tokens with `var(--…)`; if a value is missing, add a token rather than a literal.

| Family | Prefix | Examples |
|---|---|---|
| Colors | `--color-` | `--color-stone-2`, `--color-text-2`, `--color-vein-tint` |
| Floating shadow | `--shadow-float` | |
| Font families | `--font-` | `--font-ui`, `--font-code`, `--font-mark` |
| Type scale | `--font-size-`, `--font-weight-`, `--line-height-` | `--font-size-message`, `--font-weight-medium` |
| Radii | `--corner-` | `--corner-sm`, `--corner-lg`, `--corner-pill` |
| Spacing | `--space-` + pixels | `--space-8`, `--space-18` |
| Layout | `--layout-` | `--layout-rail-width`, `--layout-bottom-bar-offset` |
| Safe areas | `--safe-` + edge | `--safe-top`, `--safe-bottom` |
| Breakpoints | `--breakpoint-` | `--breakpoint-phone-max` |
| Stacking | `--z-` | `--z-drawer`, `--z-toast` |
| Motion | `--duration-`, `--ease-` | `--duration-fast`, `--ease-out` |
| Focus | `--focus-outline-` | `--focus-outline-width` |

The palette is fixed. Tints are the palette colors at an alpha (`color-mix`), never new hues.

## Surfaces and elevation

| Surface | Used for |
|---|---|
| `stone-0` | The page: main region, chat feed |
| `stone-1` | The rail, the context panel, cards and settings groups |
| `stone-2` | Wells inside those: the composer, the search field, code and step details |
| `stone-3` | Floating layers (menus, popovers, dialogs, the palette) and hover on stone-1 rows |
| `stone-4` | Hover and selected fills, mostly inside floating layers; toasts and tooltips |
| `input` | Text field fill |

- Borders appear only on controls (`control-border`) and on the hairlines between regions (`line`, `line-soft`). Cards and groups have no outline.
- Only floating layers carry `--shadow-float`, plus the context panel while it floats at medium widths. Modal layers sit on `--color-scrim`.
- Tints mark state: `vein-tint` for the selected row, `vein-faint` for informational banners and pills, `moss-tint` for the user's messages, `err-tint` for problem rows and banners.

## Color and contrast

`src/styles/contrast-pairs.ts` declares every allowed foreground/surface pair, and `tokens.test.ts` checks each against WCAG AA: 4.5:1 for text, 3:1 for large text, glyphs and control boundaries. A pair that is not declared is not allowed, even if it happens to pass.

- `text` and `text-2` sit on any stone surface.
- `text-3`, `vein` as text, `vein-bright`, `moss-text` and `err-text` sit on `stone-0` to `stone-3` and the input fill, never on `stone-4`. `text-3` is the dimmest text and the placeholder color.
- White (`on-accent`) sits only on `vein-dim` and `vein-hover`, so primary buttons fill with `vein-dim`. A solid count badge is `stone-0` on `vein-bright`.
- On a tint, text uses only `text`, `text-2` or `vein-bright`; selected rows label in `vein-bright`. Over `stone-4`, a tint takes `text` and `vein-bright` only.
- Icons, status marks and the focus outline may use any text color on any surface.
- Field boundaries use `control-border` at rest, `vein` when focused and `err` when invalid.

## Type

Onest for all UI and message text, JetBrains Mono only for code, file paths and ids, Cinzel only in the wordmark. The fonts are bundled (`src/styles/fonts.css`) and load only weights 400, 500 and 600 (Onest), 400 and 500 (JetBrains Mono) and 500 (Cinzel); any other weight is synthesized, so don't use one.

| Role | Size | Weight | Line height | Used for |
|---|---|---|---|---|
| Title | `title` 20px | semibold | `tight`, 27px | Page and settings-section titles |
| Heading | `heading` 17px | semibold | `tight`, 23px | Section headings, dialog and state-card titles |
| Message | `message` 15px | regular | `message`, 25px | Chat messages and agent prose |
| UI | `ui` 14px | regular or medium | `ui`, 21px | Default text, controls, labels |
| Secondary | `sm` 13px | regular to semibold | `ui`, 20px | Rows, rail places, section labels on pages, help text |
| Meta | `xs` 12px | regular | `ui`, 18px | Timestamps, counts, group labels |
| Code | `code` 0.86em inline, `xs` in blocks | regular or medium | inherited, at its own size | Code, paths, ids |

Line heights are leading factors (`--line-height-tight` 1.35, `--line-height-ui` 1.5, `--line-height-message` 1.65) set via `--leading`, never raw `line-height`. Base styles round each element's line box to whole pixels because WebKit's scroll anchoring moves in whole pixels and jitters back and forth on fractional line growth; Stylelint rejects raw `line-height` outside base styles.

The wordmark is Cinzel 500 in capitals with wide letter spacing, next to the `mark` icon in `vein`. Nothing else uses Cinzel or capitals.

## Shape, density and layout

- **Radii & spacing:** `corner-sm` (6px) for controls and rows, `corner-md` (8px) for list items and small cards, `corner-lg` (12px) for groups, panels and floating layers, `corner-pill` for badges and pills. Use the `--space-` scale.
- **Density & touch targets:** compact 32px rows and buttons on desktop; at phone width interactive controls grow to `--layout-touch-target` (44px) and text fields use `--font-size-field-phone` (16px) so iOS doesn't auto-zoom.
- **Breakpoints:** phone `≤760px` (bottom bar + full-screen panel sheet), medium `761–1180px` (context panel floats over main), wide `≥1181px` (panel sits beside main). Viewport `@media` queries use only these shell breakpoints (enforced by Stylelint); component responsiveness uses container queries.
- **Safe areas:** viewport uses `viewport-fit=cover`; edge-pinned surfaces read `--safe-top`/`--safe-right`/`--safe-bottom`/`--safe-left`, never `env()` directly.
- **Reading measure & stacking:** conversations cap at `--layout-reading-width` and Home at `--layout-home-width`. Stacking order, bottom to top: `base`, `sticky`, `panel`, `drawer`, `overlay`, `palette`, `toast`.

## Motion

Motion answers what the user did and shows what changed.

- `--duration-fast` (150ms) for hover, press and color; `--duration-base` (200ms) for elements entering, leaving, expanding or moving (both `--ease-out`); `--duration-swap` (120ms) for cross-fading content inside a stationary frame.
- Continuous indicators use their own tokens (`spin`, `pulse`, `blink`). Nothing moves on its own otherwise: no ambient drift, no staggered entrances, no decorative texture.
- Under `prefers-reduced-motion`, a global rule in `src/styles/ui-base.css` completes all animations and transitions immediately (and scripted feed scrolls jump directly).

## Icons and primitives

- **Icons:** `Icon` from `src/lib/icons` renders on a 24-unit grid with a 1.6-unit stroke, round caps/joins, `currentColor`, and `aria-hidden` (parent button/text carries the accessible label).
- **Primitives:** build surfaces from `src/lib/ui` rather than ad-hoc controls. View every primitive and state live at `/dev/gallery` (`just web-mock`, compiled out of production builds).
