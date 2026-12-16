#![cfg_attr(all(not(debug_assertions), not(test)), windows_subsystem = "windows")]

mod albums;
mod app_log;
mod batch_rename;
mod date_edit;
mod db;
mod duplicates;
mod exif;
mod exiftool;
mod face_detect;
mod face_models;
mod model_files;
mod onnx_runtime;
mod semantic;
mod semantic_models;
mod semantic_search;
mod semantic_keywords;
mod phash;
mod place_search;
mod privacy;
mod similar;
mod update_check;
mod private_maps;
mod gear_edit;
mod geolocation;
mod hash_tasks;
mod face_recognize;
mod faces;
mod heif;
mod import;
mod import_platform;
mod integrity;
mod keywords;
mod library_sync;
mod orientation;
mod resize;
mod rights;
mod runtime;
mod scan;
mod stats;
mod thumbnails;
mod video;

pub(crate) use scan::{release_scan_cancel_flag, running_tasks, scan_cancel_flag, ScanProgress};

#[cfg(test)]
mod test_support;

use tauri::{State, Emitter, Manager};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use walkdir::WalkDir;
use rayon::prelude::*;
use db::{DbPool, Photo, TrackedFolder};
use rusqlite::params;

use std::sync::RwLock;

#[derive(Clone)]
pub struct AppDataPaths {
    pub base_dir: PathBuf,
    pub db_path: PathBuf,
    pub thumbnails_dir: PathBuf,
    pub raw_previews_dir: PathBuf,
    pub is_custom: bool,
}

impl AppDataPaths {
    pub fn from_base(base_dir: PathBuf, is_custom: bool) -> Self {
        let db_path = base_dir.join("photos_library.db");
        let thumbnails_dir = base_dir.join("thumbnails");
        let raw_previews_dir = base_dir.join("raw_previews");
        Self { base_dir, db_path, thumbnails_dir, raw_previews_dir, is_custom }
    }
}

impl AppState {
    pub fn pool(&self) -> DbPool {
        self.db_pool.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
    pub fn base_dir(&self) -> PathBuf {
        self.paths.read().unwrap_or_else(std::sync::PoisonError::into_inner).base_dir.clone()
    }
    pub fn thumbnails_dir(&self) -> PathBuf {
        self.paths.read().unwrap_or_else(std::sync::PoisonError::into_inner).thumbnails_dir.clone()
    }
    pub fn raw_previews_dir(&self) -> PathBuf {
        self.paths.read().unwrap_or_else(std::sync::PoisonError::into_inner).raw_previews_dir.clone()
    }
    pub fn is_custom(&self) -> bool {
        self.paths.read().unwrap_or_else(std::sync::PoisonError::into_inner).is_custom
    }
    pub fn thumbnail_cache_size(&self) -> usize {
        *self.thumbnail_cache_size.read().unwrap_or_else(std::sync::PoisonError::into_inner) as usize
    }
}

use std::sync::Mutex;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct WindowStateConfig {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub is_maximized: bool,
}

#[derive(Clone, Debug)]
pub struct WindowTracker {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

pub struct AppState {
    pub db_pool: RwLock<DbPool>,
    pub paths: RwLock<AppDataPaths>,
    pub thumbnail_cache_size: RwLock<u32>,
    pub window_tracker: Mutex<WindowTracker>, // suivi des dimensions normales (hors maximisation)
}

#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
struct AppConfig {
    /// Active privacy sets (privacy.rs): kept here so they apply from startup, before the frontend sends anything.
    #[serde(default)]
    privacy_sets: Vec<privacy::PrivacySet>,
    custom_data_dir: Option<String>,
    thumbnail_cache_size: Option<u32>,
    /// Thumbnail JPEG quality: "normal" or "high" (see `set_thumbnail_quality`). Kept here so it applies from startup,
    /// before the frontend sends anything. None or unknown: normal.
    #[serde(default)]
    thumbnail_quality: Option<String>,
    window_state: Option<WindowStateConfig>, // persistance dans config.json
    /// Programs "Open with" may launch (see `open_with`). None: list not set up yet (first start after the update, see `register_existing_programs`).
    #[serde(default)]
    open_with_programs: Option<Vec<String>>,
}

fn config_file_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("config.json"))
}

fn load_config_from_path(path: &Path) -> Result<AppConfig, String> {
    if !path.exists() { return Ok(AppConfig::default()); }
    let data = fs::read_to_string(path).map_err(|error| format!("config.json illisible : {error}"))?;
    serde_json::from_str(&data).map_err(|error| format!("config.json invalide : {error}"))
}

/// Config read from disk. Missing file returns default config; unreadable or invalid file returns an error,
/// never the default config, so a corrupted file never loses the storage location or gets overwritten later.
fn load_config(app: &tauri::AppHandle) -> Result<AppConfig, String> {
    let path = config_file_path(app)?;
    load_config_from_path(&path)
}

/// Startup config: an invalid config.json is set aside (`config.json.invalid-<timestamp>`, never deleted) and the app
/// starts with default settings. Subsequent config writes refuse to overwrite an invalid file (see `load_config`).
fn load_config_at_startup(app: &tauri::AppHandle) -> AppConfig {
    match load_config(app) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("Configuration ignored at startup: {error}");
            if let Ok(path) = config_file_path(app) {
                let seconds = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
                let backup = path.with_file_name(format!("config.json.invalid-{seconds}"));
                if let Err(rename_error) = fs::rename(&path, &backup) {
                    eprintln!("Invalid configuration not set aside ({}): {rename_error}", backup.display());
                }
            }
            AppConfig::default()
        }
    }
}

static CONFIG_LOCK: Mutex<()> = Mutex::new(());
static TEMP_FILE_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Atomic write: unique temporary file flushed to disk then renamed, never a half-written config.json.
fn write_config_atomically(path: &Path, config: &AppConfig) -> Result<(), String> {
    let json = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    let temp = path.with_file_name(format!(
        "config.json.tmp-{}-{}",
        std::process::id(),
        TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(error) = fs::write(&temp, json).and_then(|()| flush_to_disk(&temp)) {
        let _ = fs::remove_file(&temp);
        return Err(error.to_string());
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error.to_string());
    }
    sync_parent_dir(path);
    Ok(())
}

/// Atomically reads, mutates, and persists `config.json` at `path` under `CONFIG_LOCK`.
/// If `mutate` returns `false`, nothing is written. Refuses to overwrite an invalid `config.json`.
fn update_config_at(path: &Path, mutate: impl FnOnce(&mut AppConfig) -> bool) -> Result<(), String> {
    let _guard = CONFIG_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut config = load_config_from_path(path)?;
    if !mutate(&mut config) {
        return Ok(());
    }
    write_config_atomically(path, &config)
}

/// Atomically reads, mutates, and persists the application's `config.json` under `CONFIG_LOCK`.
/// If `mutate` returns `false`, no disk write is performed.
pub(crate) fn update_config(app: &tauri::AppHandle, mutate: impl FnOnce(&mut AppConfig) -> bool) -> Result<(), String> {
    let path = config_file_path(app)?;
    update_config_at(&path, mutate)
}

/////////////////////////
///Fonctions de restauration, Bounds Check et sauvegarde
/// Vérifie si le rectangle de la fenêtre intersecte la zone visible d'au moins un écran actif.
fn check_window_visibility(window: &tauri::WebviewWindow, saved: &WindowStateConfig) -> bool {
    let Ok(monitors) = window.available_monitors() else {
        return false;
    };

    if monitors.is_empty() {
        return false;
    }

    let win_x = saved.x;
    let win_y = saved.y;
    let win_w = saved.width.max(100) as i32;
    let win_h = saved.height.max(100) as i32;
    const MIN_OVERLAP: i32 = 100; // Au moins 100x100 px visibles sur l'écran

    for monitor in &monitors {
        let mon_pos = monitor.position();
        let mon_size = monitor.size();

        let mon_x = mon_pos.x;
        let mon_y = mon_pos.y;
        let mon_w = mon_size.width as i32;
        let mon_h = mon_size.height as i32;

        let intersect_x1 = win_x.max(mon_x);
        let intersect_y1 = win_y.max(mon_y);
        let intersect_x2 = (win_x + win_w).min(mon_x + mon_w);
        let intersect_y2 = (win_y + win_h).min(mon_y + mon_h);

        let overlap_w = (intersect_x2 - intersect_x1).max(0);
        let overlap_h = (intersect_y2 - intersect_y1).max(0);

        if overlap_w >= MIN_OVERLAP && overlap_h >= MIN_OVERLAP {
            // Vérifie que la barre de titre reste atteignable (pas au-delà du bord inférieur)
            if win_y >= mon_y - 20 && win_y < mon_y + mon_h - 40 {
                return true;
            }
        }
    }

    false
}

/// Restaure la géométrie de la fenêtre avec vérification de sécurité.
fn restore_window_state(window: &tauri::WebviewWindow, config: &AppConfig) -> WindowTracker {
    const DEFAULT_WIDTH: u32 = 1024;
    const DEFAULT_HEIGHT: u32 = 768;
    // Keep in sync with minWidth / minHeight in tauri.conf.json (logical pixels).
    // 900 = narrowest width where the toolbar with labels does not overflow.
    const MIN_WIDTH_LOGICAL: f64 = 900.0;
    const MIN_HEIGHT_LOGICAL: f64 = 500.0;

    if let Some(ref saved) = config.window_state {
        if check_window_visibility(window, saved) {
            // Saved sizes are physical pixels while the minimum (tauri.conf.json minWidth /
            // minHeight, 900x500) is logical: scale it, so a size saved by an older version
            // without a minimum cannot reopen a window smaller than the OS-enforced one.
            let scale = window.scale_factor().unwrap_or(1.0);
            let width = saved.width.max((MIN_WIDTH_LOGICAL * scale).ceil() as u32);
            let height = saved.height.max((MIN_HEIGHT_LOGICAL * scale).ceil() as u32);

            let _ = window.set_size(tauri::Size::Physical(tauri::PhysicalSize {
                width,
                height,
            }));
            let _ = window.set_position(tauri::Position::Physical(tauri::PhysicalPosition {
                x: saved.x,
                y: saved.y,
            }));

            if saved.is_maximized {
                let _ = window.maximize();
            }

            return WindowTracker {
                x: saved.x,
                y: saved.y,
                width,
                height,
            };
        }
    }

    // Réinitialisation de sécurité : taille par défaut et centrage sur l'écran principal
    let _ = window.set_size(tauri::Size::Physical(tauri::PhysicalSize {
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
    }));
    let _ = window.center();

    let pos = window.outer_position().unwrap_or(tauri::PhysicalPosition { x: 100, y: 100 });
    let size = window.outer_size().unwrap_or(tauri::PhysicalSize { width: DEFAULT_WIDTH, height: DEFAULT_HEIGHT });

    WindowTracker {
        x: pos.x,
        y: pos.y,
        width: size.width,
        height: size.height,
    }
}

/// Sauvegarde l'état actuel de la fenêtre dans config.json.
fn save_current_window_state(window: &tauri::Window, state: &AppState) {
    let is_maximized = window.is_maximized().unwrap_or(false);
    let (x, y, width, height) = match state.window_tracker.lock() {
        Ok(tracker) => (tracker.x, tracker.y, tracker.width, tracker.height),
        Err(_) => return,
    };

    let app = window.app_handle();
    if let Err(error) = update_config(app, |config| {
        config.window_state = Some(WindowStateConfig {
            x,
            y,
            width,
            height,
            is_maximized,
        });
        true
    }) {
        eprintln!("Window state not saved: {error}");
    }
}
/////////////////////////
/////////////////////////

fn default_data_directory(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_local_data_dir().map_err(|e| e.to_string())?.join("data");
    Ok(dir)
}

fn resolve_app_paths(app: &tauri::AppHandle) -> Result<AppDataPaths, String> {
    let config = load_config_at_startup(app);
    let default_dir = default_data_directory(app)?;
    let (base_dir, is_custom) = match config.custom_data_dir {
        Some(dir_str) if !dir_str.trim().is_empty() => (PathBuf::from(dir_str), true),
        _ => (default_dir, false),
    };
    fs::create_dir_all(&base_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(base_dir.join("thumbnails")).map_err(|e| e.to_string())?;
    fs::create_dir_all(base_dir.join("raw_previews")).map_err(|e| e.to_string())?;

    // Migration transparente si une ancienne base locale existe à la racine du projet
    let legacy_db = Path::new("photos_library.db");
    let target_db = base_dir.join("photos_library.db");
    if legacy_db.is_file() && !target_db.is_file() {
        for name in ["photos_library.db", "photos_library.db-wal", "photos_library.db-shm"] {
            if let Err(error) = move_file_or_copy(Path::new(name), &base_dir.join(name)) {
                eprintln!("Legacy database file not migrated ({name}): {error}");
            }
        }
    }

    Ok(AppDataPaths::from_base(base_dir, is_custom))
}

fn cache_hash_from_meta(source_path: &str, metadata: &fs::Metadata) -> u64 {
    let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH)
        .duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let mut hash = 0xcbf29ce484222325u64;
    let size_bytes = metadata.len().to_le_bytes();
    let modified_bytes = modified.to_le_bytes();
    // Preview format version: bump when cached content changes (EXIF orientation rewritten in v2) so old previews regenerate.
    const PREVIEW_VERSION: [u8; 1] = [2];
    for byte in source_path.as_bytes().iter().chain(size_bytes.iter()).chain(modified_bytes.iter()).chain(PREVIEW_VERSION.iter()) {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub(crate) fn thumbnail_cache_file(thumbnails_dir: &Path, source_path: &str) -> Result<PathBuf, String> {
    let metadata = fs::metadata(source_path).map_err(|error| error.to_string())?;
    // Spread cache across 256 subfolders keyed by the first two hex chars of the hash (see cache_files).
    let name = format!("{:016x}", cache_hash_from_meta(source_path, &metadata));
    Ok(thumbnails_dir.join(&name[..2]).join(format!("{name}.jpg")))
}

/// Tous les fichiers d'un dossier de cache (miniatures ou aperçus) : ceux des sous-dossiers de répartition, et d'éventuels fichiers à la racine.
fn cache_files(dir: &Path) -> Vec<PathBuf> {
    WalkDir::new(dir).min_depth(1).max_depth(2).into_iter().flatten()
        .filter(|entry| entry.file_type().is_file())
        .map(walkdir::DirEntry::into_path)
        .collect()
}

/// Supprime les sous-dossiers de répartition devenus vides (les non vides sont conservés : `remove_dir` échoue, c'est voulu).
fn remove_empty_cache_subdirs(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if entry.path().is_dir() { let _ = fs::remove_dir(entry.path()); }
    }
}

fn decode_thumbnail_base64(encoded: &str) -> Result<Vec<u8>, String> {
    let mut output = Vec::with_capacity(encoded.len() * 3 / 4);
    let mut accumulator = 0u32;
    let mut bits = 0u8;
    for byte in encoded.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return Err("Données de miniature base64 invalides".into()),
        };
        accumulator = (accumulator << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((accumulator >> bits) as u8);
        }
    }
    if output.len() < 4 || !output.starts_with(&[0xff, 0xd8]) { return Err("Miniature JPEG invalide".into()); }
    Ok(output)
}

/// Returns true when `path` exists, is a regular file, and is non-empty (0 extra syscalls vs `is_file()`).
pub(crate) fn is_non_empty_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
}

// Cached thumbnail lookup, batched: one IPC round trip for many thumbnails. `async` so the disk
// accesses run off Tauri's main thread (otherwise they block the window's event loop).
// The result follows the order of `source_paths` (None = no cached thumbnail).
#[tauri::command(async)]
fn get_cached_thumbnail_paths(state: State<'_, AppState>, source_paths: Vec<String>) -> Vec<Option<String>> {
    let dir = state.thumbnails_dir();
    source_paths.iter().map(|source_path| {
        thumbnail_cache_file(&dir, source_path).ok()
            .filter(|path| is_non_empty_file(path))
            .map(|path| path.to_string_lossy().into_owned())
    }).collect()
}

#[derive(serde::Serialize)]
struct GeneratedThumbnail {
    path: String,
    width: u32,
    height: u32,
}

// Génère la miniature (JPEG, RAW via son aperçu intégré, HEIC / HEIF, et image fixe d'une vidéo) directement dans le cache, hors du webview : décodage réduit,
// orientation EXIF appliquée, taille réelle renvoyée (ratio exact pour la disposition justifiée).
// Une erreur (PNG, JPEG CMYK, fichier illisible…) indique à l'interface d'utiliser sa génération de repli.
// Generations running at once: same as the interface's own limit (MAX_THUMBNAIL_GENERATIONS, 6 at most), so this is only a safety net against a
// flood of requests, not a throttle on normal use. Each one reads and decodes a whole file. The waiting happens
// on the async side (semaphore), and the work itself on the blocking pool: a backlog of requests must never occupy the runtime threads that
// serve the other commands (folder change, albums…), otherwise the whole interface freezes until the backlog is done.
const MAX_CONCURRENT_THUMBNAIL_GENERATIONS: usize = 6;
static THUMBNAIL_GENERATION_GATE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(MAX_CONCURRENT_THUMBNAIL_GENERATIONS);

#[tauri::command]
async fn generate_thumbnail(state: State<'_, AppState>, source_path: String, max_side: Option<u32>) -> Result<GeneratedThumbnail, String> {
    let max_side = max_side.map_or_else(|| state.thumbnail_cache_size(), |s| s as usize);
    let thumbnails_dir = state.thumbnails_dir();
    let _permit = THUMBNAIL_GENERATION_GATE.acquire().await.map_err(|error| error.to_string())?;
    tokio::task::spawn_blocking(move || {
        let destination = thumbnail_cache_file(&thumbnails_dir, &source_path)?;
        let size = if is_non_empty_file(&destination) {
            match thumbnails::jpeg_size(&destination) {
                Ok(size) => size,
                Err(_) => {
                    // Truncated or corrupted cache entry (e.g. crash without fsync): drop it and regenerate.
                    let _ = fs::remove_file(&destination);
                    let _priority = runtime::PriorityGuard::new();
                    thumbnails::generate_thumbnail(std::path::Path::new(&source_path), &destination, max_side)?
                }
            }
        } else {
            let _priority = runtime::PriorityGuard::new(); // the semantic scan waits while the grid needs thumbnails
            thumbnails::generate_thumbnail(std::path::Path::new(&source_path), &destination, max_side)?
        };
        Ok(GeneratedThumbnail { path: destination.to_string_lossy().into_owned(), width: size.width, height: size.height })
    })
    .await
    .map_err(|error| error.to_string())?
}

// Les aperçus (RAW, HEIC, vidéo) ont le même nom de cache que les miniatures (chemin, taille, date du fichier), dans leur propre dossier.
pub(crate) fn raw_preview_cache_file(raw_previews_dir: &Path, source_path: &str) -> Result<PathBuf, String> {
    thumbnail_cache_file(raw_previews_dir, source_path)
}

/// Dossiers du cache d'images (miniatures, aperçus extraits des RAW / HEIC / vidéos).
#[derive(Clone)]
pub(crate) struct ImageCacheDirs {
    pub thumbnails: PathBuf,
    pub raw_previews: PathBuf,
}

impl ImageCacheDirs {
    pub fn of(state: &AppState) -> Self {
        Self { thumbnails: state.thumbnails_dir(), raw_previews: state.raw_previews_dir() }
    }
}

/// Écriture de métadonnées seules (note, couleur, mots-clés, titre, zones de visage…) : l'image ne change pas, mais la taille et la date du
/// fichier, dont dépend le nom de sa miniature et de son aperçu en cache, si. Ceux-ci sont renommés pour suivre le fichier réécrit, au lieu
/// d'être régénérés au prochain affichage (redémarrage compris). Un sidecar écrit ne change pas le fichier : rien à faire.
pub(crate) fn keep_cached_images<T>(dirs: &ImageCacheDirs, path: &str, write: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let _priority = runtime::PriorityGuard::new(); // every metadata write goes through here: the semantic scan waits meanwhile
    let before = [thumbnail_cache_file(&dirs.thumbnails, path).ok(), raw_preview_cache_file(&dirs.raw_previews, path).ok()];
    let result = write()?;
    let after = [thumbnail_cache_file(&dirs.thumbnails, path).ok(), raw_preview_cache_file(&dirs.raw_previews, path).ok()];
    for (old, new) in before.into_iter().zip(after) {
        // Même nom (fichier inchangé) : surtout ne pas passer par carry_cache_file, qui supprimerait le fichier en cache.
        if old.is_some() && new.is_some() && old != new { carry_cache_file(old, new); }
    }
    Ok(result)
}

/// Re-stamps up-to-date cache rows (`photo_phash`, metadata-tolerant `photo_hashes` mode 1, and `photo_embeddings`) after a metadata-only
/// write by photoboggan so unchanged pixels are not re-hashed or re-analysed. Rows whose `(size, modified)` did not match `(old_size,
/// old_modified)` are left untouched so already-expired entries are never resurrected.
pub(crate) fn restamp_photo_caches(
    conn: &rusqlite::Connection,
    photo_id: i64,
    old_size: i64,
    old_modified: i64,
    new_size: i64,
    new_modified: i64,
) {
    if old_size <= 0 || (old_size == new_size && old_modified == new_modified) {
        return;
    }
    let queries = [
        "UPDATE photo_phash SET size = ?1, modified = ?2 WHERE photo_id = ?3 AND size = ?4 AND modified = ?5",
        "UPDATE photo_hashes SET size = ?1, modified = ?2 WHERE photo_id = ?3 AND mode = 1 AND tolerant = 1 AND size = ?4 AND modified = ?5",
        "UPDATE photo_embeddings SET file_size = ?1, file_mtime = ?2 WHERE photo_id = ?3 AND file_size = ?4 AND file_mtime = ?5",
    ];
    for sql in queries {
        if let Err(error) = conn.execute(sql, params![new_size, new_modified, photo_id, old_size, old_modified]) {
            if !error.to_string().contains("no such table") {
                eprintln!("Cache restamp failed for photo {photo_id}: {error}");
            }
        }
    }
}

/// Écrit `bytes` dans le cache sous `destination` : fichier temporaire du même dossier (préfixe `prefix`) puis renommage ; le temporaire est supprimé
/// en cas d'erreur. Un fichier déjà présent à la fin (écrit entre-temps par une autre tâche) est accepté.
fn write_cache_file(destination: &Path, prefix: &str, bytes: &[u8]) -> Result<(), String> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let parent = destination.parent().ok_or("Dossier de cache invalide")?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let temp = parent.join(format!("{prefix}-{}-{}.tmp", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed)));
    if let Err(error) = fs::write(&temp, bytes) {
        let _ = fs::remove_file(&temp); // écriture partielle (disque plein…)
        return Err(error.to_string());
    }
    if let Err(error) = fs::rename(&temp, destination) {
        let _ = fs::remove_file(&temp);
        if !destination.is_file() { return Err(error.to_string()); }
    }
    Ok(())
}

// Aperçu d'une vidéo : image fixe plus grande que la miniature de la grille (voir video.rs), mise en cache comme les aperçus RAW.
const VIDEO_PREVIEW_MAX_SIDE: usize = 1280;

#[tauri::command(async)]
fn get_raw_preview_path(state: State<'_, AppState>, source_path: String) -> Result<String, String> {
    let preview_path = raw_preview_cache_file(&state.raw_previews_dir(), &source_path)?;
    if is_non_empty_file(&preview_path) {
        return Ok(preview_path.to_string_lossy().into_owned());
    }
    if video::is_video_path(Path::new(&source_path)) {
        thumbnails::generate_video_preview(Path::new(&source_path), &preview_path, VIDEO_PREVIEW_MAX_SIDE)?;
        return Ok(preview_path.to_string_lossy().into_owned());
    }
    let jpeg_bytes = if heif::is_heif_path(Path::new(&source_path)) {
        // HEIC / HEIF : le webview ne sait pas les lire, on affiche un JPEG pleine résolution décodé en Rust (mis en cache comme les aperçus RAW).
        heif::preview_jpeg(Path::new(&source_path))?
    } else {
        // Orientation EXIF de l'aperçu alignée sur celle de la miniature (le webview applique le tag de l'aperçu lui-même).
        let source = Path::new(&source_path);
        let jpeg = thumbnails::extract_raw_preview(source)?;
        if thumbnails::is_raw_path(source) { thumbnails::preview_with_orientation(source, jpeg) } else { jpeg }
    };
    write_cache_file(&preview_path, "prev", &jpeg_bytes)?;
    Ok(preview_path.to_string_lossy().into_owned())
}

