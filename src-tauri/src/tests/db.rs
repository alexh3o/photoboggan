//! Tests du catalogue SQLite (db.rs) : mode WAL, mise à niveau idempotente, dossiers suivis, pagination.

use super::*;
use crate::test_support::*;

fn count(conn: &rusqlite::Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn names(photos: Vec<Photo>) -> Vec<String> {
    let mut names: Vec<String> = photos.into_iter().map(|photo| photo.filename).collect();
    names.sort();
    names
}

#[test]
fn catalog_uses_wal_and_reopens_without_losing_data() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("catalog.db").to_string_lossy().to_string();
    {
        let pool = crate::init_catalog(&file).expect("init db");
        let conn = pool.get().unwrap();
        let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0)).unwrap();
        assert_eq!(mode.to_lowercase(), "wal");
        insert_photo(&conn, "C:/Photos/a.jpg");
    }
    // Reopening replays idempotent ALTER TABLE ... ADD COLUMN migrations without panicking or losing data.
    let pool = crate::init_catalog(&file).expect("reopen db");
    let conn = pool.get().unwrap();
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM photos"), 1);
}

#[test]
fn old_catalog_without_recent_columns_is_upgraded() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("old.db");
    {
        let conn = rusqlite::Connection::open(&file).unwrap();
        conn.execute_batch(
            "CREATE TABLE folders (id INTEGER PRIMARY KEY AUTOINCREMENT, path TEXT UNIQUE NOT NULL);
             CREATE TABLE photos (id INTEGER PRIMARY KEY AUTOINCREMENT, path TEXT UNIQUE, filename TEXT, date_taken TEXT, aperture TEXT, shutter_speed TEXT,
                iso INTEGER, focal_length TEXT, manufacturer TEXT, camera_model TEXT, width INTEGER, height INTEGER, file_size INTEGER,
                rating INTEGER DEFAULT 0, color_flag TEXT DEFAULT 'none');
             INSERT INTO photos (path, filename, rating) VALUES ('C:/Photos/old.jpg', 'old.jpg', 4);",
        )
        .unwrap();
    }
    let pool = crate::init_catalog(&file.to_string_lossy()).expect("upgrade old db");
    let photos = get_photos(&pool, 0, 10, None, true).unwrap();
    assert_eq!(photos.len(), 1);
    assert_eq!((photos[0].rating, photos[0].pick_flag.as_str(), photos[0].keywords.as_str()), (4, "none", ""));
}

#[test]
fn rows_with_null_columns_are_never_dropped_from_the_list() {
    let (_dir, pool) = temp_catalog();
    let conn = pool.get().unwrap();
    for name in ["a", "b", "c"] { insert_photo(&conn, &format!("C:/Photos/{name}.jpg")); }
    assert_eq!(get_photos(&pool, 0, 10, None, true).unwrap().len(), 3);
    // Pagination : pages disjointes qui couvrent tout, dans un ordre stable.
    let first = get_photos(&pool, 0, 2, None, true).unwrap();
    let second = get_photos(&pool, 2, 2, None, true).unwrap();
    assert_eq!((first.len(), second.len()), (2, 1));
    assert!(first.iter().all(|a| second.iter().all(|b| a.id != b.id)));
}

#[test]
fn folder_filter_respects_recursion_and_neighbour_names() {
    let (_dir, pool) = temp_catalog();
    let conn = pool.get().unwrap();
    for path in ["C:/Photo/a.jpg", "C:/Photo/sub/b.jpg", "C:/Photo2/c.jpg"] { insert_photo(&conn, path); }
    assert_eq!(names(get_photos(&pool, 0, 10, Some("C:/Photo".into()), false).unwrap()), ["a.jpg"]);
    assert_eq!(names(get_photos(&pool, 0, 10, Some("C:\\Photo\\".into()), true).unwrap()), ["a.jpg", "b.jpg"]);
}

#[test]
fn folder_counts_are_direct_per_folder_and_normalised() {
    let (_dir, pool) = temp_catalog();
    {
        let conn = pool.get().unwrap();
        // Photos et vidéos comptées ensemble ; séparateurs Windows et POSIX regroupés ; « Photo2 » n'est pas un voisin à confondre avec « Photo ».
        for path in ["C:/Photo/a.jpg", "C:\\Photo\\b.mp4", "C:/Photo/sub/c.jpg", "C:/Photo/sub/deep/d.jpg", "C:/Photo2/e.jpg"] { insert_photo(&conn, path); }
    }
    let counts = get_folder_counts(&pool).unwrap();
    let get = |dir: &str| counts.get(dir).copied();
    assert_eq!((get("C:/Photo"), get("C:/Photo/sub"), get("C:/Photo/sub/deep"), get("C:/Photo2")), (Some(2), Some(1), Some(1), Some(1)));
    assert_eq!(counts.len(), 4);
}

#[test]
fn folder_list_covers_folders_beyond_the_photo_page() {
    // The interface loads a capped page of the most recent photos but builds its folder tree from `get_folder_counts`:
    // a folder whose photos are all older than the page must still be listed, with its full count.
    let (_dir, pool) = temp_catalog();
    {
        let conn = pool.get().unwrap();
        for (path, date) in [("C:/Photos/2024/a.jpg", "2024:01:01 10:00:00"), ("C:/Photos/2024/b.jpg", "2024:01:02 10:00:00"),
                             ("C:/Photos/2014/old1.jpg", "2014:01:01 10:00:00"), ("C:/Photos/2014/old2.jpg", "2014:01:02 10:00:00")] {
            let id = insert_photo(&conn, path);
            conn.execute("UPDATE photos SET date_taken = ?1 WHERE id = ?2", rusqlite::params![date, id]).unwrap();
        }
    }
    let page = get_photos(&pool, 0, 2, None, true).unwrap();
    assert!(page.iter().all(|photo| photo.path.contains("/2024/")), "the page holds only the most recent photos");
    let counts = get_folder_counts(&pool).unwrap();
    assert_eq!((counts.get("C:/Photos/2024").copied(), counts.get("C:/Photos/2014").copied()), (Some(2), Some(2)));
}

