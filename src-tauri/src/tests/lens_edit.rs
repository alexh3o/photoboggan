use super::*;
use crate::test_support::{insert_photo, jpeg_bytes, png_bytes, temp_catalog, with_segment};
use std::sync::Mutex;

static LENS_PRIORITY_TEST_LOCK: Mutex<()> = Mutex::new(());

struct LensPriorityGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    defaults: [String; 3],
}

impl Drop for LensPriorityGuard {
    fn drop(&mut self) {
        let defaults: Vec<String> = self.defaults.iter().cloned().collect();
        let _ = exif::set_read_priority("lens", &defaults);
    }
}

fn default_lens_priority_guard() -> LensPriorityGuard {
    let lock = LENS_PRIORITY_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    LensPriorityGuard {
        _lock: lock,
        defaults: exif::LENS_SOURCE_IDS.map(str::to_string),
    }
}

fn xmp_app1(body: &str) -> Vec<u8> {
    let packet = format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\
        <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\
        <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
        <rdf:Description rdf:about=\"\" xmlns:exifEX=\"http://cipa.jp/exif/1.0/\" xmlns:aux=\"http://ns.adobe.com/exif/1.0/aux/\">{body}</rdf:Description>\
        </rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>"
    );
    let mut payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    payload.extend_from_slice(packet.as_bytes());
    payload
}

#[test]
fn reads_xmp_lens_sources_and_respects_priority() {
    let _guard = default_lens_priority_guard();
    let dir = tempfile::tempdir().expect("temp dir");
    let photo_path = dir.path().join("sample.jpg");
    let app1 = xmp_app1(
        "<exifEX:LensModel>Voigtländer Nokton 40mm f/1.2</exifEX:LensModel>\
         <aux:Lens>40mm F1.2</aux:Lens>",
    );
    fs::write(&photo_path, with_segment(&jpeg_bytes(8, 8), 0xe1, &app1)).expect("write jpeg");

    let meta = exif::read_exif(&photo_path);
    assert_eq!(meta.lens_model, "Voigtländer Nokton 40mm f/1.2");
    assert_eq!(meta.lens_sources[0].as_deref(), Some("Voigtländer Nokton 40mm f/1.2"));
    assert_eq!(meta.lens_sources[1].as_deref(), Some("40mm F1.2"));

    exif::set_read_priority(
        "lens",
        &[
            "xmp-aux".to_string(),
            "xmp-exifex".to_string(),
            "exif".to_string(),
        ],
    )
    .expect("set lens priority");
    let meta_aux_first = exif::read_exif(&photo_path);
    assert_eq!(meta_aux_first.lens_model, "40mm F1.2");
}

#[test]
fn lens_mismatch_checks_expected_sources_by_mode() {
    let mut meta = ExifMetadata::default();
    meta.lens_sources[0] = Some("FE 35mm F1.4 GM".to_string());
    meta.lens_sources[1] = Some("FE 35mm F1.4 GM".to_string());

    // Sidecar mode: EXIF slot [2] is not checked.
    assert_eq!(exif::lens_mismatch_for_mode("FE 35mm F1.4 GM", &meta, false), None);
    // In-file mode (JPEG/HEIC): EXIF slot [2] must match too.
    assert!(exif::lens_mismatch_for_mode("FE 35mm F1.4 GM", &meta, true).is_some());

    meta.lens_sources[2] = Some("FE 35mm F1.4 GM".to_string());
    assert_eq!(exif::lens_mismatch_for_mode("FE 35mm F1.4 GM", &meta, true), None);

    // Clearing: all checked slots must be None.
    assert!(exif::lens_mismatch_for_mode("", &meta, false).is_some());
    meta.lens_sources[0] = None;
    meta.lens_sources[1] = None;
    assert_eq!(exif::lens_mismatch_for_mode("", &meta, false), None);
    assert!(exif::lens_mismatch_for_mode("", &meta, true).is_some());
    meta.lens_sources[2] = None;
    assert_eq!(exif::lens_mismatch_for_mode("", &meta, true), None);
}

#[test]
fn sidecar_only_mode_overrides_or_falls_back_cleanly() {
    let _guard = default_lens_priority_guard();
    let dir = tempfile::tempdir().expect("temp dir");
    let photo_path = dir.path().join("shot.jpg");
    let app1 = xmp_app1("<exifEX:LensModel>Embedded Lens</exifEX:LensModel>");
    fs::write(&photo_path, with_segment(&jpeg_bytes(8, 8), 0xe1, &app1)).expect("write jpeg");

    let sidecar_path = dir.path().join("shot.jpg.xmp");
    fs::write(
        &sidecar_path,
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
         <rdf:Description rdf:about=\"\" xmlns:exifEX=\"http://cipa.jp/exif/1.0/\">\
         <exifEX:LensModel>Sidecar Lens</exifEX:LensModel></rdf:Description></rdf:RDF></x:xmpmeta>",
    )
    .expect("write sidecar");

    let meta = exif::read_exif_with_mode(&photo_path, true, true);
    assert_eq!(meta.lens_model, "Sidecar Lens");

    // Empty sidecar (no lens tag): falls back cleanly to empty/EXIF without embedded XMP.
    fs::write(
        &sidecar_path,
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
         <rdf:Description rdf:about=\"\"/></rdf:RDF></x:xmpmeta>",
    )
    .expect("write empty sidecar");
    let meta_empty = exif::read_exif_with_mode(&photo_path, true, true);
    assert_eq!(meta_empty.lens_model, "");
}

