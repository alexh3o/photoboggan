//! Visages : zones de visage lues dans les fichiers (MWG Regions, Microsoft MP, `ACDSee`), personnes et association photo ↔ visage.
//!
//! Modèle (choisi avec l'utilisateur, voir `dev_tools/Evolutions/feat` face recognition v2.md) :
//! - coordonnées normalisées (0 à 1), coin haut-gauche, dans le repère de l'image STOCKÉE, avant l'orientation EXIF : c'est le repère des formats
//!   MWG et MP (une rotation par le seul tag Orientation ne les change pas). L'interface applique l'orientation à l'affichage ;
//! - lot 1 (lecture seule) : seules existent les zones importées des fichiers. Le fichier fait foi : elles sont remplacées à chaque lecture ;
//! - une personne par nom (casse ignorée). Elle est liée au nœud de l'arbre des mots-clés qui porte ce nom quand il est le seul ; sinon
//!   l'utilisateur la relie lui-même. Le nom affiché est celui du nœud lié, à défaut le nom lu dans le fichier ;
//! - la lecture n'a lieu que si l'utilisateur l'a activée (Paramètres > Visages) : désactivée, la base n'est pas touchée.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;
use tauri::State;

use crate::AppState;

/// Zone de visage lue dans un fichier : coin haut-gauche et taille normalisés, repère de l'image stockée. `name` : None pour un visage sans nom.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceRegion {
    pub name: Option<String>,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Ce que la lecture d'un fichier apprend sur ses visages : orientation EXIF (1 à 8) et zones (None : lecture des visages désactivée).
pub struct PhotoFaces {
    pub orientation: u32,
    /// Orientation the interface applies on top of the webview's own (see `orientation::Resolved`), stored with `orientation`.
    pub view_fix: u32,
    pub regions: Option<Vec<FaceRegion>>,
}

impl Default for PhotoFaces {
    fn default() -> Self {
        PhotoFaces { orientation: 1, view_fix: 1, regions: None }
    }
}

// ---------------------------------------------------------------------------
// Réglages : lecture activée, ordre de priorité des formats
// ---------------------------------------------------------------------------

/// Formats de zones de visage (identifiants côté interface), ordre par défaut : MWG (digiKam, Lightroom, Picasa), Microsoft (Windows Photos), `ACDSee`.
pub const REGION_SOURCE_IDS: [&str; 3] = ["mwg", "microsoft", "acdsee"];
/// Ordre de priorité à la lecture (indices dans `REGION_SOURCE_IDS`), réglé par `exif::set_read_priority` (« faces »).
pub(crate) static REGION_PRIORITY: RwLock<[usize; 3]> = RwLock::new([0, 1, 2]);
/// Lecture des zones de visage activée (Paramètres > Visages) ; envoyée par l'interface au démarrage puis à chaque changement.
static READ_ENABLED: AtomicBool = AtomicBool::new(false);

pub fn reading_enabled() -> bool {
    READ_ENABLED.load(Ordering::Relaxed)
}

#[tauri::command]
pub fn set_face_reading(enabled: bool) {
    READ_ENABLED.store(enabled, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// Lecture des zones dans un paquet XMP
// ---------------------------------------------------------------------------

const MWG_NS: &str = "http://www.metadataworkinggroup.com/schemas/regions/";
const MP_NS: &str = "http://ns.microsoft.com/photo/1.2/";
const ACDSEE_RS_NS: &str = "http://ns.acdsee.com/regions/";

/// Zones de visage d'un paquet XMP : le premier format qui en contient, dans l'ordre de priorité réglé, l'emporte ; les autres sont ignorés.
pub fn parse_regions(xml: &str) -> Vec<FaceRegion> {
    let priority = *REGION_PRIORITY.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    for index in priority {
        let regions = match index {
            0 => mwg_regions(xml),
            1 => mp_regions(xml),
            _ => acdsee_regions(xml),
        };
        if !regions.is_empty() { return regions; }
    }
    Vec::new()
}

/// MWG : `mwg-rs:Regions` > `RegionList` > `rdf:li` (Name, Type, Area). `Area` donne le CENTRE de la zone (x, y) et sa taille (w, h).
/// Seules les zones de type Face (ou sans type) sont retenues. Unité `pixel` : convertie d'après `AppliedToDimensions`.
fn mwg_regions(xml: &str) -> Vec<FaceRegion> {
    let mut regions = Vec::new();
    for prefix in namespace_prefixes(xml, MWG_NS) {
        let Some(container) = element_by_name(xml, &format!("{prefix}:Regions")) else { continue; };
        let dimensions = element_by_local_name(container, "AppliedToDimensions").map(|scope| (number(scope, "w"), number(scope, "h")));
        let Some(list) = element_by_name(container, &format!("{prefix}:RegionList")) else { continue; };
        for item in list_items(list) {
            if !is_face_type(field_value(item, "Type")) { continue; }
            let Some(area) = element_by_local_name(item, "Area") else { continue; };
            let (Some(cx), Some(cy), Some(w), Some(h)) = (number(area, "x"), number(area, "y"), number(area, "w"), number(area, "h")) else { continue; };
            let Some((cx, cy, w, h)) = normalized(field_value(area, "unit"), dimensions, cx, cy, w, h) else { continue; };
            if let Some(region) = face_region(field_value(item, "Name"), cx - w / 2.0, cy - h / 2.0, w, h) { regions.push(region); }
        }
        if !regions.is_empty() { break; }
    }
    regions
}

/// Returns true if the XMP packet contains any MWG region whose `Type` is present,
/// non-empty, and different from `Face` (case-insensitive), such as `Pet`, `Focus`, or `BarCode`.
pub(crate) fn has_non_face_mwg_regions(xml: &str) -> bool {
    for prefix in namespace_prefixes(xml, MWG_NS) {
        let Some(container) = element_by_name(xml, &format!("{prefix}:Regions")) else { continue; };
        let Some(list) = element_by_name(container, &format!("{prefix}:RegionList")) else { continue; };
        for item in list_items(list) {
            if !is_face_type(field_value(item, "Type")) { return true; }
        }
    }
    false
}

/// Microsoft Photo : `MP:RegionInfo` > `Regions` > `rdf:li` (`PersonDisplayName`, Rectangle « x, y, w, h » avec x, y = COIN HAUT-GAUCHE).
fn mp_regions(xml: &str) -> Vec<FaceRegion> {
    let mut regions = Vec::new();
    for prefix in namespace_prefixes(xml, MP_NS) {
        let Some(container) = element_by_name(xml, &format!("{prefix}:RegionInfo")) else { continue; };
        for item in list_items(container) {
            let Some(rectangle) = field_value(item, "Rectangle") else { continue; };
            let values: Vec<f64> = rectangle.split(',').filter_map(|value| value.trim().parse().ok()).collect();
            if values.len() != 4 { continue; }
            if let Some(region) = face_region(field_value(item, "PersonDisplayName"), values[0], values[1], values[2], values[3]) { regions.push(region); }
        }
        if !regions.is_empty() { break; }
    }
    regions
}

/// `ACDSee` : `acdsee-rs:Regions` > `RegionList` > `rdf:li` (Name, Type, `DLYArea`). Repère de `DLYArea` non documenté : lu provisoirement comme le
/// COIN HAUT-GAUCHE (hypothèse la plus probable, à confirmer sur un fichier tagué dans `ACDSee`).
fn acdsee_regions(xml: &str) -> Vec<FaceRegion> {
    let mut regions = Vec::new();
    for prefix in namespace_prefixes(xml, ACDSEE_RS_NS) {
        let Some(container) = element_by_name(xml, &format!("{prefix}:Regions")) else { continue; };
        let Some(list) = element_by_name(container, &format!("{prefix}:RegionList")) else { continue; };
        for item in list_items(list) {
            if !is_face_type(field_value(item, "Type")) { continue; }
            let Some(area) = element_by_local_name(item, "DLYArea") else { continue; };
            let (Some(x), Some(y), Some(w), Some(h)) = (number(area, "x"), number(area, "y"), number(area, "w"), number(area, "h")) else { continue; };
            if let Some(region) = face_region(field_value(item, "Name"), x, y, w, h) { regions.push(region); }
        }
        if !regions.is_empty() { break; }
    }
    regions
}

fn is_face_type(region_type: Option<String>) -> bool {
    region_type.is_none_or(|value| value.trim().is_empty() || value.trim().eq_ignore_ascii_case("face"))
}

/// Coordonnées normalisées : telles quelles en unité `normalized` (ou sans unité), divisées par les dimensions en unité `pixel`.
fn normalized(unit: Option<String>, dimensions: Option<(Option<f64>, Option<f64>)>, x: f64, y: f64, w: f64, h: f64) -> Option<(f64, f64, f64, f64)> {
    match unit.as_deref().map(str::trim) {
        None | Some("" | "normalized") => Some((x, y, w, h)),
        Some("pixel") => match dimensions {
            Some((Some(width), Some(height))) if width > 0.0 && height > 0.0 => Some((x / width, y / height, w / width, h / height)),
            _ => None,
        },
        _ => None,
    }
}

/// Zone validée : valeurs finies, taille positive, ramenée dans l'image ; nom nettoyé (vide = sans nom).
fn face_region(name: Option<String>, x: f64, y: f64, w: f64, h: f64) -> Option<FaceRegion> {
    if ![x, y, w, h].iter().all(|value| value.is_finite()) || w <= 0.0 || h <= 0.0 { return None; }
    let x = x.clamp(0.0, 1.0);
    let y = y.clamp(0.0, 1.0);
    let w = w.min(1.0 - x);
    let h = h.min(1.0 - y);
    if w <= 0.0 || h <= 0.0 { return None; }
    let name = name.map(|value| value.trim().to_string()).filter(|value| !value.is_empty());
    Some(FaceRegion { name, x, y, w, h })
}

/// Préfixes déclarés pour le namespace `uri` (`xmlns:préfixe="uri"`) : chaque logiciel choisit les siens.
pub(crate) fn namespace_prefixes(xml: &str, uri: &str) -> Vec<String> {
    let mut prefixes: Vec<String> = Vec::new();
    let mut from = 0;
    while let Some(relative) = xml[from..].find("xmlns:") {
        let start = from + relative + "xmlns:".len();
        from = start;
        let Some(equal) = xml[start..].find('=') else { break; };
        let prefix = xml[start..start + equal].trim();
        let after = xml[start + equal + 1..].trim_start();
        let Some(quote) = after.chars().next().filter(|c| *c == '"' || *c == '\'') else { continue; };
        let body = &after[1..];
        let Some(end) = body.find(quote) else { break; };
        if &body[..end] == uri && !prefix.is_empty() && !prefixes.iter().any(|known| known == prefix) {
            prefixes.push(prefix.to_string());
        }
    }
    prefixes
}

/// Premier élément de nom qualifié `qualified` (ex. « mwg-rs:Regions »), balise ouvrante comprise (pour ses attributs).
fn element_by_name<'a>(xml: &'a str, qualified: &str) -> Option<&'a str> {
    let open = format!("<{qualified}");
    let mut from = 0;
    while let Some(relative) = xml[from..].find(&open) {
        let start = from + relative;
        let name_end = start + open.len();
        from = name_end;
        match xml.as_bytes().get(name_end) {
            Some(b'>' | b'/') => {}
            Some(byte) if byte.is_ascii_whitespace() => {}
            _ => continue,
        }
        let tag_end = crate::exif::xml_tag_end(xml, start)?;
        if xml.as_bytes()[tag_end - 1] == b'/' { return Some(&xml[start..=tag_end]); }
        let close_start = tag_end + xml[tag_end..].find(&format!("</{qualified}"))?;
        let close_end = close_start + xml[close_start..].find('>')?;
        return Some(&xml[start..=close_end]);
    }
    None
}

/// Position du préfixe d'un nom qualifié `préfixe:local` trouvé en `colon` (deux-points), ou None si ce n'est pas un nom valide
/// (pas de préfixe, déclaration `xmlns:`, nom plus long que `local`).
fn qualified_name_start(scope: &str, colon: usize, local: &str) -> Option<usize> {
    let bytes = scope.as_bytes();
    let mut start = colon;
    while start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'-' || bytes[start - 1] == b'_') { start -= 1; }
    if start == colon || start == 0 || &scope[start..colon] == "xmlns" { return None; }
    match bytes.get(colon + 1 + local.len()) {
        Some(b'>' | b'/' | b'=') => Some(start),
        Some(byte) if byte.is_ascii_whitespace() => Some(start),
        _ => None,
    }
}

/// Premier élément de nom local `local` dans `scope`, quel que soit son préfixe.
fn element_by_local_name<'a>(scope: &'a str, local: &str) -> Option<&'a str> {
    let needle = format!(":{local}");
    let mut from = 0;
    while let Some(relative) = scope[from..].find(&needle) {
        let colon = from + relative;
        from = colon + needle.len();
        let Some(start) = qualified_name_start(scope, colon, local) else { continue; };
        if scope.as_bytes()[start - 1] != b'<' { continue; }
        let qualified = &scope[start..colon + needle.len()];
        return element_by_name(&scope[start - 1..], qualified);
    }
    None
}

/// Valeur d'une propriété simple de nom local `local` dans `scope`, écrite en attribut (`stArea:x="0.5"`, forme d'Exiv2 / digiKam)
/// ou en élément (`<stArea:x>0.5</stArea:x>`, forme d'`ExifTool`). Entités XML décodées.
fn field_value(scope: &str, local: &str) -> Option<String> {
    let needle = format!(":{local}");
    let bytes = scope.as_bytes();
    let mut from = 0;
    while let Some(relative) = scope[from..].find(&needle) {
        let colon = from + relative;
        let name_end = colon + needle.len();
        from = name_end;
        let Some(start) = qualified_name_start(scope, colon, local) else { continue; };
        let before = bytes[start - 1];
        if before == b'<' {
            // Élément : texte jusqu'à la balise fermante (un élément qui contient d'autres balises est une structure, pas une valeur).
            let tag_end = crate::exif::xml_tag_end(scope, start - 1)?;
            if bytes[tag_end - 1] == b'/' { continue; }
            let body = &scope[tag_end + 1..];
            let text_end = body.find('<')?;
            if body[text_end..].starts_with("</") {
                return Some(crate::exif::decode_xml_entities(body[..text_end].trim()));
            }
        } else if before.is_ascii_whitespace() {
            // Attribut : valeur entre guillemets.
            let tail = scope[name_end..].trim_start();
            let Some(value) = tail.strip_prefix('=') else { continue; };
            let value = value.trim_start();
            let Some(quote) = value.chars().next().filter(|c| *c == '"' || *c == '\'') else { continue; };
            let body = &value[1..];
            let end = body.find(quote)?;
            return Some(crate::exif::decode_xml_entities(body[..end].trim()));
        }
    }
    None
}

