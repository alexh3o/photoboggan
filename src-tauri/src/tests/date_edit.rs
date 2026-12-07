use super::*;
use crate::test_support::{insert_photo, jpeg_bytes, png_bytes, scan_data, temp_catalog, with_segment};

struct DatePriorityGuard([String; 6]);
impl Drop for DatePriorityGuard {
    fn drop(&mut self) {
        let defaults: Vec<String> = self.0.iter().cloned().collect();
        let _ = exif::set_read_priority("dateTaken", &defaults);
    }
}

fn default_date_priority_guard() -> DatePriorityGuard {
    let defaults = exif::DATE_SOURCE_IDS.map(str::to_string);
    DatePriorityGuard(defaults)
}

fn xmp_app1(body: &str) -> Vec<u8> {
    let packet = format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\
        <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\
        <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
        <rdf:Description rdf:about=\"\" xmlns:exif=\"http://ns.adobe.com/exif/1.0/\" xmlns:photoshop=\"http://ns.adobe.com/photoshop/1.0/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\">{body}</rdf:Description>\
        </rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>"
    );
    let mut payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    payload.extend_from_slice(packet.as_bytes());
    payload
}

#[test]
fn parses_metadata_dates_and_offsets() {
    assert_eq!(
        exif::parse_metadata_date("2024:02:29 14:30:05"),
        Some(("2024-02-29 14:30:05".to_string(), None))
    );
    assert_eq!(
        exif::parse_metadata_date("2024-08-15T09:05:00.123Z"),
        Some(("2024-08-15 09:05:00".to_string(), Some("+00:00".to_string())))
    );
    assert_eq!(
        exif::parse_metadata_date("2024-08-15T09:05:00+0200"),
        Some(("2024-08-15 09:05:00".to_string(), Some("+02:00".to_string())))
    );
    assert_eq!(
        exif::parse_metadata_date("2024:08:15"),
        Some(("2024-08-15 00:00:00".to_string(), None))
    );
    assert_eq!(exif::parse_metadata_date("0000:00:00 00:00:00"), None);
    assert_eq!(exif::parse_metadata_date("2023-02-29 10:00:00"), None);
    assert_eq!(exif::normalize_offset("-00:00"), Some("+00:00".to_string()));
    assert_eq!(exif::normalize_offset("+14:00"), Some("+14:00".to_string()));
    assert_eq!(exif::normalize_offset("+14:30"), None);
    assert_eq!(exif::normalize_offset("   :  "), None);
}

#[test]
fn reads_xmp_date_sources_and_respects_priority() {
    let _guard = default_date_priority_guard();
    let dir = tempfile::tempdir().expect("temp dir");
    let photo_path = dir.path().join("sample.jpg");
    let jpeg = with_segment(
        &jpeg_bytes(8, 8),
        0xe1,
        &xmp_app1(
            "<exif:DateTimeOriginal>2023-05-01T10:00:00+02:00</exif:DateTimeOriginal>\
             <photoshop:DateCreated>2023-05-02T11:00:00+03:00</photoshop:DateCreated>\
             <xmp:CreateDate>2023-05-03T12:00:00-04:00</xmp:CreateDate>",
        ),
    );
    fs::write(&photo_path, jpeg).expect("write jpeg");

    let meta = exif::read_exif(&photo_path);
    assert_eq!(meta.date_taken, "2023-05-01 10:00:00");
    assert_eq!(meta.date_offset.as_deref(), Some("+02:00"));

    exif::set_read_priority(
        "dateTaken",
        &[
            "xmp-xmp".to_string(),
            "xmp-photoshop".to_string(),
            "xmp-exif".to_string(),
            "exif-original".to_string(),
            "exif-digitized".to_string(),
            "iptc".to_string(),
        ],
    )
    .expect("set priority");
    let reordered = exif::read_exif(&photo_path);
    assert_eq!(reordered.date_taken, "2023-05-03 12:00:00");
    assert_eq!(reordered.date_offset.as_deref(), Some("-04:00"));
}

