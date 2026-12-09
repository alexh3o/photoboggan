//! Mots-clés hiérarchiques : arborescence (table `keyword_nodes`) et association photo ↔ mot-clé (table `photo_keywords`).
//!
//! Modèle (choisi avec l'utilisateur) :
//! - un nœud de l'arbre = un nom sous un parent (`parent_id` = 0 : premier niveau) ; deux frères ne diffèrent jamais que par leur nom,
//!   casse ignorée ;
//! - une photo « porte » un mot-clé quand une ligne de `photo_keywords` le désigne : seul le dernier niveau d'un chemin lu dans un fichier
//!   est actif. Les ancêtres ne le sont que s'ils ont leur propre entrée dans le fichier ;
//! - l'arbre grandit à la lecture des fichiers (scan, relecture, synchronisation) : un chemin hiérarchique vu dans un nouveau fichier y est ajouté.
//!   Il n'est jamais élagué automatiquement (un nœud sans photo reste dans l'arbre) ;
//! - le fichier fait foi : après chaque écriture, il est relu et la base reflète ce qu'il contient réellement.

use rayon::prelude::*;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{Emitter, Manager, State};

use crate::db::DbPool;
use crate::AppState;

/// Nœud de l'arbre envoyé à l'interface (`parent_id` 0 = premier niveau).
#[derive(Serialize)]
pub struct KeywordNode {
    pub id: i64,
    pub parent_id: i64,
    pub name: String,
}

/// Crée les tables à l'ouverture de la base (sans toucher aux données existantes). Appelée par `db::init_db`, après la création de `photos`.
/// Une erreur est renvoyée à l'appelant : sans ces tables, aucune commande de mots-clés ne peut fonctionner.
pub fn init_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS keyword_nodes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            parent_id INTEGER NOT NULL DEFAULT 0,
            name TEXT NOT NULL,
            name_key TEXT NOT NULL,
            UNIQUE(parent_id, name_key)
        );
        CREATE TABLE IF NOT EXISTS photo_keywords (
            photo_id INTEGER NOT NULL,
            keyword_id INTEGER NOT NULL,
            PRIMARY KEY (photo_id, keyword_id)
        );
        CREATE INDEX IF NOT EXISTS idx_photo_keywords_keyword ON photo_keywords(keyword_id);
        CREATE INDEX IF NOT EXISTS idx_keyword_nodes_name_key ON keyword_nodes(name_key);",
    )
}

/// Clé de comparaison d'un nom : casse ignorée (« Paris » et « paris » sont le même mot-clé sous un même parent).
pub fn name_key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Identifiant du nœud `name` sous `parent_id`, créé s'il n'existe pas encore.
pub(crate) fn ensure_node(conn: &Connection, parent_id: i64, name: &str) -> rusqlite::Result<i64> {
    let key = name_key(name);
    conn.prepare_cached("INSERT OR IGNORE INTO keyword_nodes (parent_id, name, name_key) VALUES (?1, ?2, ?3)")?
        .execute(params![parent_id, name.trim(), key])?;
    conn.prepare_cached("SELECT id FROM keyword_nodes WHERE parent_id = ?1 AND name_key = ?2")?
        .query_row(params![parent_id, key], |row| row.get(0))
}

/// Standalone transactional wrapper around `store_photo_keywords_in`, used by tests.
#[cfg(test)]
pub fn store_photo_keywords(conn: &Connection, items: &[(String, Vec<Vec<String>>)]) -> bool {
    if items.is_empty() { return true; }
    if let Err(error) = conn.execute_batch("BEGIN TRANSACTION") {
        eprintln!("Keywords not stored (transaction not started): {error}");
        return false;
    }
    let result = store_photo_keywords_in(conn, items).and_then(|()| conn.execute_batch("COMMIT"));
    // After the commit, never before: a suggestion model built in between would read the old links under the new generation and stay.
    crate::semantic_keywords::on_keywords_changed();
    if let Err(error) = result {
        eprintln!("Keywords not stored for {} photos: {error}", items.len());
        let _ = conn.execute_batch("ROLLBACK");
        return false;
    }
    true
}

/// Stores hierarchical keywords for one photo by `photo_id`, reusing a caller-owned `(parent_id, name_key) -> node_id` cache.
pub(crate) fn store_photo_keywords_by_id(conn: &Connection, photo_id: i64, keyword_paths: &[Vec<String>], node_cache: &mut HashMap<(i64, String), i64>) -> rusqlite::Result<()> {
    conn.prepare_cached("DELETE FROM photo_keywords WHERE photo_id = ?1")?.execute(params![photo_id])?;
    if keyword_paths.is_empty() { return Ok(()); }
    let mut link = conn.prepare_cached("INSERT OR IGNORE INTO photo_keywords (photo_id, keyword_id) VALUES (?1, ?2)")?;
    for segments in keyword_paths.iter().filter(|segments| !segments.is_empty()) {
        let mut parent_id = 0i64;
        for segment in segments {
            let key = (parent_id, name_key(segment));
            parent_id = if let Some(&id) = node_cache.get(&key) { id } else { let id = ensure_node(conn, parent_id, segment)?; node_cache.insert(key, id); id };
        }
        // Only the leaf level of the path is active.
        link.execute(params![photo_id, parent_id])?;
    }
    Ok(())
}

/// Body of `store_photo_keywords`, without a transaction: the caller provides its own (see `run_write`) and calls
/// `semantic_keywords::on_keywords_changed` once it has committed.
pub(crate) fn store_photo_keywords_in(conn: &Connection, items: &[(String, Vec<Vec<String>>)]) -> rusqlite::Result<()> {
    let mut node_cache = HashMap::new();
    for (path, keyword_paths) in items {
        let Some(photo_id) = conn.prepare_cached("SELECT id FROM photos WHERE path = ?1")?.query_row(params![path], |row| row.get::<_, i64>(0)).optional()? else {
            eprintln!("Keywords not stored: {path} is not in the catalog");
            continue;
        };
        store_photo_keywords_by_id(conn, photo_id, keyword_paths, &mut node_cache)?;
    }
    Ok(())
}

/// Mots-clés actifs d'une photo (identifiants triés), tels qu'enregistrés en base.
fn photo_keyword_ids(conn: &Connection, photo_id: i64) -> rusqlite::Result<Vec<i64>> {
    conn.prepare("SELECT keyword_id FROM photo_keywords WHERE photo_id = ?1 ORDER BY keyword_id")?
        .query_map(params![photo_id], |row| row.get(0))?
        .collect()
}

