use std::collections::{BinaryHeap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Instant;

use crossbeam_channel::{unbounded, Receiver, Sender};
use nit_core::{SearchResultFile, SearchResultMatch};

const INDEX_BATCH_SIZE: usize = 400;
pub(crate) const MAX_FILE_RESULTS: usize = 2000;
const MATCH_BATCH_SIZE: usize = 48;
pub(crate) const MAX_MATCH_RESULTS: usize = 2000;
const MAX_SEARCH_FILE_BYTES: u64 = 5 * 1024 * 1024;
const CONTENT_CACHE_BYTES: usize = 16 * 1024 * 1024;
// Also bound stamp and map overhead in projects with many tiny files.
const CONTENT_CACHE_FILES: usize = 8192;
const BINARY_SNIFF_BYTES: usize = 8 * 1024;
const SNIPPET_MAX_CHARS: usize = 180;

#[derive(Clone, Debug)]
pub struct IndexedFile {
    pub rel_path: Arc<Path>,
    pub rel_lower: String,
}

// Both search modes see exactly the same sorted path set. The content
// worker requests a snapshot through the index queue so a query sent
// during an F5 rebuild waits for that build without blocking the UI.
pub struct PathSnapshot {
    root: PathBuf,
    show_hidden: bool,
    show_ignored: bool,
    paths: Vec<Arc<Path>>,
}

type Snapshot = Result<Arc<PathSnapshot>, String>;

pub enum IndexCommand {
    BuildIndex {
        generation: u64,
        root: PathBuf,
        show_hidden: bool,
        show_ignored: bool,
    },
    Snapshot(Sender<Snapshot>),
    Shutdown,
}

pub enum IndexEvent {
    Started {
        generation: u64,
    },
    Batch {
        generation: u64,
        files: Vec<IndexedFile>,
        total_indexed: usize,
    },
    Done {
        generation: u64,
        total_files: usize,
        duration_ms: u128,
    },
    Error {
        generation: u64,
        message: String,
    },
}

pub struct FileIndexRunner {
    cmd_tx: Sender<IndexCommand>,
    pub events: Receiver<IndexEvent>,
    handle: Option<JoinHandle<()>>,
    active_generation: Arc<AtomicU64>,
}

impl FileIndexRunner {
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = unbounded();
        let (event_tx, event_rx) = unbounded();
        let active_generation = Arc::new(AtomicU64::new(0));
        let gen = Arc::clone(&active_generation);
        let handle = thread::Builder::new()
            .name("nit-search-index".into())
            .spawn(move || index_coordinator_loop(cmd_rx, event_tx, gen))
            .expect("spawn index coordinator");
        Self {
            cmd_tx,
            events: event_rx,
            handle: Some(handle),
            active_generation,
        }
    }

    pub fn build(&self, generation: u64, root: PathBuf, show_hidden: bool, show_ignored: bool) {
        self.active_generation.store(generation, Ordering::Relaxed);
        let _ = self.cmd_tx.send(IndexCommand::BuildIndex {
            generation,
            root,
            show_hidden,
            show_ignored,
        });
    }

    pub fn shutdown(&mut self) {
        self.active_generation.store(u64::MAX, Ordering::Relaxed);
        let _ = self.cmd_tx.send(IndexCommand::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn index_coordinator_loop(
    cmd_rx: Receiver<IndexCommand>,
    event_tx: Sender<IndexEvent>,
    active_generation: Arc<AtomicU64>,
) {
    // The sender publishes the newest generation before enqueueing. Run on
    // this dedicated thread so rapid filter changes never pile up Git jobs.
    let mut snapshot = Err("File index is not ready".to_string());
    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            IndexCommand::BuildIndex {
                generation,
                root,
                show_hidden,
                show_ignored,
            } => {
                if active_generation.load(Ordering::Relaxed) == generation {
                    snapshot = run_index_worker(
                        generation,
                        root,
                        show_hidden,
                        show_ignored,
                        Arc::clone(&active_generation),
                        event_tx.clone(),
                    );
                }
            }
            IndexCommand::Snapshot(tx) => {
                let _ = tx.send(snapshot.clone());
            }
            IndexCommand::Shutdown => return,
        }
    }
}

fn run_index_worker(
    generation: u64,
    root: PathBuf,
    show_hidden: bool,
    show_ignored: bool,
    active_generation: Arc<AtomicU64>,
    event_tx: Sender<IndexEvent>,
) -> Snapshot {
    let start = Instant::now();
    let _ = event_tx.send(IndexEvent::Started { generation });

    let rel_paths = match list_index_paths(
        &root,
        show_hidden,
        show_ignored,
        Command::new("git"),
        || active_generation.load(Ordering::Relaxed) != generation,
    ) {
        Ok(v) => v,
        Err(err) => {
            let _ = event_tx.send(IndexEvent::Error {
                generation,
                message: err.clone(),
            });
            return Err(err);
        }
    };

    let mut paths = Vec::with_capacity(rel_paths.len());
    let mut batch: Vec<IndexedFile> = Vec::with_capacity(INDEX_BATCH_SIZE);
    let mut total = 0usize;
    for rel_path in rel_paths {
        if active_generation.load(Ordering::Relaxed) != generation {
            return Err("Index superseded".into());
        }
        let rel_path: Arc<Path> = rel_path.into();
        batch.push(IndexedFile {
            rel_lower: path_label(&rel_path).to_ascii_lowercase(),
            rel_path: Arc::clone(&rel_path),
        });
        paths.push(rel_path);
        total += 1;
        if batch.len() >= INDEX_BATCH_SIZE {
            let files = std::mem::take(&mut batch);
            let _ = event_tx.send(IndexEvent::Batch {
                generation,
                files,
                total_indexed: total,
            });
            batch = Vec::with_capacity(INDEX_BATCH_SIZE);
        }
    }

    if !batch.is_empty() {
        let _ = event_tx.send(IndexEvent::Batch {
            generation,
            files: batch,
            total_indexed: total,
        });
    }

    let _ = event_tx.send(IndexEvent::Done {
        generation,
        total_files: total,
        duration_ms: start.elapsed().as_millis(),
    });
    Ok(Arc::new(PathSnapshot {
        root,
        show_hidden,
        show_ignored,
        paths,
    }))
}

fn list_index_paths(
    root: &Path,
    show_hidden: bool,
    show_ignored: bool,
    mut git: Command,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<PathBuf>, String> {
    // Without --exclude-standard, --others already includes ignored files.
    git.arg("-C")
        .arg(root)
        .args(["ls-files", "-z", "--cached", "--others"]);
    if !show_ignored {
        git.arg("--exclude-standard");
    }
    let output = git.stdin(Stdio::null()).stderr(Stdio::null()).output();
    let output = match output {
        Ok(output) if output.status.success() => output,
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("git spawn failed: {e}"))
        }
        // Git may be absent, or this workspace may be outside a repository.
        _ => return fs_walk_files(root, show_hidden, cancelled),
    };

    let mut files = Vec::new();
    for part in output.stdout.split(|b| *b == 0) {
        if cancelled() {
            return Ok(Vec::new());
        }
        if part.is_empty() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            files.push(PathBuf::from(std::ffi::OsStr::from_bytes(part)));
        }
        #[cfg(not(unix))]
        files.push(PathBuf::from(
            std::str::from_utf8(part).map_err(|err| err.to_string())?,
        ));
    }
    if !show_hidden {
        files.retain(|p| !is_hidden_rel_path(p));
    }
    files.sort_unstable();
    files.dedup();
    Ok(files)
}