#[tauri::command(async)]
fn save_thumbnail_cache(state: State<'_, AppState>, source_path: String, data_url: String) -> Result<String, String> {
    let encoded = data_url.strip_prefix("data:image/jpeg;base64,").ok_or("Format de miniature non pris en charge")?;
    let bytes = decode_thumbnail_base64(encoded)?;
    let path = thumbnail_cache_file(&state.thumbnails_dir(), &source_path)?;
    if is_non_empty_file(&path) { return Ok(path.to_string_lossy().into_owned()); }
    write_cache_file(&path, "thumb", &bytes)?;
    Ok(path.to_string_lossy().into_owned())
}

// Vidage miniatures
#[tauri::command(async)]
fn clear_thumbnail_cache(state: State<'_, AppState>) -> Result<(), String> {
    let dir = state.thumbnails_dir();
    // Les fichiers qui ne peuvent pas être supprimés (utilisés par un autre programme) sont comptés : le vidage n'est jamais annoncé réussi à tort.
    let mut failed = 0usize;
    if dir.is_dir() {
        for path in cache_files(&dir) {
            if fs::remove_file(&path).is_err() { failed += 1; }
        }
        remove_empty_cache_subdirs(&dir);
    }
    if failed > 0 { return Err(format!("{failed} miniature(s) n'ont pas pu être supprimées (fichier utilisé par un autre programme ?)")); }
    Ok(())
}

// Supprime du cache (miniatures et aperçus RAW / vidéo) les fichiers qui ne correspondent plus à aucune photo du catalogue : photo modifiée (taille ou date
// changées, donc nom de cache différent), supprimée ou déplacée hors de l'application. Le nom de cache est recalculé pour chaque photo du catalogue
// (une lecture de taille et de date par fichier, aucun décodage d'image) ; tout fichier du cache hors de cet ensemble est supprimé. Renvoie leur nombre.
// Une photo dont le fichier a disparu n'a pas de nom attendu : son cache part aussi (il serait régénéré si elle réapparaissait). La purge est reportée
// (erreur) quand un dossier suivi est injoignable (disque externe débranché, partage coupé : les noms de cache de ses photos sont alors inconnus et
// seraient supprimés) ou quand un fichier du catalogue est illisible pour une autre raison qu'une absence.
pub(crate) fn purge_orphan_cache(pool: &DbPool, thumbnails_dir: &Path, raw_previews_dir: &Path) -> Result<usize, String> {
    use rayon::prelude::*;
    let _priority = runtime::PriorityGuard::new(); // the semantic scan waits while every catalogue file is checked
    if db::get_folders(pool).iter().any(|folder| !tracked_root_is_reachable(&folder.path)) {
        return Err("Un dossier suivi est injoignable (disque débranché ?) : nettoyage des miniatures reporté".to_string());
    }
    let conn = pool.get().map_err(|error| error.to_string())?;
    let photo_paths: Vec<String> = {
        let mut statement = conn.prepare("SELECT path FROM photos").map_err(|error| error.to_string())?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0)).map_err(|error| error.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|error| error.to_string())?
    };
    let unreadable = AtomicUsize::new(0);
    let expected: std::collections::HashSet<u64> = photo_paths
        .par_iter()
        .filter_map(|path| match fs::metadata(path) {
            Ok(metadata) => Some(cache_hash_from_meta(path, &metadata)),
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound { unreadable.fetch_add(1, Ordering::Relaxed); }
                None
            }
        })
        .collect();
    let unreadable = unreadable.load(Ordering::Relaxed);
    if unreadable > 0 { return Err(format!("{unreadable} fichier(s) du catalogue illisibles : nettoyage des miniatures reporté")); }
    let mut removed = 0;
    for dir in [thumbnails_dir, raw_previews_dir] {
        for path in cache_files(dir) {
            if !path.extension().is_some_and(|extension| extension == "jpg") { continue; }
            let is_expected = path.file_stem()
                .and_then(|stem| stem.to_str())
                .filter(|stem| stem.len() == 16 && stem.is_ascii()
                    && path.parent().is_some_and(|p| p.parent() == Some(dir) && p.file_name().and_then(|n| n.to_str()) == Some(&stem[..2])))
                .and_then(|stem| u64::from_str_radix(stem, 16).ok())
                .is_some_and(|hash| expected.contains(&hash));
            if !is_expected && fs::remove_file(&path).is_ok() { removed += 1; }
        }
    }
    Ok(removed)
}

// Bouton « Supprimer les miniatures orphelines » (Paramètres > Stockage) ; la même purge termine le rescan complet (voir rescan_all_folders).
#[tauri::command]
async fn purge_orphan_thumbnails(state: State<'_, AppState>) -> Result<usize, String> {
    let pool = state.pool();
    let (thumbnails_dir, raw_previews_dir) = (state.thumbnails_dir(), state.raw_previews_dir());
    tokio::task::spawn_blocking(move || purge_orphan_cache(&pool, &thumbnails_dir, &raw_previews_dir))
        .await
        .map_err(|error| error.to_string())?
}

// Tailles de cache proposées. 512 px minimum : la détection des visages lit les miniatures en cache et YuNet travaille en 640 px
// (une miniature de 256 px ferait manquer les petits visages).
const THUMBNAIL_CACHE_SIZES: [u32; 3] = [512, 768, 1024];

/// Cache size of a new installation: `thumbnailCacheSize` of src/defaults.jsonc, the file that also feeds the frontend. Both sides must
/// agree, since the grid caps the display size with it and the setter is only called when the user changes the value. 512 if the value is
/// missing or not one of `THUMBNAIL_CACHE_SIZES`.
fn default_thumbnail_cache_size() -> u32 {
    const DEFAULTS_FILE: &str = include_str!("../../src/defaults.jsonc");
    // Same parsing rule as the frontend (settings-defaults.js) and face_detect.rs: full-line `//` comments are dropped.
    let json: String = DEFAULTS_FILE.lines().filter(|line| !line.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    serde_json::from_str::<serde_json::Value>(&json).ok()
        .and_then(|root| root["thumbnailCacheSize"].as_u64())
        .and_then(|size| u32::try_from(size).ok())
        .filter(|size| THUMBNAIL_CACHE_SIZES.contains(size))
        .unwrap_or(512)
}

/// Cache size used at startup: the one saved in config.json when it is valid, otherwise the shared default.
fn startup_thumbnail_cache_size(saved: Option<u32>) -> u32 {
    saved.filter(|size| THUMBNAIL_CACHE_SIZES.contains(size)).unwrap_or_else(default_thumbnail_cache_size)
}

#[tauri::command(async)]
fn set_thumbnail_cache_size(app: tauri::AppHandle, state: State<'_, AppState>, size: u32) -> Result<(), String> {
    if !THUMBNAIL_CACHE_SIZES.contains(&size) {
        return Err("Taille de miniature non valide".into());
    }
    {
        let mut guard = state.thumbnail_cache_size.write().map_err(|e| e.to_string())?;
        *guard = size;
    }
    update_config(&app, |config| {
        config.thumbnail_cache_size = Some(size);
        true
    })?;
    Ok(())
}

/// Thumbnail quality chosen in Settings > Storage: "normal" or "high". Applies to thumbnails written from now on,
/// existing ones are kept (the user did not ask for the cache to be rebuilt).
#[tauri::command(async)]
fn set_thumbnail_quality(app: tauri::AppHandle, quality: String) -> Result<(), String> {
    let high = match quality.as_str() {
        "normal" => false,
        "high" => true,
        _ => return Err("Qualité de miniature non valide".into()),
    };
    update_config(&app, |config| {
        config.thumbnail_quality = Some(quality);
        true
    })?;
    thumbnails::set_high_quality_thumbnails(high);
    Ok(())
}


#[tauri::command(async)]
fn get_folders(state: State<'_, AppState>) -> Vec<TrackedFolder> {
    let pool = state.pool();
    db::get_folders(&pool)
}

#[tauri::command]
// Ajoute le dossier à la liste des dossiers suivis, sans le scanner : l'interface met le scan en file d'attente (commande `scan_folder`),
// pour que plusieurs scans ne tournent jamais en même temps.
async fn add_folder(state: State<'_, AppState>, path: String) -> Result<Vec<TrackedFolder>, String> {
    let pool = state.pool();
    db::add_folder(&pool, &path)?;
    let folders = db::get_folders(&pool);
    Ok(folders)
}

#[tauri::command(async)]
fn remove_folder(state: State<'_, AppState>, id: i64, path: String) -> Result<Vec<TrackedFolder>, String> {
    let pool = state.pool();
    db::remove_folder(&pool, id, &path)?;
    Ok(db::get_folders(&pool))
}

fn path_segments(path: &str) -> Vec<&str> {
    path.split(['\\', '/']).filter(|segment| !segment.is_empty()).collect()
}

// Chemin réel d'un dossier de l'arborescence : le dossier suivi qui le contient, tel qu'il est enregistré, suivi des segments relatifs.
// L'arborescence de l'interface assemble ses chemins avec des « / » : les relire tels quels enregistrerait les photos sous un autre texte de chemin
// (« D:\Photos/2024\a.jpg » au lieu de « D:\Photos\2024\a.jpg ») et créerait des doublons en base. Renvoie None si le dossier n'est pas suivi.
pub(crate) fn resolve_tracked_folder(pool: &DbPool, requested: &str) -> Option<PathBuf> {
    let requested_segments = path_segments(requested);
    if requested_segments.iter().any(|segment| matches!(*segment, "." | "..")) {
        return None;
    }
    db::get_folders(pool).into_iter().find_map(|folder| {
        let root_segments = path_segments(&folder.path);
        let inside_root = !root_segments.is_empty()
            && requested_segments.len() >= root_segments.len()
            && root_segments.iter().zip(&requested_segments).all(|(root, part)| root.to_lowercase() == part.to_lowercase());
        if !inside_root { return None; }
        let mut resolved = PathBuf::from(&folder.path);
        for segment in &requested_segments[root_segments.len()..] { resolved.push(segment); }
        // Canonical containment when the tracked root exists on disk (blocks symlink/junction escapes).
        if let Ok(canon_root) = fs::canonicalize(&folder.path) {
            let mut probe = resolved.as_path();
            while !probe.exists() {
                let Some(parent) = probe.parent() else { break; };
                probe = parent;
            }
            if let Ok(canon_existing) = fs::canonicalize(probe) {
                if !canon_existing.starts_with(&canon_root) {
                    return None;
                }
            }
        }
        Some(resolved)
    })
}

// Exporte le rapport d'intégrité en .txt dans le dossier choisi par l'utilisateur : texte d'en-tête fourni par l'interface, puis fichiers suspects au format CSV.
// Renvoie le chemin du fichier créé (jamais d'écrasement).
#[tauri::command(async)]
fn export_integrity_report(directory: String, preamble: String, headers: Vec<String>, rows: Vec<integrity::IntegrityIssue>) -> Result<String, String> {
    integrity::write_report(Path::new(&directory), &preamble, &headers, &rows).map(|file| file.to_string_lossy().into_owned())
}

// Ouvre un dossier de l'arborescence dans le gestionnaire de fichiers par défaut de l'OS (Explorateur Windows, Finder, gestionnaire Linux).
// Utilise le plugin opener déjà intégré, sans nouvelle dépendance.
#[tauri::command(async)]
fn open_folder_in_file_manager(state: State<'_, AppState>, path: String) -> Result<(), String> {
    let pool = state.pool();
    let folder = resolve_tracked_folder(&pool, &path).ok_or_else(|| format!("Dossier non suivi : {path}"))?;
    if !folder.is_dir() { return Err(format!("Dossier introuvable : {path}")); }
    let native: PathBuf = folder.components().collect();
    let native = native.to_string_lossy().into_owned();
    tauri_plugin_opener::open_path(native.as_str(), None::<&str>).map_err(|error| format!("Impossible d'ouvrir {native} : {error}"))
}

// Validates and creates a single child directory inside `parent_folder` without overwriting any existing entry.
fn create_child_dir(parent_folder: &Path, name: &str) -> Result<PathBuf, String> {
    let name = validate_new_name(name)?;
    if !parent_folder.is_dir() {
        return Err(format!("Dossier introuvable : {}", parent_folder.display()));
    }
    let target = parent_folder.join(name);
    if target.exists() {
        return Err(format!("« {name} » existe déjà dans ce dossier"));
    }
    fs::create_dir(&target).map_err(|error| format!("Création impossible : {error}"))?;
    Ok(target)
}

// Crée un sous-dossier dans un dossier de l'arborescence (suivi ou sous-dossier d'un dossier suivi). Le nom est vérifié ici : un seul niveau,
// sans caractère interdit par Windows (le même nom reste donc valide sous Linux et macOS), et jamais d'écrasement d'un dossier ou fichier existant.
#[tauri::command(async)]
fn create_subfolder(state: State<'_, AppState>, parent: String, name: String) -> Result<(), String> {
    let pool = state.pool();
    let parent_folder = resolve_tracked_folder(&pool, &parent).ok_or_else(|| format!("Dossier non suivi : {parent}"))?;
    create_child_dir(&parent_folder, &name)?;
    Ok(())
}

// Creates a subfolder inside any existing absolute destination folder (e.g. for Resize outside tracked library folders).
fn create_destination_subfolder_in(parent: &str, name: &str) -> Result<PathBuf, String> {
    let trimmed = parent.trim();
    let parent_path = Path::new(trimmed);
    if trimmed.is_empty()
        || !parent_path.is_absolute()
        || parent_path.components().any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(format!("Dossier parent invalide : {parent}"));
    }
    create_child_dir(parent_path, name)
}

#[tauri::command(async)]
fn create_destination_subfolder(parent: String, name: String) -> Result<String, String> {
    create_destination_subfolder_in(&parent, &name).map(|p| p.to_string_lossy().into_owned())
}

// Liste tous les sous-dossiers présents sur le disque sous les dossiers suivis. L'arborescence de l'interface est déduite des photos : cette liste
// sert à y montrer aussi les dossiers sans photo (option « Afficher les dossiers vides »), par exemple pour y déplacer ou copier des photos.
// Les dossiers cachés (nom commençant par « . ») et les dossiers système Windows (« $RECYCLE.BIN »…) sont ignorés ; les liens symboliques ne sont pas suivis.
#[tauri::command(async)]
fn list_disk_folders(state: State<'_, AppState>) -> Vec<String> {
    let pool = state.pool();
    let mut result = Vec::new();
    for tracked in db::get_folders(&pool) {
        let walker = walkdir::WalkDir::new(&tracked.path).min_depth(1).into_iter()
            // Folders hidden by a path criterion of the active privacy sets stay hidden here too (even with « Afficher les dossiers vides »).
            .filter_entry(|entry| entry.depth() == 0 || (!entry.file_name().to_string_lossy().starts_with(['.', '$']) && !privacy::is_private_folder(&entry.path().to_string_lossy())));
        for entry in walker.flatten() {
            if entry.file_type().is_dir() { result.push(entry.path().to_string_lossy().into_owned()); }
        }
    }
    result
}

// Catalog records of a list of paths (results of the duplicate search); unknown paths are left out.
#[tauri::command(async)]
fn get_photos_by_paths(state: State<'_, AppState>, paths: Vec<String>) -> Vec<Photo> {
    db::get_photos_by_paths(&state.pool(), &paths).unwrap_or_else(|error| {
        app_log::log_error("Photos by path unavailable", error);
        Vec::new()
    })
}

// Catalog records of a list of photo ids (results of the content search); unknown ids are left out.
#[tauri::command(async)]
fn get_photos_by_ids(state: State<'_, AppState>, ids: Vec<i64>) -> Vec<Photo> {
    db::get_photos_by_ids(&state.pool(), &ids).unwrap_or_else(|error| {
        app_log::log_error("Photos by id unavailable", error);
        Vec::new()
    })
}

// `sort_key` / `sort_order` (optional, default newest first): the interface sort, so that a capped list holds the right photos.
// `prefilter` (optional): filters applied before the cut on large folders (see `db::PhotoPrefilter`).
// Async: the query can take a few hundred milliseconds on a large catalogue, and must not freeze the window meanwhile.
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
fn get_photos_paginated(state: State<'_, AppState>, offset: i32, limit: i32, folder_filter: Option<String>, recursive: bool, sort_key: Option<String>, sort_order: Option<String>, prefilter: Option<db::PhotoPrefilter>) -> Vec<Photo> {
    let pool = state.pool();
    let ascending = sort_order.as_deref() == Some("asc");
    let prefilter = prefilter.unwrap_or_default();
    // L'interface attend une liste : une erreur est tracée et donne une liste vide plutôt qu'un rejet de la commande.
    db::get_photos_filtered(&pool, offset, limit, folder_filter, recursive, sort_key.as_deref().unwrap_or("taken"), ascending, &prefilter).unwrap_or_else(|error| {
        app_log::log_error("Photo list unavailable", error);
        Vec::new()
    })
}

// Number of photos of a folder (or of the whole catalogue), optionally prefiltered: it decides whether the backend prefilters, and
// the warning shown when the list is capped. An error gives `None`: the interface then shows no number rather than a wrong one.
#[tauri::command(async)]
fn count_photos(state: State<'_, AppState>, folder_filter: Option<String>, recursive: bool, prefilter: Option<db::PhotoPrefilter>) -> Option<i64> {
    db::count_photos(&state.pool(), folder_filter, recursive, &prefilter.unwrap_or_default()).map_err(|error| app_log::log_error("Photo count unavailable", error)).ok()
}

// Photos et vidéos de chaque dossier du catalogue (niveau direct), pour l'option « Montrer le nombre de photos des dossiers ».
#[tauri::command(async)]
fn get_folder_counts(state: State<'_, AppState>) -> std::collections::HashMap<String, i64> {
    let pool = state.pool();
    db::get_folder_counts(&pool).unwrap_or_else(|error| {
        app_log::log_error("Folder counts unavailable", error);
        std::collections::HashMap::new()
    })
}

/// Photo visée par une écriture de marquage (identifiant et chemin du catalogue).
/// Optional values of its own (undo, which gives every photo back its previous value): they replace those of the batch for this photo.
#[derive(serde::Deserialize)]
struct MarkingTarget {
    id: i64,
    path: String,
    #[serde(default)]
    rating: Option<i32>,
    #[serde(default)]
    color_flag: Option<String>,
    #[serde(default)]
    pick_flag: Option<String>,
}

#[derive(serde::Serialize)]
struct MarkingFailure {
    photo_id: i64,
    path: String,
    error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    sidecar_conflict: Option<exif::SidecarConflict>,
}

#[derive(Debug)]
struct MarkingError {
    message: String,
    sidecar_conflict: Option<exif::SidecarConflict>,
}

impl From<String> for MarkingError {
    fn from(message: String) -> Self {
        Self { message, sidecar_conflict: None }
    }
}

#[derive(serde::Serialize)]
struct SiblingMarkingUpdate {
    id: i64,
    rating: i32,
    color_flag: String,
    pick_flag: String,
    effective_modified: i64,
}

#[derive(serde::Serialize)]
struct MarkingResult {
    /// Photos écrites (fichier et base).
    written: Vec<i64>,
    /// New `photos.effective_modified` of the written photos whose file or sidecar was rewritten (the interface re-sorts by modification date with it).
    dates: Vec<WrittenDate>,
    failed: Vec<MarkingFailure>,
    /// Photos laissées intactes parce que la tâche a été arrêtée.
    cancelled: usize,
    /// Siblings outside the batch sharing the same `photo.xmp` sidecar, refreshed immediately.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sibling_updates: Vec<SiblingMarkingUpdate>,
}

/// Effective modification date (ms, see `library_sync::effective_modified_millis`) of a photo a write has just changed.
#[derive(serde::Serialize)]
struct WrittenDate {
    id: i64,
    effective_modified: i64,
}

