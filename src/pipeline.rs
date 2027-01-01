use std::borrow::Cow;
use std::collections::HashMap;
use std::io::IsTerminal;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result};
use indicatif::{ProgressBar, ProgressStyle};
use rayon::prelude::*;
use regex::Regex;

use crate::config::Config;
use crate::fingerprint::FileStat;
use crate::index::{Index, Record, path_in_scope, same_file};
use crate::lexical::TermHash;
use crate::scope::{Scope, nothing_under};
use crate::symbol::{Declaration, Symbol};
use crate::{chunk, embed, fingerprint, quant, walk};

#[derive(Debug)]
pub struct IndexStats {
    /// Files the index holds after this run. A file with nothing but
    /// whitespace in it is walked but yields no chunk, so it is not one.
    pub files: usize,
    /// Files read and cut again: new or changed.
    pub embedded: usize,
    pub reused: usize,
    pub chunks: usize,
    /// Chunks the model embedded. A changed file keeps the vectors of the
    /// chunks whose text it still holds.
    pub vectors: usize,
    /// Paths, relative to the root and sorted, the walk could not read: files,
    /// directories, and files whose names are not valid UTF-8. They are left
    /// out of the index and not recorded in it.
    pub unreadable: Vec<Skipped>,
    /// Why the index that was on disk could not be read, when it was built
    /// again from the files instead of being updated.
    pub rebuilt: Option<String>,
}

/// How far the index has fallen behind the files it was built from. Hits carry
/// the line ranges their file had when it was indexed, so a stale index points
/// at places that may have moved.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Drift {
    /// On disk, not in the index.
    pub added: usize,
    /// In both, with different content.
    pub modified: usize,
    /// In the index, no longer on disk.
    pub removed: usize,
}

impl Drift {
    pub fn is_current(&self) -> bool {
        self.added + self.modified + self.removed == 0
    }
}

/// Measures drift the way the incremental index finds changes, so it reports
/// what a rebuild would touch: a file whose stat is the one the index stored is
/// not read, and `Config::hash_all` reads every file. A file with no chunks
/// ([`chunk::is_blank`]) is not counted as new, or the count could never reach
/// zero. Under other chunk settings a rebuild cuts every file again, so every
/// indexed file counts as changed.
pub fn drift(config: &Config, index: &Index) -> Result<Drift> {
    let indexed = index.file_hashes();
    let rechunk = index.chunking != chunk::Chunking::of(config);
    let started = fingerprint::now();
    let walked = scan(config, walk::list(config)?, Some(index), started, &[]);
    // A file the index holds at this hash has chunks, so it is not blank and
    // need not be read again.
    let present: Vec<(String, u64)> = walked
        .files
        .par_iter()
        .filter_map(|(path, hash, _)| {
            let rel = relative(&config.root, path);
            if indexed.get(rel.as_str()) != Some(hash) {
                let bytes = std::fs::read(path).ok()?;
                if chunk::is_blank(&walk::decode_text(&bytes)) {
                    return None;
                }
            }
            Some((rel, *hash))
        })
        .collect();

    let mut drift = Drift::default();
    let mut on_disk: std::collections::HashSet<&str> =
        std::collections::HashSet::with_capacity(present.len());
    for (path, hash) in &present {
        on_disk.insert(path.as_str());
        match indexed.get(path.as_str()) {
            Some(known) if known == hash && !rechunk => {}
            Some(_) => drift.modified += 1,
            None => drift.added += 1,
        }
    }
    drift.removed = indexed.keys().filter(|p| !on_disk.contains(*p)).count();
    Ok(drift)
}

#[derive(Debug)]
pub struct SearchHit {
    pub path: String,
    pub start_line: usize,
    pub end_line: usize,
    pub score: f32,
    pub snippet: String,
    pub symbol: Option<crate::symbol::Symbol>,
}

/// A window of the ranking. `next` is the score of the hit that comes right
/// after it, when there is one, which is how a caller knows there is more to
/// ask for.
#[derive(Debug)]
pub struct Page {
    pub hits: Vec<SearchHit>,
    pub next: Option<f32>,
    /// Files a hit was left out for because their text on disk is no longer
    /// the text the index holds.
    pub stale: Vec<String>,
    /// Files the index refresh before the answer could not read, relative to
    /// the root and sorted. Only the command line names them.
    pub unreadable: Vec<Skipped>,
}

/// A path a run left out because it could not be read.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Skipped {
    pub path: String,
    pub why: SkipReason,
}

/// Why a path was left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SkipReason {
    /// The file could not be opened or read.
    File,
    /// The directory could not be opened, so its files were never seen.
    Directory,
    /// The name is not valid UTF-8, which the index cannot store.
    Name,
}

impl Page {
    /// Whether another page has anything to show once hits scoring below
    /// `min_score` are left out. Scores never rise down the ranking, so a hit
    /// under the threshold means that everything after it is under it too.
    pub fn more(&self, min_score: Option<f32>) -> bool {
        self.next
            .is_some_and(|score| min_score.is_none_or(|min| score >= min))
    }
}

const SNIPPET_BYTES: usize = 400;

/// How many of the first hits are shown as their code, and how much of it.
const SHOWN_IN_FULL: usize = 3;
const FULL_LINES: usize = 40;
const FULL_BYTES: usize = 3000;

/// Hits fetched beyond the number asked for, to replace those a wider hit
/// above them covers.
const SPARE_HITS: usize = 5;

/// How many times deeper a page that came back short is ranked next round. A
/// page that lost a few hits to a wider one fills on the second round; one
/// whose whole first stretch was covered needs the index to be used up before
/// it can be called the last page, and gets there in a few rounds rather than
/// one scan per hit.
const DEEPER: usize = 4;

/// How deep into the ranking a text pattern looks, in places, and the factor
/// of the end of the page it grows by when a page reaches further. Each place
/// costs a read of its file, once per file, so this is a few hundred reads at
/// most; a pattern that few places match cannot show more than they do.
pub const TEXT_DEPTH: usize = 200;
const TEXT_DEPTH_FACTOR: usize = 8;

/// Queries about anything but code, to measure how closely unrelated text
/// matches an index.
const UNRELATED: [&str; 12] = [
    "a recipe for banana bread with walnuts",
    "the history of the roman empire",
    "how to change a flat bicycle tire",
    "symptoms of seasonal allergies in spring",
    "the best hiking trails in the alps",
    "rules for playing chess openings",
    "watercolor painting techniques for beginners",
    "migration patterns of arctic birds",
    "planning a budget for a family vacation",
    "the plot of a classic detective novel",
    "growing tomatoes on a balcony",
    "tips for a job interview",
];

/// The noise floor is measured again once more than one chunk in this many
/// has been embedded since it last was, counted across runs. One edit moves it
/// too little to matter.
const NOISE_DRIFT: usize = 10;

/// The shortest time between two saves of an index build's progress, once it
/// has embedded something since the last one. A build that is interrupted
/// keeps the files it finished, and the next run embeds only the rest.
const CHECKPOINT_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// How many times as long as a save took the build waits before its next save,
/// so saving a large index takes a small share of the build.
const CHECKPOINT_SPACING: u32 = 30;

/// When a build saves its progress. `every` is the shortest wait between saves,
/// as [`CHECKPOINT_EVERY`] is for a run. `halt_after` ends the build after that
/// many files have been passed, the way an interrupt would, once the index so
/// far is on disk.
#[derive(Clone, Copy)]
struct Pace {
    every: std::time::Duration,
    #[cfg(test)]
    halt_after: Option<usize>,
}

impl Pace {
    #[cfg(test)]
    fn halts_after(self, done: usize) -> bool {
        self.halt_after == Some(done)
    }

    #[cfg(not(test))]
    fn halts_after(self, _done: usize) -> bool {
        false
    }
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            every: CHECKPOINT_EVERY,
            #[cfg(test)]
            halt_after: None,
        }
    }
}

pub fn index_repo(config: &Config, force: bool) -> Result<IndexStats> {
    index_and_keep(config, force, &[], Pace::default()).map(|(stats, _)| stats)
}

/// [`index_repo`] for a process that exits soon after, such as `ripsem index`.
pub fn index_repo_once(config: &Config, force: bool) -> Result<IndexStats> {
    index_and_keep(config, force, &[], Pace::default()).map(|(stats, index)| {
        leave_to_exit(index);
        stats
    })
}

/// Freeing every record of a large index one by one takes about as long as a
/// refresh that finds nothing to do (177 ms for 211k chunks), and the process
/// is about to give all of its memory back at once anyway.
pub(crate) fn leave_to_exit<T>(value: T) {
    std::mem::forget(value);
}

/// [`update_index`], failing when the index could not be saved.
fn index_and_keep(
    config: &Config,
    force: bool,
    rehash: &[String],
    pace: Pace,
) -> Result<(IndexStats, Option<Index>)> {
    let (stats, index, saved) = update_index(config, force, rehash, pace)?;
    saved.map(|()| (stats, index))
}

/// Like [`index_repo`], and also hands back the index, so a search that
/// refreshed first does not read and decode it again, and whether it could be
/// saved: a read-only checkout is searched as it is now all the same. The index
/// is `None` when the records in memory are not in the order the file holds
/// them, which an ANN graph built over that file depends on. The files in
/// `rehash` are read again whatever their stat says.
fn update_index(
    config: &Config,
    force: bool,
    rehash: &[String],
    pace: Pace,
) -> Result<(IndexStats, Option<Index>, Result<()>)> {
    // Loaded on the first chunk that needs a vector: a reindex that finds
    // nothing changed, or only files removed, never needs the model.
    let mut embedder: Option<Box<dyn embed::Embedder>> = None;
    let dims = config.dims();
    let started = fingerprint::now();
    // The walk waits on the disk and the decode on one core, so they overlap.
    let (listed, loaded) = rayon::join(
        || walk::list_with_dirs(config),
        || match !force && config.index_path().exists() {
            true => Some(Index::load(&config.index_path())),
            false => None,
        },
    );
    let (mut prev, rebuilt) = match loaded {
        Some(Ok(index)) => (Some(index), None),
        Some(Err(e)) => (None, Some(format!("{e:#}"))),
        None => (None, None),
    };
    let chunking = chunk::Chunking::of(config);
    let (listed, shut) = listed?;
    let Walked {
        files,
        mut empties,
        mut unreadable,
    } = scan(config, listed, prev.as_ref(), started, rehash);
    unreadable.extend(shut.iter().map(|dir| Skipped {
        path: relative(&config.root, dir),
        why: SkipReason::Directory,
    }));
    unreadable.sort_unstable();
    if let Some(index) = &mut prev
        && index.dims == dims
        && index.built_for(config.backend, &config.model)
        && index.chunking == chunking
        && index.ann.is_some() == wants_ann(index.records.len())
        && (index.noise_floor.is_some() || index.records.is_empty())
        && let Some(settled) = nothing_changed(config, &files, index)
    {
        config.create_data_dir()?;
        empties.extend(settled.blank);
        empties.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        // The same time as before makes no difference to a search, but a file
        // whose time moved or that has aged out of the racy margin is read
        // every run until the index says so.
        let moved = settled.stale || empties != index.empties;
        if settled.stale {
            refresh_stats(config, &files, index);
        }
        index.empties = empties;
        // Once, so the next load does not convert the old layout again.
        let saved = match std::mem::take(&mut index.outdated) || moved {
            true => index.save(&config.index_path()),
            false => Ok(()),
        };
        let stats = IndexStats {
            files: settled.files,
            embedded: 0,
            reused: settled.files,
            chunks: index.records.len(),
            vectors: 0,
            unreadable,
            rebuilt: None,
        };
        return Ok((stats, prev, saved));
    }
    let mut prev_chunks: HashMap<String, Vec<Record>> = HashMap::new();
    let mut prev_ann = None;
    let mut prev_floor = None;
    let mut embedded_since_floor = 0;
    let mut reusable = false;
    let mut recut: HashMap<String, Vec<Record>> = HashMap::new();
    let mut recut_from = None;
    let mut prev_order: Vec<String> = Vec::new();
    let mut prev_empties = Vec::new();
    if let Some(prev) = prev
        && prev.dims == dims
        && prev.built_for(config.backend, &config.model)
    {
        prev_floor = prev.noise_floor;
        embedded_since_floor = prev.embedded_since_floor;
        prev_empties = prev.empties;
        if prev.chunking == chunking {
            reusable = true;
            prev_ann = prev.ann;
            prev_order = file_order(&prev.records);
            prev_chunks = by_file(prev.records);
        } else {
            recut_from = Some(prev.chunking);
            recut = by_file(prev.records);
        }
    }
    let prev_hash: HashMap<&str, u64> = prev_chunks
        .iter()
        .filter_map(|(p, recs)| recs.first().map(|r| (p.as_str(), r.file_hash)))
        .collect();

    let scanned: Vec<(usize, u64, bool)> = files
        .par_iter()
        .enumerate()
        .map(|(i, (path, hash, _))| {
            let rel = relative(&config.root, path);
            let changed = prev_hash.get(rel.as_str()) != Some(hash);
            (i, *hash, changed)
        })
        .collect();

    let unchanged: std::collections::HashSet<String> = scanned
        .iter()
        .filter(|(_, _, changed)| !changed)
        .map(|&(i, _, _)| relative(&config.root, &files[i].0))
        .collect();
    let known_vectors: HashMap<u64, crate::quant::QuantizedVector> = prev_chunks
        .iter()
        .filter(|(path, _)| !unchanged.contains(path.as_str()))
        .flat_map(|(_, records)| records)
        .chain(recut.values().flatten())
        .map(|r| (r.text_hash, r.vector.clone()))
        .collect();

    let mut index = Index::new(dims, config.backend, config.model.clone());
    index.chunking = chunking;
    let mut embedded = 0;
    let mut reused = 0;
    let mut queue = Queue::default();
    let mut stat_moved = false;

    let pb = progress(scanned.len() as u64);
    let mut done = 0;
    let mut saved = 0;
    let mut last_save = std::time::Instant::now();
    let mut save_took = std::time::Duration::ZERO;
    for batch in scanned.chunks(PREPARE_BATCH) {
        let prepared: Vec<Prepared> = batch
            .par_iter()
            .map(|&(i, hash, changed)| {
                let (path, _, stat) = &files[i];
                let rel = relative(&config.root, path);
                if !changed && prev_chunks.contains_key(&rel) {
                    return Prepared::Unchanged(rel, *stat);
                }
                prepare_file(config, path, rel, hash, *stat, &known_vectors)
            })
            .collect();

        for file in prepared {
            pb.inc(1);
            done += 1;
            match file {
                Prepared::Unchanged(rel, stat) => {
                    if let Some(records) = prev_chunks.get_mut(&rel) {
                        // A file touched without a change, or past the racy
                        // margin now, takes the stat it has today.
                        if records.first().is_some_and(|r| r.stat != stat) {
                            stat_moved = true;
                            for record in records.iter_mut() {
                                record.stat = stat;
                            }
                        }
                        index.records.append(records);
                    }
                    reused += 1;
                }
                Prepared::Empty(rel, hash, stat) => empties.push((rel, hash, stat)),
                Prepared::Skipped => {}
                Prepared::Cut(chunks) => {
                    embedded += 1;
                    for (pending, text) in chunks {
                        queue.push(pending, text);
                        if queue.is_full() {
                            queue.flush(config, &mut embedder, &mut index, &pb)?;
                        }
                    }
                }
            }
            let halting = pace.halts_after(done);
            let wait = pace.every.max(save_took * CHECKPOINT_SPACING);
            if halting || (embedded > saved && last_save.elapsed() >= wait) {
                queue.flush(config, &mut embedder, &mut index, &pb)?;
                // Files not reached yet keep the records the previous index
                // holds for them, so a search meanwhile still finds them.
                let carried: Vec<Record> = scanned[done..]
                    .iter()
                    .filter_map(|&(i, _, _)| {
                        let rel = relative(&config.root, &files[i].0);
                        prev_chunks.get(&rel).or_else(|| recut.get(&rel))
                    })
                    .flatten()
                    .cloned()
                    .collect();
                let kept = index.records.len();
                index.records.extend(carried);
                // A run that is cutting every file again carries records made
                // under the settings it is leaving, so it saves the index
                // under those: the next run cuts every file again and keeps
                // the vector of every chunk whose text it still holds, rather
                // than taking the files this one never reached for gone.
                let settings = match recut_from {
                    Some(before) => std::mem::replace(&mut index.chunking, before),
                    None => chunking,
                };
                index.empties = match recut_from {
                    Some(_) => prev_empties.clone(),
                    None => empties.clone(),
                };
                index.noise_floor = prev_floor;
                index.embedded_since_floor = embedded_since_floor + queue.embedded;
                let began = std::time::Instant::now();
                index.save(&config.index_path())?;
                save_took = began.elapsed();
                index.chunking = settings;
                index.records.truncate(kept);
                saved = embedded;
                last_save = std::time::Instant::now();
                if halting {
                    anyhow::bail!("stopped after {done} files");
                }
            }
        }
    }
    queue.flush(config, &mut embedder, &mut index, &pb)?;
    pb.finish_and_clear();
    empties.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    index.empties = empties;

    let stats = IndexStats {
        files: embedded + reused,
        embedded,
        reused,
        chunks: index.records.len(),
        vectors: queue.embedded,
        unreadable,
        rebuilt,
    };
    // Before the early return below, so a data directory that lacks its
    // `.gitignore` gets one even when nothing needs reindexing.
    config.create_data_dir()?;
    // Nothing was embedded or dropped, so the file on disk is already right.
    // Rewriting it would rebuild the graph and bump the mtime, which makes a
    // running server reload it.
    let unchanged = reusable
        && embedded == 0
        && !stat_moved
        && index.empties == prev_empties
        && prev_chunks.values().all(Vec::is_empty)
        && prev_ann.is_some() == wants_ann(index.records.len())
        && (prev_floor.is_some() || index.records.is_empty());
    if unchanged {
        if file_order(&index.records) != prev_order {
            return Ok((stats, None, Ok(())));
        }
        index.noise_floor = prev_floor;
        index.embedded_since_floor = embedded_since_floor;
        index.ann = prev_ann;
        return Ok((stats, Some(index), Ok(())));
    }

    index.noise_floor = prev_floor;
    index.embedded_since_floor = embedded_since_floor + queue.embedded;
    let drifted = index.embedded_since_floor * NOISE_DRIFT > index.records.len();
    if !index.records.is_empty() && (prev_floor.is_none() || drifted) {
        let model = match &embedder {
            Some(built) => built,
            None => embedder.insert(embed::build(config)?),
        };
        let probes = UNRELATED
            .iter()
            .map(|text| model.embed_query(text))
            .collect::<Result<Vec<_>>>()?;
        index.measure_noise_floor(&probes);
    }

    #[cfg(feature = "hnsw")]
    if wants_ann(index.records.len()) {
        let vectors: Vec<Vec<f32>> = index
            .records
            .iter()
            .map(|r| crate::quant::dequantize(&r.vector))
            .collect();
        index.ann = crate::ann::build(vectors);
    }

    let saved = index.save(&config.index_path());
    Ok((stats, Some(index), saved))
}

