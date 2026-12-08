//! Searches of the semantic search (spec `dev_tools/Evolutions/feat` semantic search `SigLIP` 2.md, §5.2, §7, §18): in-memory index of
//! the embeddings, text encoder, ranking, relative relevance threshold, idle release.
//!
//! - Index (§5.2): built on the first search from every embedding of the active model (fresh or not: a file whose metadata changed keeps
//!   its embedding until the next analysis), kept as half floats in one contiguous array. Scores are dot products (the vectors are
//!   L2-normalised, so this is the cosine) with the half → float conversion inside the loop, computed by `rayon` over blocks of rows.
//! - Updates: the scan hands each stored batch to `on_batch_stored`, which updates the loaded index in place; any other change of the
//!   tables (data deleted) drops it. A generation counter catches a batch stored while the index was being built: the next search rebuilds.
//! - Text queries (§4.2, §15.4): lowercased, spaces collapsed, wrapped in the template when they have at most 3 words; the tokenizer and
//!   the text model are loaded together (two threads) by the first text query, inside its blocking task, and kept with the index.
//! - Release: nothing exists before the first search. After `IDLE_RELEASE` without a search, a single `tokio` sleeping task (armed by the
//!   first use, re-checking the last use when it wakes) drops the index and the text encoder; the feature being disabled, its data or
//!   model deleted drop them too (a loaded model file could not be deleted on Windows).
//! - Results: the best `MAX_RESULTS` photos of the scope, sorted by decreasing cosine (ties by photo id). The relevance slider of the
//!   interface keeps `cos >= best − Δ` among them (`relevance_cut`): moving it needs no new search (§18).
//! - Keyword suggestions (`semantic_keywords.rs`, §23) use this index and its cache: `Query::Examples` ranks by the mean cosine with the
//!   nearest tagged photos, and the suggestion model of a photo is kept and released with the index.

use rayon::prelude::*;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};
use tauri::State;

use crate::semantic::{f16_to_f32, f32_to_f16, normalise_query, Outcome, Target, TextEncoder};
use crate::semantic_models::{active_model, ensure_enabled, ModelSpec};
use crate::AppState;

/// Hard cap of a result list (§7.1).
pub const MAX_RESULTS: usize = 2000;

/// The index (and the text encoder) are released after this long without a search (§5.2, not exposed in the settings).
pub const IDLE_RELEASE: Duration = Duration::from_secs(5 * 60);

/// Error key: "find similar content" on a photo that has no embedding of the active model.
pub const PHOTO_NOT_ANALYSED_ERROR: &str = "semantic_photo_not_analysed";

/// Error key: a text query with nothing to search for (empty, or only spaces and punctuation).
pub const EMPTY_QUERY_ERROR: &str = "semantic_empty_query";

/// Rows scored by one rayon task: large enough to amortise the task, small enough to spread 100,000 rows over every core.
const ROWS_PER_BLOCK: usize = 2048;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(std::sync::PoisonError::into_inner)
}

// ---------------------------------------------------------------------------
// Index
// ---------------------------------------------------------------------------

/// Size and modification date of the file version an embedding was computed from (as in the tables).
pub type Stamp = (i64, i64);

/// Embeddings of one model, in memory: row `r` is photo `ids[r]`, its vector `vectors[r × dim .. (r + 1) × dim]` (half floats).
pub struct Index {
    model_id: String,
    dim: usize,
    ids: Vec<i64>,
    vectors: Vec<u16>,
    /// File version of each row: tells an up-to-date embedding from one waiting for a new analysis, without a query per photo.
    stamps: Vec<Stamp>,
    /// Row of each photo (updates, query photo of an image search).
    rows: HashMap<i64, usize>,
    /// Value of the cache generation the rows reflect (see `SearchCache`).
    generation: u64,
    /// Unique per index object: with `generation`, tells whether row numbers kept elsewhere (keyword suggestions) still apply.
    epoch: u64,
}

/// Source of `Index::epoch`.
static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);

/// Number of nearest tagged photos whose cosines are averaged by the examples score of a keyword (§8.1, §23).
pub const NEAREST: usize = 5;

impl Index {
    #[cfg(test)]
    pub fn new(model_id: &str, dim: usize) -> Self {
        Self::with_capacity(model_id, dim, 0)
    }

    fn with_capacity(model_id: &str, dim: usize, capacity: usize) -> Self {
        let epoch = NEXT_EPOCH.fetch_add(1, Ordering::Relaxed);
        Index {
            model_id: model_id.to_string(), dim, ids: Vec::with_capacity(capacity), vectors: Vec::with_capacity(capacity.saturating_mul(dim)),
            stamps: Vec::with_capacity(capacity), rows: HashMap::with_capacity(capacity), generation: 0, epoch,
        }
    }

    /// The rows (and their numbers) of this index are those of `(epoch, generation)` (see `SuggestionModel`).
    pub fn version(&self) -> (u64, u64) {
        (self.epoch, self.generation)
    }

    /// Row of a photo.
    pub fn row_of(&self, photo_id: i64) -> Option<usize> {
        self.rows.get(&photo_id).copied()
    }

