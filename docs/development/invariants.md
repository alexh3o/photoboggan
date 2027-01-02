<!-- verified: a253fd9 | sources: AGENTS.md, src-tauri/src/exif.rs, src-tauri/src/exiftool.rs, src-tauri/src/db.rs, src-tauri/src/thumbnails.rs, src-tauri/src/library_sync.rs, src-tauri/src/main.rs, src-tauri/src/runtime.rs, src-tauri/src/date_edit.rs, src-tauri/src/gear_edit.rs, src/main.js, src/task-queue.js -->
# Business rules and invariants

Cross-cutting rules enforced across modules (module-specific rules live in `modules/*.md`; short checklist in `../../AGENTS.md`; test inventory in `generated/tests.md`).

## 1. Photo protection

**1.1 Image data is never rewritten.** Only metadata changes. ExifTool edits JPEG and HEIC/HEIF in place without re-encoding pixels (unless `metadataSidecarOnly` is active, in which case all formats write only `.xmp` sidecars); other formats always use `.xmp` sidecars. Tests: `jpeg_is_written_without_touching_pixels` (ignored), `sidecar_rotation_leaves_the_image_file_untouched`.

**1.2 Never a partially written file.** Every replacement writes a temporary file, flushes (`flush_to_disk` + `sync_parent_dir`), then renames: ExifTool `-overwrite_original` (never `_in_place`), unique temp sidecar `<image>.<pid>-<seq>.photoboggan-tmp.xmp`, `update_config` (`config.json`), `write_cache_file`, and `replace_file_via_trash` 3-step swap (`resize.rs` / copy). Test: `failure_is_an_error_and_leaves_no_residue` (ignored).

**1.3 Never delete the only copy after an ExifTool failure.** ⚠ sensitive. ExifTool can remove the original before its final rename fails (FAT32/exFAT/SMB). `recover_after_failure` (`exiftool.rs`) removes `<file>_exiftool_tmp` **only if the original still exists**; otherwise it renames the temp back (`Restored`) or preserves it (`OnlyCopyKept`, `TempKept`). Recoveries are logged to `<data dir>/logs/write-recovery_*.log` and surfaced via `take_write_recoveries` (`metadata-writes.js`). Tests: `only_copy_left_by_exiftool_is_restored_never_deleted`, `temporary_file_is_kept_when_the_original_state_is_unclear`, `recoveries_of_one_operation_go_to_a_single_timestamped_log_never_overwritten`.

**1.4 Per-file serialization and acyclic lock order.** `exiftool::path_lock` (16 striped mutexes keyed by normalized `(parent_dir, lowercase_stem)` so shared-`photo.xmp` siblings serialize too) wraps write → cache update → read-back → SQL commit across `write_photo_marking_with`, `rotate_photo_with`, `geolocation::write_one`, `keywords::run_write_locked`, `date_edit::write_one`, `gear_edit::write_one`, and `resize::resize_photo` replacement (under `COMMIT_LOCK`). Never hold two `path_lock`s on one thread. Batch writers (`keywords`, `date_edit`, `gear_edit`, `geolocation`, keyword rename/delete) also take `keywords::WRITE_LOCK`. Acyclic lock order: `keywords::WRITE_LOCK` → `exiftool::path_lock` → `db_pool.read()` (`state.pool()`). `change_storage_location` (`db_pool.write()`) and `rename_folder`/`delete_folder` only use `WRITE_LOCK.try_lock()`. Interactive Faces review commands do not take `WRITE_LOCK`.

**1.5 A failed write is never reported as a success.** Every write re-reads and compares (`marking_mismatch`, `text_mismatch`, `regions_mismatch`, `gps_mismatch`, date/gear read-back). The catalogue stores the re-read, not the request.

**1.6 No sidecar for a missing file.** `exiftool::write_to` returns `image_gone` if the image disappeared before writing.

**1.7 Deletion uses OS trash safely.** `delete_photos`/`delete_folder` use `trash_or_delete_if_confirmed`; replacements use `replace_file_via_trash` (`trash_strict`). On Windows, `has_trash` checks `DRIVE_FIXED` + `SHQueryRecycleBinW` (removable/network/UNC have no trash: `count_permanent_deletions` lets the UI warn beforehand); when a Recycle Bin is expected (and on all replacements), `trash_strict` uses `IFileOperation` + `PreDeleteItem` (`TSF_DELETE_RECYCLE_IF_POSSIBLE`) to abort if Windows would delete permanently. `delete_folder` is refused while any privacy set is active (`privacy::is_active()`).

## 2. Metadata interoperability

**2.1 Single metadata writer (ExifTool).** All writes route through `exiftool.rs` (`write_metadata_locked` / `write_marking_locked`). Embedded mode writes XMP, IPTC (`-Photoshop:IPTCDigest=new` on JPEG) and JPEG EXIF (`XP*`, `ImageDescription`, `UserComment`), in-file for JPEG/HEIC, sidecar otherwise. In `metadataSidecarOnly` mode, all formats write only `.xmp` sidecars (Option B on first JPEG/HEIC write copies embedded `-XMP:All` via `-tagsFromFile` and seeds untouched editable fields from user read priority without copying camera EXIF/GPS). Non-face MWG regions are preserved (`regions: None` leaves them untouched). Every write bumps `exiftool::WRITE_EPOCH` (`record_path_write`) so overlapping `store_read_batch` skips stale rows (`was_written_since`). No fallback if ExifTool is absent or `< 12.00`. On `RunEvent::ExitRequested`, `exiftool::try_begin_shutdown()` stops new writes and drains active ones with a timeout.