/// Note, couleur et/ou fanion pick d'un lot de photos, en une commande (directe, ou tâche de la file avec `task_id` : progression et arrêt).
/// Seules les valeurs fournies sont modifiées : écrire la note ne touche pas au xmp:Label (qui peut contenir une valeur non reconnue par
/// l'application), ni au fanion pick, et inversement. Les écritures sur une même image sont sérialisées par `exiftool::path_lock`.
#[tauri::command]
async fn update_photos_marking(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    photos: Vec<MarkingTarget>,
    rating: Option<i32>,
    color_flag: Option<String>,
    pick_flag: Option<String>,
    task_id: Option<String>,
) -> Result<MarkingResult, String> {
    // Values of each photo (its own, else those of the batch), all checked before any write: an invalid value refuses the whole batch.
    struct Prepared {
        photo: MarkingTarget,
        rating: Option<i32>,
        label: Option<Option<&'static str>>,
        pick: Option<&'static str>,
        color_flag: Option<String>,
    }
    let prepared = photos
        .into_iter()
        .map(|photo| -> Result<Prepared, String> {
            let rating = photo.rating.or(rating).map(|value| value.clamp(0, 5));
            let color_flag = photo.color_flag.clone().or_else(|| color_flag.clone());
            let label = color_flag.as_deref().map(exif::label_for_color_flag).transpose()?;
            let pick = photo.pick_flag.as_deref().or(pick_flag.as_deref()).map(exif::normalize_pick_flag).transpose()?;
            Ok(Prepared { photo, rating, label, pick, color_flag })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let pool = state.pool();
    let dirs = ImageCacheDirs::of(&state);
    let cancel = task_id.as_deref().map(scan_cancel_flag);
    let worker_task_id = task_id.clone();
    let outcome = tokio::task::spawn_blocking(move || -> Result<MarkingResult, String> {
        let total = prepared.len().max(1);
        let done = AtomicUsize::new(0);
        let threads = rayon::ThreadPoolBuilder::new().num_threads(3).build().map_err(|error| error.to_string())?;
        // None : photo non traitée (tâche arrêtée) ; Some(Err(error)) : échec ; Some(Ok(None)) : rien à écrire ; Some(Ok(Some(date))) : nouvelle date effective.
        let outcomes: Vec<(MarkingTarget, Option<Result<Option<i64>, MarkingError>>)> = threads.install(|| {
            prepared
                .into_par_iter()
                .map(|Prepared { photo, rating, label, pick, color_flag }| {
                    if cancel.as_ref().is_some_and(|flag| flag.load(Ordering::SeqCst)) { return (photo, None); }
                    let result = write_photo_marking(&pool, &dirs, photo.id, &photo.path, rating, label, pick, color_flag.as_deref());
                    let finished = done.fetch_add(1, Ordering::SeqCst) + 1;
                    if let Some(id) = &worker_task_id {
                        let _ = app.emit("scan-progress", ScanProgress { task_id: id.clone(), percent: (finished * 100 / total) as u32 });
                    }
                    (photo, Some(result))
                })
                .collect()
        });
        let mut result = MarkingResult { written: Vec::new(), dates: Vec::new(), failed: Vec::new(), cancelled: 0, sibling_updates: Vec::new() };
        let mut batch_ids: std::collections::HashSet<i64> = std::collections::HashSet::new();
        let mut written_paths: Vec<String> = Vec::new();
        for (photo, outcome) in outcomes {
            batch_ids.insert(photo.id);
            match outcome {
                None => result.cancelled += 1,
                Some(Ok(effective_modified)) => {
                    result.written.push(photo.id);
                    if let Some(effective_modified) = effective_modified {
                        result.dates.push(WrittenDate { id: photo.id, effective_modified });
                        written_paths.push(photo.path);
                    }
                }
                Some(Err(error)) => result.failed.push(MarkingFailure {
                    photo_id: photo.id,
                    path: photo.path,
                    error: error.message,
                    sidecar_conflict: error.sidecar_conflict,
                }),
            }
        }
        if !written_paths.is_empty() && exiftool::compatible_sidecar_naming() {
            if let Ok(conn) = pool.get() {
                let mut seen_siblings = batch_ids;
                for path in &written_paths {
                    for (sib_id, sib_path) in library_sync::find_shared_sidecar_siblings(&conn, Path::new(path), &seen_siblings) {
                        seen_siblings.insert(sib_id);
                        let sib_obj = Path::new(&sib_path);
                        exiftool::record_path_write(sib_obj);
                        let meta = exif::read_marking(sib_obj);
                        let image_modified = fs::metadata(sib_obj).map(|m| library_sync::modified_millis(&m)).unwrap_or(0);
                        let eff = library_sync::effective_modified_millis(sib_obj, image_modified);
                        if conn.execute(
                            "UPDATE photos SET rating = ?1, color_flag = ?2, pick_flag = ?3, effective_modified = ?4 WHERE id = ?5",
                            params![meta.rating, meta.color_flag, meta.pick_flag, eff, sib_id],
                        ).is_ok() {
                            result.sibling_updates.push(SiblingMarkingUpdate {
                                id: sib_id,
                                rating: meta.rating,
                                color_flag: meta.color_flag,
                                pick_flag: meta.pick_flag,
                                effective_modified: eff,
                            });
                        }
                    }
                }
            }
        }
        Ok(result)
    })
    .await;
    if let Some(id) = &task_id { release_scan_cancel_flag(id); }
    outcome.map_err(|error| error.to_string())?
}

/// Marks `id` in the catalog (`file_size = -1`) so the next incremental sync re-reads the photo and its sidecar.
/// Used when a write succeeded on disk but verification read-back or catalog update failed.
fn mark_photo_for_resync(pool: &DbPool, id: i64) {
    if let Ok(conn) = pool.get() {
        let _ = conn.execute("UPDATE photos SET file_size = -1 WHERE id = ?1", params![id]);
    }
}

/// Marquage d'une photo : fichier (ou sidecar), puis base. `label` et `pick` déjà vérifiés ; `color_flag` : valeur enregistrée en base.
/// La miniature et l'aperçu en cache suivent le fichier réécrit (`keep_cached_images`).
/// Returns the new `effective_modified` (None: nothing to write). `modified` stays the image file's own mtime, even when only a sidecar was written.
#[allow(clippy::too_many_arguments)]
fn write_photo_marking_with(
    pool: &DbPool,
    dirs: &ImageCacheDirs,
    id: i64,
    path: &str,
    rating: Option<i32>,
    label: Option<Option<&'static str>>,
    pick: Option<&'static str>,
    color_flag: Option<&str>,
    write_fn: impl FnOnce(&str, &std::sync::MutexGuard<'static, ()>, exif::XmpEdit) -> std::io::Result<()>,
) -> Result<Option<i64>, MarkingError> {
    if rating.is_none() && label.is_none() && pick.is_none() { return Ok(None); }
    // Hold one non-reentrant `path_lock` across write, cache update, read-back, and SQL commit.
    let path_obj = Path::new(path);
    let guard = exiftool::path_lock(path_obj);
    keep_cached_images(dirs, path, || write_fn(path, &guard, exif::XmpEdit { rating, label, pick }).map_err(|e| e.to_string()))?;
    // The file is read back before the catalog is updated: a write that did not put the value where the interface reads it (ignored field,
    // read order, sidecar of another file) is a failure, never shown as written. Only the marking is read (exif::read_marking): negligible cost.
    if let Some(difference) = exif::marking_mismatch(&exif::read_marking(path_obj), rating, color_flag, pick) {
        let sidecar_conflict = exif::detect_sidecar_conflict(path_obj, || {
            exif::marking_mismatch(&exif::read_marking_without_sidecar(path_obj), rating, color_flag, pick).is_none()
        });
        mark_photo_for_resync(pool, id);
        return Err(MarkingError { message: difference, sidecar_conflict });
    }
    let result = (|| -> Result<i64, String> {
        let conn = pool.get().map_err(|error| error.to_string())?;
        let metadata = fs::metadata(path).map_err(|error| format!("Fichier introuvable après l'écriture : {error}"))?;
        let tx = conn.unchecked_transaction().map_err(|error| error.to_string())?;
        let previous: (i64, i64) = tx
            .query_row("SELECT COALESCE(file_size, 0), COALESCE(modified, 0) FROM photos WHERE id = ?1", params![id], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap_or((0, 0));
        // `modified` = the image file's mtime (unchanged when only the sidecar was written); `effective_modified` also counts the sidecar's.
        let new_size = metadata.len() as i64;
        let image_modified = library_sync::modified_millis(&metadata);
        let effective_modified = library_sync::effective_modified_millis(path_obj, image_modified);
        tx.execute("UPDATE photos SET file_size = ?, modified = ?, effective_modified = ? WHERE id = ?", params![new_size, image_modified, effective_modified, id])
            .map_err(|error| error.to_string())?;
        restamp_photo_caches(&tx, id, previous.0, previous.1, new_size, image_modified);
        if let Some(rating) = rating {
            tx.execute("UPDATE photos SET rating = ? WHERE id = ?", params![rating, id]).map_err(|error| error.to_string())?;
        }
        if let Some(flag) = color_flag {
            tx.execute("UPDATE photos SET color_flag = ? WHERE id = ?", params![exif::normalize_color_flag(flag), id]).map_err(|error| error.to_string())?;
        }
        if let Some(pick) = pick {
            tx.execute("UPDATE photos SET pick_flag = ? WHERE id = ?", params![pick, id]).map_err(|error| error.to_string())?;
        }
        tx.commit().map_err(|error| error.to_string())?;
        Ok(effective_modified)
    })();
    match result {
        Ok(effective_modified) => Ok(Some(effective_modified)),
        Err(error) => {
            mark_photo_for_resync(pool, id);
            Err(MarkingError::from(error))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn write_photo_marking(
    pool: &DbPool,
    dirs: &ImageCacheDirs,
    id: i64,
    path: &str,
    rating: Option<i32>,
    label: Option<Option<&'static str>>,
    pick: Option<&'static str>,
    color_flag: Option<&str>,
) -> Result<Option<i64>, MarkingError> {
    write_photo_marking_with(pool, dirs, id, path, rating, label, pick, color_flag, exif::write_xmp_metadata_locked)
}

/// Photo turned by `rotate_photos`: its new `view_fix` (see `orientation::Resolved`), which the interface applies to the original it shows.
#[derive(serde::Serialize)]
struct RotatedPhoto {
    id: i64,
    orientation: u32,
    view_fix: u32,
    /// New `photos.effective_modified` (the tag lives in the file or in its sidecar): the interface re-sorts by modification date with it.
    effective_modified: i64,
}

#[derive(serde::Serialize)]
struct RotationResult {
    written: Vec<RotatedPhoto>,
    failed: Vec<MarkingFailure>,
    /// Photos left untouched because the task was stopped.
    cancelled: usize,
    /// Siblings outside the batch sharing the same `photo.xmp` sidecar, refreshed immediately.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sibling_updates: Vec<RotatedPhoto>,
}

/// Lossless rotation of a batch of photos by `quarter_turns` (1: clockwise, -1: counterclockwise, 2: 180°): only the orientation tag changes
/// (see orientation.rs). Undoing is the opposite rotation, which gives back the exact previous value. Direct command, or task of the queue with
/// `task_id` (progress and stop), like `update_photos_marking`.
#[tauri::command]
async fn rotate_photos(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    photos: Vec<MarkingTarget>,
    quarter_turns: i32,
    task_id: Option<String>,
) -> Result<RotationResult, String> {
    if quarter_turns.rem_euclid(4) == 0 {
        return Ok(RotationResult { written: Vec::new(), failed: Vec::new(), cancelled: 0, sibling_updates: Vec::new() });
    }
    let pool = state.pool();
    let dirs = ImageCacheDirs::of(&state);
    let cancel = task_id.as_deref().map(scan_cancel_flag);
    let worker_task_id = task_id.clone();
    let outcome = tokio::task::spawn_blocking(move || -> Result<RotationResult, String> {
        let mut batch_ids: std::collections::HashSet<i64> = std::collections::HashSet::new();
        let mut leaders: Vec<MarkingTarget> = Vec::with_capacity(photos.len());
        let mut followers_by_leader: std::collections::HashMap<i64, Vec<MarkingTarget>> = std::collections::HashMap::new();
        if exiftool::compatible_sidecar_naming() {
            let mut group_leader: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
            for photo in photos {
                batch_ids.insert(photo.id);
                let p = Path::new(&photo.path);
                if orientation::is_rotatable(p) && !exiftool::writes_in_file(p) {
                    let key = library_sync::xmp_lookup_key(&exif::sidecar_target(p).path);
                    if let Some(&leader_id) = group_leader.get(&key) {
                        followers_by_leader.entry(leader_id).or_default().push(photo);
                        continue;
                    }
                    group_leader.insert(key, photo.id);
                }
                leaders.push(photo);
            }
        } else {
            for photo in photos {
                batch_ids.insert(photo.id);
                leaders.push(photo);
            }
        }
        let total = leaders.len().max(1);
        let done = AtomicUsize::new(0);
        let threads = rayon::ThreadPoolBuilder::new().num_threads(3).build().map_err(|error| error.to_string())?;
        let outcomes: Vec<(MarkingTarget, Option<Result<(u32, u32, i64), String>>)> = threads.install(|| {
            leaders
                .into_par_iter()
                .map(|photo| {
                    if cancel.as_ref().is_some_and(|flag| flag.load(Ordering::SeqCst)) { return (photo, None); }
                    let result = rotate_photo(&pool, &dirs, photo.id, &photo.path, quarter_turns);
                    let finished = done.fetch_add(1, Ordering::SeqCst) + 1;
                    if let Some(id) = &worker_task_id {
                        let _ = app.emit("scan-progress", ScanProgress { task_id: id.clone(), percent: (finished * 100 / total) as u32 });
                    }
                    (photo, Some(result))
                })
                .collect()
        });
        let mut result = RotationResult { written: Vec::new(), failed: Vec::new(), cancelled: 0, sibling_updates: Vec::new() };
        let mut succeeded_paths: Vec<(i64, String)> = Vec::new();
        for (photo, outcome) in outcomes {
            match outcome {
                None => {
                    result.cancelled += 1 + followers_by_leader.get(&photo.id).map_or(0, Vec::len);
                }
                Some(Ok((orientation, view_fix, effective_modified))) => {
                    result.written.push(RotatedPhoto { id: photo.id, orientation, view_fix, effective_modified });
                    succeeded_paths.push((photo.id, photo.path));
                }
                Some(Err(error)) => {
                    if let Some(followers) = followers_by_leader.remove(&photo.id) {
                        for f in followers {
                            result.failed.push(MarkingFailure {
                                photo_id: f.id,
                                path: f.path,
                                error: error.clone(),
                                sidecar_conflict: None,
                            });
                        }
                    }
                    result.failed.push(MarkingFailure {
                        photo_id: photo.id,
                        path: photo.path,
                        error,
                        sidecar_conflict: None,
                    });
                }
            }
        }
        if !succeeded_paths.is_empty() && exiftool::compatible_sidecar_naming() {
            let conn_opt = pool.get().ok();
            let mut seen_siblings = batch_ids;
            let mut refresh_one = |id: i64, path: &str, is_batch_follower: bool| {
                let p = Path::new(path);
                exiftool::record_path_write(p);
                for file in [thumbnail_cache_file(&dirs.thumbnails, path).ok(), raw_preview_cache_file(&dirs.raw_previews, path).ok()].into_iter().flatten() {
                    let _ = fs::remove_file(file);
                }
                let after = orientation::read(p);
                let image_modified = fs::metadata(p).map(|m| library_sync::modified_millis(&m)).unwrap_or(0);
                let eff = library_sync::effective_modified_millis(p, image_modified);
                if let Some(conn) = &conn_opt {
                    let _ = conn.execute(
                        "UPDATE photos SET orientation = ?1, view_fix = ?2, effective_modified = ?3 WHERE id = ?4",
                        params![after.stored, after.view_fix, eff, id],
                    );
                }
                let entry = RotatedPhoto { id, orientation: after.stored, view_fix: after.view_fix, effective_modified: eff };
                if is_batch_follower {
                    result.written.push(entry);
                } else {
                    result.sibling_updates.push(entry);
                }
            };
            for (leader_id, leader_path) in &succeeded_paths {
                if let Some(followers) = followers_by_leader.remove(leader_id) {
                    for f in followers {
                        refresh_one(f.id, &f.path, true);
                    }
                }
                if let Some(conn) = &conn_opt {
                    for (sib_id, sib_path) in library_sync::find_shared_sidecar_siblings(conn, Path::new(leader_path), &seen_siblings) {
                        seen_siblings.insert(sib_id);
                        refresh_one(sib_id, &sib_path, false);
                    }
                }
            }
        }
        Ok(result)
    })
    .await;
    if let Some(id) = &task_id { release_scan_cancel_flag(id); }
    outcome.map_err(|error| error.to_string())?
}

/// Rotation of one photo: tag written, read back, cached images dropped (they are oriented), then catalog. Returns the new `orientation`, `view_fix`
/// and `effective_modified` (`modified` stays the image's own mtime, even when only a sidecar was written).
fn rotate_photo_with(
    pool: &DbPool,
    dirs: &ImageCacheDirs,
    id: i64,
    path: &str,
    quarter_turns: i32,
    write_fn: impl FnOnce(&Path, &std::sync::MutexGuard<'static, ()>, u32) -> std::io::Result<()>,
) -> Result<(u32, u32, i64), String> {
    let source = Path::new(path);
    if !orientation::is_rotatable(source) { return Err("Rotation sans perte impossible pour ce format (HEIC, HEIF, vidéo)".into()); }
    if let Some(sibling_name) = orientation::shared_sidecar_exif_conflict(source) {
        return Err(format!("shared_sidecar_exif_orientation_conflict:{sibling_name}"));
    }
    // Hold one non-reentrant `path_lock` across read, write, read-back, and DB update so concurrent rotations compose cleanly.
    let guard = exiftool::path_lock(source);
    let wanted = orientation::rotate(orientation::read(source).stored, quarter_turns);
    let _priority = runtime::PriorityGuard::new(); // like every metadata write (keep_cached_images): the semantic scan waits meanwhile
    let cached_before = [thumbnail_cache_file(&dirs.thumbnails, path).ok(), raw_preview_cache_file(&dirs.raw_previews, path).ok()];
    write_fn(source, &guard, wanted).map_err(|error| error.to_string())?;
    // The thumbnail and the preview are stored turned: both are dropped, under the old name (file rewritten) and the current one (sidecar
    // written, same file name), to be generated again on the next display.
    let cached_after = [thumbnail_cache_file(&dirs.thumbnails, path).ok(), raw_preview_cache_file(&dirs.raw_previews, path).ok()];
    for file in cached_before.into_iter().chain(cached_after).flatten() { let _ = fs::remove_file(file); }
    // Read back before the catalog is updated: a value that did not land where it is read is a failure, never shown as written.
    let after = orientation::read(source);
    if after.stored != wanted {
        mark_photo_for_resync(pool, id);
        return Err(format!("Orientation relue différente ({} au lieu de {wanted})", after.stored));
    }
    let result = (|| -> Result<(u32, u32, i64), String> {
        let metadata = fs::metadata(source).map_err(|error| format!("Fichier introuvable après l'écriture : {error}"))?;
        let conn = pool.get().map_err(|error| error.to_string())?;
        let image_modified = library_sync::modified_millis(&metadata);
        let effective_modified = library_sync::effective_modified_millis(source, image_modified);
        conn.execute(
            "UPDATE photos SET orientation = ?1, view_fix = ?2, file_size = ?3, modified = ?4, effective_modified = ?5 WHERE id = ?6",
            params![after.stored, after.view_fix, metadata.len() as i64, image_modified, effective_modified, id],
        )
        .map_err(|error| error.to_string())?;
        Ok((after.stored, after.view_fix, effective_modified))
    })();
    if result.is_err() {
        mark_photo_for_resync(pool, id);
    }
    result
}

fn rotate_photo(pool: &DbPool, dirs: &ImageCacheDirs, id: i64, path: &str, quarter_turns: i32) -> Result<(u32, u32, i64), String> {
    rotate_photo_with(pool, dirs, id, path, quarter_turns, orientation::write_locked)
}

#[derive(serde::Serialize)]
pub(crate) struct FileFailure {
    pub path: String,
    pub error: String,
}

#[derive(serde::Serialize)]
struct DeleteResult {
    deleted: Vec<String>,
    failed: Vec<FileFailure>,
}

#[derive(serde::Serialize)]
struct CopyResult {
    copied: usize,
    // Fichiers laissés de côté sur choix de l'utilisateur (« Passer » à la question du fichier existant).
    skipped: usize,
    failed: Vec<FileFailure>,
    /// Photos copied under another name because of a sidecar already there, and the log listing them.
    renamed_for_sidecar: Vec<SidecarRename>,
    log_path: Option<String>,
}

// Fichier à copier dont le nom existe déjà dans le dossier de destination : de quoi poser la question à l'utilisateur (tailles, dates en millisecondes).
#[derive(serde::Serialize)]
pub(crate) struct CopyConflict {
    pub path: String,
    pub name: String,
    pub source_size: u64,
    pub source_modified: i64,
    pub target_size: u64,
    pub target_modified: i64,
}

#[derive(serde::Serialize)]
pub(crate) struct MovedFile {
    pub from: String,
    pub to: String,
}

#[derive(serde::Serialize)]
struct MoveResult {
    moved: Vec<MovedFile>,
    // Photos déjà dans le dossier de destination : ni déplacées, ni en échec.
    skipped: usize,
    failed: Vec<FileFailure>,
    /// Photos moved under another name because of a sidecar already there, and the log listing them.
    renamed_for_sidecar: Vec<SidecarRename>,
    log_path: Option<String>,
}

// Contenu de la fenêtre « Infos » du menu contextuel : fichier, EXIF, XMP et IPTC.
#[tauri::command(async)]
fn get_photo_details(path: String) -> exif::MetadataDetails {
    exif::read_metadata_details(Path::new(&path))
}

#[derive(serde::Serialize)]
struct PhotoSidecar {
    name: String,
    path: String,
}

/// Active `.xmp` sidecar of `path`, if one exists on disk (used by the Info tab).
#[tauri::command(async)]
fn get_photo_sidecar(path: String) -> Option<PhotoSidecar> {
    let sidecar = exif::active_sidecar(Path::new(&path))?;
    let name = sidecar.file_name()?.to_string_lossy().into_owned();
    Some(PhotoSidecar { name, path: sidecar.to_string_lossy().into_owned() })
}

// File dates read from the disk (milliseconds since 1970). `None` when the system does not provide them (creation date on some Linux file systems)
// or the file is not found (unplugged disk). Used by the tooltip of the "Date taken" row of the Info tab.
#[derive(serde::Serialize)]
struct FileDates {
    created: Option<i64>,
    modified: Option<i64>,
}

#[tauri::command(async)]
fn get_file_dates(path: String) -> FileDates {
    let to_millis = |time: std::io::Result<std::time::SystemTime>| -> Option<i64> {
        let elapsed = time.ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
        i64::try_from(elapsed.as_millis()).ok()
    };
    match std::fs::metadata(&path) {
        Ok(metadata) => FileDates { created: to_millis(metadata.created()), modified: to_millis(metadata.modified()) },
        Err(_) => FileDates { created: None, modified: None },
    }
}

// Sidecar XMP à supprimer avec une photo. « photo.jpg.xmp » (extension complète + .xmp) appartient à ce seul fichier. « photo.xmp » (nom compatible
// digiKam, dernière extension remplacée) peut être partagé avec une paire RAW + JPEG : il n'est supprimé que si aucun autre fichier de même nom
// (hors .xmp) n'existe dans le dossier. Uses `active_sidecar_kind` so uppercase `.XMP` on Linux is also handled.
fn sidecar_to_trash(photo: &Path) -> Option<PathBuf> {
    match exif::active_sidecar_kind(photo) {
        Some(exif::ActiveSidecar::Appended(path)) => Some(path),
        Some(exif::ActiveSidecar::Compatible(path)) => {
            if has_same_stem_sibling(photo)? { None } else { Some(path) }
        }
        None => None,
    }
}

// Shared « photo.xmp » detection: see exif::has_same_stem_sibling.
use exif::has_same_stem_sibling;

// Nom de fichier ou de dossier saisi par l'utilisateur : un seul niveau, sans caractère interdit par Windows (le même nom reste valide sous Linux et
// macOS), ni point ou espace final, ni nom réservé de Windows (« CON », « NUL »…, avec ou sans extension).
pub(crate) fn validate_new_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() { return Err("Le nom ne peut pas être vide".into()); }
    if name.chars().any(|c| c.is_control() || "\\/:*?\"<>|".contains(c)) {
        return Err("Le nom ne peut pas contenir les caractères \\ / : * ? \" < > |".into());
    }
    if name.ends_with('.') { return Err("Le nom ne peut pas se terminer par un point".into()); }
    let reserved = ["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9"];
    let before_dot = name.split('.').next().unwrap_or("").trim_end().to_uppercase();
    if reserved.contains(&before_dot.as_str()) { return Err(format!("« {name} » est un nom réservé par Windows")); }
    Ok(name)
}

/// True if both paths exist and are the very same file or folder: a case-only rename on Windows or macOS (`img.jpg` -> `IMG.jpg`), which is
/// valid. Compared by the paths the system resolves, not by the names: on Linux, `IMG.jpg` next to `img.jpg` is another file, never replaced.
pub(crate) fn same_existing_file(first: &Path, second: &Path) -> bool {
    matches!((fs::canonicalize(first), fs::canonicalize(second)), (Ok(a), Ok(b)) if a == b)
}

/// Creates `path` empty, only if nothing is there (atomic): the name is ours until a rename or copy replaces this placeholder. A file that
/// appears between a check and the rename can no longer be overwritten.
fn reserve_new_file(path: &Path) -> std::io::Result<()> {
    fs::OpenOptions::new().write(true).create_new(true).open(path).map(|_| ())
}

// Renomme une photo dans son dossier (l'extension est conservée : « IMG.2024.cr2 » + « vacances » -> « vacances.cr2 »). Son sidecar suit : « photo.jpg.xmp »
// devient « nouveau.jpg.xmp » ; un « photo.xmp » partagé avec un autre fichier du même nom (paire RAW + JPEG) est copié, sinon renommé en « nouveau.xmp ».
// Jamais d'écrasement. Comme pour un déplacement, la ligne de la base garde son id (note, couleur, mots-clés) et les miniatures en cache suivent le nouveau chemin.
#[tauri::command(async)]
fn rename_photo(state: State<'_, AppState>, path: String, new_name: String) -> Result<MovedFile, String> {
    let new_stem = validate_new_name(&new_name)?;
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let tracked: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM photos WHERE path = ?)", params![path], |row| row.get(0))
        .map_err(|error| format!("Catalogue illisible : {error}"))?;
    if !tracked { return Err("Photo absente du catalogue".into()); }
    let source = Path::new(&path);
    // Same per-file lock as metadata writes: a write in progress ends before the rename, a later one finds the file gone (never a sidecar
    // recreated under the old name).
    let _write_guard = exiftool::path_lock(source);
    if !source.is_file() { return Err("Fichier introuvable".into()); }
    let parent = source.parent().ok_or("Dossier introuvable")?;
    let new_file_name = match source.extension() {
        Some(extension) => format!("{new_stem}.{}", extension.to_string_lossy()),
        None => new_stem.to_string(),
    };
    let target = parent.join(&new_file_name);
    if target == source { return Ok(MovedFile { from: path.clone(), to: path }); }
    let case_only = same_existing_file(source, &target);
    let already_there = || format!("« {new_file_name} » existe déjà dans ce dossier");
    if target.exists() && !case_only { return Err(already_there()); }

    // Sidecar: (old, new, copy_only). Checked before touching the photo so nothing is renamed if the sidecar cannot follow.
    let sidecar = match exif::active_sidecar_kind(source) {
        Some(exif::ActiveSidecar::Appended(from)) => Some((from, exif::append_os_suffix(&target, ".xmp"), false)),
        Some(exif::ActiveSidecar::Compatible(from)) => {
            let shared = has_same_stem_sibling(source).unwrap_or(true);
            Some((from, target.with_extension("xmp"), shared))
        }
        None => None,
    };
    let sidecar_there = |to: &Path| format!("Le sidecar XMP « {} » existe déjà", to.file_name().unwrap_or_default().to_string_lossy());
    if let Some((from, to, copy_only)) = &sidecar {
        if !copy_only && to.exists() && !same_existing_file(from, to) { return Err(sidecar_there(to)); }
    } else if !case_only {
        if let Some(orphan) = sidecar_already_taken(&target) {
            return Err(sidecar_there(&orphan));
        }
    }

    let thumbnails_dir = state.thumbnails_dir();
    let raw_previews_dir = state.raw_previews_dir();
    let cache_file = thumbnail_cache_file(&thumbnails_dir, &path).ok();
    let raw_preview_file = raw_preview_cache_file(&raw_previews_dir, &path).ok();

    // New names reserved first (empty placeholders, removed on failure): nothing that appears after the checks above is ever overwritten.
    if !case_only {
        reserve_new_file(&target).map_err(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => already_there(),
            _ => format!("Renommage impossible : {error}"),
        })?;
    }
    // Sidecar name reserved too (None: no sidecar, or a case-only rename). Already taken: an error, except for a shared `photo.xmp` that
    // the pair already has under the new name (nothing to copy).
    let sidecar_reserved = match &sidecar {
        Some((from, to, copy_only)) if !same_existing_file(from, to) => match reserve_new_file(to) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && *copy_only => false,
            Err(error) => {
                if !case_only { let _ = fs::remove_file(&target); }
                return Err(if error.kind() == std::io::ErrorKind::AlreadyExists { sidecar_there(to) } else { format!("Sidecar XMP non renommé : {error}") });
            }
        },
        _ => false,
    };
    if let Err(error) = fs::rename(source, &target) {
        if !case_only { let _ = fs::remove_file(&target); }
        if let (true, Some((_, to, _))) = (sidecar_reserved, &sidecar) { let _ = fs::remove_file(to); }
        return Err(format!("Renommage impossible : {error}"));
    }
    if let Some((from, to, copy_only)) = sidecar {
        let result = match (copy_only, sidecar_reserved) {
            (true, true) => copy_atomically_to_reserved(&from, &to),
            (true, false) => Ok(()),
            (false, _) => fs::rename(&from, &to),
        };
        if let Err(error) = result {
            // Photo et sidecar doivent rester ensemble : la photo reprend son nom (libre : elle vient de le quitter).
            if sidecar_reserved { remove_copied_target(&to); }
            let _ = fs::rename(&target, source);
            return Err(format!("Sidecar XMP non renommé : {error}"));
        }
    }
    sync_parent_dir(&target);

    let new_path = target.to_string_lossy().into_owned();
    carry_cache_file(cache_file, thumbnail_cache_file(&thumbnails_dir, &new_path).ok());
    carry_cache_file(raw_preview_file, raw_preview_cache_file(&raw_previews_dir, &new_path).ok());
    let updated = conn.unchecked_transaction().and_then(|tx| {
        tx.execute("DELETE FROM photos WHERE path = ?", params![new_path])?;
        tx.execute("UPDATE photos SET path = ?, filename = ? WHERE path = ?", params![new_path, new_file_name, path])?;
        tx.commit()
    });
    updated.map_err(|error| format!("Fichier renommé en {new_path}, mais catalogue non mis à jour : {error}"))?;
    Ok(MovedFile { from: path, to: new_path })
}

/// Non-blocking guard refusing folder rename/delete while a library sync or metadata write is active.
/// Acquires `keywords::WRITE_LOCK` via `try_lock` before `state.pool()` (preserving acyclic lock order).
fn lock_folder_mutation() -> Result<std::sync::MutexGuard<'static, ()>, String> {
    let guard = match keywords::WRITE_LOCK.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err("Synchronisation ou écriture de métadonnées en cours : réessayez dans un instant".into());
        }
    };
    if library_sync::is_running() || exiftool::has_active_writes() {
        return Err("Synchronisation ou écriture de métadonnées en cours : réessayez dans un instant".into());
    }
    Ok(guard)
}

// Renomme un dossier de l'arborescence (sous-dossier d'un dossier suivi) sur place. Les photos qu'il contient (sous-dossiers compris) gardent leur ligne dans
// la base (id, note, couleur, mots-clés) avec leur nouveau chemin, et leurs miniatures en cache suivent. Renvoie les anciens et nouveaux chemins des photos.
// Mêmes refus que delete_folder : dossier suivi (ou qui en contient un), dossier des données de l'application. Jamais d'écrasement.
#[tauri::command(async)]
fn rename_folder(state: State<'_, AppState>, path: String, new_name: String) -> Result<Vec<MovedFile>, String> {
    let _write_guard = lock_folder_mutation()?;
    let new_name = validate_new_name(&new_name)?;
    let pool = state.pool();
    let folder = resolve_tracked_folder(&pool, &path).ok_or_else(|| format!("Dossier non suivi : {path}"))?;
    if !folder.is_dir() { return Err(format!("Dossier introuvable : {path}")); }
    let parent = folder.parent().ok_or("Une racine de disque ne peut pas être renommée")?;
    let folder_segments = lowercase_segments(&folder);
    if lowercase_segments(&state.base_dir()).starts_with(&folder_segments) {
        return Err("Ce dossier contient les données de l'application (base de données et miniatures)".into());
    }
    if db::get_folders(&pool).iter().any(|root| lowercase_segments(Path::new(&root.path)).starts_with(&folder_segments)) {
        return Err("Ce dossier est un dossier suivi, ou en contient un : renommez-le hors de l'application après l'avoir retiré de la liste des dossiers (Paramètres)".into());
    }
    let target = parent.join(new_name);
    if target.exists() && !same_existing_file(&folder, &target) { return Err(format!("« {new_name} » existe déjà dans ce dossier")); }
    if target == folder { return Ok(Vec::new()); }

    let conn = pool.get().map_err(|error| error.to_string())?;
    let prefix = format!("{}/", folder.to_string_lossy().replace('\\', "/").trim_end_matches('/'));
    let prefix_len = prefix.chars().count();
    let photo_paths: Vec<String> = {
        let mut statement = conn
            .prepare("SELECT path FROM photos WHERE lower(substr(replace(path, char(92), '/'), 1, length(?1))) = lower(?1)")
            .map_err(|error| error.to_string())?;
        let rows = statement.query_map(params![prefix], |row| row.get::<_, String>(0)).map_err(|error| error.to_string())?;
        rows.filter_map(std::result::Result::ok).collect()
    };
    // Nouveau chemin de chaque photo : le dernier niveau du dossier est remplacé dans le chemin tel qu'enregistré (séparateurs et casse du reste conservés).
    let renamed: Vec<MovedFile> = photo_paths.into_iter().filter_map(|old| {
        let chars: Vec<char> = old.chars().collect();
        let folder_part: String = chars[..prefix_len.min(chars.len())].iter().collect();
        let separator = folder_part.chars().last()?;
        let head = folder_part[..=folder_part.trim_end_matches(['/', '\\']).rfind(['/', '\\'])?].to_string();
        let rest: String = chars[prefix_len.min(chars.len())..].iter().collect();
        Some(MovedFile { to: format!("{head}{new_name}{separator}{rest}"), from: old })
    }).collect();

    // Les noms des caches dépendent du chemin, de la taille et de la date : anciens noms calculés avant le renommage.
    let thumbnails_dir = state.thumbnails_dir();
    let raw_previews_dir = state.raw_previews_dir();
    let old_caches: Vec<(Option<PathBuf>, Option<PathBuf>)> = renamed.iter()
        .map(|item| (thumbnail_cache_file(&thumbnails_dir, &item.from).ok(), raw_preview_cache_file(&raw_previews_dir, &item.from).ok()))
        .collect();

    let native: PathBuf = folder.components().collect();
    fs::rename(&native, &target).map_err(|error| format!("Renommage impossible : {error}"))?;

    for (item, (thumbnail, raw_preview)) in renamed.iter().zip(old_caches) {
        carry_cache_file(thumbnail, thumbnail_cache_file(&thumbnails_dir, &item.to).ok());
        carry_cache_file(raw_preview, raw_preview_cache_file(&raw_previews_dir, &item.to).ok());
    }
    let updated = conn.unchecked_transaction().and_then(|tx| {
        {
            let mut delete = tx.prepare_cached("DELETE FROM photos WHERE path = ?")?;
            let mut update = tx.prepare_cached("UPDATE photos SET path = ?, filename = ? WHERE path = ?")?;
            for item in &renamed {
                let name = Path::new(&item.to).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                delete.execute(params![item.to])?;
                update.execute(params![item.to, name, item.from])?;
            }
        }
        tx.commit()
    });
    updated.map_err(|error| format!("Dossier renommé, mais catalogue non mis à jour : {error}"))?;
    Ok(renamed)
}

// Suppression vers la corbeille de l'OS (crate `trash`) : le fichier est restaurable depuis la corbeille. Seules les photos du catalogue
// peuvent être supprimées. La photo disparaît du catalogue, avec sa miniature en cache ; son sidecar .xmp part à la corbeille avec elle.
// Si le fichier n'est pas mis à la corbeille (erreur), la photo reste dans le catalogue et l'échec est signalé : jamais de suppression définitive de repli.
fn delete_photos_with(
    pool: &DbPool,
    thumbnails_dir: &Path,
    raw_previews_dir: &Path,
    paths: Vec<String>,
    mut trash_fn: impl FnMut(&Path) -> Result<(), String>,
) -> Result<DeleteResult, String> {
    let conn = pool.get().map_err(|error| error.to_string())?;
    let mut deleted = Vec::new();
    let mut failed = Vec::new();

    for path in paths {
        let tracked: bool = match conn.query_row("SELECT EXISTS(SELECT 1 FROM photos WHERE path = ?)", params![path], |row| row.get(0)) {
            Ok(tracked) => tracked,
            Err(error) => {
                failed.push(FileFailure { path, error: format!("Catalogue illisible : {error}") });
                continue;
            }
        };
        if !tracked {
            failed.push(FileFailure { path, error: "Photo absente du catalogue".into() });
            continue;
        }

        // Calcule les chemins du cache miniature et preview RAW dans le bon dossier
        let cache_file = thumbnail_cache_file(thumbnails_dir, &path).ok();
        let raw_preview_file = raw_preview_cache_file(raw_previews_dir, &path).ok();

        // Fichier déjà absent (supprimé hors de l'application) : rien à mettre à la corbeille, on retire simplement la photo du catalogue.
        if Path::new(&path).exists() {
            let _write_guard = exiftool::path_lock(Path::new(&path)); // see rename_photo
            // Sidecar repéré avant la mise à la corbeille : la recherche d'un fichier frère a besoin que l'original soit encore là.
            let sidecar = sidecar_to_trash(Path::new(&path));
            if let Err(error) = trash_fn(Path::new(&path)) {
                failed.push(FileFailure { path, error });
                continue;
            }
            if let Some(sidecar) = sidecar {
                if let Err(error) = trash_fn(&sidecar) {
                    failed.push(FileFailure {
                        path: sidecar.to_string_lossy().into_owned(),
                        error: format!("Sidecar XMP non mis à la corbeille : {error}"),
                    });
                }
            }
        }

        // Le fichier est à la corbeille : la photo doit quitter le catalogue. Si ce n'est pas possible, l'échec est signalé (jamais de succès
        // annoncé pour une photo qui reste dans la liste) ; la synchronisation retirera la ligne dont le fichier a disparu.
        if let Err(error) = conn.execute("DELETE FROM photos WHERE path = ?", params![path]) {
            failed.push(FileFailure { path, error: format!("Fichier mis à la corbeille, mais photo non retirée du catalogue : {error}") });
            continue;
        }

        // Nettoyage des caches correspondants
        if let Some(cache_file) = cache_file { let _ = fs::remove_file(cache_file); }
        if let Some(raw_preview_file) = raw_preview_file { let _ = fs::remove_file(raw_preview_file); }
        deleted.push(path);
    }
    Ok(DeleteResult { deleted, failed })
}

#[tauri::command(async)]
fn delete_photos(state: State<'_, AppState>, paths: Vec<String>) -> Result<DeleteResult, String> {
    let pool = state.pool();
    delete_photos_with(
        &pool,
        &state.thumbnails_dir(),
        &state.raw_previews_dir(),
        paths,
        trash_or_delete_if_confirmed,
    )
}

// Windows : la corbeille n'existe que sur les disques fixes (HDD et SSD, y compris les disques externes que Windows voit comme fixes). Une clé USB (support
// « amovible »), un lecteur ou partage réseau (lettre mappée ou chemin UNC), un CD/DVD ou un disque RAM n'en ont pas : la suppression y est définitive.
// Linux et macOS : la crate `trash` utilise la corbeille du volume (sous Linux, « .Trash-UID » à la racine d'un volume autre que le dossier personnel).
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, PartialEq)]
enum WindowsRoot {
    Unc,
    Drive(String),
    Other,
}