/// Catalogue for the sort tests: three dated photos, one without date, one with an empty date, one in another folder.
fn sort_catalog() -> (tempfile::TempDir, DbPool) {
    let (dir, pool) = temp_catalog();
    {
        let conn = pool.get().unwrap();
        for (path, date, modified) in [("C:/P/b2010.jpg", Some("2010:05:01 10:00:00"), 3), ("C:/P/a2000.jpg", Some("2000:01:01 10:00:00"), 1),
                                       ("C:/P/c2020.jpg", Some("2020:01:01 10:00:00"), 2), ("C:/P/nodate.jpg", None, 0),
                                       ("C:/P/zero.jpg", Some("0000:00:00 00:00:00"), 5), ("C:/Q/q2015.jpg", Some("2015:01:01 10:00:00"), 4)] {
            let id = insert_photo(&conn, path);
            conn.execute("UPDATE photos SET date_taken = ?1, modified = ?2 WHERE id = ?3", rusqlite::params![date, modified, id]).unwrap();
        }
    }
    (dir, pool)
}

fn ordered(photos: Vec<Photo>) -> Vec<String> {
    photos.into_iter().map(|photo| photo.filename).collect()
}

#[test]
fn capped_list_follows_the_interface_sort_with_undated_photos_last() {
    let (_dir, pool) = sort_catalog();
    let folder = || Some("C:/P".to_string());
    // Ascending by date: a capped list starts with the OLDEST photos (the bug: it used to hold the newest ones, merely reversed).
    assert_eq!(ordered(get_photos_sorted(&pool, 0, 2, folder(), true, "taken", true).unwrap()), ["a2000.jpg", "b2010.jpg"]);
    // Undated and empty dates (0000:00:00) come last in both directions.
    let ascending = ordered(get_photos_sorted(&pool, 0, 10, folder(), true, "taken", true).unwrap());
    assert_eq!(ascending[..3], ["a2000.jpg", "b2010.jpg", "c2020.jpg"]);
    let descending = ordered(get_photos_sorted(&pool, 0, 10, folder(), true, "taken", false).unwrap());
    assert_eq!(descending[..3], ["c2020.jpg", "b2010.jpg", "a2000.jpg"]);
    for list in [&ascending, &descending] {
        let mut tail = list[3..].to_vec();
        tail.sort();
        assert_eq!(tail, ["nodate.jpg", "zero.jpg"]);
    }
    // Pages across the dated / undated boundary: disjoint and complete.
    let pages: Vec<String> = (0..3).flat_map(|page| ordered(get_photos_sorted(&pool, page * 2, 2, folder(), true, "taken", true).unwrap())).collect();
    assert_eq!(pages, ascending);
    assert!(get_photos_sorted(&pool, 10, 2, folder(), true, "taken", true).unwrap().is_empty());
    // Modification date (missing = 0, last) and name.
    assert_eq!(ordered(get_photos_sorted(&pool, 0, 10, folder(), true, "modified", true).unwrap()), ["a2000.jpg", "c2020.jpg", "b2010.jpg", "zero.jpg", "nodate.jpg"]);
    assert_eq!(ordered(get_photos_sorted(&pool, 0, 2, folder(), true, "name", false).unwrap()), ["zero.jpg", "nodate.jpg"]);
    // Without a folder, the whole catalogue; the default query keeps newest first.
    assert_eq!(ordered(get_photos(&pool, 0, 2, None, true).unwrap()), ["c2020.jpg", "q2015.jpg"]);
}

#[test]
fn photo_count_matches_the_uncapped_list() {
    let (_dir, pool) = sort_catalog();
    let none = PhotoPrefilter::default();
    assert_eq!(count_photos(&pool, None, true, &none).unwrap(), 6);
    assert_eq!(count_photos(&pool, Some("C:\\P\\".into()), false, &none).unwrap(), 5);
    assert_eq!(count_photos(&pool, Some("C:/P".into()), true, &none).unwrap(), 5);
    assert_eq!(count_photos(&pool, Some("C:/".into()), false, &none).unwrap(), 0);
    assert_eq!(count_photos(&pool, Some("C:/".into()), true, &none).unwrap(), 6);
}

/// Prefilter catalogue: each photo differs from `base.jpg` by one field, so each filter is checked on its own.
fn prefilter_catalog() -> (tempfile::TempDir, DbPool) {
    let (dir, pool) = temp_catalog();
    {
        let conn = pool.get().unwrap();
        for (name, set) in [
            ("base.jpg", ""),
            ("rated3.jpg", "rating = 3"),
            ("rated5.jpg", "rating = 5"),
            ("red.jpg", "color_flag = 'red'"),
            ("emptyflag.jpg", "color_flag = '', pick_flag = ''"),
            ("picked.jpg", "pick_flag = 'picked'"),
            ("paris.jpg", "keywords = 'Voyage, Paris'"),
            ("old.jpg", "date_taken = '2001:06:01 10:00:00'"),
            ("oddformat.jpg", "date_taken = 'June 2001'"),
            ("gps.jpg", "gps_lat = 48.8, gps_lon = 2.3"),
        ] {
            let id = insert_photo(&conn, &format!("C:/P/{name}"));
            conn.execute("UPDATE photos SET date_taken = '2020:01:01 10:00:00', rating = 0 WHERE id = ?1", [id]).unwrap();
            if !set.is_empty() {
                conn.execute(&format!("UPDATE photos SET {set} WHERE id = ?1"), [id]).unwrap();
            }
        }
        let id_of = |name: &str| -> i64 { conn.query_row("SELECT id FROM photos WHERE filename = ?1", [name], |row| row.get(0)).unwrap() };
        // Person 7 on paris.jpg and old.jpg, person 8 on old.jpg only.
        for (photo, person) in [("paris.jpg", 7), ("old.jpg", 7), ("old.jpg", 8)] {
            conn.execute(
                "INSERT INTO faces (photo_id, x, y, w, h, origin, state, person_id) VALUES (?1, 0, 0, 0.1, 0.1, 'manual', 'confirmed', ?2)",
                rusqlite::params![id_of(photo), person],
            )
            .unwrap();
        }
    }
    (dir, pool)
}