/// Groups records by the file they came from. Looked up by `&str`, so a path
/// is copied once per file rather than once per record.
fn by_file(records: Vec<Record>) -> HashMap<String, Vec<Record>> {
    let mut by_path: HashMap<String, Vec<Record>> = HashMap::new();
    for record in records {
        match by_path.get_mut(record.path.as_str()) {
            Some(held) => held.push(record),
            None => {
                by_path.insert(record.path.to_string(), vec![record]);
            }
        }
    }
    by_path
}

/// Reads and cuts one file of a build, taking the vector of every chunk whose
/// text has one already. `hash` and `stat` are what the walk saw. The bytes
/// read here are the bytes that are cut, so they decide the hash that is
/// stored: a file written between the walk and this read would otherwise be
/// indexed under the hash of text it no longer holds, and every later run would
/// trust that text. A stat of unknown then has the next run read the file
/// again, so the index converges on whatever the file settles at.
fn prepare_file(
    config: &Config,
    path: &Path,
    rel: String,
    hash: u64,
    stat: FileStat,
    known_vectors: &HashMap<u64, crate::quant::QuantizedVector>,
) -> Prepared {
    let Ok(bytes) = std::fs::read(path) else {
        return Prepared::Skipped;
    };
    let read_hash = fingerprint::content_hash(&bytes);
    let (hash, stat) = match read_hash == hash {
        true => (hash, stat),
        false => (read_hash, FileStat::UNKNOWN),
    };
    let text = walk::decode_text(&bytes);
    let chunks = chunk::chunk_source(path, &text, config);
    if chunks.is_empty() {
        return Prepared::Empty(rel, hash, stat);
    }
    let pending = chunks
        .into_iter()
        .map(|c| {
            let label = c
                .symbol
                .as_ref()
                .filter(|s| !s.is_heading())
                .map(|s| s.label());
            let input = embed::document_input(&rel, label.as_deref(), &c.text);
            let text_hash = fingerprint::content_hash(input.as_bytes());
            let pending = Pending {
                path: rel.clone(),
                start_line: c.start_line,
                end_line: c.end_line,
                snippet: truncate(&dedent(&c.text), SNIPPET_BYTES),
                file_hash: hash,
                stat,
                terms: crate::lexical::TermVector::new(
                    &c.text,
                    &rel,
                    c.symbol.as_ref().map(|s| s.name.as_str()),
                ),
                symbol: c.symbol,
                declarations: c.declarations,
                text_hash,
                vector: known_vectors.get(&text_hash).cloned(),
            };
            (pending, input)
        })
        .collect();
    Prepared::Cut(pending)
}

/// A file with nothing to index: its path, content hash and stat.
type Empty = (String, u64, FileStat);

/// A file with text: its path, content hash and the stat to store for it.
type Hashed = (std::path::PathBuf, u64, FileStat);

/// What a walk found: the files holding text with their hash and the stat to
/// store for them, and the files that hold nothing to index.
struct Walked {
    files: Vec<Hashed>,
    empties: Vec<Empty>,
    unreadable: Vec<Skipped>,
}

/// Hashes the listed files, except those the previous index already knows at
/// the stat they have now: those take the hash it stored and are not opened,
/// unless they are in `rehash`. `started` is when the walk began, which decides
/// what stat is safe to store.
fn scan(
    config: &Config,
    listed: Vec<(std::path::PathBuf, FileStat)>,
    prev: Option<&Index>,
    started: i64,
    rehash: &[String],
) -> Walked {
    let chunking = chunk::Chunking::of(config);
    let usable = prev.filter(|index| {
        !config.hash_all
            && index.dims == config.dims()
            && index.built_for(config.backend, &config.model)
    });
    let mut known: HashMap<&str, (u64, FileStat)> = HashMap::new();
    let mut last = None;
    // A file's text is judged as a whole, and what counts as indexable depends on
    // the chunking, so stored hashes are trusted only under the same chunking.
    for record in usable
        .filter(|index| index.chunking == chunking)
        .map_or(&[][..], |index| &index.records[..])
    {
        if last != Some(record.path.as_str()) {
            last = Some(record.path.as_str());
            known
                .entry(record.path.as_str())
                .or_insert((record.file_hash, record.stat));
        }
    }
    // Whether a file holds anything to index depends on how it is cut, so
    // these are trusted only under the chunking they were found with.
    let barren: HashMap<&str, (u64, FileStat)> = usable
        .filter(|index| index.chunking == chunking)
        .into_iter()
        .flat_map(|index| &index.empties)
        .map(|(path, hash, stat)| (path.as_str(), (*hash, *stat)))
        .collect();

    let scanned: Vec<Result<Result<Hashed, Empty>, Skipped>> = listed
        .into_par_iter()
        .map_init(Vec::new, |buffer, (path, stat)| {
            let rel = relative(&config.root, &path);
            if !walk::utf8_below(&config.root, &path) {
                return Err(Skipped {
                    path: rel,
                    why: SkipReason::Name,
                });
            }
            let reread = rehash.contains(&rel);
            if let Some(&(hash, stored)) = known.get(rel.as_str())
                && stored.trusts(&stat)
                && !reread
            {
                return Ok(Ok((path, hash, stored)));
            }
            if let Some(&(hash, stored)) = barren.get(rel.as_str())
                && stored.trusts(&stat)
                && !reread
            {
                return Ok(Err((rel, hash, stored)));
            }
            match walk::read_hashed(&path, buffer) {
                walk::Sniffed::Text(hash) => Ok(Ok((path, hash, stat.settled(started)))),
                walk::Sniffed::Binary => Ok(Err((rel, 0, stat.settled(started)))),
                walk::Sniffed::Unreadable => Err(Skipped {
                    path: rel,
                    why: SkipReason::File,
                }),
            }
        })
        .collect();
    let mut walked = Walked {
        files: Vec::with_capacity(scanned.len()),
        empties: Vec::new(),
        unreadable: Vec::new(),
    };
    for found in scanned {
        match found {
            Ok(Ok(file)) => walked.files.push(file),
            Ok(Err(empty)) => walked.empties.push(empty),
            Err(skipped) => walked.unreadable.push(skipped),
        }
    }
    walked.unreadable.sort_unstable();
    walked
}

/// What [`nothing_changed`] found out.
struct Settled {
    /// Files the index holds.
    files: usize,
    /// A file the index holds has a stat other than the one it stores.
    stale: bool,
    /// Files the index does not hold that have nothing to index.
    blank: Vec<Empty>,
}

/// What `index` holds, when the walk found exactly those files with the same
/// contents and nothing else that has anything to index. The index is then
/// right as it stands: taking it apart by file and putting it back together,
/// which is most of the work of an update that changes nothing, can be left
/// out.
fn nothing_changed(config: &Config, files: &[Hashed], index: &Index) -> Option<Settled> {
    let mut held: HashMap<&str, (u64, FileStat)> = HashMap::new();
    let mut last = None;
    for record in &index.records {
        if last != Some(record.path.as_str()) {
            last = Some(record.path.as_str());
            // A file whose records lie in two places is put back in one.
            if held
                .insert(record.path.as_str(), (record.file_hash, record.stat))
                .is_some()
            {
                return None;
            }
        }
    }
    let mut found = 0;
    let mut stale = false;
    let mut others = Vec::new();
    for (path, hash, stat) in files {
        match held.get(relative(&config.root, path).as_str()) {
            Some((known, stored)) if known == hash => {
                found += 1;
                stale |= stored != stat;
            }
            Some(_) => return None,
            None => others.push((path, *hash, *stat)),
        }
    }
    if found != held.len() {
        return None;
    }
    // A file the index does not hold is new, or one that had nothing in it
    // last time either, such as a blank one that has been touched.
    let blank: Option<Vec<Option<Empty>>> = others
        .par_iter()
        .map(|&(path, hash, stat)| match std::fs::read(path) {
            Ok(bytes) => chunk::chunk_source(path, &walk::decode_text(&bytes), config)
                .is_empty()
                .then(|| Some((relative(&config.root, path), hash, stat))),
            Err(_) => Some(None),
        })
        .collect();
    Some(Settled {
        files: found,
        stale,
        blank: blank?.into_iter().flatten().collect(),
    })
}

/// Gives every record the stat its file has in `files`.
fn refresh_stats(config: &Config, files: &[Hashed], index: &mut Index) {
    let current: HashMap<String, FileStat> = files
        .iter()
        .map(|(path, _, stat)| (relative(&config.root, path), *stat))
        .collect();
    for file in index.records.chunk_by_mut(|a, b| a.path == b.path) {
        if let Some(&stat) = current.get(file[0].path.as_str()) {
            file.iter_mut().for_each(|record| record.stat = stat);
        }
    }
}

/// Whether the file at `path` can be the one `stat` describes, judged from its
/// metadata alone. A file that is not regular, such as a pipe, or whose size
/// moved is not read: a pipe would block the read, and a file that grew can be
/// far larger than anything the index holds. A stat the index stored as unknown
/// says nothing about the size, so only the kind is checked then.
fn may_be_indexed(path: &Path, stat: FileStat) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && (stat.mtime == i64::MIN || meta.len() == stat.size))
}

/// The bytes of the indexed file `path` under `root`, when they still hash to
/// `hash`. The index is data on disk, and a repository can ship one: a path
/// that leaves the root is not a file this index could have been built from.
fn bytes_matching(root: &Path, path: &str, hash: u64, stat: FileStat) -> Option<Vec<u8>> {
    let inside = Path::new(path)
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)));
    if !inside || !may_be_indexed(&root.join(path), stat) {
        return None;
    }
    let bytes = std::fs::read(root.join(path)).ok()?;
    (fingerprint::content_hash(&bytes) == hash).then_some(bytes)
}

/// The files among `paths` whose content on disk is not the content the index
/// holds, each read and hashed once. Only the named files are read, so a name
/// costs one read per file it is declared in.
fn stale_files<'a>(
    root: &Path,
    index: &Index,
    paths: impl Iterator<Item = &'a str>,
) -> Vec<String> {
    let unique: std::collections::BTreeSet<&str> = paths.collect();
    // One pass over the records rather than one search of them per path: a name
    // such as `new` is declared in thousands of files, and searching every
    // record once for each of them was most of the lookup.
    let mut first: HashMap<&str, (u64, FileStat)> = HashMap::new();
    for file in index.records.chunk_by(|a, b| a.path == b.path) {
        if unique.contains(file[0].path.as_str()) {
            first
                .entry(file[0].path.as_str())
                .or_insert((file[0].file_hash, file[0].stat));
        }
    }
    unique
        .into_iter()
        .filter(|path| {
            first
                .get(path)
                .is_some_and(|&(hash, stat)| bytes_matching(root, path, hash, stat).is_none())
        })
        .map(str::to_string)
        .collect()
}

/// The indexed files whose content on disk is not the content the index holds,
/// found by reading and hashing each one rather than by its stat. A file that
/// is gone counts as changed.
pub fn changed_on_disk(config: &Config, index: &Index) -> Vec<String> {
    let files: Vec<(&str, u64, FileStat)> = index
        .records
        .chunk_by(|a, b| a.path == b.path)
        .map(|file| (file[0].path.as_str(), file[0].file_hash, file[0].stat))
        .collect();
    files
        .par_iter()
        .filter(|(path, hash, stat)| bytes_matching(&config.root, path, *hash, *stat).is_none())
        .map(|(path, _, _)| path.to_string())
        .collect()
}

/// Whether `scope` admits the file `path` and it lies under one of `prefixes`,
/// when there are any.
fn in_scope(path: &str, scope: Option<&Scope>, prefixes: &[String]) -> bool {
    scope.is_none_or(|scope| scope.admits(path))
        && (prefixes.is_empty() || prefixes.iter().any(|p| path_in_scope(path, p)))
}

/// [`in_scope`] for the file of each record of `index`, by record, or `None`
/// when nothing limits the lookup. Tested once per file, since a file holds
/// many records and a glob costs as much as reading one.
fn in_scope_each(index: &Index, scope: Option<&Scope>, prefixes: &[String]) -> Option<Vec<bool>> {
    (scope.is_some() || !prefixes.is_empty()).then(|| {
        crate::scope::admits_each(index.records.iter().map(|r| r.path.as_str()), |path| {
            in_scope(path, scope, prefixes)
        })
    })
}

/// Refuses a scope that would otherwise answer "no matches", which reads as the
/// code not existing: one no indexed file passes, or one with a mistyped
/// directory beside a right one. `prefixes` are directories held apart from the
/// scope, as `callers` does with its paths.
///
/// A path that is on disk with nothing indexed under it, such as the empty
/// `__init__.py` or the ignored `target` that a shell glob lists, is not
/// mistyped, so beside others it is let through.
fn check_scope(
    root: &Path,
    index: &Index,
    scope: Option<&Scope>,
    prefixes: &[String],
) -> Result<()> {
    let indexed = |prefix: &String| index.records.iter().any(|r| path_in_scope(&r.path, prefix));
    let mistyped: Vec<String> = scope
        .map_or(&[][..], Scope::prefixes)
        .iter()
        .chain(prefixes)
        // A link that points nowhere is on disk too, and is told below.
        .filter(|prefix| !indexed(prefix) && root.join(prefix).symlink_metadata().is_err())
        .cloned()
        .collect();
    if !mistyped.is_empty() {
        anyhow::bail!(nothing_under(&mistyped));
    }
    let limited = scope.is_some() || !prefixes.is_empty();
    // Asked once for each run of records of one file: a glob costs far more
    // than a comparison of two paths, and a file holds many records.
    let mut files = index.records.chunk_by(|a, b| a.path == b.path);
    if limited && !files.any(|file| in_scope(&file[0].path, scope, prefixes)) {
        let message = match scope {
            None => nothing_under(prefixes),
            Some(scope) => {
                let own = !scope.prefixes().is_empty() && !index.covers(scope);
                match prefixes.is_empty() || own {
                    true => scope.nothing_matches(),
                    false => scope.nothing_matches_under(prefixes),
                }
            }
        };
        // One directory that is there and holds nothing indexed may be one
        // the walk never enters, which indexing again would not change.
        let mut asked: Vec<String> = scope.map_or(&[][..], Scope::prefixes).to_vec();
        asked.extend_from_slice(prefixes);
        asked.dedup();
        match asked.as_slice() {
            [one] if message == nothing_under(&asked) => match left_out(root, &root.join(one)) {
                Some(why) => anyhow::bail!("{message}: {why}"),
                None => anyhow::bail!(message),
            },
            _ => anyhow::bail!(message),
        }
    }
    Ok(())
}

/// Adds `path` to a list of stale files, once.
fn add_stale(stale: &mut Vec<String>, path: &str) {
    if !stale.iter().any(|p| p == path) {
        stale.push(path.to_string());
    }
}

/// `page` with the files in `stale` added to the ones it names.
fn with_stale(mut page: Page, stale: Vec<String>) -> Page {
    for path in stale {
        add_stale(&mut page.stale, &path);
    }
    page
}

/// Each file's path once, in the order its first record appears.
fn file_order(records: &[Record]) -> Vec<String> {
    let mut order: Vec<String> = Vec::new();
    for r in records {
        if order.last().map(String::as_str) != Some(r.path.as_str()) {
            order.push(r.path.to_string());
        }
    }
    order
}

fn wants_ann(records: usize) -> bool {
    #[cfg(feature = "hnsw")]
    {
        records >= crate::ann::MIN_RECORDS
    }
    #[cfg(not(feature = "hnsw"))]
    {
        let _ = records;
        false
    }
}

/// Chunks queued before embedding. They are sorted by length first, so a larger
/// window gives groups of closer length.
const EMBED_WINDOW: usize = 4096;

/// Chunks per model call at most. The runtime pads every text to the longest
/// in the call, so groups of similar length waste little; much below this,
/// per-call overhead dominates for short texts.
const EMBED_GROUP: usize = 32;

/// Bytes per model call at most, counting every text at the length of the
/// longest. The runtime's memory grows with the padded batch, and with the
/// square of its length in attention, so long chunks go a few at a time.
const EMBED_BYTES: usize = 8192;

/// Splits indices sorted by text length into model calls within
/// [`EMBED_GROUP`] and [`EMBED_BYTES`]. A text longer than the byte budget
/// goes alone.
fn embed_groups<'a>(order: &'a [usize], texts: &[String]) -> Vec<&'a [usize]> {
    let mut groups = Vec::new();
    let mut start = 0;
    for end in 1..=order.len() {
        let size = end - start;
        let closes = match order.get(end) {
            None => true,
            Some(&next) => size == EMBED_GROUP || (size + 1) * texts[next].len() > EMBED_BYTES,
        };
        if closes {
            groups.push(&order[start..end]);
            start = end;
        }
    }
    groups
}

/// Files cut into chunks together on all cores, then queued in walk order.
const PREPARE_BATCH: usize = 256;

/// What one scanned file contributes to the index.
enum Prepared {
    Unchanged(String, FileStat),
    Cut(Vec<(Pending, String)>),
    /// Nothing to index: it cuts into no chunks.
    Empty(String, u64, FileStat),
    /// Could not be read.
    Skipped,
}

struct Pending {
    path: String,
    start_line: usize,
    end_line: usize,
    snippet: String,
    file_hash: u64,
    stat: FileStat,
    terms: crate::lexical::TermVector,
    symbol: Option<crate::symbol::Symbol>,
    declarations: Vec<crate::symbol::Declaration>,
    text_hash: u64,
    vector: Option<crate::quant::QuantizedVector>,
}

/// Chunks waiting for their vectors, kept in the order the walk found them.
#[derive(Default)]
struct Queue {
    pending: Vec<Pending>,
    texts: Vec<String>,
    embedded: usize,
    /// Chunks queued so far that need the model, the progress total.
    awaiting: usize,
    /// Progress is measured in the bytes the model reads: chunks go to it
    /// shortest first, so counting chunks would promise the end long before
    /// it comes.
    awaiting_bytes: usize,
    embedded_bytes: usize,
    reported: Option<std::time::Instant>,
}

impl Queue {
    fn push(&mut self, pending: Pending, text: String) {
        if pending.vector.is_none() {
            self.awaiting += 1;
            self.awaiting_bytes += model_bytes(&text);
        }
        self.pending.push(pending);
        self.texts.push(text);
    }

    /// The first index of a large repository embeds for minutes. A terminal
    /// shows the bar; a log, which the bar does not draw into, gets a line
    /// every [`REPORT_EVERY`] once embedding has lasted that long.
    fn report(&mut self, pb: &ProgressBar) {
        pb.set_length(self.awaiting_bytes as u64);
        pb.set_position(self.embedded_bytes as u64);
        pb.set_message(format!(
            "{}/{} chunks embedded",
            self.embedded, self.awaiting
        ));
        if std::io::stderr().is_terminal() {
            return;
        }
        let now = std::time::Instant::now();
        let last = *self.reported.get_or_insert(now);
        if now.duration_since(last) >= REPORT_EVERY {
            self.reported = Some(now);
            eprintln!("embedded {} of {} chunks", self.embedded, self.awaiting);
        }
    }