#[test]
fn sidecar_only_falls_back_to_embedded_when_sidecar_has_no_date() {
    let dir = tempfile::tempdir().expect("temp dir");
    let photo_path = dir.path().join("photo.jpg");
    let jpeg = with_segment(
        &jpeg_bytes(8, 8),
        0xe1,
        &xmp_app1("<exif:DateTimeOriginal>2022-07-14T16:45:00+02:00</exif:DateTimeOriginal>"),
    );
    fs::write(&photo_path, jpeg).expect("write jpeg");
    // Sidecar with keywords only (no date): should still keep embedded date in sidecar-only mode.
    let sidecar_path = dir.path().join("photo.jpg.xmp");
    fs::write(
        &sidecar_path,
        "<?xpacket begin=\"\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:subject><rdf:Bag><rdf:li>Travel</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF></x:xmpmeta>",
    )
    .expect("write sidecar");

    let meta = exif::read_exif_with_mode(&photo_path, true, true);
    assert_eq!(meta.date_taken, "2022-07-14 16:45:00");
    assert_eq!(meta.date_offset.as_deref(), Some("+02:00"));

    // Sidecar with an explicit date overrides embedded date.
    fs::write(
        &sidecar_path,
        "<?xpacket begin=\"\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:exif=\"http://ns.adobe.com/exif/1.0/\"><exif:DateTimeOriginal>2022-07-14T18:45:00+04:00</exif:DateTimeOriginal></rdf:Description></rdf:RDF></x:xmpmeta>",
    )
    .expect("write dated sidecar");
    let overridden = exif::read_exif_with_mode(&photo_path, true, true);
    assert_eq!(overridden.date_taken, "2022-07-14 18:45:00");
    assert_eq!(overridden.date_offset.as_deref(), Some("+04:00"));
}

#[test]
fn video_sidecar_date_and_offset_are_read() {
    let dir = tempfile::tempdir().expect("temp dir");
    let video_path = dir.path().join("clip.mp4");
    fs::write(&video_path, b"not-a-real-mp4").expect("write video");
    let fallback = exif::read_exif(&video_path);
    assert!(!fallback.date_taken.is_empty());
    assert_eq!(fallback.date_offset, None);
    assert_eq!(exif::read_video_xmp_date(&video_path), None);

    fs::write(
        dir.path().join("clip.mp4.xmp"),
        "<?xpacket begin=\"\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:exif=\"http://ns.adobe.com/exif/1.0/\"><exif:DateTimeOriginal>2021-09-10T08:15:30+02:00</exif:DateTimeOriginal></rdf:Description></rdf:RDF></x:xmpmeta>",
    )
    .expect("write xmp");
    let with_xmp = exif::read_exif(&video_path);
    assert_eq!(with_xmp.date_taken, "2021-09-10 08:15:30");
    assert_eq!(with_xmp.date_offset.as_deref(), Some("+02:00"));
}

#[test]
fn shared_sidecar_conflicting_dates_are_refused() {
    let _sidecar_guard = crate::exiftool::test_sidecar_settings(false, true, false);
    let (dir, pool) = temp_catalog();
    let raw_path = dir.path().join("IMG_001.CR2");
    let png_path = dir.path().join("IMG_001.png");
    fs::write(&raw_path, b"raw").expect("write raw");
    fs::write(&png_path, png_bytes(4, 4)).expect("write png");

    let conn = pool.get().expect("conn");
    let id1 = insert_photo(&conn, &raw_path.to_string_lossy());
    let id2 = insert_photo(&conn, &png_path.to_string_lossy());
    drop(conn);

    let cache_dirs = crate::ImageCacheDirs {
        thumbnails: dir.path().join("thumbs"),
        raw_previews: dir.path().join("previews"),
    };
    let items = vec![
        DateChangeItem {
            photo_id: id1,
            target_date: Some("2024-01-01 10:00:00".to_string()),
            target_offset: None,
            write_digitized: true,
            write_modify: false,
            sync_file_mtime: false,
            digitized_override: None,
            digitized_offset_override: None,
            modify_override: None,
            modify_offset_override: None,
            restore_mtime_ms: None,
        },
        DateChangeItem {
            photo_id: id2,
            target_date: Some("2024-01-01 12:00:00".to_string()),
            target_offset: None,
            write_digitized: true,
            write_modify: false,
            sync_file_mtime: false,
            digitized_override: None,
            digitized_offset_override: None,
            modify_override: None,
            modify_offset_override: None,
            restore_mtime_ms: None,
        },
    ];
    let result = run_apply(None, &pool, &cache_dirs, items, None, None).expect("run_apply");
    assert!(result.updated.is_empty());
    assert_eq!(result.failed.len(), 2);
    assert!(result.failed.iter().all(|f| f.error == "shared_sidecar_date_conflict"));
    assert!(!dir.path().join("IMG_001.xmp").exists());
}