fn number(scope: &str, local: &str) -> Option<f64> {
    field_value(scope, local).and_then(|value| value.trim().parse::<f64>().ok())
}

/// Éléments `rdf:li` de premier niveau de `scope`, balise ouvrante comprise (ses attributs portent parfois les champs de la zone).
fn list_items(scope: &str) -> Vec<&str> {
    const OPEN: &str = "<rdf:li";
    const CLOSE: &str = "</rdf:li>";
    let bytes = scope.as_bytes();
    let mut items = Vec::new();
    let mut depth = 0usize;
    let mut item_start = 0usize;
    let mut position = 0usize;
    while let Some(relative) = scope[position..].find('<') {
        let start = position + relative;
        let rest = &scope[start..];
        let is_open = rest.starts_with(OPEN)
            && matches!(bytes.get(start + OPEN.len()), Some(b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n'));
        if is_open {
            let Some(tag_end) = crate::exif::xml_tag_end(scope, start) else { break; };
            if depth == 0 { item_start = start; }
            if bytes[tag_end - 1] == b'/' {
                if depth == 0 { items.push(&scope[start..=tag_end]); }
            } else {
                depth += 1;
            }
            position = tag_end + 1;
        } else if rest.starts_with(CLOSE) {
            if depth > 0 {
                depth -= 1;
                if depth == 0 { items.push(&scope[item_start..start + CLOSE.len()]); }
            }
            position = start + CLOSE.len();
        } else {
            position = start + 1;
        }
    }
    items
}

// ---------------------------------------------------------------------------
// Base de données
// ---------------------------------------------------------------------------

/// Crée les tables à l'ouverture de la base (sans toucher aux données existantes). Appelée par `db::init_db`, après `photos` et les mots-clés.
/// Les colonnes des lots suivants (détection, reconnaissance, écriture) sont déjà prévues pour éviter des migrations.
pub fn init_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS persons (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            name_key TEXT NOT NULL UNIQUE,
            keyword_node_id INTEGER,
            cover_face_id INTEGER,
            hidden INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL DEFAULT (strftime('%s', 'now'))
        );
        CREATE TABLE IF NOT EXISTS faces (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            photo_id INTEGER NOT NULL,
            x REAL NOT NULL,
            y REAL NOT NULL,
            w REAL NOT NULL,
            h REAL NOT NULL,
            origin TEXT NOT NULL,
            state TEXT NOT NULL,
            person_id INTEGER,
            suggested_person_id INTEGER,
            score REAL,
            margin REAL,
            det_score REAL,
            sharpness REAL,
            size_px REAL,
            size_pct REAL,
            embedding BLOB,
            model_id TEXT,
            dirty INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_faces_photo ON faces(photo_id);
        CREATE INDEX IF NOT EXISTS idx_faces_person ON faces(person_id);
        -- Scan des visages de chaque photo (face_detect.rs) : détecteur utilisé, date, géométrie vue au scan (pour repérer une photo
        -- modifiée depuis, spec §4.2) ; model_id : modèle de reconnaissance (lot 3).
        CREATE TABLE IF NOT EXISTS photo_face_scans (
            photo_id INTEGER PRIMARY KEY,
            detector_id TEXT NOT NULL,
            model_id TEXT,
            scanned_at INTEGER NOT NULL,
            file_mtime INTEGER NOT NULL DEFAULT 0,
            width INTEGER NOT NULL DEFAULT 0,
            height INTEGER NOT NULL DEFAULT 0,
            orientation INTEGER NOT NULL DEFAULT 1,
            needs_review INTEGER NOT NULL DEFAULT 0
        );",
    )?;
    // 5 YuNet landmarks (eyes, nose, mouth corners), 10 normalised floats in the stored image frame: alignment before SFace (batch 3).
    crate::db::add_column(conn, "faces", "landmarks BLOB")?;
    // Person rejected by the user for this face ("Unknown"): automatic matching will not suggest them again (batch 3).
    crate::db::add_column(conn, "faces", "rejected_person_id INTEGER")?;
    // "Unknown" requested by the user: the face stays unknown and automatic matching stops suggesting anyone until the user names it.
    crate::db::add_column(conn, "faces", "unknown_locked INTEGER NOT NULL DEFAULT 0")?;
    // Écriture dans les fichiers (lot 4) :
    // - face_keywords : mots-clés activés sur une photo par la reconnaissance (et non par l'utilisateur) : seuls ceux-là sont retirés quand le
    //   dernier visage de la personne quitte la photo (spec §6.3). Le nœud de l'arbre n'est jamais supprimé par ces opérations ;
    // - photo_face_writes : photos dont les zones sont à réécrire alors qu'aucun visage n'y est marqué (visage nommé supprimé, données effacées) ;
    // - personnes reliées à un mot-clé qui n'existe plus dans l'arbre : déliées.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS face_keywords (
            photo_id INTEGER NOT NULL,
            keyword_id INTEGER NOT NULL,
            PRIMARY KEY (photo_id, keyword_id)
        );
        CREATE TABLE IF NOT EXISTS photo_face_writes (photo_id INTEGER PRIMARY KEY);
        CREATE INDEX IF NOT EXISTS idx_faces_dirty ON faces(photo_id) WHERE dirty = 1;
        CREATE INDEX IF NOT EXISTS idx_faces_state_model ON faces(state, model_id, unknown_locked);
        CREATE INDEX IF NOT EXISTS idx_faces_suggested_person ON faces(suggested_person_id) WHERE suggested_person_id IS NOT NULL;
        CREATE INDEX IF NOT EXISTS idx_faces_rejected_person ON faces(rejected_person_id) WHERE rejected_person_id IS NOT NULL;
        CREATE INDEX IF NOT EXISTS idx_persons_keyword_node ON persons(keyword_node_id) WHERE keyword_node_id IS NOT NULL;",
    )?;
    // Fusion de personnes (lot 5c, spec §9.5) : la personne absorbée est gardée dans le journal (nom, mot-clé lié, visage représentatif,
    // masquage) avec ses visages, pour pouvoir l'annuler. role : 'person' (visage attribué), 'suggested' (suggestion), 'rejected' (refus).
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS person_merges (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            from_person_id INTEGER NOT NULL,
            to_person_id INTEGER NOT NULL,
            from_name TEXT NOT NULL,
            from_name_key TEXT NOT NULL,
            from_keyword_node_id INTEGER,
            from_cover_face_id INTEGER,
            from_hidden INTEGER NOT NULL DEFAULT 0,
            merged_at INTEGER NOT NULL DEFAULT (strftime('%s', 'now')),
            undone INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS person_merge_faces (
            merge_id INTEGER NOT NULL,
            face_id INTEGER NOT NULL,
            role TEXT NOT NULL,
            PRIMARY KEY (merge_id, face_id, role)
        );",
    )?;
    // Person alias (display only: management view, People view, People section); never written to files, People filter keeps the keyword name.
    crate::db::add_column(conn, "persons", "alias TEXT")?;
    unlink_missing_keywords(conn)
}

/// Personnes reliées à un mot-clé supprimé de l'arbre : déliées (elles gardent leur nom et leurs visages).
pub fn unlink_missing_keywords(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE persons SET keyword_node_id = NULL WHERE keyword_node_id IS NOT NULL AND keyword_node_id NOT IN (SELECT id FROM keyword_nodes)",
        [],
    )?;
    Ok(())
}

/// Personne désignée par un nom lu dans une zone de visage : celle reliée au mot-clé qui porte ce nom (le nom écrit est celui du mot-clé), à défaut
/// la personne de ce nom, créée si besoin.
fn person_for_name(conn: &Connection, name: &str) -> rusqlite::Result<i64> {
    let key = crate::keywords::name_key(name);
    let linked: Vec<i64> = conn
        .prepare_cached("SELECT p.id FROM persons p JOIN keyword_nodes k ON k.id = p.keyword_node_id WHERE k.name_key = ?1")?
        .query_map(params![key], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if let [person_id] = linked[..] { return Ok(person_id); }
    ensure_person(conn, name)
}

/// Identifiant de la personne de ce nom (casse ignorée), créée si elle n'existe pas.
fn ensure_person(conn: &Connection, name: &str) -> rusqlite::Result<i64> {
    let key = crate::keywords::name_key(name);
    conn.prepare_cached("INSERT OR IGNORE INTO persons (name, name_key) VALUES (?1, ?2)")?
        .execute(params![name.trim(), key])?;
    conn.prepare_cached("SELECT id FROM persons WHERE name_key = ?1")?
        .query_row(params![key], |row| row.get(0))
}

/// Liaison automatique d'une personne non liée : au nœud de l'arbre qui porte son nom, s'il est le seul et n'est lié à aucune autre personne.
fn auto_link_person(conn: &Connection, person_id: i64) -> rusqlite::Result<()> {
    let Some((linked, key)) = conn
        .query_row(
            "SELECT keyword_node_id IS NOT NULL, name_key FROM persons WHERE id = ?1",
            params![person_id],
            |row| Ok((row.get::<_, bool>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?
    else { return Ok(()); };
    if linked { return Ok(()); }
    let nodes: Vec<i64> = conn
        .prepare_cached("SELECT id FROM keyword_nodes WHERE name_key = ?1")?
        .query_map(params![key], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let [node_id] = nodes[..] else { return Ok(()); };
    let taken: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM persons WHERE keyword_node_id = ?1)", params![node_id], |row| row.get(0))?;
    if !taken {
        conn.execute("UPDATE persons SET keyword_node_id = ?1 WHERE id = ?2", params![node_id, person_id])?;
    }
    Ok(())
}

/// Returns true when at least one face scan record exists, so callers can skip per-photo geometry checks otherwise.
pub(crate) fn has_face_scans(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(conn.prepare_cached("SELECT 1 FROM photo_face_scans LIMIT 1")?.query_row([], |_| Ok(())).optional()?.is_some())
}

/// Marks a re-read photo's face scan for review if its aspect ratio changed since the scan (pixel rotation, crop).
fn mark_geometry_change(conn: &Connection, photo_id: i64, width: i64, height: i64) -> rusqlite::Result<()> {
    if width <= 0 || height <= 0 { return Ok(()); }
    let Some((scan_width, scan_height)) = conn.prepare_cached("SELECT width, height FROM photo_face_scans WHERE photo_id = ?1")?
        .query_row(params![photo_id], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))).optional()? else { return Ok(()); };
    if scan_width <= 0 || scan_height <= 0 { return Ok(()); }
    let (before, now) = (scan_width as f64 / scan_height as f64, width as f64 / height as f64);
    if ((before - now) / before).abs() > 0.01 {
        conn.prepare_cached("UPDATE photo_face_scans SET needs_review = 1 WHERE photo_id = ?1")?.execute(params![photo_id])?;
    }
    Ok(())
}

/// Persists orientation, geometry change status, and imported face regions for each photo by path.
/// Call after photos and their keywords are stored (auto-linking inspects `keyword_nodes`).
#[cfg(test)]
pub fn store_photo_faces(conn: &Connection, items: &[(String, PhotoFaces)]) -> bool {
    if items.is_empty() { return true; }
    match in_transaction(conn, |conn| store_photo_faces_in(conn, items)) {
        Ok(()) => true,
        Err(error) => { eprintln!("Faces not stored for {} photos: {error}", items.len()); false }
    }
}

/// Checks face scan geometry (when `check_geometry` is true) and reconciles imported face regions for one `photo_id`.
/// Callers must call `finish_touched_persons` once all keywords and faces of the batch are stored.
pub(crate) fn store_photo_faces_by_id(conn: &Connection, photo_id: i64, width: i64, height: i64, faces: &PhotoFaces, check_geometry: bool, touched: &mut HashSet<i64>) -> rusqlite::Result<()> {
    if check_geometry { mark_geometry_change(conn, photo_id, width, height)?; }
    let Some(regions) = &faces.regions else { return Ok(()); };
    struct Existing { id: i64, rect: [f64; 4], state: String, origin: String, person_id: Option<i64>, dirty: bool }
    let existing: Vec<Existing> = {
        let mut statement = conn.prepare_cached("SELECT id, x, y, w, h, state, origin, person_id, dirty FROM faces WHERE photo_id = ?1")?;
        let rows = statement.query_map(params![photo_id], |row| Ok(Existing {
            id: row.get(0)?, rect: [row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?],
            state: row.get(5)?, origin: row.get(6)?, person_id: row.get(7)?, dirty: row.get(8)?,
        }))?.collect::<rusqlite::Result<_>>()?;
        rows
    };
    let mut matched: Vec<i64> = Vec::new();
    for region in regions {
        let rect = [region.x, region.y, region.w, region.h];
        let person_id = match region.name.as_deref() { Some(name) => Some(person_for_name(conn, name)?), None => None };
        if let Some(id) = person_id { touched.insert(id); }
        let best = existing.iter().filter(|c| !matched.contains(&c.id))
            .map(|c| (c, crate::face_detect::iou(&c.rect, &rect))).filter(|(_, overlap)| *overlap >= 0.5)
            .max_by(|a, b| a.1.total_cmp(&b.1));
        match best {
            // Pending user edit: do not overwrite it with the stale file region.
            Some((c, _)) if c.dirty => matched.push(c.id),
            Some((c, _)) if c.origin == "imported" => {
                matched.push(c.id);
                conn.prepare_cached("UPDATE faces SET x = ?1, y = ?2, w = ?3, h = ?4 WHERE id = ?5")?.execute(params![rect[0], rect[1], rect[2], rect[3], c.id])?;
                if matches!(c.state.as_str(), "ignored" | "not_face") { continue; }
                if person_id.is_some() {
                    conn.prepare_cached("UPDATE faces SET person_id = ?1, state = 'confirmed', suggested_person_id = NULL WHERE id = ?2")?.execute(params![person_id, c.id])?;
                } else if c.state == "confirmed" {
                    conn.prepare_cached("UPDATE faces SET person_id = NULL, state = 'unknown' WHERE id = ?1")?.execute(params![c.id])?;
                }
            }
            Some((c, _)) => {
                // Detected or drawn face: keep as is unless another tool renamed it.
                matched.push(c.id);
                if !matches!(c.state.as_str(), "ignored" | "not_face") && person_id.is_some() && c.person_id != person_id {
                    conn.prepare_cached("UPDATE faces SET person_id = ?1, state = 'confirmed', suggested_person_id = NULL WHERE id = ?2")?.execute(params![person_id, c.id])?;
                }
            }
            None => {
                let state = if person_id.is_some() { "confirmed" } else { "unknown" };
                conn.prepare_cached("INSERT INTO faces (photo_id, x, y, w, h, origin, state, person_id) VALUES (?1, ?2, ?3, ?4, ?5, 'imported', ?6, ?7)")?
                    .execute(params![photo_id, rect[0], rect[1], rect[2], rect[3], state, person_id])?;
            }
        }
    }
    // Remove imported regions no longer present in the file (keep detected faces and pending dirty edits).
    for c in existing.iter().filter(|c| c.origin == "imported" && !c.dirty && !matched.contains(&c.id)) {
        conn.prepare_cached("DELETE FROM faces WHERE id = ?1")?.execute(params![c.id])?;
    }
    Ok(())
}

/// Runs automatic person-to-keyword linking for all persons touched during a batch.
pub(crate) fn finish_touched_persons(conn: &Connection, touched: HashSet<i64>) -> rusqlite::Result<()> {
    for person_id in touched { auto_link_person(conn, person_id)?; }
    Ok(())
}

/// Body of `store_photo_faces`, inside the caller's transaction: any database error aborts the whole batch.
pub(crate) fn store_photo_faces_in(conn: &Connection, items: &[(String, PhotoFaces)]) -> rusqlite::Result<()> {
    let check_geometry = has_face_scans(conn)?;
    let mut touched = HashSet::new();
    for (path, faces) in items {
        let Some((photo_id, width, height)) = conn.prepare_cached("SELECT id, width, height FROM photos WHERE path = ?1")?
            .query_row(params![path], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0), r.get::<_, Option<i64>>(2)?.unwrap_or(0))))
            .optional()? else { continue; };
        conn.prepare_cached("UPDATE photos SET orientation = ?1, view_fix = ?2 WHERE id = ?3")?.execute(params![faces.orientation, faces.view_fix, photo_id])?;
        store_photo_faces_by_id(conn, photo_id, width, height, faces, check_geometry, &mut touched)?;
    }
    finish_touched_persons(conn, touched)
}