    /// Cosine of `query` with every row, in row order (one rayon task per block of rows).
    pub fn dots(&self, query: &[f32]) -> Vec<f32> {
        if query.len() != self.dim || self.dim == 0 { return Vec::new(); }
        let dim = self.dim;
        self.vectors.par_chunks(dim * ROWS_PER_BLOCK).flat_map_iter(|block| block.chunks_exact(dim).map(|row| dot_half(query, row)).collect::<Vec<_>>()).collect()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// Every embedding of `model_id` in the database. Rows of another length (damaged) are left out.
    pub fn load(conn: &Connection, model_id: &str, dim: usize) -> Result<Self, String> {
        // Covered by idx_photo_embeddings_model (does not read BLOBs); pre-allocates to avoid doubling RAM peaks on resize.
        let expected = conn
            .query_row("SELECT COUNT(*) FROM photo_embeddings WHERE model_id = ?1", params![model_id], |row| row.get::<_, i64>(0))
            .map_err(|error| error.to_string())?
            .max(0) as usize;
        let mut index = Index::with_capacity(model_id, dim, expected);
        let mut statement = conn
            .prepare("SELECT photo_id, file_size, file_mtime, vec FROM photo_embeddings WHERE model_id = ?1")
            .map_err(|error| error.to_string())?;
        let mut rows = statement.query(params![model_id]).map_err(|error| error.to_string())?;
        while let Some(row) = rows.next().map_err(|error| error.to_string())? {
            let photo_id: i64 = row.get(0).map_err(|error| error.to_string())?;
            let stamp: Stamp = (row.get(1).map_err(|error| error.to_string())?, row.get(2).map_err(|error| error.to_string())?);
            let blob = row.get_ref(3).map_err(|error| error.to_string())?.as_blob().map_err(|error| error.to_string())?;
            if blob.len() != dim * 2 { continue; }
            index.set_halves(photo_id, stamp, blob.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes([pair[0], pair[1]])));
        }
        Ok(index)
    }

    /// Adds the photo, or replaces its vector.
    fn set_halves(&mut self, photo_id: i64, stamp: Stamp, halves: impl Iterator<Item = u16>) {
        if let Some(&row) = self.rows.get(&photo_id) {
            for (slot, half) in self.vectors[row * self.dim..(row + 1) * self.dim].iter_mut().zip(halves) { *slot = half; }
            self.stamps[row] = stamp;
        } else {
            self.rows.insert(photo_id, self.ids.len());
            self.ids.push(photo_id);
            self.vectors.extend(halves.take(self.dim));
            self.stamps.push(stamp);
        }
    }

    /// Adds or replaces the embedding of a photo (stored as half floats, as in the database), computed from the file version `stamp`.
    pub fn upsert(&mut self, photo_id: i64, vector: &[f32], stamp: Stamp) {
        if vector.len() != self.dim { return; }
        self.set_halves(photo_id, stamp, vector.iter().map(|&value| f32_to_f16(value)));
    }

    /// The embedding of a photo now stands for another file version with the same pixels (refreshed by the scan, §6.4).
    pub fn restamp(&mut self, photo_id: i64, stamp: Stamp) {
        if let Some(&row) = self.rows.get(&photo_id) { self.stamps[row] = stamp; }
    }

    /// The photo has an embedding of this file version (same rule as `Standing::Analysed`).
    pub fn is_up_to_date(&self, photo_id: i64, stamp: Stamp) -> bool {
        self.rows.get(&photo_id).is_some_and(|&row| self.stamps[row] == stamp)
    }

    /// Removes the embedding of a photo (the last row takes its place).
    pub fn remove(&mut self, photo_id: i64) {
        let Some(row) = self.rows.remove(&photo_id) else { return };
        let last = self.ids.len() - 1;
        if row != last {
            let moved = self.ids[last];
            self.ids[row] = moved;
            self.vectors.copy_within(last * self.dim..(last + 1) * self.dim, row * self.dim);
            self.stamps[row] = self.stamps[last];
            self.rows.insert(moved, row);
        }
        self.ids.pop();
        self.stamps.pop();
        self.vectors.truncate(last * self.dim);
    }

    /// Embedding of a photo, as floats.
    pub fn vector(&self, photo_id: i64) -> Option<Vec<f32>> {
        let row = *self.rows.get(&photo_id)?;
        Some(self.vectors[row * self.dim..(row + 1) * self.dim].iter().map(|&half| f16_to_f32(half)).collect())
    }

    /// The `cap` best photos accepted by `keep`, by decreasing cosine with `query` (ties by increasing photo id, so the order is stable).
    pub fn rank(&self, query: &[f32], keep: &(dyn Fn(i64) -> bool + Sync), cap: usize) -> Ranking {
        if query.len() != self.dim { return Ranking::default(); }
        self.rank_by(keep, cap, || |row: &[u16]| dot_half(query, row))
    }

    /// The `cap` best photos accepted by `keep`, by decreasing examples score (§8.1): mean of the cosines with the `NEAREST` closest of
    /// `examples` (all of them when there are fewer). Each row is converted to floats once, then compared with every example.
    pub fn rank_nearest(&self, examples: &[Vec<f32>], keep: &(dyn Fn(i64) -> bool + Sync), cap: usize) -> Ranking {
        let dim = self.dim;
        if examples.is_empty() || examples.iter().any(|example| example.len() != dim) { return Ranking::default(); }
        let flat: Vec<f32> = examples.concat();
        self.rank_by(keep, cap, || {
            let mut row_floats = vec![0f32; dim];
            let flat = &flat;
            move |row: &[u16]| {
                for (slot, &half) in row_floats.iter_mut().zip(row) { *slot = f16_to_f32(half); }
                mean_of_nearest(flat.chunks_exact(dim).map(|example| dot_f32(&row_floats, example)), NEAREST).unwrap_or(f32::NEG_INFINITY)
            }
        })
    }

