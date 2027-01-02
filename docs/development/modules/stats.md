<!-- verified: a253fd9 | sources: src-tauri/src/stats.rs, src/stats.js, src/stats.css -->
# Collection statistics

## Purpose
Read-only window (chart icon in the Settings modal header, next to the shortcuts guide) summarising the catalogue with interactive filters on top and horizontal data blocks below. Nothing is ever written to the catalogue or files.

## Files
| File | Role |
|---|---|
| `stats.rs` | `get_collection_stats(filter)` (one `spawn_blocking` pass over `photos` + grouped queries on matched photos, incl. keyword leaf vs all mode and AI/duplicate-hash coverage) and `get_stats_filter_options()` (cameras, tracked roots, extensions). |
| `stats.js` | Modal wiring, filters (`createFilterSuggest` / `createFilterTag`), period/granularity calendar, per-day grouping, rendering (incl. `All` / `Leaves only` keyword toggle and stacked file-type count/size bars). |
| `stats.css` | Layout, horizontal bar rows, stacked bars, time chart. |

## How it works
- **Filters** (combined with AND; empty = unfiltered):
  - **Camera, root folder, format**: multi-select chips (`cameraLabel`, tracked `folders` roots compared case-/separator-insensitively, `format-filters.js` `buildCatalog`/`extensionsOf` mapped to extension lists).
  - **Period**: presets "Last month", "Last year" (default), "All time" (whole months ending at the last complete month), plus two native date inputs (note: `date-filter.js` now exports `createDateFilterControl`, though `stats.js` uses plain start/end date inputs). Setting a period counts only photos with a valid `date_taken` inside it; dates are parsed like `extractTimeKey` with calendar validation (1900–2200).
  - **Granularity**: adaptive among `day` (≤ 62 d), `week` (28 d–62 w, Monday-start), `month` (6–62 m), `year` (2–62 y), `decade` (≥ 30 y), defaulting to the allowed choice closest to 30 columns. Backend returns non-empty days only; switching granularity regroups client-side with zero IPC.
- **Blocks**:
  1. Total photo count and file size.
  2. Adaptive time chart.
  3. Top 5 cameras and top 5 lenses side by side (a side hides when ≤ 1 distinct value; block hides when both do).
  4. By file extension: stacked bars for count and total size (`By number` / `By size`).
  5. Ratings (always), colour labels (if `colorLabelEnabled`), pick flags (if `pickLabelEnabled`).
  6. Top 15 keywords with an **`All` / `Leaves only`** segmented toggle (`keywords` vs `leaf_keywords` returned together by `stats.rs`, toggled locally without re-querying), showing ancestor paths.
  7. People and faces (beside keywords, shown only when `isFaceDetectionEnabled()`): distinct people, non-`ignored`/`not_face`/`filtered` faces, top 5 non-hidden people.
  8. Distribution by shooting setting (`FOCAL`, `APERTURE`, `SHUTTER`, `ISO` fixed `Scale` ranges returned together; selector switches client-side).
  9. Geolocation coverage, Content analysis coverage (when `isSemanticEnabled()`: `up_to_date`, `expired`, not analysed), and Duplicate hash coverage (`exact_prepass`, `exact_full`, `similarity`, excluding videos/unsupported).

## Contracts
- IPC commands: `get_collection_stats`, `get_stats_filter_options` (`../generated/ipc-commands.md`).
- Events / Settings: none (read-only; reads existing `colorLabelEnabled`, `pickLabelEnabled`, `isFaceDetectionEnabled()`, `isSemanticEnabled()`).
- Database: reads `photos`, `folders`, `photo_keywords`, `keyword_nodes`, `faces`, `persons`, `photo_embeddings`, `photo_hashes`, `photo_phash`.

## Dependencies
- Uses: `db.rs` pool, `format-filters.js`, `filter-suggest.js`, `filter-tags.js`, `i18n.js`, `faces-panel.js`, `semantic-settings.js`.
- Used by: `main.js` (header button in `#settings-modal`).

## Invariants and sensitive areas
- Strictly read-only; heavy aggregation stays in `spawn_blocking`.
- Stale-response guard: answers arriving after a newer request or modal close are ignored.
- Capture-phase `Escape` closes only the statistics modal (or an open suggestion list first), never `#settings-modal` underneath.

## Tests
`src-tauri/src/tests/stats.rs` (content-analysis and duplicate-hash coverage counts; `../generated/tests.md`).

## How to extend
1. Adjust a shooting-setting bucket: edit its `Scale` constant in `stats.rs`.
2. Add a block: extend `CollectionStats` in `stats.rs`, render in `stats.js`, add DOM/styles in `index.html` / `stats.css`, add locale keys (`../recipes.md` §7).

## Open questions
none. Note: `stats.rs` intentionally does not currently filter by active `privacy` sets (`privacy.md`).
