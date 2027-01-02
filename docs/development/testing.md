<!-- verified: a253fd9 | sources: src-tauri/src/test_support.rs, .github/workflows/tests.yml, src-tauri/Cargo.toml -->
# Testing

## Purpose

Automated tests are backend Rust unit/integration tests protecting user files and catalogue integrity (metadata writes, sidecars, atomic replacement, sync, cache keys, duplicate hashes, import, updates). There is no frontend test suite and IPC wrappers (`AppHandle`/`State`) are not tested directly — testable logic lives in plain Rust functions. Complete live inventory and counts: `generated/tests.md` (never hard-code counts here). Rules: `AGENTS.md` §5.H.

## Files

| File | Role |
|---|---|
| `src-tauri/src/tests/<module>.rs` | Included via `#[cfg(test)] #[path = "tests/<module>.rs"] mod tests;` (`faces.rs` also includes `tests/faces_db.rs`). |
| `src-tauri/src/tests/fixtures/` | Small fixtures including `semantic_reference.json` for ignored SigLIP parity tests. |
| `src-tauri/src/test_support.rs` | Test-only synthetic image builders (`jpeg_bytes`, `png_bytes`, `scan_data`, `with_segment`, `decoded_pixels`) and `temp_catalog()` (`init_catalog` in `tempfile`). |
| `.github/workflows/tests.yml` | CI on `ubuntu-22.04` and `windows-latest`: `npm run build` (Tauri compile-time `frontendDist` check), `cargo test`, `npm run fetch-exiftool`, and `cargo test exiftool:: -- --ignored --test-threads=1`. |
| `src-tauri/Cargo.toml` | `tempfile` is the sole `[dev-dependencies]` crate (`AGENTS.md` §4.7). |

## Commands

```bash
npm run build                                                       # required once locally before cargo test (dist/ check)
cd src-tauri && cargo test                                          # fast suite (~1 s after compile)
cd src-tauri && cargo test <module>::                               # single module
cd src-tauri && cargo test exiftool:: -- --ignored --test-threads=1 # ExifTool integration (needs fetch-exiftool; perl on Unix)
```

- **Optional ignored groups** (not run in CI):
  - SigLIP parity: `SEMANTIC_MODEL_DIR=<dir> ORT_DYLIB_PATH=<lib> cargo test semantic:: -- --ignored` (and `semantic_search::` / `SEMANTIC_CATALOG`).
  - Performance benchmarks (`tests/perf_bench.rs`, `marking_check_cost`, `move_cost`): `cargo test --release perf_bench:: -- --ignored --nocapture --test-threads=1` with `PHOTOBOGGAN_BENCH_PHOTO` / `PHOTOBOGGAN_BENCH_DIR`.
- An ignored test that fails documents a known gap: report it, never weaken assertions (`AGENTS.md` §5.H).

## Coverage map (details in `generated/tests.md`)

- **Metadata & sidecars**: `exif.rs`, `exif_rights.rs`, `exiftool.rs` (mostly ignored), `exiftool_rights.rs`, `rights.rs`, `date_edit.rs`, `gear_edit.rs`, `orientation.rs`, `heif.rs`.
- **Catalogue, sync, stats, logging**: `db.rs`, `library_sync.rs`, `keywords.rs`, `albums.rs`, `stats.rs`, `app_log.rs`.
- **Files, caches & import**: `main.rs`, `thumbnails.rs`, `resize.rs`, `batch_rename.rs`, `integrity.rs`, `import.rs`.
- **Features**: `duplicates.rs`, `similar.rs`, `phash.rs`, `faces.rs`, `faces_db.rs`, `face_detect.rs`, `face_recognize.rs`, `semantic.rs`, `semantic_search.rs`, `semantic_keywords.rs`, `semantic_models.rs`, `geolocation.rs`, `place_search.rs`, `private_maps.rs`, `update_check.rs`, `perf_bench.rs`.

## Known gaps (manual testing required)

- All frontend JS/CSS (virtual grid, selection, modals, task queue, write circuit, panels).
- IPC wrappers needing `AppHandle`/`State` (`run_scan`, `update_photos_marking`, `rotate_photos`, `delete_photos`, `rename_*`, `config.json` I/O).
- Real-world vendor RAW/HEIC/video files, live network calls, `install_update`, `has_trash` on removable/UNC volumes.

## Invariants & extending

- ⚠ sensitive: global state (`library_sync::RUNNING`, ExifTool path & read-priority statics) — keep one test per scenario and use `--test-threads=1` for `exiftool::`. `tests/keywords.rs` stubs writes via `WriteEnv` without spawning ExifTool.
- Never touch real photos or the network in automated tests; use synthetic data in `tempfile` only.
- Any fix to metadata writing, DB, or sync **must** include a regression test (`AGENTS.md` §5.H). Refresh inventory with `npm run docs:gen`.