#[test]
#[ignore = "requires ExifTool"]
fn exiftool_writes_jpeg_dates_offset_mtime_cache_and_undo() {
    let _sidecar_guard = crate::exiftool::test_sidecar_settings(false, false, false);
    let (dir, pool) = temp_catalog();
    let photo_path = dir.path().join("scan.jpg");
    let original_bytes = jpeg_bytes(16, 16);
    fs::write(&photo_path, &original_bytes).expect("write jpeg");

    let thumbs_dir = dir.path().join("thumbs");
    let previews_dir = dir.path().join("previews");
    let cache_dirs = crate::ImageCacheDirs {
        thumbnails: thumbs_dir.clone(),
        raw_previews: previews_dir,
    };
    let path_str = photo_path.to_string_lossy().to_string();
    let old_thumb = crate::thumbnail_cache_file(&thumbs_dir, &path_str).expect("thumb path");
    fs::create_dir_all(old_thumb.parent().unwrap()).unwrap();
    fs::write(&old_thumb, b"cached-thumb").unwrap();

    let conn = pool.get().expect("conn");
    let photo_id = insert_photo(&conn, &path_str);
    drop(conn);

    // 1. Set date + offset + digitized + modify + sync mtime
    let items = vec![DateChangeItem {
        photo_id,
        target_date: Some("1998-07-12 21:00:00".to_string()),
        target_offset: Some("+02:00".to_string()),
        write_digitized: true,
        write_modify: true,
        sync_file_mtime: true,
        digitized_override: None,
        digitized_offset_override: None,
        modify_override: None,
        modify_offset_override: None,
        restore_mtime_ms: None,
    }];
    let res = run_apply(None, &pool, &cache_dirs, items, None, None).expect("apply");
    assert_eq!(res.updated.len(), 1);
    assert!(res.failed.is_empty());

    // Pixels untouched
    let written_bytes = fs::read(&photo_path).expect("read written");
    assert_eq!(scan_data(&original_bytes), scan_data(&written_bytes));

    // Cache file renamed to new name (zero regeneration)
    let new_thumb = crate::thumbnail_cache_file(&thumbs_dir, &path_str).expect("new thumb");
    assert_ne!(old_thumb, new_thumb);
    assert!(new_thumb.is_file());
    assert!(!old_thumb.exists());

    // Read back all sources
    let meta = exif::read_exif(&photo_path);
    assert_eq!(meta.date_taken, "1998-07-12 21:00:00");
    assert_eq!(meta.date_offset.as_deref(), Some("+02:00"));
    assert_eq!(meta.date_sources[0], Some(("1998-07-12 21:00:00".to_string(), Some("+02:00".to_string()))));
    assert_eq!(meta.date_sources[2], Some(("1998-07-12 21:00:00".to_string(), Some("+02:00".to_string()))));
    assert_eq!(meta.date_sources[3], Some(("1998-07-12 21:00:00".to_string(), Some("+02:00".to_string()))));
    assert_eq!(meta.date_sources[4], Some(("1998-07-12 21:00:00".to_string(), Some("+02:00".to_string()))));

    // 2. Undo (originally undated -> clears date tags)
    let undo_items = vec![DateChangeItem {
        photo_id,
        target_date: None,
        target_offset: Some(String::new()),
        write_digitized: false,
        write_modify: false,
        sync_file_mtime: false,
        digitized_override: Some(String::new()),
        digitized_offset_override: Some(String::new()),
        modify_override: Some(String::new()),
        modify_offset_override: Some(String::new()),
        restore_mtime_ms: None,
    }];
    let undo_res = run_apply(None, &pool, &cache_dirs, undo_items, None, None).expect("undo");
    assert_eq!(undo_res.updated.len(), 1);
    assert!(undo_res.failed.is_empty());
    let after_undo = exif::read_exif(&photo_path);
    assert_eq!(after_undo.date_taken, "");
    assert_eq!(after_undo.date_offset, None);
}