// Lecteur (« D:\ ») ou partage UNC d'un chemin, avec « / » ou « \ » et préfixes « \\?\ » acceptés.
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_root(path: &str) -> WindowsRoot {
    let normalized = path.replace('/', "\\");
    let normalized = if let Some(rest) = normalized.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{rest}")
    } else if let Some(rest) = normalized.strip_prefix("\\\\?\\") {
        rest.to_string()
    } else {
        normalized.clone()
    };
    if normalized.starts_with("\\\\") { return WindowsRoot::Unc; }
    let mut characters = normalized.chars();
    match (characters.next(), characters.next()) {
        (Some(letter), Some(':')) if letter.is_ascii_alphabetic() => WindowsRoot::Drive(format!("{letter}:\\")),
        _ => WindowsRoot::Other,
    }
}

const TSF_DELETE_RECYCLE_IF_POSSIBLE_FLAG: u32 = 0x80;

/// Returns true when Windows Shell `PreDeleteItem` flags confirm the item will go to the Recycle Bin.
fn will_recycle_from_pre_delete_flags(dw_flags: u32) -> bool {
    (dw_flags & TSF_DELETE_RECYCLE_IF_POSSIBLE_FLAG) != 0
}

/// Returns true if `path` is an absolute Windows path (UNC/verbatim `\\...` or `//...`, or `<drive>:\` / `<drive>:/`),
/// regardless of the host OS so cross-platform unit tests treat Windows paths consistently.
#[cfg(any(windows, test))]
fn is_windows_absolute_str(path: &str) -> bool {
    path.starts_with(r"\\")
        || path.starts_with("//")
        || matches!(path.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
}

#[cfg(any(windows, test))]
#[allow(dead_code)]
fn windows_shell_path(path: &Path) -> Result<PathBuf, String> {
    let abs = if path.is_absolute() || is_windows_absolute_str(&path.to_string_lossy()) {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| format!("Dossier courant introuvable : {error}"))?
            .join(path)
    };
    let normalized = abs.to_string_lossy().replace('/', "\\");
    let cleaned = if let Some(unc) = normalized.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = normalized.strip_prefix(r"\\?\") {
        if rest.len() < 260 {
            rest.to_string()
        } else {
            normalized
        }
    } else {
        normalized
    };
    Ok(PathBuf::from(cleaned))
}

#[cfg(windows)]
fn has_trash_for_root(root: &WindowsRoot) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
    const DRIVE_FIXED: u32 = 3;
    match root {
        WindowsRoot::Unc | WindowsRoot::Other => false,
        WindowsRoot::Drive(drive_root) => {
            let wide: Vec<u16> = drive_root.encode_utf16().chain(std::iter::once(0)).collect();
            if unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) } != DRIVE_FIXED {
                return false;
            }
            let mut info = SHQUERYRBINFO {
                cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
                ..Default::default()
            };
            unsafe { SHQueryRecycleBinW(PCWSTR(wide.as_ptr()), &raw mut info) }.is_ok()
        }
    }
}

#[cfg(windows)]
pub(crate) fn has_trash(path: &str) -> bool {
    let root = match windows_root(path) {
        WindowsRoot::Other => std::env::current_dir()
            .ok()
            .map_or(WindowsRoot::Other, |cwd| windows_root(&cwd.join(path).to_string_lossy())),
        other => other,
    };
    has_trash_for_root(&root)
}

#[cfg(not(windows))]
pub(crate) fn has_trash(_path: &str) -> bool {
    true
}

#[cfg(windows)]
fn trash_strict_on_sta(shell_path: &Path) -> Result<(), String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use windows::core::{implement, HRESULT, PCWSTR, Ref};
    use windows::Win32::Foundation::E_ABORT;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    use windows::Win32::UI::Shell::{
        FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
        IShellItem, SHCreateItemFromParsingName, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO,
        FOF_NO_UI,
    };

    #[implement(IFileOperationProgressSink)]
    struct RecycleOnlySink {
        rejected_permanent: Arc<AtomicBool>,
    }

    impl IFileOperationProgressSink_Impl for RecycleOnlySink_Impl {
        fn StartOperations(&self) -> windows::core::Result<()> { Ok(()) }
        fn FinishOperations(&self, _hrresult: HRESULT) -> windows::core::Result<()> { Ok(()) }
        fn PreRenameItem(&self, _dwflags: u32, _psiitem: Ref<'_, IShellItem>, _psznewname: &PCWSTR) -> windows::core::Result<()> { Ok(()) }
        fn PostRenameItem(&self, _dwflags: u32, _psiitem: Ref<'_, IShellItem>, _psznewname: &PCWSTR, _hrrename: HRESULT, _psinewlycreated: Ref<'_, IShellItem>) -> windows::core::Result<()> { Ok(()) }
        fn PreMoveItem(&self, _dwflags: u32, _psiitem: Ref<'_, IShellItem>, _psidestinationfolder: Ref<'_, IShellItem>, _psznewname: &PCWSTR) -> windows::core::Result<()> { Ok(()) }
        fn PostMoveItem(&self, _dwflags: u32, _psiitem: Ref<'_, IShellItem>, _psidestinationfolder: Ref<'_, IShellItem>, _psznewname: &PCWSTR, _hrmove: HRESULT, _psinewlycreated: Ref<'_, IShellItem>) -> windows::core::Result<()> { Ok(()) }
        fn PreCopyItem(&self, _dwflags: u32, _psiitem: Ref<'_, IShellItem>, _psidestinationfolder: Ref<'_, IShellItem>, _psznewname: &PCWSTR) -> windows::core::Result<()> { Ok(()) }
        fn PostCopyItem(&self, _dwflags: u32, _psiitem: Ref<'_, IShellItem>, _psidestinationfolder: Ref<'_, IShellItem>, _psznewname: &PCWSTR, _hrcopy: HRESULT, _psinewlycreated: Ref<'_, IShellItem>) -> windows::core::Result<()> { Ok(()) }
        fn PreDeleteItem(&self, dwflags: u32, _psiitem: Ref<'_, IShellItem>) -> windows::core::Result<()> {
            if !will_recycle_from_pre_delete_flags(dwflags) {
                self.rejected_permanent.store(true, Ordering::SeqCst);
                return Err(E_ABORT.into());
            }
            Ok(())
        }
        fn PostDeleteItem(&self, _dwflags: u32, _psiitem: Ref<'_, IShellItem>, _hrdelete: HRESULT, _psinewlycreated: Ref<'_, IShellItem>) -> windows::core::Result<()> { Ok(()) }
        fn PreNewItem(&self, _dwflags: u32, _psidestinationfolder: Ref<'_, IShellItem>, _psznewname: &PCWSTR) -> windows::core::Result<()> { Ok(()) }
        fn PostNewItem(&self, _dwflags: u32, _psidestinationfolder: Ref<'_, IShellItem>, _psznewname: &PCWSTR, _psztemplatename: &PCWSTR, _dwfileattributes: u32, _hrnew: HRESULT, _psinewitem: Ref<'_, IShellItem>) -> windows::core::Result<()> { Ok(()) }
        fn UpdateProgress(&self, _iworktotal: u32, _iworksofar: u32) -> windows::core::Result<()> { Ok(()) }
        fn ResetTimer(&self) -> windows::core::Result<()> { Ok(()) }
        fn PauseTimer(&self) -> windows::core::Result<()> { Ok(()) }
        fn ResumeTimer(&self) -> windows::core::Result<()> { Ok(()) }
    }

    let rejected_permanent = Arc::new(AtomicBool::new(false));
    let wide: Vec<u16> = shell_path.as_os_str().to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let file_op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)
            .map_err(|error| format!("Mise à la corbeille impossible : {error}"))?;
        let flags = FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_NO_UI | FOFX_EARLYFAILURE;
        file_op.SetOperationFlags(flags)
            .map_err(|error| format!("Mise à la corbeille impossible : {error}"))?;
        let sink: IFileOperationProgressSink = RecycleOnlySink {
            rejected_permanent: Arc::clone(&rejected_permanent),
        }.into();
        let cookie = file_op.Advise(&sink)
            .map_err(|error| format!("Mise à la corbeille impossible : {error}"))?;
        let item: Result<IShellItem, String> = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)
            .map_err(|error| format!("Mise à la corbeille impossible : {error}"));
        let op_res = match item {
            Ok(item) => file_op.DeleteItem(&item, None)
                .map_err(|error| format!("Mise à la corbeille impossible : {error}"))
                .and_then(|()| {
                    let perform = file_op.PerformOperations();
                    let aborted = file_op.GetAnyOperationsAborted().is_ok_and(windows_core::BOOL::as_bool);
                    if rejected_permanent.load(Ordering::SeqCst) {
                        return Err(format!(
                            "La corbeille n'est pas disponible pour « {} » (corbeille désactivée ou fichier trop volumineux) : suppression annulée",
                            shell_path.display()
                        ));
                    }
                    perform.map_err(|error| format!("Mise à la corbeille impossible : {error}"))?;
                    if aborted {
                        return Err("Mise à la corbeille annulée".to_string());
                    }
                    Ok(())
                }),
            Err(error) => Err(error),
        };
        let _ = file_op.Unadvise(cookie);
        op_res
    }
}

/// Moves `path` to the Windows Recycle Bin and aborts before deletion if Windows would permanently delete it.
#[cfg(windows)]
fn trash_strict(path: &Path) -> Result<(), String> {
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};

    struct ComGuard;
    impl Drop for ComGuard {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    let shell_path = windows_shell_path(path)?;
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    if hr == S_OK || hr == S_FALSE {
        let _guard = ComGuard;
        return trash_strict_on_sta(&shell_path);
    }
    if hr == RPC_E_CHANGED_MODE {
        let path_owned = shell_path;
        return std::thread::spawn(move || {
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            if hr != S_OK && hr != S_FALSE {
                return Err(format!("Initialisation COM impossible pour la corbeille : {hr:?}"));
            }
            let _guard = ComGuard;
            trash_strict_on_sta(&path_owned)
        })
        .join()
        .map_err(|_| "Erreur interne lors de la mise à la corbeille".to_string())?;
    }
    Err(format!("Initialisation COM impossible pour la corbeille : {hr:?}"))
}

#[cfg(not(windows))]
fn trash_strict(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|error| error.to_string())
}

/// Uses strict verified recycle when `has_trash` promised a Recycle Bin; falls back to `trash::delete` only when the UI already warned of permanent deletion.
fn trash_or_delete_if_confirmed(path: &Path) -> Result<(), String> {
    if has_trash(&path.to_string_lossy()) {
        trash_strict(path)
    } else {
        trash::delete(path).map_err(|error| error.to_string())
    }
}