fn matching(pool: &DbPool, filter: PhotoPrefilter) -> Vec<String> {
    let photos = get_photos_filtered(pool, 0, 100, Some("C:/P".into()), true, "taken", false, &filter).unwrap();
    assert_eq!(count_photos(pool, Some("C:/P".into()), true, &filter).unwrap(), photos.len() as i64, "count and list agree");
    names(photos)
}

#[test]
fn prefilter_keeps_what_the_interface_filters_would_keep() {
    let (_dir, pool) = prefilter_catalog();
    assert_eq!(matching(&pool, PhotoPrefilter::default()).len(), 10);
    assert_eq!(matching(&pool, PhotoPrefilter { rating_min: Some(3), ..Default::default() }), ["rated3.jpg", "rated5.jpg"]);
    assert_eq!(matching(&pool, PhotoPrefilter { rating_eq: Some(3), ..Default::default() }), ["rated3.jpg"]);
    assert_eq!(matching(&pool, PhotoPrefilter { unrated: true, ..Default::default() }).len(), 8);
    // Empty or missing labels count as "none", like `photo.color_flag || 'none'` in the interface.
    let colors = matching(&pool, PhotoPrefilter { colors: vec!["red".into(), "none".into()], ..Default::default() });
    assert_eq!(colors.len(), 10);
    assert_eq!(matching(&pool, PhotoPrefilter { colors: vec!["red".into()], ..Default::default() }), ["red.jpg"]);
    assert_eq!(matching(&pool, PhotoPrefilter { picks: vec!["picked".into()], ..Default::default() }), ["picked.jpg"]);
    assert!(matching(&pool, PhotoPrefilter { picks: vec!["none".into()], ..Default::default() }).contains(&"emptyflag.jpg".to_string()));
    assert_eq!(matching(&pool, PhotoPrefilter { keywords: vec!["Paris".into(), "Voyage".into()], ..Default::default() }), ["paris.jpg"]);
    // Years: a date in an unexpected format is kept (superset), the interface decides.
    assert_eq!(matching(&pool, PhotoPrefilter { year_from: Some(2000), year_to: Some(2005), ..Default::default() }), ["oddformat.jpg", "old.jpg"]);
    // Persons: all of them on the photo.
    assert_eq!(matching(&pool, PhotoPrefilter { persons: vec![7], ..Default::default() }), ["old.jpg", "paris.jpg"]);
    assert_eq!(matching(&pool, PhotoPrefilter { persons: vec![7, 8], ..Default::default() }), ["old.jpg"]);
    assert_eq!(matching(&pool, PhotoPrefilter { geolocated: Some(true), ..Default::default() }), ["gps.jpg"]);
    assert_eq!(matching(&pool, PhotoPrefilter { geolocated: Some(false), ..Default::default() }).len(), 9);
    // Combined filters: all of them.
    assert_eq!(matching(&pool, PhotoPrefilter { persons: vec![7], year_to: Some(2010), ..Default::default() }), ["old.jpg"]);
    // Missing date: keeps unusual formats (superset) plus null, empty and zeroed dates.
    {
        let conn = pool.get().unwrap();
        for (name, date) in [("null_date.jpg", None), ("empty_date.jpg", Some("")), ("zero_date.jpg", Some("0000:00:00 00:00:00"))] {
            let id = insert_photo(&conn, &format!("C:/P/{name}"));
            conn.execute("UPDATE photos SET date_taken = ?1 WHERE id = ?2", rusqlite::params![date, id]).unwrap();
        }
    }
    assert_eq!(
        matching(&pool, PhotoPrefilter { date_missing: true, ..Default::default() }),
        ["empty_date.jpg", "null_date.jpg", "oddformat.jpg", "zero_date.jpg"]
    );
}

/// Catalogue for the file, gear, shooting, folder and map filters: values written as the scanner stores them.
fn shooting_catalog() -> (tempfile::TempDir, DbPool) {
    let (dir, pool) = temp_catalog();
    {
        let conn = pool.get().unwrap();
        for (path, set) in [
            ("C:/P/IMG_0001.JPG", "manufacturer = 'Canon', camera_model = 'Canon EOS R5', lens_model = 'RF24-70mm F2.8 L', focal_length = '50 mm', aperture = 'f/2.8', shutter_speed = '1/250', iso = 400, flash = 1"),
            ("C:/P/DSC_0002.nef", "manufacturer = 'NIKON CORPORATION ', camera_model = 'D750', focal_length = '35.4 mm', aperture = 'F4,0', shutter_speed = '10/2500', iso = 100, flash = 0"),
            ("C:/P/Sub/clip.mp4", "focal_length = '', aperture = '', shutter_speed = '2', iso = 0"),
            ("C:\\P\\Sub\\Deep\\pano.jpg", "gps_lat = 48.8, gps_lon = 2.3, shutter_speed = '1/4000 s'"),
            ("C:/P/fiji.jpg", "gps_lat = -17.7, gps_lon = 179.5"),
        ] {
            let id = insert_photo(&conn, path);
            conn.execute(&format!("UPDATE photos SET {set} WHERE id = ?1"), [id]).unwrap();
        }
    }
    (dir, pool)
}

fn range(min: Option<f64>, max: Option<f64>) -> Option<ValueRange> {
    Some(ValueRange { min, max })
}

