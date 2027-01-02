<!-- verified: 1993e20 | sources: src-tauri/src/main.rs, src-tauri/src/app_log.rs, src-tauri/src/runtime.rs, src/i18n.js, src/settings-defaults.js, src/app-fonts.js, src/guide.js, src/setup-wizard.js, src/settings-search.js, src/color-picker.js, src/tooltip.js, src/defaults.jsonc, src-tauri/tauri.conf.json, src-tauri/capabilities/default.json -->
# Application shell: AppState, IPC registry, windows, settings, i18n, startup

## Purpose
The shell is everything that exists before and around the features: where the data lives (`AppState`, `config.json`, storage location), the single window and its geometry, the IPC registry (`generate_handler!`), and on the frontend the default settings (`defaults.jsonc`), translations (`i18n.js`), fonts and the shortcut guide. Features plug into it; it knows nothing about photos. In `main.rs` this doc covers only these parts: scans, cache and file commands belong to other docs (see `../code-map.md`).

## Files
| File | Role |
|---|---|
| `src-tauri/src/main.rs` | `AppState`, `AppDataPaths`, `AppConfig` (`config.json`), window state, `fn main`, storage location commands |
| `src-tauri/src/app_log.rs` | Persistent error log `<data dir>/logs/app.log` (rotates to `app.log.old` above 512 KiB; release Windows builds have no stderr) |
| `src-tauri/src/runtime.rs` | Global offline gate (`INTERNET_ALLOWED`, `set_internet_allowed`) and 3-level priority guards (`PriorityGuard`, `BackgroundPauseGuard`) |
| `src-tauri/tauri.conf.json` | One window `main` (hidden, undecorated, min 900×500), CSP, asset protocol scope `**` with `requireLiteralLeadingDot: false` (`~/.local` on Linux), bundle targets (msi, deb, appimage), bundled resources |
| `src-tauri/capabilities/default.json` | Window permissions granted to the `main` window (show, minimize, maximize, close, destroy, fullscreen, drag…) |
| `src/defaults.jsonc` | Default value of every localStorage setting of a new install (also read by `face_detect.rs`, section `faceSettings`) |
| `src/settings-defaults.js` | Parses it (`DEFAULTS`), reads saved values (`readStored`, `readBool`, `readChoice`, `readNumber`, `isOffline`) and writes them (`writeStored`) |
| `src/i18n.js` | Translation engine (`t`, `tp`, `labelWithColon`, `applyTranslations`, `setLanguage`, `onLanguageChange`, `normalizeSearch`) and size formatters (`formatBytes`, `formatMegabytes`) |
| `src/locales/<code>.json` | Messages keyed by the English text; `en.json` is the source, the other files may be partial |
| `src/app-fonts.js` | `APP_FONTS` registry, `fontStack` |
| `src/guide.js` | Keyboard-shortcut guide modal (`initGuide`), rendered from the `GROUPS` list with a search box |
| `src/setup-wizard.js` | First-launch 5-step setup wizard (`initSetupWizard`, `openSetupWizard`, `maybeOpenSetupWizard`), also relaunchable from Settings > General |
| `src/settings-search.js` | Settings tab switching and live header search across all tabs (`Ctrl+F` / `Esc`, match badges, breadcrumb jumps) |
| `src/color-picker.js` | Lightweight DOM/CSS color picker popover replacing native `<input type="color">` (avoids WebView2 hangs) |
| `src/tooltip.js` | Global custom tooltip manager (`initTooltips`): replaces native `title` tooltips on hover so they follow `--app-font`, `--text-size-base`, and theme tokens (`tooltip.css`) |