fn fs_walk_files(
    root: &Path,
    show_hidden: bool,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<PathBuf>, String> {
    let mut stack = vec![root.to_path_buf()];
    let mut out = Vec::new();
    while let Some(dir) = stack.pop() {
        if cancelled() {
            return Ok(Vec::new());
        }
        let read_dir = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if dir != root && e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("Failed to read {}: {e}", dir.display())),
        };
        for entry in read_dir {
            if cancelled() {
                return Ok(Vec::new());
            }
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            if name == ".git" || (!show_hidden && name.as_encoded_bytes().starts_with(b".")) {
                continue;
            }
            let path = entry.path();
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.to_string()),
            };
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() {
                let rel = match path.strip_prefix(root) {
                    Ok(rel) => rel,
                    Err(_) => path.as_path(),
                };
                out.push(rel.to_path_buf());
            }
        }
    }
    out.sort_unstable();
    Ok(out)
}

fn is_hidden_rel_path(rel: &Path) -> bool {
    rel.iter()
        .any(|name| name.as_encoded_bytes().starts_with(b"."))
}

// Never use this lossy display/matching string to reconstruct an open path.
fn path_label(rel: &Path) -> String {
    #[cfg(windows)]
    return rel.to_string_lossy().replace('\\', "/");
    #[cfg(not(windows))]
    rel.to_string_lossy().into_owned()
}