    fn is_full(&self) -> bool {
        self.texts.len() >= EMBED_WINDOW
    }

    /// Embeds shortest first, in groups of [`EMBED_GROUP`], but appends the
    /// records in walk order.
    fn flush(
        &mut self,
        config: &Config,
        embedder: &mut Option<Box<dyn embed::Embedder>>,
        index: &mut Index,
        pb: &ProgressBar,
    ) -> Result<()> {
        let mut order: Vec<usize> = (0..self.texts.len())
            .filter(|&i| self.pending[i].vector.is_none())
            .collect();
        let mut vectors: Vec<Vec<f32>> = vec![Vec::new(); self.texts.len()];
        if !order.is_empty() {
            self.embed(&mut order, &mut vectors, config, embedder, index.dims, pb)?;
        }
        for (p, vector) in self.pending.drain(..).zip(vectors) {
            // Chunks of one file arrive together and share its path.
            let path = match index.records.last() {
                Some(last) if last.path == p.path => last.path.clone(),
                _ => p.path.into(),
            };
            index.records.push(Record {
                path,
                start_line: p.start_line,
                end_line: p.end_line,
                snippet: p.snippet.into(),
                file_hash: p.file_hash,
                stat: p.stat,
                vector: p.vector.unwrap_or_else(|| crate::quant::quantize(&vector)),
                terms: p.terms,
                symbol: p.symbol,
                declarations: p.declarations.into(),
                text_hash: p.text_hash,
            });
        }
        self.texts.clear();
        Ok(())
    }

    fn embed(
        &mut self,
        order: &mut [usize],
        vectors: &mut [Vec<f32>],
        config: &Config,
        embedder: &mut Option<Box<dyn embed::Embedder>>,
        dims: usize,
        pb: &ProgressBar,
    ) -> Result<()> {
        let embedder = match embedder {
            Some(built) => built,
            None => {
                let built = embed::build_for(config, self.awaiting)?;
                if built.dims() != dims {
                    anyhow::bail!(
                        "model {} embeds {} dimensions, expected {}",
                        config.model,
                        built.dims(),
                        dims
                    );
                }
                embedder.insert(built)
            }
        };
        pb.set_style(embedding_style());
        self.report(pb);
        order.sort_by_key(|&i| self.texts[i].len());
        for group in embed_groups(order, &self.texts) {
            let texts: Vec<String> = group
                .iter()
                .map(|&i| std::mem::take(&mut self.texts[i]))
                .collect();
            self.embedded_bytes += texts.iter().map(|t| model_bytes(t)).sum::<usize>();
            let embedded = embedder.embed_documents(&texts)?;
            if embedded.len() != texts.len() {
                anyhow::bail!(
                    "the embedding backend returned {} vectors for {} chunks",
                    embedded.len(),
                    texts.len()
                );
            }
            for (&i, vector) in group.iter().zip(embedded) {
                vectors[i] = vector;
            }
            self.embedded += group.len();
            self.report(pb);
        }
        Ok(())
    }
}