// Nombre de ces chemins (fichiers ou dossiers) que la suppression n'enverra PAS à la corbeille mais effacera définitivement, d'après leur support (voir has_trash).
// L'interface s'en sert pour afficher le bon message de confirmation. Ne touche pas au disque (sauf la question du type de lecteur à Windows).
#[tauri::command(async)]
fn count_permanent_deletions(paths: Vec<String>) -> usize {
    #[cfg(windows)]
    {
        let mut cache: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
        let cwd = std::env::current_dir().ok();
        paths
            .iter()
            .filter(|path| {
                let root = match windows_root(path) {
                    WindowsRoot::Other => cwd
                        .as_ref()
                        .map_or(WindowsRoot::Other, |dir| windows_root(&dir.join(path).to_string_lossy())),
                    other => other,
                };
                match root {
                    WindowsRoot::Unc | WindowsRoot::Other => true,
                    WindowsRoot::Drive(drive) => {
                        let key = drive.to_ascii_uppercase();
                        let has = *cache
                            .entry(key)
                            .or_insert_with(|| has_trash_for_root(&WindowsRoot::Drive(drive)));
                        !has
                    }
                }
            })
            .count()
    }
    #[cfg(not(windows))]
    {
        paths.iter().filter(|path| !has_trash(path)).count()
    }
}

// Vrai si le dossier ne contient aucun fichier (sous-dossiers vides acceptés). Fichiers cachés compris, sauf les fichiers que l'OS recrée seul
// (Thumbs.db, desktop.ini, .DS_Store) : un dossier qui n'en contient que ces fichiers est considéré comme vide. Sert à adapter le message de suppression.
#[tauri::command(async)]
fn is_folder_empty(state: State<'_, AppState>, path: String) -> Result<bool, String> {
    let pool = state.pool();
    let folder = resolve_tracked_folder(&pool, &path).ok_or_else(|| format!("Dossier non suivi : {path}"))?;
    if !folder.is_dir() { return Err(format!("Dossier introuvable : {path}")); }
    let has_content = WalkDir::new(&folder).into_iter().filter_map(std::result::Result::ok).any(|entry| {
        if entry.file_type().is_dir() { return false; }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        !matches!(name.as_str(), "thumbs.db" | "desktop.ini" | ".ds_store")
    });
    Ok(!has_content)
}

// Recense les fichiers présents dans le dossier qui ne sont ni des photos/vidéos gérées par l'application,
// ni des sidecars .xmp associés, ni des fichiers systèmes cachés (Thumbs.db, desktop.ini).
#[tauri::command(async)]
fn get_folder_unrecognized_files(state: State<'_, AppState>, path: String) -> Result<Vec<String>, String> {
    let pool = state.pool();
    let folder = resolve_tracked_folder(&pool, &path).ok_or_else(|| format!("Dossier non suivi : {path}"))?;
    if !folder.is_dir() { return Err(format!("Dossier introuvable : {path}")); }
    let mut unrecognized = Vec::new();
    for entry in WalkDir::new(&folder).into_iter().filter_map(std::result::Result::ok) {
        if !entry.file_type().is_file() {
            continue;
        }
        let entry_path = entry.path();
        let file_name = entry.file_name().to_string_lossy();
        let lower_name = file_name.to_ascii_lowercase();
        // 1. Ignorer les fichiers systèmes courants
        if lower_name == "thumbs.db" || lower_name == "desktop.ini" || lower_name == ".ds_store" {
            continue;
        }
        // 2. Ignorer les photos et vidéos prises en charge
        if library_sync::is_photo_file(entry_path) {
            continue;
        }
        // 3. Ignorer les métadonnées sidecars .xmp
        if entry_path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("xmp")) {
            continue;
        }
        // Fichier non géré : on conserve le chemin relatif par rapport au dossier pour un affichage lisible
        let rel_path = entry_path.strip_prefix(&folder).map_or_else(|_| file_name.to_string(), |p| p.to_string_lossy().to_string());
        unrecognized.push(rel_path);
    }
    unrecognized.sort();
    Ok(unrecognized)
}

// Supprime un dossier de l'arborescence (sous-dossier d'un dossier suivi) vers la corbeille de l'OS, avec tout son contenu : sous-dossiers et
// fichiers de tout type, pas seulement les photos. Il reste restaurable depuis la corbeille quand le support en a une (voir count_permanent_deletions). Comme pour
// delete_photos, aucun repli automatique vers une suppression définitive : si la mise à la corbeille échoue, le catalogue n'est pas touché et l'erreur est renvoyée.
// Ensuite, les photos du dossier quittent le catalogue (avec leurs caches de miniatures) ; leurs chemins sont renvoyés.
// Refusé pour un dossier suivi (celui des Paramètres), pour un dossier qui en contient un, et pour un dossier qui contient les données de l'application.
// La sélection des photos se fait sur le chemin complet avec séparateur final : supprimer « D:\Photos » ne touche pas « D:\Photos2 ».
#[tauri::command(async)]
fn delete_folder(state: State<'_, AppState>, path: String) -> Result<Vec<String>, String> {
    // Hidden photos would be deleted unseen with their folder: refused as long as a privacy set is active (the interface also disables the menu entry).
    if privacy::is_active() { return Err("La suppression de dossiers est interdite tant qu'un ensemble de confidentialité est actif".into()); }
    let _write_guard = lock_folder_mutation()?;
    let pool = state.pool();
    let folder = resolve_tracked_folder(&pool, &path).ok_or_else(|| format!("Dossier non suivi : {path}"))?;
    if !folder.is_dir() { return Err(format!("Dossier introuvable : {path}")); }
    if folder.parent().is_none() { return Err("Une racine de disque ne peut pas être supprimée".into()); }
    let folder_segments = lowercase_segments(&folder);
    if lowercase_segments(&state.base_dir()).starts_with(&folder_segments) {
        return Err("Ce dossier contient les données de l'application (base de données et miniatures)".into());
    }

    // Un dossier suivi se retire de la liste des Paramètres, il ne se supprime pas d'ici ; idem pour un dossier qui en contient un (il serait supprimé avec).
    if db::get_folders(&pool).iter().any(|root| lowercase_segments(Path::new(&root.path)).starts_with(&folder_segments)) {
        return Err("Ce dossier est un dossier suivi, ou en contient un : retirez-le d'abord de la liste des dossiers (Paramètres)".into());
    }

    let conn = pool.get().map_err(|error| error.to_string())?;
    let prefix = format!("{}/", folder.to_string_lossy().replace('\\', "/").trim_end_matches('/'));
    const IN_FOLDER: &str = "lower(substr(replace(path, char(92), '/'), 1, length(?1))) = lower(?1)";
    let photo_paths: Vec<String> = {
        let mut statement = conn
            .prepare(&format!("SELECT path FROM photos WHERE {IN_FOLDER}"))
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(params![prefix], |row| row.get::<_, String>(0))
            .map_err(|error| error.to_string())?;
        rows.filter_map(std::result::Result::ok).collect()
    };

    // Les noms des caches dépendent de la taille et de la date des fichiers : à calculer avant la mise à la corbeille.
    let thumbnails_dir = state.thumbnails_dir();
    let raw_previews_dir = state.raw_previews_dir();
    let cache_files: Vec<PathBuf> = photo_paths
        .iter()
        .flat_map(|photo| [thumbnail_cache_file(&thumbnails_dir, photo).ok(), raw_preview_cache_file(&raw_previews_dir, photo).ok()])
        .flatten()
        .collect();

    // Chemin natif (séparateurs de l'OS) : le dossier suivi peut avoir été enregistré avec des « / », que la corbeille de Windows n'accepte pas toujours.
    let native: PathBuf = folder.components().collect();
    trash_or_delete_if_confirmed(&native).map_err(|error| format!("Mise à la corbeille impossible : {error}"))?;

    // Le dossier n'existe plus : le nettoyage du catalogue ne doit plus faire échouer l'opération (la synchronisation rattraperait un reste éventuel).
    for cache_file in cache_files { let _ = fs::remove_file(cache_file); }
    let _ = conn.execute(&format!("DELETE FROM photos WHERE {IN_FOLDER}"), params![prefix]);
    Ok(photo_paths)
}

/// A tracked folder is reachable only if the folder itself exists as a directory.
/// Checking the parent would mistake an unmounted external drive or network share for a deleted folder.
fn tracked_root_is_reachable(root: &str) -> bool {
    Path::new(root).is_dir()
}

pub(crate) fn is_inside_folder(folder: &str, path: &str) -> bool {
    let normalize = |value: &str| value.replace('\\', "/").trim_end_matches('/').to_lowercase();
    normalize(path).starts_with(&format!("{}/", normalize(folder)))
}

// Lazy disk sync: the UI reports photos that failed to load; only genuinely missing files inside a reachable
// tracked root are removed from the catalog (using double-checked locking with `exiftool::path_lock`).
#[tauri::command(async)]
fn remove_missing_photos(state: State<'_, AppState>, paths: Vec<String>) -> Result<Vec<String>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let reachable_roots: Vec<String> = db::get_folders(&pool)
        .into_iter()
        .map(|folder| folder.path)
        .filter(|root| tracked_root_is_reachable(root))
        .collect();
    let missing: Vec<String> = paths.into_iter().filter(|path| {
        reachable_roots.iter().any(|root| is_inside_folder(root, path))
            && library_sync::is_definitely_missing(path)
    }).collect();
    if missing.is_empty() { return Ok(missing); }
    let tx = conn.unchecked_transaction().map_err(|error| error.to_string())?;
    {
        let mut stmt = tx.prepare_cached("DELETE FROM photos WHERE path = ?").map_err(|error| error.to_string())?;
        for path in &missing { stmt.execute(params![path]).map_err(|error| error.to_string())?; }
    }
    tx.commit().map_err(|error| error.to_string())?;
    Ok(missing)
}

/// Returns true for disposable temporary files (never the sole copy of an original).
fn is_disposable_temp_leftover(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|value| value.to_str()) else { return false; };
    name.starts_with(".photoboggan-tmp-")
        || (name.starts_with(".photoboggan-resize-") && !name.starts_with(".photoboggan-resize-backup-"))
        || (name.contains(".photoboggan-") && name.ends_with(".tmp.xmp"))
}

/// Formats the `temp-leftovers` log content, separating protected items (which may be the sole copy of an original)
/// from disposable temporary files.
fn format_temp_leftovers_log(items: &[String], total: usize, now: chrono::DateTime<chrono::Local>) -> String {
    let mut protected: Vec<String> = Vec::new();
    let mut disposable: Vec<&str> = Vec::new();
    for item in items {
        let path = Path::new(item);
        if is_disposable_temp_leftover(path) {
            disposable.push(item.as_str());
        } else if let Some(original) = item.strip_suffix("_exiftool_tmp") {
            if !Path::new(original).exists() {
                protected.push(format!("{item}  [ORIGINAL MISSING: {original}]"));
            } else {
                protected.push(item.clone());
            }
        } else {
            protected.push(item.clone());
        }
    }

    let mut text = format!(
        "photoboggan {} - crash-leftover temporary items - {}\n{} temporary item(s) found in tracked folders (shown: {}).\nThey were left untouched.\n",
        env!("CARGO_PKG_VERSION"),
        now.format("%Y-%m-%d %H:%M:%S %:z"),
        total,
        items.len()
    );
    if !protected.is_empty() {
        text.push_str("\n[DO NOT DELETE - MAY BE THE ONLY COPY OF AN ORIGINAL]\n");
        text.push_str("Inspect carefully and recover/rename back to the original filename if needed:\n");
        for entry in &protected {
            text.push_str(entry);
            text.push('\n');
        }
    }
    if !disposable.is_empty() {
        text.push_str("\n[DISPOSABLE TEMPORARY FILES]\n");
        text.push_str("Can be removed manually if no operation is in progress:\n");
        for entry in &disposable {
            text.push_str(entry);
            text.push('\n');
        }
    }
    text
}

/// Logs crash-leftover temporary items found during sync to `<storage>/logs`, once per distinct set in a session.
fn log_temp_leftovers(base_dir: &Path, items: &[String], total: usize) -> Option<String> {
    if items.is_empty() { return None; }
    static LOGGED: std::sync::Mutex<Option<(Vec<String>, Option<String>)>> = std::sync::Mutex::new(None);
    let mut guard = LOGGED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((prev_items, prev_log)) = guard.as_ref() {
        if prev_items == items {
            return prev_log.clone();
        }
    }
    let now = chrono::Local::now();
    let text = format_temp_leftovers_log(items, total, now);
    let log_path = match write_timestamped_log(&base_dir.join("logs"), "temp-leftovers", &text, now) {
        Ok(path) => Some(path.to_string_lossy().into_owned()),
        Err(error) => {
            eprintln!("Temp leftovers log not written: {error}");
            None
        }
    };
    *guard = Some((items.to_vec(), log_path.clone()));
    log_path
}

/// Checks whether any undo target file or its active sidecar was modified externally since the original action.
#[tauri::command]
async fn check_external_modifications(targets: Vec<library_sync::ExternalModificationTarget>) -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(move || library_sync::find_externally_modified(&targets))
        .await
        .map_err(|error| error.to_string())
}

// Synchronisation incrémentale avec le disque (voir library_sync.rs) : fichiers ajoutés, modifiés ou supprimés hors de l'application.
// Exécutée hors du thread principal et hors des threads asynchrones ; l'interface la lance au démarrage et au retour de focus.
#[tauri::command]
// `excluded`: folders of paused scans, left for the scan to read when it is resumed.
async fn sync_library(state: State<'_, AppState>, excluded: Option<Vec<String>>) -> Result<library_sync::SyncChanges, String> {
    let pool = state.pool();
    let base_dir = state.base_dir();
    let cache_dirs = ImageCacheDirs::of(&state);
    tokio::task::spawn_blocking(move || {
        let _priority = runtime::PriorityGuard::new();
        let mut changes = library_sync::sync_library_with_cache(&pool, &excluded.unwrap_or_default(), Some(&cache_dirs))?;
        if !changes.temp_leftovers.is_empty() {
            changes.temp_leftovers_log = log_temp_leftovers(&base_dir, &changes.temp_leftovers, changes.temp_leftovers_total);
        }
        Ok(changes)
    })
        .await
        .map_err(|error| error.to_string())?
}

// Réserve dans le dossier de destination le premier nom libre (« photo.jpg », puis « photo (1).jpg », « photo (2).jpg »…) en y créant un fichier vide :
// la création est atomique (`create_new`), donc deux tâches ou un autre programme n'obtiennent jamais le même nom, et rien n'est jamais écrasé.
// L'appelant remplace ensuite ce fichier vide (copie, renommage) et le supprime s'il échoue : il lui appartient.
/// True if a sidecar would attach to `candidate` (not created yet) although it does not belong to it: `candidate.ext.xmp` (left behind by a
/// deleted or renamed file), or a `photo.xmp` with no image of the same name next to it. A `photo.xmp` next to `photo.cr2` belongs to that
/// pair: a JPEG of the same name moved there joins it, as intended.
/// Returns that sidecar.
fn sidecar_already_taken(candidate: &Path) -> Option<PathBuf> {
    match exif::active_sidecar_kind(candidate) {
        Some(exif::ActiveSidecar::Appended(path)) => Some(path),
        Some(exif::ActiveSidecar::Compatible(path)) => {
            (!has_same_stem_sibling(candidate).unwrap_or(false)).then_some(path)
        }
        None => None,
    }
}

/// Name reserved by `reserve_destination`, and the sidecar that made the first choices unusable (to report: the photo gets another name).
pub(crate) struct Reserved {
    pub path: PathBuf,
    pub skipped_sidecar: Option<PathBuf>,
}

impl Reserved {
    pub(crate) fn sidecar_rename(&self, source: &str) -> Option<SidecarRename> {
        self.skipped_sidecar.as_ref().map(|sidecar| SidecarRename {
            path: source.to_string(),
            to: self.path.to_string_lossy().into_owned(),
            sidecar: sidecar.to_string_lossy().into_owned(),
        })
    }
}

fn files_have_same_bytes(first: &Path, second: &Path) -> bool {
    let (Ok(meta_a), Ok(meta_b)) = (fs::metadata(first), fs::metadata(second)) else { return false; };
    if meta_a.len() != meta_b.len() { return false; }
    matches!((fs::read(first), fs::read(second)), (Ok(a), Ok(b)) if a == b)
}

pub(crate) fn reserve_destination_for_source(
    directory: &Path,
    file_name: &std::ffi::OsStr,
    source_compat_sidecar: Option<&Path>,
) -> std::io::Result<Reserved> {
    let name = Path::new(file_name);
    let stem = name.file_stem().map(|value| value.to_string_lossy().into_owned()).unwrap_or_default();
    let extension = name.extension().map(|value| format!(".{}", value.to_string_lossy())).unwrap_or_default();
    let mut index = 0u32;
    let mut skipped_sidecar = None;
    loop {
        let candidate = if index == 0 { directory.join(file_name) } else { directory.join(format!("{stem} ({index}){extension}")) };
        // A name whose sidecar is already there is skipped too: the moved or copied photo would read that file's metadata as its own,
        // and its own sidecar would not be carried (never overwritten). Also skip a shared `photo.xmp` at destination when it differs from
        // the incoming photo's `photo.xmp`.
        let taken = match sidecar_already_taken(&candidate) {
            Some(sidecar) => {
                let same_compat = source_compat_sidecar.is_some_and(|src_compat| {
                    let [_, dst_compat] = exif::sidecar_candidates(&candidate);
                    sidecar.to_string_lossy().eq_ignore_ascii_case(&dst_compat.to_string_lossy())
                        && files_have_same_bytes(src_compat, &sidecar)
                });
                if same_compat { None } else { Some(sidecar) }
            }
            None => source_compat_sidecar.and_then(|src_compat| {
                let [_, dst_compat] = exif::sidecar_candidates(&candidate);
                (dst_compat.is_file() && !files_have_same_bytes(src_compat, &dst_compat)).then_some(dst_compat)
            }),
        };
        if let Some(sidecar) = taken {
            skipped_sidecar.get_or_insert(sidecar);
            index = index.checked_add(1).ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::AlreadyExists, "trop de fichiers du même nom")
            })?;
            continue;
        }
        // On Windows, create_new on an existing directory can fail with PermissionDenied instead of AlreadyExists.
        if candidate.is_dir() {
            index = index.checked_add(1).ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::AlreadyExists, "trop de fichiers du même nom")
            })?;
            continue;
        }
        match fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(_) => return Ok(Reserved { path: candidate, skipped_sidecar }),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                index = index.checked_add(1).ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::AlreadyExists, "trop de fichiers du même nom")
                })?;
            }
            Err(error) => return Err(error),
        }
    }
}

pub(crate) fn reserve_destination(directory: &Path, file_name: &std::ffi::OsStr) -> std::io::Result<Reserved> {
    reserve_destination_for_source(directory, file_name, None)
}

// Copie aussi le sidecar XMP (`photo.jpg.xmp` ou `photo.xmp`) : note, couleur et mots-clés des formats autres que JPEG y sont stockés.
// Un sidecar déjà présent à destination n'est écrasé qu'avec `overwrite` (copie qui remplace un fichier existant, choisie par l'utilisateur).
pub(crate) fn copy_sidecar_with(
    source: &Path,
    target: &Path,
    overwrite: bool,
    replace: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let [dst_appended, dst_compat] = exif::sidecar_candidates(target);
    let (from, to) = match exif::active_sidecar_kind(source) {
        Some(exif::ActiveSidecar::Appended(src_appended)) => (src_appended, dst_appended),
        Some(exif::ActiveSidecar::Compatible(src_compat)) => {
            if dst_compat.exists() && has_same_stem_sibling(target).unwrap_or(true) {
                if files_have_same_bytes(&src_compat, &dst_compat) {
                    return Ok(());
                }
                (src_compat, dst_appended)
            } else {
                (src_compat, dst_compat)
            }
        }
        None => return Ok(()),
    };
    if same_existing_file(&from, &to) {
        return Ok(());
    }
    // Replacing an existing sidecar goes through copy_replacing: a direct copy would first truncate it.
    if overwrite && to.exists() {
        return replace(&from, &to);
    }
    // Name reserved first (F2): an existing sidecar, even one that appeared just now, is never overwritten.
    match reserve_new_file(&to) {
        Ok(()) => copy_atomically_to_reserved(&from, &to),
        Err(error) if overwrite && error.kind() == std::io::ErrorKind::AlreadyExists => replace(&from, &to),
        Err(error) => Err(error),
    }
}

pub(crate) fn copy_sidecar(source: &Path, target: &Path, overwrite: bool) -> std::io::Result<()> {
    copy_sidecar_with(source, target, overwrite, copy_replacing)
}

pub(crate) fn lowercase_segments(path: &Path) -> Vec<String> {
    path_segments(&path.to_string_lossy()).into_iter().map(str::to_lowercase).collect()
}

// Vérification des déplacements entre disques (Paramètres > Stockage) : activée par défaut, l'interface envoie le choix mémorisé au démarrage.
static VERIFY_CROSS_DRIVE_MOVES: AtomicBool = AtomicBool::new(true);

#[tauri::command]
fn set_verify_cross_drive_moves(enabled: bool) {
    VERIFY_CROSS_DRIVE_MOVES.store(enabled, Ordering::Relaxed);
}

/// Asks the system to write `path` physically to its disk (data and size), not just to its write cache.
pub(crate) fn flush_to_disk(path: &Path) -> std::io::Result<()> {
    // Linux / macOS: fsync works on a read-only descriptor.
    #[cfg(not(windows))]
    fs::File::open(path)?.sync_all()?;
    // Windows: flushing needs a handle with write access (opened without truncation). A read-only file (attribute kept by fs::copy, frequent
    // for photos copied from a memory card) briefly loses that attribute, which is then restored.
    #[cfg(windows)]
    {
        let open_and_sync = || fs::OpenOptions::new().write(true).open(path).and_then(|file| file.sync_all());
        match open_and_sync() {
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                let permissions = fs::metadata(path)?.permissions();
                if !permissions.readonly() { return Err(error); }
                let mut writable = permissions.clone();
                #[allow(clippy::permissions_set_readonly_false)]
                writable.set_readonly(false);
                fs::set_permissions(path, writable)?;
                let synced = open_and_sync();
                let restored = fs::set_permissions(path, permissions);
                synced?;
                restored?;
            }
            other => other?,
        }
    }
    sync_parent_dir(path);
    Ok(())
}

/// Linux / macOS: a new or renamed file is durable only once its directory entry is, so the folder is flushed too (best effort: some file
/// systems refuse it). Windows (NTFS journal) has no equivalent and needs none.
pub(crate) fn sync_parent_dir(path: &Path) {
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        if let Ok(dir) = fs::File::open(parent) { let _ = dir.sync_all(); }
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn source_snapshot(path: &Path) -> std::io::Result<(u64, Option<std::time::SystemTime>)> {
    let meta = fs::metadata(path)?;
    Ok((meta.len(), meta.modified().ok()))
}

/// Copies `source` to `target` (which must be a disposable temporary path), verifies that `source` kept the same
/// size and modification time across the copy, and flushes `target` to disk.
fn copy_durably_with(
    source: &Path,
    target: &Path,
    copy_fn: impl FnOnce(&Path, &Path) -> std::io::Result<u64>,
) -> std::io::Result<u64> {
    let before = source_snapshot(source)?;
    let size = match copy_fn(source, target) {
        Ok(size) => size,
        Err(error) => {
            remove_copied_target(target);
            return Err(error);
        }
    };
    let after = match source_snapshot(source) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            remove_copied_target(target);
            return Err(error);
        }
    };
    if size != before.0 || after != before {
        remove_copied_target(target);
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Le fichier source a été modifié pendant la copie",
        ));
    }
    if let Err(error) = flush_to_disk(target) {
        remove_copied_target(target);
        return Err(error);
    }
    Ok(size)
}

/// `fs::copy`, then verifies source stability and flushes the copy to disk: once this returns, the copy is coherent and survives a power cut.
fn copy_durably(source: &Path, target: &Path) -> std::io::Result<u64> {
    copy_durably_with(source, target, |src, dst| fs::copy(src, dst))
}

// Somme SHA-256 d'un fichier, lue par blocs (jamais le fichier entier en mémoire).
fn file_sha256(path: &Path) -> std::io::Result<[u8; 32]> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 { break; }
        hasher.update(&buffer[..count]);
    }
    Ok(hasher.finalize().into())
}