// ---------------------------------------------------------------------------
// Commandes de l'interface
// ---------------------------------------------------------------------------

/// Visage représentatif d'une personne : de quoi découper sa vignette dans la miniature de la photo (orientation à appliquer à la zone).
#[derive(Serialize)]
pub struct FaceCover {
    pub face_id: i64,
    pub photo_id: i64,
    pub path: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub orientation: u32,
}

#[derive(Serialize)]
pub struct PersonInfo {
    pub id: i64,
    /// Nom affiché : celui du nœud lié, à défaut celui lu dans les fichiers.
    pub name: String,
    pub keyword_id: Option<i64>,
    pub photo_count: i64,
    pub cover: Option<FaceCover>,
    /// Personne masquée : ni attribuée, ni proposée ; absente des listes sauf si l'utilisateur affiche les personnes masquées.
    pub hidden: bool,
    /// Alias affiché à la place du nom (vues Visages et Personnes, section Personnes), jamais écrit dans les fichiers.
    pub alias: Option<String>,
}

/// Toutes les personnes, avec leur nombre de photos au catalogue (0 pour une personne en attente d'attribution) et leur visage représentatif
/// (choisi par l'utilisateur, à défaut la plus grande zone).
#[tauri::command(async)]
pub fn get_persons(state: State<'_, AppState>) -> Result<Vec<PersonInfo>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    // person_id -> (photos distinctes, meilleur visage (choisi ?, aire, couverture))
    let mut photos_by_person: HashMap<i64, HashSet<i64>> = HashMap::new();
    let mut covers: HashMap<i64, (bool, f64, FaceCover)> = HashMap::new();
    {
        let mut statement = conn
            .prepare(&format!(
                // Photos and people hidden by the active privacy sets are left out (privacy.rs).
                "SELECT f.person_id, f.photo_id, p.path, f.x, f.y, f.w, f.h, p.orientation, f.id = pr.cover_face_id, f.id
                 FROM faces f JOIN photos p ON p.id = f.photo_id JOIN persons pr ON pr.id = f.person_id
                 WHERE {} AND {}",
                crate::privacy::visible_condition("p."),
                crate::privacy::visible_person_condition("f.person_id")
            ))
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    FaceCover {
                        face_id: row.get(9)?,
                        photo_id: row.get(1)?,
                        path: row.get(2)?,
                        x: row.get(3)?,
                        y: row.get(4)?,
                        w: row.get(5)?,
                        h: row.get(6)?,
                        orientation: row.get::<_, Option<u32>>(7)?.unwrap_or(1),
                    },
                    row.get::<_, Option<bool>>(8)?.unwrap_or(false),
                ))
            })
            .map_err(|error| error.to_string())?;
        for (person_id, cover, chosen) in crate::keywords::collect_rows(rows)? {
            photos_by_person.entry(person_id).or_default().insert(cover.photo_id);
            let area = cover.w * cover.h;
            let better = match covers.get(&person_id) {
                None => true,
                Some((best_chosen, best_area, _)) => (chosen && !best_chosen) || (chosen == *best_chosen && area > *best_area),
            };
            if better { covers.insert(person_id, (chosen, area, cover)); }
        }
    }
    let mut statement = conn
        .prepare("SELECT pr.id, COALESCE(k.name, pr.name), pr.keyword_node_id, pr.hidden, pr.alias FROM persons pr LEFT JOIN keyword_nodes k ON k.id = pr.keyword_node_id")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<i64>>(2)?, row.get::<_, bool>(3)?, row.get::<_, Option<String>>(4)?)))
        .map_err(|error| error.to_string())?;
    let persons: Vec<PersonInfo> = crate::keywords::collect_rows(rows)?
        .into_iter()
        .map(|(id, name, keyword_id, hidden, alias)| {
            let photo_count = photos_by_person.get(&id).map_or(0, |photos| photos.len() as i64);
            PersonInfo { id, name, keyword_id, photo_count, cover: covers.remove(&id).map(|(_, _, cover)| cover), hidden, alias }
        })
        .collect();
    // People whose linked keyword is hidden by the active privacy sets leave the People view, even when they have no photo left to count.
    let mut hidden: HashSet<i64> = HashSet::new();
    if let Some(sql) = crate::privacy::hidden_persons_sql() {
        let mut statement = conn.prepare(&sql).map_err(|error| error.to_string())?;
        let rows = statement.query_map([], |row| row.get::<_, i64>(0)).map_err(|error| error.to_string())?;
        for row in rows { hidden.insert(row.map_err(|error| error.to_string())?); }
    }
    let persons: Vec<PersonInfo> = persons.into_iter().filter(|person| !hidden.contains(&person.id)).collect();
    Ok(persons)
}

/// Paires (photo, personne) de tout le catalogue : sert au filtre « Personnes » de la grille.
#[tauri::command(async)]
pub fn get_face_index(state: State<'_, AppState>) -> Result<Vec<(i64, i64)>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let mut statement = conn
        .prepare(&format!(
            "SELECT DISTINCT photo_id, person_id FROM faces WHERE person_id IS NOT NULL AND photo_id IN (SELECT id FROM photos WHERE {}) AND {}",
            crate::privacy::visible_condition(""),
            crate::privacy::visible_person_condition("person_id")
        ))
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))
        .map_err(|error| error.to_string())?;
    crate::keywords::collect_rows(rows)
}

/// Number of faces per photo (every photo of the catalogue that has at least one; a photo absent from the list has none): feeds the face-count
/// filter of the Photos view. Counts the faces of the database whatever their state (confirmed, auto, suggested, unknown, ignored) and whether or
/// not they are written in the file (pending faces included). `filtered` (rejected by the detection thresholds) and `not_face` (false detection)
/// are not faces and are left out.
#[tauri::command(async)]
pub fn get_face_counts(state: State<'_, AppState>) -> Result<Vec<(i64, i64)>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let mut statement = conn
        .prepare(&format!(
            "SELECT photo_id, COUNT(*) FROM faces WHERE state NOT IN ('filtered', 'not_face') AND photo_id IN (SELECT id FROM photos WHERE {}) GROUP BY photo_id",
            crate::privacy::visible_condition("")
        ))
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))
        .map_err(|error| error.to_string())?;
    crate::keywords::collect_rows(rows)
}

#[derive(Serialize)]
pub struct FaceInfo {
    pub id: i64,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub person_id: Option<i64>,
    pub name: Option<String>,
    pub state: String,
}

#[derive(Serialize)]
pub struct PhotoFacesInfo {
    /// Orientation EXIF de la photo (1 à 8), à appliquer aux zones pour les afficher sur l'image orientée.
    pub orientation: u32,
    pub faces: Vec<FaceInfo>,
}

/// Visages d'une photo (repère de l'image stockée) et son orientation EXIF. Les visages « filtrés » ne sont jamais renvoyés ; les « ignorés » et
/// les « pas un visage » seulement sur demande (`include_ignored`, `include_not_face` : zones affichées aussi sur la photo, voir faces-panel.js).
#[tauri::command(async)]
pub fn get_photo_faces(state: State<'_, AppState>, photo_id: i64, include_ignored: Option<bool>, include_not_face: Option<bool>) -> Result<PhotoFacesInfo, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let orientation = conn
        .query_row("SELECT orientation FROM photos WHERE id = ?1", params![photo_id], |row| row.get::<_, Option<u32>>(0))
        .optional()
        .map_err(|error| error.to_string())?
        .flatten()
        .unwrap_or(1);
    // États écartés de la liste (valeurs fixes : pas d'entrée utilisateur dans la requête).
    let mut hidden_states = vec!["'filtered'"];
    if !include_ignored.unwrap_or(false) {
        hidden_states.push("'ignored'");
    }
    if !include_not_face.unwrap_or(false) {
        hidden_states.push("'not_face'");
    }
    let query = format!(
        "SELECT f.id, f.x, f.y, f.w, f.h, f.person_id, COALESCE(k.name, pr.name, ks.name, ps.name), f.state
         FROM faces f LEFT JOIN persons pr ON pr.id = f.person_id LEFT JOIN keyword_nodes k ON k.id = pr.keyword_node_id
         LEFT JOIN persons ps ON ps.id = f.suggested_person_id LEFT JOIN keyword_nodes ks ON ks.id = ps.keyword_node_id
         WHERE f.photo_id = ?1 AND f.state NOT IN ({}) ORDER BY f.x",
        hidden_states.join(", ")
    );
    let mut statement = conn.prepare(&query).map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![photo_id], |row| {
            Ok(FaceInfo {
                id: row.get(0)?,
                x: row.get(1)?,
                y: row.get(2)?,
                w: row.get(3)?,
                h: row.get(4)?,
                person_id: row.get(5)?,
                name: row.get(6)?,
                state: row.get(7)?,
            })
        })
        .map_err(|error| error.to_string())?;
    let faces = crate::keywords::collect_rows(rows)?;
    Ok(PhotoFacesInfo { orientation, faces })
}

/// Relie une personne à un nœud de l'arbre des mots-clés (None : la délie). Un nœud ne peut être lié qu'à une seule personne
/// (erreur `keyword_taken`). Lot 1 : la base seule change, les fichiers ne sont pas réécrits.
#[tauri::command(async)]
pub fn link_person_keyword(state: State<'_, AppState>, person_id: i64, keyword_id: Option<i64>) -> Result<(), String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    if let Some(node_id) = keyword_id {
        let exists: bool = conn
            .query_row("SELECT EXISTS(SELECT 1 FROM keyword_nodes WHERE id = ?1)", params![node_id], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        if !exists { return Err("unknown_keyword".to_string()); }
        let taken: bool = conn
            .query_row("SELECT EXISTS(SELECT 1 FROM persons WHERE keyword_node_id = ?1 AND id <> ?2)", params![node_id, person_id], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        if taken { return Err("keyword_taken".to_string()); }
    }
    conn.execute("UPDATE persons SET keyword_node_id = ?1 WHERE id = ?2", params![keyword_id, person_id])
        .map_err(|error| error.to_string())?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Vue Visages (lot 3) : liste des visages, statut de scan, révision
// ---------------------------------------------------------------------------

/// Visage de la vue Visages : de quoi découper sa vignette (chemin de la photo, orientation), son état et son nom (personne attribuée,
/// à défaut personne suggérée).
#[derive(Serialize)]
pub struct FaceItem {
    pub id: i64,
    pub photo_id: i64,
    pub path: String,
    pub orientation: u32,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub state: String,
    pub origin: String,
    pub person_id: Option<i64>,
    pub suggested_person_id: Option<i64>,
    pub name: Option<String>,
    pub score: Option<f64>,
    /// Alias de la personne attribuée (à défaut suggérée), affiché à la place du nom.
    pub alias: Option<String>,
    /// Modification à écrire dans le fichier (bouton « Visages en attente »).
    pub dirty: bool,
    pub photo_width: i64,
    pub photo_height: i64,
}

/// Visages des photos `photo_ids` (celles affichées dans la vue Photos). Les photos « à revérifier » sont écartées jusqu'à leur rescan (§4.2).
#[tauri::command(async)]
pub fn get_faces_for_photos(state: State<'_, AppState>, photo_ids: Vec<i64>) -> Result<Vec<FaceItem>, String> {
    if photo_ids.is_empty() { return Ok(Vec::new()); }
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let ids_json = serde_json::to_string(&photo_ids).map_err(|error| error.to_string())?;
    let mut statement = conn
        .prepare(
            "SELECT f.id, f.photo_id, p.path, p.orientation, f.x, f.y, f.w, f.h, f.state, f.origin, f.person_id, f.suggested_person_id,
                    COALESCE(k.name, pr.name, ks.name, ps.name), f.score,
                    CASE WHEN f.person_id IS NOT NULL THEN pr.alias ELSE ps.alias END, f.dirty,
                    COALESCE(p.width, 0), COALESCE(p.height, 0)
             FROM faces f JOIN photos p ON p.id = f.photo_id
             LEFT JOIN persons pr ON pr.id = f.person_id LEFT JOIN keyword_nodes k ON k.id = pr.keyword_node_id
             LEFT JOIN persons ps ON ps.id = f.suggested_person_id LEFT JOIN keyword_nodes ks ON ks.id = ps.keyword_node_id
             WHERE f.photo_id IN (SELECT value FROM json_each(?1))
               AND NOT EXISTS (SELECT 1 FROM photo_face_scans s WHERE s.photo_id = f.photo_id AND s.needs_review = 1)
             ORDER BY f.photo_id, f.x",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![ids_json], |row| {
            Ok(FaceItem {
                id: row.get(0)?,
                photo_id: row.get(1)?,
                path: row.get(2)?,
                orientation: row.get::<_, Option<u32>>(3)?.unwrap_or(1),
                x: row.get(4)?,
                y: row.get(5)?,
                w: row.get(6)?,
                h: row.get(7)?,
                state: row.get(8)?,
                origin: row.get(9)?,
                person_id: row.get(10)?,
                suggested_person_id: row.get(11)?,
                name: row.get(12)?,
                score: row.get(13)?,
                alias: row.get(14)?,
                dirty: row.get(15)?,
                photo_width: row.get(16)?,
                photo_height: row.get(17)?,
            })
        })
        .map_err(|error| error.to_string())?;
    crate::keywords::collect_rows(rows)
}

/// Statut de scan des photos (filtre de la vue Photos) : (photo, à revérifier ?) pour les photos scannées avec le modèle actuel ou à revérifier.
/// Une photo absente de la liste n'est pas scannée.
#[tauri::command(async)]
pub fn get_face_scan_index(state: State<'_, AppState>) -> Result<Vec<(i64, bool)>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let mut statement = conn
        .prepare("SELECT photo_id, needs_review FROM photo_face_scans WHERE needs_review = 1 OR (detector_id = ?1 AND model_id = ?2)")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![crate::face_detect::DETECTOR_ID, crate::face_recognize::MODEL_ID], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?)))
        .map_err(|error| error.to_string())?;
    crate::keywords::collect_rows(rows)
}

