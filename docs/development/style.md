<!-- verified: a253fd9 | sources: src/tokens.css, src/styles.css, src/settings-modal.css, src/settings-search.js, src/color-picker.js, src/tooltip.css, src/keywords.css, src/faces.css, src/albums.css, src/duplicates.css, src/histogram.css, src/map-mode.css, src/list-view.css, src/semantic.css, src/find-raw.css, src/format-filters.css, src/author-filters.css, src/author-rights.css, src/raw-settings.css, src/shooting-filters.css, src/privacy.css, src/batch-rename.css, src/date-edit.css, src/gear-edit.css, src/import-view.css, src/destination-picker.css, src/stats.css, src/timeline-scrubber.css, src/undo.css, src/setup-wizard.css, index.html, src/app-fonts.js -->
# Style and UI conventions

Full custom-property table, z-index stack, and stylesheet section map live in `generated/css.md` (search it, never copy it). Grid pixel-layout invariants: `AGENTS.md` §5.A / §7 and `modules/grid-and-viewer.md`.

## Stylesheets and load order

Strict import order in `src/main.js`: `tokens.css` → `styles.css` → `settings-modal.css` → per-feature CSS (imported by each feature JS module so Vite bundles it conditionally).

- **`src/tokens.css`**: **single source of truth for theme & typography tokens** (`:root` dark base + the **only** `:root[data-theme="light"]` block in the app). Never add `:root[data-theme="light"]` in feature stylesheets — add a token here instead.
- **`src/styles.css`**: bundled `@font-face` rules (Fredoka, Inter, Manrope, Geist, Raleway from `src/assets/fonts/`, offline), Lucide-style toggle switches (`<input type="checkbox">`, opt out via `.native-checkbox`) and radios, shared primitives (`.btn-*`, `.close-x`, `.ui-tabs`/`.ui-tab`, `.segmented-control`/`.segmented-full`, `.ui-list-box`/`.ui-pager`, `.grid-banner`/`.grid-banner-text`), title bar, toolbar, sidebar (`.sidebar-block-*`, `.sidebar-search*`), filter accordion, grid, preview (shared vertical split for Map/List modes), fullscreen, modals, toasts, context menu.
- **`src/settings-modal.css`**: Settings modal layout, single-level `.settings-section` cards, header live search (`.settings-search` + `settings-search.js`), shared offline model instructions (`.model-offline`/`.model-files`), anchored `.sort-popover`, custom `.color-picker-popover` (`color-picker.js`), and modal sizing rules (`#settings-modal`, `#display-modal`, `#sort-modal`, `#duplicates-modal`, `#duplicates-keep-panel`).
- **Feature CSS**: feature-scoped selectors (`#id` or feature class) referencing global `tokens.css` variables. No preprocessor, no framework (`AGENTS.md` §4.6). Put a column-0 `/* why */` comment above blocks (`generated/css.md` extracts them).

## Themes and runtime colours

- `main.js::applyAppearance()` resolves `appTheme` (`system` | `dark` | `light`, listening to `prefers-color-scheme`), sets `document.documentElement.dataset.theme` to `dark` or `light` (read by CSS and `map-view.js`), and sets inline properties (`--selected-border`, `--selected-contrast`, `--active-button`, `--active-button-text`, `--app-font` from `app-fonts.js`, `--dim-unselected-brightness`).
- Colour labels (`.flag-<key>`) and pick flags (`.pick-indicator.pick-<state>`) keep their colours in CSS; translated names live in `main.js::COLOR_FLAGS`.

## Units rule