    /// Ranking shared by `rank` and `rank_nearest`: `scorer` makes one scoring function per worker thread (its own buffers), applied to
    /// the half-float row of every photo accepted by `keep`, retaining only the best `cap` hits per thread while counting all matches.
    fn rank_by<S, F>(&self, keep: &(dyn Fn(i64) -> bool + Sync), cap: usize, scorer: S) -> Ranking
    where
        S: Fn() -> F + Sync,
        F: FnMut(&[u16]) -> f32 + Send,
    {
        if self.dim == 0 || cap == 0 { return Ranking::default(); }
        let dim = self.dim;
        let trim = |hits: &mut Vec<Hit>| {
            if hits.len() > cap { hits.select_nth_unstable_by(cap - 1, rank_order); hits.truncate(cap); }
        };
        let (mut hits, total_matched) = self.vectors.par_chunks(dim * ROWS_PER_BLOCK).zip(self.ids.par_chunks(ROWS_PER_BLOCK))
            .fold(|| (scorer(), Vec::new(), 0usize), |(mut score, mut top, mut matched), (vectors, ids)| {
                for (&photo_id, row) in ids.iter().zip(vectors.chunks_exact(dim)) {
                    if keep(photo_id) { matched += 1; top.push(Hit { photo_id, cos: score(row), prob: None }); }
                }
                trim(&mut top);
                (score, top, matched)
            })
            .map(|(_, top, matched)| (top, matched))
            .reduce(|| (Vec::new(), 0usize), |(mut a, ac), (b, bc)| { a.extend(b); trim(&mut a); (a, ac + bc) });
        hits.sort_unstable_by(rank_order);
        Ranking { best: hits.first().map(|hit| hit.cos), hits, capped: total_matched > cap }
    }
}

/// Dot product of a float query with a half-float row, converted on the fly. Eight accumulators: no dependency chain between
/// consecutive additions, so the compiler can keep several multiply-adds in flight (and vectorise).
fn dot_half(query: &[f32], row: &[u16]) -> f32 {
    let mut sums = [0f32; 8];
    let (query_chunks, query_rem) = query.as_chunks::<8>();
    let (row_chunks, row_rem) = row.as_chunks::<8>();
    for (q, r) in query_chunks.iter().zip(row_chunks) {
        for lane in 0..8 { sums[lane] += q[lane] * f16_to_f32(r[lane]); }
    }
    let tail: f32 = query_rem.iter().zip(row_rem).map(|(q, &r)| q * f16_to_f32(r)).sum();
    sums.iter().sum::<f32>() + tail
}

/// Dot product of two float vectors (eight accumulators, as `dot_half`).
pub fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    let mut sums = [0f32; 8];
    let (a_chunks, a_rem) = a.as_chunks::<8>();
    let (b_chunks, b_rem) = b.as_chunks::<8>();
    for (x, y) in a_chunks.iter().zip(b_chunks) {
        for lane in 0..8 { sums[lane] += x[lane] * y[lane]; }
    }
    let tail: f32 = a_rem.iter().zip(b_rem).map(|(x, y)| x * y).sum();
    sums.iter().sum::<f32>() + tail
}

/// Mean of the `k` largest values (all of them when there are fewer); None when there is none. Keeps a small sorted array: no sort of
/// the whole list (a keyword may have thousands of tagged photos).
pub fn mean_of_nearest(values: impl Iterator<Item = f32>, k: usize) -> Option<f32> {
    if k == 0 { return None; }
    let mut top: Vec<f32> = Vec::with_capacity(k + 1);
    for value in values {
        if top.len() == k && value <= top[k - 1] { continue; }
        let at = top.partition_point(|kept| *kept >= value);
        top.insert(at, value);
        top.truncate(k);
    }
    if top.is_empty() { None } else { Some(top.iter().sum::<f32>() / top.len() as f32) }
}

/// Decreasing cosine, then increasing photo id.
fn rank_order(a: &Hit, b: &Hit) -> std::cmp::Ordering {
    b.cos.total_cmp(&a.cos).then(a.photo_id.cmp(&b.photo_id))
}

/// One photo of a result list.
#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub photo_id: i64,
    /// Cosine with the query (−1 to 1; text queries: typically 0.05 to 0.15, §15.3).
    pub cos: f32,
    /// Text queries: sigmoid probability of the match (§2), for the score badge. Image queries: None (the text constants do not apply).
    pub prob: Option<f32>,
}

#[derive(Default, Debug)]
pub struct Ranking {
    /// Cosine of the first photo (None: nothing in the scope has an embedding).
    pub best: Option<f32>,
    pub hits: Vec<Hit>,
    /// More photos than the cap were scored: only the best ones are kept.
    pub capped: bool,
}

/// Relative relevance threshold (§7.1, §15.3): keeps the photos of a sorted list whose cosine is at least `best − delta`.
pub fn relevance_cut(hits: &mut Vec<Hit>, delta: f32) {
    let Some(best) = hits.first().map(|hit| hit.cos) else { return };
    let floor = best - delta.max(0.0);
    let kept = hits.partition_point(|hit| hit.cos >= floor);
    hits.truncate(kept);
}

/// Sigmoid probability of a text match: sigmoid(cos × `logit_scale` + `logit_bias`) (§2, constants of the manifest).
pub fn probability(cos: f32, model: &ModelSpec) -> f32 {
    let logit = f64::from(cos) * f64::from(model.logit_scale) + f64::from(model.logit_bias);
    (1.0 / (1.0 + (-logit).exp())) as f32
}

