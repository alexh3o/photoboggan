//! Tests of `face_detect.rs`: orientation conversions of face rectangles, and the shared defaults file (faceSettings, keys the frontend reads).

use super::*;

#[test]
fn orientation_round_trip() {
    let rect = [0.7116, 0.2423, 0.0995, 0.1441];
    for orientation in 1..=8 {
        let shown = orient_rect(rect, orientation);
        let back = orient_rect(shown, inverse_orientation(orientation));
        for index in 0..4 { assert!((back[index] - rect[index]).abs() < 1e-9, "orientation {orientation}"); }
    }
    // Orientation 8 (Explorateur Windows) : même zone que celle recalculée par digiKam après sa rotation des pixels.
    let shown = orient_rect(rect, 8);
    assert!((shown[0] - 0.2423).abs() < 1e-4 && (shown[1] - 0.1889).abs() < 1e-4);
}

/// The shared defaults file must stay parseable by both readers (comment-line stripping, then JSON).
fn defaults_json() -> serde_json::Value {
    let json: String = DEFAULTS_FILE.lines().filter(|line| !line.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    serde_json::from_str(&json).expect("src/defaults.jsonc is valid JSON once comment lines are dropped")
}

#[test]
fn default_face_settings_come_from_the_shared_file_and_are_in_range() {
    let defaults = FaceSettings::default();
    assert!((0.0..=500.0).contains(&defaults.min_size_permille));
    assert!((0.5..=1.0).contains(&defaults.min_confidence));
    assert!((0.0..=2000.0).contains(&defaults.min_sharpness));
    assert!((0.2..=1.0).contains(&defaults.auto_threshold));
    assert!((0.2..=1.0).contains(&defaults.suggestion_threshold));
    assert!(defaults.suggestion_threshold <= defaults.auto_threshold);
    assert!((0.0..=0.5).contains(&defaults.margin));
}

#[test]
fn the_defaults_file_has_every_key_the_frontend_reads() {
    let root = defaults_json();
    for key in [
        "sidebarVisible", "toolbarShowLabels", "thumbnailLayout", "thumbnailSize", "appLanguage", "checkUpdates",
        "faceReading", "slideshowDelay", "rawScope", "mapDefaultZoom", "selectionColor",
    ] {
        assert!(!root[key].is_null(), "missing default: {key}");
    }
}

#[test]
fn store_chunk_isolates_db_errors_with_savepoints() {
    let (_dir, pool) = crate::test_support::temp_catalog();
    let conn = pool.get().unwrap();
    let p1 = crate::test_support::insert_photo(&conn, "C:/photos/p1.jpg");
    let p2 = crate::test_support::insert_photo(&conn, "C:/photos/p2.jpg");
    let p3 = crate::test_support::insert_photo(&conn, "C:/photos/p3.jpg");
    // Fail p2 after `store_detections` has already inserted its face row to verify savepoint rollback of partial writes.
    conn.execute_batch(&format!(
        "CREATE TEMP TRIGGER fail_p2_scan BEFORE INSERT ON photo_face_scans WHEN NEW.photo_id = {p2}
         BEGIN SELECT RAISE(ABORT, 'simulated db failure'); END;"
    ))
    .unwrap();

    let make_target = |photo_id: i64, path: &str| Target { photo_id, path: path.into(), width: 1000, height: 1000, orientation: 1, modified: 1, needs_review: false };
    let make_analysis = || Analysis {
        faces: vec![MeasuredFace { rect: [0.1, 0.1, 0.2, 0.2], landmarks: [0.0; 10], score: 0.95, sharpness: 120.0, size_px: 200.0, size_percent: 20.0, embedding: None }],
        pending_embeddings: Vec::new(),
    };
    let chunk = vec![make_target(p1, "C:/photos/p1.jpg"), make_target(p2, "C:/photos/p2.jpg"), make_target(p3, "C:/photos/p3.jpg")];
    let results = vec![Ok(make_analysis()), Ok(make_analysis()), Ok(make_analysis())];
    let mut report = DetectionReport::default();
    let mut scanned_ids = Vec::new();
    store_chunk(&conn, &chunk, results, &FaceSettings::default(), &mut report, &mut scanned_ids).unwrap();

    assert_eq!((report.scanned, report.faces, scanned_ids), (2, 2, vec![p1, p3]));
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].path, "C:/photos/p2.jpg");
    assert!(report.failed[0].error.contains("simulated db failure"));
    let count_faces = |pid: i64| -> i64 { conn.query_row("SELECT COUNT(*) FROM faces WHERE photo_id = ?1", [pid], |r| r.get(0)).unwrap() };
    let count_scans = |pid: i64| -> i64 { conn.query_row("SELECT COUNT(*) FROM photo_face_scans WHERE photo_id = ?1", [pid], |r| r.get(0)).unwrap() };
    assert_eq!((count_faces(p1), count_scans(p1)), (1, 1));
    assert_eq!((count_faces(p2), count_scans(p2)), (0, 0));
    assert_eq!((count_faces(p3), count_scans(p3)), (1, 1));
}
