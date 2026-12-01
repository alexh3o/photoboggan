//! Standalone A/B performance benchmarks (B1-B8) for 200k-photo scale validation.
//!
//! Run on HEAD:
//!   cd src-tauri && cargo test --release perf_bench:: -- --ignored --nocapture --test-threads=1
//!
//! Environment variables:
//!   PHOTOBOGGAN_BENCH_DIR          Optional folder of real photos for B1 (strictly read-only;
//!                                  defaults to `D:\Soft\Dev Collection\Agent Tests` if present).
//!   PHOTOBOGGAN_BENCH_CACHE_COUNT  Optional synthetic file count for B2 (default: 20000).

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use rayon::prelude::*;
use rusqlite::{params, Connection};

use crate::db::{self, PhotoPrefilter};
use crate::duplicates;
use crate::face_recognize::{self, Thresholds};
use crate::semantic;
use crate::semantic_models::active_model;
use crate::semantic_search::{self, Index, Query, SearchCache, SearchScope, IDLE_RELEASE};

// ---------------------------------------------------------------------------
// OS memory & I/O counters (no external crates)
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod os_metrics {
    use std::ffi::c_void;
    use std::mem::size_of;

    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut ProcessMemoryCounters, cb: u32) -> i32;
        fn GetProcessIoCounters(process: *mut c_void, counters: *mut IoCounters) -> i32;
    }

    /// Returns `(working_set_mb, peak_working_set_mb)` for the current process.
    pub fn memory_mb() -> (f64, f64) {
        let mut pmc = ProcessMemoryCounters { cb: size_of::<ProcessMemoryCounters>() as u32, ..Default::default() };
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
        if ok == 0 {
            return (0.0, 0.0);
        }
        const MB: f64 = 1024.0 * 1024.0;
        (pmc.working_set_size as f64 / MB, pmc.peak_working_set_size as f64 / MB)
    }

    /// Returns cumulative bytes read by the current process.
    pub fn io_read_bytes() -> u64 {
        let mut io = IoCounters::default();
        let ok = unsafe { GetProcessIoCounters(GetCurrentProcess(), &mut io) };
        if ok == 0 { 0 } else { io.read_transfer_count }
    }
}

#[cfg(not(windows))]
mod os_metrics {
    /// Parses `VmRSS` and `VmHWM` (in MB) from `/proc/self/status`.
    pub fn memory_mb() -> (f64, f64) {
        let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
            return (0.0, 0.0);
        };
        let parse_kb = |prefix: &str| -> f64 {
            status
                .lines()
                .find_map(|line| line.strip_prefix(prefix))
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|num| num.parse::<f64>().ok())
                .unwrap_or(0.0)
                / 1024.0
        };
        (parse_kb("VmRSS:"), parse_kb("VmHWM:"))
    }

    pub fn io_read_bytes() -> u64 {
        0
    }
}

use os_metrics::{io_read_bytes, memory_mb};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn median_ms(samples: &mut [Duration]) -> f64 {
    samples.sort_unstable();
    samples[samples.len() / 2].as_secs_f64() * 1000.0
}

fn time_median<F, T>(runs: usize, mut op: F) -> (f64, T)
where
    F: FnMut() -> T,
{
    let mut times = Vec::with_capacity(runs);
    let mut last = None;
    for _ in 0..runs {
        let started = Instant::now();
        let out = op();
        times.push(started.elapsed());
        last = Some(out);
    }
    (median_ms(&mut times), last.unwrap())
}

fn explain_plan(conn: &Connection, sql: &str, args: &[&dyn rusqlite::ToSql]) -> String {
    let query = format!("EXPLAIN QUERY PLAN {sql}");
    let Ok(mut stmt) = conn.prepare(&query) else {
        return "EXPLAIN failed".to_string();
    };
    let Ok(rows) = stmt.query_map(args, |row| row.get::<_, String>(3)) else {
        return "EXPLAIN query failed".to_string();
    };
    rows.filter_map(Result::ok).collect::<Vec<_>>().join(" | ")
}