/// The embedding model, built at most once however many threads ask for it.
struct LazyEmbedder {
    config: Config,
    built: OnceLock<Box<dyn embed::Embedder>>,
    building: Mutex<()>,
    warming: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl LazyEmbedder {
    fn new(config: &Config) -> Self {
        Self {
            config: config.clone(),
            built: OnceLock::new(),
            building: Mutex::new(()),
            warming: Mutex::new(None),
        }
    }

    /// Builds the model on first use. A failed build is not remembered, so the
    /// next call tries again.
    fn get(&self) -> Result<&dyn embed::Embedder> {
        if let Some(e) = self.built.get() {
            return Ok(e.as_ref());
        }
        let _turn = self.building.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = self.built.get() {
            return Ok(e.as_ref());
        }
        let built = embed::build(&self.config)?;
        Ok(self.built.get_or_init(|| built).as_ref())
    }

    /// Starts building the model on another thread. Errors are left for the
    /// next [`LazyEmbedder::get`] to report.
    fn warm(self: &Arc<Self>) {
        let embedder = Arc::clone(self);
        let handle = std::thread::spawn(move || {
            let _ = embedder.get();
        });
        *self.warming.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    }

    /// Waits for a model [`LazyEmbedder::warm`] started. A process that exits
    /// while the runtime is still being set up on another thread crashes on
    /// the way out.
    fn settle(&self) {
        let handle = self
            .warming
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

/// A file read while answering a query: its text as the index read it, and
/// where each line of it starts and ends. One file holds as many chunks as it
/// has declarations, and every hit shows a few lines of its own, so counting
/// the lines from the top of the file once per hit cost a long file far more
/// than reading it.
struct FileText {
    text: String,
    /// The bounds of each line, without the line break, as `str::lines` cuts
    /// them: a `\r\n` ends a line as a `\n` does, and a last line without a
    /// break is a line.
    lines: Vec<(usize, usize)>,
}

impl FileText {
    fn new(bytes: &[u8]) -> FileText {
        let text = walk::decode_text(bytes).into_owned();
        let mut lines = Vec::new();
        let mut at = 0;
        for piece in text.split_inclusive('\n') {
            let line = piece
                .strip_suffix('\n')
                .map_or(piece, |rest| rest.strip_suffix('\r').unwrap_or(rest));
            lines.push((at, at + line.len()));
            at += piece.len();
        }
        FileText { text, lines }
    }

    /// How many lines the file holds.
    fn count(&self) -> usize {
        self.lines.len()
    }

    /// Line `n`, counted from 1.
    fn line(&self, n: usize) -> Option<&str> {
        let &(from, to) = self.lines.get(n.checked_sub(1)?)?;
        Some(&self.text[from..to])
    }

    /// Lines `start` to `end`, counted from 1, as far as the file reaches.
    fn between(&self, start: usize, end: usize) -> impl Iterator<Item = &str> {
        let from = start.saturating_sub(1).min(self.lines.len());
        let to = end.clamp(from, self.lines.len());
        self.lines[from..to].iter().map(|&(a, b)| &self.text[a..b])
    }
}

pub struct Searcher {
    index: Index,
    root: std::path::PathBuf,
    // Built on the first query, so opening an index does not pay for the model.
    embedder: Arc<LazyEmbedder>,
    index_path: std::path::PathBuf,
    index_mtime: Option<std::time::SystemTime>,
    // When the index file had that time, this searcher read it. `index_mtime`
    // moves on to a rebuild that could not be used, so it is not read again,
    // while this stays with the index that is held.
    read_mtime: Option<std::time::SystemTime>,
    // The model the index was opened with. A reload under a different model
    // or backend is refused even when the dimensions match.
    model: String,
    // The text of each file the query being answered reads, so the check that
    // a hit's file is current and the snippets of that hit read, decode and
    // cut it into lines once. Empty between queries.
    reads: std::cell::RefCell<HashMap<String, Option<std::rc::Rc<FileText>>>>,
    // Decoded on the first query that needs the graph, so a query the words
    // answer alone does not pay for it.
    #[cfg(feature = "hnsw")]
    ann_map: OnceLock<Option<crate::ann::Graph>>,
}

pub fn open(config: &Config) -> Result<Searcher> {
    open_with(config, Arc::new(LazyEmbedder::new(config)))
}

fn open_with(config: &Config, embedder: Arc<LazyEmbedder>) -> Result<Searcher> {
    let index_path = config.index_path();
    if !index_path.exists() {
        return Err(no_index_yet(config));
    }
    // Taken before the decode: a rebuild landing during it leaves a newer
    // mtime than the one recorded, so the next refresh still picks it up.
    let index_mtime = file_mtime(&index_path);
    // Only a missing file means there is no index. Any other failure carries
    // its own advice, such as rebuilding an index from an older ripsem.
    let index = Index::load(&index_path)?;
    searcher_over(config, index, embedder, index_mtime)
}

fn searcher_over(
    config: &Config,
    index: Index,
    embedder: Arc<LazyEmbedder>,
    index_mtime: Option<std::time::SystemTime>,
) -> Result<Searcher> {
    let index_path = config.index_path();
    // Queries are embedded with the configured model and backend; against an
    // index built with another the scores would mean nothing.
    if !index.built_for(config.backend, &config.model) {
        anyhow::bail!(
            "index was built with {}, but this directory is configured for {}; \
             run `ripsem index` to rebuild it",
            index.built_with(),
            crate::index::embedded_by(config.backend, &config.model)
        );
    }
    let model = index.model.clone();
    Ok(Searcher {
        index,
        root: config.root.clone(),
        embedder,
        index_path,
        index_mtime,
        read_mtime: index_mtime,
        model,
        reads: Default::default(),
        #[cfg(feature = "hnsw")]
        ann_map: OnceLock::new(),
    })
}

fn file_mtime(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

impl Searcher {
    /// Reloads the index if its file has changed, and says whether it did. A
    /// file this searcher cannot use, unreadable or built for another model or
    /// backend, is an error once and is not read again until it changes, while
    /// the index already held keeps answering.
    pub fn refresh(&mut self) -> Result<bool> {
        let mtime = file_mtime(&self.index_path);
        if mtime == self.index_mtime {
            return Ok(false);
        }
        self.index_mtime = mtime;
        let index = Index::load(&self.index_path)?;
        if index.dims != self.index.dims || !index.built_for(self.index.backend, &self.model) {
            anyhow::bail!(
                "index was rebuilt with {}, and this search embeds queries with {}",
                index.built_with(),
                self.index.built_with()
            );
        }
        #[cfg(feature = "hnsw")]
        {
            self.ann_map = OnceLock::new();
        }
        self.index = index;
        self.read_mtime = mtime;
        Ok(true)
    }

    /// Whether the index file on disk is the one this searcher read, so that
    /// what it holds is what the file holds.
    fn holds_the_index_file(&self) -> bool {
        let on_disk = file_mtime(&self.index_path);
        on_disk.is_some() && on_disk == self.read_mtime
    }

    /// The embedding model this searcher was opened with.
    pub fn model(&self) -> &str {
        &self.model
    }

    /// The model this searcher shares, so a searcher opened on a refreshed index
    /// does not load it again.
    fn embedder(&self) -> Arc<LazyEmbedder> {
        Arc::clone(&self.embedder)
    }

    pub fn record_count(&self) -> usize {
        self.index.records.len()
    }

    /// Whether the index holds `path` and the file on disk is still the text the
    /// index was built from.
    fn holds_current(&self, path: &str) -> bool {
        self.index
            .records
            .iter()
            .find(|record| same_file(&record.path, path))
            .is_some_and(|record| {
                bytes_matching(&self.root, path, record.file_hash, record.stat).is_some()
            })
    }

    /// Whether the tree on disk is the one the index was built from: every file
    /// the walk lists is indexed, or left out, under the stat the index stored
    /// for it, and every indexed file is listed. A stat the index does not trust
    /// is settled by reading that one file, since a file written in the second
    /// the index was saved is stored with no stat at all, and taking that for a
    /// change made every tool of the server redo, from the index on disk, the
    /// update the watcher had just made.
    fn tree_matches(&self, config: &Config) -> bool {
        let Ok(listed) = walk::list(config) else {
            return false;
        };
        let mut held: HashMap<&str, (u64, FileStat)> = HashMap::new();
        for record in &self.index.records {
            held.entry(record.path.as_str())
                .or_insert((record.file_hash, record.stat));
        }
        let left_out: HashMap<&str, FileStat> = self
            .index
            .empties
            .iter()
            .map(|(path, _, stat)| (path.as_str(), *stat))
            .collect();
        listed.iter().all(|(path, stat)| {
            let rel = relative(&config.root, path);
            match held.remove(rel.as_str()) {
                Some((_, stored)) if stored.trusts(stat) => true,
                // Not `holds_current`, which searches the records for the path:
                // once for each file written just before the index was, that
                // is a search of the whole index per file.
                Some((hash, stored)) => {
                    stored == FileStat::UNKNOWN
                        && bytes_matching(&self.root, &rel, hash, stored).is_some()
                }
                None => left_out.get(rel.as_str()).is_some_and(|s| s.trusts(stat)),
            }
        }) && held.is_empty()
    }

    /// Starts loading the embedding model in the background, so the first
    /// query does not have to wait for it.
    pub fn warm(&self) {
        self.embedder.warm();
    }

    pub fn query(&self, query: &str, k: usize) -> Result<Vec<SearchHit>> {
        self.query_scoped(query, k, None)
    }

    pub fn query_scoped(
        &self,
        query: &str,
        k: usize,
        scope: Option<&Scope>,
    ) -> Result<Vec<SearchHit>> {
        Ok(self.query_page(query, k, 0, scope, None)?.hits)
    }

    /// `limit` hits from the ranking after skipping the first `offset`, taken
    /// after every filter. The ranking reaches as deep as `offset + limit`
    /// asks, up to the places the index holds, so an offset beyond the last
    /// one is an empty page.
    ///
    /// The candidates each arm contributes grow with the depth asked for, so a
    /// page is a window of the ranking as it is for that depth. A chunk that
    /// holds every term the query has and that only a deeper search finds can
    /// move a page that was read at a shallower one.
    ///
    /// With a `text` pattern only the places whose chunk matches it count. It
    /// is tried on the best [`TEXT_DEPTH`] places, or [`TEXT_DEPTH_FACTOR`]
    /// times as many as the page ends at when that is more, and a place
    /// ranked below them is not found by it.
    pub fn query_page(
        &self,
        query: &str,
        limit: usize,
        offset: usize,
        scope: Option<&Scope>,
        text: Option<&Regex>,
    ) -> Result<Page> {
        let page = self.ask_query(query, limit, offset, scope, text);
        self.reads.borrow_mut().clear();
        page
    }

    fn ask_query(
        &self,
        query: &str,
        limit: usize,
        offset: usize,
        scope: Option<&Scope>,
        text: Option<&Regex>,
    ) -> Result<Page> {
        // Every record ties on an empty query, so any answer would be noise.
        if query.trim().is_empty() {
            anyhow::bail!("the query is empty; say what to look for");
        }
        check_scope(&self.root, &self.index, scope, &[])?;
        let qv = self.embedder.get()?.embed_query(query)?;
        let terms = crate::lexical::query_terms(query);
        let names = crate::lexical::query_names(query);
        let words = query_words(query);
        Ok(self.page_of(limit, offset, text, &names, &words, |k| {
            self.ranked(&qv, &terms, &names, k, scope)
        }))
    }

    /// The page `offset` to `offset + limit` of a ranking, taken deeper
    /// whenever the page comes back short. `rank` gives the best `k` places;
    /// [`Searcher::places`] then drops those a wider hit already covers and
    /// those whose file has changed, so the best `k` places can hold fewer
    /// than one page of them. Without going deeper, a short page is
    /// indistinguishable from the end of the results, which is what the caller
    /// is told it is.
    ///
    /// A `text` pattern is still tried on no more places than [`TEXT_DEPTH`]
    /// says, since each costs a read of its file: a page that is short because
    /// few of them match stays short.
    fn page_of(
        &self,
        limit: usize,
        offset: usize,
        text: Option<&Regex>,
        names: &[TermHash],
        words: &[String],
        rank: impl Fn(usize) -> Vec<crate::index::Hit>,
    ) -> Page {
        let end = offset.saturating_add(limit);
        // Chunk text is not in memory when the ranking is cut, so a pattern
        // is tried on a deeper stretch of it than the page asks for.
        let text_depth = end
            .saturating_mul(TEXT_DEPTH_FACTOR)
            .max(TEXT_DEPTH)
            .saturating_add(SPARE_HITS);
        // No ranking holds more places than the index holds records, so this
        // is the depth at which the results are certainly used up.
        let deepest = self.index.records.len();
        let mut needed = end.saturating_add(SPARE_HITS);
        loop {
            // Fewer hits than were asked for are all there are to have.
            let (hits, stale, more) = match text {
                Some(text) => {
                    let (hits, stale) = self.matching(rank(text_depth), text, needed);
                    let more = hits.len() >= needed;
                    (hits, stale, more)
                }
                None => {
                    let hits = rank(needed);
                    let more = hits.len() >= needed && needed < deepest;
                    (hits, Vec::new(), more)
                }
            };
            let page = with_stale(self.places(hits, names, words, offset, end), stale);
            if !more || page.hits.len() >= limit {
                return page;
            }
            needed = needed.saturating_mul(DEEPER);
        }
    }

    /// The page of places nearest to the code at `target`. The chunks the
    /// target covers are averaged into one unit vector: a whole file reads as
    /// what it is about, where its single best chunk would be one of its
    /// neighbours' near-copies. The chunks it covers are left out of the
    /// answer, and so is anything else on the same lines.
    pub(crate) fn similar_page(
        &self,
        target: &Target,
        limit: usize,
        offset: usize,
        scope: Option<&Scope>,
        text: Option<&Regex>,
    ) -> Result<Page> {
        let page = self.ask_similar(target, limit, offset, scope, text);
        self.reads.borrow_mut().clear();
        page
    }

    fn ask_similar(
        &self,
        target: &Target,
        limit: usize,
        offset: usize,
        scope: Option<&Scope>,
        text: Option<&Regex>,
    ) -> Result<Page> {
        let own: Vec<usize> = (0..self.index.records.len())
            .filter(|&i| same_file(&self.index.records[i].path, &target.path))
            .collect();
        let Some(&first) = own.first() else {
            return Err(not_indexed(&self.root, &target.path));
        };
        let full = self.root.join(&target.path);
        if !may_be_indexed(&full, self.index.records[first].stat) {
            return Ok(Page {
                hits: Vec::new(),
                next: None,
                stale: vec![target.path.clone()],
                unreadable: Vec::new(),
            });
        }
        let bytes = std::fs::read(&full).with_context(|| format!("reading {}", target.path))?;
        if fingerprint::content_hash(&bytes) != self.index.records[first].file_hash {
            return Ok(Page {
                hits: Vec::new(),
                next: None,
                stale: vec![target.path.clone()],
                unreadable: Vec::new(),
            });
        }
        // The file is the index's own text of it, so the hits it holds read it
        // from here instead of from disk again.
        let total = self
            .keep_read(&self.index.records[first].path, &bytes)
            .count();
        if let Some((_, end)) = target.lines
            && end > total
        {
            anyhow::bail!(
                "{} has {}, so line {end} is out of range",
                target.path,
                crate::cli::plural(total, "line")
            );
        }
        let (from, to) = match target.lines {
            Some((line, last)) if line == last => {
                innermost_span(&self.index, &own, line).unwrap_or((line, last))
            }
            Some(lines) => lines,
            None => (1, total.max(1)),
        };
        let covered = |r: &Record| r.start_line <= to && r.end_line >= from;
        let source: Vec<usize> = own
            .into_iter()
            .filter(|&i| covered(&self.index.records[i]))
            .collect();
        if source.is_empty() {
            anyhow::bail!("no indexed code at {}:{from}-{to}", target.path);
        }
        let mut query = vec![0f32; self.index.dims];
        for &i in &source {
            for (q, v) in query
                .iter_mut()
                .zip(quant::dequantize(&self.index.records[i].vector))
            {
                *q += v;
            }
        }
        let norm = query.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm > 0.0 {
            query.iter_mut().for_each(|v| *v /= norm);
        }
        check_scope(&self.root, &self.index, scope, &[])?;

        Ok(self.page_of(limit, offset, text, &[], &[], |k| {
            self.index.similar(
                &query,
                k,
                |r| same_file(&r.path, &target.path) && covered(r),
                scope,
            )
        }))
    }

    /// The indexed files `scope` admits that lie under one of `prefixes`, or
    /// all of them when there are none, in path order.
    #[cfg(feature = "treesitter")]
    fn files_to_read(&self, scope: Option<&Scope>, prefixes: &[String]) -> Result<Vec<&str>> {
        check_scope(&self.root, &self.index, scope, prefixes)?;
        let files: std::collections::BTreeSet<&str> =
            self.index.records.iter().map(|r| r.path.as_str()).collect();
        Ok(files
            .into_iter()
            .filter(|path| in_scope(path, scope, prefixes))
            .collect())
    }

    /// The page of an upward call tree of `query`: `depth` levels of calls, read
    /// from the files as [`Searcher::callers_page`] reads them, the window
    /// `offset` to `offset + limit` of them.
    #[cfg(feature = "treesitter")]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn callers_up_page(
        &self,
        query: &crate::callers::Query,
        depth: usize,
        limit: usize,
        offset: usize,
        scope: Option<&Scope>,
        prefixes: &[String],
        note: bool,
    ) -> Result<UpPage> {
        let names = self.files_to_read(scope, prefixes)?;
        let (found, capped) = crate::callers::find_up(&self.root, &names, query, depth);
        let end = offset.saturating_add(limit);
        let no_calls = match found.is_empty() && offset == 0 {
            true => Some(self.no_calls(query, &names, scope, prefixes, note)?),
            false => None,
        };
        Ok(UpPage {
            more: found.len() > end,
            capped,
            hits: found.into_iter().skip(offset).take(limit).collect(),
            unreadable: Vec::new(),
            no_calls,
        })
    }

    /// The page of call sites of `query` in the indexed files that `scope`
    /// admits and that lie under one of `prefixes`, or in every indexed file
    /// when there are none. Files are read in path order and the calls in
    /// each in source order; the page is the window `offset` to `offset +
    /// limit` of them. `note` says that an answer with no call is told in
    /// words, which costs a second pass over the files to count the calls of
    /// the name without its qualifier.
    #[cfg(feature = "treesitter")]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn callers_page(
        &self,
        query: &crate::callers::Query,
        limit: usize,
        offset: usize,
        scope: Option<&Scope>,
        prefixes: &[String],
        note: bool,
    ) -> Result<CallPage> {
        let names = self.files_to_read(scope, prefixes)?;
        let end = offset.saturating_add(limit);
        // One more call than the page shows says that another page follows, and
        // reading the files it would take to find further calls answers nothing
        // that is asked here.
        let found = crate::callers::find_upto(&self.root, &names, query, end);
        let mut page = match found.is_empty() && offset == 0 {
            true => self.no_calls(query, &names, scope, prefixes, note)?,
            false => CallPage::default(),
        };
        page.more = found.len() > end;
        page.hits = found.into_iter().skip(offset).take(limit).collect();
        Ok(page)
    }

    /// What a page with no call on it carries: how many declarations of the
    /// name the index holds, the names that differ from it only in the case of
    /// their letters, and which of those files changed since they were
    /// indexed. `note` asks for the two counts an answer in words needs, each
    /// of which reads the files again: the calls of the name without its
    /// qualifier, and the calls outside the paths the lookup was held to.
    /// `names` are the files the lookup read.
    #[cfg(feature = "treesitter")]
    fn no_calls(
        &self,
        query: &crate::callers::Query,
        names: &[&str],
        scope: Option<&Scope>,
        prefixes: &[String],
        note: bool,
    ) -> Result<CallPage> {
        let (declared, other_case, stale) =
            match definitions_of(&self.root, &self.index, &query.callee, None, &[]) {
                Ok(Definitions {
                    found: all,
                    other_case,
                    ..
                }) => (
                    all.len(),
                    other_case,
                    stale_files(&self.root, &self.index, all.iter().map(|(p, _)| p.as_str())),
                ),
                Err(_) => (0, Vec::new(), Vec::new()),
            };
        // `callers run.sh` asks for a script, of which a command `sh` is no call. Counting them
        // reads and parses every file a second time, so it waits for an answer that says so.
        let bare = match note
            && !query.qualifier.is_empty()
            && crate::lang::detect(Path::new(&query.raw)).is_none()
        {
            true => crate::callers::Query::parse(&query.callee).ok(),
            false => None,
        };
        let otherwise_qualified = bare.map_or(0, |bare| {
            crate::callers::find(&self.root, names, &bare).len()
        });
        let paths = match scope {
            Some(scope) if prefixes.is_empty() => scope.prefixes(),
            _ => prefixes,
        };
        let elsewhere = match note && !paths.is_empty() {
            true => {
                // Calls under the paths that another filter left out are not elsewhere.
                let mut outside = self.files_to_read(None, &[])?;
                outside.retain(|file| !paths.iter().any(|p| path_in_scope(file, p)));
                match crate::callers::find(&self.root, &outside, query).len() {
                    0 => None,
                    n => Some((crate::scope::quoted(paths), n)),
                }
            }
            false => None,
        };
        Ok(CallPage {
            declared,
            other_case,
            otherwise_qualified,
            elsewhere,
            stale,
            ..CallPage::default()
        })
    }

    /// The page of calls inside the one declaration `name` asks about, among
    /// the declarations of the files `scope` admits and that lie under one of
    /// `prefixes`, each with where it leads. The declaration is None when the
    /// index holds none of that name. Calls come in source order; the page is
    /// the window `offset` to `offset + limit` of them.
    #[cfg(feature = "treesitter")]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn callees_page(
        &self,
        name: &str,
        walk: crate::callees::Walk,
        limit: usize,
        offset: usize,
        scope: Option<&Scope>,
        prefixes: &[String],
    ) -> Result<CalleePage> {
        let Definitions {
            found, other_case, ..
        } = definitions_of(&self.root, &self.index, name, scope, prefixes)?;
        let Some(declaration) = crate::callees::choose(&self.root, name, found)? else {
            return Ok(CalleePage {
                other_case,
                ..CalleePage::default()
            });
        };
        let stale = stale_files(
            &self.root,
            &self.index,
            std::iter::once(declaration.0.as_str()),
        );
        if !stale.is_empty() {
            return Ok(CalleePage {
                declaration: Some(declaration),
                stale,
                ..CalleePage::default()
            });
        }
        let end = offset.saturating_add(limit);
        let known = crate::callees::Known::new(
            self.index
                .records
                .iter()
                .flat_map(|r| r.declarations.iter().map(move |d| (r.path.as_str(), d))),
        );
        let tree = crate::callees::tree(&self.root, &known, &declaration, walk);
        let stale = stale_files(
            &self.root,
            &self.index,
            tree.opened.iter().map(String::as_str),
        );
        if !stale.is_empty() {
            return Ok(CalleePage {
                declaration: Some(declaration),
                stale,
                ..CalleePage::default()
            });
        }
        Ok(CalleePage {
            more: tree.calls.len() > end,
            capped: tree.capped,
            hits: tree.calls.into_iter().skip(offset).take(limit).collect(),
            declaration: Some(declaration),
            ..CalleePage::default()
        })
    }

    /// The best `k` places for a query embedded as `qv`, through the
    /// nearest-neighbour graph when there is one and nothing limits the scope.
    fn ranked(
        &self,
        qv: &[f32],
        terms: &[TermHash],
        names: &[TermHash],
        k: usize,
        scope: Option<&Scope>,
    ) -> Vec<crate::index::Hit> {
        #[cfg(feature = "hnsw")]
        if scope.is_none() && self.index.ann.is_some() {
            let depth = crate::index::candidate_depth(k);
            return self.index.search_fused_with(
                || match self.ann_map.get_or_init(|| {
                    self.index
                        .ann
                        .as_deref()
                        .and_then(crate::ann::load)
                        .map(crate::ann::Graph::new)
                }) {
                    Some(graph) => match graph.search(qv, depth) {
                        Some(found) => found
                            .into_iter()
                            .map(|(record_idx, score)| crate::index::Hit { score, record_idx })
                            .collect(),
                        None => self.index.dense_ranking(qv, depth, None),
                    },
                    None => self.index.dense_ranking(qv, depth, None),
                },
                qv,
                terms,
                names,
                k,
            );
        }
        self.index.search_fused(qv, terms, names, k, scope)
    }

    /// The hits from place `skip` up to place `end` of the ranking. A hit
    /// reported as a whole declaration covers the records inside it that rank
    /// below, such as the rest of a long enum's variants, so the places above
    /// the page are worked out too, without their snippets. The first hits of
    /// a page are shown as their code.
    fn places(
        &self,
        hits: Vec<crate::index::Hit>,
        names: &[TermHash],
        words: &[String],
        skip: usize,
        end: usize,
    ) -> Page {
        let mut out: Vec<SearchHit> = Vec::with_capacity(end.min(hits.len()));
        let mut wider: Vec<(String, usize, usize)> = Vec::new();
        let mut next = None;
        let mut stale: Vec<String> = Vec::new();
        for h in hits {
            let record = &self.index.records[h.record_idx];
            let covered = wider.iter().any(|(path, start, end)| {
                path.as_str() == record.path.as_str()
                    && *start <= record.start_line
                    && record.end_line <= *end
            });
            if covered {
                continue;
            }
            if out.len() == end {
                next = Some(h.score);
                break;
            }
            let current = self.indexed_text(record).is_some();
            if !current {
                add_stale(&mut stale, record.path.as_str());
                continue;
            }
            let mut hit = self.hit(h.record_idx, h.score, names);
            if hit.end_line > record.end_line {
                wider.push((hit.path.clone(), hit.start_line, hit.end_line));
            }
            if out.len() >= skip {
                let shown = match out.len() - skip < SHOWN_IN_FULL {
                    true => self.code(record, &hit),
                    false => self.near(record, &hit, words),
                };
                let shown = shown.or_else(|| self.piece(h.record_idx, &hit, words));
                if let Some(shown) = shown {
                    hit.snippet = shown;
                }
            }
            out.push(hit);
        }
        out.drain(..skip.min(out.len()));
        Page {
            hits: out,
            next,
            stale,
            unreadable: Vec::new(),
        }
    }

    /// The first hits are shown as their code, up to [`FULL_LINES`]: whoever
    /// asked reads the answer without opening the file, which for an agent is
    /// a whole turn saved. A doc record's snippet is its prose, so this is
    /// also where its code appears.
    fn code(&self, record: &Record, hit: &SearchHit) -> Option<String> {
        let end = hit.end_line.min(hit.start_line + FULL_LINES - 1);
        let mut code = self.lines(record, hit.start_line, end, FULL_BYTES)?;
        if end < hit.end_line && !code.ends_with('…') {
            code.push_str("\n…");
        }
        Some(code)
    }

    /// A hit below the first few shows the start of its code, which for a
    /// long chunk is often a signature and a doc comment. When the query's
    /// words appear only further down, it shows the code from there.
    fn near(&self, record: &Record, hit: &SearchHit, words: &[String]) -> Option<String> {
        if words.is_empty() {
            return None;
        }
        let code = self.lines(record, hit.start_line, hit.end_line, usize::MAX)?;
        let lines: Vec<&str> = code.lines().collect();
        let head = truncate(&dedent(&code), SNIPPET_BYTES);
        let head_lines: Vec<&str> = head.lines().collect();
        let from = match best_line(&head_lines, words) {
            Some(_) => 0,
            None => best_line(&lines, words).map_or(0, |line| line.saturating_sub(1)),
        };
        // A doc record's stored snippet is its prose, so its code is shown
        // even when the query words are not in the code.
        let body = dedent(&lines[from..].join("\n"));
        if truncate(&body, SNIPPET_BYTES) == truncate(&dedent(&hit.snippet), SNIPPET_BYTES)
            && from == 0
        {
            return None;
        }
        let shown = cut_for_display(&body, SNIPPET_BYTES);
        let shown = match from {
            0 => shown,
            _ => format!("…\n{shown}"),
        };
        Some(shown)
    }

    /// A piece of a line too long for one chunk shows the stretch around the
    /// query's words, when they lie beyond the start the index kept of it.
    fn piece(&self, record_idx: usize, hit: &SearchHit, words: &[String]) -> Option<String> {
        let record = &self.index.records[record_idx];
        if words.is_empty()
            || !record.snippet.ends_with('…')
            || record.start_line != record.end_line
            || (hit.start_line, hit.end_line) != (record.start_line, record.end_line)
            || best_line(&[record.snippet.as_str()], words).is_some()
        {
            return None;
        }
        let file = self.indexed_text(record)?;
        let line = file.line(record.start_line)?;
        if line.len() <= chunk::MAX_CHUNK_BYTES {
            return None;
        }
        let before = self.index.records[..record_idx]
            .iter()
            .rev()
            .take_while(|r| r.path == record.path && r.start_line == record.start_line)
            .count();
        let mut rest = line;
        let mut pieces = Vec::new();
        while !rest.is_empty() {
            let (piece, tail) = rest.split_at(chunk::cut_at(rest));
            if !chunk::is_blank(piece) {
                pieces.push(piece);
            }
            rest = tail;
        }
        around(pieces.get(before)?, words, SNIPPET_BYTES)
    }

    /// A record holding the declaration the query names is reported as that
    /// declaration: its label, its lines and a snippet that starts there. The
    /// first piece of a declaration too large for one chunk reports all of it,
    /// unless it is a container, whose members answer for themselves.
    fn hit(&self, record_idx: usize, score: f32, names: &[TermHash]) -> SearchHit {
        let r = &self.index.records[record_idx];
        let whole = || SearchHit {
            path: r.path.to_string(),
            start_line: r.start_line,
            end_line: r.end_line,
            score,
            snippet: end_at_word(&r.snippet),
            symbol: r.symbol.clone(),
        };
        let Some(declaration) = r.declaration_named(names) else {
            return whole();
        };
        let start_line = declaration.start_line.max(r.start_line);
        let end_line = match declaration.is_container() {
            true => declaration.end_line.min(r.end_line),
            false => declaration.end_line,
        }
        .max(start_line);
        let snippet = match (start_line, end_line) == (r.start_line, r.end_line) {
            true => Some(end_at_word(&r.snippet)),
            false => self.lines(r, start_line, end_line, SNIPPET_BYTES),
        };
        match snippet {
            Some(snippet) => SearchHit {
                path: r.path.to_string(),
                start_line,
                end_line,
                score,
                snippet,
                symbol: Some(declaration.symbol.clone()),
            },
            None => whole(),
        }
    }

    /// The file a record was cut from, as it was indexed; `None` when it was
    /// changed since or cannot be read.
    fn indexed_text(&self, record: &Record) -> Option<std::rc::Rc<FileText>> {
        if let Some(found) = self.reads.borrow().get(record.path.as_str()) {
            return found.clone();
        }
        let found = bytes_matching(&self.root, &record.path, record.file_hash, record.stat)
            .map(|bytes| std::rc::Rc::new(FileText::new(&bytes)));
        self.reads
            .borrow_mut()
            .insert(record.path.to_string(), found.clone());
        found
    }

    /// Keeps `bytes` as the text of `path` for the rest of this query, for a
    /// caller that has already read the file and checked it against the index.
    fn keep_read(&self, path: &str, bytes: &[u8]) -> std::rc::Rc<FileText> {
        let text = std::rc::Rc::new(FileText::new(bytes));
        self.reads
            .borrow_mut()
            .insert(path.to_string(), Some(text.clone()));
        text
    }

    /// The hits, in their order, whose chunk the pattern matches, up to
    /// `needed` of them, and the files that changed since the index was built.
    /// Chunk text is not held in memory, only a snippet of it, so each is read
    /// from its file, which is read once however many chunks it has. A chunk
    /// whose file changed is matched on its snippet instead.
    fn matching(
        &self,
        hits: Vec<crate::index::Hit>,
        text: &Regex,
        needed: usize,
    ) -> (Vec<crate::index::Hit>, Vec<String>) {
        let mut kept = Vec::new();
        let mut stale = Vec::new();
        for h in hits {
            if kept.len() == needed {
                break;
            }
            let record = &self.index.records[h.record_idx];
            let file = self.indexed_text(record);
            let found = match &file {
                Some(file) => {
                    let lines: Vec<&str> =
                        file.between(record.start_line, record.end_line).collect();
                    text.is_match(&lines.join("\n"))
                }
                None => {
                    add_stale(&mut stale, record.path.as_str());
                    text.is_match(&record.snippet)
                }
            };
            if found {
                kept.push(h);
            }
        }
        (kept, stale)
    }

    /// Lines of an indexed file as they were indexed. A file changed since then
    /// has nothing to offer: its lines may have moved.
    fn lines(&self, record: &Record, start: usize, end: usize, budget: usize) -> Option<String> {
        if start == 0 || end < start {
            return None;
        }
        let file = self.indexed_text(record)?;
        let wanted: Vec<&str> = file.between(start, end).collect();
        // A line that long was indexed in pieces, and its start is not the
        // part a hit is about.
        if wanted.iter().any(|l| l.len() > chunk::MAX_CHUNK_BYTES) {
            return None;
        }
        Some(cut_for_display(&dedent(&wanted.join("\n")), budget))
    }
}

pub fn search(config: &Config, query: &str, k: usize) -> Result<Vec<SearchHit>> {
    open(config)?.query(query, k)
}

/// Like [`search`], limited to a [`Scope`] (its prefix a normalized path, see
/// `mcp::scope_prefix`), after updating the index for files changed since it
/// was built. `None` searches the whole index.
pub fn search_scoped(
    config: &Config,
    query: &str,
    k: usize,
    scope: Option<&Scope>,
) -> Result<Vec<SearchHit>> {
    Ok(search_page(config, query, k, 0, scope, None)?.hits)
}

/// Builds the index when a repository or a directory `ripsem init` opted in
/// has none yet, so a first search, `symbol`, `outline` or `similar` does not
/// send the user off to run `ripsem index`. Anywhere else the directory may be
/// a home folder, which nobody wants embedded by accident.
pub fn build_first_index(config: &Config) -> Result<()> {
    let opted_in = config.root.join(".git").exists() || config.data_dir().is_dir();
    if !config.index_path().exists() && opted_in {
        eprintln!("no index yet; building one, which later searches only update");
        index_repo_once(config, false)?;
    }
    Ok(())
}

/// The index as a command that asks one question reads it: brought up to date
/// with the tree, or as it is on disk when that failed.
struct Current {
    searcher: Searcher,
    unreadable: Vec<Skipped>,
    updated: bool,
}

fn open_current(config: &Config, embedder: Arc<LazyEmbedder>) -> Result<Current> {
    if !config.index_path().exists() {
        return Err(no_index_yet(config));
    }
    let refreshed = refresh(config, &[]);
    let searcher = match refreshed.index {
        Some(index) => searcher_over(config, index, embedder, file_mtime(&config.index_path())),
        None => open_with(config, embedder),
    }?;
    Ok(Current {
        searcher,
        unreadable: refreshed.unreadable,
        updated: !refreshed.failed,
    })
}

impl Current {
    /// A searcher that has read the files in `stale` again, for asking once
    /// more. `None` when there are none or the index cannot be updated.
    fn reread(&self, config: &Config, stale: &[String]) -> Result<Option<Searcher>> {
        if stale.is_empty() || !self.updated {
            return Ok(None);
        }
        let Some(index) = refresh(config, stale).index else {
            return Ok(None);
        };
        let mtime = file_mtime(&config.index_path());
        searcher_over(config, index, self.searcher.embedder(), mtime).map(Some)
    }
}

/// Like [`search_scoped`], for the page of `limit` hits that starts at place
/// `offset` of the ranking, of the hits whose chunk matches `text` when there
/// is one; see [`Searcher::query_page`].
pub fn search_page(
    config: &Config,
    query: &str,
    limit: usize,
    offset: usize,
    scope: Option<&Scope>,
    text: Option<&Regex>,
) -> Result<Page> {
    if query.trim().is_empty() {
        anyhow::bail!("the query is empty; say what to look for");
    }
    build_first_index(config)?;
    let embedder = Arc::new(LazyEmbedder::new(config));
    // Loading the model and decoding the index are independent, so they run
    // side by side. Without an index there is nothing to search and no reason
    // to load (or download) a model.
    if config.index_path().exists() {
        embedder.warm();
    }
    let found = open_current(config, Arc::clone(&embedder)).and_then(|current| {
        let held = &current.searcher;
        let found = match current.updated {
            true => search_answer(config, held, query, limit, offset, scope, text),
            false => held.query_page(query, limit, offset, scope, text),
        };
        leave_to_exit(current.searcher.index);
        found.map(|page| (page, current.unreadable))
    });
    if found.is_err() {
        embedder.settle();
    }
    found.map(|(mut page, unreadable)| {
        page.unreadable.extend(unreadable);
        page.unreadable.sort_unstable();
        page.unreadable.dedup();
        page
    })
}

/// The page of a query asked of `held`. When that page names files changed on
/// disk, they are read again into the index and the question is asked once more
/// of a searcher opened on the result, so no answer is built from old text. A
/// failed refresh returns the first page, with the stale hits left out.
pub fn answer_with_reread(
    config: &Config,
    held: &Searcher,
    ask: impl Fn(&Searcher) -> Result<Page>,
) -> Result<Page> {
    let page = ask(held)?;
    if page.stale.is_empty() {
        return Ok(page);
    }
    let refreshed = refresh(config, &page.stale);
    let Some(index) = refreshed.index else {
        return Ok(page);
    };
    let mtime = file_mtime(&config.index_path());
    let fresh = searcher_over(config, index, held.embedder(), mtime)?;
    let mut again = ask(&fresh)?;
    again.unreadable = refreshed.unreadable;
    Ok(again)
}

/// [`Searcher::similar_page`] through [`answer_with_reread`]. A target that
/// changed on disk is read again first; it is an error only when it still does
/// not match the index afterwards.
#[allow(clippy::too_many_arguments)]
pub fn similar_answer(
    config: &Config,
    held: &Searcher,
    target: &Target,
    limit: usize,
    offset: usize,
    scope: Option<&Scope>,
    text: Option<&Regex>,
) -> Result<Page> {
    let page = answer_with_reread(config, held, |s| {
        s.similar_page(target, limit, offset, scope, text)
    })?;
    with_current_target(page, target)
}

/// `page`, unless it names its target as changed since it was indexed.
fn with_current_target(page: Page, target: &Target) -> Result<Page> {
    if page.stale.contains(&target.path) {
        anyhow::bail!(
            "{} changed since it was indexed and the index could not be updated; run `ripsem index`",
            target.path
        );
    }
    Ok(page)
}

/// [`Searcher::query_page`] through [`answer_with_reread`].
#[allow(clippy::too_many_arguments)]
pub fn search_answer(
    config: &Config,
    held: &Searcher,
    query: &str,
    limit: usize,
    offset: usize,
    scope: Option<&Scope>,
    text: Option<&Regex>,
) -> Result<Page> {
    answer_with_reread(config, held, |s| {
        s.query_page(query, limit, offset, scope, text)
    })
}

/// The call sites a page of `ripsem callers` shows, and whether another page
/// follows it.
#[cfg(feature = "treesitter")]
#[derive(Default)]
pub struct CallPage {
    pub hits: Vec<crate::callers::Found>,
    pub more: bool,
    /// When the first page has no call: how many declarations of the name the
    /// index holds under the scope, wherever the paths asked about are, so a name that is never called can be told from one
    /// that does not exist. Zero otherwise.
    pub declared: usize,
    /// When the index holds no declaration of the name either, the declared
    /// names that differ from it only in case.
    pub other_case: Vec<String>,
    /// When the first page has no call of a qualified name: how many calls of
    /// its last part there are in the same files, qualified otherwise or not at
    /// all. Zero otherwise.
    pub otherwise_qualified: usize,
    /// When the first page has no call and was held to paths: those paths, as
    /// a message names them, and how many calls of the name there are outside them.
    /// `None` when there is none, or nothing held it.
    pub elsewhere: Option<(String, usize)>,
    /// The files the update before the lookup could not read, so a call in one
    /// of them is missing from the answer.
    pub unreadable: Vec<Skipped>,
    /// Files that declare the name but changed since they were indexed, so
    /// `declared` was counted from text the files no longer hold.
    pub stale: Vec<String>,
}

/// The call sites of `query` in the files the index holds, read the way
/// [`similar_page`] reads the index: built when the repository opted in,
/// brought up to date, then searched. See [`Searcher::callers_page`] for
/// `scope` and `prefixes`.
#[cfg(feature = "treesitter")]
#[allow(clippy::too_many_arguments)]
pub fn callers_page(
    config: &Config,
    query: &crate::callers::Query,
    limit: usize,
    offset: usize,
    scope: Option<&Scope>,
    prefixes: &[String],
    note: bool,
) -> Result<CallPage> {
    build_first_index(config)?;
    let current = open_current(config, Arc::new(LazyEmbedder::new(config)))?;
    let ask =
        |searcher: &Searcher| searcher.callers_page(query, limit, offset, scope, prefixes, note);
    let mut found = ask(&current.searcher);
    let stale = found.as_ref().map_or(&[][..], |page| &page.stale);
    if let Some(fresh) = current.reread(config, stale)? {
        found = ask(&fresh);
        leave_to_exit(fresh.index);
    }
    leave_to_exit(current.searcher.index);
    found.map(|mut page| {
        page.unreadable = current.unreadable;
        page
    })
}

/// The calls a page of an upward call tree of `ripsem callers --depth` shows.
#[cfg(feature = "treesitter")]
pub struct UpPage {
    pub hits: Vec<crate::callers::Up>,
    pub more: bool,
    /// The tree was cut at its call limit, so calls past the last one are not listed.
    pub capped: bool,
    /// The files the update before the lookup could not read, so a call in one
    /// of them is missing from the answer.
    pub unreadable: Vec<Skipped>,
    /// What a lookup with no call found, when the tree has none and its first
    /// page was asked for: the tree read every file that holds the name, so
    /// the answer is told in the same words without reading them again.
    pub no_calls: Option<CallPage>,
}

/// The upward call tree of `query`, read the way [`callers_page`] reads the
/// index. See [`Searcher::callers_up_page`] for the arguments.
#[cfg(feature = "treesitter")]
#[allow(clippy::too_many_arguments)]
pub fn callers_up_page(
    config: &Config,
    query: &crate::callers::Query,
    depth: usize,
    limit: usize,
    offset: usize,
    scope: Option<&Scope>,
    prefixes: &[String],
    note: bool,
) -> Result<UpPage> {
    build_first_index(config)?;
    let current = open_current(config, Arc::new(LazyEmbedder::new(config)))?;
    let ask = |searcher: &Searcher| {
        searcher.callers_up_page(query, depth, limit, offset, scope, prefixes, note)
    };
    let mut found = ask(&current.searcher);
    let stale = found.as_ref().map_or(&[][..], |page| {
        page.no_calls.as_ref().map_or(&[][..], |none| &none.stale)
    });
    if let Some(fresh) = current.reread(config, stale)? {
        found = ask(&fresh);
        leave_to_exit(fresh.index);
    }
    leave_to_exit(current.searcher.index);
    found.map(|mut page| {
        if let Some(none) = &mut page.no_calls {
            none.unreadable = current.unreadable.clone();
        }
        page.unreadable = current.unreadable;
        page
    })
}

/// The calls a page of `ripsem callees` shows, and whether another page
/// follows it.
#[cfg(feature = "treesitter")]
#[derive(Default)]
pub struct CalleePage {
    /// The declaration the calls are in, None when the index holds none of
    /// the name asked about.
    pub declaration: Option<crate::callees::Declared>,
    /// When it holds none, the declared names that differ from it only in case.
    pub other_case: Vec<String>,
    pub hits: Vec<crate::callees::Callee>,
    pub more: bool,
    /// The tree was cut at its call limit, so calls past the last one are not listed.
    pub capped: bool,
    /// The files the update before the lookup could not read, so a call in one
    /// of them is missing from the answer.
    pub unreadable: Vec<Skipped>,
    /// The file of the declaration when it changed since it was indexed, so
    /// its lines are not the ones the index holds.
    pub stale: Vec<String>,
}

/// The calls inside the declaration `name` asks about, read the way
/// [`callers_page`] reads the index. See [`Searcher::callees_page`] for the
/// arguments.
#[cfg(feature = "treesitter")]
#[allow(clippy::too_many_arguments)]
pub fn callees_page(
    config: &Config,
    name: &str,
    walk: crate::callees::Walk,
    limit: usize,
    offset: usize,
    scope: Option<&Scope>,
    prefixes: &[String],
) -> Result<CalleePage> {
    build_first_index(config)?;
    let current = open_current(config, Arc::new(LazyEmbedder::new(config)))?;
    let ask =
        |searcher: &Searcher| searcher.callees_page(name, walk, limit, offset, scope, prefixes);
    let mut found = ask(&current.searcher);
    let stale = found.as_ref().map_or(&[][..], |page| &page.stale);
    if let Some(fresh) = current.reread(config, stale)? {
        found = ask(&fresh);
        leave_to_exit(fresh.index);
    }
    leave_to_exit(current.searcher.index);
    found.map(|mut page| {
        page.unreadable = current.unreadable;
        page
    })
}

/// Code already in the index that `similar` looks for neighbours of: a file, or
/// the 1-based lines `start` to `end` of it.
pub struct Target {
    pub path: String,
    pub lines: Option<(usize, usize)>,
}

/// The lines of the innermost declaration among `own` that holds `line`. A line
/// that only closes a declaration, such as the `}` of an impl, has no chunk of
/// its own, and is read as the declaration it closes.
fn innermost_span(index: &Index, own: &[usize], line: usize) -> Option<(usize, usize)> {
    own.iter()
        .flat_map(|&i| index.records[i].declarations.iter())
        .filter(|d| d.start_line <= line && line <= d.end_line)
        .min_by_key(|d| d.end_line - d.start_line)
        .map(|d| (d.start_line, d.end_line))
}

const IGNORED: &str =
    "an ignore file leaves it out (.gitignore, .ignore, .ripsemignore or git's exclude files)";

/// Whether `path` is a symbolic link or lies under one below `root`.
fn linked(root: &Path, path: &Path) -> bool {
    path.ancestors()
        .take_while(|at| *at != root)
        .any(|at| at.is_symlink())
}

fn ignored(root: &Path, path: &Path) -> bool {
    Config::load(root).is_ok_and(|config| walk::ignored(&config, path))
}

/// Why the walk never reaches `path`, when the path itself shows it.
fn left_out(root: &Path, path: &Path) -> Option<&'static str> {
    if linked(root, path) {
        return Some("it is a symbolic link or lies under one, and links are not followed");
    }
    ignored(root, path).then_some(IGNORED)
}