/// Lignes d'une requête, en erreur dès que l'une d'elles est illisible : jamais de résultat partiel présenté comme complet.
pub(crate) fn collect_rows<T, F: FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>>(rows: rusqlite::MappedRows<'_, F>) -> Result<Vec<T>, String> {
    rows.collect::<rusqlite::Result<Vec<T>>>().map_err(|error| error.to_string())
}

/// Arborescence complète des mots-clés (tous les nœuds, à plat : l'interface reconstruit l'arbre d'après `parent_id`).
#[tauri::command(async)]
pub fn get_keyword_tree(state: State<'_, AppState>) -> Result<Vec<KeywordNode>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let mut statement = conn
        .prepare("SELECT id, parent_id, name FROM keyword_nodes ORDER BY id")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| Ok(KeywordNode { id: row.get(0)?, parent_id: row.get(1)?, name: row.get(2)? }))
        .map_err(|error| error.to_string())?;
    collect_rows(rows)
}

/// Tree nodes and active keyword ids (carried by at least one visible photo) for the sidebar keyword filter.
#[derive(Serialize)]
pub struct KeywordFilterTree {
    pub nodes: Vec<KeywordNode>,
    pub active_ids: Vec<i64>,
}

pub(crate) fn keyword_filter_tree_in(conn: &Connection) -> Result<KeywordFilterTree, String> {
    let nodes = {
        let mut statement = conn
            .prepare("SELECT id, parent_id, name FROM keyword_nodes ORDER BY id")
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| Ok(KeywordNode { id: row.get(0)?, parent_id: row.get(1)?, name: row.get(2)? }))
            .map_err(|error| error.to_string())?;
        collect_rows(rows)?
    };
    let visible = crate::privacy::visible_condition("p.");
    let active_ids = {
        let sql = format!(
            "SELECT DISTINCT pk.keyword_id FROM photo_keywords pk \
             JOIN photos p ON p.id = pk.photo_id \
             WHERE {visible} ORDER BY pk.keyword_id"
        );
        let mut statement = conn.prepare(&sql).map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| row.get::<_, i64>(0))
            .map_err(|error| error.to_string())?;
        collect_rows(rows)?
    };
    Ok(KeywordFilterTree { nodes, active_ids })
}

/// Returns the keyword tree and the ids of keywords directly carried by at least one visible photo.
#[tauri::command(async)]
pub fn get_keyword_filter_tree(state: State<'_, AppState>) -> Result<KeywordFilterTree, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    keyword_filter_tree_in(&conn)
}

/// For each requested keyword name, returns the ids of visible photos carrying at least one strict descendant
/// (child, grandchild…) of any keyword node matching that name (case-insensitive).
pub(crate) fn keyword_descendant_photos_in(conn: &Connection, keywords: &[String]) -> Result<HashMap<String, Vec<i64>>, String> {
    let visible = crate::privacy::visible_condition("p.");
    let sql = format!(
        "WITH RECURSIVE descendants(id) AS ( \
            SELECT child.id FROM keyword_nodes child \
            JOIN keyword_nodes parent ON child.parent_id = parent.id \
            WHERE parent.name_key = ?1 \
            UNION \
            SELECT n.id FROM keyword_nodes n JOIN descendants d ON n.parent_id = d.id \
        ) \
        SELECT DISTINCT pk.photo_id FROM photo_keywords pk \
        JOIN photos p ON p.id = pk.photo_id \
        WHERE pk.keyword_id IN (SELECT id FROM descendants) AND ({visible}) \
        ORDER BY pk.photo_id"
    );
    let mut statement = conn.prepare(&sql).map_err(|error| error.to_string())?;
    let mut result = HashMap::new();
    for keyword in keywords {
        let key = name_key(keyword);
        if key.is_empty() || result.contains_key(&key) {
            continue;
        }
        let rows = statement
            .query_map(params![&key], |row| row.get::<_, i64>(0))
            .map_err(|error| error.to_string())?;
        result.insert(key, collect_rows(rows)?);
    }
    Ok(result)
}

/// Returns visible photo ids matching strict descendants for each keyword name (used by the `~` keyword filter mode).
#[tauri::command(async)]
pub fn get_keyword_descendant_photos(state: State<'_, AppState>, keywords: Vec<String>) -> Result<HashMap<String, Vec<i64>>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    keyword_descendant_photos_in(&conn, &keywords)
}

/// Mots-clés actifs de chaque photo d'une sélection, sous forme de paires (identifiant de la photo, identifiant du mot-clé).
#[tauri::command(async)]
pub fn get_photo_keyword_ids(state: State<'_, AppState>, photo_ids: Vec<i64>) -> Result<Vec<(i64, i64)>, String> {
    if photo_ids.is_empty() { return Ok(Vec::new()); }
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let ids_json = serde_json::to_string(&photo_ids).map_err(|error| error.to_string())?;
    let mut statement = conn
        .prepare("SELECT photo_id, keyword_id FROM photo_keywords WHERE photo_id IN (SELECT value FROM json_each(?1))")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![ids_json], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))
        .map_err(|error| error.to_string())?;
    collect_rows(rows)
}

