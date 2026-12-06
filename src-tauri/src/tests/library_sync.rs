//! Tests de la synchronisation incrémentale (`library_sync.rs`) : détection des ajouts, modifications et suppressions, sans jamais prendre
//! un disque absent pour une suppression.

use super::*;
use crate::db::{add_folder, get_photos};
use crate::test_support::*;
use std::path::PathBuf;

fn photo_count(pool: &DbPool) -> i64 {
    pool.get().unwrap().query_row("SELECT COUNT(*) FROM photos", [], |row| row.get(0)).unwrap()
}

fn sorted(mut list: Vec<String>) -> Vec<String> {
    list.sort();
    list
}

/// Chemins complets (séparateurs de l'OS) des fichiers `names` (séparés par « / ») du dossier `dir`.
fn full_paths(dir: &Path, names: &[&str]) -> Vec<String> {
    sorted(names.iter().map(|name| names_path(dir, name)).collect())
}

fn names_path(dir: &Path, name: &str) -> String {
    name.split('/').fold(dir.to_path_buf(), |path, part| path.join(part)).to_string_lossy().to_string()
}

#[test]
fn supported_extensions_ignore_case_and_sidecars() {
    for name in ["a.jpg", "a.JPG", "a.CR2", "a.heic", "a.mp4"] { assert!(is_photo_file(Path::new(name)), "{name}"); }
    for name in ["a.xmp", "a.txt", "a", "a.jpg.xmp", "Thumbs.db"] { assert!(!is_photo_file(Path::new(name)), "{name}"); }
}

#[test]
fn crash_temp_entry_matches_known_patterns() {
    for name in [
        "photo.jpg_exiftool_tmp",
        ".photoboggan-rename-123",
        ".photoboggan-backup-123-1",
        ".photoboggan-resize-123-1.tmp",
        ".photoboggan-resize-backup-456",
        ".photoboggan-tmp-789",
        "photo.cr2.photoboggan-123-1.tmp.xmp",
    ] {
        assert!(is_crash_temp_entry(Path::new(name)), "{name}");
    }
    for name in [
        "photo.jpg",
        "photo.jpg.xmp",
        ".photoboggan-other",
        "exiftool_tmp.jpg",
        "photo.tmp.xmp",
    ] {
        assert!(!is_crash_temp_entry(Path::new(name)), "{name}");
    }
}

#[test]
fn find_externally_modified_detects_image_or_sidecar_changes() {
    let dir = tempfile::tempdir().unwrap();
    let jpg = dir.path().join("photo.jpg");
    fs::write(&jpg, jpeg_bytes(8, 8)).unwrap();
    let meta = fs::metadata(&jpg).unwrap();
    let mtime = modified_millis(&meta);
    let jpg_str = jpg.to_string_lossy().to_string();

    // Unchanged file: not reported.
    let unchanged = find_externally_modified(&[ExternalModificationTarget {
        path: jpg_str.clone(),
        expected_effective_modified: mtime,
    }]);
    assert!(unchanged.is_empty());

    // Different expected timestamp: reported as externally modified.
    let changed = find_externally_modified(&[ExternalModificationTarget {
        path: jpg_str,
        expected_effective_modified: mtime - 1000,
    }]);
    assert_eq!(changed.len(), 1);
}

#[test]
fn read_photo_refuses_unreadable_or_changing_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.jpg");
    fs::write(&path, jpeg_bytes(16, 16)).unwrap();
    let metadata = fs::metadata(&path).unwrap();
    let (size, modified) = (metadata.len() as i64, modified_millis(&metadata));
    let read = read_photo(&path.to_string_lossy(), size, modified).unwrap();
    let photo = read.photo;
    assert_eq!((photo.filename.as_str(), photo.width, photo.height, photo.file_size), ("a.jpg", 16, 16, size));
    // Taille ou date différentes de celles du parcours : le fichier a changé pendant la lecture, il ne doit pas être enregistré.
    assert!(read_photo(&path.to_string_lossy(), size + 1, modified).is_err());
    assert!(read_photo(&path.to_string_lossy(), size, modified + 1).is_err());
    assert!(read_photo(&dir.path().join("absente.jpg").to_string_lossy(), 0, 0).is_err());
}