pub(crate) fn files_have_same_hash(first: &Path, second: &Path) -> std::io::Result<bool> {
    Ok(file_sha256(first)? == file_sha256(second)?)
}

// Déplace un fichier : renommage, ou copie puis suppression de l'original quand le renommage est impossible (autre disque, par exemple).
// Si la copie réussit mais que l'original ne peut pas être supprimé, la copie est retirée : le fichier n'est jamais dupliqué.
// Avec la vérification activée (Paramètres > Stockage), la copie est relue et comparée à l'original par somme SHA-256 avant toute suppression :
// en cas de différence, la copie est retirée et l'original reste en place.
// The copy is flushed to the disk (copy_durably) before the hash check and before the original is deleted: without it, the copy may still sit
// in the system write cache when the original is gone (power cut, crash, USB drive unplugged), and the hash check would only read that cache.
/// Removes a copied target file during rollback; on Windows, clears any copied read-only attribute first so `fs::remove_file` can succeed.
pub(crate) fn remove_copied_target(path: &Path) {
    #[cfg(windows)]
    if let Ok(metadata) = fs::metadata(path) {
        let mut permissions = metadata.permissions();
        if permissions.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            let _ = fs::set_permissions(path, permissions);
        }
    }
    let _ = fs::remove_file(path);
}

fn temp_sibling_path(target: &Path) -> PathBuf {
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    parent.join(format!(
        ".photoboggan-tmp-{}-{}",
        std::process::id(),
        TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Copies `source` to a unique temporary file in `reserved_target`'s folder, flushes it to disk,
/// runs `verify(source, temp)` before the final rename, then atomically renames it over `reserved_target`
/// (an empty placeholder created by `reserve_new_file` / `reserve_destination`). Cleans up both files on failure.
pub(crate) fn copy_atomically_to_reserved_verified(
    source: &Path,
    reserved_target: &Path,
    verify: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let temp = temp_sibling_path(reserved_target);
    let result = copy_durably(source, &temp)
        .and_then(|_| verify(source, &temp))
        .and_then(|()| fs::rename(&temp, reserved_target));
    if result.is_err() {
        remove_copied_target(&temp);
        remove_copied_target(reserved_target);
    } else {
        sync_parent_dir(reserved_target);
    }
    result
}

/// Copies `source` to a unique temporary file in `reserved_target`'s folder, flushes it to disk,
/// then atomically renames it over `reserved_target` (an empty placeholder created by
/// `reserve_new_file` / `reserve_destination`). Cleans up both files on failure.
pub(crate) fn copy_atomically_to_reserved(source: &Path, reserved_target: &Path) -> std::io::Result<()> {
    copy_atomically_to_reserved_verified(source, reserved_target, |_, _| Ok(()))
}

/// Retries a rollback rename briefly in case an antivirus or indexer transiently holds a handle.
fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut last_err = None;
    for attempt in 0..3 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) => {
                last_err = Some(error);
                if attempt < 2 {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
    }
    Err(last_err.unwrap())
}

pub(crate) fn replace_file_via_backup_with_rename(
    temp: &Path,
    target: &Path,
    send_to_trash: impl FnOnce(&Path) -> Result<(), String>,
    mut forward_rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    mut rollback_rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), String> {
    let parent = target.parent().ok_or_else(|| {
        remove_copied_target(temp);
        "Dossier de destination invalide".to_string()
    })?;
    let file_name = target.file_name().ok_or_else(|| {
        remove_copied_target(temp);
        "Nom de fichier de destination invalide".to_string()
    })?;
    let backup_dir = parent.join(format!(
        ".photoboggan-backup-{}-{}",
        std::process::id(),
        TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(error) = fs::create_dir(&backup_dir) {
        remove_copied_target(temp);
        return Err(format!("Création du dossier de sauvegarde impossible : {error}"));
    }
    let backup_file = backup_dir.join(file_name);
    if let Err(error) = forward_rename(target, &backup_file) {
        let _ = fs::remove_dir(&backup_dir);
        remove_copied_target(temp);
        return Err(format!("« {} » n'a pas pu être préparé pour la corbeille, il n'est pas remplacé : {error}", target.display()));
    }
    if let Err(error) = forward_rename(temp, target) {
        return match rollback_rename(&backup_file, target) {
            Ok(()) => {
                let _ = fs::remove_dir(&backup_dir);
                remove_copied_target(temp);
                Err(format!("Écriture impossible : {error}"))
            }
            Err(restore_err) => {
                remove_copied_target(temp);
                Err(format!(
                    "Écriture impossible ({error}) et restauration de l'original échouée ({restore_err}) : le fichier d'origine est conservé dans « {} »",
                    backup_file.display()
                ))
            }
        };
    }
    if let Err(error) = send_to_trash(&backup_file) {
        // Rollback: move the new file back to `temp` so we can remove it and restore the original.
        if let Err(move_back_err) = rollback_rename(target, temp) {
            return Err(format!(
                "« {} » n'a pas pu être mis à la corbeille ({error}) et la restauration a échoué ({move_back_err}) : le fichier d'origine est conservé dans « {} »",
                target.display(),
                backup_file.display()
            ));
        }
        return match rollback_rename(&backup_file, target) {
            Ok(()) => {
                let _ = fs::remove_dir(&backup_dir);
                remove_copied_target(temp);
                Err(format!("« {} » n'a pas pu être mis à la corbeille, il n'est pas remplacé : {error}", target.display()))
            }
            Err(restore_err) => {
                remove_copied_target(temp);
                Err(format!(
                    "« {} » n'a pas pu être mis à la corbeille ({error}) et la restauration a échoué ({restore_err}) : le fichier d'origine est conservé dans « {} »",
                    target.display(),
                    backup_file.display()
                ))
            }
        };
    }
    let _ = fs::remove_dir(&backup_dir);
    Ok(())
}

/// Replaces an existing `target` with `temp` in three reversible steps so the original is never lost on failure
/// and the trashed copy keeps its real file name.
pub(crate) fn replace_file_via_backup(
    temp: &Path,
    target: &Path,
    send_to_trash: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    replace_file_via_backup_with_rename(temp, target, send_to_trash, |from, to| fs::rename(from, to), rename_with_retry)
}

pub(crate) fn replace_file_via_trash_with(
    temp: &Path,
    target: &Path,
    trash_available: bool,
    send_to_trash: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    if !trash_available {
        remove_copied_target(temp);
        return Err(format!("Aucune corbeille disponible pour « {} », remplacement refusé", target.display()));
    }
    replace_file_via_backup(temp, target, send_to_trash)
}

/// Replaces an existing `target` with `temp` by sending the previous file to the OS trash.
/// Refuses replacement if no trash is available on the target volume.
pub(crate) fn replace_file_via_trash(temp: &Path, target: &Path) -> Result<(), String> {
    replace_file_via_trash_with(temp, target, has_trash(&target.to_string_lossy()), trash_strict)
}

/// Returns true when `error` indicates a cross-volume rename (`CrossesDevices`, Windows `ERROR_NOT_SAME_DEVICE` = 17, or Unix `EXDEV` = 18).
fn is_cross_device_error(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(windows)]
    if error.raw_os_error() == Some(17) {
        return true;
    }
    #[cfg(unix)]
    if error.raw_os_error() == Some(18) {
        return true;
    }
    false
}

fn move_file_via_copy(source: &Path, target: &Path) -> std::io::Result<()> {
    let temp = temp_sibling_path(target);
    if let Err(error) = copy_durably(source, &temp) {
        remove_copied_target(&temp);
        remove_copied_target(target);
        return Err(error);
    }
    if VERIFY_CROSS_DRIVE_MOVES.load(Ordering::Relaxed) {
        match files_have_same_hash(source, &temp) {
            Ok(true) => {}
            Ok(false) => {
                remove_copied_target(&temp);
                remove_copied_target(target);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "La copie diffère de l'original : déplacement annulé, l'original est conservé",
                ));
            }
            Err(error) => {
                remove_copied_target(&temp);
                remove_copied_target(target);
                return Err(error);
            }
        }
    }
    if let Err(error) = fs::rename(&temp, target) {
        remove_copied_target(&temp);
        remove_copied_target(target);
        return Err(error);
    }
    sync_parent_dir(target);
    if let Err(error) = fs::remove_file(source) {
        // On Windows, a read-only source file cannot be unlinked as-is; clear the attribute and retry, restoring it on failure.
        #[cfg(windows)]
        if error.kind() == std::io::ErrorKind::PermissionDenied {
            if let Ok(metadata) = fs::metadata(source) {
                let original_perms = metadata.permissions();
                if original_perms.readonly() {
                    let mut writable = original_perms.clone();
                    #[allow(clippy::permissions_set_readonly_false)]
                    writable.set_readonly(false);
                    if fs::set_permissions(source, writable).is_ok() {
                        if fs::remove_file(source).is_ok() {
                            return Ok(());
                        }
                        let _ = fs::set_permissions(source, original_perms);
                    }
                }
            }
        }
        remove_copied_target(target);
        return Err(error);
    }
    Ok(())
}

fn move_file(source: &Path, target: &Path) -> std::io::Result<()> {
    match fs::rename(source, target) {
        Ok(()) => {
            sync_parent_dir(target);
            Ok(())
        }
        Err(error) if is_cross_device_error(&error) => move_file_via_copy(source, target),
        Err(error) => Err(error),
    }
}

// XMP sidecar of a moved photo: `photo.jpg.xmp` is always moved with it. A compatible `photo.xmp` is moved when no sibling
// in the source folder shares its stem (`source_has_sibling == Some(false)`), and copied otherwise (`Some(true)` or `None`)
// so any other file of the pair keeps its metadata.
// If `photo.xmp` at destination already belongs to a sibling, redirects to `photo.ext.xmp` (invariants.md §2.2).
#[cfg_attr(not(test), allow(dead_code))]
fn move_sidecar(source: &Path, target: &Path, source_has_sibling: Option<bool>) -> std::io::Result<()> {
    let [dst_appended, dst_compat] = exif::sidecar_candidates(target);
    match exif::active_sidecar_kind(source) {
        Some(exif::ActiveSidecar::Appended(src_appended)) => {
            reserve_new_file(&dst_appended)?;
            move_file(&src_appended, &dst_appended).inspect_err(|_| remove_copied_target(&dst_appended))
        }
        Some(exif::ActiveSidecar::Compatible(src_compat)) => {
            if matches!(source_has_sibling, Some(false)) {
                let dest = if dst_compat.exists() && has_same_stem_sibling(target).unwrap_or(true) {
                    dst_appended
                } else {
                    dst_compat
                };
                reserve_new_file(&dest)?;
                move_file(&src_compat, &dest).inspect_err(|_| remove_copied_target(&dest))
            } else {
                copy_sidecar(source, target, false)
            }
        }
        None => Ok(()),
    }
}

struct StagedSidecar {
    dst: PathBuf,
    cleanup_dst: bool,
    remove_source: Option<PathBuf>,
}

/// Phase 1 of a photo move: copies the source sidecar atomically to its reserved destination
/// before the photo itself moves, so a sidecar collision or I/O error never leaves the photo separated from its metadata.
fn stage_sidecar_for_move(
    source: &Path,
    target: &Path,
    source_has_sibling: Option<bool>,
) -> std::io::Result<Option<StagedSidecar>> {
    let [dst_appended, dst_compat] = exif::sidecar_candidates(target);
    let (from, to, remove_source) = match exif::active_sidecar_kind(source) {
        Some(exif::ActiveSidecar::Appended(src_appended)) => (src_appended.clone(), dst_appended, Some(src_appended)),
        Some(exif::ActiveSidecar::Compatible(src_compat)) => {
            let remove = matches!(source_has_sibling, Some(false)).then(|| src_compat.clone());
            if dst_compat.exists() && has_same_stem_sibling(target).unwrap_or(true) {
                if files_have_same_bytes(&src_compat, &dst_compat) {
                    return Ok(remove.map(|src| StagedSidecar { dst: dst_compat, cleanup_dst: false, remove_source: Some(src) }));
                }
                (src_compat, dst_appended, remove)
            } else {
                (src_compat, dst_compat, remove)
            }
        }
        None => return Ok(None),
    };
    if same_existing_file(&from, &to) {
        return Ok(None);
    }
    reserve_new_file(&to)?;
    copy_atomically_to_reserved(&from, &to)?;
    Ok(Some(StagedSidecar { dst: to, cleanup_dst: true, remove_source }))
}

/// Moves a photo together with its sidecar in two phases: stage sidecar -> move photo -> remove source sidecar (if unshared).
/// Returns `Ok(Some(warning))` only if the photo and its destination sidecar are both in place and only deleting the old unshared sidecar failed.
fn move_photo_with_sidecar_using(
    source: &Path,
    target: &Path,
    source_has_sibling: Option<bool>,
    move_photo: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<Option<String>, String> {
    let staged = match stage_sidecar_for_move(source, target, source_has_sibling) {
        Ok(staged) => staged,
        Err(error) => {
            remove_copied_target(target);
            return Err(format!("Sidecar XMP non déplacé : {error}"));
        }
    };
    if let Err(error) = move_photo(source, target) {
        if let Some(staged) = &staged {
            if staged.cleanup_dst {
                remove_copied_target(&staged.dst);
            }
        }
        remove_copied_target(target);
        return Err(error.to_string());
    }
    if let Some(src_sidecar) = staged.and_then(|s| s.remove_source) {
        if let Err(error) = fs::remove_file(&src_sidecar) {
            return Ok(Some(format!(
                "Ancien sidecar XMP non supprimé (« {} ») : {error}",
                src_sidecar.display()
            )));
        }
    }
    Ok(None)
}

// Suivi d'une tâche de fichiers (déplacement, copie) lancée depuis la file de l'interface : publie l'avancement dans « scan-progress » (pondéré par la taille
// des fichiers, pour qu'un gros fichier pèse plus qu'une miniature) et relaie la demande d'arrêt, vérifiée entre deux fichiers. Sans `task_id`
// (appel direct), il ne fait rien.
struct FileTaskProgress {
    app: tauri::AppHandle,
    task_id: Option<String>,
    cancel: Option<Arc<AtomicBool>>,
    total: u64,
    done: u64,
}

impl FileTaskProgress {
    fn new(app: tauri::AppHandle, task_id: Option<String>, sources: &[String]) -> Self {
        // Un fichier vide ou illisible compte pour 1 octet : l'avancement progresse tout de même.
        let total = sources.iter().map(|path| fs::metadata(path).map_or(0, |metadata| metadata.len()).max(1)).sum::<u64>().max(1);
        let cancel = task_id.as_deref().map(scan_cancel_flag);
        Self { app, task_id, cancel, total, done: 0 }
    }

    fn cancelled(&self) -> bool {
        self.cancel.as_ref().is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    // À appeler après chaque fichier traité (réussi ou non) avec sa taille.
    fn advance(&mut self, size: u64) {
        self.done += size.max(1);
        if let Some(id) = &self.task_id {
            let percent = (self.done.min(self.total) * 100 / self.total) as u32;
            let _ = self.app.emit("scan-progress", ScanProgress { task_id: id.clone(), percent });
        }
    }
}

impl Drop for FileTaskProgress {
    fn drop(&mut self) {
        if let Some(id) = &self.task_id { release_scan_cancel_flag(id); }
    }
}

// Reporte un fichier du cache (miniature, aperçu RAW) sous son nouveau nom après un déplacement de la photo. Sans nouveau nom, ou si le renommage
// échoue, l'ancien fichier est supprimé : il ne serait plus jamais relu.
fn carry_cache_file(old: Option<PathBuf>, new: Option<PathBuf>) {
    let Some(old) = old else { return };
    if !old.is_file() { return; }
    match new {
        // Le nouveau nom peut tomber dans un autre sous-dossier de répartition, éventuellement pas encore créé.
        Some(new) if new != old && new.parent().is_none_or(|parent| fs::create_dir_all(parent).is_ok()) && fs::rename(&old, &new).is_ok() => {}
        _ => { let _ = fs::remove_file(&old); }
    }
}

// Déplace des photos du catalogue vers un dossier de l'arborescence (suivi ou sous-dossier d'un dossier suivi), par glisser-déposer.
// Un fichier de même nom n'est jamais écrasé : le fichier déplacé est renommé (« photo (1).jpg »). La ligne de la base est mise à jour (même id : note,
// couleur et mots-clés sont conservés) et la miniature du cache, qui dépend du chemin, est renommée pour suivre la photo.
// Lancé par la file des tâches (`task_id`) : avancement publié, arrêt possible entre deux fichiers (les fichiers déjà déplacés le restent).
#[tauri::command(async)]
fn move_photos(app: tauri::AppHandle, state: State<'_, AppState>, paths: Vec<String>, destination: String, task_id: Option<String>) -> Result<MoveResult, String> {
    // The semantic scan waits: it would read photos at the paths they are leaving.
    let _priority = runtime::PriorityGuard::new();
    let mut progress = FileTaskProgress::new(app, task_id, &paths);
    let pool = state.pool();
    let destination_dir = resolve_tracked_folder(&pool, &destination).ok_or_else(|| format!("Dossier non suivi : {destination}"))?;
    if !destination_dir.is_dir() { return Err(format!("Dossier de destination introuvable : {destination}")); }
    let conn = pool.get().map_err(|error| error.to_string())?;
    let destination_segments = lowercase_segments(&destination_dir);
    let mut moved = Vec::new();
    let mut skipped = 0;
    let mut failed = Vec::new();
    let mut renamed_for_sidecar = Vec::new();
    let thumbnails_dir = state.thumbnails_dir();
    let raw_previews_dir = state.raw_previews_dir();

    for path in paths {
        if progress.cancelled() { break; } // arrêt demandé : les fichiers suivants restent où ils sont
        let file_size = fs::metadata(&path).map_or(0, |metadata| metadata.len());
        'file: {
            let tracked: bool = conn
                .query_row("SELECT EXISTS(SELECT 1 FROM photos WHERE path = ?)", params![path], |row| row.get(0))
                .unwrap_or(false);
            if !tracked {
                failed.push(FileFailure { path: path.clone(), error: "Photo absente du catalogue".into() });
                break 'file;
            }
            let source = Path::new(&path);
            let Some(file_name) = source.file_name() else {
                failed.push(FileFailure { path: path.clone(), error: "Nom de fichier invalide".into() });
                break 'file;
            };
            if source.parent().is_some_and(|parent| lowercase_segments(parent) == destination_segments) {
                skipped += 1;
                break 'file;
            }
            let _write_guard = exiftool::path_lock(source); // see rename_photo
            if !source.is_file() {
                failed.push(FileFailure { path: path.clone(), error: "Fichier introuvable".into() });
                break 'file;
            }
            // Check sibling presence before moving `source` so an unshared `photo.xmp` can be moved instead of left behind.
            let source_has_sibling = exif::has_same_stem_sibling(source);
            let source_compat = match exif::active_sidecar_kind(source) {
                Some(exif::ActiveSidecar::Compatible(p)) => Some(p),
                _ => None,
            };
            // Destination réservée (fichier vide, voir reserve_destination) : move_file la remplace, ou la supprime s'il échoue.
            let (target, sidecar_rename) = match reserve_destination_for_source(&destination_dir, file_name, source_compat.as_deref()) {
                Ok(reserved) => (reserved.path.clone(), reserved.sidecar_rename(&path)),
                Err(error) => {
                    failed.push(FileFailure { path: path.clone(), error: format!("Destination impossible à créer : {error}") });
                    break 'file;
                }
            };

            let cache_file = thumbnail_cache_file(&thumbnails_dir, &path).ok();
            let raw_preview_file = raw_preview_cache_file(&raw_previews_dir, &path).ok();

            let sidecar_warning = match move_photo_with_sidecar_using(source, &target, source_has_sibling, move_file) {
                Ok(warning) => warning,
                Err(error) => {
                    failed.push(FileFailure { path: path.clone(), error });
                    break 'file;
                }
            };
            renamed_for_sidecar.extend(sidecar_rename);
            if let Some(error) = sidecar_warning {
                failed.push(FileFailure { path: path.clone(), error });
            }
            let new_path = target.to_string_lossy().into_owned();
            // Les noms du cache dépendent du chemin : les miniatures existantes sont renommées vers le nouveau nom au lieu d'être régénérées.
            carry_cache_file(cache_file, thumbnail_cache_file(&thumbnails_dir, &new_path).ok());
            carry_cache_file(raw_preview_file, raw_preview_cache_file(&raw_previews_dir, &new_path).ok());

            let new_name = target.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let (size, modified) = fs::metadata(&target)
                .map_or((0, 0), |metadata| (metadata.len() as i64, library_sync::modified_millis(&metadata)));
            let updated = conn.unchecked_transaction().and_then(|tx| {
                tx.execute("DELETE FROM photos WHERE path = ?", params![new_path])?;
                tx.execute(
                    "UPDATE photos SET path = ?, filename = ?, file_size = ?, modified = ? WHERE path = ?",
                    params![new_path, new_name, size, modified, path],
                )?;
                tx.commit()
            });
            if let Err(error) = updated {
                // Fichier déplacé mais ligne inchangée : la photo n'est pas annoncée déplacée ; la synchronisation retirera l'ancienne ligne et ajoutera le fichier.
                failed.push(FileFailure { path: path.clone(), error: format!("Fichier déplacé vers {new_path}, mais catalogue non mis à jour : {error}") });
                break 'file;
            }
            moved.push(MovedFile { from: path.clone(), to: new_path });
        }
        progress.advance(file_size);
    }
    let log_path = log_sidecar_renames(&state.base_dir(), "move", &renamed_for_sidecar);
    Ok(MoveResult { moved, skipped, failed, renamed_for_sidecar, log_path })
}

// Fichiers à copier dont le nom existe déjà dans `destination` (le fichier de la destination et celui à copier sont décrits pour la question posée à
// l'utilisateur). Une photo copiée dans son propre dossier n'est pas un conflit : la copie y est toujours renommée (« photo (1).jpg »), jamais écrasée.
pub(crate) fn find_copy_conflicts(paths: &[String], destination: &Path) -> Vec<CopyConflict> {
    let destination_segments = lowercase_segments(destination);
    paths.iter().filter_map(|path| {
        let source = Path::new(path);
        let file_name = source.file_name()?;
        if source.parent().is_some_and(|parent| lowercase_segments(parent) == destination_segments || same_existing_file(parent, destination)) {
            return None;
        }
        let target = destination.join(file_name);
        if same_existing_file(source, &target) {
            return None;
        }
        let (source_meta, target_meta) = (fs::metadata(source).ok()?, fs::metadata(&target).ok().filter(std::fs::Metadata::is_file)?);
        Some(CopyConflict {
            path: path.clone(),
            name: file_name.to_string_lossy().into_owned(),
            source_size: source_meta.len(),
            source_modified: library_sync::modified_millis(&source_meta),
            target_size: target_meta.len(),
            target_modified: library_sync::modified_millis(&target_meta),
        })
    }).collect()
}

// Copy that replaces an existing file: written under a temporary name in the destination folder, flushed to the disk,
// optionally verified before the swap, then swapped in via the OS trash so the previous file remains recoverable.
// Refuses replacement if source and target are the same file or if no trash is available.
pub(crate) fn copy_replacing_verified_with(
    source: &Path,
    target: &Path,
    verify: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    replace: impl FnOnce(&Path, &Path) -> Result<(), String>,
) -> std::io::Result<()> {
    if same_existing_file(source, target) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "La source et la destination désignent le même fichier",
        ));
    }
    let _write_guard = exiftool::path_lock(target);
    let temp = temp_sibling_path(target);
    if let Err(error) = copy_durably(source, &temp) {
        remove_copied_target(&temp);
        return Err(error);
    }
    if let Err(error) = verify(source, &temp) {
        remove_copied_target(&temp);
        return Err(error);
    }
    if target.exists() {
        replace(&temp, target).map_err(std::io::Error::other)?;
    } else if let Err(error) = fs::rename(&temp, target) {
        remove_copied_target(&temp);
        return Err(error);
    }
    sync_parent_dir(target);
    Ok(())
}