const QUERY_PUNCTUATION: &[char] = &['«', '»', '…', '–', '—', '‘', '’', '“', '”', '¿', '¡', '·', '•'];

fn is_meaningful_char(c: char) -> bool {
    c.is_alphanumeric() || (!c.is_ascii() && !c.is_whitespace() && !QUERY_PUNCTUATION.contains(&c))
}

/// Text fed to the text encoder: `normalise_query` (lowercase, spaces, template for short queries), or `semantic_empty_query` when
/// the query holds nothing to search for: no letter, digit or other non-ASCII symbol (emoji…), only spaces and punctuation.
pub fn prepare_query(query: &str, model: &ModelSpec) -> Result<String, String> {
    if !query.chars().any(is_meaningful_char) { return Err(EMPTY_QUERY_ERROR.to_string()); }
    Ok(normalise_query(query, model))
}

/// ONNX Runtime threads of the text encoder: a query is interactive (~55 ms), but a few threads are enough for one sentence.
fn text_threads() -> usize {
    std::thread::available_parallelism().map_or(2, std::num::NonZero::get).clamp(1, 4)
}

/// Loads the text encoder of the installed model (errors: `semantic_disabled`, `semantic_model_missing`, `semantic_unsupported_platform`).
pub(crate) fn load_text_encoder(models_dir: &Path, model: &ModelSpec) -> Result<TextEncoder, String> {
    // Checked again here: a disable arriving since the command started must not load a model (release() would wait, then drop it).
    ensure_enabled()?;
    let paths = crate::semantic_models::installed_paths(models_dir, model)?;
    let environment = crate::onnx_runtime::environment(&paths.runtime)?;
    TextEncoder::load(&environment, &paths.text, &paths.tokenizer, model, text_threads())
}

// ---------------------------------------------------------------------------
// Cache: index, idle release
// ---------------------------------------------------------------------------

struct Timer {
    last_use: Instant,
    /// A release task is sleeping.
    armed: bool,
}

/// What the searches keep in memory between two queries, and its release.
///
/// Lock order: `building` before `index`. `generation` counts the changes of the embedding tables: an index built from an older
/// generation is rebuilt by the next search (unless `on_batch_stored` brought it up to date in place).
pub struct SearchCache {
    idle: Duration,
    generation: AtomicU64,
    index: RwLock<Option<Index>>,
    /// Held while an index is built (one build at a time) and while it is released (a build ending after a release would bring it back).
    building: Mutex<()>,
    timer: Mutex<Timer>,
    /// Index builds since creation (tests: an update in place does not reload).
    loads: AtomicUsize,
    /// Text encoder, loaded by the first text query. Held for the whole encoding of a query, so a release waits for it to end and the
    /// model file is really closed when `release` returns.
    text: Mutex<Option<TextEncoder>>,
    /// Tagged rows of each keyword, for the suggestions of a photo (`semantic_keywords.rs)`: built by the first request, released with the
    /// index. Taken while the index is read (lock order: `index`, then `suggestions`).
    suggestions: Mutex<Option<crate::semantic_keywords::SuggestionModel>>,
}

impl SearchCache {
    pub fn new(idle: Duration) -> Arc<Self> {
        Arc::new(SearchCache {
            idle,
            generation: AtomicU64::new(0),
            index: RwLock::new(None),
            building: Mutex::new(()),
            timer: Mutex::new(Timer { last_use: Instant::now(), armed: false }),
            loads: AtomicUsize::new(0),
            text: Mutex::new(None),
            suggestions: Mutex::new(None),
        })
    }