/// Coordonnées GPS : lues avec la photo, enregistrées en base, et effacées à la relecture d'un fichier qui n'en a plus.
#[test]
fn gps_is_stored_and_cleared_by_a_re_read() {
    let dir = tempfile::tempdir().unwrap();
    let (_catalog_dir, pool) = temp_catalog();
    let path = dir.path().join("a.jpg");
    let read_and_store = |bytes: &[u8]| {
        fs::write(&path, bytes).unwrap();
        let metadata = fs::metadata(&path).unwrap();
        let read = read_photo(&path.to_string_lossy(), metadata.len() as i64, modified_millis(&metadata)).unwrap();
        store_read_batch(&pool.get().unwrap(), &[read]).unwrap();
        let photos = crate::db::get_photos(&pool, 0, 10, None, true).unwrap();
        (photos[0].gps_lat, photos[0].gps_lon)
    };
    let mut xmp = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    xmp.extend(b"<x:xmpmeta><rdf:RDF><rdf:Description exif:GPSLatitude=\"45,30.0N\" exif:GPSLongitude=\"4,30.0W\"/></rdf:RDF></x:xmpmeta>");
    assert_eq!(read_and_store(&with_segment(&jpeg_bytes(16, 16), 0xe1, &xmp)), (Some(45.5), Some(-4.5)));
    assert_eq!(read_and_store(&jpeg_bytes(16, 16)), (None, None));
}