pub enum FuzzyCommand {
    ResetIndex {
        generation: u64,
        root: PathBuf,
    },
    IndexBatch {
        generation: u64,
        files: Vec<IndexedFile>,
    },
    IndexDone {
        generation: u64,
    },
    Query {
        generation: u64,
        query: String,
    },
    Shutdown,
}

pub enum FuzzyEvent {
    ResultsReplace {
        generation: u64,
        results: Vec<SearchResultFile>,
        total_indexed: usize,
        total_matches: usize,
        duration_ms: u128,
    },
    ResultsAppend {
        generation: u64,
        results: Vec<SearchResultFile>,
        total_indexed: usize,
    },
}

pub struct FuzzyMatcherRunner {
    cmd_tx: Sender<FuzzyCommand>,
    pub events: Receiver<FuzzyEvent>,
    handle: Option<JoinHandle<()>>,
    active_query: Arc<AtomicU64>,
}

impl FuzzyMatcherRunner {
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = unbounded();
        let (event_tx, event_rx) = unbounded();
        let active_query = Arc::new(AtomicU64::new(0));
        let generation = Arc::clone(&active_query);
        let handle = thread::Builder::new()
            .name("nit-search-fuzzy".into())
            .spawn(move || fuzzy_loop(cmd_rx, event_tx, &generation))
            .expect("spawn fuzzy matcher");
        Self {
            cmd_tx,
            events: event_rx,
            handle: Some(handle),
            active_query,
        }
    }

    pub fn send(&self, cmd: FuzzyCommand) {
        // Interrupt an expensive score pass immediately. Index batches
        // belong to the current query and must not cancel it.
        match &cmd {
            FuzzyCommand::Query { generation, .. } => {
                self.active_query.store(*generation, Ordering::Relaxed)
            }
            FuzzyCommand::ResetIndex { .. } | FuzzyCommand::Shutdown => {
                self.active_query.store(0, Ordering::Relaxed)
            }
            _ => {}
        }
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn shutdown(&mut self) {
        self.send(FuzzyCommand::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Clone, Debug)]
struct Candidate {
    score: i64,
    idx: usize,
    matched_indices: Vec<usize>,
}

impl PartialEq for Candidate {
    fn eq(&self, other: &Self) -> bool {
        self.score == other.score && self.idx == other.idx
    }
}

impl Eq for Candidate {}

impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.score
            .cmp(&other.score)
            .then_with(|| self.idx.cmp(&other.idx))
    }
}

impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Default)]
struct FuzzyState {
    root: PathBuf,
    index_generation: u64,
    index: Vec<IndexedFile>,
    query_generation: u64,
    query: String,
    streamed: usize,
}

#[derive(Default)]
struct TickFlags {
    recompute: bool,
    index_changed: bool,
}

enum FuzzyDispatch {
    Continue,
    Shutdown,
}

