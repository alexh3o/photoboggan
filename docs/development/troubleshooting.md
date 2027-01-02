<!-- verified: a253fd9 | sources: src-tauri/src/main.rs, src-tauri/src/app_log.rs, src-tauri/src/runtime.rs, src-tauri/src/exiftool.rs, src-tauri/src/integrity.rs, src-tauri/src/db.rs, src-tauri/tauri.conf.json -->
# Troubleshooting

Symptom → cause (named in code) → check → fix. `<data dir>` is the default local data dir or `custom_data_dir` from `config.json` (`modules/app-shell.md`).

## Where to look first

| Signal | Location |
|---|---|
| Backend errors | `<data dir>/logs/app.log` (rotated to `app.log.old` > 512 KiB, `app_log.rs`) + `stderr` in debug builds (`npm run tauri dev`). |
| Frontend errors | Webview DevTools console; user-facing toasts, Running tasks modal, failure dialogs (`failureDetailsAction`). |
| Write recoveries / sidecar conflicts / leftovers | `<data dir>/logs/write-recovery_*.log`, `sidecar-conflicts_*.log`, `temp-leftovers_*.log` (`write_timestamped_log`, `main.rs`). |
| Config & catalogue | `<app_config_dir>/config.json`; `<data dir>/photos_library.db` (`-wal`/`-shm` beside it are normal). |

## Frequent failures

- **Write refused ("ExifTool not found" or version < 12.00)**: ExifTool is the sole writer (`exiftool.rs::probe`). Lookup: Settings `exiftoolPath` > bundled `exiftool/` > `PATH` (+ Homebrew on macOS). Check `get_exiftool_status`; run `npm run fetch-exiftool` in a checkout.
- **Write reported failed although file changed**: post-write read-back mismatch (`marking_mismatch`, `text_mismatch`, `regions_mismatch`, `gps_mismatch`, `invariants.md` §1.5), usually because read priority puts another source ahead of what was written. Check Settings > Metadata > Reading priority.
- **`<file>_exiftool_tmp` left behind or original missing (FAT32/exFAT/SMB)**: `recover_after_failure` restores the only copy or keeps the temp when unclear (`invariants.md` §1.3). Inspect `logs/write-recovery_*.log` and never delete a temp whose original is missing.
- **Metadata written to unexpected sidecar or file renamed on copy/move**: sidecar targeting (`sidecar_target`, `invariants.md` §2.2) follows `sidecarNaming` (`"appended"` `photo.ext.xmp` vs `"compatible"` shared `photo.xmp`) and `metadataSidecarOnly`. Check `logs/sidecar-conflicts_*.log` and `modules/metadata-read-write.md`.
- **Stale/wrong thumbnail or preview**: cache key includes `PREVIEW_VERSION` (`thumbnail_cache_file`). Bump `PREVIEW_VERSION` when changing thumbnail output; clear cache (`clear_thumbnail_cache`) or purge orphans (`purge_orphan_cache`). Never `read_dir` flat (256 buckets).
- **Linux asset URLs return `403 Forbidden`**: Unix asset scope blocks dot-prefixed dirs like `~/.local` unless `requireLiteralLeadingDot: false` in `tauri.conf.json`. Rebuild if running an older binary.
- **PNG / CMYK JPEG thumbnails drawn by webview**: expected fallback (`save_thumbnail_cache`, `architecture.md`).
- **No video thumbnails on Linux**: `video::system_thumbnail` is Windows Shell only; install `ffmpeg` on `PATH` on Linux/macOS.
- **Download refused (`internet_disabled`)**: `runtime.rs::INTERNET_ALLOWED` starts `false` and tracks `offlineMode` (`invariants.md` §7). Check Settings > General; if off and errors persist, `set_internet_allowed` did not reach the backend.
- **Face models missing / unsupported platform**: codes `face_models_missing`, `faces_unsupported_platform` (ORT published only for `windows-x86_64`, `linux-x86_64`). Leftover `.part` files in `<data dir>/models/` are interrupted downloads (`modules/face-detection.md`).
- **Content search disabled or failing**: codes `semantic_disabled`, `semantic_model_missing`, `semantic_scan_running`, `semantic_photo_not_analysed`, `semantic_empty_query`. On Windows, stop analysis / disable before deleting loaded model files (`modules/semantic.md`).
- **Background analysis / hash precompute paused**: pauses automatically while foreground tasks hold `PriorityGuard` or `BackgroundPauseGuard` (`runtime.rs`). Check Running tasks.
- **Task refused with toast**: duplicate guard in `enqueueScanTask` (`dedupeKey` / `taskCoversFolder`, `modules/main-window.md`); normal.
- **Update error (`update_no_installer`, `update_corrupted`, `update_changed`, `update_not_downloaded`)**: release lacks matching `.msi`/`.deb`/`.AppImage` with published SHA-256 digest, hash mismatch, or release changed (`modules/updates.md`).
- **Private map blank / zone `incomplete` or `failed`**: stopped at 50 MB / missing tiles or `zone_too_large` (> 3000 tiles). Private zones never fall back online (`modules/private-zones.md`).
- **Place search failed**: requires online mode; Nominatim limits 1 req/s, max 6 results (`place_search.rs`).
- **GPS cannot be erased**: codes `gps_in_exif_sidecar_format` (RAW/PNG/WebP with EXIF GPS) or `gps_in_exif_sidecar_only` (JPEG/HEIC in sidecar-only mode) — ExifTool would only write `.xmp`, leaving EXIF GPS intact (`modules/maps-and-geolocation.md`).
- **Face names not written to files**: Faces review edits stay `dirty` until "Write to files" (`Ctrl+Enter`); overlays outside Faces review auto-write when leaving the photo (`modules/faces.md`).
- **Window off-screen or invisible**: shown after first paint (10 s backend fallback); `check_window_visibility` falls back to 1024×768 centred if saved monitor disappeared.
- **Settings reset / custom data folder lost**: corrupt `config.json` was moved to `config.json.invalid-<sec>` (`invariants.md` §8). Repair and restore, or reselect storage location.
- **`database is locked` / errors after moving storage**: check for another process or code caching a pool/opening `photos_library.db` directly instead of calling `state.pool()`.

## Reproducing with a clean state

1. Run `npm run tauri:dev` (isolated `.dev` profile) or point Settings > Storage to an empty folder — photo folders are untouched.
2. Delete only derived caches (`thumbnails/`, `raw_previews/`) while closed; never delete `photos_library.db` casually (`architecture.md` lists non-rebuildable tables).
3. Always test on copies in a temp folder, never real photos (`AGENTS.md` §5.H). Backlog: `TODO.md` (user-owned).