/// Exécute `body` dans une transaction : validée si `body` réussit, annulée sinon (y compris en cas de panique). Une erreur de validation est
/// renvoyée : jamais de succès annoncé pour une modification non enregistrée, jamais de transaction laissée ouverte sur la connexion du pool.
pub(crate) fn in_transaction<T, E: ToString>(conn: &Connection, body: impl FnOnce(&Connection) -> Result<T, E>) -> Result<T, String> {
    let tx = conn.unchecked_transaction().map_err(|error| error.to_string())?;
    let value = body(&tx).map_err(|error| error.to_string())?;
    tx.commit().map_err(|error| error.to_string())?;
    Ok(value)
}

fn ids_json(ids: &[i64]) -> Result<String, String> {
    serde_json::to_string(ids).map_err(|error| error.to_string())
}

/// Valider : les visages attribués automatiquement ou suggérés deviennent « confirmés » pour leur personne. Renvoie le nombre de visages validés.
#[tauri::command(async)]
pub fn confirm_faces(state: State<'_, AppState>, face_ids: Vec<i64>) -> Result<usize, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    conn.execute(
        "UPDATE faces SET state = 'confirmed', person_id = COALESCE(person_id, suggested_person_id), suggested_person_id = NULL,
                rejected_person_id = NULL, unknown_locked = 0, dirty = 1
         WHERE id IN (SELECT value FROM json_each(?1)) AND state IN ('auto', 'suggested', 'confirmed')
           AND COALESCE(person_id, suggested_person_id) IS NOT NULL",
        params![ids_json(&face_ids)?],
    )
    .map_err(|error| error.to_string())
}

/// Caractères refusés dans un nom de personne (mêmes règles que les mots-clés : séparateurs de niveaux et de liste).
fn valid_person_name(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty() && !name.contains(['/', '|', ','])).then(|| name.to_string())
}

/// Personne désignée pour « Nommer » : une personne existante (`person_id`), la personne d'un mot-clé de l'arbre (`keyword_id` : créée et reliée
/// au mot-clé si besoin), ou un nom (`name` : personne existante de ce nom, sinon nouvelle personne reliée à un nouveau mot-clé sous la racine
/// `root`, chemin « A/B » ; racine vide : mot-clé de premier niveau). Erreurs : `invalid_name`, `unknown_person`, `unknown_keyword`,
/// `person_name_taken` (une autre personne porte déjà ce nom), `keyword_taken` (mot-clé déjà relié à une autre personne).
fn resolve_person(conn: &Connection, person_id: Option<i64>, keyword_id: Option<i64>, name: Option<&str>, root: &str) -> Result<i64, String> {
    if let Some(id) = person_id {
        let exists: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM persons WHERE id = ?1)", params![id], |row| row.get(0)).map_err(|error| error.to_string())?;
        return if exists { Ok(id) } else { Err("unknown_person".to_string()) };
    }
    let link_or_create = |node_id: i64, name: &str| -> Result<i64, String> {
        let linked = conn.query_row("SELECT id FROM persons WHERE keyword_node_id = ?1", params![node_id], |row| row.get::<_, i64>(0)).optional().map_err(|error| error.to_string())?;
        if let Some(id) = linked { return Ok(id); }
        let key = crate::keywords::name_key(name);
        let same_name = conn
            .query_row("SELECT id, keyword_node_id FROM persons WHERE name_key = ?1", params![key], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)))
            .optional()
            .map_err(|error| error.to_string())?;
        match same_name {
            Some((id, None)) => {
                conn.execute("UPDATE persons SET keyword_node_id = ?1 WHERE id = ?2", params![node_id, id]).map_err(|error| error.to_string())?;
                Ok(id)
            }
            Some(_) => Err("person_name_taken".to_string()),
            None => {
                conn.execute("INSERT INTO persons (name, name_key, keyword_node_id) VALUES (?1, ?2, ?3)", params![name.trim(), key, node_id])
                    .map_err(|error| error.to_string())?;
                Ok(conn.last_insert_rowid())
            }
        }
    };
    if let Some(node_id) = keyword_id {
        let node_name: String = conn
            .query_row("SELECT name FROM keyword_nodes WHERE id = ?1", params![node_id], |row| row.get(0))
            .map_err(|_| "unknown_keyword".to_string())?;
        return link_or_create(node_id, &node_name);
    }
    let name = name.and_then(valid_person_name).ok_or_else(|| "invalid_name".to_string())?;
    let existing = conn
        .query_row("SELECT id FROM persons WHERE name_key = ?1", params![crate::keywords::name_key(&name)], |row| row.get::<_, i64>(0))
        .optional()
        .map_err(|error| error.to_string())?;
    if let Some(id) = existing { return Ok(id); }
    let mut parent_id = 0i64;
    for segment in root.split('/').map(str::trim).filter(|segment| !segment.is_empty()) {
        parent_id = crate::keywords::ensure_node(conn, parent_id, segment).map_err(|error| error.to_string())?;
    }
    let node_id = crate::keywords::ensure_node(conn, parent_id, &name).map_err(|error| error.to_string())?;
    let taken: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM persons WHERE keyword_node_id = ?1)", params![node_id], |row| row.get(0))
        .map_err(|error| error.to_string())?;
    if taken { return Err("keyword_taken".to_string()); }
    link_or_create(node_id, &name)
}

/// Nommer : les visages deviennent « confirmés » pour la personne désignée (voir `resolve_person`). Renvoie l'identifiant de la personne.
/// Lot 3 : la base seule change (visages marqués à réécrire) ; l'écriture dans les fichiers et l'activation du mot-clé viendront au lot 4.
#[tauri::command(async)]
pub fn assign_faces(
    state: State<'_, AppState>,
    face_ids: Vec<i64>,
    person_id: Option<i64>,
    keyword_id: Option<i64>,
    name: Option<String>,
    root: Option<String>,
) -> Result<i64, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    in_transaction(&conn, |conn| {
        let person = resolve_person(conn, person_id, keyword_id, name.as_deref(), root.as_deref().unwrap_or(""))?;
        conn.execute(
            "UPDATE faces SET person_id = ?1, state = 'confirmed', suggested_person_id = NULL, rejected_person_id = NULL, unknown_locked = 0, dirty = 1
             WHERE id IN (SELECT value FROM json_each(?2))",
            params![person, ids_json(&face_ids)?],
        )
        .map_err(|error| error.to_string())?;
        Ok::<i64, String>(person)
    })
}

/// Inconnu : la personne attribuée ou suggérée est retirée ; le visage reste inconnu (`unknown_locked`) : l'attribution ne le propose plus à
/// personne, tant que l'utilisateur ne l'a pas nommé. Un visage « filtré » (sous les seuils de détection) peut aussi être promu « inconnu »
/// depuis la vue Visages. Renvoie le nombre de visages passés à « inconnu ».
fn set_faces_unknown_in(conn: &Connection, face_ids: &[i64]) -> Result<usize, String> {
    conn.execute(
        "UPDATE faces SET rejected_person_id = COALESCE(person_id, suggested_person_id, rejected_person_id), person_id = NULL,
                suggested_person_id = NULL, state = 'unknown', unknown_locked = 1, dirty = CASE WHEN person_id IS NOT NULL AND state = 'confirmed' THEN 1 ELSE dirty END
         WHERE id IN (SELECT value FROM json_each(?1))",
        params![ids_json(face_ids)?],
    )
    .map_err(|error| error.to_string())
}

#[tauri::command(async)]
pub fn set_faces_unknown(state: State<'_, AppState>, face_ids: Vec<i64>) -> Result<usize, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    set_faces_unknown_in(&conn, &face_ids)
}

/// Ignorer : visage écarté volontairement (inconnu dans la foule, faux visage) ; il n'est plus attribué ni proposé.
#[tauri::command(async)]
pub fn ignore_faces(state: State<'_, AppState>, face_ids: Vec<i64>) -> Result<usize, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    conn.execute(
        "UPDATE faces SET state = 'ignored', person_id = NULL, suggested_person_id = NULL,
                dirty = CASE WHEN person_id IS NOT NULL AND state = 'confirmed' THEN 1 ELSE dirty END
         WHERE id IN (SELECT value FROM json_each(?1))",
        params![ids_json(&face_ids)?],
    )
    .map_err(|error| error.to_string())
}

/// Ne plus ignorer : le visage redevient « inconnu » (la prochaine attribution peut le reconnaître).
#[tauri::command(async)]
pub fn unignore_faces(state: State<'_, AppState>, face_ids: Vec<i64>) -> Result<usize, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    conn.execute(
        "UPDATE faces SET state = 'unknown' WHERE id IN (SELECT value FROM json_each(?1)) AND state = 'ignored'",
        params![ids_json(&face_ids)?],
    )
    .map_err(|error| error.to_string())
}

/// N'est pas un visage : fausse détection. Comme « ignoré », le visage n'est ni attribué, ni proposé, ni écrit dans les fichiers (une zone déjà
/// écrite pour une personne est retirée à la prochaine écriture) ; un rescan le retrouve à sa place et lui garde cet état.
#[tauri::command(async)]
pub fn mark_faces_not_a_face(state: State<'_, AppState>, face_ids: Vec<i64>) -> Result<usize, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    conn.execute(
        "UPDATE faces SET state = 'not_face', person_id = NULL, suggested_person_id = NULL,
                dirty = CASE WHEN person_id IS NOT NULL AND state = 'confirmed' THEN 1 ELSE dirty END
         WHERE id IN (SELECT value FROM json_each(?1))",
        params![ids_json(&face_ids)?],
    )
    .map_err(|error| error.to_string())
}

/// Annule « N'est pas un visage » : le visage redevient « inconnu » (la prochaine attribution peut le reconnaître).
#[tauri::command(async)]
pub fn unmark_faces_not_a_face(state: State<'_, AppState>, face_ids: Vec<i64>) -> Result<usize, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    conn.execute(
        "UPDATE faces SET state = 'unknown' WHERE id IN (SELECT value FROM json_each(?1)) AND state = 'not_face'",
        params![ids_json(&face_ids)?],
    )
    .map_err(|error| error.to_string())
}

/// Review state of one face, as captured before an action so that the action can be undone (Ctrl+Z in the Faces view).
#[derive(Serialize, serde::Deserialize)]
pub struct FaceSnapshot {
    pub id: i64,
    pub state: String,
    pub person_id: Option<i64>,
    pub suggested_person_id: Option<i64>,
    pub rejected_person_id: Option<i64>,
    pub unknown_locked: bool,
    pub dirty: bool,
}

/// Captures the review state of `face_ids` (see `restore_faces`).
#[tauri::command(async)]
pub fn snapshot_faces(state: State<'_, AppState>, face_ids: Vec<i64>) -> Result<Vec<FaceSnapshot>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let mut statement = conn
        .prepare(
            "SELECT id, state, person_id, suggested_person_id, rejected_person_id, unknown_locked, dirty
             FROM faces WHERE id IN (SELECT value FROM json_each(?1))",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![ids_json(&face_ids)?], |row| {
            Ok(FaceSnapshot {
                id: row.get(0)?,
                state: row.get(1)?,
                person_id: row.get(2)?,
                suggested_person_id: row.get(3)?,
                rejected_person_id: row.get(4)?,
                unknown_locked: row.get(5)?,
                dirty: row.get(6)?,
            })
        })
        .map_err(|error| error.to_string())?;
    crate::keywords::collect_rows(rows)
}

fn person_exists(conn: &Connection, person_id: Option<i64>) -> rusqlite::Result<Option<i64>> {
    match person_id {
        Some(id) => conn.query_row("SELECT id FROM persons WHERE id = ?1", params![id], |row| row.get::<_, i64>(0)).optional(),
        None => Ok(None),
    }
}

/// Puts faces back in the state captured by `snapshot_faces`. A person deleted since then is dropped (a confirmed face whose person was
/// deleted falls back to `unknown`). `dirty` returns to its captured value while the action is still unwritten; once the files were written,
/// a face whose written content differs from the restored one (confirmed person) is marked to be rewritten. Returns the number of faces restored.
pub(crate) fn restore_faces_in(conn: &Connection, snapshots: &[FaceSnapshot]) -> Result<usize, String> {
    // What a file holds for a face: the person of a confirmed face, nothing otherwise.
    let written = |state: &str, person: Option<i64>| if state == "confirmed" { person } else { None };
    in_transaction(conn, |conn| -> rusqlite::Result<usize> {
        let mut restored = 0;
        for snapshot in snapshots {
            let current = conn
                .query_row("SELECT state, person_id, dirty FROM faces WHERE id = ?1", params![snapshot.id], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?, row.get::<_, bool>(2)?))
                })
                .optional()?;
            let Some((current_state, current_person, current_dirty)) = current else { continue };
            let valid_person = person_exists(conn, snapshot.person_id)?;
            let valid_suggested = person_exists(conn, snapshot.suggested_person_id)?;
            let valid_rejected = person_exists(conn, snapshot.rejected_person_id)?;
            let (effective_state, effective_person) = if snapshot.state == "confirmed" && valid_person.is_none() {
                ("unknown", None)
            } else {
                (snapshot.state.as_str(), valid_person)
            };
            let dirty = if current_dirty || written(&current_state, current_person) == written(effective_state, effective_person) {
                snapshot.dirty
            } else {
                true
            };
            restored += conn.execute(
                "UPDATE faces SET state = ?2, person_id = ?3, suggested_person_id = ?4,
                        rejected_person_id = ?5, unknown_locked = ?6, dirty = ?7 WHERE id = ?1",
                params![snapshot.id, effective_state, effective_person, valid_suggested, valid_rejected, snapshot.unknown_locked, dirty],
            )?;
        }
        Ok(restored)
    })
}