fn fuzzy_loop(
    cmd_rx: Receiver<FuzzyCommand>,
    event_tx: Sender<FuzzyEvent>,
    active_query: &AtomicU64,
) {
    let mut state = FuzzyState::default();

    while let Ok(cmd) = cmd_rx.recv() {
        let mut flags = TickFlags::default();
        if matches!(
            apply_fuzzy_command(cmd, &mut state, &mut flags),
            FuzzyDispatch::Shutdown
        ) {
            return;
        }
        // Coalesce bursts.
        while let Ok(next) = cmd_rx.try_recv() {
            if matches!(
                apply_fuzzy_command(next, &mut state, &mut flags),
                FuzzyDispatch::Shutdown
            ) {
                return;
            }
        }

        if state.query_generation == 0
            || active_query.load(Ordering::Relaxed) != state.query_generation
        {
            continue;
        }
        let query_blank = state.query.bytes().all(|byte| byte.is_ascii_whitespace());
        if !flags.recompute {
            if query_blank && flags.index_changed && state.streamed < MAX_FILE_RESULTS {
                stream_unmatched_tail(&mut state, &event_tx);
            }
            continue;
        }

        let start = Instant::now();
        if query_blank {
            replace_with_index_window(&mut state, &event_tx, start);
            continue;
        }

        replace_with_fuzzy_matches(&state, &event_tx, start, active_query);
    }
}

fn stream_unmatched_tail(state: &mut FuzzyState, event_tx: &Sender<FuzzyEvent>) {
    let end = state.index.len().min(MAX_FILE_RESULTS);
    if end <= state.streamed {
        return;
    }
    let results = build_unmatched_results(&state.index[state.streamed..end], &state.root);
    state.streamed = end;
    let _ = event_tx.send(FuzzyEvent::ResultsAppend {
        generation: state.query_generation,
        results,
        total_indexed: state.index.len(),
    });
}

fn replace_with_index_window(
    state: &mut FuzzyState,
    event_tx: &Sender<FuzzyEvent>,
    start: Instant,
) {
    let end = state.index.len().min(MAX_FILE_RESULTS);
    let results = build_unmatched_results(&state.index[..end], &state.root);
    state.streamed = end;
    let _ = event_tx.send(FuzzyEvent::ResultsReplace {
        generation: state.query_generation,
        results,
        total_indexed: state.index.len(),
        total_matches: state.index.len(),
        duration_ms: start.elapsed().as_millis(),
    });
}

/// Normalise a file-search query for matching: lowercase, with every
/// whitespace character dropped. A space after a complete path, left behind
/// by a paste or a tab completion, must not hide the file.
pub(crate) fn normalize_fuzzy_query(query: &str) -> Vec<u8> {
    query
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .map(|b| b.to_ascii_lowercase())
        .collect()
}

fn replace_with_fuzzy_matches(
    state: &FuzzyState,
    event_tx: &Sender<FuzzyEvent>,
    start: Instant,
    active_query: &AtomicU64,
) {
    let cancelled = || active_query.load(Ordering::Relaxed) != state.query_generation;
    let needle = normalize_fuzzy_query(&state.query);
    let (heap, total_matches) = score_candidates(&state.index, &needle, cancelled);
    if cancelled() {
        return;
    }
    let candidates = sort_candidates(heap, &state.index);
    let results = candidates
        .into_iter()
        .map(|cand| SearchResultFile {
            rel_path: path_label(&state.index[cand.idx].rel_path),
            abs_path: state.root.join(&state.index[cand.idx].rel_path),
            score: cand.score,
            matched_indices: cand.matched_indices,
        })
        .collect();
    let _ = event_tx.send(FuzzyEvent::ResultsReplace {
        generation: state.query_generation,
        results,
        total_indexed: state.index.len(),
        total_matches,
        duration_ms: start.elapsed().as_millis(),
    });
}

fn build_unmatched_results(items: &[IndexedFile], root: &Path) -> Vec<SearchResultFile> {
    items
        .iter()
        .map(|item| SearchResultFile {
            rel_path: path_label(&item.rel_path),
            abs_path: root.join(&item.rel_path),
            score: 0,
            matched_indices: Vec::new(),
        })
        .collect()
}