/// Nombre de photos de la photothèque portant chaque mot-clé (fréquence d'usage : tri de l'autocomplétion).
#[tauri::command(async)]
pub fn get_keyword_usage(state: State<'_, AppState>) -> Result<Vec<(i64, i64)>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let mut statement = conn
        .prepare(
            "SELECT pk.keyword_id, COUNT(*) FROM photo_keywords pk
             JOIN photos p ON p.id = pk.photo_id
             GROUP BY pk.keyword_id",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))
        .map_err(|error| error.to_string())?;
    collect_rows(rows)
}

// ---------------------------------------------------------------------------
// Écriture des mots-clés dans les fichiers
// ---------------------------------------------------------------------------

/// Métadonnées à écrire dans une photo, chacune facultative (absente = laissée telle quelle) : l'ensemble final des mots-clés actifs
/// (identifiants de l'arbre), le titre, la description (chaîne vide = retirée).
#[derive(Deserialize)]
pub struct KeywordWriteItem {
    pub photo_id: i64,
    pub path: String,
    #[serde(default)]
    pub keyword_ids: Option<Vec<i64>>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Auteur (plusieurs auteurs séparés par « ; »), mention de copyright, crédit, conditions d'utilisation, e-mail de l'auteur (chaîne vide = retiré).
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub copyright: Option<String>,
    #[serde(default)]
    pub credit: Option<String>,
    #[serde(default)]
    pub usage_terms: Option<String>,
    #[serde(default)]
    pub author_email: Option<String>,
    /// Écrire aussi les visages de la photo (zones et mots-clés des personnes, voir `faces::plan_face_write`). Une photo dont des visages attendent
    /// d'être écrits les écrit de toute façon, puisqu'elle est réécrite.
    #[serde(default)]
    pub faces: Option<bool>,
    /// Mode Carte : coordonnées (latitude, longitude) à écrire, qui remplacent les anciennes (altitude et direction comprises).
    #[serde(default)]
    pub gps: Option<(f64, f64)>,
}

#[derive(Serialize)]
pub struct KeywordWritten {
    pub photo_id: i64,
    /// Mots-clés à plat de la photo tels que relus dans le fichier (colonne `keywords` de la base).
    pub keywords: String,
    /// Mots-clés actifs de la photo en base après relecture (les visages ont pu en ajouter ou en retirer) : l'état enregistré du panneau.
    pub keyword_ids: Vec<i64>,
    /// Titre et description retenus à la relecture du fichier (colonnes `title` et `caption`).
    pub title: String,
    pub description: String,
    /// Auteur et droits retenus à la relecture du fichier (colonnes `author`, `copyright`, `credit`, `usage_terms`, `author_email`).
    #[serde(flatten)]
    pub rights: crate::exif::Rights,
    /// Coordonnées retenues à la relecture du fichier (colonnes `gps_lat` et `gps_lon`).
    pub gps_lat: Option<f64>,
    pub gps_lon: Option<f64>,
    /// New `photos.effective_modified` (later of the image's and its sidecar's modification dates, 0 if the file could not be read): the interface
    /// re-sorts by modification date with it. `photos.modified` stays the image file's own date.
    pub effective_modified: i64,
}

#[derive(Serialize)]
pub struct KeywordFailure {
    pub photo_id: i64,
    pub path: String,
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidecar_conflict: Option<crate::exif::SidecarConflict>,
}

#[derive(Serialize)]
pub struct KeywordWriteResult {
    pub written: Vec<KeywordWritten>,
    pub failed: Vec<KeywordFailure>,
    /// Photos laissées intactes parce que la tâche a été arrêtée.
    pub cancelled: usize,
    /// Suppression d'un mot-clé : vrai quand le mot-clé (et ses descendants) a été retiré de l'arbre, c'est-à-dire quand plus aucun fichier ne le porte.
    pub deleted: bool,
    /// Suppression d'un mot-clé : personnes qui lui étaient reliées, désormais déliées (identifiant, nom) : l'interface propose de les supprimer.
    pub unlinked_persons: Vec<(i64, String)>,
    /// Siblings outside the batch sharing the same `photo.xmp` sidecar, refreshed immediately.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sibling_written: Vec<KeywordWritten>,
}

/// Chemin complet (du premier niveau au mot-clé) d'un nœud de l'arbre.
fn node_path(nodes: &HashMap<i64, (i64, String)>, keyword_id: i64) -> Option<Vec<String>> {
    let mut names = Vec::new();
    let mut current = keyword_id;
    while current != 0 {
        let (parent_id, name) = nodes.get(&current)?;
        names.push(name.clone());
        current = *parent_id;
        if names.len() > 64 { return None; } // arbre corrompu (boucle)
    }
    names.reverse();
    Some(names)
}

/// Zones de visage relues après écriture : même nombre et mêmes noms (casse ignorée) que celles écrites, sinon message d'erreur.
fn regions_mismatch_with(
    path: &Path,
    written: &crate::exif::RegionsUpdate,
    read_regions: fn(&Path) -> Vec<crate::faces::FaceRegion>,
) -> Option<String> {
    let names = |list: Vec<Option<String>>| { let mut names: Vec<String> = list.into_iter().map(|name| name.unwrap_or_default().to_lowercase()).collect(); names.sort(); names };
    let read = read_regions(path);
    let expected = names(written.regions.iter().map(|region| region.name.clone()).collect());
    let found = names(read.into_iter().map(|region| region.name).collect());
    (expected != found).then(|| "Les zones de visage relues dans le fichier diffèrent de celles écrites".to_string())
}

/// Verifies that the read-back metadata matches the requested update.
fn verify_written_metadata(
    path: &Path,
    update: &crate::exif::MetadataUpdate,
    gps: Option<(f64, f64)>,
    meta: &crate::exif::ExifMetadata,
    read_regions: fn(&Path) -> Vec<crate::faces::FaceRegion>,
) -> Option<String> {
    match &update.keywords {
        Some(desired) if normalized_paths(desired) != normalized_paths(&meta.keyword_paths) => {
            Some("Les mots-clés relus dans le fichier diffèrent de ceux écrits".to_string())
        }
        _ => crate::exif::text_mismatch(path, update, meta),
    }
    .or_else(|| update.regions.as_ref().and_then(|regions| regions_mismatch_with(path, regions, read_regions)))
    .or_else(|| gps.and_then(|written| crate::geolocation::gps_mismatch(written, meta.gps)))
}

/// Séparateur des niveaux dans les clés de comparaison de chemins (caractère de contrôle, absent des noms).
const PATH_KEY_SEPARATOR: &str = "\u{1}";

fn normalized_paths(paths: &[Vec<String>]) -> HashSet<String> {
    paths.iter().map(|segments| segments.iter().map(|segment| name_key(segment)).collect::<Vec<_>>().join(PATH_KEY_SEPARATOR)).collect()
}

/// Un seul lot d'écritures à la fois : deux commandes de mots-clés (application, renommage, suppression) ne modifient jamais le même fichier
/// en même temps (temporaires communs, écritures qui s'écraseraient).
pub(crate) static WRITE_LOCK: Mutex<()> = Mutex::new(());

/// Enregistre l'échec d'une photo : renvoyé à l'interface et tracé dans les logs.
fn push_failure_with_conflict(
    failed: &mut Vec<KeywordFailure>,
    photo_id: i64,
    path: String,
    error: String,
    sidecar_conflict: Option<crate::exif::SidecarConflict>,
) {
    eprintln!("Keyword write failed for {path}: {error}");
    failed.push(KeywordFailure { photo_id, path, error, sidecar_conflict });
}

fn push_failure(failed: &mut Vec<KeywordFailure>, photo_id: i64, path: String, error: String) {
    push_failure_with_conflict(failed, photo_id, path, error, None);
}

/// What a batch write needs from the application, given by the commands (`WriteEnv::of`) so that the write logic (`run_write`, `run_rename`,
/// `run_delete`) can be tested without an `AppHandle`.
pub(crate) struct WriteEnv {
    /// Thumbnail and preview caches, renamed to follow the rewritten files.
    pub cache_dirs: crate::ImageCacheDirs,
    /// Progress of the queued task (percent); does nothing for a direct command.
    pub progress: Box<dyn Fn(u32) + Send + Sync>,
    /// File writer called under `exiftool::path_lock`: `exif::write_metadata_locked` in production, stub in tests.
    pub write: fn(&str, &std::sync::MutexGuard<'static, ()>, &crate::exif::MetadataUpdate) -> std::io::Result<()>,
}

impl WriteEnv {
    fn of(app: &tauri::AppHandle, task_id: Option<String>) -> Self {
        let emitter = app.clone();
        Self {
            cache_dirs: crate::ImageCacheDirs::of(&app.state::<AppState>()),
            progress: Box::new(move |percent| {
                if let Some(id) = &task_id { let _ = emitter.emit("scan-progress", crate::ScanProgress { task_id: id.clone(), percent }); }
            }),
            write: crate::exif::write_metadata_locked,
        }
    }
}

struct VerifiedWrite {
    meta: crate::exif::ExifMetadata,
    /// `(file_size, image_modified, effective_modified)` read under `path_lock` right after verification.
    file_info: Option<(i64, i64, i64)>,
}

enum WriteOutcome {
    Cancelled,
    Failed {
        error: String,
        sidecar_conflict: Option<crate::exif::SidecarConflict>,
        needs_resync: bool,
    },
    Ok(VerifiedWrite),
}

fn run_write(
    env: &WriteEnv,
    pool: &DbPool,
    items: Vec<KeywordWriteItem>,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<KeywordWriteResult, String> {
    let write_guard = WRITE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    run_write_locked(env, pool, items, cancel, &write_guard)
}

fn run_write_locked(
    env: &WriteEnv,
    pool: &DbPool,
    items: Vec<KeywordWriteItem>,
    cancel: Option<Arc<AtomicBool>>,
    _write_guard: &std::sync::MutexGuard<'static, ()>,
) -> Result<KeywordWriteResult, String> {
    let _priority = crate::runtime::PriorityGuard::new(); // the semantic scan waits while files are written
    let conn = pool.get().map_err(|error| error.to_string())?;
    let cache_dirs = &env.cache_dirs; // thumbnails and previews follow rewritten files
    let mut nodes: HashMap<i64, (i64, String)> = HashMap::new();
    {
        let mut statement = conn.prepare("SELECT id, parent_id, name FROM keyword_nodes").map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?)))
            .map_err(|error| error.to_string())?;
        for row in collect_rows(rows)? { nodes.insert(row.0, (row.1, row.2)); }
    }

    // Only cataloged photos are written (id and path must match). Duplicate photo ids are merged so each file is written once.
    let mut failed: Vec<KeywordFailure> = Vec::new();
    let mut valid: Vec<KeywordWriteItem> = Vec::new();
    let mut position: HashMap<i64, usize> = HashMap::new();
    for item in items {
        let known: bool = conn
            .query_row("SELECT EXISTS(SELECT 1 FROM photos WHERE id = ?1 AND path = ?2)", params![item.photo_id, item.path], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        if !known {
            push_failure(&mut failed, item.photo_id, item.path, "Photo absente du catalogue".to_string());
            continue;
        }
        if let Some(&index) = position.get(&item.photo_id) {
            let kept = &mut valid[index];
            if item.keyword_ids.is_some() { kept.keyword_ids = item.keyword_ids; }
            if item.title.is_some() { kept.title = item.title; }
            if item.description.is_some() { kept.description = item.description; }
            if item.author.is_some() { kept.author = item.author; }
            if item.copyright.is_some() { kept.copyright = item.copyright; }
            if item.credit.is_some() { kept.credit = item.credit; }
            if item.usage_terms.is_some() { kept.usage_terms = item.usage_terms; }
            if item.author_email.is_some() { kept.author_email = item.author_email; }
            if item.faces == Some(true) { kept.faces = Some(true); }
            if item.gps.is_some() { kept.gps = item.gps; }
        } else {
            position.insert(item.photo_id, valid.len());
            valid.push(item);
        }
    }

    // Faces to write with each photo (requested or pending): regions and person keywords computed before disk writes.
    let mut face_plans: HashMap<i64, crate::faces::FaceWritePlan> = HashMap::new();
    let mut unplanned: HashSet<i64> = HashSet::new();
    for item in &valid {
        let wanted = if item.faces == Some(true) { Ok(true) } else { crate::faces::has_pending_face_write(&conn, item.photo_id) };
        let plan = wanted.and_then(|wanted| if wanted { crate::faces::plan_face_write(&conn, item.photo_id, item.keyword_ids.as_deref()).map(Some) } else { Ok(None) });
        match plan {
            Ok(Some(plan)) => { face_plans.insert(item.photo_id, plan); }
            Ok(None) => {}
            Err(error) => {
                unplanned.insert(item.photo_id);
                push_failure(&mut failed, item.photo_id, item.path.clone(), error);
            }
        }
    }
    valid.retain(|item| !unplanned.contains(&item.photo_id));

    // Write, read back, verify, and stat in parallel (3 threads) under `exiftool::path_lock` per file.
    // Lock order: `WRITE_LOCK` (held by caller) -> `exiftool::path_lock` (one per worker thread).
    let total = valid.len().max(1);
    let done = AtomicUsize::new(0);
    let threads = rayon::ThreadPoolBuilder::new().num_threads(3).build().map_err(|error| error.to_string())?;
    let outcomes: Vec<(KeywordWriteItem, WriteOutcome)> = threads.install(|| {
        valid
            .into_par_iter()
            .map(|item| {
                if cancel.as_ref().is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                    return (item, WriteOutcome::Cancelled);
                }
                let plan = face_plans.get(&item.photo_id);
                let keyword_ids: Option<&[i64]> = match plan {
                    Some(plan) => plan.keywords_changed.then_some(plan.keyword_ids.as_slice()),
                    None => item.keyword_ids.as_deref(),
                };
                // Unknown keyword in tree fails the photo rather than silently dropping it from the file.
                let mut keyword_paths: Option<Vec<Vec<String>>> = None;
                for id in keyword_ids.unwrap_or_default() {
                    if let Some(path) = node_path(&nodes, *id) { keyword_paths.get_or_insert_with(Vec::new).push(path) } else {
                        let message = format!("Mot-clé inconnu dans l'arbre (identifiant {id})");
                        return (item, WriteOutcome::Failed { error: message, sidecar_conflict: None, needs_resync: false });
                    }
                }
                let update = crate::exif::MetadataUpdate {
                    keywords: keyword_ids.map(|_| keyword_paths.unwrap_or_default()),
                    title: item.title.clone(),
                    description: item.description.clone(),
                    author: item.author.clone(),
                    copyright: item.copyright.clone(),
                    credit: item.credit.clone(),
                    usage_terms: item.usage_terms.clone(),
                    author_email: item.author_email.clone(),
                    regions: plan.map(|plan| plan.regions.clone()),
                    gps: item.gps.map(Some),
                    date: None,
                    lens: None,
                };
                let outcome = {
                    let path_obj = Path::new(&item.path);
                    let guard = crate::exiftool::path_lock(path_obj);
                    match crate::keep_cached_images(cache_dirs, &item.path, || {
                        (env.write)(&item.path, &guard, &update).map_err(|error| error.to_string())
                    }) {
                        Err(error) => WriteOutcome::Failed { error, sidecar_conflict: None, needs_resync: false },
                        Ok(()) => {
                            let meta = crate::exif::read_exif(path_obj);
                            let mismatch = verify_written_metadata(path_obj, &update, item.gps, &meta, crate::exif::read_face_regions);
                            if let Some(error) = mismatch {
                                let conflict = crate::exif::detect_sidecar_conflict(path_obj, || {
                                    let embedded = crate::exif::read_exif_without_sidecar(path_obj);
                                    verify_written_metadata(path_obj, &update, item.gps, &embedded, crate::exif::read_face_regions_without_sidecar).is_none()
                                });
                                WriteOutcome::Failed { error, sidecar_conflict: conflict, needs_resync: true }
                            } else {
                                let file_info = std::fs::metadata(path_obj).ok().map(|file| {
                                    let new_size = file.len() as i64;
                                    let image_modified = crate::library_sync::modified_millis(&file);
                                    let effective_modified = crate::library_sync::effective_modified_millis(path_obj, image_modified);
                                    (new_size, image_modified, effective_modified)
                                });
                                WriteOutcome::Ok(VerifiedWrite { meta, file_info })
                            }
                        }
                    }
                };
                let finished = done.fetch_add(1, Ordering::SeqCst) + 1;
                (env.progress)((finished * 100 / total) as u32);
                (item, outcome)
            })
            .collect()
    });

    // Persist verified read-backs (photos, hierarchical keywords, and faces) in one SQLite transaction.
    let mut written: Vec<KeywordWritten> = Vec::new();
    let mut written_paths: HashMap<i64, String> = HashMap::new();
    let mut keyword_batches: Vec<(String, Vec<Vec<String>>)> = Vec::new();
    let mut face_batches: Vec<(String, crate::faces::PhotoFaces)> = Vec::new();
    let mut needs_resync: Vec<i64> = Vec::new();
    let mut cancelled = 0usize;
    let tx = match conn.unchecked_transaction() {
        Ok(tx) => tx,
        Err(error) => {
            for (item, outcome) in outcomes {
                if matches!(outcome, WriteOutcome::Ok(_) | WriteOutcome::Failed { needs_resync: true, .. }) {
                    let _ = conn.execute("UPDATE photos SET file_size = -1 WHERE id = ?1", params![item.photo_id]);
                }
            }
            return Err(error.to_string());
        }
    };
    for (item, outcome) in outcomes {
        match outcome {
            WriteOutcome::Cancelled => cancelled += 1,
            WriteOutcome::Failed { error, sidecar_conflict, needs_resync: resync } => {
                if resync { needs_resync.push(item.photo_id); }
                push_failure_with_conflict(&mut failed, item.photo_id, item.path, error, sidecar_conflict);
            }
            WriteOutcome::Ok(VerifiedWrite { meta, file_info }) => {
                // `modified` stays the image file's own mtime (a sidecar-only write leaves it unchanged); `effective_modified` also counts the sidecar's.
                let mut effective_modified = 0i64;
                let stored = match file_info {
                    Some((new_size, image_modified, eff)) => {
                        let previous: (i64, i64) = tx
                            .query_row(
                                "SELECT COALESCE(file_size, 0), COALESCE(modified, 0) FROM photos WHERE id = ?1",
                                params![item.photo_id],
                                |row| Ok((row.get(0)?, row.get(1)?)),
                            )
                            .unwrap_or((0, 0));
                        effective_modified = eff;
                        let res = tx.execute(
                            "UPDATE photos SET keywords = ?1, title = ?2, caption = ?3, file_size = ?4, modified = ?5, effective_modified = ?6 WHERE id = ?7",
                            params![meta.keywords, meta.title, meta.caption, new_size, image_modified, effective_modified, item.photo_id],
                        );
                        if res.is_ok() {
                            crate::restamp_photo_caches(&tx, item.photo_id, previous.0, previous.1, new_size, image_modified);
                        }
                        res
                    }
                    None => tx.execute(
                        "UPDATE photos SET keywords = ?1, title = ?2, caption = ?3 WHERE id = ?4",
                        params![meta.keywords, meta.title, meta.caption, item.photo_id],
                    ),
                };
                // Rights columns follow read-back (see rights.rs).
                let stored = stored.and_then(|_| {
                    tx.execute(
                        "UPDATE photos SET author = ?1, copyright = ?2, credit = ?3, usage_terms = ?4, author_email = ?5 WHERE id = ?6",
                        params![meta.rights.author, meta.rights.copyright, meta.rights.credit, meta.rights.usage_terms, meta.rights.author_email, item.photo_id],
                    )
                });
                // Written coordinates follow read-back (the trigger in geolocation.rs clears erased_locations).
                let stored = stored.and_then(|_| {
                    if item.gps.is_none() { return Ok(0); }
                    tx.execute("UPDATE photos SET gps_lat = ?1, gps_lon = ?2 WHERE id = ?3", params![meta.gps.map(|gps| gps.0), meta.gps.map(|gps| gps.1), item.photo_id])
                });
                // File written but catalog not updated: never report success, and mark for resync after the transaction finishes.
                if let Err(error) = stored {
                    needs_resync.push(item.photo_id);
                    push_failure(&mut failed, item.photo_id, item.path, format!("Base de données non mise à jour : {error}"));
                    continue;
                }
                if let Some(plan) = face_plans.get(&item.photo_id) {
                    if let Err(error) = crate::faces::finish_face_write(&tx, item.photo_id, plan) {
                        needs_resync.push(item.photo_id);
                        push_failure(&mut failed, item.photo_id, item.path, format!("Base de données non mise à jour : {error}"));
                        continue;
                    }
                }
                keyword_batches.push((item.path.clone(), meta.keyword_paths));
                face_batches.push((item.path.clone(), meta.faces));
                written_paths.insert(item.photo_id, item.path);
                written.push(KeywordWritten { photo_id: item.photo_id, keywords: meta.keywords, keyword_ids: Vec::new(), title: meta.title, description: meta.caption, rights: meta.rights, gps_lat: meta.gps.map(|gps| gps.0), gps_lon: meta.gps.map(|gps| gps.1), effective_modified });
            }
        }
    }
    let mut sibling_written: Vec<KeywordWritten> = Vec::new();
    if crate::exiftool::compatible_sidecar_naming() && !written_paths.is_empty() {
        let mut seen_siblings: HashSet<i64> = written_paths.keys().copied().collect();
        let written_list: Vec<String> = written_paths.values().cloned().collect();
        for path in written_list {
            for (sib_id, sib_path) in crate::library_sync::find_shared_sidecar_siblings(&tx, Path::new(&path), &seen_siblings) {
                seen_siblings.insert(sib_id);
                let sib_obj = Path::new(&sib_path);
                crate::exiftool::record_path_write(sib_obj);
                let sib_meta = crate::exif::read_exif(sib_obj);
                let eff = std::fs::metadata(sib_obj)
                    .map(|f| crate::library_sync::effective_modified_millis(sib_obj, crate::library_sync::modified_millis(&f)))
                    .unwrap_or(0);
                let _ = tx.execute(
                    "UPDATE photos SET keywords = ?1, title = ?2, caption = ?3, author = ?4, copyright = ?5, credit = ?6, usage_terms = ?7, author_email = ?8, gps_lat = ?9, gps_lon = ?10, effective_modified = ?11 WHERE id = ?12",
                    params![
                        sib_meta.keywords, sib_meta.title, sib_meta.caption,
                        sib_meta.rights.author, sib_meta.rights.copyright, sib_meta.rights.credit, sib_meta.rights.usage_terms, sib_meta.rights.author_email,
                        sib_meta.gps.map(|g| g.0), sib_meta.gps.map(|g| g.1), eff, sib_id
                    ],
                );
                keyword_batches.push((sib_path.clone(), sib_meta.keyword_paths));
                face_batches.push((sib_path, sib_meta.faces));
                sibling_written.push(KeywordWritten {
                    photo_id: sib_id,
                    keywords: sib_meta.keywords,
                    keyword_ids: Vec::new(),
                    title: sib_meta.title,
                    description: sib_meta.caption,
                    rights: sib_meta.rights,
                    gps_lat: sib_meta.gps.map(|g| g.0),
                    gps_lon: sib_meta.gps.map(|g| g.1),
                    effective_modified: eff,
                });
            }
        }
    }
    let stored = store_photo_keywords_in(&tx, &keyword_batches)
        .and_then(|()| crate::faces::store_photo_faces_in(&tx, &face_batches))
        .and_then(|()| {
            for photo in &mut written { photo.keyword_ids = photo_keyword_ids(&tx, photo.photo_id)?; }
            for photo in &mut sibling_written { photo.keyword_ids = photo_keyword_ids(&tx, photo.photo_id)?; }
            Ok(())
        });
    let stored = match stored {
        Ok(()) => {
            let committed = tx.commit();
            if committed.is_ok() {
                crate::semantic_keywords::on_keywords_changed(); // strictly after commit (invariants.md §3)
            }
            committed
        }
        Err(error) => {
            drop(tx); // rolls back the entire batch (photos, keywords, finish_face_write, faces)
            Err(error)
        }
    };
    if let Err(error) = stored {
        // Nothing persisted in DB: mark written files for resync and report them as failed.
        sibling_written.clear();
        for photo in written.drain(..) {
            needs_resync.push(photo.photo_id);
            let path = written_paths.remove(&photo.photo_id).unwrap_or_default();
            push_failure(&mut failed, photo.photo_id, path, format!("Base de données non mise à jour : {error}"));
        }
    }
    for photo_id in needs_resync {
        let _ = conn.execute("UPDATE photos SET file_size = -1 WHERE id = ?1", params![photo_id]);
    }
    Ok(KeywordWriteResult { written, failed, cancelled, deleted: false, unlinked_persons: Vec::new(), sibling_written })
}