#[tauri::command(async)]
pub fn restore_faces(state: State<'_, AppState>, snapshots: Vec<FaceSnapshot>) -> Result<usize, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    restore_faces_in(&conn, &snapshots)
}

/// Full row of a deleted face, captured before `delete_faces` so an undo can re-insert it with its original id, embeddings and write state.
#[derive(Serialize, serde::Deserialize)]
pub struct DeletedFaceSnapshot {
    pub id: i64,
    pub photo_id: i64,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub origin: String,
    pub state: String,
    pub person_id: Option<i64>,
    pub suggested_person_id: Option<i64>,
    pub rejected_person_id: Option<i64>,
    pub unknown_locked: bool,
    pub score: Option<f64>,
    pub margin: Option<f64>,
    pub det_score: Option<f64>,
    pub sharpness: Option<f64>,
    pub size_px: Option<f64>,
    pub size_pct: Option<f64>,
    pub embedding: Option<Vec<u8>>,
    pub model_id: Option<String>,
    pub landmarks: Option<Vec<u8>>,
    pub dirty: bool,
    pub was_cover_of: Option<i64>,
    pub had_photo_write: bool,
}

pub(crate) fn snapshot_full_faces_in(conn: &Connection, face_ids: &[i64]) -> Result<Vec<DeletedFaceSnapshot>, String> {
    let mut statement = conn
        .prepare(
            "SELECT f.id, f.photo_id, f.x, f.y, f.w, f.h, f.origin, f.state, f.person_id, f.suggested_person_id,
                    f.rejected_person_id, f.unknown_locked, f.score, f.margin, f.det_score, f.sharpness,
                    f.size_px, f.size_pct, f.embedding, f.model_id, f.landmarks, f.dirty,
                    (SELECT pc.id FROM persons pc WHERE pc.cover_face_id = f.id LIMIT 1),
                    EXISTS(SELECT 1 FROM photo_face_writes w WHERE w.photo_id = f.photo_id)
             FROM faces f WHERE f.id IN (SELECT value FROM json_each(?1))",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![ids_json(face_ids)?], |row| {
            Ok(DeletedFaceSnapshot {
                id: row.get(0)?,
                photo_id: row.get(1)?,
                x: row.get(2)?,
                y: row.get(3)?,
                w: row.get(4)?,
                h: row.get(5)?,
                origin: row.get(6)?,
                state: row.get(7)?,
                person_id: row.get(8)?,
                suggested_person_id: row.get(9)?,
                rejected_person_id: row.get(10)?,
                unknown_locked: row.get(11)?,
                score: row.get(12)?,
                margin: row.get(13)?,
                det_score: row.get(14)?,
                sharpness: row.get(15)?,
                size_px: row.get(16)?,
                size_pct: row.get(17)?,
                embedding: row.get(18)?,
                model_id: row.get(19)?,
                landmarks: row.get(20)?,
                dirty: row.get(21)?,
                was_cover_of: row.get(22)?,
                had_photo_write: row.get(23)?,
            })
        })
        .map_err(|error| error.to_string())?;
    crate::keywords::collect_rows(rows)
}

/// Captures full face rows before `delete_faces` (see `restore_deleted_faces`).
#[tauri::command(async)]
pub fn snapshot_full_faces(state: State<'_, AppState>, face_ids: Vec<i64>) -> Result<Vec<DeletedFaceSnapshot>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    snapshot_full_faces_in(&conn, &face_ids)
}

/// Re-inserts faces captured by `snapshot_full_faces`, keeping their original id and recomputing pending write flags (`dirty` / `photo_face_writes`).
pub(crate) fn restore_deleted_faces_in(conn: &Connection, snapshots: &[DeletedFaceSnapshot]) -> Result<usize, String> {
    in_transaction(conn, |conn| -> rusqlite::Result<usize> {
        let mut restored = 0;
        for snapshot in snapshots {
            let photo_exists: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM photos WHERE id = ?1)", params![snapshot.photo_id], |row| row.get(0))?;
            if !photo_exists { continue; }
            let face_exists: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM faces WHERE id = ?1)", params![snapshot.id], |row| row.get(0))?;
            if face_exists { continue; }
            let valid_person = person_exists(conn, snapshot.person_id)?;
            let valid_suggested = person_exists(conn, snapshot.suggested_person_id)?;
            let valid_rejected = person_exists(conn, snapshot.rejected_person_id)?;
            let (effective_state, effective_person) = if snapshot.state == "confirmed" && valid_person.is_none() {
                ("unknown", None)
            } else {
                (snapshot.state.as_str(), valid_person)
            };
            let dirty = if effective_state == "confirmed" && effective_person.is_some() {
                let pending_write: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM photo_face_writes WHERE photo_id = ?1)", params![snapshot.photo_id], |row| row.get(0))?;
                if pending_write {
                    // Deletion has not been written to the file yet: drop the synthetic pending removal if it wasn't there before.
                    if !snapshot.had_photo_write {
                        conn.execute("DELETE FROM photo_face_writes WHERE photo_id = ?1", params![snapshot.photo_id])?;
                    }
                    snapshot.dirty
                } else {
                    // Deletion was already written to the file (region removed on disk): mark dirty so the restored face is written back.
                    true
                }
            } else {
                snapshot.dirty
            };
            restored += conn.execute(
                "INSERT INTO faces (id, photo_id, x, y, w, h, origin, state, person_id, suggested_person_id, rejected_person_id, unknown_locked,
                                    score, margin, det_score, sharpness, size_px, size_pct, embedding, model_id, landmarks, dirty)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)",
                params![
                    snapshot.id,
                    snapshot.photo_id,
                    snapshot.x,
                    snapshot.y,
                    snapshot.w,
                    snapshot.h,
                    snapshot.origin,
                    effective_state,
                    effective_person,
                    valid_suggested,
                    valid_rejected,
                    snapshot.unknown_locked,
                    snapshot.score,
                    snapshot.margin,
                    snapshot.det_score,
                    snapshot.sharpness,
                    snapshot.size_px,
                    snapshot.size_pct,
                    snapshot.embedding,
                    snapshot.model_id,
                    snapshot.landmarks,
                    dirty,
                ],
            )?;
            if let Some(cover_person_id) = snapshot.was_cover_of {
                conn.execute("UPDATE persons SET cover_face_id = ?1 WHERE id = ?2 AND cover_face_id IS NULL", params![snapshot.id, cover_person_id])?;
            }
        }
        Ok(restored)
    })
}

#[tauri::command(async)]
pub fn restore_deleted_faces(state: State<'_, AppState>, snapshots: Vec<DeletedFaceSnapshot>) -> Result<usize, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    restore_deleted_faces_in(&conn, &snapshots)
}

/// Undoes `add_manual_face`: deletes the inserted face without queuing a spurious `photo_face_writes` entry if it was never written to disk.
pub(crate) fn undo_manual_face_in(conn: &Connection, face_id: i64) -> Result<bool, String> {
    in_transaction(conn, |conn| -> rusqlite::Result<bool> {
        let current = conn
            .query_row("SELECT photo_id, state, person_id, dirty FROM faces WHERE id = ?1", params![face_id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<i64>>(2)?, row.get::<_, bool>(3)?))
            })
            .optional()?;
        let Some((photo_id, state, person_id, dirty)) = current else { return Ok(false) };
        if !dirty && state == "confirmed" && person_id.is_some() {
            conn.execute("INSERT OR IGNORE INTO photo_face_writes (photo_id) VALUES (?1)", params![photo_id])?;
        }
        conn.execute("UPDATE persons SET cover_face_id = NULL WHERE cover_face_id = ?1", params![face_id])?;
        conn.execute("DELETE FROM faces WHERE id = ?1", params![face_id])?;
        Ok(true)
    })
}

#[tauri::command(async)]
pub fn undo_manual_face(state: State<'_, AppState>, face_id: i64) -> Result<bool, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    undo_manual_face_in(&conn, face_id)
}

/// Attribution sans nouveau scan (après une révision ou un changement de seuil) : seulement les empreintes en base, pas d'ONNX.
/// `photo_ids` : photos concernées (toutes si absent).
#[tauri::command(async)]
pub fn recognize_faces(state: State<'_, AppState>, photo_ids: Option<Vec<i64>>) -> Result<crate::face_recognize::AttributionSummary, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    crate::face_recognize::attribute_faces(&conn, photo_ids.as_deref(), crate::face_detect::settings().thresholds())
}

// ---------------------------------------------------------------------------
// Écriture dans les fichiers (lot 4) : zones de visage et mots-clés des personnes (spec §6.2 à §6.4)
// ---------------------------------------------------------------------------

/// Ce qu'une écriture doit mettre dans un fichier pour ses visages : zones nommées et mots-clés actifs qui en découlent.
pub struct FaceWritePlan {
    pub regions: crate::exif::RegionsUpdate,
    /// Mots-clés actifs à écrire (identifiants de l'arbre).
    pub keyword_ids: Vec<i64>,
    /// Les mots-clés écrits diffèrent de ceux de la photo (ou ont été fournis par l'utilisateur) : ils sont à écrire.
    pub keywords_changed: bool,
    /// Mots-clés activés par la reconnaissance lors de cette écriture (à noter dans `face_keywords`).
    added_by_faces: Vec<i64>,
    /// Mots-clés posés par la reconnaissance dont la personne n'a plus de visage sur la photo : retirés de la photo (pas de l'arbre).
    released: Vec<i64>,
    /// Ordered snapshot of all faces of this photo when the plan was built (`id`, `state`, `person_id`).
    /// Used by `finish_face_write` to avoid clearing `dirty` when a concurrent face edit happened during disk write.
    faces_snapshot: Vec<(i64, String, Option<i64>)>,
}

fn photo_faces_snapshot(conn: &Connection, photo_id: i64) -> rusqlite::Result<Vec<(i64, String, Option<i64>)>> {
    let mut statement = conn.prepare_cached("SELECT id, state, person_id FROM faces WHERE photo_id = ?1 ORDER BY id")?;
    let rows = statement.query_map(params![photo_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    rows.collect()
}

/// La photo a des visages à écrire (visage modifié, ou zone à retirer).
pub fn has_pending_face_write(conn: &Connection, photo_id: i64) -> Result<bool, String> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM faces WHERE photo_id = ?1 AND dirty = 1) OR EXISTS(SELECT 1 FROM photo_face_writes WHERE photo_id = ?1)",
        params![photo_id],
        |row| row.get(0),
    )
    .map_err(|error| error.to_string())
}

fn id_set(conn: &Connection, sql: &str, photo_id: i64) -> Result<HashSet<i64>, String> {
    let mut statement = conn.prepare_cached(sql).map_err(|error| error.to_string())?;
    let rows = statement.query_map(params![photo_id], |row| row.get::<_, i64>(0)).map_err(|error| error.to_string())?;
    crate::keywords::collect_rows(rows).map(|ids| ids.into_iter().collect())
}

/// Plan d'écriture des visages d'une photo :
/// - zones : visages confirmés seulement (les visages « auto » restent en base tant que l'utilisateur ne les a pas confirmés), sous le nom du mot-clé lié, à défaut celui de la personne ;
/// - mots-clés : ceux fournis par l'utilisateur (`explicit`, panneau Mots-clés) ou ceux de la photo, plus le mot-clé de chaque personne présente
///   (noté « posé par la reconnaissance » s'il n'y était pas), moins les mots-clés posés par la reconnaissance dont la personne n'a plus de visage.
pub fn plan_face_write(conn: &Connection, photo_id: i64, explicit: Option<&[i64]>) -> Result<FaceWritePlan, String> {
    // Capture the face snapshot before reading confirmed regions so any concurrent edit committed
    // during planning or disk write causes a mismatch in `finish_face_write` and stays dirty.
    let faces_snapshot = photo_faces_snapshot(conn, photo_id).map_err(|error| error.to_string())?;
    let (width, height): (i64, i64) = conn
        .query_row("SELECT COALESCE(width, 0), COALESCE(height, 0) FROM photos WHERE id = ?1", params![photo_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|error| error.to_string())?;
    let mut regions = Vec::new();
    let mut wanted: HashSet<i64> = HashSet::new();
    {
        let mut statement = conn
            .prepare_cached(
                "SELECT f.x, f.y, f.w, f.h, COALESCE(k.name, p.name), p.keyword_node_id FROM faces f
                 JOIN persons p ON p.id = f.person_id LEFT JOIN keyword_nodes k ON k.id = p.keyword_node_id
                 WHERE f.photo_id = ?1 AND f.state = 'confirmed' ORDER BY f.x",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(params![photo_id], |row| {
                Ok((row.get::<_, f64>(0)?, row.get::<_, f64>(1)?, row.get::<_, f64>(2)?, row.get::<_, f64>(3)?, row.get::<_, String>(4)?, row.get::<_, Option<i64>>(5)?))
            })
            .map_err(|error| error.to_string())?;
        for (x, y, w, h, name, keyword_id) in crate::keywords::collect_rows(rows)? {
            regions.push(crate::exif::RegionWrite { name: Some(name), x, y, w, h });
            if let Some(id) = keyword_id { wanted.insert(id); }
        }
    }
    let current = id_set(conn, "SELECT keyword_id FROM photo_keywords WHERE photo_id = ?1", photo_id)?;
    let recorded = id_set(conn, "SELECT keyword_id FROM face_keywords WHERE photo_id = ?1", photo_id)?;
    let base: Vec<i64> = explicit.map_or_else(|| current.iter().copied().collect(), <[i64]>::to_vec);
    let released: Vec<i64> = recorded.iter().copied().filter(|id| !wanted.contains(id)).collect();
    let added_by_faces: Vec<i64> = wanted.iter().copied().filter(|id| !base.contains(id)).collect();
    let mut keyword_ids: Vec<i64> = base.into_iter().filter(|id| !released.contains(id)).collect();
    keyword_ids.extend(added_by_faces.iter().copied());
    let keywords_changed = explicit.is_some() || keyword_ids.iter().copied().collect::<HashSet<i64>>() != current;
    Ok(FaceWritePlan { regions: crate::exif::RegionsUpdate { regions, width, height }, keyword_ids, keywords_changed, added_by_faces, released, faces_snapshot })
}

