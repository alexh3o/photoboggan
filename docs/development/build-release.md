<!-- verified: a253fd9 | sources: package.json, vite.config.js, src-tauri/Cargo.toml, src-tauri/tauri.conf.json, src-tauri/build.rs, .github/workflows/release.yml, .github/workflows/tests.yml, scripts/fetch-exiftool.mjs, scripts/prepare-face-models.mjs, scripts/prepare-semantic-models.mjs, scripts/fetch-map-style.mjs, scripts/tauri-wrapper.mjs -->
# Build, packaging and release

## Purpose

How to build, package, and release photoboggan, which external assets are fetched, and what contracts the in-app updater (`modules/updates.md`) relies on.

## Files

| File | Role |
|---|---|
| `package.json`, `vite.config.js` | Frontend scripts, deps (`maplibre-gl`, Tauri APIs, Vite 5); dev server on `:5173` (`strictPort`), ignores `src-tauri/**`. |
| `src-tauri/Cargo.toml`, `build.rs` | Pure-Rust deps (`rusqlite` bundled, `ort = "=2.0.0-rc.15"` `load-dynamic`), Windows-only `windows` crate. |
| `src-tauri/tauri.conf.json` / `tauri.dev.conf.json` | App identity, CSP, asset protocol, bundle targets (`msi`, `deb`, `appimage`), resources, WiX locales; `.dev` overrides id to `com.alexh3o.photoboggan.dev` for isolated dev data & single-instance lock. |
| `scripts/` | `fetch-exiftool.mjs`, `fetch-map-style.mjs`, `prepare-face-models.mjs`, `prepare-semantic-models.mjs`, `tauri-wrapper.mjs` + `merge-msi.ps1`, `gen-docs.mjs`. |
| `.github/workflows/` | `tests.yml` (push/PR CI), `release.yml` (tagged releases), `static.yml` (webpage). |

## Prerequisites & dev loop

- Node 22, Rust stable (≥ 1.85 for `heic-rs`), Tauri v2 OS deps (Linux: `libwebkit2gtk-4.1-dev`, `build-essential`, `libssl-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, plus `libfuse2`/`patchelf` for AppImage and runtime `perl` for ExifTool).
- Commands: `npm run tauri dev` (prod id), `npm run tauri:dev` (isolated `.dev` id, safe alongside an installed build), `cd src-tauri && cargo check`, `npm run build` (Vite → `dist/`).
- `beforeDevCommand` runs `fetch-exiftool -- --optional && npm run dev`; `devCsp` allows Vite HMR (`:5173`).

## External assets

| Asset | Source & location | Pinning |
|---|---|---|
| **ExifTool** | SourceForge → `src-tauri/vendor/exiftool/` (unversioned, bundled as `exiftool/`) | `VERSION` (13.68) + per-OS SHA-256 in `scripts/fetch-exiftool.mjs` (`.version` stamp; mandatory before `tauri build`). |
| **Map style** | `node scripts/fetch-map-style.mjs` → `src-tauri/resources/map-style/` (**versioned**, bundled as `map-style/`) | Manual refresh + commit. `STYLES`, `GLYPH_RANGES`, `PROVIDER` must match `private_maps.rs`. |
| **AI models & ORT** | GitHub releases `face-models-1` / `semantic-models-1` → `<data dir>/models/` on demand | Prepared by `scripts/prepare-*-models.mjs`, pinned in `src-tauri/face_models.json` & `semantic_models.json`. Never bundled in installer (`AGENTS.md` §5.I). |

## Production bundles & CI

- `npm run tauri build` runs `fetch-exiftool && npm run build`, then builds host-matching targets from `["msi", "deb", "appimage"]`.
- **Windows `.msi`**: WiX compiles `wix/{en-US,fr-FR,es-ES}.wxl` (plus `icons/msibanner.bmp`, `msidialog.bmp`, 164 px left panel); `scripts/tauri-wrapper.mjs` invokes `scripts/merge-msi.ps1` (`torch.exe` + `_Storages` + `PID_TEMPLATE`) to produce one multi-language `photoboggan_<version>_x64.msi` and re-signs it when `TAURI_SIGNING_PRIVATE_KEY` is set.
- **Linux `.deb` / `.AppImage`**: `.deb` declares `depends: ["perl"]`. `.AppImage` bundles neither WebKitGTK nor Perl (host needs `libwebkit2gtk-4.1` and `perl`).
- **Updater signing note**: `createUpdaterArtifacts: true` and `plugins.updater.pubkey` in `tauri.conf.json` (with `TAURI_PRIVATE_KEY` secrets in CI) exist only for Tauri artifact signing; the app does **not** use `tauri-plugin-updater` — `update_check.rs` verifies GitHub release SHA-256 digests directly.
- **`release.yml`** (on tag `v*`): `create-release` generates changelog via `git-cliff --latest --strip header` (default config, no `cliff.toml`) and creates/reuses a **draft pre-release**; `publish-release` builds Linux `deb,appimage` via `tauri-action` and Windows merged `.msi` + `.msi.sig` via `npm run tauri build` + direct `uploads.github.com` upload.

## Release procedure

1. Bump version identically in `package.json`, `src-tauri/Cargo.toml` (and `Cargo.lock`), and `src-tauri/tauri.conf.json`.
2. Commit, tag `v<x>.<y>.<z>`, push tag, wait for `release.yml`.
3. Inspect draft: one multi-language `.msi`, one `.deb`, one `.AppImage` (each with GitHub SHA-256 `digest`), changelog; uncheck *pre-release* for stable releases and publish. Non-semver tags (`face-models-1`, `semantic-models-1`) are ignored by the updater.

## Contracts & invariants

- **Updater contract**: release tags `v<x>.<y>.<z>`, assets `.msi` (Windows), `.deb` (Linux default) and `.AppImage` (Linux when `APPIMAGE` env var is set), all with published GitHub SHA-256 digests (`modules/updates.md`). Missing an asset sends users to the GitHub release page.
- ⚠ sensitive: never modify a published model release (bump `RELEASE_TAG` instead); update both Windows/Unix ExifTool hashes together; keep `STYLES`/`GLYPH_RANGES`/`PROVIDER` synced between `fetch-map-style.mjs` and `private_maps.rs`; keep all three version numbers equal.
- Platform isolation rules: `invariants.md` §8.