/// Deterministic L2-normalised vector via xorshift64.
fn unit_vector(state: &mut u64, dim: usize) -> Vec<f32> {
    let mut vec: Vec<f32> = (0..dim)
        .map(|_| {
            *state ^= *state << 13;
            *state ^= *state >> 7;
            *state ^= *state << 17;
            (*state >> 40) as f32 / (1u64 << 24) as f32 - 0.5
        })
        .collect();
    let norm = vec.iter().map(|v| v * v).sum::<f32>().sqrt().max(f32::EPSILON);
    for v in &mut vec {
        *v /= norm;
    }
    vec
}

// ---------------------------------------------------------------------------
// B1: Real folder scan (strictly read-only on source photos)
// ---------------------------------------------------------------------------

#[test]
#[ignore = "perf bench B1: real folder scan (read-only), set PHOTOBOGGAN_BENCH_DIR"]
fn b1_real_folder_scan() {
    let dir = std::env::var("PHOTOBOGGAN_BENCH_DIR")
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| {
            let fallback = PathBuf::from(r"D:\Soft\Dev Collection\Agent Tests");
            fallback.is_dir().then_some(fallback)
        });
    let Some(folder) = dir else {
        println!("[B1] skipped: set PHOTOBOGGAN_BENCH_DIR to a folder of real photos");
        return;
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("b1_catalog.db");
    let pool = super::init_catalog(&db_path.to_string_lossy()).expect("init_catalog");
    let folder_str = folder.to_string_lossy().into_owned();
    db::add_folder(&pool, &folder_str).expect("add_folder");

    let io0 = io_read_bytes();
    let t0 = Instant::now();
    let changes = crate::library_sync::sync_library(&pool, &[]).expect("sync_library");
    let sync_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let sync_io_mb = io_read_bytes().saturating_sub(io0) as f64 / (1024.0 * 1024.0);

    let conn = pool.get().expect("pool.get");
    let mut stmt = conn.prepare("SELECT path FROM photos WHERE path IS NOT NULL").expect("prepare");
    let paths: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .expect("query_map")
        .filter_map(Result::ok)
        .collect();

    let io1 = io_read_bytes();
    let t1 = Instant::now();
    let ok_count: usize = paths
        .par_iter()
        .map(|p| usize::from(crate::exif::read_exif(Path::new(p)).width > 0))
        .sum();
    let exif_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let exif_io_mb = io_read_bytes().saturating_sub(io1) as f64 / (1024.0 * 1024.0);

    println!("=== B1: Real folder scan (read-only) ===");
    println!("folder          : {folder_str}");
    println!("sync_library    : {sync_ms:.1} ms | {} files | IO Read: {sync_io_mb:.2} MB", changes.added.len());
    println!("pure read_exif  : {exif_ms:.1} ms | {} files ({ok_count} with dims) | IO Read: {exif_io_mb:.2} MB", paths.len());
}

// ---------------------------------------------------------------------------
// B2: purge_orphan_cache
// ---------------------------------------------------------------------------