    /// The suggestion model slot (take it only inside `with_index`: lock order).
    pub fn suggestions(&self) -> MutexGuard<'_, Option<crate::semantic_keywords::SuggestionModel>> {
        lock(&self.suggestions)
    }

    /// Notes a use, and arms the release task if none is sleeping. The task sleeps until `idle` after the last use it knows, checks again
    /// when it wakes (a later use moved the deadline), and releases everything once the cache has really been idle that long.
    pub fn touch(self: &Arc<Self>) {
        let mut timer = lock(&self.timer);
        timer.last_use = Instant::now();
        if timer.armed { return; }
        timer.armed = true;
        let cache = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            loop {
                let wait = {
                    let timer = lock(&cache.timer);
                    cache.idle.checked_sub(timer.last_use.elapsed()).filter(|left| !left.is_zero())
                };
                match wait {
                    Some(left) => tokio::time::sleep(left).await,
                    None => break,
                }
            }
            // Releasing may wait for a search in progress: off the async workers.
            let _ = tauri::async_runtime::spawn_blocking(move || cache.release_if_idle()).await;
        });
    }

    /// Release by the idle task: only if no use came in the meantime (checked under the timer lock, so a search starting now either
    /// arms a new task after this release, or prevents it).
    fn release_if_idle(&self) {
        let mut timer = lock(&self.timer);
        if timer.last_use.elapsed() < self.idle {
            // Used again since the task last looked: keep everything and let the next use arm a new task.
            timer.armed = false;
            drop(timer);
            return;
        }
        timer.armed = false;
        self.release();
    }

    /// Drops everything held in memory (the next search loads it again). Waits for a search in progress.
    pub fn release(&self) {
        {
            let _building = lock(&self.building);
            *write(&self.index) = None;
        }
        *lock(&self.suggestions) = None;
        *lock(&self.text) = None;
    }

    /// Runs `task` with the text encoder released and kept from loading until `task` ends (deletion of the model files).
    pub fn without_text_model<R>(&self, task: impl FnOnce() -> R) -> R {
        let mut slot = lock(&self.text);
        *slot = None;
        task()
    }

    /// Embedding of an already normalised query (`prepare_query`), with the encoder loaded by `load` if needed (one load at a time).
    pub fn embed_text(&self, load: impl FnOnce() -> Result<TextEncoder, String>, text: &str) -> Result<Vec<f32>, String> {
        let mut slot = lock(&self.text);
        if slot.is_none() { *slot = Some(load()?); }
        let encoder = slot.as_mut().expect("loaded above");
        encoder.embed(&[text.to_string()])?.pop().ok_or_else(|| "text encoder: no embedding".to_string())
    }

    /// The embedding tables changed outside a scan batch (data deleted): the index is dropped.
    pub fn invalidate(&self) {
        {
            let _building = lock(&self.building);
            let mut index = write(&self.index);
            self.generation.fetch_add(1, Ordering::SeqCst);
            *index = None;
        }
        *lock(&self.suggestions) = None;
    }

    /// A scan stored a batch: the loaded index (if any, and up to date) takes the new embeddings and drops the photos that failed.
    pub fn on_batch_stored(&self, model_id: &str, results: &[(&Target, Outcome)]) {
        let mut index = write(&self.index);
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let Some(index) = index.as_mut() else { return };
        // An index built from an older state is left stale: the next search rebuilds it.
        if index.generation + 1 != generation || index.model_id != model_id { return; }
        for (target, outcome) in results {
            match outcome {
                Outcome::Embedded(vector) => index.upsert(target.photo_id, vector, (target.size, target.mtime)),
                Outcome::Failed(_) => index.remove(target.photo_id),
                // Same pixels, new file version: the vector stays, its stamp follows (a refreshed failure has no row here).
                Outcome::Refreshed => index.restamp(target.photo_id, (target.size, target.mtime)),
                Outcome::Skipped => {}
            }
        }
        index.generation = generation;
    }

    /// Runs `use_index` on an up-to-date index of `model`, built by `load` when there is none (or an outdated one). `load` is called
    /// at most once at a time.
    pub fn with_index<R>(
        &self,
        model: &ModelSpec,
        load: impl FnOnce() -> Result<Index, String>,
        use_index: impl FnOnce(&Index) -> R,
    ) -> Result<R, String> {
        let current = |index: &Option<Index>| {
            index.as_ref().is_some_and(|index| index.model_id == model.id && index.generation == self.generation.load(Ordering::SeqCst))
        };
        {
            let index = read(&self.index);
            if current(&index) { return Ok(use_index(index.as_ref().unwrap())); }
        }
        let _building = lock(&self.building);
        {
            let index = read(&self.index);
            if current(&index) { return Ok(use_index(index.as_ref().unwrap())); } // built by the search we waited for
        }
        // Generation read before the rows: a batch stored during the load makes this index outdated, so it is rebuilt next time.
        let generation = self.generation.load(Ordering::SeqCst);
        // The outdated index is dropped first: never two copies in memory.
        *write(&self.index) = None;
        let mut built = load()?;
        built.generation = generation;
        self.loads.fetch_add(1, Ordering::Relaxed);
        let result = use_index(&built);
        *write(&self.index) = Some(built);
        Ok(result)
    }

    #[cfg(test)]
    pub fn is_loaded(&self) -> bool {
        read(&self.index).is_some()
    }
}

/// The cache of the application: created by the first search, never before.
static CACHE: OnceLock<Arc<SearchCache>> = OnceLock::new();

pub(crate) fn cache() -> &'static Arc<SearchCache> {
    CACHE.get_or_init(|| SearchCache::new(IDLE_RELEASE))
}

/// Disabled feature, deleted data or model: everything is released (no-op when no search ever ran).
pub fn release_all() {
    if let Some(cache) = CACHE.get() { cache.release(); }
}

/// Runs `task` while no text query can hold or load the text model (deletion of the model files).
pub fn without_text_model<R>(task: impl FnOnce() -> R) -> R {
    // Creates the (empty) cache if no search ever ran: a query starting during the deletion must wait too.
    cache().without_text_model(task)
}

/// Embedding tables emptied: the index is dropped.
pub fn invalidate() {
    if let Some(cache) = CACHE.get() { cache.invalidate(); }
}

/// Called by the scan after each stored batch.
pub fn on_batch_stored(model_id: &str, results: &[(&Target, Outcome)]) {
    if let Some(cache) = CACHE.get() { cache.on_batch_stored(model_id, results); }
}

// ---------------------------------------------------------------------------
// Scope and search
// ---------------------------------------------------------------------------

/// Photos searched: a selection (`photoIds`), a folder (`folder`, subfolders if `recursive`), or the whole library (neither); same scopes
/// as the scan. `skipRaw` only changes the `pending` count (RAW files left out of the analysis are not "waiting"): the search itself
/// reads every embedding that exists.
#[derive(Deserialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct SearchScope {
    pub folder: Option<String>,
    pub recursive: bool,
    pub photo_ids: Option<Vec<i64>>,
    pub skip_raw: bool,
}

/// What a search returns (§18).
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SearchResults {
    /// Cosine of the first result (None: no photo of the scope has an embedding).
    pub best: Option<f32>,
    /// Sorted by decreasing cosine, at most `MAX_RESULTS`, cut at `best − relevance` when a relevance was given.
    pub results: Vec<Hit>,
    /// More photos than `MAX_RESULTS` were scored.
    pub capped: bool,
    /// Photos of the scope.
    pub total: usize,
    /// Photos of the scope an analysis would handle (same count as `pending` of `get_semantic_stats` for the same scope and `skipRaw`).
    pub pending: usize,
}

