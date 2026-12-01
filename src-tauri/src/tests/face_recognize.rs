//! Tests of `face_recognize.rs`: alignment on the `SFace` template and embedding blobs.

use super::*;

#[test]
fn alignment_of_template_points_is_identity() {
    // Une image dont les repères sont déjà ceux du gabarit ressort inchangée.
    let mut rgb = vec![0u8; FACE_SIDE * FACE_SIDE * 3];
    for (index, value) in rgb.iter_mut().enumerate() { *value = (index % 251) as u8; }
    let mut landmarks = [0f32; 10];
    for (point, [x, y]) in TEMPLATE.iter().enumerate() { landmarks[point * 2] = *x; landmarks[point * 2 + 1] = *y; }
    let aligned = align(&rgb, FACE_SIDE, FACE_SIDE, &landmarks).expect("repères du gabarit : alignement possible");
    let center = (56 * FACE_SIDE + 56) * 3;
    assert_eq!(aligned[center], rgb[center]);
}

#[test]
fn blob_round_trip() {
    let embedding: Vec<f32> = (0..EMBEDDING_SIZE).map(|index| index as f32 / 100.0).collect();
    assert_eq!(embedding_from_blob(&embedding_blob(&embedding)), Some(embedding));
}

fn unit_embedding(angle: f32) -> Vec<f32> {
    let mut v = vec![0f32; EMBEDDING_SIZE];
    v[0] = angle.cos();
    v[1] = angle.sin();
    v
}

fn add_person(conn: &Connection, name: &str) -> i64 {
    conn.execute("INSERT INTO persons (name, name_key) VALUES (?1, ?2)", params![name, name.to_lowercase()]).unwrap();
    conn.last_insert_rowid()
}

fn add_face(conn: &Connection, photo_id: i64, state: &str, person_id: Option<i64>, rejected: Option<i64>, angle: f32) -> i64 {
    conn.execute(
        "INSERT INTO faces (photo_id, x, y, w, h, origin, state, person_id, rejected_person_id, embedding, model_id)
         VALUES (?1, 0.1, 0.1, 0.2, 0.2, 'detected', ?2, ?3, ?4, ?5, ?6)",
        params![photo_id, state, person_id, rejected, embedding_blob(&unit_embedding(angle)), MODEL_ID],
    )
    .unwrap();
    conn.last_insert_rowid()
}

fn face_row(conn: &Connection, id: i64) -> (String, Option<i64>, Option<i64>, Option<f64>, Option<f64>) {
    conn.query_row("SELECT state, person_id, suggested_person_id, score, margin FROM faces WHERE id = ?1", [id], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
    })
    .unwrap()
}

#[test]
fn attribute_faces_zero_one_and_multiple_persons_and_rejected() {
    let (_dir, pool) = crate::test_support::temp_catalog();
    let conn = pool.get().unwrap();
    let photo = crate::test_support::insert_photo(&conn, "C:/photos/a.jpg");
    let thresholds = Thresholds { auto: 0.70, suggestion: 0.50, margin: 0.15 };

    // 0 persons: s1 = 0.0, s2 = 0.0, margin = 0.0.
    let f_zero = add_face(&conn, photo, "unknown", None, None, 0.2);
    let s = attribute_faces(&conn, None, thresholds).unwrap();
    assert_eq!((s.auto, s.suggested), (0, 0));
    assert_eq!(face_row(&conn, f_zero), ("unknown".into(), None, None, Some(0.0), Some(0.0)));

    // 1 person (A at angle 0.0): s2 = 0.0, margin = s1 (including negative cosine).
    let a = add_person(&conn, "Alice");
    add_face(&conn, photo, "confirmed", Some(a), None, 0.0);
    let f_sugg = add_face(&conn, photo, "unknown", None, None, 0.9); // cos ≈ 0.622 -> suggested
    let f_neg = add_face(&conn, photo, "unknown", None, None, 2.5); // cos ≈ -0.801 -> unknown, margin = s1
    let f_rej_a = add_face(&conn, photo, "unknown", None, Some(a), 0.2); // A rejected -> 0 eligible persons
    let s = attribute_faces(&conn, None, thresholds).unwrap();
    assert_eq!((s.auto, s.suggested), (1, 1));
    let (st, pid, sid, sc, mg) = face_row(&conn, f_zero);
    assert_eq!((st.as_str(), pid, sid), ("auto", Some(a), None));
    assert!((sc.unwrap() - f64::from(0.2f32.cos())).abs() < 1e-5 && (mg.unwrap() - sc.unwrap()).abs() < 1e-5);
    let (st, pid, sid, sc, mg) = face_row(&conn, f_sugg);
    assert_eq!((st.as_str(), pid, sid), ("suggested", None, Some(a)));
    assert!((mg.unwrap() - sc.unwrap()).abs() < 1e-5);
    let (st, pid, sid, sc, mg) = face_row(&conn, f_neg);
    assert_eq!((st.as_str(), pid, sid), ("unknown", None, None));
    assert!((sc.unwrap() - f64::from(2.5f32.cos())).abs() < 1e-5 && (mg.unwrap() - sc.unwrap()).abs() < 1e-5);
    assert_eq!(face_row(&conn, f_rej_a), ("unknown".into(), None, None, Some(0.0), Some(0.0)));

    // >=2 persons (add B at angle 0.35): top-2 margin & rejected_person_id.
    let b = add_person(&conn, "Bob");
    add_face(&conn, photo, "confirmed", Some(b), None, 0.35);
    let f_clear_a = add_face(&conn, photo, "unknown", None, None, -0.5); // cos(A)=0.878, cos(B)=0.660, margin=0.218 -> auto A
    let f_rej_b = add_face(&conn, photo, "unknown", None, Some(b), 0.2); // B rejected -> only A -> auto A
    let s = attribute_faces(&conn, None, thresholds).unwrap();
    // auto: f_sugg (B), f_rej_a (B), f_clear_a (A), f_rej_b (A); suggested: f_zero (B, small margin).
    assert_eq!((s.auto, s.suggested), (4, 1));
    let (st, pid, sid, sc, mg) = face_row(&conn, f_zero);
    assert_eq!((st.as_str(), pid, sid), ("suggested", None, Some(b)));
    assert!((sc.unwrap() - f64::from(0.15f32.cos())).abs() < 1e-5);
    assert!((mg.unwrap() - f64::from(0.15f32.cos() - 0.2f32.cos())).abs() < 1e-5);
    assert_eq!((face_row(&conn, f_clear_a).0.as_str(), face_row(&conn, f_clear_a).1), ("auto", Some(a)));
    assert_eq!((face_row(&conn, f_rej_b).0.as_str(), face_row(&conn, f_rej_b).1), ("auto", Some(a)));
    assert_eq!((face_row(&conn, f_rej_a).0.as_str(), face_row(&conn, f_rej_a).1), ("auto", Some(b)));
}