/// Un seul scénario : `sync_library` n'accepte qu'un passage à la fois (verrou global), des tests parallèles s'annuleraient mutuellement.
#[test]
fn sync_detects_added_modified_removed_and_never_trusts_a_missing_disk() {
    let (_catalog, pool) = temp_catalog();
    let photos = tempfile::tempdir().unwrap();
    let root = photos.path();
    fs::write(root.join("a.jpg"), jpeg_bytes(16, 16)).unwrap();
    fs::write(root.join("b.jpg"), jpeg_bytes(24, 24)).unwrap();
    fs::write(root.join("notes.txt"), b"pas une photo").unwrap();
    add_folder(&pool, &root.to_string_lossy()).unwrap();

    let first = sync_library(&pool, &[]).unwrap();
    assert_eq!(sorted(first.added), full_paths(root, &["a.jpg", "b.jpg"]));
    assert!(first.updated.is_empty() && first.removed.is_empty());
    assert_eq!(photo_count(&pool), 2);

    let again = sync_library(&pool, &[]).unwrap();
    assert!(again.added.is_empty() && again.updated.is_empty() && again.removed.is_empty(), "une synchro sans changement ne doit rien relire");

    // Fichier modifié (taille différente) : relu.
    fs::write(root.join("a.jpg"), jpeg_bytes(48, 48)).unwrap();
    let modified = sync_library(&pool, &[]).unwrap();
    assert_eq!(modified.updated, full_paths(root, &["a.jpg"]));
    let stored = get_photos(&pool, 0, 10, None, true).unwrap();
    assert_eq!(stored.iter().find(|photo| photo.filename == "a.jpg").map(|photo| photo.width), Some(48));

    // Fichier supprimé et nouveau fichier dans un sous-dossier.
    fs::remove_file(root.join("b.jpg")).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub").join("c.jpg"), jpeg_bytes(16, 16)).unwrap();
    let changes = sync_library(&pool, &[]).unwrap();
    assert_eq!(changes.removed, full_paths(root, &["b.jpg"]));
    assert_eq!(changes.added, full_paths(root, &["sub/c.jpg"]));
    assert_eq!(photo_count(&pool), 2);

    // Folders of paused scans are left alone (neither read nor checked for removals), until they are no longer excluded.
    fs::create_dir(root.join("paused")).unwrap();
    fs::write(root.join("paused").join("d.jpg"), jpeg_bytes(16, 16)).unwrap();
    fs::remove_file(root.join("sub").join("c.jpg")).unwrap();
    let excluded = [names_path(root, "paused"), format!("{}/", names_path(root, "sub"))];
    let skipped = sync_library(&pool, &excluded).unwrap();
    assert!(skipped.added.is_empty() && skipped.removed.is_empty(), "excluded folders touched: {:?} {:?}", skipped.added, skipped.removed);
    let resumed = sync_library(&pool, &[]).unwrap();
    assert_eq!((resumed.added, resumed.removed), (full_paths(root, &["paused/d.jpg"]), full_paths(root, &["sub/c.jpg"])));
    assert_eq!(photo_count(&pool), 2);

    // Dossier suivi injoignable (disque débranché : même le dossier parent est absent) : ses photos restent au catalogue.
    let other_disk = tempfile::tempdir().unwrap();
    let ghost_root: PathBuf = other_disk.path().join("disque-absent").join("Photos");
    let ghost_path = ghost_root.join("x.jpg").to_string_lossy().to_string();
    add_folder(&pool, &ghost_root.to_string_lossy()).unwrap();
    insert_photo(&pool.get().unwrap(), &ghost_path);
    // Missing tracked root whose parent DOES exist: must still be treated as unreachable (no deletion).
    let missing_child_root: PathBuf = other_disk.path().join("unmounted-drive");
    let missing_child_path = missing_child_root.join("y.jpg").to_string_lossy().to_string();
    add_folder(&pool, &missing_child_root.to_string_lossy()).unwrap();
    insert_photo(&pool.get().unwrap(), &missing_child_path);
    // Empty existing tracked root (e.g. unmounted Linux mount point `/mnt/nas`): must never wipe cataloged photos.
    let empty_mount_root: PathBuf = other_disk.path().join("empty-mount");
    fs::create_dir(&empty_mount_root).unwrap();
    let empty_mount_path = empty_mount_root.join("z.jpg").to_string_lossy().to_string();
    add_folder(&pool, &empty_mount_root.to_string_lossy()).unwrap();
    insert_photo(&pool.get().unwrap(), &empty_mount_path);
    let unplugged = sync_library(&pool, &[]).unwrap();
    assert!(unplugged.removed.is_empty(), "photos from missing/empty roots removed: {:?}", unplugged.removed);
    assert_eq!(photo_count(&pool), 5);

    // A sidecar write (PNG: `p.png.xmp`) moves `effective_modified` but never `modified` (the image file's own mtime, the sync's witness),
    // so the next sync does not read the photo again. The image is back-dated so the sidecar is strictly newer whatever the clock resolution.
    let png = root.join("p.png");
    fs::write(&png, png_bytes(8, 8)).unwrap();
    backdate(&png);
    let png_text = png.to_string_lossy().to_string();
    assert_eq!(sync_library(&pool, &[]).unwrap().added, full_paths(root, &["p.png"]));
    let conn = pool.get().unwrap();
    let dates = |conn: &rusqlite::Connection| -> (i64, i64) {
        conn.query_row("SELECT modified, effective_modified FROM photos WHERE path = ?1", [&png_text], |row| Ok((row.get(0)?, row.get(1)?))).unwrap()
    };
    let (image_date, effective) = dates(&conn);
    assert!(image_date > 0 && effective == image_date, "without a sidecar the effective date is the image's own");
    fs::write(
        format!("{png_text}.xmp"),
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Titre</rdf:li></rdf:Alt></dc:title></rdf:Description></rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>",
    )
    .unwrap();
    assert!(Path::new(&format!("{png_text}.xmp")).is_file(), "the metadata went to the sidecar");
    // What the write commands do in their own UPDATE: `modified` untouched, `effective_modified` = later of the image's and the sidecar's mtime.
    let recorded = effective_modified_millis(Path::new(&png_text), image_date);
    conn.execute("UPDATE photos SET effective_modified = ?1 WHERE path = ?2", params![recorded, &png_text]).unwrap();
    assert!(recorded > image_date, "the sidecar is newer than the back-dated image");
    assert_eq!(dates(&conn), (image_date, recorded), "modified is untouched, effective_modified follows the sidecar");
    let after = sync_library(&pool, &[]).unwrap();
    assert!(after.added.is_empty() && after.updated.is_empty() && after.removed.is_empty(), "the sync must not read a photo whose sidecar already matches effective_modified: {:?}", after.updated);
    assert_eq!(dates(&conn), (image_date, recorded), "the sync leaves both dates as they were");

    // External sidecar modification (image untouched, effective_modified not updated in DB):
    // sync detects it in RAM without extra stat on JPEGs and re-reads the updated metadata.
    let sidecar_path = PathBuf::from(format!("{png_text}.xmp"));
    fs::write(
        &sidecar_path,
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Titre externe</rdf:li></rdf:Alt></dc:title></rdf:Description></rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>",
    )
    .unwrap();
    // Ensure strictly newer mtime than `recorded` regardless of filesystem timestamp granularity.
    let future = std::time::SystemTime::now() + std::time::Duration::from_secs(10);
    fs::OpenOptions::new().write(true).open(&sidecar_path).unwrap().set_modified(future).unwrap();
    let external_sidecar = sync_library(&pool, &[]).unwrap();
    assert_eq!(external_sidecar.updated, full_paths(root, &["p.png"]), "external .xmp edit must be detected");
    let updated_title: String = conn.query_row("SELECT title FROM photos WHERE path = ?1", [&png_text], |r| r.get(0)).unwrap();
    assert_eq!(updated_title, "Titre externe");
    // Unchanged sidecar on next sync must not be re-read.
    let quiet = sync_library(&pool, &[]).unwrap();
    assert!(quiet.updated.is_empty(), "unchanged sidecar must not be re-read: {:?}", quiet.updated);

    // External sidecar deletion: sync detects effective_modified > modified with no sidecar on disk and re-reads.
    fs::remove_file(&sidecar_path).unwrap();
    let deleted_sidecar = sync_library(&pool, &[]).unwrap();
    assert_eq!(deleted_sidecar.updated, full_paths(root, &["p.png"]), "external .xmp deletion must be detected");
    let title_after_delete: String = conn.query_row("SELECT title FROM photos WHERE path = ?1", [&png_text], |r| r.get(0)).unwrap();
    assert_eq!(title_after_delete, "");
    assert_eq!(dates(&conn), (image_date, image_date));

    // Windows external case-only rename (`CASE.jpg` -> `case.jpg`): keeps the same photo id without creating duplicates.
    #[cfg(windows)]
    {
        let upper = root.join("CASE.jpg");
        fs::write(&upper, jpeg_bytes(16, 16)).unwrap();
        let upper_str = upper.to_string_lossy().to_string();
        assert_eq!(sync_library(&pool, &[]).unwrap().added, vec![upper_str.clone()]);
        let orig_id: i64 = conn.query_row("SELECT id FROM photos WHERE path = ?1", [&upper_str], |r| r.get(0)).unwrap();
        let count_before = photo_count(&pool);

        let lower = root.join("case.jpg");
        let lower_str = lower.to_string_lossy().to_string();
        fs::rename(&upper, &lower).unwrap();
        let renamed = sync_library(&pool, &[]).unwrap();
        assert!(renamed.added.is_empty() && renamed.removed.is_empty(), "case rename must not add/remove: {:?} {:?}", renamed.added, renamed.removed);
        assert_eq!(renamed.updated, vec![lower_str.clone()]);
        assert_eq!(photo_count(&pool), count_before, "no duplicate row created");
        let (new_id, new_filename): (i64, String) = conn
            .query_row("SELECT id, filename FROM photos WHERE path = ?1", [&lower_str], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!((new_id, new_filename.as_str()), (orig_id, "case.jpg"));
    }

    // Crash-leftover temporary items (.photoboggan-backup-*, .photoboggan-resize-*.tmp, *.photoboggan-*-*.tmp.xmp) are reported
    // without descending into backup directories or indexing hidden originals.
    let backup_dir = root.join(".photoboggan-backup-999-1");
    fs::create_dir(&backup_dir).unwrap();
    fs::write(backup_dir.join("orig.jpg"), jpeg_bytes(16, 16)).unwrap();
    let resize_tmp = root.join(".photoboggan-resize-999-1.tmp");
    fs::write(&resize_tmp, b"tmp").unwrap();
    let sidecar_tmp = root.join("a.cr2.photoboggan-999-1.tmp.xmp");
    fs::write(&sidecar_tmp, b"<x/>").unwrap();
    let leftovers = sync_library(&pool, &[]).unwrap();
    assert!(leftovers.added.is_empty(), "backup folder photo must not be indexed: {:?}", leftovers.added);
    assert_eq!(leftovers.temp_leftovers_total, 3);
    let reported = sorted(leftovers.temp_leftovers);
    assert_eq!(
        reported,
        sorted(vec![
            backup_dir.to_string_lossy().into_owned(),
            resize_tmp.to_string_lossy().into_owned(),
            sidecar_tmp.to_string_lossy().into_owned(),
        ])
    );
    fs::remove_dir_all(&backup_dir).unwrap();
    fs::remove_file(&resize_tmp).unwrap();
    fs::remove_file(&sidecar_tmp).unwrap();
}

/// Sets the modification date of `path` one hour back.
fn backdate(path: &Path) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600)).unwrap();
}