/// A photo of the scope of a search.
struct ScopePhoto {
    id: i64,
    is_raw: bool,
    stamp: Stamp,
}

/// Photos of a scope, with the rules of `semantic::select_targets` (selection, or folder compared with "/" with or without its
/// subfolders, or the whole library), but without its per-photo lookups in the embedding tables: the index answers those (100,000
/// photos: a whole search takes ~40 ms instead of ~270 ms). The scope tests check that both give the same `pending` count.
fn scope_photos(conn: &Connection, scope: &SearchScope) -> Result<Vec<ScopePhoto>, String> {
    let columns = "SELECT id, path, COALESCE(file_size, 0), COALESCE(modified, 0) FROM photos WHERE path IS NOT NULL";
    let map_row = |row: &rusqlite::Row| -> rusqlite::Result<ScopePhoto> {
        let is_raw = crate::thumbnails::is_raw_path(Path::new(row.get_ref(1)?.as_str()?));
        Ok(ScopePhoto { id: row.get(0)?, is_raw, stamp: (row.get(2)?, row.get(3)?) })
    };
    if let Some(ids) = &scope.photo_ids {
        let ids_json = serde_json::to_string(ids).map_err(|error| error.to_string())?;
        let mut statement = conn.prepare(&format!("{columns} AND id IN (SELECT value FROM json_each(?1))")).map_err(|error| error.to_string())?;
        let rows = statement.query_map(params![ids_json], map_row).map_err(|error| error.to_string())?;
        crate::keywords::collect_rows(rows)
    } else if let Some(folder) = &scope.folder {
        let (start, end) = crate::db::folder_bounds(folder);
        let cond = crate::db::folder_range_sql("path", scope.recursive, 1, 2);
        let mut statement = conn.prepare(&format!("{columns} AND {cond}")).map_err(|error| error.to_string())?;
        let rows = statement.query_map(params![start, end], map_row).map_err(|error| error.to_string())?;
        crate::keywords::collect_rows(rows)
    } else {
        let mut statement = conn.prepare(columns).map_err(|error| error.to_string())?;
        let rows = statement.query_map([], map_row).map_err(|error| error.to_string())?;
        crate::keywords::collect_rows(rows)
    }
}

/// Recorded failures of the model, with the file version that failed (a small table: read whole).
fn current_failures(conn: &Connection, model_id: &str) -> Result<HashMap<i64, Stamp>, String> {
    let mut statement =
        conn.prepare("SELECT photo_id, file_size, file_mtime FROM photo_embedding_failures WHERE model_id = ?1").map_err(|error| error.to_string())?;
    let rows = statement.query_map(params![model_id], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?)))).map_err(|error| error.to_string())?;
    Ok(crate::keywords::collect_rows(rows)?.into_iter().collect())
}