#[test]
#[ignore = "requires ExifTool"]
fn exiftool_shared_sidecar_writes_once_and_updates_siblings() {
    let _sidecar_guard = crate::exiftool::test_sidecar_settings(false, true, false);
    let (dir, pool) = temp_catalog();
    let raw_path = dir.path().join("IMG_002.CR2");
    let png_path = dir.path().join("IMG_002.png");
    let outside_jpg = dir.path().join("IMG_002.JPG");
    fs::write(&raw_path, b"raw").unwrap();
    fs::write(&png_path, png_bytes(4, 4)).unwrap();
    fs::write(&outside_jpg, jpeg_bytes(4, 4)).unwrap();

    let conn = pool.get().expect("conn");
    let id1 = insert_photo(&conn, &raw_path.to_string_lossy());
    let id2 = insert_photo(&conn, &png_path.to_string_lossy());
    let _id_sib = insert_photo(&conn, &outside_jpg.to_string_lossy());
    drop(conn);

    let cache_dirs = crate::ImageCacheDirs {
        thumbnails: dir.path().join("thumbs"),
        raw_previews: dir.path().join("previews"),
    };
    let items = vec![
        DateChangeItem {
            photo_id: id1,
            target_date: Some("2025-03-10 08:00:00".to_string()),
            target_offset: Some("+01:00".to_string()),
            write_digitized: true,
            write_modify: false,
            sync_file_mtime: false,
            digitized_override: None,
            digitized_offset_override: None,
            modify_override: None,
            modify_offset_override: None,
            restore_mtime_ms: None,
        },
        DateChangeItem {
            photo_id: id2,
            target_date: Some("2025-03-10 08:00:00".to_string()),
            target_offset: Some("+01:00".to_string()),
            write_digitized: true,
            write_modify: false,
            sync_file_mtime: false,
            digitized_override: None,
            digitized_offset_override: None,
            modify_override: None,
            modify_offset_override: None,
            restore_mtime_ms: None,
        },
    ];
    let res = run_apply(None, &pool, &cache_dirs, items, None, None).expect("apply");
    assert_eq!(res.updated.len(), 2);
    assert!(res.failed.is_empty());
    assert!(dir.path().join("IMG_002.xmp").is_file());
    // Note: `outside_jpg` uses `IMG_002.xmp` only when in sidecar_only or when JPEG reads XMP first;
    // `find_shared_sidecar_siblings` finds it whenever its `active_sidecar_kind` is `Compatible`.
    assert_eq!(res.sibling_updates.len(), 1);
    assert_eq!(res.sibling_updates[0].date_taken, "2025-03-10 08:00:00");
}

#[test]
#[ignore = "requires ExifTool"]
fn exiftool_sidecar_only_jpeg_png_and_video() {
    let _sidecar_guard = crate::exiftool::test_sidecar_settings(true, false, false);
    let (dir, pool) = temp_catalog();
    let jpg_path = dir.path().join("kept.jpg");
    let png_path = dir.path().join("scan.png");
    let vid_path = dir.path().join("clip.mp4");
    let jpg_bytes = jpeg_bytes(8, 8);
    fs::write(&jpg_path, &jpg_bytes).unwrap();
    fs::write(&png_path, png_bytes(8, 8)).unwrap();
    fs::write(&vid_path, b"not-a-real-mp4").unwrap();

    let conn = pool.get().expect("conn");
    let id_jpg = insert_photo(&conn, &jpg_path.to_string_lossy());
    let id_png = insert_photo(&conn, &png_path.to_string_lossy());
    let id_vid = insert_photo(&conn, &vid_path.to_string_lossy());
    drop(conn);

    let cache_dirs = crate::ImageCacheDirs {
        thumbnails: dir.path().join("thumbs"),
        raw_previews: dir.path().join("previews"),
    };
    let items: Vec<DateChangeItem> = [id_jpg, id_png, id_vid]
        .into_iter()
        .map(|photo_id| DateChangeItem {
            photo_id,
            target_date: Some("2020-11-22 14:15:16".to_string()),
            target_offset: Some("+01:00".to_string()),
            write_digitized: true,
            write_modify: false,
            sync_file_mtime: false,
            digitized_override: None,
            digitized_offset_override: None,
            modify_override: None,
            modify_offset_override: None,
            restore_mtime_ms: None,
        })
        .collect();
    let res = run_apply(None, &pool, &cache_dirs, items, None, None).expect("apply");
    assert_eq!(res.updated.len(), 3);
    assert!(res.failed.is_empty());

    // JPEG file itself was never touched in sidecar-only mode
    assert_eq!(fs::read(&jpg_path).unwrap(), jpg_bytes);
    assert!(dir.path().join("kept.jpg.xmp").is_file());
    assert!(dir.path().join("scan.png.xmp").is_file());
    assert!(dir.path().join("clip.mp4.xmp").is_file());

    for p in [&jpg_path, &png_path, &vid_path] {
        let meta = exif::read_exif(p);
        assert_eq!(meta.date_taken, "2020-11-22 14:15:16");
        assert_eq!(meta.date_offset.as_deref(), Some("+01:00"));
    }
}