## How it works
**Backend start** (`fn main` → `.setup`, order matters):
1. `tauri_plugin_single_instance` is registered first: a second launch exits and only unminimizes/shows/focuses the open window.
2. `exiftool::init`, `private_maps::init_bundled_style` receive the resource directory.
3. `resolve_app_paths` → `load_config_at_startup`: data directory is `custom_data_dir` if set, else `<app local data>/data` (`default_data_directory`); creates `thumbnails/` and `raw_previews/`; moves a legacy `photos_library.db` found in the working directory.
4. `init_catalog` (`db::init_core` + `init_schema` of each module) opens the pool; `private_maps::migrate_legacy_files`.
5. The config is read again for the thumbnail cache size (512 / 768 / 1024, `THUMBNAIL_CACHE_SIZES`; none or invalid → `thumbnailCacheSize` of `defaults.jsonc`, `startup_thumbnail_cache_size`) and quality (`thumbnails::set_high_quality_thumbnails`).
6. `restore_window_state` then a 10 s fallback thread that shows the window if still hidden.
7. `privacy::restore(config_data.privacy_sets)` restores active privacy sets from `config.json` before any catalogue query.
8. `app.manage(AppState { db_pool, paths, thumbnail_cache_size, window_tracker })`. Commands read it through `state.pool()`, `base_dir()`, `thumbnails_dir()`…, which clone out of the `RwLock` (never keep the guard).

**Window**: created hidden (`tauri.conf.json`). The frontend shows it after two animation frames following `DOMContentLoaded` (`main.js`, top of file), so the user never sees unstyled HTML. `.on_window_event` (label `main` only) keeps `window_tracker` = last **non-maximized** position and size (`Resized`, `Moved`), and writes it with `is_maximized` into `config.json` on `CloseRequested` (`save_current_window_state`). On `RunEvent::ExitRequested`, `exiftool::try_begin_shutdown()` atomically marks shutdown under the active-write mutex and, if any write is in flight, drains active ExifTool writes with a bounded timeout before `exiftool::shutdown`. Restoring (`restore_window_state`): the saved rectangle must overlap a monitor by at least 100×100 px with a reachable title bar (`check_window_visibility`); otherwise 1024×768, centered. The saved size is raised to the minimum scaled by the monitor scale factor (`MIN_WIDTH_LOGICAL`/`MIN_HEIGHT_LOGICAL` = 900/500, to keep in sync with `tauri.conf.json`).

**`config.json`** (OS app-config dir, `AppConfig`): `custom_data_dir`, `thumbnail_cache_size`, `thumbnail_quality`, `window_state`, `open_with_programs`, `privacy_sets`. It exists because these values are needed **before** the webview loads (database location, cache settings, window rectangle, active privacy sets so hidden photos stay hidden from the first read); everything else is UI state in `localStorage`. Commands mutate it through `update_config` (holding `CONFIG_LOCK` across load → mutate → atomic temp-file write + rename, never a half-written file or lost concurrent update). A missing file gives defaults; an unreadable/invalid one is an error for `load_config` / `update_config` (later writes refuse to start from it, so a damaged file is never overwritten) and `load_config_at_startup` renames it `config.json.invalid-<seconds>` and starts with defaults.

**Change storage location** (`get_storage_location`, `change_storage_location`; UI `refreshStorageLocationUI` and the two buttons in `main.js`, section "EMPLACEMENT DES DONNÉES ET DU CACHE"): a null `newPath` means "back to default". Steps: refuse if the target is equal to, inside, or an ancestor of the current location (`validate_storage_target_dir`, canonicalizing `current_base` and the nearest existing ancestor of `target_dir`) or already contains any of `STORAGE_FILES` / `STORAGE_DIRS` (db files, `thumbnails`, `raw_previews`, `models`, `person_covers`, `private_maps`, `logs`); take the **write lock of `db_pool`** and refuse if `running_tasks() > 0 || library_sync::is_running() || exiftool::has_active_writes() || keywords::WRITE_LOCK.try_lock().is_err()`; close private tile files and release the semantic text model and embedding index (`semantic_search::release_all`); `copy_storage` (WAL checkpoint, then `BEGIN IMMEDIATE` held during the copy, durable copy except the two image caches); open the copy with `init_catalog`; swap pool and paths; save `config.json` via `update_config`; if that fails, swap back and delete the copy; finally `remove_storage` on the old location (best effort). The old data is only deleted after everything succeeded. The frontend then calls `loadPhotos()`.