/// Écrit dans les fichiers, en une seule écriture par fichier, ce que chaque élément demande : l'ensemble final de ses mots-clés, son titre,
/// sa description (voir `exif::write_metadata`), puis relit les fichiers pour mettre la base à jour. Avec `task_id`, la progression est publiée et
/// l'arrêt de la tâche respecté.
#[tauri::command]
pub async fn apply_metadata_changes(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    items: Vec<KeywordWriteItem>,
    task_id: Option<String>,
) -> Result<KeywordWriteResult, String> {
    let pool = state.pool();
    let cancel = task_id.as_deref().map(crate::scan_cancel_flag);
    let worker_task_id = task_id.clone();
    let outcome = tokio::task::spawn_blocking(move || run_write(&WriteEnv::of(&app, worker_task_id), &pool, items, cancel)).await;
    if let Some(id) = &task_id { crate::release_scan_cancel_flag(id); }
    outcome.map_err(|error| error.to_string())?
}

// ---------------------------------------------------------------------------
// Gestion de l'arborescence : création et suppression de mots-clés
// ---------------------------------------------------------------------------

/// Caractères refusés dans un nom : « / » et « | » séparent les niveaux dans les formats hiérarchiques, la virgule sépare les mots-clés du filtre.
const FORBIDDEN_NAME_CHARS: [char; 3] = ['/', '|', ','];