/// After a verified write: updates `face_keywords` to match what was written, and clears `dirty` / `photo_face_writes`
/// only when the photo's faces have not changed since `plan_face_write`.
pub fn finish_face_write(conn: &Connection, photo_id: i64, plan: &FaceWritePlan) -> rusqlite::Result<()> {
    for keyword_id in &plan.added_by_faces {
        conn.execute("INSERT OR IGNORE INTO face_keywords (photo_id, keyword_id) VALUES (?1, ?2)", params![photo_id, keyword_id])?;
    }
    for keyword_id in &plan.released {
        conn.execute("DELETE FROM face_keywords WHERE photo_id = ?1 AND keyword_id = ?2", params![photo_id, keyword_id])?;
    }
    if photo_faces_snapshot(conn, photo_id)? == plan.faces_snapshot {
        conn.execute("UPDATE faces SET dirty = 0 WHERE photo_id = ?1", params![photo_id])?;
        conn.execute("DELETE FROM photo_face_writes WHERE photo_id = ?1", params![photo_id])?;
    }
    Ok(())
}

/// Photo dont un visage nommé disparaît de la base (rescan, effacement) : sa zone est à retirer du fichier.
pub fn mark_photo_for_write(conn: &Connection, photo_id: i64) -> rusqlite::Result<()> {
    conn.execute("INSERT OR IGNORE INTO photo_face_writes (photo_id) VALUES (?1)", params![photo_id]).map(|_| ())
}

/// Photos dont les visages attendent d'être écrits dans les fichiers : (identifiant, chemin).
#[tauri::command(async)]
pub fn get_pending_face_writes(state: State<'_, AppState>) -> Result<Vec<(i64, String)>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    pending_face_writes(&conn)
}

/// Abandonner les visages en attente d'écriture : chaque photo concernée retrouve les visages que son fichier contient. Les modifications
/// non écrites (personne attribuée ou retirée, confirmation, « ignoré »…) sont perdues ; une zone supprimée de la base mais encore dans le
/// fichier est de nouveau importée. Un visage détecté dont le fichier ne dit rien redevient « inconnu » (la prochaine attribution peut le
/// reconnaître de nouveau). Renvoie le nombre de photos remises dans l'état de leur fichier.
#[tauri::command(async)]
pub fn discard_pending_face_writes(state: State<'_, AppState>) -> Result<usize, String> {
    use rayon::prelude::*;
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let pending = pending_face_writes(&conn)?;
    // Lecture des fichiers en parallèle (c'est le plus long) ; une photo illisible garde ses modifications en attente.
    let read: Vec<(i64, String, PhotoFaces)> = pending
        .par_iter()
        .filter(|(_, path)| std::path::Path::new(path).is_file())
        .map(|(photo_id, path)| (*photo_id, path.clone(), crate::exif::read_exif(std::path::Path::new(path)).faces))
        .filter(|(_, _, faces)| faces.regions.is_some())
        .collect();
    let count = read.len();
    let photo_ids: Vec<i64> = read.iter().map(|(photo_id, _, _)| *photo_id).collect();
    in_transaction(&conn, |conn| {
        for (photo_id, _, _) in &read {
            // Les zones importées modifiées reviennent du fichier ; les visages détectés modifiés repartent de « inconnu », puis le fichier
            // leur redonne leur personne s'il en nomme une à cet endroit (voir store_photo_faces_in, qui ne touche pas aux visages en attente).
            conn.execute("DELETE FROM faces WHERE photo_id = ?1 AND dirty = 1 AND origin = 'imported'", params![photo_id])?;
            conn.execute(
                "UPDATE faces SET state = 'unknown', person_id = NULL, suggested_person_id = NULL, rejected_person_id = NULL, unknown_locked = 0, dirty = 0
                 WHERE photo_id = ?1 AND dirty = 1",
                params![photo_id],
            )?;
            conn.execute("DELETE FROM photo_face_writes WHERE photo_id = ?1", params![photo_id])?;
        }
        let items: Vec<(String, PhotoFaces)> = read.into_iter().map(|(_, path, faces)| (path, faces)).collect();
        store_photo_faces_in(conn, &items)
    })
    .map_err(|error| error.clone())?;
    // Les visages remis à « inconnu » sont réattribués tout de suite (« À valider », automatique) d'après les personnes confirmées restantes :
    // la proposition n'est pas dans le fichier, elle ne reviendrait sinon qu'à la prochaine action de révision.
    if let Err(error) = crate::face_recognize::attribute_faces(&conn, Some(&photo_ids), crate::face_detect::settings().thresholds()) {
        eprintln!("Faces not re-attributed after discarding: {error}");
    }
    Ok(count)
}