/// The query of a search.
pub enum Query<'a> {
    /// Text embedding (text search): the results carry their probability.
    Vector(&'a [f32]),
    /// Photo whose embedding is the query (similar content): the photo itself is left out of the results.
    Photo(i64),
    /// Embeddings of the photos tagged with a keyword (keyword candidates, §8.1): each photo scores the mean of its cosines with the
    /// `NEAREST` closest examples (`Hit::cos` holds that mean); no probability.
    Examples(&'a [Vec<f32>]),
}

/// A search on the database `conn`, with the index of `cache` (built by this call when needed). `gate` is checked before the index is
/// built (the commands pass `ensure_enabled`). `relevance`: optional Δ applied here (None: every capped candidate, the interface
/// filters them with its slider).
pub fn search(
    cache: &SearchCache,
    conn: &Connection,
    model: &ModelSpec,
    query: Query<'_>,
    scope: &SearchScope,
    relevance: Option<f32>,
    gate: fn() -> Result<(), String>,
) -> Result<SearchResults, String> {
    search_excluding(cache, conn, model, query, scope, relevance, gate, &HashSet::new())
}

/// `search`, with the photos of `exclude` left out of the results (keyword candidates: photos already tagged, or whose suggestion was
/// dismissed). They still count in `total` and `pending`, which describe the scope.
#[allow(clippy::too_many_arguments)]
pub fn search_excluding(
    cache: &SearchCache,
    conn: &Connection,
    model: &ModelSpec,
    query: Query<'_>,
    scope: &SearchScope,
    relevance: Option<f32>,
    gate: fn() -> Result<(), String>,
    exclude: &HashSet<i64>,
) -> Result<SearchResults, String> {
    let photos = scope_photos(conn, scope)?;
    let mut members = HashSet::with_capacity(photos.len());
    members.extend(photos.iter().map(|photo| photo.id).filter(|id| !exclude.contains(id)));
    let failures = current_failures(conn, &model.id)?;

    let load = || {
        gate()?;
        Index::load(conn, &model.id, model.embed_dim)
    };
    let (ranking, pending) = cache.with_index(model, load, |index| -> Result<(Ranking, usize), String> {
        // Same rule as `Standing::Pending` (get_semantic_stats, the scan), read from the index instead of one query per photo.
        let pending = photos
            .iter()
            .filter(|photo| !index.is_up_to_date(photo.id, photo.stamp) && failures.get(&photo.id) != Some(&photo.stamp))
            .filter(|photo| !scope.skip_raw || !photo.is_raw)
            .count();
        let ranking = match query {
            Query::Vector(vector) => index.rank(vector, &|id| members.contains(&id), MAX_RESULTS),
            Query::Photo(photo_id) => {
                let vector = index.vector(photo_id).ok_or_else(|| PHOTO_NOT_ANALYSED_ERROR.to_string())?;
                index.rank(&vector, &|id| id != photo_id && members.contains(&id), MAX_RESULTS)
            }
            Query::Examples(examples) => index.rank_nearest(examples, &|id| members.contains(&id), MAX_RESULTS),
        };
        Ok((ranking, pending))
    })??;
    let total = photos.len();
    let mut results = ranking.hits;
    if let Query::Vector(_) = query {
        for hit in &mut results { hit.prob = Some(probability(hit.cos, model)); }
    }
    if let Some(delta) = relevance.filter(|delta| delta.is_finite()) { relevance_cut(&mut results, delta); }
    Ok(SearchResults { best: ranking.best, results, capped: ranking.capped, total, pending })
}

/// Free-text search (§7.1): photos of `scope` whose content best matches `query`, with their probability. The first query loads the text
/// encoder (~1.5 s); the next ones take ~55 ms plus the search. `relevance`: optional Δ (see `search`). Errors: `semantic_disabled`,
/// `semantic_empty_query`, `semantic_model_missing`, `semantic_unsupported_platform`, or a message.
#[tauri::command]
pub async fn semantic_search_text(
    state: State<'_, AppState>,
    query: String,
    scope: SearchScope,
    relevance: Option<f32>,
) -> Result<SearchResults, String> {
    ensure_enabled()?;
    let model = active_model();
    let fed = prepare_query(&query, model)?;
    let pool = state.pool();
    let models_dir = crate::face_models::models_dir(&state);
    let cache = cache();
    cache.touch();
    let outcome = tokio::task::spawn_blocking(move || {
        // Checked again right before loading: a disable arriving after the check above has already released the cache, and a model loaded
        // now would stay in memory until the idle release.
        let vector = cache.embed_text(
            || {
                ensure_enabled()?;
                load_text_encoder(&models_dir, model)
            },
            &fed,
        )?;
        let conn = pool.get().map_err(|error| error.to_string())?;
        search(cache, &conn, model, Query::Vector(&vector), &scope, relevance, ensure_enabled)
    })
    .await
    .map_err(|error| error.to_string())?;
    cache.touch();
    outcome
}

/// "Find similar content" (§7.2): photos of `scope` whose content is closest to the photo `photoId` (left out of the results).
/// `relevance`: optional Δ (see `search`). Errors: `semantic_disabled`, `semantic_photo_not_analysed`, or a message.
#[tauri::command]
pub async fn semantic_search_image(
    state: State<'_, AppState>,
    photo_id: i64,
    scope: SearchScope,
    relevance: Option<f32>,
) -> Result<SearchResults, String> {
    ensure_enabled()?;
    let pool = state.pool();
    let cache = cache();
    cache.touch();
    let outcome = tokio::task::spawn_blocking(move || {
        let conn = pool.get().map_err(|error| error.to_string())?;
        search(cache, &conn, active_model(), Query::Photo(photo_id), &scope, relevance, ensure_enabled)
    })
    .await
    .map_err(|error| error.to_string())?;
    cache.touch(); // the idle delay counts from the end of the search
    outcome
}

/// Photos of `scope` that carry a keyword named `query` (whole name, case ignored, at any level of the tree), by increasing id. The toolbar
/// box shares its text with the keyword search: these photos come before the content results.
///
/// Several keywords: with a comma, each part is a keyword ("new york, castle"); without one, the whole text is tried first (keywords can
/// contain spaces), then each word. Words that are no keyword are ignored (they still feed the content search); a photo must carry every
/// keyword that exists.
pub fn keyword_photo_ids(conn: &Connection, query: &str, scope: &SearchScope) -> Result<Vec<i64>, String> {
    let exists = |key: &str| -> Result<bool, String> {
        conn.query_row("SELECT EXISTS(SELECT 1 FROM keyword_nodes WHERE name_key = ?1)", params![key], |row| row.get::<_, bool>(0))
            .map_err(|error| error.to_string())
    };
    let keys: Vec<String> = if query.contains(',') {
        query.split(',').map(crate::keywords::name_key).filter(|key| !key.is_empty()).collect()
    } else {
        let whole = crate::keywords::name_key(query);
        if whole.is_empty() { Vec::new() } else if exists(&whole)? { vec![whole] } else { query.split_whitespace().map(crate::keywords::name_key).collect() }
    };
    let mut known = Vec::new();
    for key in keys {
        if !known.contains(&key) && exists(&key)? { known.push(key); }
    }
    if known.is_empty() { return Ok(Vec::new()); }
    let mut statement = conn
        .prepare("SELECT DISTINCT pk.photo_id FROM photo_keywords pk JOIN keyword_nodes k ON k.id = pk.keyword_id WHERE k.name_key = ?1")
        .map_err(|error| error.to_string())?;
    let mut tagged: Option<HashSet<i64>> = None;
    for key in &known {
        let rows = statement.query_map(params![key], |row| row.get::<_, i64>(0)).map_err(|error| error.to_string())?;
        let found: HashSet<i64> = crate::keywords::collect_rows(rows)?.into_iter().collect();
        tagged = Some(match tagged { Some(previous) => previous.intersection(&found).copied().collect(), None => found });
    }
    let tagged = tagged.unwrap_or_default();
    if tagged.is_empty() { return Ok(Vec::new()); }
    let mut ids: Vec<i64> = scope_photos(conn, scope)?.into_iter().map(|photo| photo.id).filter(|id| tagged.contains(id)).collect();
    ids.sort_unstable();
    Ok(ids)
}

/// Lowercases `text` and folds accented Latin characters and combining diacritics so text searches ignore case and accents.
fn fold_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        for lc in ch.to_lowercase() {
            match lc {
                '\u{0300}'..='\u{036F}' => {}
                'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => out.push('a'),
                'æ' => out.push_str("ae"),
                'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => out.push('c'),
                'ð' | 'ď' | 'đ' => out.push('d'),
                'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => out.push('e'),
                'ĝ' | 'ğ' | 'ġ' | 'ģ' => out.push('g'),
                'ĥ' | 'ħ' => out.push('h'),
                'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => out.push('i'),
                'ĵ' => out.push('j'),
                'ķ' => out.push('k'),
                'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => out.push('l'),
                'ñ' | 'ń' | 'ņ' | 'ň' => out.push('n'),
                'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => out.push('o'),
                'œ' => out.push_str("oe"),
                'ŕ' | 'ŗ' | 'ř' => out.push('r'),
                'ß' => out.push_str("ss"),
                'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => out.push('s'),
                'ţ' | 'ť' | 'ŧ' | 'ț' => out.push('t'),
                'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => out.push('u'),
                'ŵ' => out.push('w'),
                'ý' | 'ÿ' | 'ŷ' => out.push('y'),
                'ź' | 'ż' | 'ž' => out.push('z'),
                _ => out.push(lc),
            }
        }
    }
    out
}