/// The error for a path the index does not hold. A link or an ignore file is
/// named as the reason, since indexing again changes neither. A file can also
/// be left out for reasons its path does not show, so otherwise the message
/// names them and the command that counts them.
fn not_indexed(root: &Path, path: &str) -> anyhow::Error {
    let file = root.join(path);
    if linked(root, &file) {
        let real_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let advice = match file.canonicalize() {
            Ok(target) => match target.strip_prefix(&real_root) {
                Ok(_) => format!("ask for {}", relative(&real_root, &target)),
                Err(_) => "it points outside the project, which is not indexed".to_string(),
            },
            Err(_) => "what it points to is not there".to_string(),
        };
        return anyhow::anyhow!(
            "{path} is not in the index: it is a symbolic link or lies under one, and links are not followed; {advice}"
        );
    }
    if ignored(root, &file) {
        return anyhow::anyhow!("{path} is not in the index: {IGNORED}");
    }
    anyhow::anyhow!(
        "{path} is not in the index; check the path, or run `ripsem index` if the file is new. A file can also be left out when it is binary, minified, blank, over max_file_kb or matched by an exclude pattern; `ripsem index --dry-run` counts the files left out for each reason"
    )
}

/// Like [`search_page`], for the places nearest to the code at `target`. The
/// stored vectors answer it, so no model is loaded unless a file changed since
/// the index was built and has to be embedded again first.
pub fn similar_page(
    config: &Config,
    target: &Target,
    limit: usize,
    offset: usize,
    scope: Option<&Scope>,
    text: Option<&Regex>,
) -> Result<Page> {
    let current = open_current(config, Arc::new(LazyEmbedder::new(config)))?;
    similar_from(config, current, target, limit, offset, scope, text)
}

/// [`similar_page`] from an index already opened and brought up to date.
#[allow(clippy::too_many_arguments)]
fn similar_from(
    config: &Config,
    current: Current,
    target: &Target,
    limit: usize,
    offset: usize,
    scope: Option<&Scope>,
    text: Option<&Regex>,
) -> Result<Page> {
    let held = &current.searcher;
    let found = match current.updated {
        true => similar_answer(config, held, target, limit, offset, scope, text),
        false => held
            .similar_page(target, limit, offset, scope, text)
            .and_then(|page| with_current_target(page, target)),
    };
    leave_to_exit(current.searcher.index);
    found.map(|mut page| {
        page.unreadable.extend(current.unreadable);
        page.unreadable.sort_unstable();
        page.unreadable.dedup();
        page
    })
}

/// [`similar_page`] for the place a declaration's name points at, which reads
/// the index once for the name and the page both, as `ripsem similar NAME`
/// asks for them together. `None` when the index declares nothing of that
/// name, which the caller answers as it answers a path the index does not
/// hold. The declarations are those [`definitions`] finds, files that changed
/// since they were indexed read again and all.
pub fn similar_to_name(
    config: &Config,
    name: &str,
    limit: usize,
    offset: usize,
    scope: Option<&Scope>,
    text: Option<&Regex>,
) -> Result<Option<Page>> {
    let current = open_current(config, Arc::new(LazyEmbedder::new(config)))?;
    let ask = |searcher: &Searcher| definitions_of(&config.root, &searcher.index, name, None, &[]);
    let mut found = ask(&current.searcher);
    let stale = match (&found, current.updated) {
        (Ok(all), true) => stale_files(
            &config.root,
            &current.searcher.index,
            all.found.iter().map(|(path, _)| path.as_str()),
        ),
        _ => Vec::new(),
    };
    let current = match current.reread(config, &stale)? {
        Some(searcher) => {
            found = ask(&searcher);
            leave_to_exit(current.searcher.index);
            Current {
                searcher,
                unreadable: current.unreadable,
                updated: current.updated,
            }
        }
        None => current,
    };
    match found.and_then(|all| symbol_target(name, &all)) {
        Ok(Some(target)) => {
            similar_from(config, current, &target, limit, offset, scope, text).map(Some)
        }
        other => {
            leave_to_exit(current.searcher.index);
            other.map(|_| None)
        }
    }
}

/// The declarations the index holds for the file `path`, in the order they
/// start. The file is read again first when it changed, and no model runs
/// unless a changed file has to be embedded.
pub fn outline(config: &Config, path: &str) -> Result<Vec<Declaration>> {
    outline_in(config, path, false, &mut Vec::new())
}

/// [`outline`] for a process that exits soon after, such as `ripsem outline`,
/// with the files the update could not read: a declaration of one of them is
/// missing from the answer, and `path` itself may be one.
pub fn outline_once(config: &Config, path: &str) -> Result<(Vec<Declaration>, Vec<Skipped>)> {
    let mut unreadable = Vec::new();
    let found = outline_in(config, path, true, &mut unreadable)?;
    Ok((found, unreadable))
}

fn outline_in(
    config: &Config,
    path: &str,
    exiting: bool,
    unreadable: &mut Vec<Skipped>,
) -> Result<Vec<Declaration>> {
    if !config.index_path().exists() {
        return Err(no_index_yet(config));
    }
    let refreshed = refresh(config, &[path.to_string()]);
    unreadable.extend(refreshed.unreadable);
    let index = match refreshed.index {
        Some(index) => index,
        None => Index::load(&config.index_path())?,
    };
    let found = match crate::markdown::is_markdown(Path::new(path)) {
        true => match index.records.iter().any(|r| same_file(&r.path, path)) {
            true => markdown_headings(&config.root, path),
            false => Err(not_indexed(&config.root, path)),
        },
        false => declarations_of(&config.root, &index, path),
    };
    if exiting {
        leave_to_exit(index);
    }
    found
}

/// The headings of a Markdown file, read from the file on disk: the index keeps
/// its sections as chunks, not as declarations, so ranking is left as it was.
fn markdown_headings(root: &Path, path: &str) -> Result<Vec<Declaration>> {
    let bytes = std::fs::read(root.join(path))?;
    Ok(crate::markdown::headings(&walk::decode_text(&bytes)))
}

/// The declarations `index` holds for the file `path`, in the order they start.
fn declarations_of(root: &Path, index: &Index, path: &str) -> Result<Vec<Declaration>> {
    let records: Vec<&Record> = index
        .records
        .iter()
        .filter(|record| same_file(&record.path, path))
        .collect();
    if records.is_empty() {
        return Err(not_indexed(root, path));
    }
    let mut found: Vec<Declaration> = records
        .iter()
        .flat_map(|record| record.declarations.iter().cloned())
        .collect();
    // A container comes before a member that starts on its line, so a longer range first, and
    // the shorter name where the ranges are the same.
    found.sort_by(|a, b| {
        (
            a.start_line,
            std::cmp::Reverse(a.end_line),
            a.symbol.name.matches("::").count(),
            &a.symbol.kind,
            &a.symbol.name,
        )
            .cmp(&(
                b.start_line,
                std::cmp::Reverse(b.end_line),
                b.symbol.name.matches("::").count(),
                &b.symbol.kind,
                &b.symbol.name,
            ))
    });
    found.dedup();
    anyhow::ensure!(cfg!(feature = "treesitter") || !found.is_empty(), NO_SYNTAX);
    Ok(found)
}