/// Reads `path` and stores it like a scan does (`store_read_batch`), returning its size and modification date.
fn read_and_store(pool: &DbPool, path: &Path) -> (i64, i64) {
    let metadata = fs::metadata(path).unwrap();
    let (size, modified) = (metadata.len() as i64, modified_millis(&metadata));
    let path_text = path.to_string_lossy().to_string();
    let read = read_photo(&path_text, size, modified).unwrap();
    store_read_batch(&pool.get().unwrap(), &[read]).unwrap();
    (size, modified)
}

/// A paused scan resumes by skipping only the files of its folder read since it first started, and only while they are unchanged.
#[test]
fn resumed_scan_skips_only_files_read_since_its_start_and_unchanged() {
    let (_catalog, pool) = temp_catalog();
    let photos = tempfile::tempdir().unwrap();
    let root = photos.path().join("root");
    fs::create_dir(&root).unwrap();
    let (before, read, other) = (root.join("before.jpg"), root.join("read.jpg"), photos.path().join("other.jpg"));
    for path in [&before, &read, &other] { fs::write(path, jpeg_bytes(16, 16)).unwrap(); }

    read_and_store(&pool, &before); // read by an earlier scan
    std::thread::sleep(std::time::Duration::from_millis(5));
    let since = now_millis();
    let (size, modified) = read_and_store(&pool, &read); // read by the scan being resumed
    read_and_store(&pool, &other); // read since, but outside the scanned folder

    let conn = pool.get().unwrap();
    let done = read_since(&conn, &root.to_string_lossy(), since).unwrap();
    assert_eq!(sorted(done.keys().cloned().collect()), vec![read.to_string_lossy().to_string()]);
    let read_text = read.to_string_lossy().to_string();
    assert!(already_read(&done, &read_text, size, modified));
    // Changed since its read (size or date): read again.
    assert!(!already_read(&done, &read_text, size + 1, modified));
    assert!(!already_read(&done, &read_text, size, modified + 1));
    assert!(!already_read(&done, &before.to_string_lossy(), size, modified));
    // A scan that starts later has read nothing yet.
    assert!(read_since(&conn, &root.to_string_lossy(), now_millis() + 1000).unwrap().is_empty());

    // Recording a modification date without reading the file (sync baseline) does not mark it read.
    conn.execute("UPDATE photos SET scanned_at = 0 WHERE path = ?1", [&read_text]).unwrap();
    store_modified(&conn, &[(read_text.clone(), modified)]).unwrap();
    assert!(read_since(&conn, &root.to_string_lossy(), since).unwrap().is_empty());
}