/// Nom nettoyé (espaces de début et de fin retirés) ; `invalid_name` s'il est vide ou contient un caractère refusé.
fn validate_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.contains(&FORBIDDEN_NAME_CHARS[..]) { return Err("invalid_name".to_string()); }
    Ok(trimmed.to_string())
}

/// Crée un mot-clé sous `parent_id` (0 = premier niveau). Erreurs : `invalid_name`, `unknown_parent`, `duplicate` (un frère de même nom existe déjà).
/// L'arbre est modifié tout de suite ; l'activation du mot-clé sur des photos reste une modification en attente.
#[tauri::command(async)]
pub fn create_keyword(state: State<'_, AppState>, parent_id: i64, name: String) -> Result<KeywordNode, String> {
    let name = validate_name(&name)?;
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    if parent_id != 0 {
        let parent_exists: bool = conn
            .query_row("SELECT EXISTS(SELECT 1 FROM keyword_nodes WHERE id = ?1)", params![parent_id], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        if !parent_exists { return Err("unknown_parent".to_string()); }
    }
    let key = name_key(&name);
    let duplicate: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM keyword_nodes WHERE parent_id = ?1 AND name_key = ?2)", params![parent_id, key], |row| row.get(0))
        .map_err(|error| error.to_string())?;
    if duplicate { return Err("duplicate".to_string()); }
    conn.execute("INSERT INTO keyword_nodes (parent_id, name, name_key) VALUES (?1, ?2, ?3)", params![parent_id, name, key])
        .map_err(|error| error.to_string())?;
    let id = conn.last_insert_rowid();
    crate::semantic_keywords::on_keywords_changed(); // the parent may no longer be a leaf: keyword suggestions are rebuilt
    Ok(KeywordNode { id, parent_id, name })
}