fn score_candidates(
    index: &[IndexedFile],
    needle_lc: &[u8],
    cancelled: impl Fn() -> bool,
) -> (BinaryHeap<std::cmp::Reverse<Candidate>>, usize) {
    let mut total_matches = 0usize;
    let mut heap: BinaryHeap<std::cmp::Reverse<Candidate>> = BinaryHeap::new();
    // Reuse one scratch buffer for misses and candidates below the cutoff.
    let mut indices = Vec::new();
    for (idx, item) in index.iter().enumerate() {
        if idx % 256 == 0 && cancelled() {
            break;
        }
        let Some(score) = score_path(&item.rel_lower, needle_lc, &mut indices) else {
            continue;
        };
        total_matches += 1;
        if heap.len() == MAX_FILE_RESULTS {
            if heap.peek().is_some_and(|r| score <= r.0.score) {
                continue;
            }
            heap.pop();
        }
        heap.push(std::cmp::Reverse(Candidate {
            score,
            idx,
            matched_indices: indices.clone(),
        }));
    }
    (heap, total_matches)
}

fn sort_candidates(
    heap: BinaryHeap<std::cmp::Reverse<Candidate>>,
    index: &[IndexedFile],
) -> Vec<Candidate> {
    let mut candidates: Vec<Candidate> = heap.into_iter().map(|r| r.0).collect();
    candidates.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| index[a.idx].rel_lower.cmp(&index[b.idx].rel_lower))
    });
    candidates
}

fn apply_fuzzy_command(
    cmd: FuzzyCommand,
    state: &mut FuzzyState,
    flags: &mut TickFlags,
) -> FuzzyDispatch {
    match cmd {
        FuzzyCommand::ResetIndex { generation, root } => {
            state.index_generation = generation;
            state.root = root;
            state.index.clear();
            state.query.clear();
            // An index generation is never a query generation. Results
            // wait for an explicit query so a reset can't replace a live list.
            state.query_generation = 0;
            state.streamed = 0;
            flags.recompute = false;
        }
        FuzzyCommand::IndexBatch { generation, files } => {
            if generation == state.index_generation {
                state.index.extend(files);
                flags.index_changed = true;
            }
        }
        FuzzyCommand::IndexDone { generation } => {
            // A query can run before its matching paths have been indexed.
            // Score once more at completion, not on every incoming batch.
            if generation == state.index_generation && !state.query.is_empty() {
                flags.recompute = true;
            }
        }
        FuzzyCommand::Query { generation, query } => {
            state.query_generation = generation;
            state.query = query;
            flags.recompute = true;
        }
        FuzzyCommand::Shutdown => return FuzzyDispatch::Shutdown,
    }
    FuzzyDispatch::Continue
}

pub(crate) fn fuzzy_score_bytes(hay: &[u8], needle: &[u8]) -> Option<(i64, Vec<usize>)> {
    let mut indices = Vec::new();
    let score = score_into(hay, needle, &mut indices)?;
    Some((score, indices))
}

// A filename match shouldn't start in an earlier directory with the same
// letters. Keep offsets relative to the full path for both picker views.
fn score_path(path: &str, needle: &[u8], indices: &mut Vec<usize>) -> Option<i64> {
    let name = path.rsplit('/').next().unwrap_or(path).as_bytes();
    if let Some(score) = score_into(name, needle, indices) {
        let prefix = path.len() - name.len();
        for i in indices {
            *i += prefix;
        }
        let bonus = if name == needle {
            90
        } else if name.starts_with(needle) && name.get(needle.len()) == Some(&b'.') {
            60
        } else if name.starts_with(needle) {
            40
        } else {
            20
        };
        return Some(score + bonus - (prefix / 12).min(12) as i64);
    }
    if name.len() == path.len() {
        return None;
    }
    score_into(path.as_bytes(), needle, indices)
}

fn score_into(hay: &[u8], needle: &[u8], indices: &mut Vec<usize>) -> Option<i64> {
    indices.clear();
    if needle.len() > hay.len() {
        return None;
    }
    if needle.is_empty() {
        return Some(0);
    }
    // Score in characters, but return byte offsets into the original path.
    if hay.is_ascii() {
        return score_chars(
            hay.iter().copied().enumerate(),
            needle.iter().copied(),
            hay.len(),
            indices,
        );
    }
    let hay = std::str::from_utf8(hay).ok()?;
    let needle = std::str::from_utf8(needle).ok()?;
    score_chars(
        hay.char_indices(),
        needle.chars(),
        hay.chars().count(),
        indices,
    )
}