**2.2 Sidecar targeting.** Built exclusively in `exif.rs` (`sidecar_target`, `active_sidecar_kind`, `active_sidecar`, `read_sidecar`, `sidecar_candidates`). Configurable via `sidecarNaming`: `"appended"` (`photo.ext.xmp`, default) or `"compatible"` (`photo.xmp`, shared by same-stem siblings). Reading checks preferred first, then the other (including uppercase `.XMP` on Unix in O(1)); an image reads at most one sidecar, never two merged. First write migrates/seeds into the preferred form (optionally trashing an unshared old sidecar when `trashMigratedSidecar` is on). ⚠ sensitive.

**2.3 Read priorities.** Configurable per metadata kind (`*_SOURCE_IDS`, `*_PRIORITY`, `set_read_priority`, `HIERARCHY_IDS` in `exif.rs`), pushed at startup. First populated source wins (`0` is a value, only absent falls through). New orders apply on next read/rescan.

## 3. Caches and version numbers

- **Thumbnail / preview key** (`thumbnail_cache_file`, `main.rs`): FNV-1a of `(path, size, mtime, PREVIEW_VERSION)` stored in 256 buckets `<2 hex>/<hash>.jpg`. Changing thumbnail content requires bumping `PREVIEW_VERSION`. List with `cache_files` (2 levels); write with `write_cache_file` (creates parent).
- **Keeping caches valid**: metadata-only writes use `keep_cached_images` (renames cached files to new key) and `restamp_photo_caches` (updates `(size, modified)` on up-to-date `photo_phash`, tolerant `photo_hashes` mode 1, and `photo_embeddings`; skipped on `rotate_photo_with`, which drops oriented caches). Moves/renames use `carry_cache_file`. Orphans are cleared by `purge_orphan_cache`.
- **Hash/model versions**: changing hashed bytes or pHash requires bumping `duplicates::LAYOUT_VERSION` or `phash::ALGO_VERSION` (embeddings also track `hash_version` = `LAYOUT_VERSION` and `model_id`).

## 4. Database

- **Pool only**: always `state.pool()` (r2d2); never hold a connection across `.await`, never cache a pool in a static (`change_storage_location` swaps `AppState.db_pool`). (MBTiles in `private_maps.rs` are separate SQLite files.)
- **WAL & schema**: `db::init_core` sets `WAL`, `synchronous=NORMAL`, `busy_timeout=5000`. Tables use `CREATE TABLE IF NOT EXISTS` in `init_catalog`; new columns use `db::add_column` (ignores duplicate column, propagates other errors so startup aborts cleanly rather than running half-migrated). Never drop/rename columns.
- **Privacy filtering**: catalogue queries append `privacy::visible_condition("")`. Undated photos use `photos.created` (fallback `photos.modified`), filled by `library_sync::read_photo` / `store_read_batch` / `store_modified`.

## 5. Library scan and sync

- Scans fail if any batch fails to commit; files or sidecars changing/unreadable during `read_photo` are skipped (retried next sync), never stored blank. `store_read_batch` skips rows newer than `item.read_epoch`.
- `sync_library` compares image `(size, mtime)` plus in-RAM `.xmp` mtimes from the same `WalkDir` pass against `effective_modified`, detects Windows case-only renames in place, and collects crash-leftover temp items without touching them. Runs at startup and focus regain when idle; global `library_sync::RUNNING` means one test at a time.
- `photos.modified` stays strictly the image file's own mtime; modification-date sorting uses `photos.effective_modified` (`max(image_mtime, sidecar_mtime)`).
- Missing files are removed lazily (`checkPhotoMissing` → `remove_missing_photos`) only when their tracked root is reachable.

## 6. Long tasks

All scans, integrity checks, imports, file ops, 20+ photo batch renames / keyword writes, face scans, model/zone/update downloads, duplicate searches, and content/hash precomputations go through `enqueueScanTask` (`task-queue.js`), with unique `taskId`, `scan-progress` events, `scan_cancel_flag` / `release_scan_cancel_flag`, and heavy work in `spawn_blocking`/`rayon`. Stopping leaves completed items intact and no half-installed files.

## 7. Offline mode (single source of truth)

`offlineMode` (`localStorage`) is sent at startup and on change via `set_internet_allowed(!offline)`. Backend `INTERNET_ALLOWED` (`runtime.rs`) starts **`false`**. Every backend network caller (`ureq`: face models, semantic model, Nominatim place search, private-zone tiles & map style, update check/download) checks `runtime::internet_allowed()` and returns error code `internet_disabled`. The sole webview network path (`map-tile-protocol.js`, `pbmap://` → `tiles.openfreemap.org`) checks `isMapNetworkAllowed()` (`showMap` on and `offlineMode` off). Any new network access must obey this gate and be listed in the `Offline mode help` tooltip (`AGENTS.md` §1).

## 8. Portability & `config.json`

- Windows and Linux supported; OS code isolated in `#[cfg(windows)]` / `#[cfg(not(windows))]` pairs (`windows` crate is Windows-only). Use Tauri paths (`app.path()`) and `PathBuf`; no shell/registry.
- `config.json` is never overwritten from an invalid state: corrupt files at startup are moved to `config.json.invalid-<sec>` (`load_config_at_startup`), and later writes refuse invalid files (`load_config`). Also stores `privacy_sets`, restored before the webview loads.