#[test]
fn prefilter_covers_file_gear_shooting_and_album_criteria() {
    let (_dir, pool) = shooting_catalog();
    let all = |filter: PhotoPrefilter| matching(&pool, filter);
    // File name (lowercase "contains"), extension (any case).
    assert_eq!(all(PhotoPrefilter { filenames: vec!["img_".into()], ..Default::default() }), ["IMG_0001.JPG"]);
    assert_eq!(all(PhotoPrefilter { extensions: vec!["jpg".into(), "nef".into()], ..Default::default() }).len(), 4);
    // Gear: the interface label ("NIKON CORPORATION D750", "Canon EOS R5") is part of "make model".
    assert_eq!(all(PhotoPrefilter { cameras: vec!["nikon corporation d750".into()], ..Default::default() }), ["DSC_0002.nef"]);
    assert_eq!(all(PhotoPrefilter { cameras: vec!["canon eos r5".into(), "d750".into()], ..Default::default() }).len(), 2);
    assert_eq!(all(PhotoPrefilter { lenses: vec!["24-70mm".into()], ..Default::default() }), ["IMG_0001.JPG"]);
    // Shooting values read like the interface: "35.4 mm", "F4,0", "10/2500" (= 1/250), "1/4000 s"; a missing value never matches.
    assert_eq!(all(PhotoPrefilter { focal: range(Some(34.5), Some(35.5)), ..Default::default() }), ["DSC_0002.nef"]);
    assert_eq!(all(PhotoPrefilter { aperture: range(Some(3.949), Some(4.051)), ..Default::default() }), ["DSC_0002.nef"]);
    assert_eq!(all(PhotoPrefilter { shutter: range(Some(0.004 * 0.99), Some(0.004 * 1.01)), ..Default::default() }), ["DSC_0002.nef", "IMG_0001.JPG"]);
    assert_eq!(all(PhotoPrefilter { shutter: range(None, Some(0.001)), ..Default::default() }), ["pano.jpg"]);
    assert_eq!(all(PhotoPrefilter { shutter: range(Some(1.0), None), ..Default::default() }), ["clip.mp4"]);
    assert_eq!(all(PhotoPrefilter { iso: range(Some(0.0), Some(200.0)), ..Default::default() }), ["DSC_0002.nef"]);
    assert_eq!(all(PhotoPrefilter { flash: Some(false), ..Default::default() }), ["DSC_0002.nef"]);
    // Album folder (lowercase, either separator) with and without subfolders.
    let folder = |recursive| Some(FolderCriterion { prefix: "c:/p/sub/".into(), recursive });
    assert_eq!(all(PhotoPrefilter { folder: folder(false), ..Default::default() }), ["clip.mp4"]);
    assert_eq!(all(PhotoPrefilter { folder: folder(true), ..Default::default() }), ["clip.mp4", "pano.jpg"]);
    // Map area, also across the antimeridian.
    let zone = |west, east| Some(MapZone { south: -90.0, north: 90.0, west, east });
    assert_eq!(all(PhotoPrefilter { map_zone: zone(0.0, 10.0), ..Default::default() }), ["pano.jpg"]);
    assert_eq!(all(PhotoPrefilter { map_zone: zone(170.0, -170.0), ..Default::default() }), ["fiji.jpg"]);
    // "Visible area only": photos with a position, including one placed on the map and not written yet.
    assert_eq!(all(PhotoPrefilter { positioned: true, ..Default::default() }), ["fiji.jpg", "pano.jpg"]);
    let clip: i64 = pool.get().unwrap().query_row("SELECT id FROM photos WHERE filename = 'clip.mp4'", [], |row| row.get(0)).unwrap();
    assert_eq!(all(PhotoPrefilter { positioned: true, pending_positions: vec![clip], ..Default::default() }), ["clip.mp4", "fiji.jpg", "pano.jpg"]);
    // Parent album criteria add up with the own ones.
    let parent = PhotoPrefilter { extensions: vec!["jpg".into()], ..Default::default() };
    assert_eq!(all(PhotoPrefilter { geolocated: Some(true), and: vec![parent], ..Default::default() }), ["fiji.jpg", "pano.jpg"]);
}

#[test]
fn prefilter_applies_before_the_cut() {
    // The bug it prevents: on a capped list, a filter matching only older photos found nothing.
    let (_dir, pool) = prefilter_catalog();
    let filter = PhotoPrefilter { persons: vec![8], ..Default::default() };
    assert_eq!(names(get_photos_filtered(&pool, 0, 1, None, true, "taken", false, &filter).unwrap()), ["old.jpg"]);
}

#[test]
fn removing_a_folder_keeps_photos_still_covered_and_neighbours() {
    let (_dir, pool) = temp_catalog();
    let outer = add_folder(&pool, "C:/Photo").unwrap();
    add_folder(&pool, "C:/Photo/sub").unwrap();
    add_folder(&pool, "C:/Photo2").unwrap();
    {
        let conn = pool.get().unwrap();
        for path in ["C:/Photo/a.jpg", "C:/Photo/sub/b.jpg", "C:/Photo2/c.jpg"] { insert_photo(&conn, path); }
    }
    remove_folder(&pool, outer, "C:/Photo").unwrap();
    // a.jpg n'est plus dans aucun dossier suivi ; b.jpg l'est encore (dossier imbriqué suivi) ; Photo2 n'est pas un sous-dossier de Photo.
    assert_eq!(names(get_photos(&pool, 0, 10, None, true).unwrap()), ["b.jpg", "c.jpg"]);
    assert_eq!(get_folders(&pool).len(), 2);
}