fn score_chars<T: Eq>(
    hay: impl Iterator<Item = (usize, T)>,
    needle: impl Iterator<Item = T>,
    len: usize,
    indices: &mut Vec<usize>,
) -> Option<i64> {
    let mut chars = hay.enumerate();
    let mut score: i64 = 0;
    let mut last = None;
    for n in needle {
        let (h, (offset, _)) = chars.find(|(_, (_, ch))| *ch == n)?;
        indices.push(offset);
        if let Some(prev) = last {
            if h == prev + 1 {
                score += 15;
            } else {
                score += 5;
                score -= (h.saturating_sub(prev) as i64).saturating_sub(1);
            }
        } else {
            score += 10;
            score -= h as i64;
        }
        last = Some(h);
    }
    score += (indices.len() as i64) * 20;
    score -= (len as i64) / 10;
    Some(score)
}

pub enum ContentCommand {
    Cancel,
    Search {
        generation: u64,
        root: PathBuf,
        query: String,
        show_hidden: bool,
        show_ignored: bool,
    },
    Shutdown,
}

pub enum ContentEvent {
    Started {
        generation: u64,
    },
    MatchBatch {
        generation: u64,
        results: Vec<SearchResultMatch>,
    },
    Done {
        generation: u64,
        total_matches: usize,
        duration_ms: u128,
    },
    Error {
        generation: u64,
        message: String,
    },
}

pub struct ContentSearchRunner {
    cmd_tx: Sender<ContentCommand>,
    pub events: Receiver<ContentEvent>,
    handle: Option<JoinHandle<()>>,
    active_generation: Arc<AtomicU64>,
}

impl ContentSearchRunner {
    pub fn spawn(indexer: &FileIndexRunner) -> Self {
        let index_tx = indexer.cmd_tx.clone();
        let (cmd_tx, cmd_rx) = unbounded();
        let (event_tx, event_rx) = unbounded();
        let active_generation = Arc::new(AtomicU64::new(0));
        let gen = Arc::clone(&active_generation);
        let handle = thread::Builder::new()
            .name("nit-search-content".into())
            .spawn(move || content_coordinator_loop(cmd_rx, event_tx, gen, index_tx))
            .expect("spawn content coordinator");
        Self {
            cmd_tx,
            events: event_rx,
            handle: Some(handle),
            active_generation,
        }
    }

    pub fn search(
        &self,
        generation: u64,
        root: PathBuf,
        query: String,
        show_hidden: bool,
        show_ignored: bool,
    ) {
        self.active_generation.store(generation, Ordering::Relaxed);
        let _ = self.cmd_tx.send(ContentCommand::Search {
            generation,
            root,
            query,
            show_hidden,
            show_ignored,
        });
    }

    pub fn cancel(&self) {
        self.active_generation.store(0, Ordering::Relaxed);
        let _ = self.cmd_tx.send(ContentCommand::Cancel);
    }