#[test]
#[ignore = "perf bench B2: purge_orphan_cache on synthetic files"]
fn b2_purge_orphan_cache() {
    let count: usize = std::env::var("PHOTOBOGGAN_BENCH_CACHE_COUNT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000);

    let tmp = tempfile::tempdir().expect("tempdir");
    let photos_dir = tmp.path().join("photos");
    let thumbs_dir = tmp.path().join("thumbs");
    let previews_dir = tmp.path().join("previews");
    fs::create_dir_all(&photos_dir).expect("mkdir photos");
    fs::create_dir_all(thumbs_dir.join("ab")).expect("mkdir thumbs");
    fs::create_dir_all(&previews_dir).expect("mkdir previews");

    let db_path = tmp.path().join("b2_catalog.db");
    let pool = super::init_catalog(&db_path.to_string_lossy()).expect("init_catalog");
    db::add_folder(&pool, &photos_dir.to_string_lossy()).expect("add_folder");

    for sub in 0..20 {
        fs::create_dir_all(photos_dir.join(format!("{sub:02}"))).expect("mkdir sub");
    }

    let conn = pool.get().expect("pool.get");
    let tx = conn.unchecked_transaction().expect("tx");
    {
        let mut insert = tx
            .prepare("INSERT INTO photos (path, filename, file_size, modified) VALUES (?1, ?2, 4, 1700000000000)")
            .expect("prepare");
        for i in 0..count {
            let sub = i % 20;
            let file_path = photos_dir.join(format!("{sub:02}")).join(format!("p{i:06}.jpg"));
            File::create(&file_path).and_then(|mut f| f.write_all(b"jpeg")).expect("write");
            let name = format!("p{i:06}.jpg");
            insert.execute(params![file_path.to_string_lossy().as_ref(), name]).expect("insert");
        }
    }
    tx.commit().expect("commit");
    drop(conn);

    let mut samples = Vec::with_capacity(3);
    let mut rss_before = 0.0;
    let mut rss_after = 0.0;
    let mut peak_rss: f64 = 0.0;

    for iter in 0..3 {
        for k in 0..200 {
            let orphan = thumbs_dir.join("ab").join(format!("orphan_{iter}_{k}.jpg"));
            File::create(&orphan).and_then(|mut f| f.write_all(b"x")).expect("orphan");
        }
        let (r0, _) = memory_mb();
        rss_before = r0;
        let t0 = Instant::now();
        let removed = super::purge_orphan_cache(&pool, &thumbs_dir, &previews_dir).expect("purge_orphan_cache");
        samples.push(t0.elapsed());
        let (r1, pk) = memory_mb();
        rss_after = r1;
        peak_rss = peak_rss.max(pk);
        assert_eq!(removed, 200);
    }

    println!("=== B2: purge_orphan_cache ({count} files) ===");
    println!("median time : {:.1} ms | RSS before: {rss_before:.1} MB | RSS after: {rss_after:.1} MB | Peak RSS: {peak_rss:.1} MB", median_ms(&mut samples));
}

// ---------------------------------------------------------------------------
// B3-B8: 200k photos / 300k faces / 200k embeddings synthetic catalog
// ---------------------------------------------------------------------------

#[test]
#[ignore = "perf bench B3-B8: 200k photos / 300k faces / 200k embeddings synthetic catalog"]
fn b3_to_b8_catalog_200k() {
    const PHOTOS: usize = 200_000;
    const FOLDERS: usize = 100;
    const KEYWORDS: usize = 100;
    const PERSONS: usize = 50;
    const CONFIRMED_PER_PERSON: usize = 10;
    const UNKNOWN_EMBED_FACES: usize = 100_000;
    const TOTAL_FACES: usize = 300_000;

    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("bench_200k.db");
    let db_str = db_path.to_string_lossy().into_owned();
    let model = active_model();

    let mut rng = 0x9E37_79B9_7F4A_7C15u64;
    let face_blobs: Vec<Vec<u8>> = (0..64)
        .map(|_| face_recognize::embedding_blob(&unit_vector(&mut rng, face_recognize::EMBEDDING_SIZE)))
        .collect();
    let sem_blobs: Vec<Vec<u8>> = (0..64)
        .map(|_| semantic::vector_to_blob(&unit_vector(&mut rng, model.embed_dim)))
        .collect();

    let gen_start = Instant::now();
    {
        let pool = super::init_catalog(&db_str).expect("init_catalog");
        let conn = pool.get().expect("pool.get");
        let tx = conn.unchecked_transaction().expect("tx");

        {
            let mut ins_kw = tx.prepare("INSERT INTO keyword_nodes (parent_id, name, name_key) VALUES (0, ?1, ?2)").expect("kw");
            for k in 1..=KEYWORDS {
                ins_kw.execute(params![format!("Tag{k}"), format!("tag{k}")]).expect("ins kw");
            }

            let mut ins_person = tx.prepare("INSERT INTO persons (name, name_key, hidden) VALUES (?1, ?2, 0)").expect("person");
            for p in 1..=PERSONS {
                ins_person.execute(params![format!("Person {p}"), format!("person_{p}")]).expect("ins person");
            }

            let mut ins_photo = tx
                .prepare(
                    "INSERT INTO photos (path, filename, date_taken, file_size, modified, effective_modified, scanned_at, rating, color_flag, gps_lat, gps_lon)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1700000000000, ?7, ?8, ?9, ?10)",
                )
                .expect("photo");
            let mut ins_pk = tx.prepare("INSERT OR IGNORE INTO photo_keywords (photo_id, keyword_id) VALUES (?1, ?2)").expect("pk");
            let mut ins_emb = tx
                .prepare("INSERT INTO photo_embeddings (photo_id, model_id, file_size, file_mtime, vec) VALUES (?1, ?2, ?3, ?4, ?5)")
                .expect("emb");

            for i in 1..=PHOTOS {
                let folder = (i - 1) % FOLDERS;
                let path = format!("C:/photos/{folder:03}/p{i}.jpg");
                let filename = format!("p{i}.jpg");
                let year = 2020 + (i % 6);
                let month = 1 + (i % 12);
                let day = 1 + (i % 28);
                let date_taken = format!("{year:04}:{month:02}:{day:02} 12:00:00");
                let size = 1000 + i as i64;
                let mtime = 1_700_000_000_000i64 + i as i64;
                let rating = if i % 10 == 0 { 4 } else { 0 };
                let color = if i % 20 == 0 { "red" } else { "none" };
                let (lat, lon) = if i % 2 == 0 { (Some(48.85), Some(2.35)) } else { (None, None) };

                ins_photo
                    .execute(params![path, filename, date_taken, size, mtime, mtime, rating, color, lat, lon])
                    .expect("ins photo");
                let pid = i as i64;

                let k1 = (i % KEYWORDS + 1) as i64;
                let k2 = ((i * 7) % KEYWORDS + 1) as i64;
                ins_pk.execute(params![pid, k1]).expect("ins pk1");
                ins_pk.execute(params![pid, k2]).expect("ins pk2");
                if i % 2 == 0 {
                    let k3 = ((i * 13) % KEYWORDS + 1) as i64;
                    ins_pk.execute(params![pid, k3]).expect("ins pk3");
                }

                ins_emb
                    .execute(params![pid, &model.id, size, mtime, &sem_blobs[i % sem_blobs.len()]])
                    .expect("ins emb");
            }

            let mut ins_face = tx
                .prepare(
                    "INSERT INTO faces (photo_id, x, y, w, h, origin, state, person_id, suggested_person_id, rejected_person_id, embedding, model_id, dirty)
                     VALUES (?1, 0.1, 0.1, 0.2, 0.2, 'detected', ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )
                .expect("face");

            let confirmed_total = PERSONS * CONFIRMED_PER_PERSON;
            for f in 0..TOTAL_FACES {
                let photo_id = (f % PHOTOS + 1) as i64;
                if f < confirmed_total {
                    let person_id = (f / CONFIRMED_PER_PERSON + 1) as i64;
                    ins_face
                        .execute(params![
                            photo_id,
                            "confirmed",
                            Some(person_id),
                            None::<i64>,
                            None::<i64>,
                            Some(&face_blobs[f % face_blobs.len()]),
                            face_recognize::MODEL_ID,
                            0i64
                        ])
                        .expect("ins confirmed face");
                } else if f < confirmed_total + UNKNOWN_EMBED_FACES {
                    let idx = f - confirmed_total;
                    let suggested = (idx < 1_000).then_some(1i64);
                    let rejected = (1_000..2_000).contains(&idx).then_some(1i64);
                    let dirty = i64::from(idx < 10);
                    ins_face
                        .execute(params![
                            photo_id,
                            "unknown",
                            None::<i64>,
                            suggested,
                            rejected,
                            Some(&face_blobs[f % face_blobs.len()]),
                            face_recognize::MODEL_ID,
                            dirty
                        ])
                        .expect("ins unknown embed face");
                } else {
                    ins_face
                        .execute(params![
                            photo_id,
                            "unknown",
                            None::<i64>,
                            None::<i64>,
                            None::<i64>,
                            None::<&[u8]>,
                            None::<&str>,
                            0i64
                        ])
                        .expect("ins empty face");
                }
            }
        }
        tx.commit().expect("commit 200k");
    }
    println!("Synthetic 200k DB generated in {:.2}s", gen_start.elapsed().as_secs_f64());

    // -----------------------------------------------------------------------
    // B3: Cold startup (init_catalog)
    // -----------------------------------------------------------------------
    let t_first = Instant::now();
    {
        let _pool = super::init_catalog(&db_str).expect("init_catalog reopen 1");
    }
    let first_reopen_ms = t_first.elapsed().as_secs_f64() * 1000.0;
    let (steady_ms, _) = time_median(3, || {
        let _pool = super::init_catalog(&db_str).expect("init_catalog steady");
    });
    println!("=== B3: init_catalog (200k DB) ===");
    println!("1st reopen: {first_reopen_ms:.1} ms | subsequent median (3x): {steady_ms:.1} ms");

    // -----------------------------------------------------------------------
    // B4: Subfolder queries & prefilters
    // -----------------------------------------------------------------------
    let pool = super::init_catalog(&db_str).expect("pool B4-B5");
    let conn = pool.get().expect("conn B4-B5");

    let (t_sub, sub_rows) = time_median(5, || {
        db::get_photos_filtered(&pool, 0, 200, Some("C:/photos/042".into()), true, "taken", false, &PhotoPrefilter::default()).expect("sub")
    });
    let (t_rating, rating_rows) = time_median(5, || {
        db::get_photos_filtered(&pool, 0, 200, None, true, "taken", false, &PhotoPrefilter { rating_min: Some(3), ..Default::default() }).expect("rating")
    });
    let (t_color, color_rows) = time_median(5, || {
        db::get_photos_filtered(&pool, 0, 200, None, true, "taken", false, &PhotoPrefilter { colors: vec!["red".into()], ..Default::default() }).expect("color")
    });
    let (t_gps, gps_rows) = time_median(5, || {
        db::get_photos_filtered(&pool, 0, 200, None, true, "taken", false, &PhotoPrefilter { geolocated: Some(true), ..Default::default() }).expect("gps")
    });
    let (t_sem_targets, sem_targets) = time_median(5, || {
        semantic::select_targets(&conn, &model.id, None, Some("C:/photos/042"), true).expect("sem_targets")
    });
    let (t_dup_cand, dup_cand) = time_median(5, || {
        duplicates::load_candidates(&conn, &duplicates::Scope::Folder { path: "C:/photos/042".into(), recursive: true }, false).expect("dup")
    });

    println!("=== B4: Subfolder & prefilter queries ===");
    println!("subfolder 2k/200k (taken) : {t_sub:.2} ms ({} rows)", sub_rows.len());
    println!("prefilter rating >= 3     : {t_rating:.2} ms ({} rows)", rating_rows.len());
    println!("prefilter color = red     : {t_color:.2} ms ({} rows)", color_rows.len());
    println!("prefilter gps IS NOT NULL : {t_gps:.2} ms ({} rows)", gps_rows.len());
    println!("semantic::select_targets  : {t_sem_targets:.2} ms ({} rows)", sem_targets.len());
    println!("duplicates::load_cands    : {t_dup_cand:.2} ms ({} rows)", dup_cand.len());
    println!("EQP pending_face_writes   : {}", explain_plan(&conn, "SELECT p.id, p.path FROM photos p WHERE p.id IN (SELECT photo_id FROM faces WHERE dirty = 1 UNION SELECT photo_id FROM photo_face_writes) ORDER BY p.path", &[]));
    println!("EQP gps IS NOT NULL       : {}", explain_plan(&conn, "SELECT id FROM photos WHERE gps_lat IS NOT NULL AND gps_lon IS NOT NULL LIMIT 200", &[]));
    println!("EQP rating >= 3           : {}", explain_plan(&conn, "SELECT id FROM photos WHERE rating >= 3 LIMIT 200", &[]));
    println!("EQP color_flag IN ('red') : {}", explain_plan(&conn, "SELECT id FROM photos WHERE color_flag IN ('red') LIMIT 200", &[]));

    // -----------------------------------------------------------------------
    // B5: Faces on 300k rows
    // -----------------------------------------------------------------------
    let (t_pending, pending_cnt) = time_median(5, || {
        let mut stmt = conn
            .prepare("SELECT p.id, p.path FROM photos p WHERE p.id IN (SELECT photo_id FROM faces WHERE dirty = 1 UNION SELECT photo_id FROM photo_face_writes) ORDER BY p.path")
            .expect("pending prep");
        stmt.query_map([], |row| row.get::<_, i64>(0)).expect("pending q").count()
    });
    let thresholds = Thresholds { auto: 0.55, suggestion: 0.40, margin: 0.08 };
    let t_attr1_start = Instant::now();
    let attr1 = face_recognize::attribute_faces(&conn, None, thresholds).expect("attr1");
    let t_attr1 = t_attr1_start.elapsed().as_secs_f64() * 1000.0;
    let t_attr2_start = Instant::now();
    let attr2 = face_recognize::attribute_faces(&conn, None, thresholds).expect("attr2");
    let t_attr2 = t_attr2_start.elapsed().as_secs_f64() * 1000.0;

    let (t_del_person, _) = time_median(3, || {
        conn.execute_batch("SAVEPOINT sp_del").expect("sp");
        conn.execute(
            "UPDATE faces SET state = CASE WHEN state IN ('auto', 'confirmed') THEN 'unknown' ELSE state END, person_id = NULL, dirty = CASE WHEN state = 'confirmed' THEN 1 ELSE dirty END WHERE person_id = ?1",
            params![1i64],
        ).expect("upd person");
        conn.execute(
            "UPDATE faces SET state = CASE WHEN state = 'suggested' THEN 'unknown' ELSE state END, suggested_person_id = NULL WHERE suggested_person_id = ?1",
            params![1i64],
        ).expect("upd sug");
        conn.execute("UPDATE faces SET rejected_person_id = NULL WHERE rejected_person_id = ?1", params![1i64]).expect("upd rej");
        conn.execute("DELETE FROM persons WHERE id = ?1", params![1i64]).expect("del p");
        conn.execute_batch("ROLLBACK TO sp_del; RELEASE sp_del").expect("rollback");
    });

    println!("=== B5: Faces on 300k rows ===");
    println!("pending_face_writes : {t_pending:.2} ms ({pending_cnt} dirty)");
    println!("attribute_faces #1  : {t_attr1:.1} ms (auto={}, suggested={})", attr1.auto, attr1.suggested);
    println!("attribute_faces #2  : {t_attr2:.1} ms (auto={}, suggested={})", attr2.auto, attr2.suggested);
    println!("delete_person (1)   : {t_del_person:.2} ms");

    // -----------------------------------------------------------------------
    // B7: SQLite concurrency (SQLITE_BUSY)
    // -----------------------------------------------------------------------
    let busy_count = Arc::new(AtomicUsize::new(0));
    let start_barrier = Arc::new(Barrier::new(2));
    let t_b7 = Instant::now();
    let is_busy = |err: &rusqlite::Error| {
        let msg = err.to_string().to_lowercase();
        msg.contains("locked") || msg.contains("busy")
    };
    let h1 = {
        let pool = pool.clone();
        let busy = busy_count.clone();
        let barrier = start_barrier.clone();
        std::thread::spawn(move || {
            barrier.wait();
            let c = pool.get().expect("t1 conn");
            for batch in 0..30 {
                let lo = batch * 500 + 1;
                let hi = lo + 499;
                match c.unchecked_transaction() {
                    Ok(tx) => {
                        if let Err(e) = tx.execute("UPDATE photos SET rating = rating WHERE id BETWEEN ?1 AND ?2", params![lo, hi]) {
                            if is_busy(&e) { busy.fetch_add(1, Ordering::Relaxed); }
                        }
                        if let Err(e) = tx.commit() {
                            if is_busy(&e) { busy.fetch_add(1, Ordering::Relaxed); }
                        }
                    }
                    Err(e) if is_busy(&e) => { busy.fetch_add(1, Ordering::Relaxed); }
                    Err(_) => {}
                }
            }
        })
    };
    let h2 = {
        let pool = pool.clone();
        let busy = busy_count.clone();
        let barrier = start_barrier.clone();
        std::thread::spawn(move || {
            barrier.wait();
            let c = pool.get().expect("t2 conn");
            for i in 1..=200i64 {
                if let Err(e) = c.execute("UPDATE photos SET rating = rating WHERE id = ?1", params![i * 100]) {
                    if is_busy(&e) { busy.fetch_add(1, Ordering::Relaxed); }
                }
            }
        })
    };
    h1.join().expect("h1");
    h2.join().expect("h2");
    println!("=== B7: SQLite concurrency ===");
    println!("elapsed: {:.1} ms | SQLITE_BUSY errors: {}", t_b7.elapsed().as_secs_f64() * 1000.0, busy_count.load(Ordering::Relaxed));

    drop(conn);
    drop(pool);

    // -----------------------------------------------------------------------
    // B8: r2d2 pool RSS under concurrent readers
    // -----------------------------------------------------------------------
    {
        let pool_b8 = super::init_catalog(&db_str).expect("pool B8");
        let slots = pool_b8.max_size() as usize;
        let (rss_before_b8, _) = memory_mb();
        let b_loaded = Arc::new(Barrier::new(slots + 1));
        let b_release = Arc::new(Barrier::new(slots + 1));
        let mut workers = Vec::with_capacity(slots);
        for _ in 0..slots {
            let p = pool_b8.clone();
            let bl = b_loaded.clone();
            let br = b_release.clone();
            workers.push(std::thread::spawn(move || {
                let c = p.get().expect("b8 conn");
                let _: i64 = c.query_row("SELECT COUNT(*) FROM photo_embeddings WHERE length(vec) > 0", [], |r| r.get(0)).expect("scan");
                bl.wait();
                br.wait();
            }));
        }
        b_loaded.wait();
        let (rss_during_b8, _) = memory_mb();
        b_release.wait();
        for w in workers { w.join().expect("b8 join"); }
        println!("=== B8: r2d2 pool RSS ({slots} concurrent connections) ===");
        println!("RSS before: {rss_before_b8:.1} MB | RSS during: {rss_during_b8:.1} MB | delta: {:+.1} MB", rss_during_b8 - rss_before_b8);
    }

    // -----------------------------------------------------------------------
    // B6: SigLIP 2 on 200k embeddings
    // -----------------------------------------------------------------------
    let pool_b6 = super::init_catalog(&db_str).expect("pool B6");
    let conn_b6 = pool_b6.get().expect("conn B6");
    let (rss0, peak0) = memory_mb();
    let t_load = Instant::now();
    let index = Index::load(&conn_b6, &model.id, model.embed_dim).expect("Index::load");
    let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;
    let (rss1, peak1) = memory_mb();
    assert_eq!(index.len(), PHOTOS);
    drop(index);

    let cache = SearchCache::new(IDLE_RELEASE);
    let query = unit_vector(&mut rng, model.embed_dim);
    let scope_all = SearchScope::default();
    let scope_skip_raw = SearchScope { skip_raw: true, ..Default::default() };
    let scope_folder = SearchScope { folder: Some("C:/photos/042".into()), recursive: true, ..Default::default() };
    semantic_search::search(&cache, &conn_b6, model, Query::Vector(&query), &scope_all, None, || Ok(())).expect("warmup");

    let (t_search_all, _) = time_median(5, || {
        semantic_search::search(&cache, &conn_b6, model, Query::Vector(&query), &scope_all, None, || Ok(())).expect("s_all")
    });
    let (t_search_skip, _) = time_median(5, || {
        semantic_search::search(&cache, &conn_b6, model, Query::Vector(&query), &scope_skip_raw, None, || Ok(())).expect("s_skip")
    });
    let (t_search_sub, _) = time_median(5, || {
        semantic_search::search(&cache, &conn_b6, model, Query::Vector(&query), &scope_folder, None, || Ok(())).expect("s_sub")
    });

    println!("=== B6: SigLIP 2 (200k embeddings) ===");
    println!("Index::load : {load_ms:.1} ms | RSS: {rss0:.1} -> {rss1:.1} MB | Peak: {peak0:.1} -> {peak1:.1} MB");
    println!("search (all, skip_raw=false) : {t_search_all:.2} ms");
    println!("search (all, skip_raw=true)  : {t_search_skip:.2} ms");
    println!("search (folder 2k)           : {t_search_sub:.2} ms");
}