#[test]
fn removing_a_folder_matches_case_and_separators_and_handles_empty_folder() {
    let (_dir, pool) = temp_catalog();
    let outer = add_folder(&pool, r"C:\Photo").unwrap();
    add_folder(&pool, "C:/Photo/Sub").unwrap();
    add_folder(&pool, "C:/Photo2").unwrap();
    let empty = add_folder(&pool, "C:/Empty").unwrap();
    {
        let conn = pool.get().unwrap();
        for path in [
            "C:/Photo/a.jpg",
            "c:/photo/a_case.jpg",
            r"C:\Photo\Sub\b.jpg",
            r"C:\PHOTO\sub\b_case.jpg",
            "C:/Photo2/c.jpg",
        ] {
            insert_photo(&conn, path);
        }
    }
    remove_folder(&pool, outer, r"C:\Photo\").unwrap();
    // Case-insensitive on Windows/macOS (a_case.jpg removed; b_case.jpg still covered by C:/Photo/Sub),
    // case-sensitive on Linux (a_case.jpg and b_case.jpg do not match C:/Photo/ and stay untouched).
    #[cfg(any(windows, target_os = "macos"))]
    let expected = ["b.jpg", "b_case.jpg", "c.jpg"];
    #[cfg(not(any(windows, target_os = "macos")))]
    let expected = ["a_case.jpg", "b.jpg", "b_case.jpg", "c.jpg"];
    assert_eq!(names(get_photos(&pool, 0, 10, None, true).unwrap()), expected);
    assert_eq!(get_folders(&pool).len(), 3);

    // Removing a folder with no photos succeeds without touching the remaining catalogue.
    remove_folder(&pool, empty, "C:/Empty").unwrap();
    assert_eq!(names(get_photos(&pool, 0, 10, None, true).unwrap()), expected);
    assert_eq!(get_folders(&pool).len(), 2);
}

#[test]
fn adding_the_same_folder_twice_keeps_one_row() {
    let (_dir, pool) = temp_catalog();
    add_folder(&pool, "C:/Photo").unwrap();
    add_folder(&pool, "C:/Photo").unwrap();
    assert_eq!(get_folders(&pool).len(), 1);
}

#[test]
fn photos_are_read_back_by_id_in_chunks() {
    let (_dir, pool) = temp_catalog();
    let conn = pool.get().unwrap();
    for n in 0..1200 {
        insert_photo(&conn, &format!("C:/Photos/p{n}.jpg"));
    }
    let all: Vec<i64> = conn.prepare("SELECT id FROM photos").unwrap().query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect();
    // More ids than one query can hold, plus an unknown one that is simply left out.
    let mut wanted = all.clone();
    wanted.push(i64::MAX);
    let found = get_photos_by_ids(&pool, &wanted).unwrap();
    assert_eq!(found.len(), 1200);
    assert!(found.iter().all(|photo| all.contains(&photo.id)));
    assert!(get_photos_by_ids(&pool, &[]).unwrap().is_empty());
}

#[test]
fn photos_are_read_back_by_path_in_chunks() {
    let (_dir, pool) = temp_catalog();
    let conn = pool.get().unwrap();
    let paths: Vec<String> = (0..1200).map(|n| format!("C:/Photos/p{n}.jpg")).collect();
    for path in &paths {
        insert_photo(&conn, path);
    }
    // More paths than one query can hold, plus an unknown one that is simply left out.
    let mut wanted = paths.clone();
    wanted.push("C:/Photos/missing.jpg".to_string());
    let found = get_photos_by_paths(&pool, &wanted).unwrap();
    assert_eq!(found.len(), 1200);
    assert!(get_photos_by_paths(&pool, &[]).unwrap().is_empty());
}

/// The modification sort uses the later of `modified` (image file) and `effective_modified` (image or sidecar); rows read before the column
/// existed (effective = 0) keep sorting on `modified`, and photos without any date come last in both directions.
#[test]
fn modification_sort_uses_the_effective_date_and_falls_back_to_the_file_date() {
    let (_dir, pool) = temp_catalog();
    {
        let conn = pool.get().unwrap();
        for (name, modified, effective) in [("old.jpg", 10, 0), ("legacy.jpg", 20, 0), ("edited.png", 5, 30), ("stale.jpg", 40, 25), ("undated.jpg", 0, 0)] {
            let id = insert_photo(&conn, &format!("C:/P/{name}"));
            conn.execute("UPDATE photos SET modified = ?1, effective_modified = ?2 WHERE id = ?3", rusqlite::params![modified, effective, id]).unwrap();
        }
    }
    let folder = || Some("C:/P".to_string());
    // `edited.png`: only its sidecar changed (modified 5, effective 30). `stale.jpg`: the image was rewritten after the recorded effective date.
    assert_eq!(ordered(get_photos_sorted(&pool, 0, 10, folder(), true, "modified", false).unwrap()), ["stale.jpg", "edited.png", "legacy.jpg", "old.jpg", "undated.jpg"]);
    assert_eq!(ordered(get_photos_sorted(&pool, 0, 10, folder(), true, "modified", true).unwrap()), ["old.jpg", "legacy.jpg", "edited.png", "stale.jpg", "undated.jpg"]);
    // A capped list holds the right photos: the newest two, even though `edited.png` has the oldest image file.
    assert_eq!(ordered(get_photos_sorted(&pool, 0, 2, folder(), true, "modified", false).unwrap()), ["stale.jpg", "edited.png"]);
    // Both dates reach the interface unchanged (it applies the same rule on `photo.modified` / `photo.effective_modified`).
    let edited = get_photos_sorted(&pool, 0, 10, folder(), true, "name", true).unwrap().into_iter().find(|photo| photo.filename == "edited.png").unwrap();
    assert_eq!((edited.modified, edited.effective_modified), (5, 30));
}

#[test]
fn folder_queries_use_path_index_and_handle_prefix_boundaries() {
    let (_dir, pool) = temp_catalog();
    {
        let conn = pool.get().unwrap();
        for path in [
            "C:/Photo/a.jpg",
            "C:\\Photo\\sub\\b.jpg",
            "C:/Photo0/c.jpg",
            "C:/Photo-1/d.jpg",
            "C:/Photo.jpg",
            "C:/Photo2/e.jpg",
            "/root.jpg",
            "/sub/f.jpg",
            "0/other.jpg",
            "C:/Photos/Été/g.jpg",
            "C:/Photos/Été2/h.jpg",
        ] {
            insert_photo(&conn, path);
        }
    }

    // Boundary checks around '/' (0x2F) and '0' (0x30), POSIX root, and Unicode paths.
    let none = PhotoPrefilter::default();
    assert_eq!(names(get_photos_filtered(&pool, 0, 50, Some("C:/Photo".into()), false, "taken", false, &none).unwrap()), ["a.jpg"]);
    assert_eq!(names(get_photos_filtered(&pool, 0, 50, Some("C:/Photo".into()), true, "taken", false, &none).unwrap()), ["a.jpg", "b.jpg"]);
    assert_eq!(count_photos(&pool, Some("C:/Photo".into()), false, &none).unwrap(), 1);
    assert_eq!(count_photos(&pool, Some("C:/Photo".into()), true, &none).unwrap(), 2);

    assert_eq!(names(get_photos_filtered(&pool, 0, 50, Some("/".into()), false, "taken", false, &none).unwrap()), ["root.jpg"]);
    assert_eq!(names(get_photos_filtered(&pool, 0, 50, Some("/".into()), true, "taken", false, &none).unwrap()), ["f.jpg", "root.jpg"]);
    assert_eq!(names(get_photos_filtered(&pool, 0, 50, Some("C:/Photos/Été".into()), true, "taken", false, &none).unwrap()), ["g.jpg"]);

    // Planner verification: folder-filtered queries must use `idx_path_norm` and never walk `idx_date`.
    for (recursive, sort_key) in [(false, "taken"), (true, "taken"), (true, "modified"), (true, "name")] {
        let plan = explain_folder_query(&pool, Some("C:/Photo".into()), recursive, sort_key, false, &none, false).unwrap();
        let joined = plan.join(" | ");
        assert!(joined.contains("idx_path_norm"), "expected idx_path_norm for folder query ({recursive}, {sort_key}), got: {joined}");
        assert!(!joined.contains("idx_date"), "did not expect idx_date for folder query ({recursive}, {sort_key}), got: {joined}");
    }
    let count_plan = explain_folder_query(&pool, Some("C:/Photo".into()), true, "taken", false, &none, true).unwrap().join(" | ");
    assert!(count_plan.contains("idx_path_norm"), "expected idx_path_norm for folder count, got: {count_plan}");

    // Whole catalogue ("All photos", date sort): must keep using `idx_date`.
    let all_plan = explain_folder_query(&pool, None, true, "taken", false, &none, false).unwrap().join(" | ");
    assert!(all_plan.contains("idx_date"), "expected idx_date for whole-catalogue date sort, got: {all_plan}");
}

#[test]
fn prefilter_keywords_with_children_keeps_descendants_and_direct_matches() {
    let (_dir, pool) = temp_catalog();
    let conn = pool.get().unwrap();
    let direct = insert_photo(&conn, "C:/P/direct.jpg");
    let child = insert_photo(&conn, "C:/P/child.jpg");
    let grandchild = insert_photo(&conn, "C:/P/grandchild.jpg");
    let homonym = insert_photo(&conn, "C:/P/homonym.jpg");
    let _other = insert_photo(&conn, "C:/P/other.jpg");

    conn.execute("UPDATE photos SET keywords = 'Places' WHERE id = ?1", [direct]).unwrap();
    conn.execute("UPDATE photos SET keywords = 'France' WHERE id = ?1", [child]).unwrap();
    conn.execute("UPDATE photos SET keywords = 'Paris' WHERE id = ?1", [grandchild]).unwrap();
    conn.execute("UPDATE photos SET keywords = 'Paris' WHERE id = ?1", [homonym]).unwrap();

    let places = crate::keywords::ensure_node(&conn, 0, "Places").unwrap();
    let france = crate::keywords::ensure_node(&conn, places, "France").unwrap();
    let places_paris = crate::keywords::ensure_node(&conn, france, "Paris").unwrap();
    let people = crate::keywords::ensure_node(&conn, 0, "People").unwrap();
    let people_paris = crate::keywords::ensure_node(&conn, people, "Paris").unwrap();

    conn.execute("INSERT INTO photo_keywords (photo_id, keyword_id) VALUES (?1, ?2)", rusqlite::params![direct, places]).unwrap();
    conn.execute("INSERT INTO photo_keywords (photo_id, keyword_id) VALUES (?1, ?2)", rusqlite::params![child, france]).unwrap();
    conn.execute("INSERT INTO photo_keywords (photo_id, keyword_id) VALUES (?1, ?2)", rusqlite::params![grandchild, places_paris]).unwrap();
    conn.execute("INSERT INTO photo_keywords (photo_id, keyword_id) VALUES (?1, ?2)", rusqlite::params![homonym, people_paris]).unwrap();

    let filter = PhotoPrefilter { keywords_with_children: vec!["Places".into()], ..Default::default() };
    assert_eq!(matching(&pool, filter), ["child.jpg", "direct.jpg", "grandchild.jpg"]);
}

#[test]
fn photo_from_row_exposes_created_timestamp() {
    let (_dir, pool) = temp_catalog();
    {
        let conn = pool.get().unwrap();
        let dated = insert_photo(&conn, "C:/P/dated.jpg");
        insert_photo(&conn, "C:/P/unset.jpg");
        conn.execute("UPDATE photos SET created = 1700000000000 WHERE id = ?1", [dated]).unwrap();
    }
    let photos = get_photos_sorted(&pool, 0, 10, Some("C:/P".into()), true, "name", true).unwrap();
    assert_eq!(photos.iter().find(|p| p.filename == "dated.jpg").unwrap().created, 1_700_000_000_000);
    assert_eq!(photos.iter().find(|p| p.filename == "unset.jpg").unwrap().created, 0);
}

#[test]
fn photo_from_row_exposes_orientation() {
    let (_dir, pool) = temp_catalog();
    {
        let conn = pool.get().unwrap();
        let rotated = insert_photo(&conn, "C:/P/rotated.jpg");
        let bad = insert_photo(&conn, "C:/P/bad.jpg");
        conn.execute("UPDATE photos SET orientation = 6 WHERE id = ?1", [rotated]).unwrap();
        conn.execute("UPDATE photos SET orientation = 99 WHERE id = ?1", [bad]).unwrap();
    }
    let photos = get_photos_sorted(&pool, 0, 10, Some("C:/P".into()), true, "name", true).unwrap();
    assert_eq!(photos.iter().find(|p| p.filename == "rotated.jpg").unwrap().orientation, 6);
    assert_eq!(photos.iter().find(|p| p.filename == "bad.jpg").unwrap().orientation, 1);
}

#[test]
fn init_db_and_add_column_return_errors_without_panicking() {
    let dir = tempfile::tempdir().unwrap();

    // Non-SQLite file must return Err instead of panicking.
    let corrupt = dir.path().join("not_a_db.db");
    std::fs::write(&corrupt, b"this is definitely not a sqlite database").unwrap();
    assert!(crate::init_catalog(&corrupt.to_string_lossy()).is_err());

    // Invalid path (non-existent parent directory) must return Err instead of panicking.
    let missing_parent = dir.path().join("no_such_dir").join("catalog.db");
    assert!(crate::init_catalog(&missing_parent.to_string_lossy()).is_err());

    // add_column returns Err on a non-existent table and Ok(()) when the column already exists.
    let (_cat_dir, pool) = temp_catalog();
    let conn = pool.get().unwrap();
    assert!(add_column(&conn, "nonexistent_table", "col TEXT").is_err());
    assert!(add_column(&conn, "photos", "keywords TEXT NOT NULL DEFAULT ''").is_ok());
}

#[test]
fn pool_connections_configure_busy_timeout_and_cache_size() {
    let (_dir, pool) = temp_catalog();
    let conn = pool.get().unwrap();
    let busy_timeout: i64 = conn.query_row("PRAGMA busy_timeout", [], |row| row.get(0)).unwrap();
    let cache_size: i64 = conn.query_row("PRAGMA cache_size", [], |row| row.get(0)).unwrap();
    assert_eq!(busy_timeout, 5000);
    assert_eq!(cache_size, -16000);
}

fn explain_sql(conn: &rusqlite::Connection, sql: &str, args: &[&dyn rusqlite::ToSql]) -> String {
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let rows = stmt.query_map(args, |row| row.get::<_, String>(3)).unwrap();
    rows.map(Result::unwrap).collect::<Vec<_>>().join(" | ")
}

#[test]
fn query_plans_use_targeted_indexes() {
    let (_dir, pool) = temp_catalog();
    let conn = pool.get().unwrap();
    for idx in 0..200 {
        let id = insert_photo(&conn, &format!("C:/P/p{idx}.jpg"));
        conn.execute("UPDATE photos SET rating = ?1, color_flag = ?2 WHERE id = ?3", rusqlite::params![idx % 6, if idx % 10 == 0 { "red" } else { "none" }, id])
            .unwrap();
    }

    // `folder_range_sql` with table alias `p.path` uses `idx_path_norm` in both recursive and flat modes.
    let (start, end) = folder_bounds("C:/P");
    for recursive in [false, true] {
        let cond = folder_range_sql("p.path", recursive, 1, 2);
        let plan = explain_sql(&conn, &format!("SELECT p.id FROM photos p WHERE p.path IS NOT NULL AND {cond}"), &[&start, &end]);
        assert!(plan.contains("idx_path_norm"), "expected idx_path_norm for aliased query (recursive={recursive}), got: {plan}");
    }

    // Positive rating and non-"none" color_flag prefilters use `idx_rating` and `idx_flag`.
    for (label, filter, expected_idx) in [
        ("rating_eq", PhotoPrefilter { rating_eq: Some(3), ..Default::default() }, "idx_rating"),
        ("rating_min", PhotoPrefilter { rating_min: Some(4), ..Default::default() }, "idx_rating"),
        ("colors", PhotoPrefilter { colors: vec!["red".into()], ..Default::default() }, "idx_flag"),
    ] {
        let mut values = Vec::new();
        let cond = prefilter_condition(&filter, 0, &mut values);
        let refs: Vec<&dyn rusqlite::ToSql> = values.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
        let plan = explain_sql(&conn, &format!("SELECT COUNT(*) FROM photos WHERE {cond}"), &refs);
        assert!(plan.contains(expected_idx), "expected {expected_idx} for {label}, got: {plan}");
    }

    // `pending_face_writes` query uses partial index `idx_faces_dirty`.
    let dirty_plan = explain_sql(
        &conn,
        "SELECT p.id, p.path FROM photos p WHERE p.id IN (SELECT photo_id FROM faces WHERE dirty = 1 UNION SELECT photo_id FROM photo_face_writes) ORDER BY p.path",
        &[],
    );
    assert!(dirty_plan.contains("idx_faces_dirty"), "expected idx_faces_dirty, got: {dirty_plan}");

    // `idx_path` duplicate index must no longer exist.
    let has_idx_path: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'idx_path')", [], |row| row.get(0))
        .unwrap();
    assert!(!has_idx_path);
}