    pub fn shutdown(&mut self) {
        self.active_generation.store(u64::MAX, Ordering::Relaxed);
        let _ = self.cmd_tx.send(ContentCommand::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn content_coordinator_loop(
    cmd_rx: Receiver<ContentCommand>,
    event_tx: Sender<ContentEvent>,
    active_generation: Arc<AtomicU64>,
    index_tx: Sender<IndexCommand>,
) {
    let mut cache = ContentCache::default();
    while let Ok(cmd) = cmd_rx.recv() {
        let ContentCommand::Search {
            generation,
            root,
            query,
            show_hidden,
            show_ignored,
        } = cmd
        else {
            if matches!(cmd, ContentCommand::Shutdown) {
                return;
            }
            cache = ContentCache::default();
            continue;
        };
        let cancelled = || active_generation.load(Ordering::Relaxed) != generation;
        if cancelled() {
            continue;
        }
        let needle = query.trim();
        let start = Instant::now();
        if needle.is_empty() || needle.contains('\n') {
            emit_done(&event_tx, generation, 0, start);
            continue;
        }
        let _ = event_tx.send(ContentEvent::Started { generation });
        let (tx, rx) = crossbeam_channel::bounded(1);
        if index_tx.send(IndexCommand::Snapshot(tx)).is_err() {
            return;
        }
        let Ok(snapshot) = rx.recv() else {
            return;
        };
        if cancelled() {
            continue;
        }
        let index = match snapshot {
            Ok(index)
                if index.root == root
                    && index.show_hidden == show_hidden
                    && index.show_ignored == show_ignored =>
            {
                index
            }
            Ok(_) => continue, // Superseded by a filter or workspace change.
            Err(message) => {
                let _ = event_tx.send(ContentEvent::Error {
                    generation,
                    message,
                });
                continue;
            }
        };
        let mut scan = ContentScan {
            generation,
            needle,
            match_len: needle.chars().count(),
            batch: Vec::with_capacity(MATCH_BATCH_SIZE),
            total: 0,
            events: &event_tx,
            active: &active_generation,
        };
        scan.run(index, &mut cache);
        if !cancelled() {
            scan.flush();
            emit_done(&event_tx, generation, scan.total, start);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    change: (u64, i64, i64),
}

impl Stamp {
    pub(crate) fn from_metadata(meta: &fs::Metadata) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok()?,
            #[cfg(unix)]
            change: (meta.ino(), meta.ctime(), meta.ctime_nsec()),
        })
    }
}

// Keep hot text only while searching this index. Check each stamp on every
// query. F5 also replaces the snapshot, including on coarse-mtime filesystems.
#[derive(Default)]
struct ContentCache {
    index: Option<Arc<PathSnapshot>>,
    files: HashMap<usize, (Stamp, Box<str>)>,
    bytes: usize,
    scratch: Vec<u8>,
}

impl ContentCache {
    fn text(&mut self, idx: usize, path: &Path) -> Option<&str> {
        use std::io::Read;
        let meta = fs::symlink_metadata(path).ok()?;
        if !meta.is_file() || meta.len() > MAX_SEARCH_FILE_BYTES {
            return None;
        }
        let stamp = Stamp::from_metadata(&meta);
        if self
            .files
            .get(&idx)
            .is_some_and(|(seen, _)| Some(seen) == stamp.as_ref())
        {
            return Some(&self.files[&idx].1);
        }
        if let Some((_, old)) = self.files.remove(&idx) {
            self.bytes -= old.len();
        }
        let mut file = fs::File::open(path).ok()?;
        self.scratch.clear();
        self.scratch
            .reserve((meta.len() as usize).min(BINARY_SNIFF_BYTES) + 1);
        (&mut file)
            .take(BINARY_SNIFF_BYTES as u64)
            .read_to_end(&mut self.scratch)
            .ok()?;
        if self.scratch.contains(&0) {
            return None;
        }
        if self.scratch.len() == BINARY_SNIFF_BYTES {
            self.scratch
                .reserve_exact((meta.len() as usize).saturating_sub(BINARY_SNIFF_BYTES) + 1);
            file.take(MAX_SEARCH_FILE_BYTES + 1 - BINARY_SNIFF_BYTES as u64)
                .read_to_end(&mut self.scratch)
                .ok()?;
        }
        if self.scratch.len() as u64 > MAX_SEARCH_FILE_BYTES {
            return None;
        }
        let text = std::str::from_utf8(&self.scratch).ok()?;
        if let Some(stamp) = stamp.filter(|_| {
            self.files.len() < CONTENT_CACHE_FILES && self.bytes + text.len() <= CONTENT_CACHE_BYTES
        }) {
            self.bytes += text.len();
            self.files.insert(idx, (stamp, text.into()));
        }
        Some(text)
    }
}

struct ContentScan<'a> {
    generation: u64,
    needle: &'a str,
    match_len: usize,
    total: usize,
    batch: Vec<SearchResultMatch>,
    active: &'a AtomicU64,
    events: &'a Sender<ContentEvent>,
}

impl ContentScan<'_> {
    fn cancelled(&self) -> bool {
        self.active.load(Ordering::Relaxed) != self.generation
    }