#[test]
fn attribute_faces_skips_noop_updates_and_updates_when_null_or_changed() {
    let (_dir, pool) = crate::test_support::temp_catalog();
    let conn = pool.get().unwrap();
    let photo = crate::test_support::insert_photo(&conn, "C:/photos/a.jpg");
    let a = add_person(&conn, "Alice");
    add_face(&conn, photo, "confirmed", Some(a), None, 0.0);
    let cand = add_face(&conn, photo, "unknown", None, None, 0.2);
    let thresholds = Thresholds { auto: 0.70, suggestion: 0.50, margin: 0.15 };

    // First attribution writes state + score/margin.
    let before = conn.total_changes();
    let s = attribute_faces(&conn, None, thresholds).unwrap();
    assert_eq!((s.auto, conn.total_changes() - before), (1, 1));
    let exact_score = face_row(&conn, cand).3.unwrap();

    // Unchanged run skips the UPDATE while preserving summary counts.
    let before = conn.total_changes();
    let s = attribute_faces(&conn, None, thresholds).unwrap();
    assert_eq!((s.auto, conn.total_changes() - before), (1, 0));

    // Drift smaller than 1e-4 skips the UPDATE.
    conn.execute("UPDATE faces SET score = ?1 WHERE id = ?2", params![exact_score - 5e-5, cand]).unwrap();
    let before = conn.total_changes();
    attribute_faces(&conn, None, thresholds).unwrap();
    assert_eq!(conn.total_changes() - before, 0);

    // Drift >= 1e-4 triggers an UPDATE.
    conn.execute("UPDATE faces SET score = ?1 WHERE id = ?2", params![exact_score - 1.5e-4, cand]).unwrap();
    let before = conn.total_changes();
    attribute_faces(&conn, None, thresholds).unwrap();
    assert_eq!(conn.total_changes() - before, 1);
    assert!((face_row(&conn, cand).3.unwrap() - exact_score).abs() < 1e-9);

    // NULL score or margin always triggers an UPDATE.
    conn.execute("UPDATE faces SET score = NULL WHERE id = ?1", [cand]).unwrap();
    let before = conn.total_changes();
    attribute_faces(&conn, None, thresholds).unwrap();
    assert_eq!(conn.total_changes() - before, 1);
    assert!((face_row(&conn, cand).3.unwrap() - exact_score).abs() < 1e-9);

    conn.execute("UPDATE faces SET margin = NULL WHERE id = ?1", [cand]).unwrap();
    let before = conn.total_changes();
    attribute_faces(&conn, None, thresholds).unwrap();
    assert_eq!(conn.total_changes() - before, 1);
    assert!((face_row(&conn, cand).4.unwrap() - exact_score).abs() < 1e-9);
}