fn synthetic_read_photo(path: &str, width: i32, height: i32, file_size: i64, title: &str) -> ReadPhoto {
    ReadPhoto {
        photo: Photo {
            id: 0,
            path: path.to_string(),
            filename: Path::new(path).file_name().unwrap().to_string_lossy().into_owned(),
            date_taken: String::new(),
            aperture: String::new(),
            shutter_speed: String::new(),
            iso: 0,
            focal_length: String::new(),
            manufacturer: String::new(),
            camera_model: String::new(),
            lens_model: String::new(),
            width,
            height,
            file_size,
            rating: 0,
            color_flag: "none".to_string(),
            pick_flag: "none".to_string(),
            keywords: String::new(),
            title: title.to_string(),
            caption: String::new(),
            gps_lat: None,
            gps_lon: None,
            flash: None,
            modified: 1000,
            effective_modified: 2000,
            created: 500,
            orientation: 6,
            view_fix: 1,
            author: String::new(),
            copyright: String::new(),
            credit: String::new(),
            usage_terms: String::new(),
            author_email: String::new(),
        },
        modified: 1000,
        created: 500,
        effective_modified: 2000,
        keyword_paths: vec![vec!["Places".to_string(), "France".to_string(), "Paris".to_string()]],
        faces: crate::faces::PhotoFaces {
            orientation: 6,
            view_fix: 1,
            regions: Some(vec![crate::faces::FaceRegion {
                name: Some("Alice".to_string()),
                x: 0.1,
                y: 0.2,
                w: 0.3,
                h: 0.3,
            }]),
        },
        read_epoch: crate::exiftool::write_epoch(),
    }
}