    fn run(&mut self, index: Arc<PathSnapshot>, cache: &mut ContentCache) {
        if !cache
            .index
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, &index))
        {
            *cache = ContentCache {
                index: Some(Arc::clone(&index)),
                ..Default::default()
            };
        }
        let Ok(root) = index.root.canonicalize() else {
            return;
        };
        let mut last_parent = None;
        let mut within_root = false;
        for (idx, rel) in index.paths.iter().enumerate() {
            if self.cancelled() || self.total >= MAX_MATCH_RESULTS {
                break;
            }
            let path = index.root.join(rel);
            // Git can list tracked paths beneath a directory replaced
            // by a symlink. Check the parent once per group of siblings.
            if last_parent != rel.parent() {
                last_parent = rel.parent();
                within_root = path
                    .parent()
                    .is_some_and(|dir| dir.canonicalize().is_ok_and(|p| p.starts_with(&root)));
            }
            if !within_root {
                continue;
            }
            if let Some(text) = cache.text(idx, &path) {
                self.scan_text(&path, rel, text);
            }
        }
    }

    fn scan_text(&mut self, path: &Path, rel: &Path, mut text: &str) {
        // Jump directly to hits. Misses do not need a line iterator or
        // UTF-8 column counts. Each result still denotes one matching line.
        let mut line = 1;
        while let Some(hit) = text.find(self.needle) {
            if self.cancelled() || self.total >= MAX_MATCH_RESULTS {
                return;
            }
            let before = &text[..hit];
            line += before.bytes().filter(|&b| b == b'\n').count();
            let begin = before.rfind('\n').map_or(0, |offset| offset + 1);
            let end = text[hit..]
                .find('\n')
                .map_or(text.len(), |offset| hit + offset);
            let row = &text[begin..end];
            let col = text[begin..hit].chars().count();
            let (snippet, match_start) = build_snippet(
                row.strip_suffix('\r').unwrap_or(row),
                hit - begin,
                col,
                self.match_len,
            );
            self.batch.push(SearchResultMatch {
                rel_path: path_label(rel),
                abs_path: path.to_path_buf(),
                line,
                col: col + 1,
                snippet,
                match_start,
                match_len: self.match_len,
            });
            self.total += 1;
            if self.batch.len() >= MATCH_BATCH_SIZE || self.total == 1 {
                self.flush();
            }
            if end == text.len() {
                break;
            }
            text = &text[end + 1..];
            line += 1;
        }
    }

    fn flush(&mut self) {
        if !self.batch.is_empty() {
            let _ = self.events.send(ContentEvent::MatchBatch {
                generation: self.generation,
                results: std::mem::take(&mut self.batch),
            });
            self.batch.reserve(MATCH_BATCH_SIZE);
        }
    }
}

fn emit_done(
    event_tx: &Sender<ContentEvent>,
    generation: u64,
    total_matches: usize,
    start: Instant,
) {
    let _ = event_tx.send(ContentEvent::Done {
        generation,
        total_matches,
        duration_ms: start.elapsed().as_millis(),
    });
}

fn build_snippet(line: &str, hit: usize, col: usize, match_len: usize) -> (String, usize) {
    if line.len() <= SNIPPET_MAX_CHARS || line.chars().nth(SNIPPET_MAX_CHARS).is_none() {
        return (line.to_string(), col);
    }
    // Work outwards from the known byte offset. A hit at the end of a
    // minified file should not require walking the whole prefix again.
    let context = (SNIPPET_MAX_CHARS / 3).min(SNIPPET_MAX_CHARS.saturating_sub(match_len));
    let start = if context == 0 {
        hit
    } else {
        line[..hit]
            .char_indices()
            .rev()
            .nth(context - 1)
            .map_or(0, |(i, _)| i)
    };
    let end = line[start..]
        .char_indices()
        .nth(SNIPPET_MAX_CHARS)
        .map_or(line.len(), |(i, _)| start + i);
    let mut snippet = String::with_capacity(end - start + 6);
    if start > 0 {
        snippet.push('…');
    }
    snippet.push_str(&line[start..end]);
    if end < line.len() {
        snippet.push('…');
    }
    (snippet, col.min(context) + usize::from(start > 0))
}

#[cfg(test)]
#[path = "tests/fuzzy_search_runner.rs"]
mod tests;