/// Le mot-clé et tous ses descendants.
fn subtree_ids(conn: &Connection, keyword_id: i64) -> Result<Vec<i64>, String> {
    let mut statement = conn
        .prepare(
            "WITH RECURSIVE subtree(id) AS (
                SELECT id FROM keyword_nodes WHERE id = ?1
                UNION ALL
                SELECT n.id FROM keyword_nodes n JOIN subtree s ON n.parent_id = s.id
             ) SELECT id FROM subtree",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![keyword_id], |row| row.get::<_, i64>(0))
        .map_err(|error| error.to_string())?;
    collect_rows(rows)
}

#[derive(Serialize)]
pub struct KeywordDeleteInfo {
    /// Le mot-clé et ses descendants.
    pub keyword_count: i64,
    /// Photos qui portent au moins l'un d'eux.
    pub photo_count: i64,
}

/// Ce que supprimer un mot-clé (et son sous-arbre) entraînerait : de quoi remplir la fenêtre de confirmation.
#[tauri::command(async)]
pub fn get_keyword_delete_info(state: State<'_, AppState>, keyword_id: i64) -> Result<KeywordDeleteInfo, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let ids = subtree_ids(&conn, keyword_id)?;
    if ids.is_empty() { return Err("unknown_keyword".to_string()); }
    let ids_json = serde_json::to_string(&ids).map_err(|error| error.to_string())?;
    let photo_count: i64 = conn
        .query_row(
            "SELECT COUNT(DISTINCT pk.photo_id) FROM photo_keywords pk JOIN photos p ON p.id = pk.photo_id
             WHERE pk.keyword_id IN (SELECT value FROM json_each(?1))",
            params![ids_json],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    Ok(KeywordDeleteInfo { keyword_count: ids.len() as i64, photo_count })
}

/// Photos du catalogue qui portent au moins un des mots-clés `ids`, chacune avec l'ensemble de ses mots-clés actifs moins ceux de `dropped`
/// (vide pour un renommage, le sous-arbre pour une suppression) : de quoi réécrire leurs fichiers.
fn photos_carrying(conn: &Connection, ids: &[i64], dropped: &HashSet<i64>) -> Result<Vec<KeywordWriteItem>, String> {
    let ids_json = serde_json::to_string(ids).map_err(|error| error.to_string())?;
    let mut statement = conn
        .prepare(
            "SELECT p.id, p.path, pk.keyword_id FROM photo_keywords pk JOIN photos p ON p.id = pk.photo_id
             WHERE pk.photo_id IN (SELECT photo_id FROM photo_keywords WHERE keyword_id IN (SELECT value FROM json_each(?1)))
             ORDER BY p.id",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![ids_json], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?)))
        .map_err(|error| error.to_string())?;
    let mut items: Vec<KeywordWriteItem> = Vec::new();
    let mut index_of: HashMap<i64, usize> = HashMap::new();
    for (photo_id, path, keyword_id) in collect_rows(rows)? {
        let index = if let Some(index) = index_of.get(&photo_id) { *index } else {
            items.push(KeywordWriteItem { photo_id, path, keyword_ids: Some(Vec::new()), title: None, description: None, author: None, copyright: None, credit: None, usage_terms: None, author_email: None, faces: None, gps: None });
            index_of.insert(photo_id, items.len() - 1);
            items.len() - 1
        };
        if !dropped.contains(&keyword_id) { items[index].keyword_ids.get_or_insert_with(Vec::new).push(keyword_id); }
    }
    Ok(items)
}

/// Personne reliée à un mot-clé supprimé : (identifiant, identifiant du nœud, nom du mot-clé).
type PersonLink = (i64, i64, String);

/// Relie de nouveau les personnes déliées par une suppression qui n'a pas abouti (le mot-clé reste dans l'arbre). Au mieux : un échec est tracé.
fn restore_person_links(pool: &DbPool, linked: &[PersonLink]) {
    let conn = match pool.get() {
        Ok(conn) => conn,
        Err(error) => {
            eprintln!("Persons not relinked to their keywords: {error}");
            return;
        }
    };
    for (person_id, keyword_id, _) in linked {
        let restored = conn.execute("UPDATE persons SET keyword_node_id = ?1 WHERE id = ?2 AND keyword_node_id IS NULL", params![keyword_id, person_id]);
        if let Err(error) = restored { eprintln!("Person {person_id} not relinked to keyword {keyword_id}: {error}"); }
    }
}

/// Retire de l'arbre le mot-clé et ses descendants, avec leurs associations (une seule transaction).
pub(crate) fn delete_subtree(pool: &DbPool, keyword_id: i64) -> Result<(), String> {
    let conn = pool.get().map_err(|error| error.to_string())?;
    let ids = subtree_ids(&conn, keyword_id)?;
    let ids_json = serde_json::to_string(&ids).map_err(|error| error.to_string())?;
    let tx = conn.unchecked_transaction().map_err(|error| error.to_string())?;
    tx.execute("DELETE FROM photo_keywords WHERE keyword_id IN (SELECT value FROM json_each(?1))", params![ids_json]).map_err(|error| error.to_string())?;
    // Dismissed semantic suggestions of these keywords (semantic.rs) go with them.
    tx.execute("DELETE FROM keyword_suggestion_rejections WHERE keyword_id IN (SELECT value FROM json_each(?1))", params![ids_json])
        .map_err(|error| error.to_string())?;
    tx.execute("DELETE FROM keyword_nodes WHERE id IN (SELECT value FROM json_each(?1))", params![ids_json]).map_err(|error| error.to_string())?;
    let committed = tx.commit().map_err(|error| error.to_string());
    crate::semantic_keywords::on_keywords_changed(); // the tree changed: keyword suggestions are rebuilt
    committed
}

fn run_delete(
    env: &WriteEnv,
    pool: &DbPool,
    keyword_id: i64,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<KeywordWriteResult, String> {
    // Hold WRITE_LOCK across planning, unlinking, disk writes, and subtree deletion so no concurrent batch
    // sees half-unlinked persons or stale keyword references.
    let write_guard = WRITE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (items, linked) = {
        let conn = pool.get().map_err(|error| error.to_string())?;
        let ids = subtree_ids(&conn, keyword_id)?;
        if ids.is_empty() { return Err("unknown_keyword".to_string()); }
        let removed: HashSet<i64> = ids.iter().copied().collect();
        let items = photos_carrying(&conn, &ids, &removed)?;
        // Unlink persons before writing so `faces::plan_face_write` does not re-add the deleted keyword;
        // restored if deletion fails or is cancelled.
        let ids_json = serde_json::to_string(&ids).map_err(|error| error.to_string())?;
        let linked: Vec<PersonLink> = {
            let mut statement = conn
                .prepare("SELECT p.id, p.keyword_node_id, COALESCE(k.name, p.name) FROM persons p JOIN keyword_nodes k ON k.id = p.keyword_node_id WHERE p.keyword_node_id IN (SELECT value FROM json_each(?1))")
                .map_err(|error| error.to_string())?;
            let rows = statement
                .query_map(params![ids_json], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .map_err(|error| error.to_string())?;
            collect_rows(rows)?
        };
        conn.execute("UPDATE persons SET keyword_node_id = NULL WHERE keyword_node_id IN (SELECT value FROM json_each(?1))", params![ids_json])
            .map_err(|error| error.to_string())?;
        (items, linked)
    };

    let mut result = match run_write_locked(env, pool, items, cancel, &write_guard) {
        Ok(result) => result,
        Err(error) => {
            restore_person_links(pool, &linked);
            return Err(error);
        }
    };

    // Keep the keyword in the tree unless every carrying file succeeded.
    if result.failed.is_empty() && result.cancelled == 0 {
        if let Err(error) = delete_subtree(pool, keyword_id) {
            restore_person_links(pool, &linked);
            return Err(error);
        }
        result.deleted = true;
        result.unlinked_persons = linked.into_iter().map(|(id, _, name)| (id, name)).collect();
    } else {
        restore_person_links(pool, &linked);
    }
    Ok(result)
}

/// Supprime un mot-clé et son sous-arbre : il est retiré des fichiers de toutes les photos qui le portent, puis de l'arbre.
/// Avec `task_id`, la progression est publiée et l'arrêt de la tâche respecté.
#[tauri::command]
pub async fn delete_keyword(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    keyword_id: i64,
    task_id: Option<String>,
) -> Result<KeywordWriteResult, String> {
    let pool = state.pool();
    let cancel = task_id.as_deref().map(crate::scan_cancel_flag);
    let worker_task_id = task_id.clone();
    let outcome = tokio::task::spawn_blocking(move || run_delete(&WriteEnv::of(&app, worker_task_id), &pool, keyword_id, cancel)).await;
    if let Some(id) = &task_id { crate::release_scan_cancel_flag(id); }
    outcome.map_err(|error| error.to_string())?
}

fn run_rename(
    env: &WriteEnv,
    pool: &DbPool,
    keyword_id: i64,
    name: String,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<KeywordWriteResult, String> {
    let name = validate_name(&name)?;
    // Hold WRITE_LOCK across tree rename, face dirtying, target query, and disk writes.
    let write_guard = WRITE_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let items = {
        let conn = pool.get().map_err(|error| error.to_string())?;
        let (parent_id, current_name): (i64, String) = conn
            .query_row("SELECT parent_id, name FROM keyword_nodes WHERE id = ?1", params![keyword_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(|_| "unknown_keyword".to_string())?;
        // A sibling with the same case-folded name blocks the rename; changing only the case of this node is allowed.
        let key = name_key(&name);
        let duplicate: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM keyword_nodes WHERE parent_id = ?1 AND name_key = ?2 AND id != ?3)",
                params![parent_id, key, keyword_id],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        if duplicate { return Err("duplicate".to_string()); }
        // Rename the tree first so paths written to files reflect the new name (idempotent on retry).
        if current_name != name {
            conn.execute("UPDATE keyword_nodes SET name = ?1, name_key = ?2 WHERE id = ?3", params![name, key, keyword_id])
                .map_err(|error| error.to_string())?;
            crate::semantic_keywords::on_keywords_changed();
        }
        // Mark confirmed faces of any linked person dirty so their regions get rewritten with the new name.
        conn.execute(
            "UPDATE faces SET dirty = 1 WHERE state = 'confirmed' AND person_id IN (SELECT id FROM persons WHERE keyword_node_id = ?1)",
            params![keyword_id],
        )
        .map_err(|error| error.to_string())?;
        let ids = subtree_ids(&conn, keyword_id)?;
        photos_carrying(&conn, &ids, &HashSet::new())?
    };
    run_write_locked(env, pool, items, cancel, &write_guard)
}

/// Renomme un mot-clé dans l'arbre et réécrit les fichiers des photos qui le portent, lui ou l'un de ses descendants (même mécanisme que l'application
/// des modifications : écriture atomique, relecture, base mise à jour). Les fichiers déjà à jour sont laissés intacts, donc la relancer après un
/// échec ne réécrit que ce qui reste. Erreurs : `invalid_name`, `unknown_keyword`, `duplicate`.
#[tauri::command]
pub async fn rename_keyword(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    keyword_id: i64,
    name: String,
    task_id: Option<String>,
) -> Result<KeywordWriteResult, String> {
    let pool = state.pool();
    let cancel = task_id.as_deref().map(crate::scan_cancel_flag);
    let worker_task_id = task_id.clone();
    let outcome = tokio::task::spawn_blocking(move || run_rename(&WriteEnv::of(&app, worker_task_id), &pool, keyword_id, name, cancel)).await;
    if let Some(id) = &task_id { crate::release_scan_cancel_flag(id); }
    outcome.map_err(|error| error.to_string())?
}

/// Sets the reading priority of one metadata kind (`kind`: "keywords", "title", "description", "rating", "color", "pick", "gps", "faces",
/// "author", "copyright", "credit", "usageTerms" or "authorEmail"):
/// `order` lists each of its source ids once, most important first (see `exif::set_read_priority`). It applies to the next file reads
/// (scan, rescan, sync).
#[tauri::command]
pub fn set_metadata_read_order(kind: String, order: Vec<String>) -> Result<(), String> {
    crate::exif::set_read_priority(&kind, &order)
}

#[cfg(test)]
#[path = "tests/keywords.rs"]
mod tests;