#[test]
fn video_reads_lens_from_sidecar() {
    let dir = tempfile::tempdir().expect("temp dir");
    let video_path = dir.path().join("clip.mp4");
    fs::write(&video_path, b"not a real mp4").expect("write video");
    fs::write(
        dir.path().join("clip.mp4.xmp"),
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
         <rdf:Description rdf:about=\"\" xmlns:exifEX=\"http://cipa.jp/exif/1.0/\">\
         <exifEX:LensModel>Sigma 35mm F1.4</exifEX:LensModel></rdf:Description></rdf:RDF></x:xmpmeta>",
    )
    .expect("write video sidecar");

    let meta = exif::read_exif(&video_path);
    assert_eq!(meta.lens_model, "Sigma 35mm F1.4");
}

#[test]
fn get_lenses_counts_all_photos_without_privacy_filter() {
    let (_dir, pool) = temp_catalog();
    let conn = pool.get().expect("conn");
    let id1 = insert_photo(&conn, "C:/p/1.jpg");
    let id2 = insert_photo(&conn, "C:/p/2.jpg");
    let id3 = insert_photo(&conn, "C:/p/3.jpg");
    let id4 = insert_photo(&conn, "C:/p/4.jpg");
    conn.execute("UPDATE photos SET lens_model = 'Helios 44-2' WHERE id IN (?1, ?2)", params![id1, id2])
        .unwrap();
    conn.execute("UPDATE photos SET lens_model = 'Nikkor 50mm f/1.8' WHERE id = ?1", params![id3])
        .unwrap();
    conn.execute("UPDATE photos SET lens_model = '' WHERE id = ?1", params![id4])
        .unwrap();

    let lenses = list_lenses_in(&conn).expect("list lenses");
    assert_eq!(
        lenses,
        vec![
            LensCount { name: "Helios 44-2".to_string(), count: 2 },
            LensCount { name: "Nikkor 50mm f/1.8".to_string(), count: 1 },
        ]
    );
}

#[test]
fn inspect_lenses_reports_targets_and_sidecar_keys() {
    let (dir, pool) = temp_catalog();
    let jpg_path = dir.path().join("a.jpg");
    let png_path = dir.path().join("b.png");
    let mp4_path = dir.path().join("c.mp4");
    fs::write(&jpg_path, jpeg_bytes(8, 8)).unwrap();
    fs::write(&png_path, png_bytes(8, 8)).unwrap();
    fs::write(&mp4_path, b"video").unwrap();

    let conn = pool.get().unwrap();
    let id_jpg = insert_photo(&conn, &jpg_path.to_string_lossy());
    let id_png = insert_photo(&conn, &png_path.to_string_lossy());
    let id_mp4 = insert_photo(&conn, &mp4_path.to_string_lossy());

    let info = inspect_lenses_in(&conn, &[id_jpg, id_png, id_mp4]).expect("inspect");
    assert_eq!(info.len(), 3);
    assert_eq!(info[0].write_target, "file");
    assert!(info[0].sidecar_key.is_none());
    assert_eq!(info[1].write_target, "sidecar");
    assert!(info[1].sidecar_key.is_some());
    assert_eq!(info[2].write_target, "sidecar");
    assert!(info[2].sidecar_key.is_some());
}

#[test]
#[ignore = "modifies global sidecar setting; run with --test-threads=1"]
fn shared_sidecar_lens_conflict_is_reported() {
    let _guard = crate::exiftool::test_sidecar_settings(false, true, false);

    let (dir, pool) = temp_catalog();
    let raw_path = dir.path().join("IMG_001.CR2");
    let png_path = dir.path().join("IMG_001.PNG");
    fs::write(&raw_path, b"raw").unwrap();
    fs::write(&png_path, png_bytes(8, 8)).unwrap();

    let conn = pool.get().unwrap();
    let id_raw = insert_photo(&conn, &raw_path.to_string_lossy());
    let id_png = insert_photo(&conn, &png_path.to_string_lossy());
    drop(conn);

    fn noop_write(_: &str, _: &std::sync::MutexGuard<'static, ()>, _: &MetadataUpdate) -> std::io::Result<()> {
        Ok(())
    }

    let cache_dirs = crate::ImageCacheDirs {
        thumbnails: dir.path().join("thumbs"),
        raw_previews: dir.path().join("previews"),
    };
    let result = run_apply_with(
        None,
        &pool,
        &cache_dirs,
        vec![
            LensChangeItem { photo_id: id_raw, lens: "Lens A".to_string() },
            LensChangeItem { photo_id: id_png, lens: "Lens B".to_string() },
        ],
        None,
        None,
        noop_write,
    )
    .expect("run apply");

    assert!(result.updated.is_empty());
    assert_eq!(result.failed.len(), 2);
    assert!(result.failed.iter().all(|f| f.error == "shared_sidecar_lens_conflict"));
}