#[test]
fn photos_cleanup_children_trigger_deletes_rows_for_removed_photo_only() {
    let (_dir, pool) = temp_catalog();
    let conn = pool.get().unwrap();
    let kept = insert_photo(&conn, "C:/P/kept.jpg");
    let gone = insert_photo(&conn, "C:/P/gone.jpg");
    let kw = crate::keywords::ensure_node(&conn, 0, "Tag").unwrap();

    for photo_id in [kept, gone] {
        conn.execute("INSERT INTO photo_keywords (photo_id, keyword_id) VALUES (?1, ?2)", rusqlite::params![photo_id, kw]).unwrap();
        conn.execute("INSERT INTO faces (photo_id, x, y, w, h, origin, state) VALUES (?1, 0.1, 0.1, 0.2, 0.2, 'detected', 'unknown')", [photo_id]).unwrap();
        conn.execute("INSERT INTO photo_face_scans (photo_id, detector_id, scanned_at) VALUES (?1, 'yunet', 1)", [photo_id]).unwrap();
        conn.execute("INSERT INTO face_keywords (photo_id, keyword_id) VALUES (?1, ?2)", rusqlite::params![photo_id, kw]).unwrap();
        conn.execute("INSERT INTO photo_face_writes (photo_id) VALUES (?1)", [photo_id]).unwrap();
        conn.execute("INSERT INTO photo_embeddings (photo_id, model_id, file_size, file_mtime, vec) VALUES (?1, 'm', 1, 1, X'00')", [photo_id]).unwrap();
        conn.execute("INSERT INTO photo_embedding_failures (photo_id, model_id, file_size, file_mtime, reason) VALUES (?1, 'm', 1, 1, 'err')", [photo_id]).unwrap();
        conn.execute("INSERT INTO keyword_suggestion_rejections (photo_id, keyword_id) VALUES (?1, ?2)", rusqlite::params![photo_id, kw]).unwrap();
        conn.execute("INSERT INTO photo_hashes (photo_id, mode, version, size, modified, data_len, tolerant) VALUES (?1, 1, 1, 10, 1, 10, 1)", [photo_id]).unwrap();
        conn.execute("INSERT INTO photo_hash_failures (photo_id, mode, version, size, modified, reason) VALUES (?1, 1, 1, 10, 1, 'err')", [photo_id]).unwrap();
        conn.execute("INSERT INTO photo_phash (photo_id, size, modified, algo, flat, hashes) VALUES (?1, 10, 1, 1, 0, X'00')", [photo_id]).unwrap();
        conn.execute("INSERT INTO photo_phash_failures (photo_id, size, modified, algo, reason) VALUES (?1, 10, 1, 1, 'err')", [photo_id]).unwrap();
        conn.execute("INSERT INTO album_photos (album_id, photo_id) VALUES (1, ?1)", [photo_id]).unwrap();
        conn.execute("INSERT INTO erased_locations (photo_id, lat, lon, erased_at) VALUES (?1, 48.8, 2.3, 1)", [photo_id]).unwrap();
    }

    conn.execute("DELETE FROM photos WHERE id = ?1", [gone]).unwrap();

    for table in [
        "photo_keywords", "faces", "photo_face_scans", "face_keywords", "photo_face_writes",
        "photo_embeddings", "photo_embedding_failures", "keyword_suggestion_rejections",
        "photo_hashes", "photo_hash_failures", "photo_phash", "photo_phash_failures",
        "album_photos", "erased_locations",
    ] {
        assert_eq!(count(&conn, &format!("SELECT COUNT(*) FROM {table} WHERE photo_id = {gone}")), 0, "{table} should be empty for deleted photo");
        assert_eq!(count(&conn, &format!("SELECT COUNT(*) FROM {table} WHERE photo_id = {kept}")), 1, "{table} should keep other photo's row");
    }
}