/// What a lookup of a declaration's name finds.
pub struct Definitions {
    /// Each declaration of the name with the file it is in.
    pub found: Vec<(String, Declaration)>,
    /// When there is none, the first declared names that differ from the one
    /// asked for in the case of their letters alone: `Session` for `session`.
    pub other_case: Vec<String>,
    /// The files the update before the lookup could not read, so a name
    /// declared or called only in one of them is missing from the answer.
    pub unreadable: Vec<Skipped>,
}

/// The declarations the index holds under the name `name`, which is either
/// the whole qualified name (`Session::refresh`) or its last part (`refresh`),
/// each with the file it is in. The tree is read again first, as a search
/// does, so the line ranges are the ones on disk.
pub fn definitions(config: &Config, name: &str, scope: Option<&Scope>) -> Result<Definitions> {
    definitions_in(config, name, scope, false)
}

/// How many places the refusal of a name declared more than once lists.
const PLACES_SHOWN: usize = 20;

/// The place `similar` looks from when its target is a declaration's name: the
/// span of the one declaration `symbol` finds, None when it finds none, and a
/// refusal listing the first places when there are several, or naming the
/// declarations that differ only in case when that is all there is.
pub fn symbol_target(name: &str, lookup: &Definitions) -> Result<Option<Target>> {
    match &lookup.found[..] {
        [] if !lookup.other_case.is_empty() => anyhow::bail!(
            "no declaration named {name} in the index{}",
            crate::cli::other_case_note(&lookup.other_case)
        ),
        [] => Ok(None),
        [(path, declaration)] => Ok(Some(Target {
            path: path.clone(),
            lines: Some((declaration.start_line, declaration.end_line)),
        })),
        many => {
            let mut places: Vec<String> = many
                .iter()
                .take(PLACES_SHOWN)
                .map(|(path, d)| format!("  {path}:{}  {}", d.start_line, d.symbol.label()))
                .collect();
            let more = many.len().saturating_sub(PLACES_SHOWN);
            if more > 0 {
                places.push(format!(
                    "  and {more} more; `ripsem symbol {name}` lists them"
                ));
            }
            anyhow::bail!(
                "'{name}' is declared {} times; say which with its place, as `ripsem similar path:line`:\n{}",
                many.len(),
                places.join("\n")
            )
        }
    }
}

/// [`definitions`] for a process that exits soon after, such as `ripsem symbol`.
pub fn definitions_once(config: &Config, name: &str, scope: Option<&Scope>) -> Result<Definitions> {
    definitions_in(config, name, scope, true)
}

fn definitions_in(
    config: &Config,
    name: &str,
    scope: Option<&Scope>,
    exiting: bool,
) -> Result<Definitions> {
    if !config.index_path().exists() {
        return Err(no_index_yet(config));
    }
    let refreshed = refresh(config, &[]);
    let mut index = match refreshed.index {
        Some(index) => index,
        None => Index::load(&config.index_path())?,
    };
    let mut found = definitions_of(&config.root, &index, name, scope, &[]);
    let stale = match &found {
        Ok(all) => {
            let paths = all.found.iter().map(|(path, _)| path.as_str());
            stale_files(&config.root, &index, paths)
        }
        Err(_) => Vec::new(),
    };
    if !stale.is_empty()
        && !refreshed.failed
        && let Some(fresh) = refresh(config, &stale).index
    {
        found = definitions_of(&config.root, &fresh, name, scope, &[]);
        index = fresh;
    }
    if exiting {
        leave_to_exit(index);
    }
    found.map(|mut all| {
        all.unreadable = refreshed.unreadable;
        all
    })
}

/// The declarations `index` holds under the name `name`, as [`definitions`]
/// lists them, in the files under one of `prefixes` when there are any.
fn definitions_of(
    root: &Path,
    index: &Index,
    name: &str,
    scope: Option<&Scope>,
    prefixes: &[String],
) -> Result<Definitions> {
    check_scope(root, index, scope, prefixes)?;
    let dotted = (!name.contains("::") && name.contains('.')).then(|| name.replace('.', "::"));
    let dotted = dotted.as_deref().map(without_raw_prefixes);
    // `fn Session::refresh`, as the answers of every command print it, or
    // `fn Session.refresh`.
    let labels: Vec<(&str, Cow<str>)> = [Some(name), dotted.as_deref()]
        .into_iter()
        .flatten()
        .filter_map(|name| name.split_once(' '))
        .map(|(kind, name)| (kind, without_raw_prefixes(name.trim_start())))
        .collect();
    let name = &*without_raw_prefixes(name);
    let is_named = |symbol: &Symbol| {
        let named = |symbol: &Symbol| {
            symbol.is_named(name)
                || dotted
                    .as_deref()
                    .is_some_and(|dotted| symbol.is_named(dotted))
                || labels
                    .iter()
                    .any(|(kind, name)| symbol.kind == *kind && symbol.is_named(name))
        };
        match without_raw_prefixes(&symbol.name) {
            Cow::Borrowed(_) => named(symbol),
            Cow::Owned(name) => named(&Symbol {
                kind: symbol.kind.clone(),
                name,
            }),
        }
    };
    let admitted = in_scope_each(index, scope, prefixes);
    let mut found: Vec<(String, Declaration)> = index
        .records
        .iter()
        .enumerate()
        .filter(|(i, _)| admitted.as_ref().is_none_or(|in_scope| in_scope[*i]))
        .flat_map(|(_, record)| {
            record
                .declarations
                .iter()
                .filter(|d| is_named(&d.symbol))
                .map(|d| (record.path.to_string(), d.clone()))
        })
        .collect();
    found.sort_by(|a, b| {
        (
            &a.0,
            a.1.start_line,
            a.1.end_line,
            &a.1.symbol.kind,
            &a.1.symbol.name,
        )
            .cmp(&(
                &b.0,
                b.1.start_line,
                b.1.end_line,
                &b.1.symbol.kind,
                &b.1.symbol.name,
            ))
    });
    found.dedup();
    anyhow::ensure!(cfg!(feature = "treesitter") || !found.is_empty(), NO_SYNTAX);
    let other_case = match found.is_empty() {
        true => names_in_other_case(index, name, scope, prefixes),
        false => Vec::new(),
    };
    Ok(Definitions {
        found,
        other_case,
        unreadable: Vec::new(),
    })
}

/// A name with its Rust raw identifiers written as the names they are, so
/// `r#type` and `type` are one name.
fn without_raw_prefixes(name: &str) -> Cow<'_, str> {
    if !name.contains("r#") {
        return Cow::Borrowed(name);
    }
    let parts: Vec<&str> = name
        .split("::")
        .map(|part| part.strip_prefix("r#").unwrap_or(part))
        .collect();
    Cow::Owned(parts.join("::"))
}

/// The first declared names, in alphabetical order, that are `name` but for the
/// case of their letters, each with as many parts as were asked for.
fn names_in_other_case(
    index: &Index,
    name: &str,
    scope: Option<&Scope>,
    prefixes: &[String],
) -> Vec<String> {
    const SHOWN: usize = 3;
    let asked = name.to_lowercase();
    let dotted = asked.replace('.', "::");
    let mut names = std::collections::BTreeSet::new();
    for record in index.records.iter() {
        if !in_scope(&record.path, scope, prefixes) {
            continue;
        }
        for symbol in record.declarations.iter().map(|d| &d.symbol) {
            let lower = without_raw_prefixes(&symbol.name).to_lowercase();
            let same = [&asked, &dotted].into_iter().find(|asked| {
                lower
                    .strip_suffix(asked.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.ends_with("::"))
            });
            if let Some(asked) = same {
                let parts: Vec<&str> = symbol.name.split("::").collect();
                let wanted = asked.split("::").count().min(parts.len());
                names.insert(parts[parts.len() - wanted..].join("::"));
            }
        }
    }
    names.into_iter().take(SHOWN).collect()
}

/// [`outline`] answered from `held`, while the file on disk is the text the
/// index holds for it. `None` when the file changed or the index does not hold
/// it, and [`outline`] has to read it again.
pub fn held_outline(held: &Searcher, path: &str) -> Option<Result<Vec<Declaration>>> {
    if !held.holds_current(path) {
        return None;
    }
    Some(match crate::markdown::is_markdown(Path::new(path)) {
        // A Markdown file's headings are read from the file, since the index
        // keeps its sections as chunks and not as declarations; the index is
        // what says that the file is one it holds.
        true => markdown_headings(&held.root, path),
        false => declarations_of(&held.root, &held.index, path),
    })
}

/// The index `held` has, when the index file on disk is the one it read:
/// what the searcher holds is then what the file holds, and decoding the file
/// again costs as much as a search. `None` when the file has changed since,
/// which a reader of what is on disk has to read for itself.
pub fn held_index(held: &Searcher) -> Option<&Index> {
    held.holds_the_index_file().then_some(&held.index)
}

/// [`definitions`] answered from `held`, while the tree on disk is the one the
/// index holds. `None` when the tree changed, and [`definitions`] has to read it
/// again.
pub fn held_definitions(
    config: &Config,
    held: &Searcher,
    name: &str,
    scope: Option<&Scope>,
) -> Option<Result<Definitions>> {
    held.tree_matches(config)
        .then(|| definitions_of(&config.root, &held.index, name, scope, &[]))
}

const NO_SYNTAX: &str = "this build has no syntax support, so it knows no declarations to list; build with the treesitter feature";

/// What a run says when the index on disk could not be read and was built
/// again from the files.
pub fn rebuilt_line(reason: &str) -> String {
    format!(
        "rebuilt the index, which could not be read: {}",
        crate::index::without_force_hint(reason)
    )
}

/// What [`refresh`] ended with.
struct Refreshed {
    index: Option<Index>,
    unreadable: Vec<Skipped>,
    /// The index could not be brought up to date. Trying again for the same
    /// question would fail, and warn, the same way.
    failed: bool,
}

/// Brings the index up to date with the tree while the model loads, so an
/// edit made since the last `ripsem index` is found where it is now. When
/// nothing changed this only walks the tree and reads the files whose size or
/// time moved. An index that cannot be saved, as in a read-only checkout, still
/// answers this search, and that is only worth a warning when files had to be
/// embedded for it; any other failure leaves the search to the index as it is
/// on disk. The index it ended with is handed back when it has one. The files in
/// `rehash` are read whatever their stat.
fn refresh(config: &Config, rehash: &[String]) -> Refreshed {
    match update_index(config, false, rehash, Pace::default()) {
        Ok((stats, index, saved)) => {
            if let Err(e) = saved
                && (stats.embedded > 0 || stats.rebuilt.is_some())
            {
                eprintln!(
                    "warning: could not save the updated index, so each search updates it again: {e:#}"
                );
            } else if let Some(reason) = &stats.rebuilt {
                eprintln!("warning: {}", rebuilt_line(reason));
            } else if stats.embedded > 0 {
                eprintln!(
                    "updated the index: {} changed",
                    crate::cli::plural(stats.embedded, "file")
                );
            }
            Refreshed {
                index,
                unreadable: stats.unreadable,
                failed: false,
            }
        }
        Err(e) => {
            eprintln!(
                "warning: could not update the index, so changes since it was built may be missing: {e:#}"
            );
            Refreshed {
                index: None,
                unreadable: Vec::new(),
                failed: true,
            }
        }
    }
}

/// There is no index file. A server keeps the index current in a thread of
/// its own, so when that failed, its reason is why there is none and nothing
/// else would reach whoever asked.
fn no_index_yet(config: &Config) -> anyhow::Error {
    let advice = "no index yet; run `ripsem index` in this directory first";
    match crate::watch::last_failure(&config.root) {
        Some(why) => anyhow::anyhow!("{advice}. Building it here failed: {why}"),
        None => anyhow::anyhow!("{advice}"),
    }
}

/// Display `path` relative to `root` with forward slashes, matching the
/// repo-relative paths the index and search output use.
pub(crate) fn relative(root: &Path, path: &Path) -> String {
    let text = below(root, path).unwrap_or(path).to_string_lossy();
    match cfg!(windows) {
        true => text.replace('\\', "/"),
        false => text.into_owned(),
    }
}

/// [`Path::strip_prefix`], answered from the text of the two paths when it can
/// be: a walk asks this for every file, and comparing components costs far more
/// than matching bytes. The text is trusted only when the remainder has no empty
/// or `.` part, since those are the only spellings the components normalise
/// away. Everything else goes to `strip_prefix`.
fn below<'a>(root: &Path, path: &'a Path) -> Option<&'a Path> {
    text_below(root, path).or_else(|| path.strip_prefix(root).ok())
}

fn text_below<'a>(root: &Path, path: &'a Path) -> Option<&'a Path> {
    let sep = std::path::MAIN_SEPARATOR;
    let (root_text, path_text) = (root.to_str()?, path.to_str()?);
    if root_text.is_empty() || root_text.ends_with(sep) {
        return None;
    }
    let rest = path_text.strip_prefix(root_text)?.strip_prefix(sep)?;
    rest.split(sep)
        .all(|part| !part.is_empty() && part != ".")
        .then(|| Path::new(rest))
}