pub(crate) fn copy_replacing_verified(
    source: &Path,
    target: &Path,
    verify: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    if target.exists() && !has_trash(&target.to_string_lossy()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            format!("Aucune corbeille disponible pour « {} », remplacement refusé", target.display()),
        ));
    }
    copy_replacing_verified_with(source, target, verify, replace_file_via_trash)
}

#[cfg_attr(not(test), allow(dead_code))]
fn copy_replacing_with(
    source: &Path,
    target: &Path,
    replace: impl FnOnce(&Path, &Path) -> Result<(), String>,
) -> std::io::Result<()> {
    copy_replacing_verified_with(source, target, |_, _| Ok(()), replace)
}

pub(crate) fn copy_replacing(source: &Path, target: &Path) -> std::io::Result<()> {
    copy_replacing_verified(source, target, |_, _| Ok(()))
}

// Copie des fichiers originaux (pas des miniatures) dans un dossier. Un fichier déjà présent n'est écrasé que si l'utilisateur l'a demandé :
// `resolutions` associe au chemin d'un fichier en conflit « replace » (écraser), « skip » (passer) ou « rename » (copie renommée « photo (1).jpg »,
// aussi le choix par défaut). Une photo copiée dans son propre dossier est toujours renommée. Les dossiers suivis ne sont pas rescannés automatiquement.
// Lancée par la file des tâches (`task_id`) : avancement publié, arrêt possible entre deux fichiers (les fichiers déjà copiés le restent).
fn copy_photos_with_progress(
    paths: Vec<String>,
    destination: &Path,
    resolutions: &std::collections::HashMap<String, String>,
    mut progress: FileTaskProgress,
) -> Result<CopyResult, String> {
    let _priority = runtime::PriorityGuard::new(); // the semantic scan waits while files are copied (disk bound)
    if !destination.is_dir() { return Err(format!("Dossier de destination introuvable : {}", destination.display())); }
    let destination_segments = lowercase_segments(destination);
    let mut copied = 0;
    let mut skipped = 0;
    let mut failed = Vec::new();
    let mut renamed_for_sidecar = Vec::new();
    for path in paths {
        if progress.cancelled() { break; }
        let source = Path::new(&path);
        let file_size = fs::metadata(source).map_or(0, |metadata| metadata.len());
        match source.file_name() {
            None => failed.push(FileFailure { path: path.clone(), error: "Nom de fichier invalide".into() }),
            Some(file_name) => {
                let exact = destination.join(file_name);
                let same_folder = source.parent().is_some_and(|parent| lowercase_segments(parent) == destination_segments);
                let choice = if exact.is_file() && !same_folder { resolutions.get(&path).map_or("rename", String::as_str) } else { "rename" };
                if choice == "skip" {
                    skipped += 1;
                } else if choice == "replace" {
                    match copy_replacing(source, &exact) {
                        Ok(()) => {
                            if exif::active_sidecar_kind(source).is_some() {
                                if let Err(error) = copy_sidecar(source, &exact, true) {
                                    failed.push(FileFailure { path: path.clone(), error: format!("Sidecar XMP non copié : {error}") });
                                }
                            } else if let Some(old_sidecar) = sidecar_to_trash(&exact) {
                                if let Err(error) = trash_strict(&old_sidecar) {
                                    failed.push(FileFailure { path: path.clone(), error: format!("Ancien sidecar XMP non mis à la corbeille : {error}") });
                                }
                            }
                            copied += 1;
                        }
                        Err(error) => failed.push(FileFailure { path: path.clone(), error: error.to_string() }),
                    }
                } else {
                    let source_compat = match exif::active_sidecar_kind(source) {
                        Some(exif::ActiveSidecar::Compatible(p)) => Some(p),
                        _ => None,
                    };
                    // Destination réservée atomiquement : la copie ne peut écraser que ce fichier vide, créé par nous (supprimé si la copie échoue).
                    match reserve_destination_for_source(destination, file_name, source_compat.as_deref()) {
                        Err(error) => failed.push(FileFailure { path: path.clone(), error: format!("Destination impossible à créer : {error}") }),
                        Ok(reserved) => match copy_atomically_to_reserved(source, &reserved.path) {
                            Ok(()) => {
                                if let Err(error) = copy_sidecar(source, &reserved.path, false) {
                                    failed.push(FileFailure { path: path.clone(), error: format!("Sidecar XMP non copié : {error}") });
                                }
                                renamed_for_sidecar.extend(reserved.sidecar_rename(&path));
                                copied += 1;
                            }
                            Err(error) => {
                                failed.push(FileFailure { path: path.clone(), error: error.to_string() });
                            }
                        },
                    }
                }
            }
        }
        progress.advance(file_size);
    }
    Ok(CopyResult { copied, skipped, failed, renamed_for_sidecar, log_path: None })
}

// Question « le fichier existe déjà » avant une copie vers un dossier choisi dans la boîte de dialogue de l'OS : liste des fichiers en conflit.
#[tauri::command(async)]
fn copy_conflicts(paths: Vec<String>, destination: String) -> Vec<CopyConflict> {
    find_copy_conflicts(&paths, Path::new(&destination))
}

#[tauri::command(async)]
fn copy_photos(app: tauri::AppHandle, state: State<'_, AppState>, paths: Vec<String>, destination: String, resolutions: Option<std::collections::HashMap<String, String>>, task_id: Option<String>) -> Result<CopyResult, String> {
    let progress = FileTaskProgress::new(app, task_id, &paths);
    let mut result = copy_photos_with_progress(paths, Path::new(&destination), &resolutions.unwrap_or_default(), progress)?;
    result.log_path = log_sidecar_renames(&state.base_dir(), "copy", &result.renamed_for_sidecar);
    Ok(result)
}

// Même question pour une copie par glisser-déposer (dossier suivi ou sous-dossier).
#[tauri::command(async)]
fn tracked_copy_conflicts(state: State<'_, AppState>, paths: Vec<String>, destination: String) -> Result<Vec<CopyConflict>, String> {
    let pool = state.pool();
    let folder = resolve_tracked_folder(&pool, &destination).ok_or_else(|| format!("Dossier non suivi : {destination}"))?;
    Ok(find_copy_conflicts(&paths, &folder))
}

// Copie par glisser-déposer (Ctrl) vers un dossier de l'arborescence : même copie que « Copier vers… » (écrasement seulement sur choix de l'utilisateur,
// sidecar copié), mais la destination doit être un dossier suivi ou l'un de ses sous-dossiers, et son chemin est reconstruit comme pour les autres
// commandes de dossier. Les copies ne sont pas ajoutées au catalogue ici : l'interface lance ensuite la synchronisation incrémentale (sync_library).
#[tauri::command(async)]
fn copy_photos_to_tracked_folder(app: tauri::AppHandle, state: State<'_, AppState>, paths: Vec<String>, destination: String, resolutions: Option<std::collections::HashMap<String, String>>, task_id: Option<String>) -> Result<CopyResult, String> {
    let pool = state.pool();
    let folder = resolve_tracked_folder(&pool, &destination).ok_or_else(|| format!("Dossier non suivi : {destination}"))?;
    let progress = FileTaskProgress::new(app, task_id, &paths);
    let mut result = copy_photos_with_progress(paths, &folder, &resolutions.unwrap_or_default(), progress)?;
    result.log_path = log_sidecar_renames(&state.base_dir(), "copy", &result.renamed_for_sidecar);
    Ok(result)
}

// Redimensionne une photo selon les options de la fenêtre « Redimensionner… » (voir resize.rs) : un appel par photo, l'interface pilote le lot
// (progression, questions en cas de fichier existant) et lance quelques appels en parallèle. Le travail se fait hors du thread principal et des
// threads asynchrones. Le résultat dit si le fichier a été écrit, s'il existait déjà (politique « Ask ») ou s'il a été passé.
#[tauri::command]
async fn resize_photo(path: String, options: resize::ResizeOptions) -> Result<resize::ResizeOutcome, String> {
    tokio::task::spawn_blocking(move || {
        let _priority = runtime::PriorityGuard::new(); // the semantic scan waits while photos are resized
        resize::resize_photo(Path::new(&path), &options)
    })
        .await
        .map_err(|error| error.to_string())?
}

// ---------------------------------------------------------------------------
// Programs allowed for "Open with"
// ---------------------------------------------------------------------------
// open_with only launches a program the user chose in the OS dialog (pick_program, opened by the backend itself), remembered in config.json:
// a script running in the page could otherwise launch any executable. The list only grows (a program removed from the Settings stays
// allowed: the user chose it once).

fn same_program(first: &str, second: &str) -> bool {
    if cfg!(windows) { first.eq_ignore_ascii_case(second) } else { first == second }
}

fn is_allowed_program(app: &tauri::AppHandle, program: &str) -> bool {
    load_config(app).ok().and_then(|config| config.open_with_programs).is_some_and(|list| list.iter().any(|known| same_program(known, program)))
}

fn allow_programs(app: &tauri::AppHandle, programs: &[String], only_first_time: bool) -> Result<(), String> {
    update_config(app, |config| {
        if only_first_time && config.open_with_programs.is_some() { return false; }
        let list = config.open_with_programs.get_or_insert_with(Vec::new);
        for program in programs {
            if Path::new(program).is_file() && !list.iter().any(|known| same_program(known, program)) { list.push(program.clone()); }
        }
        true
    })
}

/// OS dialog to choose a program, opened by the backend: the chosen program is allowed for `open_with`. None if the user cancels.
#[tauri::command(async)]
fn pick_program(app: tauri::AppHandle, title: String, filter_name: String) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let mut dialog = app.dialog().file().set_title(title);
    // Windows: executables only. Linux / macOS programs have no extension.
    if cfg!(windows) { dialog = dialog.add_filter(filter_name, &["exe", "bat", "cmd", "com"]); }
    if let Some(window) = app.get_webview_window("main") { dialog = dialog.set_parent(&window); }
    let Some(picked) = dialog.blocking_pick_file() else { return Ok(None) };
    let path = picked.into_path().map_err(|error| error.to_string())?.to_string_lossy().into_owned();
    allow_programs(&app, std::slice::from_ref(&path), false)?;
    Ok(Some(path))
}

/// Programs already in the Settings before this check existed: allowed once, at the first start that has no list yet; ignored afterwards.
#[tauri::command(async)]
fn register_existing_programs(app: tauri::AppHandle, paths: Vec<String>) -> Result<(), String> {
    allow_programs(&app, &paths, true)
}

// Ouvre les fichiers avec un programme externe (liste des Paramètres ou programme choisi dans la boîte de dialogue de l'OS).
#[tauri::command(async)]
fn open_with(app: tauri::AppHandle, program: String, paths: Vec<String>) -> Result<(), String> {
    let program_path = Path::new(&program);
    if !program_path.is_file() { return Err(format!("Programme introuvable : {program}")); }
    if !is_allowed_program(&app, &program) {
        return Err(format!("Programme non autorisé : {program} (choisissez-le de nouveau dans Paramètres > Ouvrir avec)"));
    }
    if let Some(missing) = paths.iter().find(|path| !Path::new(path).is_file()) { return Err(format!("Fichier introuvable : {missing}")); }
    if paths.is_empty() { return Ok(()); }
    std::process::Command::new(program_path).args(&paths).spawn().map(|_| ()).map_err(|error| format!("Impossible de lancer {program} : {error}"))
}

// Affiche le fichier dans le gestionnaire de fichiers par défaut de l'OS : dossier ouvert avec le fichier sélectionné
// (Explorateur Windows, Finder, gestionnaire de fichiers Linux). Utilise le plugin opener déjà intégré, sans nouvelle dépendance.
#[tauri::command(async)]
fn reveal_in_file_manager(path: String) -> Result<(), String> {
    if !Path::new(&path).is_file() { return Err(format!("Fichier introuvable : {path}")); }
    tauri_plugin_opener::reveal_item_in_dir(&path).map_err(|error| format!("Impossible d'afficher {path} : {error}"))
}

/// Writes `text` to a new file of `logs_dir` (created if needed) named `<prefix>_<date>_<time>.log` after `now`; `-2`, `-3`... are added if the
/// name is taken: an existing log is never overwritten. Returns its path.
pub(crate) fn write_timestamped_log(logs_dir: &Path, prefix: &str, text: &str, now: chrono::DateTime<chrono::Local>) -> std::io::Result<PathBuf> {
    use std::io::Write;
    fs::create_dir_all(logs_dir)?;
    let stem = format!("{prefix}_{}", now.format("%Y-%m-%d_%H-%M-%S"));
    for attempt in 1..1000 {
        let name = if attempt == 1 { format!("{stem}.log") } else { format!("{stem}-{attempt}.log") };
        let path = logs_dir.join(name);
        match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut log) => {
                log.write_all(text.as_bytes())?;
                log.sync_all()?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "too many logs with the same name"))
}

/// Photo moved or copied under another name because a sidecar not its own was already at the destination (see `reserve_destination`).
#[derive(serde::Serialize)]
pub(crate) struct SidecarRename {
    pub path: String,
    pub to: String,
    pub sidecar: String,
}

/// Log of the renames of one move or copy, in `<storage>/logs`. Returns its path (None if nothing to log, or with the error traced).
pub(crate) fn log_sidecar_renames(base_dir: &Path, operation: &str, renames: &[SidecarRename]) -> Option<String> {
    if renames.is_empty() { return None; }
    let now = chrono::Local::now();
    let mut text = format!(
        "photoboggan {} - {operation} - {}\n{} photo(s) got another name: a sidecar that does not belong to them was already at the destination.\nThe sidecars below were left untouched; delete or rename them by hand if they are leftovers.\n",
        env!("CARGO_PKG_VERSION"), now.format("%Y-%m-%d %H:%M:%S %:z"), renames.len()
    );
    for rename in renames {
        text.push_str(&format!("\n{}\n  New name: {}\n  Sidecar already there: {}\n", rename.path, rename.to, rename.sidecar));
    }
    match write_timestamped_log(&base_dir.join("logs"), "sidecar-conflicts", &text, now) {
        Ok(path) => Some(path.to_string_lossy().into_owned()),
        Err(error) => {
            eprintln!("Sidecar conflict log not written: {error}");
            None
        }
    }
}

/// Recoveries after failed `ExifTool` writes (see `exiftool::recover_after_failure`), reported once a write operation is over.
#[derive(serde::Serialize)]
struct WriteRecoveryReport {
    entries: Vec<exiftool::Recovery>,
    log_path: Option<String>,
    log_error: Option<String>,
}

/// Writes every recovery not yet reported to one timestamped file of `<storage folder>/logs`. None when there was nothing to report.
fn log_write_recoveries(base_dir: &Path) -> Option<WriteRecoveryReport> {
    let entries = exiftool::take_recoveries();
    if entries.is_empty() { return None; }
    let (log_path, log_error) = match exiftool::write_recovery_log(&base_dir.join("logs"), &entries, chrono::Local::now()) {
        Ok(path) => (Some(path.to_string_lossy().into_owned()), None),
        Err(error) => {
            eprintln!("Write recovery log not written: {error}");
            (None, Some(error.to_string()))
        }
    };
    Some(WriteRecoveryReport { entries, log_path, log_error })
}

/// Called by the interface after each metadata write operation: all recoveries since the last call, in a single log file and a single dialog.
#[tauri::command(async)]
fn take_write_recoveries(state: State<'_, AppState>) -> Option<WriteRecoveryReport> {
    log_write_recoveries(&state.base_dir())
}

// Ouvre une vidéo du catalogue dans le lecteur multimédia par défaut de l'OS (plugin opener déjà intégré) : l'application n'embarque aucun lecteur.
// Seules les vidéos du catalogue sont ouvertes, jamais un chemin arbitraire.
#[tauri::command(async)]
fn open_video_externally(state: State<'_, AppState>, path: String) -> Result<(), String> {
    if !video::is_video_path(Path::new(&path)) { return Err(format!("Ce fichier n'est pas une vidéo prise en charge : {path}")); }
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let tracked: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM photos WHERE path = ?)", params![path], |row| row.get(0))
        .unwrap_or(false);
    if !tracked { return Err("Vidéo absente du catalogue".into()); }
    if !Path::new(&path).is_file() { return Err(format!("Fichier introuvable : {path}")); }
    let native: PathBuf = Path::new(&path).components().collect();
    let native = native.to_string_lossy().into_owned();
    tauri_plugin_opener::open_path(native.as_str(), None::<&str>).map_err(|error| format!("Impossible d'ouvrir {native} : {error}"))
}

// Place les fichiers dans le presse-papiers de l'OS comme « Copier » dans l'explorateur de fichiers : c'est une liste de fichiers, qu'on peut
// coller dans l'explorateur, un client mail, une messagerie… Les fichiers inexistants sont ignorés ; renvoie le nombre de fichiers copiés.
// Portable (Windows, macOS, Linux) grâce à la crate clipboard-rs, sans PowerShell ni outil externe.
use clipboard_rs::{Clipboard, ClipboardContext};
static CLIPBOARD: std::sync::Mutex<Option<ClipboardContext>> = std::sync::Mutex::new(None);

#[derive(serde::Serialize)]
struct ClipboardCopyResult {
    files: usize,
    sidecars: usize,
}

#[tauri::command(async)]
fn copy_files_to_clipboard(paths: Vec<String>, include_sidecars: Option<bool>) -> Result<ClipboardCopyResult, String> {
    let existing: Vec<&String> = paths.iter().filter(|path| Path::new(path.as_str()).is_file()).collect();
    if existing.is_empty() {
        return Err(match paths.first() {
            Some(path) => format!("Fichier introuvable : {path}"),
            None => "Aucune photo à copier".into(),
        });
    }
    let mut entries: Vec<String> = existing.iter().map(|path| clipboard_entry(path)).collect();
    let mut sidecar_count = 0usize;
    if include_sidecars.unwrap_or(false) {
        let mut seen_sidecars = std::collections::HashSet::new();
        for path in &existing {
            if let Some(sidecar) = exif::active_sidecar(Path::new(path.as_str())) {
                let key = library_sync::xmp_lookup_key(&sidecar);
                if seen_sidecars.insert(key) {
                    entries.push(clipboard_entry(&sidecar.to_string_lossy()));
                    sidecar_count += 1;
                }
            }
        }
    }
    // Le contexte est conservé entre deux appels : sous Linux (X11), c'est le processus de l'appli qui sert le contenu du presse-papiers
    // aux autres applications, il ne doit donc pas être libéré juste après la copie.
    let mut guard = CLIPBOARD.lock().map_err(|_| "Presse-papiers indisponible".to_string())?;
    if guard.is_none() {
        *guard = Some(ClipboardContext::new().map_err(|error| format!("Presse-papiers indisponible : {error}"))?);
    }
    let clipboard = guard.as_ref().ok_or("Presse-papiers indisponible")?;
    clipboard
        .set_files(entries)
        .map_err(|error| format!("Écriture dans le presse-papiers impossible : {error}"))?;
    Ok(ClipboardCopyResult { files: existing.len(), sidecars: sidecar_count })
}

// Texte du presse-papiers, pour « Coller » dans le menu des champs de saisie (le navigateur intégré demanderait une autorisation pour le lire).
// Chaîne vide quand le presse-papiers ne contient pas de texte.
#[tauri::command(async)]
fn read_clipboard_text() -> Result<String, String> {
    let mut guard = CLIPBOARD.lock().map_err(|_| "Presse-papiers indisponible".to_string())?;
    if guard.is_none() {
        *guard = Some(ClipboardContext::new().map_err(|error| format!("Presse-papiers indisponible : {error}"))?);
    }
    let clipboard = guard.as_ref().ok_or("Presse-papiers indisponible")?;
    Ok(clipboard.get_text().unwrap_or_default())
}

// Copie un texte dans le presse-papiers (coordonnées du groupe Lieu) : l'écriture par le navigateur intégré peut être refusée.
#[tauri::command(async)]
fn write_clipboard_text(text: String) -> Result<(), String> {
    let mut guard = CLIPBOARD.lock().map_err(|_| "Presse-papiers indisponible".to_string())?;
    if guard.is_none() {
        *guard = Some(ClipboardContext::new().map_err(|error| format!("Presse-papiers indisponible : {error}"))?);
    }
    let clipboard = guard.as_ref().ok_or("Presse-papiers indisponible")?;
    clipboard.set_text(text).map_err(|error| format!("Presse-papiers indisponible : {error}"))
}

// Format attendu par clipboard-rs pour set_files : sous Windows, les chemins tels quels (la crate construit elle-même la liste CF_HDROP ;
// des URI y seraient écrits comme de faux chemins et le collage ne ferait rien) ; ailleurs, des URI « file:/// ».
#[cfg(windows)]
fn clipboard_entry(path: &str) -> String {
    path.replace('/', "\\")
}

#[cfg(not(windows))]
fn clipboard_entry(path: &str) -> String {
    file_uri(path)
}

// URI « file:/// » avec caractères spéciaux encodés en %XX (ex. /home/x/a b.jpg -> file:///home/x/a%20b.jpg).
#[cfg(not(windows))]
fn file_uri(path: &str) -> String {
    let mut uri = String::from("file://");
    if !path.starts_with('/') {
        uri.push('/');
    }
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => uri.push(byte as char),
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri
}

/// Opens the core SQLite pool (`db::init_core`) and initializes every feature module's schema.
pub(crate) fn init_catalog(db_path: &str) -> Result<DbPool, String> {
    let pool = db::init_core(db_path)?;
    let conn = pool.get().map_err(|e| format!("Database connection unavailable: {e}"))?;
    // Hierarchical keywords (tree and photo <-> keyword link): see keywords.rs.
    keywords::init_schema(&conn).map_err(|e| format!("Keyword tables could not be created: {e}"))?;
    // Author presets (rights.rs).
    rights::init_schema(&conn).map_err(|e| format!("Author preset table could not be created: {e}"))?;
    // Saved batch rename presets: see batch_rename.rs.
    batch_rename::init_schema(&conn).map_err(|e| format!("Rename preset table could not be created: {e}"))?;
    // Virtual albums (folders, manual and smart albums): see albums.rs.
    albums::init_schema(&conn).map_err(|e| format!("Album tables could not be created: {e}"))?;
    // Faces and persons: see faces.rs.
    faces::init_schema(&conn).map_err(|e| format!("Face tables could not be created: {e}"))?;
    // Erased GPS coordinates (backup for "Restore geolocation"): see geolocation.rs.
    geolocation::init_schema(&conn).map_err(|e| format!("Erased locations table could not be created: {e}"))?;
    // Cache of the file hashes used by the duplicate search: see duplicates.rs (empty until a search is started).
    duplicates::init_schema(&conn).map_err(|e| format!("Duplicate hash table could not be created: {e}"))?;
    // Cache of the perceptual hashes used by the similar-image search: see similar.rs (empty until a search is started).
    similar::init_schema(&conn).map_err(|e| format!("Perceptual hash table could not be created: {e}"))?;
    // Embeddings of the semantic search (semantic.rs): empty until the user enables the feature and starts an analysis.
    semantic::init_schema(&conn).map_err(|e| format!("Semantic search tables could not be created: {e}"))?;
    // Map private zones: see private_maps.rs (loaded in memory on open for the per-tile rule).
    private_maps::init_schema(&conn).map_err(|e| format!("Private zone table could not be created: {e}"))?;
    if let Err(error) = private_maps::reload_zones(&conn) { app_log::log_error("Private zones unavailable", error); }
    // Import history & removable media policies: see import.rs.
    import::init_schema(&conn).map_err(|e| format!("Import tables could not be created: {e}"))?;
    // Clean up child rows automatically when photos leave `photos` (leaves `erased_locations_removed` in geolocation.rs intact).
    let trigger_deletes: String = [
        "photo_keywords", "faces", "photo_face_scans", "face_keywords", "photo_face_writes",
        "photo_embeddings", "photo_embedding_failures", "keyword_suggestion_rejections",
        "photo_hashes", "photo_hash_failures", "photo_phash", "photo_phash_failures", "album_photos",
    ]
    .iter().map(|table| format!("DELETE FROM {table} WHERE photo_id = OLD.id;")).collect::<Vec<_>>().join(" ");
    conn.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS photos_cleanup_children AFTER DELETE ON photos BEGIN {trigger_deletes} END;"))
        .map_err(|e| format!("Database trigger could not be created: {e}"))?;
    if conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap_or(0) < 1 {
        for table in ["photo_keywords", "faces", "photo_face_scans", "face_keywords", "photo_face_writes", "album_photos"] {
            conn.execute(&format!("DELETE FROM {table} WHERE photo_id NOT IN (SELECT id FROM photos)"), [])
                .map_err(|e| format!("Orphan cleanup failed ({table}): {e}"))?;
        }
        conn.execute_batch("DROP TRIGGER IF EXISTS album_photos_photo_deleted;")
            .and_then(|()| semantic::remove_orphans(&conn))
            .and_then(|()| conn.execute_batch("PRAGMA user_version = 1;"))
            .map_err(|e| format!("Orphan cleanup failed: {e}"))?;
    }
    drop(conn);
    Ok(pool)
}