/// Splits a query into folded non-empty terms on whitespace and commas, trimming leading/trailing punctuation.
fn query_terms(query: &str) -> Vec<String> {
    fold_text(query)
        .split(|c: char| c.is_whitespace() || c == ',')
        .map(|part| part.trim_matches(|c| !is_meaningful_char(c)).to_string())
        .filter(|term| !term.is_empty())
        .collect()
}

/// Photos of `scope` whose `title` or `caption` contains all terms of `query` (case and accent insensitive, ANDed across both fields),
/// sorted by increasing photo id. Covered by the partial index `idx_photos_has_text`.
pub fn text_photo_ids(conn: &Connection, query: &str, scope: &SearchScope) -> Result<Vec<i64>, String> {
    let terms = query_terms(query);
    if terms.is_empty() { return Ok(Vec::new()); }
    if scope.photo_ids.as_ref().is_some_and(Vec::is_empty) { return Ok(Vec::new()); }
    let visible = crate::privacy::visible_condition("");
    let base = format!("SELECT id, title, caption FROM photos WHERE (title != '' OR caption != '') AND ({visible})");
    let map_row = |row: &rusqlite::Row| -> rusqlite::Result<(i64, String, String)> {
        Ok((
            row.get(0)?,
            row.get::<_, Option<String>>(1)?.unwrap_or_default(),
            row.get::<_, Option<String>>(2)?.unwrap_or_default(),
        ))
    };
    let rows = if let Some(ids) = &scope.photo_ids {
        let ids_json = serde_json::to_string(ids).map_err(|error| error.to_string())?;
        let mut statement = conn.prepare(&format!("{base} AND id IN (SELECT value FROM json_each(?1))")).map_err(|error| error.to_string())?;
        let mapped = statement.query_map(params![ids_json], map_row).map_err(|error| error.to_string())?;
        crate::keywords::collect_rows(mapped)?
    } else if let Some(folder) = &scope.folder {
        let (start, end) = crate::db::folder_bounds(folder);
        let cond = crate::db::folder_range_sql("path", scope.recursive, 1, 2);
        let mut statement = conn.prepare(&format!("{base} AND {cond}")).map_err(|error| error.to_string())?;
        let mapped = statement.query_map(params![start, end], map_row).map_err(|error| error.to_string())?;
        crate::keywords::collect_rows(mapped)?
    } else {
        let mut statement = conn.prepare(&base).map_err(|error| error.to_string())?;
        let mapped = statement.query_map([], map_row).map_err(|error| error.to_string())?;
        crate::keywords::collect_rows(mapped)?
    };
    let mut ids: Vec<i64> = rows
        .into_iter()
        .filter_map(|(id, title, caption)| {
            let folded_title = if title.is_empty() { String::new() } else { fold_text(&title) };
            let folded_caption = if caption.is_empty() { String::new() } else { fold_text(&caption) };
            let matched = terms.iter().all(|term| folded_title.contains(term.as_str()) || folded_caption.contains(term.as_str()));
            matched.then_some(id)
        })
        .collect();
    ids.sort_unstable();
    Ok(ids)
}

#[derive(Serialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct MetadataSearchResults {
    pub keyword_ids: Vec<i64>,
    pub text_ids: Vec<i64>,
}

/// Photos of `scope` matching the toolbar query in their keywords (`include_keywords`) or in their title/description.
/// Needs no AI model: it only reads the catalogue tables.
#[tauri::command]
pub async fn search_metadata_photos(
    state: State<'_, AppState>,
    query: String,
    scope: SearchScope,
    include_keywords: bool,
) -> Result<MetadataSearchResults, String> {
    let pool = state.pool();
    tokio::task::spawn_blocking(move || {
        let conn = pool.get().map_err(|error| error.to_string())?;
        let keyword_ids = if include_keywords { keyword_photo_ids(&conn, &query, &scope)? } else { Vec::new() };
        let text_ids = text_photo_ids(&conn, &query, &scope)?;
        Ok(MetadataSearchResults { keyword_ids, text_ids })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
#[path = "tests/semantic_search.rs"]
mod tests;
