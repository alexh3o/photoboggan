//! Tests de l'effacement de la géolocalisation (geolocation.rs) : sauvegarde des coordonnées gardée à jour par les déclencheurs SQLite, refus
//! des photos dont le GPS de l'EXIF ne peut pas être effacé. L'écriture elle-même est testée dans tests/exif.rs (écriture interne).

use super::*;
use crate::test_support::*;

fn saved(conn: &rusqlite::Connection, photo_id: i64) -> bool {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM erased_locations WHERE photo_id = ?1)", [photo_id], |row| row.get(0)).unwrap()
}

fn save(conn: &rusqlite::Connection, photo_id: i64) {
    conn.execute("INSERT INTO erased_locations (photo_id, lat, lon, erased_at) VALUES (?1, 48.85, 2.35, 1)", [photo_id]).unwrap();
}

#[test]
fn saved_coordinates_follow_the_photo() {
    let (_dir, pool) = temp_catalog();
    let conn = pool.get().unwrap();
    let photo = insert_photo(&conn, "C:/Photos/a.jpg");

    // Effacement : coordonnées retirées de la photo, la sauvegarde reste.
    save(&conn, photo);
    conn.execute("UPDATE photos SET gps_lat = NULL, gps_lon = NULL WHERE id = ?1", [photo]).unwrap();
    assert!(saved(&conn, photo));
    // Photo déplacée ou renommée : la sauvegarde suit (même identifiant).
    conn.execute("UPDATE photos SET path = 'C:/Autres/b.jpg' WHERE id = ?1", [photo]).unwrap();
    assert!(saved(&conn, photo));
    // Coordonnées retrouvées (restauration, ou fichier géolocalisé par un autre logiciel puis relu) : sauvegarde supprimée.
    conn.execute("UPDATE photos SET gps_lat = 1.5, gps_lon = 2.5 WHERE id = ?1", [photo]).unwrap();
    assert!(!saved(&conn, photo));

    // Photo retirée du catalogue : sa sauvegarde aussi.
    save(&conn, photo);
    conn.execute("DELETE FROM photos WHERE id = ?1", [photo]).unwrap();
    assert!(!saved(&conn, photo));
}

#[test]
fn exif_gps_is_refused_when_it_cannot_be_erased() {
    let jpeg = Path::new("C:/Photos/a.jpg");
    let raw = Path::new("C:/Photos/a.cr2");
    // GPS only in XMP: always erasable.
    assert_eq!(erase_refusal(jpeg, false), None);
    assert_eq!(erase_refusal(raw, false), None);
    // GPS in EXIF: requires a format written directly (not a sidecar).
    assert_eq!(erase_refusal(jpeg, true), None);
    assert_eq!(erase_refusal(raw, true), Some("gps_in_exif_sidecar_format"));
    assert_eq!(erase_refusal(Path::new("C:/Photos/a.png"), true), Some("gps_in_exif_sidecar_format"));
}

#[test]
fn written_coordinates_must_be_read_back_from_the_file() {
    let paris = (48.8566, 2.3522);
    assert_eq!(gps_mismatch(paris, Some((48.856601, 2.352199))), None, "arrondis des formats tolérés");
    assert!(gps_mismatch(paris, Some((48.9, 2.3522))).is_some());
    assert!(gps_mismatch(paris, Some((48.8566, 2.4))).is_some());
    assert!(gps_mismatch(paris, None).is_some());
}

#[test]
fn gps_erasure_masked_by_sidecar_detects_sidecar_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let jpg = dir.path().join("geo.jpg");
    std::fs::write(&jpg, jpeg_bytes(16, 16)).unwrap();
    std::fs::write(
        dir.path().join("geo.jpg.xmp"),
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description xmlns:exif=\"http://ns.adobe.com/exif/1.0/\" exif:GPSLatitude=\"48,51.396N\" exif:GPSLongitude=\"2,21.132E\"/></rdf:RDF></x:xmpmeta>",
    )
    .unwrap();
    let full = crate::exif::read_exif(&jpg);
    assert!(verify_gps_write(None, full.gps).is_some());
    let conflict = crate::exif::detect_sidecar_conflict(&jpg, || {
        verify_gps_write(None, crate::exif::read_exif_without_sidecar(&jpg).gps).is_none()
    })
    .expect("sidecar conflict expected");
    assert_eq!(conflict.sidecar_name, "geo.jpg.xmp");
    assert!(!conflict.shared);
}

#[test]
fn write_one_marks_photo_for_resync_on_verification_or_db_failure() {
    let (dir, pool) = temp_catalog();
    let conn = pool.get().unwrap();
    let cache_dirs = crate::ImageCacheDirs {
        thumbnails: dir.path().join("thumbnails"),
        raw_previews: dir.path().join("raw_previews"),
    };
    std::fs::create_dir_all(&cache_dirs.thumbnails).unwrap();
    std::fs::create_dir_all(&cache_dirs.raw_previews).unwrap();

    let png = dir.path().join("geo.png");
    std::fs::write(&png, png_bytes(8, 8)).unwrap();
    let path = png.to_string_lossy().into_owned();
    let photo_id = insert_photo(&conn, &path);
    conn.execute("UPDATE photos SET file_size = 123 WHERE id = ?1", params![photo_id]).unwrap();

    // 1. Verification mismatch: writer writes an empty sidecar while coordinates were expected -> file_size = -1.
    let err = write_one_with(&conn, &cache_dirs, photo_id, &path, Some((48.8566, 2.3522)), |p, _guard, _| {
        std::fs::write(format!("{p}.xmp"), "<x:xmpmeta/>")
    })
    .unwrap_err();
    assert!(err.message.contains("coordonnées"), "{}", err.message);
    let size_after_mismatch: i64 = conn.query_row("SELECT file_size FROM photos WHERE id = ?1", params![photo_id], |r| r.get(0)).unwrap();
    assert_eq!(size_after_mismatch, -1);

    // 2. SQL UPDATE failure after verified write -> file_size = -1.
    conn.execute("UPDATE photos SET file_size = 123 WHERE id = ?1", params![photo_id]).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER fail_geo_update BEFORE UPDATE OF gps_lat ON photos BEGIN SELECT RAISE(ABORT, 'geo db failure'); END;",
    )
    .unwrap();
    let err = write_one_with(&conn, &cache_dirs, photo_id, &path, Some((48.8566, 2.3522)), |p, _guard, _| {
        std::fs::write(
            format!("{p}.xmp"),
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description xmlns:exif=\"http://ns.adobe.com/exif/1.0/\" exif:GPSLatitude=\"48.8566\" exif:GPSLongitude=\"2.3522\"/></rdf:RDF></x:xmpmeta>",
        )
    })
    .unwrap_err();
    assert!(err.message.contains("geo db failure"), "{}", err.message);
    let size_after_sql_err: i64 = conn.query_row("SELECT file_size FROM photos WHERE id = ?1", params![photo_id], |r| r.get(0)).unwrap();
    assert_eq!(size_after_sql_err, -1);
}

#[test]
fn sidecar_only_mode_refuses_erasing_exif_gps_on_jpeg() {
    let jpeg = Path::new("C:/Photos/a.jpg");
    assert_eq!(erase_refusal_for_mode(jpeg, true, true), Some("gps_in_exif_sidecar_only"));
    assert_eq!(erase_refusal_for_mode(jpeg, false, true), None);
    assert_eq!(erase_refusal_for_mode(jpeg, true, false), None);
    assert_eq!(erase_refusal_for_mode(Path::new("C:/Photos/a.cr2"), true, false), Some("gps_in_exif_sidecar_format"));
}