- **`rem` for typography, spacing, controls, icons, modals**: `main.js::applyTextSize()` sets `html { font-size }` to `textSize × 110%` (80–140 step 5, default 100 = 17.6 px). Typography scale tokens live in `:root` of `src/tokens.css` (`--text-size-title`, `--text-size-subtitle`, `--text-size-base`, `--text-size-control`, `--text-size-meta`).
- **`px` only for**: hairline borders/shadows and **all virtual-grid maths in `main.js`** (`GRID_SIDE_MARGIN = 8`, exact pixels to avoid gaps in justified layout).
- **Inline SVGs**: `styles.css` maps `svg[width="14"|"16"|"20"|"22"|"24"]` to `rem` (excluding 10 px title bar and 12 px thumbnail badges). **A new SVG size needs a rule there.**
- **Scrollbars**: styled with `::-webkit-scrollbar*` only at top of `styles.css` — never add `scrollbar-color` / `scrollbar-width` (re-enables native arrows in Chromium).
- **Hidden side panels**: keep `.sidebar-section.hidden { width: 0 !important; min-width: 0 !important }` and `#exif-panel.hidden { width: 0 !important }`.

## Layout skeleton & reusable patterns

- **Shell** (`index.html`): custom undecorated `#titlebar` → `.top-bar` (`fitToolbar`, auto-hide `T` + `.peek`, z-index 900) → left `#sidebar-panel` / center grid + preview (with `#grid-scroll-position` at z-index 20) / right `#exif-panel`, separated by `.panel-resizer` handles (also reused in Import view).
- **Modals & dialogs**: static modals in `index.html` (`.modal.hidden > .modal-card[role=dialog][aria-modal]`, tracked in `STATIC_MODALS`); dynamic via `createModal`, `confirmDialog`, `promptDialog` (`photo-actions.js`), `choiceDialog` + `keepFocusInModal` (`metadata-writes.js`).
- **Toasts & menus**: `showWriteToast(msg, isWriting, actionOrArray, duration)` (`.toast-actions` / `.toast-link`); per-task toasts in `#task-toasts`; context menus via `openContextMenuAt(event, items)`.
- **Sidebar tools & search**: `.sidebar-block-header` holds `.sidebar-block-tool` buttons (`opacity: 0` until header hover or `:focus-visible`, staying keyboard-reachable) and `.sidebar-search` (`recipes.md` §10).
- **Settings & search**: single-level `.settings-section` cards (no nested bordered cards). `settings-search.js` filters `[data-search-item]` via `.settings-search-hidden` / `.settings-search-reveal` / `.settings-search-inactive` without mutating feature-owned `[hidden]`.
- **Filter chips**: `createFilterTag` (`filter-tags.js`) uses `--tag-<kind>-bg`/`-border`/`-hover` (same in both themes; faded when excluded; `.with-children` adds `--tag-keyword-children-border` + 1 px inset shadow).
- **Feature-disabled gating**: `body.no-semantic .semantic-only { display: none !important }` (`semantic.css`); same pattern for `no-color-labels` / `no-pick-labels`.
- **Icons & fonts**: inline Lucide-style SVGs (`currentColor`), bundled fonts only (`app-fonts.js`).

## z-index bands (`generated/css.md`)

1–10 local (badges, resizers, hover lift) · 20 floating widgets (histogram, suggestions) · 60 privacy dropdown · 900 revealed toolbar · 1000 `.write-toast` · 5000 date picker · 9999 fullscreen · 10000 modals · 11000 context menu · 12000 task toasts · 13000 drag ghosts · 14000 `.app-tooltip`.

## Checklist: new panel, modal or control

1. DOM in `index.html`, text via `data-i18n*` with keys in `en.json` and the other locales (`fr.json`, `es.json`…) per `recipes.md` §7.
2. Sizes in `rem`, colours from `tokens.css` (verify dark + light), feature CSS imported by its JS module with column-0 block comments.
3. Persisted settings defaulted in `defaults.jsonc` (`configuration.md`); accessible `role`/`aria-*` and `Esc` close; overlays avoid grid reflow (`transform`/`outline`).
4. Verify dark/light themes, 80% & 140% text size, and 900 px narrow window.

## Sensitive areas

- ⚠ sensitive: grid px sizing and thumbnail hover (`transform: scale`); changing `.thumbnail` dimensions/padding breaks `renderVisibleItems`.
- ⚠ sensitive: SVG size override list in `styles.css` and keeping `:root[data-theme="light"]` in `tokens.css` complete.