/// Verifies single-pass storage (orientation, view_fix, dates, created preservation, keywords, faces, geometry review)
/// and rollback + `file_size = -1` marking on mid-batch failure.
#[test]
fn store_read_batch_is_atomic_persists_all_fields_and_marks_failed_rescan() {
    let (_catalog, pool) = temp_catalog();
    let conn = pool.get().unwrap();

    // 1. Single-pass insert with orientation, view_fix, dates, hierarchical keywords, and faces.
    let mut a = synthetic_read_photo("C:/Photos/a.jpg", 400, 200, 1234, "before");
    let mut b = synthetic_read_photo("C:/Photos/b.jpg", 400, 200, 5678, "b");
    b.faces.regions = None;
    store_read_batch(&conn, &[a, b]).unwrap();

    let (id_a, orient, view_fix, modified, created, effective, scanned_at): (i64, i64, i64, i64, i64, i64, i64) = conn
        .query_row(
            "SELECT id, orientation, view_fix, modified, created, effective_modified, scanned_at FROM photos WHERE path = 'C:/Photos/a.jpg'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
        )
        .unwrap();
    assert_eq!((orient, view_fix, modified, created, effective), (6, 1, 1000, 500, 2000));
    assert!(scanned_at > 0);
    let kw_count: i64 = conn.query_row("SELECT COUNT(*) FROM photo_keywords WHERE photo_id = ?1", [id_a], |r| r.get(0)).unwrap();
    let node_count: i64 = conn.query_row("SELECT COUNT(*) FROM keyword_nodes", [], |r| r.get(0)).unwrap();
    let face_count: i64 = conn.query_row("SELECT COUNT(*) FROM faces WHERE photo_id = ?1", [id_a], |r| r.get(0)).unwrap();
    assert_eq!((kw_count, node_count, face_count), (1, 3, 1));

    // 2. Rescan with created == 0 preserves existing non-zero created; geometry change marks photo_face_scans.needs_review.
    conn.execute("INSERT INTO photo_face_scans (photo_id, detector_id, scanned_at, width, height, needs_review) VALUES (?1, 'test', 1, 400, 200, 0)", [id_a]).unwrap();
    a = synthetic_read_photo("C:/Photos/a.jpg", 200, 400, 1234, "before");
    a.created = 0;
    a.faces.regions = None;
    store_read_batch(&conn, &[a]).unwrap();
    let (created_after, needs_review): (i64, i64) = conn
        .query_row(
            "SELECT p.created, s.needs_review FROM photos p JOIN photo_face_scans s ON s.photo_id = p.id WHERE p.id = ?1",
            [id_a],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((created_after, needs_review), (500, 1));

    // 3. Mid-batch error: transaction rolls back all writes, and pre-existing rows in the batch are marked file_size = -1.
    conn.execute_batch("CREATE TEMP TRIGGER fail_faces BEFORE INSERT ON faces BEGIN SELECT RAISE(ABORT, 'boom'); END;").unwrap();
    let mut a_rescan = synthetic_read_photo("C:/Photos/a.jpg", 400, 200, 9999, "after");
    a_rescan.keyword_paths = vec![vec!["NewKeyword".to_string()]];
    a_rescan.faces.regions = None;
    let c_new = synthetic_read_photo("C:/Photos/c.jpg", 400, 200, 4321, "c");
    assert!(store_read_batch(&conn, &[a_rescan, c_new]).is_err());

    // c.jpg must not exist (rolled back); a.jpg keeps its previous title and keyword, but gets file_size = -1 for rescan.
    assert_eq!(conn.query_row::<i64, _, _>("SELECT COUNT(*) FROM photos WHERE path = 'C:/Photos/c.jpg'", [], |r| r.get(0)).unwrap(), 0);
    let (title_a, size_a): (String, i64) = conn
        .query_row("SELECT title, file_size FROM photos WHERE path = 'C:/Photos/a.jpg'", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!((title_a.as_str(), size_a), ("before", -1));
    let has_new_kw: i64 = conn.query_row("SELECT COUNT(*) FROM keyword_nodes WHERE name_key = 'newkeyword'", [], |r| r.get(0)).unwrap();
    assert_eq!(has_new_kw, 0);
}

#[test]
fn is_definitely_missing_double_checks_under_path_lock() {
    let dir = tempfile::tempdir().unwrap();
    let present = dir.path().join("present.jpg");
    fs::write(&present, b"jpeg").unwrap();
    assert!(!is_definitely_missing(&present.to_string_lossy()));

    let gone = dir.path().join("gone.jpg");
    assert!(is_definitely_missing(&gone.to_string_lossy()));

    // Simulate a transient NotFound while an ExifTool write holds `path_lock` and restores the file before releasing it.
    let transient = dir.path().join("transient.jpg");
    let transient_str = transient.to_string_lossy().into_owned();
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let writer = std::thread::spawn({
        let transient = transient.clone();
        move || {
            let _guard = crate::exiftool::path_lock(&transient);
            locked_tx.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(40));
            fs::write(&transient, b"restored").unwrap();
        }
    });
    locked_rx.recv().unwrap();
    assert!(!is_definitely_missing(&transient_str), "file restored under path_lock must not be reported missing");
    writer.join().unwrap();
}

#[test]
fn store_read_batch_skips_items_written_since_read_epoch() {
    let (_catalog, pool) = temp_catalog();
    let conn = pool.get().unwrap();
    // Unique paths so parallel tests sharing global `RECENT_WRITES` never collide.
    let path_a = "C:/Photos/epoch_guard_a.jpg";
    let path_b = "C:/Photos/epoch_guard_b.jpg";

    let initial = synthetic_read_photo(path_a, 400, 200, 1234, "fresh-from-write");
    store_read_batch(&conn, &[initial]).unwrap();

    let stale_epoch = crate::exiftool::write_epoch();
    crate::exiftool::record_path_write(Path::new(path_a));

    let mut stale_a = synthetic_read_photo(path_a, 400, 200, 1234, "stale-from-sync");
    stale_a.read_epoch = stale_epoch;
    let mut fresh_b = synthetic_read_photo(path_b, 400, 200, 5678, "new-b");
    fresh_b.read_epoch = stale_epoch;

    store_read_batch(&conn, &[stale_a, fresh_b]).unwrap();

    let title_a: String = conn.query_row("SELECT title FROM photos WHERE path = ?1", [path_a], |r| r.get(0)).unwrap();
    let title_b: String = conn.query_row("SELECT title FROM photos WHERE path = ?1", [path_b], |r| r.get(0)).unwrap();
    assert_eq!(title_a, "fresh-from-write", "stale sync read must not overwrite newer write");
    assert_eq!(title_b, "new-b", "unwritten sibling in the same batch must still be stored");
}

#[test]
fn read_photo_rejects_sidecar_changed_during_read() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("photo.png");
    fs::write(&png, png_bytes(16, 16)).unwrap();
    let meta = fs::metadata(&png).unwrap();
    let (size, modified) = (meta.len() as i64, modified_millis(&meta));
    let png_str = png.to_string_lossy().into_owned();
    let xmp = dir.path().join("photo.png.xmp");

    // 1. Sidecar created mid-read -> rejected.
    let err = read_photo_with(&png_str, size, modified, |source| {
        fs::write(&xmp, "<x:xmpmeta/>").unwrap();
        crate::exif::read_exif(source)
    })
    .err()
    .expect("sidecar creation during read must fail");
    assert!(err.contains("sidecar changed"), "{err}");

    // 2. Existing sidecar modified mid-read -> rejected.
    let err = read_photo_with(&png_str, size, modified, |source| {
        fs::write(&xmp, "<x:xmpmeta>updated content</x:xmpmeta>").unwrap();
        crate::exif::read_exif(source)
    })
    .err()
    .expect("sidecar modification during read must fail");
    assert!(err.contains("sidecar changed"), "{err}");

    // 3. Stable sidecar -> succeeds.
    assert!(read_photo(&png_str, size, modified).is_ok());
}