/// Photos dont les visages attendent d'être écrits : (identifiant, chemin).
fn pending_face_writes(conn: &Connection) -> Result<Vec<(i64, String)>, String> {
    let mut statement = conn
        .prepare(
            "SELECT p.id, p.path FROM photos p
             WHERE p.id IN (SELECT photo_id FROM faces WHERE dirty = 1 UNION SELECT photo_id FROM photo_face_writes) ORDER BY p.path",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))).map_err(|error| error.to_string())?;
    crate::keywords::collect_rows(rows)
}

#[derive(serde::Deserialize)]
pub struct KeywordChange {
    pub photo_id: i64,
    pub keyword_ids: Vec<i64>,
}

/// Mot-clé d'une personne retiré à la main d'une photo alors qu'un de ses visages nommés y reste (spec §6.3).
#[derive(Serialize)]
pub struct FaceKeywordConflict {
    pub photo_id: i64,
    pub keyword_id: i64,
    pub name: String,
    pub face_ids: Vec<i64>,
}

/// Avant d'appliquer des mots-clés modifiés : retraits qui contredisent un visage nommé (mot-clé présent sur la photo, absent de la nouvelle liste,
/// et la personne y a encore un visage attribué ou confirmé). L'interface demande alors Garder ou Passer le visage en inconnu.
#[tauri::command(async)]
pub fn face_keyword_conflicts(state: State<'_, AppState>, changes: Vec<KeywordChange>) -> Result<Vec<FaceKeywordConflict>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let mut conflicts = Vec::new();
    for change in changes {
        let current = id_set(&conn, "SELECT keyword_id FROM photo_keywords WHERE photo_id = ?1", change.photo_id)?;
        let mut statement = conn
            .prepare_cached(
                "SELECT f.id, p.keyword_node_id, COALESCE(k.name, p.name) FROM faces f JOIN persons p ON p.id = f.person_id
                 JOIN keyword_nodes k ON k.id = p.keyword_node_id WHERE f.photo_id = ?1 AND f.state = 'confirmed'",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(params![change.photo_id], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?)))
            .map_err(|error| error.to_string())?;
        let mut by_keyword: HashMap<i64, FaceKeywordConflict> = HashMap::new();
        for (face_id, keyword_id, name) in crate::keywords::collect_rows(rows)? {
            if !current.contains(&keyword_id) || change.keyword_ids.contains(&keyword_id) { continue; }
            by_keyword
                .entry(keyword_id)
                .or_insert_with(|| FaceKeywordConflict { photo_id: change.photo_id, keyword_id, name, face_ids: Vec::new() })
                .face_ids
                .push(face_id);
        }
        conflicts.extend(by_keyword.into_values());
    }
    Ok(conflicts)
}

/// « Effacer les données de visages » : les visages des photos sont supprimés de la base, les photos redeviennent « non scannées » et sont
/// marquées pour que leurs zones (et les mots-clés posés par la reconnaissance) soient retirées des fichiers. Personnes et mots-clés de l'arbre
/// conservés. Renvoie les photos à écrire : (identifiant, chemin).
#[tauri::command(async)]
pub fn erase_face_data(state: State<'_, AppState>, photo_ids: Vec<i64>) -> Result<Vec<(i64, String)>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let ids = ids_json(&photo_ids)?;
    in_transaction(&conn, |conn| -> rusqlite::Result<Vec<(i64, String)>> {
        conn.execute("DELETE FROM faces WHERE photo_id IN (SELECT value FROM json_each(?1))", params![ids])?;
        conn.execute("DELETE FROM photo_face_scans WHERE photo_id IN (SELECT value FROM json_each(?1))", params![ids])?;
        conn.execute("INSERT OR IGNORE INTO photo_face_writes (photo_id) SELECT value FROM json_each(?1)", params![ids])?;
        let mut statement = conn.prepare("SELECT id, path FROM photos WHERE id IN (SELECT value FROM json_each(?1))")?;
        let rows = statement.query_map(params![ids], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?;
        rows.collect()
    })
}

// ---------------------------------------------------------------------------
// Regroupement des visages inconnus (lot 5b, spec §5.3)
// ---------------------------------------------------------------------------

/// Nombre minimal de visages (cœur compris) pour former un groupe d'inconnus.
const CLUSTER_MIN_POINTS: usize = 2;

/// Groupes de visages inconnus qui se ressemblent, parmi ceux des photos `photo_ids` (vue de gestion) : DBSCAN sur leurs empreintes. Deux visages
/// sont voisins à partir du seuil d'attribution automatique (plus strict que la suggestion, pour ne pas enchaîner des personnes proches, comme
/// des frères et sœurs). Renvoie les groupes du plus grand au plus petit ; les visages isolés n'y figurent pas.
#[tauri::command(async)]
pub fn cluster_unknown_faces(state: State<'_, AppState>, photo_ids: Vec<i64>) -> Result<Vec<Vec<i64>>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let mut statement = conn
        .prepare(
            "SELECT id, embedding FROM faces WHERE photo_id IN (SELECT value FROM json_each(?1))
             AND state = 'unknown' AND embedding IS NOT NULL AND model_id = ?2",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![ids_json(&photo_ids)?, crate::face_recognize::MODEL_ID], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)))
        .map_err(|error| error.to_string())?;
    let faces: Vec<(i64, Vec<f32>)> = crate::keywords::collect_rows(rows)?
        .into_iter()
        .filter_map(|(id, blob)| crate::face_recognize::embedding_from_blob(&blob).map(|embedding| (id, embedding)))
        .collect();
    let min_similarity = crate::face_detect::settings().auto_threshold as f32;
    Ok(crate::face_recognize::dbscan(&faces, min_similarity, CLUSTER_MIN_POINTS))
}

// ---------------------------------------------------------------------------
// Gestion des personnes (lot 5a) : renommer, masquer, visage représentatif, supprimer, vignette de la vue Personnes
// ---------------------------------------------------------------------------

/// Renomme une personne non reliée à un mot-clé (pour une personne reliée, le nom affiché et écrit est celui du mot-clé : c'est lui qu'on renomme,
/// voir `keywords::rename_keyword`). Erreurs : `invalid_name`, `person_linked`, `person_name_taken`, `unknown_person`.
#[tauri::command(async)]
pub fn rename_person(state: State<'_, AppState>, person_id: i64, name: String) -> Result<(), String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let name = valid_person_name(&name).ok_or_else(|| "invalid_name".to_string())?;
    let linked: bool = conn
        .query_row("SELECT keyword_node_id IS NOT NULL FROM persons WHERE id = ?1", params![person_id], |row| row.get(0))
        .map_err(|_| "unknown_person".to_string())?;
    if linked { return Err("person_linked".to_string()); }
    let key = crate::keywords::name_key(&name);
    let taken: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM persons WHERE name_key = ?1 AND id <> ?2)", params![key, person_id], |row| row.get(0))
        .map_err(|error| error.to_string())?;
    if taken { return Err("person_name_taken".to_string()); }
    // Une seule transaction : un nouveau nom sans ses visages à réécrire laisserait les fichiers avec l'ancien nom.
    in_transaction(&conn, |conn| -> rusqlite::Result<()> {
        conn.execute("UPDATE persons SET name = ?1, name_key = ?2 WHERE id = ?3", params![name, key, person_id])?;
        // Les zones écrites portent l'ancien nom : visages de la personne à réécrire.
        conn.execute("UPDATE faces SET dirty = 1 WHERE person_id = ?1 AND state = 'confirmed'", params![person_id])?;
        Ok(())
    })
}

/// Alias d'une personne (None ou texte vide : retiré). Affichage seulement : les fichiers et le filtre Personnes gardent le nom du mot-clé.
#[tauri::command(async)]
pub fn set_person_alias(state: State<'_, AppState>, person_id: i64, alias: Option<String>) -> Result<(), String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let alias = alias.map(|text| text.trim().to_string()).filter(|text| !text.is_empty());
    conn.execute("UPDATE persons SET alias = ?1 WHERE id = ?2", params![alias, person_id]).map_err(|error| error.to_string())?;
    Ok(())
}

/// Masque ou affiche une personne : masquée, elle n'est plus attribuée ni proposée (`face_recognize::attribute_faces`), et l'interface la cache.
#[tauri::command(async)]
pub fn set_person_hidden(state: State<'_, AppState>, person_id: i64, hidden: bool) -> Result<(), String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    conn.execute("UPDATE persons SET hidden = ?1 WHERE id = ?2", params![hidden, person_id]).map_err(|error| error.to_string())?;
    Ok(())
}

/// Visage représentatif choisi par l'utilisateur (vue de gestion) : il doit être attribué à cette personne.
#[tauri::command(async)]
pub fn set_person_cover(state: State<'_, AppState>, person_id: i64, face_id: i64) -> Result<(), String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let belongs: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM faces WHERE id = ?1 AND person_id = ?2)", params![face_id, person_id], |row| row.get(0))
        .map_err(|error| error.to_string())?;
    if !belongs { return Err("face_not_of_person".to_string()); }
    conn.execute("UPDATE persons SET cover_face_id = ?1 WHERE id = ?2", params![face_id, person_id]).map_err(|error| error.to_string())?;
    Ok(())
}

/// Ce que la suppression d'une personne touche (fenêtre d'alerte) : visages encore rattachés et photos qui les portent.
#[derive(Serialize)]
pub struct PersonDeleteInfo {
    pub name: String,
    pub face_count: i64,
    pub photo_count: i64,
}

#[tauri::command(async)]
pub fn person_delete_info(state: State<'_, AppState>, person_id: i64) -> Result<PersonDeleteInfo, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let name: String = conn
        .query_row(
            "SELECT COALESCE(k.name, p.name) FROM persons p LEFT JOIN keyword_nodes k ON k.id = p.keyword_node_id WHERE p.id = ?1",
            params![person_id],
            |row| row.get(0),
        )
        .map_err(|_| "unknown_person".to_string())?;
    let (face_count, photo_count): (i64, i64) = conn
        .query_row("SELECT COUNT(*), COUNT(DISTINCT photo_id) FROM faces WHERE person_id = ?1", params![person_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|error| error.to_string())?;
    Ok(PersonDeleteInfo { name, face_count, photo_count })
}

/// Supprime une personne et ses caractéristiques de reconnaissance (ses visages confirmés ne servent plus de référence). Ses visages restants
/// deviennent « inconnus » et sont à réécrire (zone sans nom retirée, mot-clé retiré seulement s'il a été posé par la reconnaissance) ; les
/// suggestions et refus qui la visaient sont oubliés. Le mot-clé de l'arbre n'est pas supprimé. Renvoie le nombre de visages libérés.
#[tauri::command(async)]
pub fn delete_person(state: State<'_, AppState>, person_id: i64) -> Result<usize, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let released = in_transaction(&conn, |conn| delete_person_rows(conn, person_id))?;
    remove_person_covers(&person_covers_dir(&state), person_id, None);
    Ok(released)
}

/// Suppression d'une personne en base (voir `delete_person`), dans la transaction de l'appelant.
fn delete_person_rows(conn: &Connection, person_id: i64) -> rusqlite::Result<usize> {
    let released = conn.execute(
        "UPDATE faces SET state = CASE WHEN state IN ('auto', 'confirmed') THEN 'unknown' ELSE state END, person_id = NULL, dirty = CASE WHEN state = 'confirmed' THEN 1 ELSE dirty END WHERE person_id = ?1",
        params![person_id],
    )?;
    conn.execute(
        "UPDATE faces SET state = CASE WHEN state = 'suggested' THEN 'unknown' ELSE state END, suggested_person_id = NULL WHERE suggested_person_id = ?1",
        params![person_id],
    )?;
    conn.execute("UPDATE faces SET rejected_person_id = NULL WHERE rejected_person_id = ?1", params![person_id])?;
    conn.execute("DELETE FROM persons WHERE id = ?1", params![person_id])?;
    Ok(released)
}

// ---------------------------------------------------------------------------
// Fusion de personnes et nettoyage (lot 5c, spec §8 et §9.5)
// ---------------------------------------------------------------------------

/// Fusion en base (voir `merge_persons`), dans la transaction de l'appelant.
fn merge_rows(conn: &Connection, from_person_id: i64, into_person_id: i64) -> Result<MergeResult, String> {
    let inserted = conn
        .execute(
            "INSERT INTO person_merges (from_person_id, to_person_id, from_name, from_name_key, from_keyword_node_id, from_cover_face_id, from_hidden)
             SELECT id, ?2, name, name_key, keyword_node_id, cover_face_id, hidden FROM persons WHERE id = ?1",
            params![from_person_id, into_person_id],
        )
        .map_err(|error| error.to_string())?;
    if inserted == 0 { return Err("unknown_person".to_string()); }
    let merge_id = conn.last_insert_rowid();
    for (role, column) in [("person", "person_id"), ("suggested", "suggested_person_id"), ("rejected", "rejected_person_id")] {
        conn.execute(
            &format!("INSERT INTO person_merge_faces (merge_id, face_id, role) SELECT ?1, id, ?2 FROM faces WHERE {column} = ?3"),
            params![merge_id, role, from_person_id],
        )
        .map_err(|error| error.to_string())?;
    }
    let face_count = conn
        .execute(
            "UPDATE faces SET person_id = ?2, dirty = CASE WHEN state = 'confirmed' THEN 1 ELSE dirty END WHERE person_id = ?1",
            params![from_person_id, into_person_id],
        )
        .map_err(|error| error.to_string())?;
    conn.execute("UPDATE faces SET suggested_person_id = ?2 WHERE suggested_person_id = ?1", params![from_person_id, into_person_id])
        .map_err(|error| error.to_string())?;
    conn.execute("UPDATE faces SET rejected_person_id = NULL WHERE rejected_person_id = ?1", params![from_person_id])
        .map_err(|error| error.to_string())?;
    conn.execute("DELETE FROM persons WHERE id = ?1", params![from_person_id]).map_err(|error| error.to_string())?;
    Ok(MergeResult { merge_id, face_count })
}

/// Annulation en base (voir `undo_person_merge`), dans la transaction de l'appelant. `person` : nom, clé du nom, mot-clé lié, visage représentatif, masquage.
#[allow(clippy::type_complexity)]
fn undo_merge_rows(conn: &Connection, merge_id: i64, from_id: i64, to_id: i64, person: (&str, &str, Option<i64>, Option<i64>, bool)) -> rusqlite::Result<usize> {
    let (name, name_key, keyword_id, cover_id, hidden) = person;
    let keyword_id = match keyword_id {
        Some(node_id) => conn.query_row(
            "SELECT ?1 WHERE EXISTS(SELECT 1 FROM keyword_nodes WHERE id = ?1) AND NOT EXISTS(SELECT 1 FROM persons WHERE keyword_node_id = ?1)",
            params![node_id],
            |row| row.get::<_, i64>(0),
        ).optional()?,
        None => None,
    };
    conn.execute(
        "INSERT INTO persons (id, name, name_key, keyword_node_id, cover_face_id, hidden) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![from_id, name, name_key, keyword_id, cover_id, hidden],
    )?;
    // Paramètres des trois requêtes : ?1 fusion, ?2 personne recréée, ?3 personne gardée, ?4 rôle (?3 inutilisé pour les refus).
    let face_ids = "SELECT face_id FROM person_merge_faces WHERE merge_id = ?1 AND role = ?4";
    let restored = conn.execute(
        &format!("UPDATE faces SET person_id = ?2, dirty = CASE WHEN state = 'confirmed' THEN 1 ELSE dirty END
                  WHERE person_id = ?3 AND id IN ({face_ids})"),
        params![merge_id, from_id, to_id, "person"],
    )?;
    conn.execute(
        &format!("UPDATE faces SET suggested_person_id = ?2 WHERE suggested_person_id = ?3 AND id IN ({face_ids})"),
        params![merge_id, from_id, to_id, "suggested"],
    )?;
    conn.execute(
        &format!("UPDATE faces SET rejected_person_id = ?2 WHERE rejected_person_id IS NULL AND id IN ({face_ids})"),
        params![merge_id, from_id, to_id, "rejected"],
    )?;
    conn.execute("UPDATE person_merges SET undone = 1 WHERE id = ?1", params![merge_id])?;
    Ok(restored)
}

/// Résultat d'une fusion : identifiant du journal (pour l'annuler) et nombre de visages passés à la personne gardée.
#[derive(Serialize)]
pub struct MergeResult {
    pub merge_id: i64,
    pub face_count: usize,
}

/// Fusionne `from_person_id` dans `into_person_id` : les visages de la première passent à la seconde (à réécrire : nom des zones et mot-clé
/// de la personne gardée ; le mot-clé de l'absorbée n'est retiré des photos que s'il avait été posé par la reconnaissance), ses suggestions
/// aussi ; ses refus sont oubliés. Puis elle est supprimée, mais gardée dans le journal pour l'annulation. Le mot-clé de l'arbre reste.
#[tauri::command(async)]
pub fn merge_persons(state: State<'_, AppState>, from_person_id: i64, into_person_id: i64) -> Result<MergeResult, String> {
    if from_person_id == into_person_id { return Err("same_person".to_string()); }
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let exists: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM persons WHERE id = ?1)", params![into_person_id], |row| row.get(0))
        .map_err(|error| error.to_string())?;
    if !exists { return Err("unknown_person".to_string()); }
    let merged = in_transaction(&conn, |conn| merge_rows(conn, from_person_id, into_person_id))?;
    remove_person_covers(&person_covers_dir(&state), from_person_id, None);
    Ok(merged)
}

/// Fusion annulable, absorbée par une personne (menu de cette personne).
#[derive(Serialize)]
pub struct MergeInfo {
    pub id: i64,
    pub name: String,
    pub face_count: i64,
    pub merged_at: i64,
}

#[tauri::command(async)]
pub fn get_person_merges(state: State<'_, AppState>, person_id: i64) -> Result<Vec<MergeInfo>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let mut statement = conn
        .prepare(
            "SELECT m.id, COALESCE(k.name, m.from_name), (SELECT COUNT(*) FROM person_merge_faces f WHERE f.merge_id = m.id AND f.role = 'person'), m.merged_at
             FROM person_merges m LEFT JOIN keyword_nodes k ON k.id = m.from_keyword_node_id
             WHERE m.to_person_id = ?1 AND m.undone = 0 ORDER BY m.merged_at DESC, m.id DESC LIMIT 10",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![person_id], |row| Ok(MergeInfo { id: row.get(0)?, name: row.get(1)?, face_count: row.get(2)?, merged_at: row.get(3)? }))
        .map_err(|error| error.to_string())?;
    crate::keywords::collect_rows(rows)
}

/// Annule une fusion : la personne absorbée est recréée (même identifiant, nom, masquage ; mot-clé lié s'il existe encore et n'a pas été relié
/// à une autre personne entre-temps) et reprend ceux de ses visages qui sont toujours attribués à la personne gardée (à réécrire), ses
/// suggestions et ses refus. Erreurs : `merge_not_found` (inconnue ou déjà annulée), `person_name_taken` (une personne a pris ce nom depuis).
/// Renvoie le nombre de visages rendus.
#[tauri::command(async)]
pub fn undo_person_merge(state: State<'_, AppState>, merge_id: i64) -> Result<usize, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let (from_id, to_id, name, name_key, keyword_id, cover_id, hidden): (i64, i64, String, String, Option<i64>, Option<i64>, bool) = conn
        .query_row(
            "SELECT from_person_id, to_person_id, from_name, from_name_key, from_keyword_node_id, from_cover_face_id, from_hidden
             FROM person_merges WHERE id = ?1 AND undone = 0",
            params![merge_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
        )
        .map_err(|_| "merge_not_found".to_string())?;
    let taken: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM persons WHERE name_key = ?1 OR id = ?2)", params![name_key, from_id], |row| row.get(0))
        .map_err(|error| error.to_string())?;
    if taken { return Err("person_name_taken".to_string()); }
    let restored = in_transaction(&conn, |conn| undo_merge_rows(conn, merge_id, from_id, to_id, (&name, &name_key, keyword_id, cover_id, hidden)))?;
    remove_person_covers(&person_covers_dir(&state), to_id, None);
    Ok(restored)
}

/// Personnes sans aucun visage attribué (« Nettoyer les personnes sans visage », Paramètres > Visages) : (identifiant, nom affiché).
#[tauri::command(async)]
pub fn get_persons_without_faces(state: State<'_, AppState>) -> Result<Vec<(i64, String)>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let mut statement = conn
        .prepare(
            "SELECT p.id, COALESCE(k.name, p.name) AS shown FROM persons p LEFT JOIN keyword_nodes k ON k.id = p.keyword_node_id
             WHERE NOT EXISTS(SELECT 1 FROM faces f WHERE f.person_id = p.id) ORDER BY shown COLLATE NOCASE",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).map_err(|error| error.to_string())?;
    crate::keywords::collect_rows(rows)
}

/// Supprime plusieurs personnes (nettoyage), comme `delete_person`. Renvoie le nombre de personnes supprimées.
#[tauri::command(async)]
pub fn delete_persons(state: State<'_, AppState>, person_ids: Vec<i64>) -> Result<usize, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    in_transaction(&conn, |conn| person_ids.iter().try_for_each(|&id| delete_person_rows(conn, id).map(|_| ())))?;
    let dir = person_covers_dir(&state);
    for &id in &person_ids { remove_person_covers(&dir, id, None); }
    Ok(person_ids.len())
}

// ---------------------------------------------------------------------------
// Zones dessinées à la main en plein écran (lot 5c, spec §9.4)
// ---------------------------------------------------------------------------

/// Ajoute une zone dessinée à la main sur une photo (`rect` : x, y, w, h normalisés, repère de l'image STOCKÉE) pour la personne désignée
/// comme pour « Nommer » (voir `resolve_person`). Le visage est « manuel », confirmé et à écrire ; son empreinte sera calculée au prochain scan
/// de la photo (une photo qui a un visage sans empreinte est comptée « non scannée »). Renvoie (visage, personne).
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
pub fn add_manual_face(
    state: State<'_, AppState>,
    photo_id: i64,
    rect: [f64; 4],
    person_id: Option<i64>,
    keyword_id: Option<i64>,
    name: Option<String>,
    root: Option<String>,
) -> Result<(i64, i64), String> {
    let [x, y, w, h] = rect;
    if !(w > 0.0 && h > 0.0 && x >= 0.0 && y >= 0.0 && x + w <= 1.0 + 1e-6 && y + h <= 1.0 + 1e-6) { return Err("invalid_region".to_string()); }
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let (width, height): (f64, f64) = conn
        .query_row("SELECT COALESCE(width, 0), COALESCE(height, 0) FROM photos WHERE id = ?1", params![photo_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|_| "unknown_photo".to_string())?;
    let size_px = (w * width).max(h * height);
    let size_pct = if width.max(height) > 0.0 { size_px / width.max(height) * 100.0 } else { 0.0 };
    in_transaction(&conn, |conn| {
        let person = resolve_person(conn, person_id, keyword_id, name.as_deref(), root.as_deref().unwrap_or(""))?;
        conn.execute(
            "INSERT INTO faces (photo_id, x, y, w, h, origin, state, person_id, size_px, size_pct, dirty)
             VALUES (?1, ?2, ?3, ?4, ?5, 'manual', 'confirmed', ?6, ?7, ?8, 1)",
            params![photo_id, x, y, w.min(1.0 - x), h.min(1.0 - y), person, size_px, size_pct],
        )
        .map_err(|error| error.to_string())?;
        Ok::<(i64, i64), String>((conn.last_insert_rowid(), person))
    })
}

/// Supprime des zones de visage (plein écran) : les photos dont une zone nommée disparaît sont à réécrire. Un visage détecté supprimé peut
/// revenir avec « Détecter et reconnaître toutes les photos » (« N'est pas un visage » le garde écarté). Renvoie le nombre de zones supprimées.
#[tauri::command(async)]
pub fn delete_faces(state: State<'_, AppState>, face_ids: Vec<i64>) -> Result<usize, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let ids = ids_json(&face_ids)?;
    in_transaction(&conn, |conn| -> rusqlite::Result<usize> {
        conn.execute(
            "INSERT OR IGNORE INTO photo_face_writes (photo_id)
             SELECT DISTINCT photo_id FROM faces WHERE id IN (SELECT value FROM json_each(?1)) AND person_id IS NOT NULL AND state = 'confirmed'",
            params![ids],
        )?;
        conn.execute("UPDATE persons SET cover_face_id = NULL WHERE cover_face_id IN (SELECT value FROM json_each(?1))", params![ids])?;
        conn.execute("DELETE FROM faces WHERE id IN (SELECT value FROM json_each(?1))", params![ids])
    })
}

/// Dossier des vignettes de la vue Personnes (dans les données de l'application, déplacé avec elles).
pub fn person_covers_dir(state: &AppState) -> std::path::PathBuf {
    state.base_dir().join("person_covers")
}

/// Supprime les vignettes d'une personne, sauf `keep` (la vignette à jour).
fn remove_person_covers(dir: &std::path::Path, person_id: i64, keep: Option<&std::path::Path>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return; };
    let prefix = format!("{person_id}-");
    for entry in entries.flatten() {
        let path = entry.path();
        if keep.is_some_and(|kept| kept == path) { continue; }
        if path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(&prefix)) { let _ = std::fs::remove_file(path); }
    }
}

/// Vignette d'une personne pour la vue Personnes : son visage représentatif (choisi, à défaut le plus grand), recadré en carré autour du visage
/// depuis la photo d'ORIGINE (aperçu JPEG pour un RAW) et réduit à la taille du cache des miniatures (Paramètres > Données), orientation appliquée.
/// Gardée dans `person_covers/` sous un nom qui change avec le visage, la taille du cache et le fichier (chemin, taille, date) : une vignette
/// périmée n'est jamais resservie. Renvoie son chemin, ou None pour une personne sans visage.
#[tauri::command(async)]
pub fn get_person_cover(state: State<'_, AppState>, person_id: i64) -> Result<Option<String>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|error| error.to_string())?;
    let found = conn
        .query_row(
        "SELECT f.id, p.path, f.x, f.y, f.w, f.h, COALESCE(p.orientation, 1), COALESCE(p.width, 0), COALESCE(p.height, 0)
         FROM faces f JOIN photos p ON p.id = f.photo_id JOIN persons pr ON pr.id = f.person_id
         WHERE f.person_id = ?1 ORDER BY (f.id = pr.cover_face_id) DESC, f.w * f.h DESC LIMIT 1",
        params![person_id],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, [row.get::<_, f64>(2)?, row.get(3)?, row.get(4)?, row.get(5)?], row.get::<_, u32>(6)?, row.get::<_, i64>(7)?, row.get::<_, i64>(8)?)),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    let Some((face_id, path, rect, orientation, width, height)) = found else { return Ok(None); };
    drop(conn);
    let side = state.thumbnail_cache_size();
    let dir = person_covers_dir(&state);
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    // Empreinte du fichier (chemin, taille, date) : même calcul que le cache des miniatures.
    let fingerprint = crate::thumbnail_cache_file(&dir, &path)?;
    let stem = fingerprint.file_stem().and_then(|stem| stem.to_str()).unwrap_or("0").to_string();
    let destination = dir.join(format!("{person_id}-{face_id}-{side}-{stem}.jpg"));
    if destination.is_file() { return Ok(Some(destination.to_string_lossy().into_owned())); }
    render_face_cover(std::path::Path::new(&path), rect, orientation, width, height, side, &destination)?;
    remove_person_covers(&dir, person_id, Some(&destination));
    Ok(Some(destination.to_string_lossy().into_owned()))
}

/// Recadre le visage `rect` (normalisé, repère de l'image stockée) dans un carré de 1,6 fois son plus grand côté, depuis l'original décodé à une
/// échelle suffisante pour que ce carré atteigne `side` px, puis réduit à `side` px au plus, applique l'orientation et écrit le JPEG.
fn render_face_cover(source: &std::path::Path, rect: [f64; 4], orientation: u32, width: i64, height: i64, side: usize, destination: &std::path::Path) -> Result<(), String> {
    const MARGIN: f64 = 1.6;
    // Côté du carré en pixels de l'original (dimensions EXIF, repère stocké) : de quoi choisir l'échelle de décodage.
    let wanted_max_side = if width > 0 && height > 0 {
        let square = ((rect[2] * width as f64).max(rect[3] * height as f64) * MARGIN).min(width.min(height) as f64).max(1.0);
        ((width.max(height) as f64) * side as f64 / square).ceil() as usize
    } else {
        side * 4
    };
    let (rgb, decoded_width, decoded_height) = crate::thumbnails::decode_scaled_rgb(source, wanted_max_side.clamp(side, 8000))?;
    let square = ((rect[2] * decoded_width as f64).max(rect[3] * decoded_height as f64) * MARGIN)
        .min(decoded_width.min(decoded_height) as f64)
        .max(1.0) as usize;
    let center_x = (rect[0] + rect[2] / 2.0) * decoded_width as f64;
    let center_y = (rect[1] + rect[3] / 2.0) * decoded_height as f64;
    let left = (center_x - square as f64 / 2.0).clamp(0.0, (decoded_width - square) as f64) as usize;
    let top = (center_y - square as f64 / 2.0).clamp(0.0, (decoded_height - square) as f64) as usize;
    let mut crop = Vec::with_capacity(square * square * 3);
    for row in top..top + square {
        let start = (row * decoded_width + left) * 3;
        crop.extend_from_slice(&rgb[start..start + square * 3]);
    }
    let output_side = square.min(side).max(1);
    let resized = if output_side == square { crop } else { crate::thumbnails::resize_area(&crop, square, square, output_side, output_side) };
    let (oriented, oriented_width, oriented_height) = crate::thumbnails::apply_orientation(resized, output_side, output_side, orientation);
    crate::thumbnails::write_jpeg(destination, &oriented, oriented_width, oriented_height)
}

// ---------------------------------------------------------------------------
// On-the-fly RAM-only face crops for Faces Review (zero disk writes)
// ---------------------------------------------------------------------------

/// Must match the 1.3 zoom factor of `faceCropStyle` in `faces-grid.js` so swapping avoids any framing jump.
const FACE_TILE_MARGIN: f64 = 1.3;
const FACE_CROP_JPEG_QUALITY: u8 = 80;
const MAX_CONCURRENT_FACE_CROPS: usize = 2;
static FACE_CROP_GATE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(MAX_CONCURRENT_FACE_CROPS);

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FaceCropSpec {
    pub id: i64,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default = "default_true")]
    pub active: bool,
    #[serde(default)]
    pub min_useful_side: u32,
}

fn is_jpeg_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "jfif"))
}