**Frontend defaults and i18n**: `DEFAULTS` is `defaults.jsonc` with full-line `//` comments removed; `readBool/readChoice/readNumber` return the saved value only if valid, else the default (so a corrupted value never breaks startup). `t(key)` falls back to English, then to the key. `tp(key, count)` picks `Key` (plural category `one`) or `Key|<category>`, then `Key|other`, using `Intl.PluralRules` (French: 0 and 1 singular). `applyTranslations` handles `data-i18n` and `data-i18n-title|aria-label|placeholder|alt`; texts built in JS are regenerated by listeners registered with `onLanguageChange`. Add a font: the 4 steps in the header of `app-fonts.js`. Add a UI text: `recipes.md` §7; add a setting: `recipes.md` §2.

**Backend statics are not persistent**: settings held in Rust statics are pushed by the frontend at every startup and on change (`set_internet_allowed` and `set_verify_cross_drive_moves` from `main.js`; `set_metadata_writer`, `set_metadata_read_order` from `metadata-settings.js`; `set_face_settings`, `set_face_reading` from `faces-panel.js`; `set_semantic_enabled` from `semantic-settings.js`; `set_privacy_sets` from `privacy.js`; `set_import_watcher_config` from `import-settings.js`). Offline flag rules: `../invariants.md` §7. Cache size/quality and `privacy_sets` are stored in `config.json` so they apply before the frontend speaks (`privacy::restore`).

## Contracts
- IPC commands: `get_storage_location`, `change_storage_location`, `set_thumbnail_cache_size`, `set_thumbnail_quality` (both validate then write `config.json`); every command must also be listed in `generate_handler!` or `invoke` fails at runtime. Signatures: `../generated/ipc-commands.md`.
- Events: none emitted by the shell itself (`../generated/events.md`).
- Database: none owned; `change_storage_location` copies the whole file.
- Settings: localStorage keys and defaults in `../generated/config.md`; `appLanguage` (`i18n.js`), `appFont`.

## Dependencies
- Uses: `db.rs` (`init_core`, pool), `exiftool`, `private_maps` (init, close files), `thumbnails` (quality), `library_sync::is_running` and `running_tasks` (refusal while work runs).
- Used by: every module (`AppState`, `settings-defaults.js`, `i18n.js`).

## Invariants and sensitive areas
- ⚠ sensitive: `change_storage_location` holds the pool write lock for the whole copy; a command that started before it keeps the old pool. Any new long-running task type must be counted by `running_tasks()` or the move can run underneath it. Add a new data folder to `STORAGE_DIRS` or it is silently left behind and lost on cleanup.
- ⚠ sensitive: `config.json` is never rewritten from defaults after a read error (see above); keep that when adding fields (`#[serde(default)]` / `Option`).
- ⚠ sensitive: the single-instance plugin must stay first in `fn main`.
- Window geometry minimums exist in two places (`tauri.conf.json`, `restore_window_state`).
- Window permissions: a new `getCurrentWindow()` call needs the matching `core:window:allow-*` in `capabilities/default.json` (AGENTS.md §5.G mentions `allow-destroy`).
- No comma-after-value comments in `defaults.jsonc` (both parsers only drop full-line `//`).

## Tests
`src-tauri/src/tests/main.rs` covers cache subfolders, copy and move helpers, and `copy_storage` / `remove_storage` (every data folder, logs included, is carried then removed); there is no test of `config.json` handling, window restore or the `change_storage_location` command itself (they need an `AppHandle`). No frontend tests.

## How to extend
1. New persisted UI setting: `recipes.md` §2 (default in `defaults.jsonc`, `readBool`…).
2. New value needed before the UI loads: add an `Option` field to `AppConfig`, read it in `.setup`, write it through `update_config`.
3. New backend runtime setting: a command plus a `send…()` call at frontend startup (pattern of `sendInternetAllowed`).
4. New IPC command: `recipes.md` §1 (do not forget `generate_handler!`).
5. New data folder in the data directory: add to `STORAGE_DIRS`.
6. New shortcut in the guide: add a row to `GROUPS` in `guide.js` with locale keys (`../recipes.md` §7).
7. New language: `recipes.md` §11.

## Open questions
none. `open_with_programs` and its one-time import (`register_existing_programs`) are in `photo-operations.md`; `tauri.dev.conf.json` only changes `identifier` and `productName` (`configuration.md`).