#[test]
fn case_rename_helpers_preserve_photo_id_without_duplicates() {
    let (_catalog, pool) = temp_catalog();
    let conn = pool.get().unwrap();
    let old_path = "D:/Photos/IMG_001.JPG";
    let new_path = "D:/Photos/img_001.jpg";
    let orig_id = insert_photo(&conn, old_path);

    let mut known: HashMap<String, KnownPhoto> = HashMap::new();
    known.insert(old_path.to_string(), KnownPhoto { file_size: 100, modified: 1000, effective_modified: 1000, seen: false });
    let mut known_lower: HashMap<String, String> = HashMap::new();
    known_lower.insert(old_path.to_lowercase(), old_path.to_string());

    let matched = resolve_case_rename(&mut known, &mut known_lower, new_path);
    assert!(matches!(
        matched,
        CaseRenameMatch::Renamed { ref old_path, file_size: 100, modified: 1000 } if old_path == "D:/Photos/IMG_001.JPG"
    ));
    assert!(known.get(new_path).is_some_and(|e| e.seen));
    assert!(!known.contains_key(old_path));
    // Visiting again returns AlreadySeen.
    assert!(matches!(resolve_case_rename(&mut known, &mut known_lower, new_path), CaseRenameMatch::AlreadySeen));

    apply_case_renames(&conn, &[(old_path.to_string(), new_path.to_string())]).unwrap();
    assert_eq!(photo_count(&pool), 1);
    let (id_after, filename_after): (i64, String) = conn
        .query_row("SELECT id, filename FROM photos WHERE path = ?1", [new_path], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!((id_after, filename_after.as_str()), (orig_id, "img_001.jpg"));
}

#[test]
fn xmp_lookup_key_matches_uppercase_and_lowercase_xmp_extension() {
    assert_eq!(
        xmp_lookup_key(Path::new("/Photos/Trip/IMG_001.JPG.XMP")),
        xmp_lookup_key(Path::new("/Photos/Trip/IMG_001.JPG.xmp"))
    );
    assert_eq!(
        xmp_lookup_key(Path::new("/Photos/Trip/IMG_001.XMP")),
        xmp_lookup_key(Path::new("/Photos/Trip/IMG_001.xmp"))
    );
}

#[test]
fn store_read_batch_with_cache_invalidates_thumbnail_on_orientation_change() {
    let (dir, pool) = temp_catalog();
    let album = dir.path().join("album");
    fs::create_dir_all(&album).unwrap();
    let jpg = album.join("photo.jpg");
    fs::write(&jpg, jpeg_bytes(16, 16)).unwrap();

    let cache_dirs = crate::ImageCacheDirs {
        thumbnails: dir.path().join("thumbnails"),
        raw_previews: dir.path().join("raw_previews"),
    };
    fs::create_dir_all(&cache_dirs.thumbnails).unwrap();
    fs::create_dir_all(&cache_dirs.raw_previews).unwrap();

    add_folder(&pool, &album.to_string_lossy()).unwrap();
    let meta = fs::metadata(&jpg).unwrap();
    let (size, modified) = (meta.len() as i64, modified_millis(&meta));
    let read = read_photo(&jpg.to_string_lossy(), size, modified).unwrap();
    {
        let conn = pool.get().unwrap();
        store_read_batch_with_cache(&conn, &[read], Some(&cache_dirs)).unwrap();
    }

    // Put a cached thumbnail and verify store_read_batch_with_cache invalidates it when orientation changes.
    let thumb = crate::thumbnail_cache_file(&cache_dirs.thumbnails, &jpg.to_string_lossy()).unwrap();
    fs::create_dir_all(thumb.parent().unwrap()).unwrap();
    fs::write(&thumb, b"cached-thumb").unwrap();
    let mut rotated = read_photo(&jpg.to_string_lossy(), size, modified).unwrap();
    rotated.photo.orientation = 6;
    rotated.faces.orientation = 6;
    {
        let conn = pool.get().unwrap();
        store_read_batch_with_cache(&conn, &[rotated], Some(&cache_dirs)).unwrap();
    }
    assert!(!thumb.exists(), "cached thumbnail must be invalidated when orientation changes");
}