/// Decodes `source` once in read-only mode (JPEG via DCT scaling, RAW via embedded JPEG preview or existing `raw_previews/` file,
/// HEIC via existing `raw_previews/` file or `heif::decode`; PNG/WebP/video return empty) and packs RAM-only JPEG crops for all
/// eligible faces as `(i64 LE face_id, u32 LE byte_len, jpeg_bytes)*`.
pub(crate) fn render_face_crops_bytes(
    source: &std::path::Path,
    raw_previews_dir: Option<&std::path::Path>,
    orientation: u32,
    photo_width: i64,
    photo_height: i64,
    output_side: u32,
    faces: &[FaceCropSpec],
) -> Result<Vec<u8>, String> {
    if faces.is_empty() {
        return Ok(Vec::new());
    }
    let is_heif = crate::heif::is_heif_path(source);
    let is_raw = !is_heif && crate::thumbnails::is_raw_path(source);
    let is_jpeg = !is_heif && !is_raw && is_jpeg_path(source);
    if !is_heif && !is_raw && !is_jpeg {
        return Ok(Vec::new());
    }

    let target_side = (output_side as usize).clamp(64, 320);
    let has_active = faces.iter().any(|face| face.active);
    let mut wanted_max_side = target_side;
    for face in faces {
        if has_active && !face.active {
            continue;
        }
        if !(face.w > 0.0 && face.h > 0.0) {
            continue;
        }
        let needed = if photo_width > 0 && photo_height > 0 {
            let pw = photo_width as f64;
            let ph = photo_height as f64;
            let sq = ((face.w * pw).max(face.h * ph) * FACE_TILE_MARGIN).min(pw.min(ph)).max(1.0);
            ((pw.max(ph) * target_side as f64) / sq).ceil() as usize
        } else {
            target_side * 6
        };
        wanted_max_side = wanted_max_side.max(needed);
    }
    let wanted_max_side = wanted_max_side.clamp(target_side, 8000);

    let cached_preview = if is_heif || is_raw {
        raw_previews_dir
            .and_then(|dir| crate::raw_preview_cache_file(dir, &source.to_string_lossy()).ok())
            .filter(|path| crate::is_non_empty_file(path))
    } else {
        None
    };

    let (rgb, decoded_width, decoded_height, decoded_orientation) = if is_heif {
        if let Some(cached) = cached_preview {
            let file = std::fs::File::open(&cached).map_err(|e| e.to_string())?;
            let (rgb, w, h) = crate::thumbnails::decode_scaled_jpeg_reader(std::io::BufReader::new(file), wanted_max_side)?;
            (rgb, w, h, 1)
        } else {
            let decoded = crate::heif::decode(source)?;
            (decoded.rgb, decoded.width, decoded.height, 1)
        }
    } else if is_raw {
        if let Some(cached) = cached_preview {
            let ori = crate::thumbnails::exif_orientation(&cached).unwrap_or(1);
            let file = std::fs::File::open(&cached).map_err(|e| e.to_string())?;
            let (rgb, w, h) = crate::thumbnails::decode_scaled_jpeg_reader(std::io::BufReader::new(file), wanted_max_side)?;
            (rgb, w, h, ori)
        } else {
            let jpeg = crate::thumbnails::extract_raw_preview(source)?;
            let ori = crate::thumbnails::raw_display_orientation(source, &jpeg);
            let (rgb, w, h) = crate::thumbnails::decode_scaled_jpeg_reader(std::io::Cursor::new(jpeg), wanted_max_side)?;
            (rgb, w, h, ori)
        }
    } else {
        let ori = if (1..=8).contains(&orientation) { orientation } else { 1 };
        let file = std::fs::File::open(source).map_err(|e| e.to_string())?;
        let (rgb, w, h) = crate::thumbnails::decode_scaled_jpeg_reader(std::io::BufReader::with_capacity(256 * 1024, file), wanted_max_side)?;
        (rgb, w, h, ori)
    };

    if decoded_width == 0 || decoded_height == 0 || rgb.len() != decoded_width * decoded_height * 3 {
        return Ok(Vec::new());
    }

    let photos_ori = if (1..=8).contains(&orientation) { orientation } else { 1 };
    let dw = decoded_width as f64;
    let dh = decoded_height as f64;
    let min_dim = decoded_width.min(decoded_height);
    let mut output = Vec::new();

    for face in faces {
        if !(face.w > 0.0 && face.h > 0.0) {
            continue;
        }
        let rect = [face.x, face.y, face.w, face.h];
        let rect_in_decoded = if photos_ori == decoded_orientation {
            rect
        } else {
            let displayed = crate::face_detect::orient_rect(rect, photos_ori);
            crate::face_detect::orient_rect(displayed, crate::orientation::inverse(decoded_orientation))
        };

        let square_f = ((rect_in_decoded[2] * dw).max(rect_in_decoded[3] * dh) * FACE_TILE_MARGIN)
            .min(dw.min(dh))
            .max(1.0);
        if face.min_useful_side > 0 && square_f <= f64::from(face.min_useful_side) * 1.05 {
            continue;
        }
        let square = (square_f.round() as usize).clamp(1, min_dim);
        let center_x = (rect_in_decoded[0] + rect_in_decoded[2] / 2.0) * dw;
        let center_y = (rect_in_decoded[1] + rect_in_decoded[3] / 2.0) * dh;
        let left = (center_x - square as f64 / 2.0).round().clamp(0.0, (decoded_width - square) as f64) as usize;
        let top = (center_y - square as f64 / 2.0).round().clamp(0.0, (decoded_height - square) as f64) as usize;

        let mut crop = Vec::with_capacity(square * square * 3);
        for row in top..top + square {
            let start = (row * decoded_width + left) * 3;
            crop.extend_from_slice(&rgb[start..start + square * 3]);
        }

        let out_side = square.min(target_side).max(1);
        let resized = if out_side < square {
            crate::thumbnails::resize_area(&crop, square, square, out_side, out_side)
        } else {
            crop
        };
        let (oriented, ow, oh) = crate::thumbnails::apply_orientation(resized, out_side, out_side, decoded_orientation);
        let jpeg = crate::thumbnails::encode_jpeg_bytes_fast(&oriented, ow, oh, FACE_CROP_JPEG_QUALITY)?;
        output.extend_from_slice(&face.id.to_le_bytes());
        output.extend_from_slice(&(jpeg.len() as u32).to_le_bytes());
        output.extend_from_slice(&jpeg);
    }

    Ok(output)
}

#[tauri::command]
pub async fn render_face_crops(
    state: State<'_, AppState>,
    source_path: String,
    orientation: u32,
    photo_width: i64,
    photo_height: i64,
    output_side: u32,
    faces: Vec<FaceCropSpec>,
) -> Result<tauri::ipc::Response, String> {
    let _permit = FACE_CROP_GATE.acquire().await.map_err(|error| error.to_string())?;
    let raw_previews_dir = state.raw_previews_dir();
    let bytes = tokio::task::spawn_blocking(move || {
        let _priority = crate::runtime::PriorityGuard::new();
        render_face_crops_bytes(
            std::path::Path::new(&source_path),
            Some(&raw_previews_dir),
            orientation,
            photo_width,
            photo_height,
            output_side,
            &faces,
        )
    })
    .await
    .map_err(|error| error.to_string())??;
    Ok(tauri::ipc::Response::new(bytes))
}

#[cfg(test)]
#[path = "tests/faces.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/faces_db.rs"]
mod db_tests;