#[test]
fn orphan_cleanup_runs_once_when_user_version_is_zero() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("legacy.db").to_string_lossy().to_string();
    {
        let pool = crate::init_catalog(&file).unwrap();
        let conn = pool.get().unwrap();
        let kw = crate::keywords::ensure_node(&conn, 0, "Keep").unwrap();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, 1);

        // Simulate a legacy catalogue at user_version = 0 with orphaned child rows.
        conn.execute_batch(
            "PRAGMA user_version = 0;
             INSERT INTO photo_keywords (photo_id, keyword_id) VALUES (999999, 1);
             INSERT INTO faces (photo_id, x, y, w, h, origin, state) VALUES (999999, 0.1, 0.1, 0.2, 0.2, 'detected', 'unknown');
             INSERT INTO photo_face_scans (photo_id, detector_id, scanned_at) VALUES (999999, 'yunet', 1);
             INSERT INTO face_keywords (photo_id, keyword_id) VALUES (999999, 1);
             INSERT INTO photo_face_writes (photo_id) VALUES (999999);
             INSERT INTO photo_embeddings (photo_id, model_id, file_size, file_mtime, vec) VALUES (999999, 'm', 1, 1, X'00');
             INSERT INTO photo_embedding_failures (photo_id, model_id, file_size, file_mtime, reason) VALUES (999999, 'm', 1, 1, 'err');
             INSERT INTO keyword_suggestion_rejections (photo_id, keyword_id) VALUES (999999, 1);
             INSERT INTO album_photos (album_id, photo_id) VALUES (1, 999999);",
        )
        .unwrap();
        // Also insert a rejection pointing to an existing photo but a deleted keyword.
        let kept = insert_photo(&conn, "C:/P/kept.jpg");
        conn.execute("INSERT INTO keyword_suggestion_rejections (photo_id, keyword_id) VALUES (?1, ?2)", rusqlite::params![kept, kw + 100]).unwrap();
    }

    // Reopen: user_version 0 -> 1 cleans all orphans once.
    {
        let pool = crate::init_catalog(&file).unwrap();
        let conn = pool.get().unwrap();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, 1);
        for table in [
            "photo_keywords", "faces", "photo_face_scans", "face_keywords", "photo_face_writes",
            "photo_embeddings", "photo_embedding_failures", "keyword_suggestion_rejections", "album_photos",
        ] {
            assert_eq!(count(&conn, &format!("SELECT COUNT(*) FROM {table}")), 0, "{table} orphans should be cleaned at user_version 0 -> 1");
        }
        // Insert an orphan while user_version = 1; reopening must NOT run DELETE NOT IN again.
        conn.execute("INSERT INTO photo_keywords (photo_id, keyword_id) VALUES (888888, 1)", []).unwrap();
    }

    let pool = crate::init_catalog(&file).unwrap();
    let conn = pool.get().unwrap();
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM photo_keywords WHERE photo_id = 888888"), 1);
}