fn main() {
    let app = match tauri::Builder::default()
        // Registered first, so a second instance exits before opening the database or starting anything. It brings the open window back.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let handle = app.handle();
            exiftool::init(handle.path().resource_dir().ok());
            private_maps::init_bundled_style(handle.path().resource_dir().ok());
            let fail_startup = |message: &str| -> ! {
                use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
                app_log::log_error("Startup failed", message);
                handle
                    .dialog()
                    .message(message)
                    .title("photoboggan")
                    .kind(MessageDialogKind::Error)
                    .blocking_show();
                // Exit directly: returning Err from Tauri's setup hook panics inside tauri::app.
                std::process::exit(1);
            };
            let paths = resolve_app_paths(handle).unwrap_or_else(|error| {
                fail_startup(&format!("Impossible d'initialiser les chemins de l'application :\n{error}"))
            });
            app_log::set_logs_dir(paths.base_dir.join("logs"));
            let db_pool = init_catalog(&paths.db_path.to_string_lossy()).unwrap_or_else(|error| {
                fail_startup(&format!("Impossible d'ouvrir le catalogue ({}) :\n{error}", paths.db_path.display()))
            });
            if let Ok(conn) = db_pool.get() { private_maps::migrate_legacy_files(&paths.base_dir.join("private_maps"), &conn); }
            let config = load_config_at_startup(handle);
            let cache_size = startup_thumbnail_cache_size(config.thumbnail_cache_size);
            thumbnails::set_high_quality_thumbnails(config.thumbnail_quality.as_deref() == Some("high"));

            // Restauration de la fenêtre au démarrage avec vérification des écrans
            let main_window = app.get_webview_window("main").ok_or("Fenêtre principale introuvable")?;
            let window_tracker = restore_window_state(&main_window, &config);

            // La fenêtre est créée masquée (tauri.conf.json) : le frontend l'affiche une fois l'interface mise en forme (main.js).
            // Filet de sécurité : si le frontend ne l'a pas fait après 10 s (erreur de chargement…), on l'affiche ici pour ne jamais la laisser invisible.
            let fallback_window = main_window.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(10));
                if let Ok(false) = fallback_window.is_visible() {
                    let _ = fallback_window.show();
                }
            });

            // Hidden photos stay hidden from the very first read: the active privacy sets come back before the interface sends anything.
            if let Ok(config_data) = load_config(app.handle()) { privacy::restore(config_data.privacy_sets); }

            app.manage(AppState {
                db_pool: RwLock::new(db_pool),
                paths: RwLock::new(paths),
                thumbnail_cache_size: RwLock::new(cache_size),
                window_tracker: Mutex::new(window_tracker),
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            match event {
                // Mémorise la taille non-maximisée en direct
                tauri::WindowEvent::Resized(size) => {
                    if let Ok(false) = window.is_maximized() {
                        if size.width > 0 && size.height > 0 {
                            if let Some(state) = window.app_handle().try_state::<AppState>() {
                                if let Ok(mut tracker) = state.window_tracker.lock() {
                                    tracker.width = size.width;
                                    tracker.height = size.height;
                                }
                            }
                        }
                    }
                }
                // Mémorise la position non-maximisée en direct
                tauri::WindowEvent::Moved(pos) => {
                    if let Ok(false) = window.is_maximized() {
                        if let Some(state) = window.app_handle().try_state::<AppState>() {
                            if let Ok(mut tracker) = state.window_tracker.lock() {
                                tracker.x = pos.x;
                                tracker.y = pos.y;
                            }
                        }
                    }
                }
                // Sauvegarde sur le disque à la fermeture
                tauri::WindowEvent::CloseRequested { .. } => {
                    if let Some(state) = window.app_handle().try_state::<AppState>() {
                        save_current_window_state(window, &state);
                    }
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            // Déclaration des commandes
            batch_rename::preview_rename_batch,
            batch_rename::rename_photos,
            batch_rename::list_rename_presets,
            batch_rename::save_rename_preset,
            batch_rename::delete_rename_preset,
            get_storage_location,
            change_storage_location,
            clear_thumbnail_cache,
            set_thumbnail_cache_size,
            set_thumbnail_quality,
            get_folders,
            list_disk_folders,
            get_folder_counts,
            add_folder,
            scan::scan_folder,
            scan::cancel_scan,
            remove_folder,
            get_photos_paginated,
            get_photos_by_paths,
            get_photos_by_ids,
            count_photos,
            get_cached_thumbnail_paths,
            generate_thumbnail,
            get_raw_preview_path,
            save_thumbnail_cache,
            scan::rescan_all_folders,
            scan::rescan_folder,
            scan::integrity_scan,
            scan::find_duplicates,
            scan::find_similar_images,
            similar::get_phash_states,
            scan::list_duplicate_candidates,
            hash_tasks::precompute_hashes,
            hash_tasks::count_duplicate_work,
            hash_tasks::get_duplicate_hash_stats,
            hash_tasks::delete_duplicate_hashes,
            hash_tasks::get_exact_hash_states,
            export_integrity_report,
            open_folder_in_file_manager,
            create_subfolder,
            create_destination_subfolder,
            copy_conflicts,
            tracked_copy_conflicts,
            rename_photo,
            rename_folder,
            update_photos_marking,
            rotate_photos,
            get_photo_details,
            get_photo_sidecar,
            get_file_dates,
            delete_photos,
            delete_folder,
            get_folder_unrecognized_files,
            is_folder_empty,
            purge_orphan_thumbnails,
            count_permanent_deletions,
            remove_missing_photos,
            sync_library,
            check_external_modifications,
            copy_photos,
            copy_photos_to_tracked_folder,
            move_photos,
            open_with,
            reveal_in_file_manager,
            open_video_externally,
            copy_files_to_clipboard,
            read_clipboard_text,
            write_clipboard_text,
            resize_photo,
            keywords::get_keyword_tree,
            keywords::get_keyword_filter_tree,
            keywords::get_keyword_descendant_photos,
            keywords::get_photo_keyword_ids,
            keywords::get_keyword_usage,
            keywords::apply_metadata_changes,
            keywords::create_keyword,
            keywords::get_keyword_delete_info,
            keywords::delete_keyword,
            keywords::rename_keyword,
            keywords::set_metadata_read_order,
            gear_edit::get_gear_suggestions,
            gear_edit::inspect_photo_gear,
            gear_edit::apply_gear_changes,
            rights::get_photo_rights,
            rights::get_photo_rights_summary,
            rights::get_authors,
            rights::list_author_presets,
            rights::create_author_preset,
            rights::save_author_preset,
            rights::delete_author_preset,
            stats::get_collection_stats,
            stats::get_stats_filter_options,
            faces::set_face_reading,
            faces::get_persons,
            faces::get_face_index,
            faces::get_face_counts,
            faces::get_photo_faces,
            faces::link_person_keyword,
            faces::get_faces_for_photos,
            faces::get_face_scan_index,
            faces::confirm_faces,
            faces::assign_faces,
            faces::set_faces_unknown,
            faces::ignore_faces,
            faces::unignore_faces,
            faces::mark_faces_not_a_face,
            faces::unmark_faces_not_a_face,
            faces::snapshot_faces,
            faces::restore_faces,
            faces::discard_pending_face_writes,
            faces::recognize_faces,
            faces::get_pending_face_writes,
            faces::face_keyword_conflicts,
            faces::erase_face_data,
            faces::rename_person,
            faces::set_person_hidden,
            faces::set_person_cover,
            faces::person_delete_info,
            faces::delete_person,
            faces::get_person_cover,
            faces::render_face_crops,
            faces::cluster_unknown_faces, faces::merge_persons, faces::get_person_merges, faces::undo_person_merge, faces::get_persons_without_faces, faces::delete_persons, faces::add_manual_face, faces::delete_faces, faces::snapshot_full_faces, faces::restore_deleted_faces, faces::undo_manual_face, faces::set_person_alias,
            face_models::get_face_model_status,
            face_models::download_face_models,
            face_models::import_face_models,
            runtime::set_internet_allowed,
            semantic_models::set_semantic_enabled,
            semantic_models::get_semantic_model_status,
            semantic_models::download_semantic_model,
            semantic_models::import_semantic_model,
            semantic_models::delete_semantic_model,
            semantic::semantic_scan,
            semantic::get_semantic_stats,
            semantic::get_analysed_photo_ids,
            semantic::delete_semantic_data,
            semantic_search::semantic_search_text,
            semantic_search::semantic_search_image,
            semantic_search::search_metadata_photos,
            semantic_keywords::semantic_keyword_candidates,
            semantic_keywords::semantic_photo_suggestions,
            semantic_keywords::reject_keyword_suggestion,
            albums::get_album_tree,
            albums::create_album_node,
            albums::rename_album_node,
            albums::delete_album_node,
            albums::move_album_node,
            albums::copy_album_node,
            albums::set_album_filters,
            albums::get_album_photos,
            albums::get_album_memberships,
            albums::add_photos_to_album,
            albums::remove_photos_from_album,
            albums::replace_album_photos,
            private_maps::list_private_zones,
            private_maps::estimate_private_zone,
            private_maps::add_private_zone,
            private_maps::download_private_zone,
            private_maps::rename_private_zone,
            private_maps::delete_private_zone,
            private_maps::import_private_zone,
            private_maps::get_private_tile,
            private_maps::get_private_resource,
            private_maps::has_downloaded_map_style,
            private_maps::reset_map_style,
            private_maps::recompute_private_zone_shape,
            private_maps::locate_private_points,
            private_maps::set_private_zone_privacy,
            geolocation::get_erased_location_ids,
            geolocation::erase_geolocation,
            geolocation::restore_geolocation,
            place_search::search_places,
            privacy::set_privacy_sets,
            update_check::check_for_update,
            update_check::download_update,
            update_check::install_update,
            set_verify_cross_drive_moves,
            face_detect::set_face_settings,
            face_detect::apply_face_thresholds,
            face_detect::count_face_scan_targets,
            face_detect::detect_faces,
            exiftool::set_metadata_writer,
            take_write_recoveries,
            pick_program,
            register_existing_programs,
            exiftool::get_exiftool_status,
            exiftool::exiftool_prewarm,
            import::list_detected_media,
            import::set_import_watcher_config,
            import::check_destination_info,
            import::eject_media,
            import::identify_source,
            import::scan_import_source_fast,
            import::read_import_source_exif,
            import::get_import_thumbnail,
            import::get_import_preview,
            import::check_import_conflicts,
            import::run_import_copy,
            import::index_imported_photos,
            import::list_import_devices,
            import::set_import_device_policy,
            import::delete_import_device,
            import::purge_import_history,
            import::list_import_presets,
            import::save_import_preset,
            import::delete_import_preset,
            date_edit::get_photo_date_offset,
            date_edit::inspect_photo_dates,
            date_edit::apply_date_changes
        ])
        .build(tauri::generate_context!())
    {
        Ok(app) => app,
        Err(_error) => {
            #[cfg(debug_assertions)]
            eprintln!("Startup failed: {_error}");
            std::process::exit(1);
        }
    };
    // App shutdown: drain active ExifTool writes (up to 10s), stop open ExifTool processes, and log any write recoveries.
    app.run(|app, event| {
            static EXIT_DRAIN_STATE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
            match event {
                tauri::RunEvent::ExitRequested { api, code, .. } => {
                    match EXIT_DRAIN_STATE.load(std::sync::atomic::Ordering::SeqCst) {
                        2 => {}
                        1 => {
                            api.prevent_exit();
                        }
                        _ => {
                            if exiftool::try_begin_shutdown() {
                                api.prevent_exit();
                                if EXIT_DRAIN_STATE
                                    .compare_exchange(0, 1, std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst)
                                    .is_ok()
                                {
                                    let app_handle = app.clone();
                                    let exit_code = code.unwrap_or(0);
                                    std::thread::spawn(move || {
                                        if !exiftool::begin_shutdown_and_wait(std::time::Duration::from_secs(10)) {
                                            eprintln!("ExifTool writes did not finish within 10s on exit");
                                        }
                                        EXIT_DRAIN_STATE.store(2, std::sync::atomic::Ordering::SeqCst);
                                        app_handle.exit(exit_code);
                                    });
                                }
                            }
                        }
                    }
                }
                tauri::RunEvent::Exit => {
                    import::stop_device_watcher();
                    exiftool::shutdown();
                    // Recoveries the interface had no time to report (write at closing time) still get their log file.
                    if let Some(state) = app.try_state::<AppState>() { log_write_recoveries(&state.base_dir()); }
                }
                _ => {}
            }
        });
}


// Fonctions de déplacmeents des fichiers de base
fn move_file_or_copy(src: &Path, dst: &Path) -> std::io::Result<()> {
    if !src.exists() { return Ok(()); }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    // Secours si le déplacement traverse deux disques différents (ex: C: vers D:)
    copy_durably(src, dst)?;
    let _ = fs::remove_file(src);
    Ok(())
}

/// Application data files and folders, in the storage folder. `models`: face detection and content search models (`face_models.rs`),
/// kept with the data so they are not downloaded again. `private_maps`: tiles and style of the private map zones (`private_maps.rs`).
/// `logs`: write-recovery and sidecar-conflict logs (they may name the only copy of a photo left by `ExifTool`: never left behind).
const STORAGE_FILES: [&str; 3] = ["photos_library.db", "photos_library.db-wal", "photos_library.db-shm"];
const STORAGE_DIRS: [&str; 6] = ["thumbnails", "raw_previews", "models", "person_covers", "private_maps", "logs"];

/// `durable`: each copy is flushed to the disk (see `copy_durably`), for data that cannot be rebuilt once the old location is removed.
fn copy_dir_recursive(src: &Path, dst: &Path, durable: bool) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let destination = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&entry.path(), &destination, durable)?;
        } else if durable {
            copy_durably(&entry.path(), &destination)?;
        } else {
            fs::copy(entry.path(), destination)?;
        }
    }
    if durable { sync_parent_dir(&dst.join(".")); }
    Ok(())
}

/// Supprime les fichiers et dossiers de données d'un dossier de stockage (au mieux : un échec est tracé, rien n'est jamais bloquant).
fn remove_storage(base: &Path) {
    for name in STORAGE_FILES {
        let path = base.join(name);
        if let Err(error) = fs::remove_file(&path) {
            if error.kind() != std::io::ErrorKind::NotFound { eprintln!("Storage file not removed ({}): {error}", path.display()); }
        }
    }
    for name in STORAGE_DIRS {
        let path = base.join(name);
        if let Err(error) = fs::remove_dir_all(&path) {
            if error.kind() != std::io::ErrorKind::NotFound { eprintln!("Storage folder not removed ({}): {error}", path.display()); }
        }
    }
}

/// Copie (sans rien supprimer à la source) la base et les dossiers de données vers `to`. La base est copiée pendant qu'une transaction d'écriture
/// est tenue : aucune tâche ne peut la modifier entre-temps, et une base occupée fait refuser le changement avant toute copie.
fn copy_storage(pool: &DbPool, from: &Path, to: &Path) -> Result<(), String> {
    let conn = pool.get().map_err(|error| error.to_string())?;
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").map_err(|error| format!("Point de contrôle de la base impossible : {error}"))?;
    conn.execute_batch("BEGIN IMMEDIATE").map_err(|error| format!("La base est utilisée par une tâche en cours, réessayez plus tard : {error}"))?;
    let copied = (|| -> Result<(), String> {
        for name in ["photos_library.db", "photos_library.db-wal"] {
            let source = from.join(name);
            // Le journal WAL est vide après le point de contrôle : il n'est copié que s'il contient quelque chose. Le fichier -shm se reconstruit seul.
            let empty_wal = name.ends_with("-wal") && fs::metadata(&source).map_or(true, |metadata| metadata.len() == 0);
            if !source.is_file() || empty_wal { continue; }
            copy_durably(&source, &to.join(name)).map_err(|error| format!("Erreur lors de la copie de {name} : {error}"))?;
        }
        for name in STORAGE_DIRS {
            let source = from.join(name);
            if source.is_dir() {
                // The old location is deleted once the copy is done: everything is flushed to the disk except the thumbnail and RAW preview
                // caches, rebuilt on demand (flushing hundreds of thousands of thumbnails would make the change very slow).
                let durable = !matches!(name, "thumbnails" | "raw_previews");
                copy_dir_recursive(&source, &to.join(name), durable).map_err(|error| format!("Erreur lors de la copie de {name} : {error}"))?;
            }
        }
        Ok(())
    })();
    let _ = conn.execute_batch("ROLLBACK");
    copied
}

#[derive(serde::Serialize)]
struct StorageLocationInfo {
    current_path: String,
    is_custom: bool,
    default_path: String,
}

#[tauri::command]
fn get_storage_location(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<StorageLocationInfo, String> {
    let default_path = default_data_directory(&app)?.to_string_lossy().into_owned();
    Ok(StorageLocationInfo {
        current_path: state.base_dir().to_string_lossy().into_owned(),
        is_custom: state.is_custom(),
        default_path,
    })
}

/// Canonicalizes `path` if it exists, or canonicalizes its nearest existing ancestor and appends the remaining
/// normalized relative components so non-existent target paths can be compared safely against existing directories.
fn canonicalize_or_nearest_ancestor(path: &Path) -> Option<PathBuf> {
    if let Ok(canon) = fs::canonicalize(path) {
        return Some(canon);
    }
    let components: Vec<_> = path.components().collect();
    let mut split = components.len();
    let mut existing = PathBuf::new();
    while split > 0 {
        existing = components[..split].iter().collect();
        if existing.exists() {
            break;
        }
        split -= 1;
    }
    if split == 0 {
        return None;
    }
    let mut canon = fs::canonicalize(&existing).ok()?;
    for comp in &components[split..] {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                canon.pop();
            }
            std::path::Component::Normal(part) => {
                canon.push(part);
            }
            _ => return None,
        }
    }
    Some(canon)
}

/// Rejects any storage target equal to, inside, or an ancestor of `current_base`
/// (which would cause recursive copying or delete the new storage during old-location cleanup).
fn validate_storage_target_dir(current_base: &Path, target_dir: &Path) -> Result<(), String> {
    if target_dir == current_base {
        return Err("Le dossier choisi est identique à l'emplacement actuel".into());
    }
    if let (Some(canon_base), Some(canon_target)) = (
        canonicalize_or_nearest_ancestor(current_base),
        canonicalize_or_nearest_ancestor(target_dir),
    ) {
        if canon_target == canon_base {
            return Err("Le dossier choisi est identique à l'emplacement actuel".into());
        }
        if canon_target.starts_with(&canon_base) {
            return Err("Le dossier cible ne peut pas être à l'intérieur de l'emplacement actuel".into());
        }
        if canon_base.starts_with(&canon_target) {
            return Err("Le dossier cible ne peut pas être un dossier parent de l'emplacement actuel".into());
        }
    }
    Ok(())
}

#[tauri::command(async)]
fn change_storage_location(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    new_path: Option<String>,
) -> Result<StorageLocationInfo, String> {
    let default_dir = default_data_directory(&app)?;
    let target_dir = match &new_path {
        Some(p) if !p.trim().is_empty() => PathBuf::from(p.trim()),
        _ => {
            if !state.is_custom() {
                return Err("L'application utilise déjà l'emplacement par défaut".into());
            }
            default_dir.clone()
        }
    };

    let current_base = state.base_dir();
    validate_storage_target_dir(&current_base, &target_dir)?;

    // Le dossier cible ne doit contenir aucune donnée de l'application : rien n'y est écrasé, et il peut être nettoyé en cas d'échec.
    for name in STORAGE_FILES.iter().chain(STORAGE_DIRS.iter()) {
        if target_dir.join(name).exists() {
            return Err(format!("Le dossier choisi contient déjà « {name} » : choisissez un dossier sans données de l'application"));
        }
    }
    // Hold the pool write lock during copy and switch so new commands wait for the new pool; refuse while any task or write is active.
    // Use `try_lock` on `keywords::WRITE_LOCK` (never `lock`) to avoid lock-order inversion with `db_pool.write()`.
    let mut pool_guard = state.db_pool.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    if running_tasks() > 0
        || library_sync::is_running()
        || exiftool::has_active_writes()
        || keywords::WRITE_LOCK.try_lock().is_err()
    {
        return Err("Une tâche est en cours (scan, synchronisation, écriture des métadonnées, copie, détection des visages…) : attendez sa fin ou arrêtez-la, puis réessayez".into());
    }
    fs::create_dir_all(&target_dir).map_err(|e| format!("Impossible de créer le dossier cible : {e}"))?;

    // 1. Copie des données (la source n'est pas touchée : en cas d'échec, l'emplacement actuel reste valable).
    let current_pool = pool_guard.clone();
    // Fichiers de tuiles des zones privées fermés : copiés puis supprimés de l'ancien emplacement sans connexion ouverte.
    private_maps::close_all_tile_files();
    // Free the semantic text model and embedding index before copying/removing the old storage folder.
    semantic_search::release_all();
    if let Err(error) = copy_storage(&current_pool, &current_base, &target_dir) {
        remove_storage(&target_dir);
        return Err(error);
    }

    // 2. Ouverture de la base copiée, avant de toucher à l'état de l'application.
    let new_db_path = target_dir.join("photos_library.db");
    let new_pool = match init_catalog(&new_db_path.to_string_lossy()) {
        Ok(pool) => pool,
        Err(_) => {
            remove_storage(&target_dir);
            return Err("La copie de la base n'a pas pu être ouverte : l'emplacement n'a pas changé".into());
        }
    };

    // 3. Bascule de l'état de l'application.
    let is_custom = new_path.is_some() && target_dir != default_dir;
    let new_paths = AppDataPaths::from_base(target_dir.clone(), is_custom);
    let mut paths_guard = state.paths.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    let old_pool = std::mem::replace(&mut *pool_guard, new_pool);
    let old_paths = std::mem::replace(&mut *paths_guard, new_paths);

    // 4. Persist to config.json under CONFIG_LOCK; roll back to the old location on failure.
    let saved = update_config(&app, |config_data| {
        config_data.custom_data_dir = if is_custom { Some(target_dir.to_string_lossy().into_owned()) } else { None };
        config_data.thumbnail_cache_size = Some(state.thumbnail_cache_size() as u32);
        true
    });
    if let Err(error) = saved {
        *pool_guard = old_pool; // la base copiée est fermée ici
        *paths_guard = old_paths;
        drop(paths_guard);
        drop(pool_guard);
        remove_storage(&target_dir);
        return Err(format!("Configuration non enregistrée, l'emplacement n'a pas changé : {error}"));
    }

    // 5. Ancien emplacement nettoyé (au mieux : un processus extérieur peut encore garder la base ouverte).
    app_log::set_logs_dir(target_dir.join("logs"));
    drop(paths_guard);
    drop(pool_guard);
    drop(current_pool);
    drop(old_pool);
    remove_storage(&current_base);

    Ok(StorageLocationInfo {
        current_path: target_dir.to_string_lossy().into_owned(),
        is_custom,
        default_path: default_dir.to_string_lossy().into_owned(),
    })
}

#[cfg(test)]
#[path = "tests/main.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/perf_bench.rs"]
mod perf_bench;