/// Strips the indentation every line shares, so a method deep inside a class
/// reads from the margin and the snippet spends no bytes on it.
fn dedent(text: &str) -> String {
    let indent = |line: &str| line.len() - line.trim_start_matches([' ', '\t']).len();
    let common = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(indent)
        .min()
        .unwrap_or(0);
    text.lines()
        .map(|line| line.get(common.min(indent(line))..).unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The words of a query a line of code is looked for by, lowercased. Short
/// ones such as `a` or `of` would be found on almost any line.
pub(crate) fn query_words(query: &str) -> Vec<String> {
    // A pasted log can hold a hundred thousand words, and each is looked for on
    // every line shown; the ranking reads no more than its first 64 either.
    let mut seen = std::collections::HashSet::new();
    let mut words: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .map(str::to_lowercase)
        .filter(|w| seen.insert(w.clone()))
        .take(crate::lexical::MAX_QUERY_TERMS)
        .collect();
    words.sort();
    words
}

/// The line naming most of `words`, the first of them on a tie, or `None`
/// when no line names any.
pub(crate) fn best_line(lines: &[&str], words: &[String]) -> Option<usize> {
    let mut best = None;
    let mut most = 0;
    for (i, line) in lines.iter().enumerate() {
        let line = line.to_lowercase();
        let n = words.iter().filter(|w| line.contains(w.as_str())).count();
        if n > most {
            best = Some(i);
            most = n;
        }
    }
    best
}

/// About `max` bytes of `text` around the place its window holds most of
/// `words`, the first on a tie, cut on character boundaries and marked with
/// an ellipsis where text was left out. `None` when no word is in it.
fn around(text: &str, words: &[String], max: usize) -> Option<String> {
    let (lower, starts) = lowered(text);
    let back = max / 4;
    let window = |at: usize| {
        let mut from = at.saturating_sub(back);
        while !text.is_char_boundary(from) {
            from += 1;
        }
        let mut to = (from + max).min(text.len());
        while !text.is_char_boundary(to) {
            to -= 1;
        }
        // A query word holds no whitespace, so the first whitespace on either
        // side of the match lies outside the word.
        if at < to
            && to < text.len()
            && let Some(w) = text[at..to].rfind(char::is_whitespace).filter(|&w| w > 0)
        {
            to = at + w;
        }
        if let Some(w) = text[from..at].find(char::is_whitespace) {
            let sep = text[from + w..].chars().next().map_or(1, char::len_utf8);
            from += w + sep;
        }
        (from, to)
    };
    let (from, to) = words
        .iter()
        .filter_map(|w| lower.find(w.as_str()))
        .map(|at| window(starts[at]))
        .max_by_key(|&(from, to)| {
            let (inside, _) = lowered(&text[from..to]);
            let named = words.iter().filter(|w| inside.contains(w.as_str()));
            (named.count(), std::cmp::Reverse(from))
        })?;
    let head = if from > 0 { "…" } else { "" };
    let tail = if to < text.len() { "…" } else { "" };
    Some(format!("{head}{}{tail}", &text[from..to]))
}

/// The text lowercased the way `query_words` lowercases the query, and for
/// each byte of that lowercase text the byte of `text` its character starts
/// at. Lowercasing can change the length of a character, so a position in the
/// lowercase text is not a position in `text`.
fn lowered(text: &str) -> (String, Vec<usize>) {
    let lower = text.to_lowercase();
    let mut starts = Vec::with_capacity(lower.len());
    for (at, c) in text.char_indices() {
        for l in c.to_lowercase() {
            starts.extend(std::iter::repeat_n(at, l.len_utf8()));
        }
    }
    debug_assert_eq!(starts.len(), lower.len());
    (lower, starts)
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// `s` cut for display to at most `max` bytes: at the last whitespace before the
/// limit, or on the limit's character boundary when there is none, and marked.
fn cut_for_display(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    let kept = match s[..end].rfind(char::is_whitespace) {
        Some(at) if at > 0 => &s[..at],
        _ => &s[..end],
    };
    format!("{}…", kept.trim_end())
}

/// A stored snippet the index cut mid-word, which ends in the mark `truncate`
/// put there, shown up to its last whitespace. Other snippets are unchanged.
fn end_at_word(snippet: &str) -> String {
    match snippet.strip_suffix('…') {
        Some(body) => match body.rfind(char::is_whitespace) {
            Some(at) if at > 0 => format!("{}…", body[..at].trim_end()),
            _ => snippet.to_string(),
        },
        None => snippet.to_string(),
    }
}

fn progress(len: u64) -> ProgressBar {
    let pb = ProgressBar::new(len);
    if let Ok(style) = ProgressStyle::with_template("{spinner} {pos}/{len} files") {
        pb.set_style(style);
    }
    pb
}

fn embedding_style() -> ProgressStyle {
    ProgressStyle::with_template("{spinner} {bar:30} {msg}, {eta} left")
        .unwrap_or_else(|_| ProgressStyle::default_bar())
}

/// The models read at most 512 tokens, a few bytes each, of a longer text.
fn model_bytes(text: &str) -> usize {
    text.len().min(2048)
}

const REPORT_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Backend;
    use crate::embed::Embedder;

    fn hash_config() -> Config {
        Config {
            backend: Backend::Hash,
            ..Default::default()
        }
    }

    #[test]
    fn a_vector_is_made_from_the_path_the_label_and_the_code_but_nothing_else_is() {
        let dir = crate::testutil::TempDir::new();
        let code = "fn refresh(token: &str) -> bool {\n    token.len() > 3\n}\n";
        dir.write("src/auth/session.rs", code);
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();
        let index = Index::load(&config.index_path()).unwrap();
        assert_eq!(index.records.len(), 1);
        let record = &index.records[0];

        let hasher = crate::embed::hashing::HashEmbedder::new(config.dims());
        let embed = |text: &str| {
            let vector = hasher.embed_documents(&[text.to_string()]).unwrap();
            crate::quant::dequantize(&crate::quant::quantize(&vector[0]))
        };
        let stored = crate::quant::dequantize(&record.vector);
        // Without the treesitter feature a chunk names no declaration.
        let header = if cfg!(feature = "treesitter") {
            "src/auth/session.rs: fn refresh"
        } else {
            "src/auth/session.rs"
        };
        assert_eq!(stored, embed(&format!("{header}\n{code}")));
        assert_ne!(stored, embed(code));
        assert_eq!(record.snippet.to_string(), code.trim_end());
        assert!(!record.snippet.to_string().contains("session.rs"));
        // The terms are those of the code, its path and its name: the label
        // adds none of its own.
        let terms = crate::lexical::query_terms("refresh token session auth fn");
        let name = cfg!(feature = "treesitter").then_some("refresh");
        let plain = crate::lexical::TermVector::new(code, "src/auth/session.rs", name);
        assert_eq!(record.terms.length(), plain.length());
        assert_eq!(record.terms.presence(&terms), plain.presence(&terms));
    }

    #[test]
    fn a_moved_file_is_embedded_again_because_its_path_is_in_the_vector() {
        let dir = crate::testutil::TempDir::new();
        let code = "fn refresh(token: &str) -> bool {\n    token.len() > 3\n}\n";
        dir.write("a.rs", code);
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();
        std::fs::remove_file(dir.path().join("a.rs")).unwrap();
        dir.write("b.rs", code);
        let stats = index_repo(&config, false).unwrap();
        assert_eq!(stats.vectors, 1);
    }

    #[test]
    fn a_snippet_keeps_only_the_indentation_its_lines_do_not_share() {
        let method = "    def load(self):\n\n        return self.path\n";
        assert_eq!(dedent(method), "def load(self):\n\n    return self.path");
        assert_eq!(dedent("\tif x:\n\t\ty()"), "if x:\n\ty()");
        assert_eq!(dedent("a\n  b"), "a\n  b");
    }

    #[test]
    fn a_warmed_embedder_is_the_one_later_callers_get() {
        let embedder = Arc::new(LazyEmbedder::new(&hash_config()));
        embedder.warm();
        let first = embedder.get().unwrap().embed_query("anything").unwrap();
        let second = embedder.get().unwrap().embed_query("anything").unwrap();
        assert_eq!(first, second);
    }

    #[cfg(not(feature = "fastembed"))]
    #[test]
    fn a_failed_build_is_tried_again_on_the_next_call() {
        let embedder = LazyEmbedder::new(&Config {
            backend: Backend::Fastembed,
            ..Default::default()
        });
        assert!(embedder.get().is_err());
        assert!(embedder.get().is_err());
    }

    #[test]
    fn long_texts_are_embedded_a_few_at_a_time() {
        let mut texts: Vec<String> = (0..40).map(|_| "x".repeat(100)).collect();
        texts.extend((0..10).map(|_| "y".repeat(2000)));
        texts.push("z".repeat(10_000));
        let order: Vec<usize> = (0..texts.len()).collect();
        let sizes: Vec<usize> = embed_groups(&order, &texts)
            .iter()
            .map(|g| g.len())
            .collect();
        // 32 short ones, then the other 8, since a long one would pad all nine
        // to 2000 bytes. The long ones go four at a time, the longest alone.
        assert_eq!(sizes, [32, 8, 4, 4, 2, 1]);
        assert_eq!(sizes.iter().sum::<usize>(), texts.len());
        assert!(embed_groups(&[], &texts).is_empty());
    }

    #[test]
    fn a_record_naming_a_file_outside_the_root_reads_nothing() {
        let dir = crate::testutil::TempDir::new();
        dir.write("project/inside.txt", "one\ntwo\n");
        dir.write("secret.txt", "classified\n");
        let config = Config {
            root: dir.path().join("project"),
            ..hash_config()
        };
        let record = |path: &str, bytes: &[u8]| Record {
            path: path.into(),
            start_line: 1,
            end_line: 1,
            snippet: String::new().into(),
            file_hash: fingerprint::content_hash(bytes),
            stat: FileStat::UNKNOWN,
            text_hash: 0,
            vector: crate::quant::quantize(&[]),
            terms: Default::default(),
            symbol: None,
            declarations: Default::default(),
        };
        let searcher = Searcher {
            index: Index::new(0, Backend::Hash, config.model.clone()),
            root: config.root.clone(),
            embedder: Arc::new(LazyEmbedder::new(&config)),
            index_path: config.index_path(),
            index_mtime: None,
            read_mtime: None,
            model: config.model.clone(),
            #[cfg(feature = "hnsw")]
            ann_map: OnceLock::new(),
            reads: Default::default(),
        };
        let inside = record("inside.txt", b"one\ntwo\n");
        assert_eq!(searcher.lines(&inside, 2, 2, 100).as_deref(), Some("two"));
        assert_eq!(searcher.lines(&inside, 0, 2, 100), None);
        assert_eq!(searcher.lines(&inside, 2, 1, 100), None);
        // The hash matches, as it would if the index were written to match.
        let outside = record("../secret.txt", b"classified\n");
        assert_eq!(searcher.lines(&outside, 1, 1, 100), None);
        let absolute = dir.path().join("secret.txt").to_string_lossy().into_owned();
        assert_eq!(
            searcher.lines(&record(&absolute, b"classified\n"), 1, 1, 100),
            None
        );
    }

    #[test]
    fn a_piece_naming_a_file_outside_the_root_reads_nothing() {
        let dir = crate::testutil::TempDir::new();
        dir.write("project/inside.txt", "x\n");
        let long = format!("needle {}", "a ".repeat(chunk::MAX_CHUNK_BYTES));
        let secret = format!("{long}\n");
        dir.write("secret.txt", &secret);
        let config = Config {
            root: dir.path().join("project"),
            ..hash_config()
        };
        let record = Record {
            path: "../secret.txt".into(),
            start_line: 1,
            end_line: 1,
            snippet: "fn a() {…".into(),
            file_hash: fingerprint::content_hash(secret.as_bytes()),
            stat: FileStat::UNKNOWN,
            text_hash: 0,
            vector: crate::quant::quantize(&[]),
            terms: Default::default(),
            symbol: None,
            declarations: Default::default(),
        };
        let searcher = Searcher {
            index: Index {
                records: vec![record],
                ..Index::new(0, Backend::Hash, config.model.clone())
            },
            root: config.root.clone(),
            embedder: Arc::new(LazyEmbedder::new(&config)),
            index_path: config.index_path(),
            index_mtime: None,
            read_mtime: None,
            model: config.model.clone(),
            #[cfg(feature = "hnsw")]
            ann_map: OnceLock::new(),
            reads: Default::default(),
        };
        let hit = SearchHit {
            path: "../secret.txt".into(),
            start_line: 1,
            end_line: 1,
            score: 1.0,
            snippet: String::new(),
            symbol: None,
        };
        let words = ["needle".to_string()];
        assert_eq!(searcher.piece(0, &hit, &words), None);
    }

    #[test]
    fn query_words_of_a_pasted_log_keep_the_words_it_opens_with() {
        let log: String = (0..100_000).map(|i| format!("word{i} ")).collect();
        let words = query_words(&log);
        assert_eq!(words.len(), crate::lexical::MAX_QUERY_TERMS);
        assert!(words.contains(&"word0".to_string()));
        assert!(!words.contains(&"word99999".to_string()));
    }

    #[test]
    fn query_words_drop_short_and_repeated_words() {
        assert_eq!(
            query_words("where is the Index, the index of a repo?"),
            vec!["index", "repo", "the", "where"]
        );
    }

    #[test]
    fn a_lower_hit_shows_the_code_its_query_words_are_on() {
        let dir = crate::testutil::TempDir::new();
        let mut text = String::from("/// Draws the bar.\nfn draw() {\n");
        for i in 0..30 {
            text.push_str(&format!("    let step_{i} = {i};\n"));
        }
        text.push_str("    render_progress(total);\n}\n");
        dir.write("draw.rs", &text);
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        let record = Record {
            path: "draw.rs".into(),
            start_line: 1,
            end_line: 34,
            snippet: truncate(&text, SNIPPET_BYTES).into(),
            file_hash: fingerprint::content_hash(text.as_bytes()),
            stat: FileStat::UNKNOWN,
            text_hash: 0,
            vector: crate::quant::quantize(&[]),
            terms: Default::default(),
            symbol: None,
            declarations: Default::default(),
        };
        let searcher = Searcher {
            index: Index::new(0, Backend::Hash, config.model.clone()),
            root: config.root.clone(),
            embedder: Arc::new(LazyEmbedder::new(&config)),
            index_path: config.index_path(),
            index_mtime: None,
            read_mtime: None,
            model: config.model.clone(),
            #[cfg(feature = "hnsw")]
            ann_map: OnceLock::new(),
            reads: Default::default(),
        };
        let hit = SearchHit {
            path: record.path.to_string(),
            start_line: 1,
            end_line: 34,
            score: 0.5,
            snippet: record.snippet.to_string(),
            symbol: None,
        };
        let shown = searcher
            .near(&record, &hit, &query_words("render progress"))
            .unwrap();
        assert_eq!(
            shown,
            "…\n    let step_29 = 29;\n    render_progress(total);\n}"
        );
        assert_eq!(searcher.near(&record, &hit, &query_words("draws")), None);
        assert_eq!(searcher.near(&record, &hit, &query_words("nowhere")), None);
        assert_eq!(searcher.near(&record, &hit, &[]), None);
    }

    /// A file is cut into lines once for the whole query, so a hit must still
    /// see its own lines and not those of the hit before it, and a `\r\n` ends
    /// a line without being shown.
    #[test]
    fn hits_in_one_file_each_show_the_lines_they_name() {
        let dir = crate::testutil::TempDir::new();
        let text = "fn one() {\r\n    alpha();\r\n}\r\nfn two() {\r\n    beta();\r\n}";
        dir.write("pair.rs", text);
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        let record = Record {
            path: "pair.rs".into(),
            start_line: 1,
            end_line: 6,
            snippet: text.into(),
            file_hash: fingerprint::content_hash(text.as_bytes()),
            stat: FileStat::UNKNOWN,
            text_hash: 0,
            vector: crate::quant::quantize(&[]),
            terms: Default::default(),
            symbol: None,
            declarations: Default::default(),
        };
        let searcher = Searcher {
            index: Index::new(0, Backend::Hash, config.model.clone()),
            root: config.root.clone(),
            embedder: Arc::new(LazyEmbedder::new(&config)),
            index_path: config.index_path(),
            index_mtime: None,
            read_mtime: None,
            model: config.model.clone(),
            #[cfg(feature = "hnsw")]
            ann_map: OnceLock::new(),
            reads: Default::default(),
        };
        let shown = |from, to| searcher.lines(&record, from, to, usize::MAX).unwrap();
        assert_eq!(shown(1, 3), "fn one() {\n    alpha();\n}");
        assert_eq!(shown(4, 6), "fn two() {\n    beta();\n}");
        assert_eq!(shown(6, 6), "}");
        assert_eq!(shown(1, 1), "fn one() {");
    }

    /// Line numbers come from the index, which counted the lines as
    /// `str::lines` does, so the text of a line must be cut the same way.
    #[test]
    fn a_file_holds_the_lines_str_lines_gives() {
        for text in [
            "",
            "a",
            "a\n",
            "a\r\nb",
            "a\r\nb\r\n",
            "\r\n",
            "a\n\nb\n",
            "a\r\n\r\nb",
            "a\rb",
        ] {
            let file = FileText::new(text.as_bytes());
            let decoded = walk::decode_text(text.as_bytes());
            let want: Vec<&str> = decoded.lines().collect();
            assert_eq!(file.count(), want.len(), "{text:?}");
            assert_eq!(
                file.between(1, want.len()).collect::<Vec<&str>>(),
                want,
                "{text:?}"
            );
            assert_eq!(file.line(1), want.first().copied(), "{text:?}");
            assert_eq!(file.line(want.len() + 1), None, "{text:?}");
        }
    }

    #[test]
    fn around_finds_an_uppercase_non_ascii_word_and_centres_on_it() {
        let text = format!("{}CAFÉ au lait", "word ".repeat(60));
        let shown = around(&text, &query_words("café"), 80).unwrap();
        assert!(shown.starts_with('…'));
        assert!(shown.contains("CAFÉ au lait"));
        assert_eq!(around("ΟΔΟΣ", &query_words("οδος"), 80).unwrap(), "ΟΔΟΣ");
    }

    #[test]
    fn a_display_cut_lands_on_the_last_word_before_the_limit() {
        assert_eq!(cut_for_display("alpha beta gamma delta", 12), "alpha beta…");
        assert_eq!(cut_for_display("fn a() {}\nfn b() {}", 12), "fn a() {}…");
        assert_eq!(cut_for_display("short", 12), "short");
    }

    #[test]
    fn a_display_cut_without_a_space_stops_on_a_character_boundary() {
        assert_eq!(cut_for_display("abcdef", 3), "abc…");
        assert_eq!(cut_for_display("ééééé", 3), "é…");
    }

    #[test]
    fn a_snippet_the_index_cut_mid_word_is_shown_up_to_the_last_word() {
        assert_eq!(
            end_at_word("fn refresh(&mut self) { self.tok…"),
            "fn refresh(&mut self) {…"
        );
        assert_eq!(end_at_word("no cut here"), "no cut here");
    }

    #[test]
    fn a_window_around_a_word_begins_and_ends_on_whole_words() {
        let text = "alpha beta gamma verify password delta epsilon zeta eta theta";
        let shown = around(text, &query_words("password"), 30).unwrap();
        assert!(shown.contains("password"), "{shown}");
        let body = shown.trim_start_matches('…').trim_end_matches('…');
        let at = text.find(body).unwrap();
        assert!(at == 0 || text[..at].ends_with(' '), "{shown}");
        let end = at + body.len();
        assert!(end == text.len() || text[end..].starts_with(' '), "{shown}");
    }

    #[test]
    fn the_index_kept_after_a_refresh_is_the_one_on_disk() {
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "fn alpha() {}\n");
        dir.write("b.rs", "fn beta() {}\n");
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        let on_disk = || {
            Index::load(&config.index_path())
                .unwrap()
                .encode_body()
                .unwrap()
        };

        let (_, built) = index_and_keep(&config, false, &[], Pace::default()).unwrap();
        assert_eq!(built.unwrap().encode_body().unwrap(), on_disk());

        let (stats, kept) = index_and_keep(&config, false, &[], Pace::default()).unwrap();
        assert_eq!(stats.embedded, 0);
        assert_eq!(kept.unwrap().encode_body().unwrap(), on_disk());

        dir.write("b.rs", "fn beta() { gamma() }\n");
        let (stats, updated) = index_and_keep(&config, false, &[], Pace::default()).unwrap();
        assert_eq!(stats.embedded, 1);
        assert_eq!(updated.unwrap().encode_body().unwrap(), on_disk());
    }

    /// Each place a pattern is tried on costs a read of its file, so a pattern
    /// that nothing matches is given up at the depth `TEXT_DEPTH` says, and
    /// not after every file of the repository has been read.
    #[test]
    fn a_pattern_nothing_matches_is_not_tried_on_the_whole_index() {
        let dir = crate::testutil::TempDir::new();
        for i in 0..TEXT_DEPTH * 2 {
            dir.write(&format!("f{i}.rs"), &format!("fn step{i}() {{}}\n"));
        }
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();
        let searcher = open(&config).unwrap();
        let asked = std::cell::RefCell::new(Vec::new());
        let absent = Regex::new("no such text").unwrap();
        let page = searcher.page_of(5, 0, Some(&absent), &[], &[], |k| {
            asked.borrow_mut().push(k);
            (0..k.min(searcher.index.records.len()))
                .map(|record_idx| crate::index::Hit {
                    record_idx,
                    score: 1.0,
                })
                .collect()
        });
        assert!(page.hits.is_empty());
        assert_eq!(asked.into_inner(), [TEXT_DEPTH + SPARE_HITS]);
    }

    /// A file written between the walk that hashed it and the read that cuts
    /// it: the records hold the text that was cut, so they have to hold the
    /// hash of that text, and a stat that sends the next run back to the file.
    #[test]
    fn a_file_cut_from_other_bytes_than_the_walk_hashed_is_stored_under_the_bytes_that_were_cut() {
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "fn alpha() {}\n");
        dir.write("blank.rs", "\n\n");
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        let walked = |name: &str| {
            let path = dir.path().join(name);
            let stat = FileStat::of(&std::fs::metadata(&path).unwrap());
            let hash = fingerprint::content_hash(&std::fs::read(&path).unwrap());
            (path, hash, stat)
        };

        let (path, hash, stat) = walked("a.rs");
        let elsewhere = fingerprint::content_hash(b"fn alpha() { something_else() }\n");
        let known = HashMap::new();
        let moved = prepare_file(&config, &path, "a.rs".into(), elsewhere, stat, &known);
        let Prepared::Cut(chunks) = moved else {
            panic!("a.rs holds a declaration, so it is cut");
        };
        assert_eq!(chunks[0].0.file_hash, hash, "the hash of what was cut");
        assert_eq!(chunks[0].0.stat, FileStat::UNKNOWN, "read again next run");

        let still = prepare_file(&config, &path, "a.rs".into(), hash, stat, &known);
        let Prepared::Cut(chunks) = still else {
            panic!("a.rs holds a declaration, so it is cut");
        };
        assert_eq!((chunks[0].0.file_hash, chunks[0].0.stat), (hash, stat));

        let (path, hash, stat) = walked("blank.rs");
        let moved = prepare_file(&config, &path, "blank.rs".into(), elsewhere, stat, &known);
        let Prepared::Empty(_, stored, kept) = moved else {
            panic!("a blank file is cut into nothing");
        };
        assert_eq!((stored, kept), (hash, FileStat::UNKNOWN));
    }

    /// A release that cuts files differently reads every file again. Stopping
    /// that run has to leave the records of the files it never reached where
    /// the next run can take their vectors up, not an index that looks
    /// complete and sends the next run to the model for everything.
    #[test]
    fn a_stopped_recut_keeps_the_records_of_the_files_it_did_not_reach() {
        let dir = crate::testutil::TempDir::new();
        for i in 0..10 {
            dir.write(
                &format!("f{i}.rs"),
                &format!("fn item_{i}() {{ gravel_{i}() }}\n"),
            );
        }
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();
        let before = chunk_keys(&config);

        let after = Config {
            max_chunk_lines: config.max_chunk_lines + 10,
            ..config.clone()
        };
        let halted = Pace {
            every: std::time::Duration::ZERO,
            halt_after: Some(4),
        };
        assert!(index_and_keep(&after, false, &[], halted).is_err());
        assert_eq!(chunk_keys(&after), before, "every file still answers");

        let (stats, _) = index_and_keep(&after, false, &[], Pace::default()).unwrap();
        assert_eq!(stats.embedded, 10, "every file is cut again");
        assert_eq!(stats.vectors, 0, "and none of it goes to the model again");
        assert_eq!(chunk_keys(&after), before);
    }

    fn chunk_keys(config: &Config) -> Vec<(String, usize, usize, u64, u64)> {
        let index = Index::load(&config.index_path()).unwrap();
        let mut keys: Vec<_> = index
            .records
            .iter()
            .map(|r| {
                (
                    r.path.to_string(),
                    r.start_line,
                    r.end_line,
                    r.file_hash,
                    r.text_hash,
                )
            })
            .collect();
        keys.sort();
        keys
    }

    #[test]
    fn a_build_stopped_part_way_keeps_the_files_it_finished() {
        let dir = crate::testutil::TempDir::new();
        for i in 0..10 {
            dir.write(
                &format!("f{i}.rs"),
                &format!("fn item_{i}() {{ gravel_{i}() }}\n"),
            );
        }
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        let halted = Pace {
            every: std::time::Duration::ZERO,
            halt_after: Some(4),
        };
        assert!(index_and_keep(&config, false, &[], halted).is_err());
        let kept = Index::load(&config.index_path()).unwrap();
        let paths: std::collections::HashSet<&str> =
            kept.records.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths.len(), 4);

        let (stats, _) = index_and_keep(&config, false, &[], Pace::default()).unwrap();
        assert_eq!((stats.reused, stats.embedded), (4, 6));
        let resumed = chunk_keys(&config);
        index_repo(&config, true).unwrap();
        assert_eq!(resumed, chunk_keys(&config));
    }

    #[test]
    fn a_build_stopped_after_an_edit_keeps_the_old_records_of_the_files_it_did_not_reach() {
        let dir = crate::testutil::TempDir::new();
        for name in ["a", "b", "c", "d"] {
            dir.write(&format!("{name}.rs"), &format!("fn {name}_item() {{}}\n"));
        }
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();
        let before = chunk_keys(&config);
        dir.write("d.rs", "fn quartz_item() { quartz() }\n");

        let halted = Pace {
            every: std::time::Duration::ZERO,
            halt_after: Some(1),
        };
        assert!(index_and_keep(&config, false, &[], halted).is_err());
        let kept = chunk_keys(&config);
        let old_d: Vec<_> = before.iter().filter(|key| key.0 == "d.rs").collect();
        assert!(!old_d.is_empty());
        for key in old_d {
            assert!(kept.contains(key));
        }
        let paths: std::collections::HashSet<&str> =
            kept.iter().map(|key| key.0.as_str()).collect();
        assert_eq!(paths.len(), 4);

        index_repo(&config, false).unwrap();
        let resumed = chunk_keys(&config);
        index_repo(&config, true).unwrap();
        assert_eq!(resumed, chunk_keys(&config));
    }

    #[test]
    fn an_index_that_cannot_be_read_is_reported_as_rebuilt() {
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "fn alpha() {}\n");
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();
        std::fs::write(config.index_path(), b"not an index").unwrap();

        let (stats, _) = index_and_keep(&config, false, &[], Pace::default()).unwrap();
        let reason = stats
            .rebuilt
            .clone()
            .expect("the unreadable index is named");
        assert!(reason.contains("corrupt"));
        let line = rebuilt_line(&reason);
        assert!(line.contains("no ripsem header"));
        assert!(!line.contains("--force"));
        assert_eq!(stats.embedded, 1);
        assert!(Index::load(&config.index_path()).is_ok());

        let (stats, _) = index_and_keep(&config, false, &[], Pace::default()).unwrap();
        assert_eq!(stats.rebuilt, None);
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_held_index_answers_outline_and_symbol_without_reading_the_index_file() {
        let dir = crate::testutil::TempDir::new();
        dir.write("auth.rs", "fn refresh() {}\n");
        crate::testutil::stamp_mtime(&dir.path().join("auth.rs"));
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();
        let held = open(&config).unwrap();
        std::fs::write(config.index_path(), b"not an index").unwrap();

        let declarations = held_outline(&held, "auth.rs").unwrap().unwrap();
        assert_eq!(declarations[0].symbol.name, "refresh");
        let found = held_definitions(&config, &held, "refresh", None)
            .unwrap()
            .unwrap()
            .found;
        assert_eq!(found[0].0, "auth.rs");
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_held_index_reads_an_edited_file_and_a_new_one_again() {
        let dir = crate::testutil::TempDir::new();
        dir.write("auth.rs", "fn refresh() {}\n");
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();
        let held = open(&config).unwrap();

        dir.write("auth.rs", "fn renew() {}\n");
        dir.write("new.rs", "fn added() {}\n");
        crate::testutil::stamp_mtime(&dir.path().join("auth.rs"));
        crate::testutil::stamp_mtime(&dir.path().join("new.rs"));
        assert!(held_outline(&held, "auth.rs").is_none());
        let declarations = outline(&config, "auth.rs").unwrap();
        assert_eq!(declarations[0].symbol.name, "renew");
        assert!(held_definitions(&config, &held, "added", None).is_none());
        let found = definitions(&config, "added", None).unwrap().found;
        assert_eq!(found[0].0, "new.rs");
        assert!(
            definitions(&config, "refresh", None)
                .unwrap()
                .found
                .is_empty()
        );

        let held = open(&config).unwrap();
        std::fs::remove_file(dir.path().join("new.rs")).unwrap();
        assert!(held_definitions(&config, &held, "added", None).is_none());
        assert!(held_outline(&held, "new.rs").is_none());
        assert!(outline(&config, "new.rs").is_err());
        assert!(
            definitions(&config, "added", None)
                .unwrap()
                .found
                .is_empty()
        );
    }

    /// `similar NAME` looks the name up in the index it then reads the page
    /// from. A file rewritten to the same size at the same time is a change
    /// the walk cannot see, so the name is looked up again in the files that
    /// no longer hash to what the index holds, as `symbol` does.
    #[cfg(feature = "treesitter")]
    #[test]
    fn similar_to_a_name_looks_again_in_a_file_rewritten_without_a_trace() {
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "fn alpha() { verify password }\n");
        dir.write("b.rs", "fn beta() { verify password }\n");
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        for file in ["a.rs", "b.rs"] {
            crate::testutil::stamp_mtime(&dir.path().join(file));
        }
        index_repo(&config, false).unwrap();

        // The same length and the same time, so the walk sees no change.
        dir.write("a.rs", "fn gamma() { verify password }\n");
        crate::testutil::stamp_mtime(&dir.path().join("a.rs"));
        let page = |name: &str| similar_to_name(&config, name, 5, 0, None, None);
        assert!(page("alpha").unwrap().is_none(), "alpha is gone");
        let found = page("gamma").unwrap().expect("gamma is declared");
        assert_eq!(found.hits.len(), 1);
        assert_eq!(found.hits[0].path, "b.rs");
    }

    #[cfg(feature = "hnsw")]
    fn many_files(dir: &crate::testutil::TempDir, count: usize) {
        for i in 0..count {
            dir.write(
                &format!("f{i:02}.rs"),
                &format!("fn item_{i}() {{ gravel }}\n"),
            );
        }
    }

    #[cfg(feature = "hnsw")]
    fn shape(hits: &[SearchHit]) -> Vec<(String, usize, usize, u32)> {
        hits.iter()
            .map(|h| (h.path.clone(), h.start_line, h.end_line, h.score.to_bits()))
            .collect()
    }

    #[cfg(feature = "hnsw")]
    fn exhaustive(config: &Config) -> Searcher {
        let mut index = Index::load(&config.index_path()).unwrap();
        index.ann = None;
        searcher_over(config, index, Arc::new(LazyEmbedder::new(config)), None).unwrap()
    }

    #[cfg(feature = "hnsw")]
    #[test]
    fn a_query_the_words_answer_does_not_load_the_graph() {
        let dir = crate::testutil::TempDir::new();
        many_files(&dir, 90);
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();

        let searcher = open(&config).unwrap();
        assert!(searcher.index.ann.is_some());
        assert_eq!(searcher.query("gravel", 5).unwrap().len(), 5);
        assert!(searcher.ann_map.get().is_none());
    }

    #[cfg(feature = "hnsw")]
    #[test]
    fn a_query_the_words_miss_loads_the_graph_once_and_ranks_as_the_exhaustive_scan_does() {
        let dir = crate::testutil::TempDir::new();
        many_files(&dir, 40);
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();

        let searcher = open(&config).unwrap();
        let first = searcher.query("zephyr", 5).unwrap();
        let loaded = searcher.ann_map.get().map(|m| m as *const _);
        assert!(loaded.is_some());

        let second = searcher.query("zephyr", 5).unwrap();
        assert_eq!(searcher.ann_map.get().map(|m| m as *const _), loaded);
        assert_eq!(shape(&second), shape(&first));

        let expected = exhaustive(&config).query("zephyr", 5).unwrap();
        assert_eq!(shape(&first), shape(&expected));
    }

    #[cfg(feature = "hnsw")]
    #[test]
    fn a_refreshed_index_drops_its_graph_and_never_names_a_record_past_its_end() {
        let dir = crate::testutil::TempDir::new();
        many_files(&dir, 40);
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();
        crate::testutil::stamp_mtime(&config.index_path());

        let mut searcher = open(&config).unwrap();
        searcher.query("zephyr", 5).unwrap();
        assert!(searcher.ann_map.get().is_some());

        for i in 36..40 {
            std::fs::remove_file(dir.path().join(format!("f{i:02}.rs"))).unwrap();
        }
        index_repo(&config, false).unwrap();

        assert!(searcher.refresh().unwrap());
        assert!(searcher.ann_map.get().is_none());
        assert_eq!(searcher.record_count(), 36);
        let hits = searcher.query("zephyr", 40).unwrap();
        assert_eq!(hits.len(), 36);
        assert!(hits.iter().all(|h| h.path.as_str() <= "f35.rs"));
        let expected = exhaustive(&config).query("zephyr", 40).unwrap();
        assert_eq!(shape(&hits), shape(&expected));
    }

    #[cfg(feature = "hnsw")]
    #[test]
    fn a_graph_that_does_not_decode_falls_back_to_the_exhaustive_scan() {
        let dir = crate::testutil::TempDir::new();
        many_files(&dir, 40);
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();

        let intact = Index::load(&config.index_path()).unwrap();
        let blob = intact.ann.clone().unwrap();
        let expected = exhaustive(&config).query("zephyr", 5).unwrap();

        let damaged = [
            vec![1, 2, 3],
            blob[..blob.len() / 2].to_vec(),
            vec![0xff; blob.len()],
        ];
        for garbage in damaged {
            let mut index = Index::load(&config.index_path()).unwrap();
            index.ann = Some(garbage);
            let searcher =
                searcher_over(&config, index, Arc::new(LazyEmbedder::new(&config)), None).unwrap();
            let hits = searcher.query("zephyr", 5).unwrap();
            assert_eq!(shape(&hits), shape(&expected));
            assert!(searcher.ann_map.get().is_some_and(Option::is_none));
        }
    }

    #[cfg(feature = "hnsw")]
    #[test]
    fn a_graph_that_fails_is_left_out_of_later_queries() {
        let dir = crate::testutil::TempDir::new();
        many_files(&dir, 40);
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();
        let expected = exhaustive(&config).query("zephyr", 5).unwrap();

        let mut index = Index::load(&config.index_path()).unwrap();
        index.ann = Some(crate::ann::tests::a_graph_blob_that_panics_on_search());
        let searcher =
            searcher_over(&config, index, Arc::new(LazyEmbedder::new(&config)), None).unwrap();
        let first = searcher.query("zephyr", 5).unwrap();
        let second = searcher.query("zephyr", 5).unwrap();

        assert_eq!(shape(&first), shape(&expected));
        assert_eq!(shape(&second), shape(&expected));
        let graph = searcher.ann_map.get().unwrap().as_ref().unwrap();
        assert_eq!(graph.entered(), 1);
    }

    #[test]
    fn relative_strips_root_and_uses_forward_slashes() {
        let root = Path::new("/repo");
        assert_eq!(
            relative(root, Path::new("/repo/src/main.rs")),
            "src/main.rs"
        );
        let backslash = match cfg!(windows) {
            true => "b/c",
            false => "b\\c",
        };
        assert_eq!(relative(Path::new("a"), Path::new("a/b\\c")), backslash);
        // Outside the root: returned as it is.
        assert_eq!(relative(root, Path::new("/other/x.rs")), "/other/x.rs");
    }

    /// The text shortcut must give what `strip_prefix` gives, including for the
    /// spellings it leaves to `strip_prefix`.
    #[test]
    fn relative_agrees_with_strip_prefix() {
        let roots = ["/repo", "/repo/", "/repo/sub", "", "repo", "/re"];
        let paths = [
            "/repo/src/main.rs",
            "/repo/./x.rs",
            "/repo//x.rs",
            "/repo/x/./y.rs",
            "/repo/x/",
            "/repo",
            "/repo/",
            "/repository/x.rs",
            "/repo/src/../x.rs",
            "/other/x.rs",
            "repo/src/lib.rs",
            "repo/a\\b.rs",
        ];
        for root in roots {
            for path in paths {
                let rest = Path::new(path)
                    .strip_prefix(root)
                    .unwrap_or(Path::new(path))
                    .to_string_lossy()
                    .into_owned();
                let expected = match cfg!(windows) {
                    true => rest.replace('\\', "/"),
                    false => rest,
                };
                assert_eq!(
                    relative(Path::new(root), Path::new(path)),
                    expected,
                    "{root} {path}"
                );
            }
        }
    }

    #[test]
    fn an_index_in_the_previous_format_is_written_again_once() {
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "alpha bravo charlie delta echo foxtrot");
        // Written long enough ago for its stat to be stored at once; a file
        // that ages past the racy margin between two runs gets it stored by
        // the second one, which writes the index.
        std::fs::File::options()
            .write(true)
            .open(dir.path().join("a.rs"))
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(100))
            .unwrap();
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();
        let path = config.index_path();
        Index::load(&path).unwrap().save_in_previous_format(&path);
        assert!(Index::load(&path).unwrap().outdated);

        let again = index_repo(&config, false).unwrap();
        assert_eq!((again.reused, again.embedded), (1, 0));
        let current = std::fs::read(&path).unwrap();
        assert!(!Index::load(&path).unwrap().outdated);

        index_repo(&config, false).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), current);
    }

    /// A file written in the second the index was saved is stored with no stat
    /// at all, since it may change again within that second unseen. Taking that
    /// for a changed tree made every server tool redo the update the watcher had
    /// just made; reading the one file settles it. A file whose text really did
    /// change is still a changed tree.
    #[test]
    fn a_file_with_no_stat_whose_text_the_index_holds_is_no_change_of_the_tree() {
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "alpha bravo charlie delta echo foxtrot");
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();
        let index = Index::load(&config.index_path()).unwrap();
        assert!(
            index.records.iter().all(|r| r.stat == FileStat::UNKNOWN),
            "a file written just now is stored with no stat"
        );
        let embedder = Arc::new(LazyEmbedder::new(&config));
        let held = searcher_over(&config, index, embedder, None).unwrap();
        assert!(held.tree_matches(&config));

        dir.write("a.rs", "omega bravo charlie delta echo foxtrot");
        assert!(!held.tree_matches(&config));
    }

    /// The previous format kept no stat, so no file can be trusted on the
    /// first run, which hashes every file and stores what it saw.
    #[test]
    fn an_index_in_the_previous_format_gets_its_stats_after_one_run() {
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "alpha bravo charlie delta echo foxtrot");
        let file = dir.path().join("a.rs");
        let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(aged)
            .unwrap();
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();
        let path = config.index_path();
        Index::load(&path).unwrap().save_in_previous_format(&path);
        let old = Index::load(&path).unwrap();
        assert!(old.records.iter().all(|r| r.stat == FileStat::UNKNOWN));

        // Same size and time, other text: a stored stat would trust it.
        std::fs::write(&file, "omega bravo charlie delta echo foxtrot").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(aged)
            .unwrap();
        let upgraded = index_repo(&config, false).unwrap();
        assert_eq!((upgraded.embedded, upgraded.reused), (1, 0));
        let current = Index::load(&path).unwrap();
        assert!(!current.outdated);
        assert!(current.records.iter().all(|r| r.stat != FileStat::UNKNOWN));
    }

    /// A rewrite at the same size and time is not seen by a stat check, but
    /// `symbol` must not name a declaration the file no longer has.
    #[cfg(feature = "treesitter")]
    #[test]
    fn symbol_does_not_name_a_declaration_a_same_stat_rewrite_removed() {
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "fn alpha_fn() { let token_a = 1; }\n");
        let file = dir.path().join("a.rs");
        let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(aged)
            .unwrap();
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();

        std::fs::write(&file, "fn omega_fn() { let token_o = 1; }\n").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(aged)
            .unwrap();
        let found = definitions(&config, "alpha_fn", None).unwrap().found;
        assert!(
            found.is_empty(),
            "alpha_fn is gone from the file: {found:?}"
        );
    }

    /// The `declared` hint of `callers` counts declarations, so a name the file
    /// no longer declares must not be counted as declared.
    #[cfg(feature = "treesitter")]
    #[test]
    fn callers_does_not_count_a_declaration_a_same_stat_rewrite_removed() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "a.rs",
            "fn alpha_fn() { let token_a = 1; beta_call(); }\nfn beta_call() {}\n",
        );
        let file = dir.path().join("a.rs");
        let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(aged)
            .unwrap();
        let config = Config {
            root: dir.path().to_path_buf(),
            ..hash_config()
        };
        index_repo(&config, false).unwrap();

        std::fs::write(
            &file,
            "fn omega_fn() { let token_o = 1; meta_call(); }\nfn meta_call() {}\n",
        )
        .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(aged)
            .unwrap();
        let query = crate::callers::Query::parse("beta_call").unwrap();
        let page = callers_page(&config, &query, 10, 0, None, &[], true).unwrap();
        assert!(page.hits.is_empty());
        assert_eq!(page.declared, 0, "beta_call is gone from the file");
    }

    #[test]
    fn an_indexed_file_whose_size_moved_is_not_read_again() {
        use std::io::Write;
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "fn alpha() {}\n");
        let path = dir.path().join("a.rs");
        let stat = FileStat::of(&std::fs::metadata(&path).unwrap());
        let hash = fingerprint::content_hash(&std::fs::read(&path).unwrap());
        assert!(bytes_matching(dir.path(), "a.rs", hash, stat).is_some());

        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"fn beta() {}\n")
            .unwrap();
        assert!(!may_be_indexed(&path, stat));
        assert!(bytes_matching(dir.path(), "a.rs", hash, stat).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn an_indexed_path_that_is_now_a_pipe_is_not_read() {
        let dir = crate::testutil::TempDir::new();
        let pipe = dir.path().join("a.rs");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        let stat = FileStat { size: 14, mtime: 1 };
        assert!(!may_be_indexed(&pipe, stat));
        assert!(!may_be_indexed(&pipe, FileStat::UNKNOWN));
    }
}
