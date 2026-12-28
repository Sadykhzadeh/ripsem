use std::cmp::Ordering;
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use rayon::prelude::*;

use crate::chunk::Chunking;
use crate::cli::show_path;
use crate::config::Backend;
use crate::fingerprint::FileStat;
use crate::lexical::{TermHash, TermVector, Weights};
use crate::quant::{self, QuantizedVector};
use crate::scope::Scope;
use crate::shared::{Shared, SharedStr};
use crate::symbol::{Declaration, Symbol};

mod legacy;
mod stored;

/// Changes whenever the bytes of an index would, including on a bitcode
/// upgrade: bitcode keeps its encoding only within one 0.x series.
pub const FORMAT_VERSION: u32 = 12;

/// The last format that stored every record as a value of its own. It still
/// loads, so a large repository is not embedded again for the new layout.
const LEGACY_VERSION: u32 = 11;

/// Every index file starts with these bytes and then [`FORMAT_VERSION`] as a
/// little-endian u32, so a file from another ripsem is recognised before its
/// body is decoded.
const MAGIC: [u8; 6] = *b"ripsem";

/// Index files without the header are bincode and begin with their own
/// format version, 1 to 6, as a little-endian u32.
const HEADERLESS_VERSIONS: std::ops::RangeInclusive<u32> = 1..=6;

const RRF_DAMPING: f32 = 60.0;
const CANDIDATES_PER_RESULT: usize = 8;
const MIN_CANDIDATES: usize = 64;

#[derive(Debug, Clone)]
pub struct Record {
    pub path: SharedStr,
    pub start_line: usize,
    pub end_line: usize,
    pub snippet: SharedStr,
    pub file_hash: u64,
    /// The file's stat when it was hashed; every record of a file shares it.
    pub stat: FileStat,
    /// The chunk's own text, so an edit elsewhere in its file does not embed
    /// it again.
    pub text_hash: u64,
    pub vector: QuantizedVector,
    pub terms: TermVector,
    pub symbol: Option<Symbol>,
    pub declarations: Shared<Declaration>,
}

impl Record {
    /// Tests describe behaviour in the words a question uses and call the
    /// code under test by name, so they match nearly as well as the code
    /// itself without being what is looked for.
    pub fn is_test(&self) -> bool {
        const DIRS: [&str; 7] = [
            "test",
            "tests",
            "__tests__",
            "spec",
            "specs",
            "testing",
            "testdata",
        ];
        const SUFFIXES: [&str; 4] = ["test", "tests", "spec", "specs"];
        const CLASS_SUFFIXES: [&str; 4] = ["Test", "Tests", "Spec", "Specs"];
        let path = self.path.to_ascii_lowercase();
        let (dirs, file) = path.rsplit_once('/').unwrap_or(("", &path));
        let stem = file.split('.').next().unwrap_or(file);
        let class_stem = self
            .path
            .rsplit('/')
            .next()
            .and_then(|f| f.split('.').next());
        let named_like_a_class = [".java", ".kt", ".scala", ".cs", ".php", ".swift"]
            .iter()
            .any(|ext| file.ends_with(ext));
        let suffixed = |name: &str, separator: char| {
            SUFFIXES.iter().any(|s| {
                name.strip_suffix(s)
                    .is_some_and(|rest| rest.ends_with(separator))
            })
        };
        dirs.split('/')
            .any(|dir| DIRS.contains(&dir) || suffixed(dir, '.'))
            || stem.starts_with("test_")
            || suffixed(stem, '_')
            || file.contains(".test.")
            || file.contains(".spec.")
            || (named_like_a_class
                && (suffixed(stem, '-')
                    || class_stem
                        .is_some_and(|name| CLASS_SUFFIXES.iter().any(|s| name.ends_with(s)))))
    }

    /// The declaration this record is one piece of, when it is too large for
    /// one chunk: the pieces carry its symbol without holding all of it.
    pub fn piece_of(&self) -> Option<&Symbol> {
        let symbol = self.symbol.as_ref().filter(|s| !s.is_heading())?;
        let whole = self.declarations.iter().any(|d| {
            d.symbol == *symbol && self.start_line <= d.start_line && d.end_line <= self.end_line
        });
        (!whole).then_some(symbol)
    }

    /// The declaration a query names, by the name typed or spelled out in
    /// words, among those the record holds. `Road::quote_cost` names both
    /// `Road` and its method; the one named in full wins, then one that is not
    /// an `impl` block, then the longer name.
    pub fn declaration_named(&self, names: &[TermHash]) -> Option<&Declaration> {
        if names.is_empty() {
            return None;
        }
        let named = |name: &str| crate::lexical::name_key(name).is_some_and(|k| names.contains(&k));
        self.declarations
            .iter()
            .filter(|d| named(d.symbol.leaf()))
            .max_by_key(|d| {
                (
                    named(&d.symbol.name),
                    !d.is_extension(),
                    d.symbol.leaf().len(),
                )
            })
    }
}

#[derive(Debug)]
pub struct Index {
    pub dims: usize,
    pub backend: Backend,
    pub model: String,
    pub chunking: Chunking,
    pub records: Vec<Record>,
    /// Files the walk reached that hold nothing to index (blank, binary, or
    /// cut into no chunks), as path, content hash and stat. Remembered so a run
    /// does not read them again; the hash of a binary file is 0, as it is not
    /// taken.
    pub empties: Vec<(String, u64, FileStat)>,
    pub ann: Option<Vec<u8>>,
    /// How similar text about something else entirely scores against this
    /// index: a cosine is reported as how far it rises above this. `None`
    /// until measured.
    pub noise_floor: Option<f32>,
    /// Chunks embedded since the noise floor was measured.
    pub embedded_since_floor: usize,
    /// Read from a file in an earlier layout, which costs a conversion on
    /// every load until the index is written again. Not stored.
    pub outdated: bool,
}

/// An index file read as far as its layout: the records are not built yet.
enum Decoded {
    Columns(Box<stored::Stored>),
    Rows(legacy::Index),
}

/// The advice that ends the message of an index that cannot be read.
const FORCE_HINT: &str = "; run `ripsem index --force`";

/// `message` without the advice that ends the message of an index that cannot
/// be read, for a run that builds the index again by itself.
pub(crate) fn without_force_hint(message: &str) -> &str {
    message.split(FORCE_HINT).next().unwrap_or(message)
}

fn corrupt(e: &dyn std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!("index is unreadable or corrupt: {e}{FORCE_HINT} to rebuild")
}

impl Decoded {
    fn parse(bytes: &[u8]) -> Result<Self> {
        let (version, body) = match bytes.strip_prefix(MAGIC.as_slice()) {
            Some(rest) => {
                let (version, body) = rest
                    .split_first_chunk::<4>()
                    .ok_or_else(|| corrupt(&"the header is cut short"))?;
                (u32::from_le_bytes(*version), body)
            }
            None => match bytes.first_chunk::<4>().map(|v| u32::from_le_bytes(*v)) {
                Some(version) if HEADERLESS_VERSIONS.contains(&version) => (version, &[][..]),
                _ => return Err(corrupt(&"no ripsem header")),
            },
        };
        match version {
            FORMAT_VERSION => bitcode::decode(body)
                .map(|stored| Self::Columns(Box::new(stored)))
                .map_err(|e| corrupt(&e)),
            LEGACY_VERSION => bitcode::decode(body)
                .map(Self::Rows)
                .map_err(|e| corrupt(&e)),
            ..LEGACY_VERSION => {
                anyhow::bail!("index format is from an older ripsem{FORCE_HINT}")
            }
            _ => anyhow::bail!(
                "index format is from a newer ripsem{FORCE_HINT} to rebuild it \
                 for this one"
            ),
        }
    }

    fn into_index(self) -> Result<Index> {
        match self {
            Self::Columns(stored) => (*stored).into_index().map_err(|e| corrupt(&e)),
            Self::Rows(old) => Ok(old.into()),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Hit {
    pub score: f32,
    pub record_idx: usize,
}

/// Refuses an index path that is a symbolic link or any other non-file. A link
/// can name a file outside the project, and a device such as `/dev/zero` would
/// be read until memory ran out.
fn check_index_file(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => anyhow::bail!(
            "{} is not a regular file; ripsem keeps its index in a file of the project itself",
            show_path(path)
        ),
        _ => Ok(()),
    }
}

impl Index {
    pub fn new(dims: usize, backend: Backend, model: String) -> Self {
        Self {
            dims,
            backend,
            model,
            chunking: Chunking::default(),
            records: Vec::new(),
            empties: Vec::new(),
            ann: None,
            noise_floor: None,
            embedded_since_floor: 0,
            outdated: false,
        }
    }

    /// Frees the file's bytes before the records are built, so they and the
    /// buffers the records point into are not in memory together.
    pub fn load(path: &Path) -> Result<Self> {
        check_index_file(path)?;
        let bytes =
            std::fs::read(path).with_context(|| format!("reading index {}", show_path(path)))?;
        let decoded = Decoded::parse(&bytes)?;
        drop(bytes);
        decoded.into_index()
    }

    #[cfg(test)]
    fn decode(bytes: &[u8]) -> Result<Self> {
        Decoded::parse(bytes)?.into_index()
    }

    /// Writes the index the way the version before this one did.
    #[cfg(test)]
    pub(crate) fn save_in_previous_format(&self, path: &Path) {
        let body = bitcode::encode(&legacy::Index::from(self));
        let bytes = [MAGIC.as_slice(), &LEGACY_VERSION.to_le_bytes(), &body].concat();
        std::fs::write(path, bytes).unwrap();
    }

    pub(crate) fn encode_body(&self) -> Result<Vec<u8>> {
        Ok(bitcode::encode(&stored::Stored::from_index(self)?))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", show_path(parent)))?;
        }
        let body = self.encode_body()?;
        let tmp = temp_sibling(path);
        std::fs::File::create(&tmp)
            .and_then(|mut file| {
                file.write_all(&MAGIC)?;
                file.write_all(&FORMAT_VERSION.to_le_bytes())?;
                file.write_all(&body)
            })
            .with_context(|| format!("writing index {}", show_path(&tmp)))
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&tmp);
            })?;
        std::fs::rename(&tmp, path)
            .with_context(|| format!("replacing index {}", show_path(path)))
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&tmp);
            })?;
        remove_stale_temps(path);
        Ok(())
    }

    /// Whether any indexed file is inside `scope`.
    pub fn covers(&self, scope: &Scope) -> bool {
        self.records.iter().any(|r| scope.admits(&r.path))
    }

    /// Keys are borrowed, so a file's path is not copied once per chunk. The
    /// chunks of a file follow one another, so a chunk that repeats the file of
    /// the one before it is not hashed again.
    pub fn file_hashes(&self) -> HashMap<&str, u64> {
        let mut hashes = HashMap::new();
        let mut last = None;
        for record in &self.records {
            let file = (record.path.as_str(), record.file_hash);
            if last != Some(file) {
                hashes.insert(file.0, file.1);
                last = Some(file);
            }
        }
        hashes
    }

    /// Whether a query embedded by `model` on `backend` can be compared with
    /// this index. Different models give incomparable vectors even at equal
    /// dimensions, and the hash backend gives its own under any model name.
    pub fn built_for(&self, backend: Backend, model: &str) -> bool {
        self.backend == backend && self.model == model
    }

    /// Names what embedded this index, as messages about a mismatch show it.
    pub fn built_with(&self) -> String {
        embedded_by(self.backend, &self.model)
    }

    pub fn search(&self, query: &[f32], k: usize) -> Vec<Hit> {
        self.search_scoped(query, k, None)
    }

    pub fn search_scoped(&self, query: &[f32], k: usize, scope: Option<&Scope>) -> Vec<Hit> {
        self.search_fused(query, &[], &[], k, scope)
    }

    /// `names` are the query's [`crate::lexical::query_names`].
    pub fn search_fused(
        &self,
        query: &[f32],
        terms: &[TermHash],
        names: &[TermHash],
        k: usize,
        scope: Option<&Scope>,
    ) -> Vec<Hit> {
        let depth = candidate_depth(k);
        let lexical = self.lexical_ranking(terms, depth, scope);
        let dense = match self.needs_vectors(&lexical, depth) {
            true => self.dense_ranking(query, depth, scope),
            false => Vec::new(),
        };
        self.fuse(&dense, &lexical, query, names, k)
    }

    /// The hash backend's vectors only record which words occur, so they
    /// rank almost at random next to the words themselves. It is ranked by
    /// the lexical arm alone, and its vectors only place the records no word
    /// matched, below all that one did, when the words fill less than `depth`.
    fn ranks_by_words(&self) -> bool {
        self.backend == Backend::Hash
    }

    fn needs_vectors(&self, lexical: &LexicalRanking, depth: usize) -> bool {
        !self.ranks_by_words() || lexical.ranked.len() < depth
    }

    /// Fuses a dense ranking from the nearest-neighbour graph with a full
    /// lexical scan, so the graph changes how candidates are found, not how
    /// results rank.
    /// `dense` is asked for only when the vector arm is needed, so a caller
    /// whose nearest-neighbour graph is costly to load pays for it only then.
    pub fn search_fused_with(
        &self,
        dense: impl FnOnce() -> Vec<Hit>,
        query: &[f32],
        terms: &[TermHash],
        names: &[TermHash],
        k: usize,
    ) -> Vec<Hit> {
        let depth = candidate_depth(k);
        let lexical = self.lexical_ranking(terms, depth, None);
        let dense = match self.needs_vectors(&lexical, depth) {
            true => dense(),
            false => Vec::new(),
        };
        self.fuse(&dense, &lexical, query, names, k)
    }

    /// Whether the file of each record is in `scope`, by record, or `None`
    /// when nothing limits the search. Tested once per file: a scope costs
    /// about as much as reading a record, and a file holds many of them.
    fn admitted(&self, scope: Option<&Scope>) -> Option<Vec<bool>> {
        let scope = scope?;
        Some(crate::scope::admits_each(
            self.records.iter().map(|r| r.path.as_str()),
            |path| scope.admits(path),
        ))
    }

    pub fn dense_ranking(&self, query: &[f32], depth: usize, scope: Option<&Scope>) -> Vec<Hit> {
        let admitted = self.admitted(scope);
        let mut ranked: Vec<Hit> = self
            .records
            .par_iter()
            .enumerate()
            .filter(|(i, _)| admitted.as_ref().is_none_or(|in_scope| in_scope[*i]))
            .map(|(i, r)| Hit {
                score: quant::dot(&r.vector, query),
                record_idx: i,
            })
            .collect();
        sort_and_truncate(&mut ranked, depth, &self.records);
        ranked
    }

    /// The places nearest to `query` among the records `skip` leaves out and
    /// `scope` admits, scored as a search scores them. Records covering the
    /// same lines, and the pieces of one declaration, are reported once.
    pub fn similar(
        &self,
        query: &[f32],
        k: usize,
        skip: impl Fn(&Record) -> bool + Sync,
        scope: Option<&Scope>,
    ) -> Vec<Hit> {
        let admitted = self.admitted(scope);
        let mut ranked: Vec<Hit> = self
            .records
            .par_iter()
            .enumerate()
            .filter(|(i, r)| !skip(r) && admitted.as_ref().is_none_or(|in_scope| in_scope[*i]))
            .map(|(i, r)| Hit {
                score: quant::dot(&r.vector, query),
                record_idx: i,
            })
            .collect();
        sort_and_truncate(&mut ranked, candidate_depth(k), &self.records);
        let floor = self.noise_floor.unwrap_or(0.0);
        let mut taken: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
        let mut split: std::collections::HashSet<(&str, &Symbol, usize)> =
            std::collections::HashSet::new();
        let mut out: Vec<Hit> = Vec::with_capacity(k.min(ranked.len()));
        for hit in ranked {
            if out.len() == k {
                break;
            }
            let record = &self.records[hit.record_idx];
            let places = taken.entry(record.path.as_str()).or_default();
            if places
                .iter()
                .any(|&(start, end)| record.start_line <= end && record.end_line >= start)
            {
                continue;
            }
            if let Some(key) = self.piece_key(hit.record_idx)
                && !split.insert(key)
            {
                continue;
            }
            places.push((record.start_line, record.end_line));
            let reported = reported_score(hit.score, floor);
            let score = out
                .last()
                .map_or(reported, |above: &Hit| reported.min(above.score));
            out.push(Hit {
                score,
                record_idx: hit.record_idx,
            });
        }
        out
    }

    pub fn lexical_ranking(
        &self,
        terms: &[TermHash],
        depth: usize,
        scope: Option<&Scope>,
    ) -> LexicalRanking {
        if terms.is_empty() || self.records.is_empty() {
            return LexicalRanking::empty();
        }
        let admitted = self.admitted(scope);
        let presence: Vec<u64> = self
            .records
            .par_iter()
            .enumerate()
            .map(|(i, r)| match &admitted {
                Some(in_scope) if !in_scope[i] => 0,
                _ => r.terms.presence(terms),
            })
            .collect();
        let weights = Weights::new(&presence, terms.len(), self.average_term_count());
        let mut ranked: Vec<Hit> = presence
            .par_iter()
            .enumerate()
            .filter(|&(_, &bits)| bits != 0)
            .map(|(i, &bits)| Hit {
                score: weights.bm25(terms, &self.records[i].terms, bits),
                record_idx: i,
            })
            .collect();
        sort_and_truncate(&mut ranked, depth, &self.records);
        LexicalRanking {
            ranked,
            weights,
            terms: terms.to_vec(),
        }
    }

    pub(crate) fn fuse(
        &self,
        dense: &[Hit],
        lexical: &LexicalRanking,
        query: &[f32],
        names: &[TermHash],
        k: usize,
    ) -> Vec<Hit> {
        let mut agreement: HashMap<usize, f32> = HashMap::new();
        for (ranking, votes) in [(dense, !self.ranks_by_words()), (&lexical.ranked, true)] {
            for (position, hit) in ranking.iter().enumerate() {
                if hit.record_idx < self.records.len() {
                    let vote = match votes {
                        true => 1.0 / (RRF_DAMPING + position as f32 + 1.0),
                        false => 0.0,
                    };
                    *agreement.entry(hit.record_idx).or_insert(0.0) += vote;
                }
            }
        }
        let wants_tests = lexical.terms.iter().any(|t| TEST_WORDS.contains(t));
        let mut candidates: Vec<Candidate> = agreement
            .into_iter()
            .map(|(record_idx, agreement)| {
                let record = &self.records[record_idx];
                let presence = record.terms.presence(&lexical.terms);
                Candidate {
                    record_idx,
                    agreement,
                    declares_something: record.symbol.as_ref().is_some_and(|s| !s.is_heading()),
                    named: match record.declaration_named(names) {
                        None => Named::No,
                        Some(d) if d.is_extension() => Named::Extended,
                        Some(_) => Named::Declared,
                    },
                    test: !wants_tests && record.is_test(),
                    cosine: quant::dot(&record.vector, query),
                    coverage: lexical.weights.coverage(presence),
                    share: lexical.weights.share(presence),
                }
            })
            .collect();
        candidates.sort_unstable_by(|a, b| {
            Candidate::rank(a, b)
                .then_with(|| {
                    place(&self.records[a.record_idx]).cmp(&place(&self.records[b.record_idx]))
                })
                .then(a.record_idx.cmp(&b.record_idx))
        });
        self.best_of_each_place(candidates, k)
    }

    /// Which declaration the record at `at` is one piece of, as the file it is
    /// in, its symbol, and the line the declaration starts on. A file can
    /// declare the same name more than once, as an overload does, and the
    /// pieces past the first carry the symbol without the declaration, so the
    /// start is read from the piece of the same run that does carry it, and
    /// failing that from where the run begins. `None` when the record holds a
    /// whole declaration.
    fn piece_key(&self, at: usize) -> Option<(&str, &Symbol, usize)> {
        let record = &self.records[at];
        let symbol = record.piece_of()?;
        let mut start = record.start_line;
        for earlier in self.records[..=at].iter().rev() {
            if earlier.path != record.path || earlier.symbol.as_ref() != Some(symbol) {
                break;
            }
            let declared = earlier.declarations.iter().find(|d| {
                d.symbol == *symbol
                    && d.start_line <= earlier.start_line
                    && earlier.start_line <= d.end_line
            });
            if let Some(d) = declared {
                return Some((record.path.as_str(), symbol, d.start_line));
            }
            start = earlier.start_line;
        }
        Some((record.path.as_str(), symbol, start))
    }

    /// Text about cooking or sport is as unrelated to any code as a query
    /// can be. The second best of the closest matches such text finds is the
    /// floor, so one probe that happens to land near a stray comment does not
    /// set it.
    pub fn measure_noise_floor(&mut self, probes: &[Vec<f32>]) {
        let mut closest: Vec<f32> = probes
            .iter()
            .map(|probe| {
                self.records
                    .par_iter()
                    .map(|r| quant::dot(&r.vector, probe))
                    .reduce(|| f32::MIN, f32::max)
            })
            .filter(|c| c.is_finite() && *c > f32::MIN)
            .collect();
        closest.sort_by(|a, b| b.total_cmp(a));
        self.noise_floor = Some(closest.get(1).or(closest.first()).copied().unwrap_or(0.0));
        self.embedded_since_floor = 0;
    }

    /// Keeps the better-ranked of any records that cover the same lines (a
    /// declaration and its doc record, or overlapping windows), and of the
    /// pieces of one declaration too large for a chunk. Done before the cut to
    /// `k`, so the caller still gets `k` distinct places.
    fn best_of_each_place(&self, ranked: Vec<Candidate>, k: usize) -> Vec<Hit> {
        let mut taken: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
        let mut split: std::collections::HashSet<(&str, &Symbol, usize)> =
            std::collections::HashSet::new();
        // `k` comes from the caller, so cap the reservation at the index size.
        let mut out = Vec::with_capacity(k.min(self.records.len()));
        for candidate in ranked {
            if out.len() == k {
                break;
            }
            let record = &self.records[candidate.record_idx];
            let places = taken.entry(record.path.as_str()).or_default();
            if places
                .iter()
                .any(|&(start, end)| record.start_line <= end && record.end_line >= start)
            {
                continue;
            }
            if let Some(key) = self.piece_key(candidate.record_idx)
                && !split.insert(key)
            {
                continue;
            }
            places.push((record.start_line, record.end_line));
            let reported = candidate.reported(self.noise_floor.unwrap_or(0.0));
            let score = out
                .last()
                .map_or(reported, |above: &Hit| reported.min(above.score));
            out.push(Hit {
                score,
                record_idx: candidate.record_idx,
            });
        }
        out
    }

    fn average_term_count(&self) -> f32 {
        let total: u64 = self
            .records
            .par_iter()
            .map(|r| r.terms.length() as u64)
            .sum();
        total as f32 / self.records.len().max(1) as f32
    }
}

const COMPLETE_COVERAGE: f32 = 0.999;

/// A cosine as a score: how far it rises above the noise floor, towards 1.
fn reported_score(cosine: f32, floor: f32) -> f32 {
    let floor = floor.clamp(0.0, 0.99);
    ((cosine - floor) / (1.0 - floor)).clamp(0.0, 1.0)
}

static TEST_WORDS: std::sync::LazyLock<Vec<TermHash>> =
    std::sync::LazyLock::new(|| crate::lexical::query_terms("test tests testing spec specs"));

struct Candidate {
    record_idx: usize,
    agreement: f32,
    cosine: f32,
    coverage: f32,
    share: f32,
    declares_something: bool,
    named: Named,
    test: bool,
}

/// How a record answers a query that names something. A type is declared once
/// and extended by any number of `impl` blocks, and the declaration is what the
/// name asks for.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Named {
    No,
    Extended,
    Declared,
}

impl Candidate {
    /// A chunk holding every informative query term is what an exact search
    /// would return, so nothing lacking those terms may outrank it. Below that,
    /// ordering falls back to how strongly the two arms agree.
    fn holds_every_term(&self) -> bool {
        self.coverage >= COMPLETE_COVERAGE
    }

    fn confidence(&self) -> f32 {
        self.cosine.max(self.share)
    }

    /// The score a caller sees: how far the cosine rises from the index's
    /// noise floor towards an identical text, or the share of the query found
    /// literally, whichever is higher. A hit never shows more than the one
    /// above it, so a threshold keeps a prefix of the ranking.
    fn reported(&self, floor: f32) -> f32 {
        reported_score(self.cosine, floor).max(self.share)
    }

    /// Below an exact match, a chunk that belongs to a declaration outranks one
    /// that does not. Questions about behaviour match changelogs and docs more
    /// closely than the code that implements it, and free prose is not what a
    /// code search is for. Doc records carry their declaration's symbol, so they
    /// are unaffected. An exact match stays first even without a declaration:
    /// a CI workflow, a config file or a language without a parser declares
    /// nothing, and the literal string is still what was asked for.
    ///
    /// A record declaring what the query names comes before records that only
    /// use the name: the definition is what an agent reads next.
    fn rank(a: &Self, b: &Self) -> Ordering {
        b.holds_every_term()
            .cmp(&a.holds_every_term())
            .then_with(|| b.named.cmp(&a.named))
            .then_with(|| a.test.cmp(&b.test))
            .then_with(|| b.declares_something.cmp(&a.declares_something))
            .then_with(|| {
                b.agreement
                    .partial_cmp(&a.agreement)
                    .unwrap_or(Ordering::Equal)
            })
            .then_with(|| {
                b.confidence()
                    .partial_cmp(&a.confidence())
                    .unwrap_or(Ordering::Equal)
            })
    }
}

/// How many candidates each arm contributes. Deeper than `k`, so a chunk that
/// only one arm ranks highly still reaches the merge.
pub fn candidate_depth(k: usize) -> usize {
    k.saturating_mul(CANDIDATES_PER_RESULT).max(MIN_CANDIDATES)
}

pub struct LexicalRanking {
    ranked: Vec<Hit>,
    weights: Weights,
    terms: Vec<TermHash>,
}

impl LexicalRanking {
    pub fn hits(&self) -> &[Hit] {
        &self.ranked
    }

    fn empty() -> Self {
        Self {
            ranked: Vec::new(),
            weights: Weights::new(&[], 0, 1.0),
            terms: Vec::new(),
        }
    }
}

/// Keeps the best `k`. Partitioning them off first is linear in the index;
/// sorting everything is not. Equal scores are ordered by place in the file,
/// not by position in the index, which an update changes by appending the
/// files it re-cuts.
fn sort_and_truncate(scored: &mut Vec<Hit>, k: usize, records: &[Record]) {
    let by_score = |a: &Hit, b: &Hit| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| place(&records[a.record_idx]).cmp(&place(&records[b.record_idx])))
            .then(a.record_idx.cmp(&b.record_idx))
    };
    if k == 0 {
        scored.clear();
        return;
    }
    if scored.len() > k {
        scored.select_nth_unstable_by(k - 1, by_score);
        scored.truncate(k);
    }
    scored.sort_unstable_by(by_score);
}

/// Where a record sits in its file, the order ties are broken by.
fn place(record: &Record) -> (&str, usize, usize) {
    (record.path.as_str(), record.start_line, record.end_line)
}

/// `bge-small-en-v1.5 (Hash backend)`, in the form `ripsem init` prints.
pub fn embedded_by(backend: Backend, model: &str) -> String {
    format!("{model} ({backend:?} backend)")
}

pub(crate) fn path_in_scope(path: &str, prefix: &str) -> bool {
    scope_matches(path, prefix, cfg!(any(windows, target_os = "macos")))
}

/// Whether two paths name one file: equal, or equal in ASCII case where the file
/// system folds case, as [`path_in_scope`] does.
pub(crate) fn same_file(path: &str, other: &str) -> bool {
    match cfg!(any(windows, target_os = "macos")) {
        true => path.eq_ignore_ascii_case(other),
        false => path == other,
    }
}

/// Whether `path` is `prefix` or lies under it. Windows and macOS fold the case
/// of ASCII letters, as their default file systems do, while the index keeps the
/// casing the walk found. The byte after the prefix is `/` or the end, so `src`
/// does not take in `src2`.
fn scope_matches(path: &str, prefix: &str, fold_case: bool) -> bool {
    let (path, prefix) = (path.as_bytes(), prefix.as_bytes());
    let Some(head) = path.get(..prefix.len()) else {
        return false;
    };
    let same = match fold_case {
        true => head.eq_ignore_ascii_case(prefix),
        false => head == prefix,
    };
    same && path.get(prefix.len()).is_none_or(|&b| b == b'/')
}

/// A save writes its temporary file in one pass, so one that has not changed
/// for this long was left by a save that was killed part way.
const STALE_TEMP: Duration = Duration::from_secs(60 * 60);

/// Removes the temporary files that saves of `path` left behind when they were
/// killed. Only names of the form `path.<pid>.<save>.tmp` are removed, and only
/// once they are older than [`STALE_TEMP`], so a save running now is left alone.
fn remove_stale_temps(path: &Path) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file = entry.file_name();
        let Some(rest) = file
            .to_str()
            .and_then(|f| f.strip_prefix(name))
            .and_then(|r| r.strip_prefix('.'))
            .and_then(|r| r.strip_suffix(".tmp"))
        else {
            continue;
        };
        let shaped = rest
            .split_once('.')
            .is_some_and(|(pid, save)| pid.parse::<u32>().is_ok() && save.parse::<u64>().is_ok());
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= STALE_TEMP);
        if shaped && old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Named per process and per save: `ripsem watch` and `ripsem index` can save at
/// once, and the MCP server's watcher and a search can save from two threads of
/// one process. With one shared name each would truncate the file the other is
/// writing, or rename it away before the other renames it.
fn temp_sibling(path: &Path) -> std::path::PathBuf {
    static SAVES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let save = SAVES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let suffix = format!(".{}.{save}.tmp", std::process::id());
    match path.file_name() {
        Some(name) => {
            let mut tmp = name.to_os_string();
            tmp.push(suffix);
            path.with_file_name(tmp)
        }
        None => path.with_extension(&suffix[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn record(path: &str, vector: Vec<f32>) -> Record {
        text_record(path, path, vector)
    }

    fn text_record(path: &str, text: &str, vector: Vec<f32>) -> Record {
        Record {
            path: path.into(),
            start_line: 1,
            end_line: 1,
            snippet: text.into(),
            file_hash: 0,
            stat: FileStat::UNKNOWN,
            text_hash: 0,
            vector: quant::quantize(&vector),
            terms: TermVector::new(text, path, None),
            symbol: None,
            declarations: Shared::default(),
        }
    }

    fn terms(query: &str) -> Vec<TermHash> {
        crate::lexical::query_terms(query)
    }

    fn paths(index: &Index, hits: &[Hit]) -> Vec<String> {
        hits.iter()
            .map(|h| index.records[h.record_idx].path.to_string())
            .collect()
    }

    fn sample_index() -> Index {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        index.records.push(record("x.rs", vec![1.0, 0.0, 0.0]));
        index.records.push(record("y.rs", vec![0.0, 1.0, 0.0]));
        index.records.push(record("z.rs", vec![0.0, 0.0, 1.0]));
        index
    }

    #[test]
    fn scoped_search_only_returns_matching_prefix() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        index.records.push(record("src/a.rs", vec![1.0, 0.0, 0.0]));
        index
            .records
            .push(record("src/embed/b.rs", vec![1.0, 0.0, 0.0]));
        index.records.push(record("docs/c.md", vec![1.0, 0.0, 0.0]));

        let hits = index.search_scoped(&[1.0, 0.0, 0.0], 10, Some(&Scope::under("src")));
        let paths: Vec<&str> = hits
            .iter()
            .map(|h| index.records[h.record_idx].path.as_str())
            .collect();
        assert!(paths.contains(&"src/a.rs"));
        assert!(paths.contains(&"src/embed/b.rs"));
        assert!(!paths.contains(&"docs/c.md"));
    }

    /// A scope is tested once per file, so a file whose chunks do not lie
    /// together in the index must be judged by its path all the same.
    #[test]
    fn a_glob_judges_every_chunk_of_a_file_wherever_it_lies() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        for line in 1..=3 {
            for path in ["src/keep.rs", "src/drop.rs"] {
                let mut record = text_record(path, "verify password", vec![1.0, 0.0, 0.0]);
                (record.start_line, record.end_line) = (line, line);
                index.records.push(record);
            }
        }
        let scope = Scope::new(None, &[], &["src/keep.rs".to_string()])
            .unwrap()
            .unwrap();
        let only_kept = |hits: &[Hit]| {
            let found = paths(&index, hits);
            found.len() == 3 && found.iter().all(|p| p == "src/keep.rs")
        };
        assert!(only_kept(&index.dense_ranking(
            &[1.0, 0.0, 0.0],
            10,
            Some(&scope)
        )));
        assert!(only_kept(
            index
                .lexical_ranking(&terms("verify password"), 10, Some(&scope))
                .hits()
        ));
        assert!(only_kept(&index.similar(
            &[1.0, 0.0, 0.0],
            10,
            |_| false,
            Some(&scope)
        )));
    }

    #[test]
    fn scope_prefix_does_not_match_partial_segments() {
        assert!(path_in_scope("src/a.rs", "src"));
        assert!(path_in_scope("src", "src"));
        assert!(!path_in_scope("source/a.rs", "src"));
    }

    #[test]
    fn a_scope_ignores_case_only_where_the_filesystem_does() {
        assert_eq!(
            path_in_scope("src/a.rs", "SRC"),
            cfg!(any(windows, target_os = "macos"))
        );
        assert!(scope_matches("src/a.rs", "SRC/a.rs", true));
        assert!(scope_matches("src", "Src", true));
        assert!(!scope_matches("src/a.rs", "SRC", false));
        assert!(!scope_matches("src2/a.rs", "SRC", true));
        assert!(!scope_matches("srcs", "SRC", true));
        assert!(!scope_matches("src", "SRC/a", true));
        assert!(!scope_matches("\u{e9}a/x", "\u{c9}a", true));
    }

    #[test]
    fn a_literal_match_outranks_an_equally_similar_chunk() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        index.records.push(text_record(
            "a.rs",
            "fn parse_header() {}",
            vec![1.0, 0.0, 0.0],
        ));
        index.records.push(text_record(
            "b.rs",
            "fn unrelated() {}",
            vec![1.0, 0.0, 0.0],
        ));

        let hits = index.search_fused(&[1.0, 0.0, 0.0], &terms("parse_header"), &[], 2, None);
        assert_eq!(index.records[hits[0].record_idx].path, "a.rs");

        let plain = index.search_scoped(&[1.0, 0.0, 0.0], 2, None);
        assert!((plain[0].score - plain[1].score).abs() < 1e-6);
    }

    /// A literal match can sit below thousands of unrelated chunks in the dense
    /// ranking, so it has to arrive from the lexical arm.
    #[test]
    fn a_literal_match_survives_a_hostile_dense_ranking() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        index.records.push(text_record(
            "cache.rs",
            "fn evict_least_recently_used(cache) {}",
            vec![0.0, 0.0, 1.0],
        ));
        for i in 0..5_000 {
            index.records.push(text_record(
                &format!("noise/module_{i}.rs"),
                &format!("fn filler_{i}() {{}}"),
                vec![1.0, 0.0, 0.0],
            ));
        }

        let query = [1.0, 0.0, 0.0];
        let dense_only = index.search_scoped(&query, 10, None);
        assert!(
            !paths(&index, &dense_only).contains(&"cache.rs".to_string()),
            "the dense arm alone must not reach the literal match"
        );

        let fused = index.search_fused(&query, &terms("evict_least_recently_used"), &[], 10, None);
        assert_eq!(
            paths(&index, &fused)[0],
            "cache.rs",
            "the lexical arm must carry the literal match to the top"
        );
        assert_eq!(fused[0].score, 1.0, "full term coverage reports as certain");
    }

    /// Records that hold "needle" a different number of times, each with a
    /// vector that points the other way from its lexical rank, so that any
    /// vote the vectors cast shows in the order.
    fn needles(backend: Backend) -> Index {
        let mut index = Index::new(3, backend, "test".into());
        for (i, count) in [1, 4, 2, 3, 5].into_iter().enumerate() {
            let text = format!("{}{}", "needle ".repeat(count), "pad ".repeat(5 - count));
            let vector = vec![1.0 - i as f32 * 0.2, i as f32 * 0.2, 0.0];
            index
                .records
                .push(text_record(&format!("src/n{i}.rs"), &text, vector));
        }
        index
    }

    #[test]
    fn the_hash_backend_ranks_as_its_lexical_side() {
        let index = needles(Backend::Hash);
        let query = [1.0, 0.0, 0.0];
        let words = terms("needle");

        let by_words: Vec<usize> = index
            .lexical_ranking(&words, 5, None)
            .hits()
            .iter()
            .map(|h| h.record_idx)
            .collect();
        let found: Vec<usize> = index
            .search_fused(&query, &words, &[], 5, None)
            .iter()
            .map(|h| h.record_idx)
            .collect();
        assert_eq!(found, by_words);

        let with_a_model: Vec<usize> = needles(Backend::Fastembed)
            .search_fused(&query, &words, &[], 5, None)
            .iter()
            .map(|h| h.record_idx)
            .collect();
        assert_ne!(
            with_a_model, by_words,
            "the vectors must be able to move a model's ranking"
        );
    }

    /// The words may match fewer records than were asked for. The vectors
    /// then fill the rest, below every record that matched.
    #[test]
    fn the_hash_backend_fills_what_its_words_leave_short() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        index
            .records
            .push(text_record("src/far.rs", "needle", vec![0.0, 0.0, 1.0]));
        index
            .records
            .push(text_record("src/near.rs", "other", vec![1.0, 0.0, 0.0]));
        index
            .records
            .push(text_record("src/mid.rs", "another", vec![0.6, 0.8, 0.0]));

        let hits = index.search_fused(&[1.0, 0.0, 0.0], &terms("needle"), &[], 3, None);
        assert_eq!(
            paths(&index, &hits),
            ["src/far.rs", "src/near.rs", "src/mid.rs"]
        );
    }

    fn placed(path: &str, start: usize, end: usize, vector: Vec<f32>) -> Record {
        Record {
            start_line: start,
            end_line: end,
            ..text_record(path, path, vector)
        }
    }

    #[test]
    fn a_declaration_outranks_free_prose_that_matches_better() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        let mut prose = text_record("HISTORY.md", "get and post helpers", vec![1.0, 0.0, 0.0]);
        prose.symbol = None;
        let mut code = text_record("api.py", "def get(url)", vec![0.6, 0.8, 0.0]);
        code.symbol = Some(Symbol {
            kind: "fn".into(),
            name: "get".into(),
        });
        index.records.push(prose);
        index.records.push(code);

        let hits = index.search(&[1.0, 0.0, 0.0], 2);
        assert_eq!(
            index.records[hits[0].record_idx].path, "api.py",
            "the closer match is a changelog, and a code search is not for those"
        );
    }

    /// Every call site holds the name as fully as the definition does, and
    /// may be closer to the query, but the definition is what is asked for.
    #[test]
    fn the_record_declaring_a_name_outranks_those_using_it() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        for i in 0..3 {
            let mut caller = text_record(
                &format!("src/caller{i}.rs"),
                "fn caller() { quote_cost() }",
                vec![1.0, 0.0, 0.0],
            );
            caller.symbol = Some(Symbol {
                kind: "fn".into(),
                name: "caller".into(),
            });
            index.records.push(caller);
        }
        let mut defining = text_record(
            "src/road.rs",
            "fn preview() {} fn quote_cost() {}",
            vec![0.0, 1.0, 0.0],
        );
        let declare = |name: &str| Declaration {
            symbol: Symbol {
                kind: "fn".into(),
                name: name.into(),
            },
            start_line: 1,
            end_line: 1,
        };
        defining.symbol = Some(declare("preview").symbol);
        defining.declarations = vec![declare("preview"), declare("quote_cost")].into();
        index.records.push(defining);

        let query = "quote_cost";
        let names = crate::lexical::query_names(query);
        let hits = index.search_fused(&[1.0, 0.0, 0.0], &terms(query), &names, 4, None);
        assert_eq!(paths(&index, &hits)[0], "src/road.rs");
    }

    #[test]
    fn test_files_are_told_apart_by_their_path() {
        let test = |path: &str| text_record(path, "", vec![1.0]).is_test();
        for path in [
            "tests/cli.rs",
            "src/__tests__/load.ts",
            "pkg/router_test.go",
            "test_auth.py",
            "lib/session_spec.rb",
            "src/api.test.ts",
            "src/main/java/BoxTest.java",
            "src/Polly.Specs/Retry.cs",
            "src/RetryTests.cs",
            "src/Polly.Core.Tests/Retry.cs",
            "src/user-test.php",
            "src/UserSpec.scala",
        ] {
            assert!(test(path), "{path}");
        }
        for path in [
            "src/testing_utils.rs",
            "src/contest.py",
            "lib/attest.go",
            "src/auth.rs",
            "src/Contest.java",
            "src/Latest.cs",
            "src/Shortest.kt",
        ] {
            assert!(!test(path), "{path}");
        }
    }

    /// A test describes the behaviour in the question's words and calls the
    /// code by name, so it matches as well as the code does.
    #[test]
    fn tests_rank_below_code_unless_the_query_asks_for_them() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        let declared = |path: &str, vector: Vec<f32>| {
            let mut record = text_record(path, "redirect follow location", vector);
            record.symbol = Some(Symbol {
                kind: "fn".into(),
                name: "follow".into(),
            });
            record
        };
        index
            .records
            .push(declared("tests/test_redirects.py", vec![1.0, 0.0, 0.0]));
        index
            .records
            .push(declared("src/sessions.py", vec![0.8, 0.6, 0.0]));

        let first = |query: &str| {
            let hits = index.search_fused(&[1.0, 0.0, 0.0], &terms(query), &[], 2, None);
            paths(&index, &hits)[0].clone()
        };
        assert_eq!(first("follow redirect location"), "src/sessions.py");
        assert_eq!(
            first("test that follows a redirect"),
            "tests/test_redirects.py"
        );
    }

    #[test]
    fn the_noise_floor_is_the_second_closest_unrelated_match() {
        let mut index = sample_index();
        index.measure_noise_floor(&[
            vec![0.9, 0.1, 0.0],
            vec![0.0, 0.6, 0.0],
            vec![0.0, 0.0, 0.3],
        ]);
        let floor = index.noise_floor.unwrap();
        assert!((floor - 0.6).abs() < 0.02, "{floor}");
    }

    /// Ranking and score answer different questions, but a score that rose
    /// down the list would make a threshold drop a hit and keep the one below.
    #[test]
    fn scores_fall_with_rank_and_start_from_the_noise_floor() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        let mut prose = text_record("NOTES.md", "unrelated", vec![1.0, 0.0, 0.0]);
        prose.symbol = None;
        let mut code = text_record("a.rs", "unrelated", vec![0.6, 0.8, 0.0]);
        code.symbol = Some(Symbol {
            kind: "fn".into(),
            name: "a".into(),
        });
        index.records.push(prose);
        index.records.push(code);
        index.noise_floor = Some(0.5);

        let hits = index.search(&[1.0, 0.0, 0.0], 2);
        assert_eq!(paths(&index, &hits), ["a.rs", "NOTES.md"]);
        assert!((hits[0].score - 0.2).abs() < 0.02, "{}", hits[0].score);
        assert!(hits[1].score <= hits[0].score);
    }

    /// Two copies of one chunk can put the second closest match at a cosine of
    /// one, so the floor reaches one. The score must still be a number.
    #[test]
    fn a_noise_floor_of_one_keeps_every_score_a_number() {
        for cosine in [0.0, 0.5, 1.0] {
            let score = reported_score(cosine, 1.0);
            assert!(score.is_finite() && (0.0..=1.0).contains(&score), "{score}");
        }
    }

    /// A function too large for one chunk is cut into pieces that all carry
    /// its name. One place in the results is enough for it.
    #[test]
    fn the_pieces_of_one_declaration_take_one_place() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        for (start, vector) in [(1, vec![1.0, 0.0, 0.0]), (41, vec![0.9, 0.1, 0.0])] {
            let mut piece = placed("big.rs", start, start + 39, vector);
            piece.symbol = Some(Symbol {
                kind: "fn".into(),
                name: "resolve".into(),
            });
            index.records.push(piece);
        }
        let mut other = placed("small.rs", 1, 5, vec![0.5, 0.5, 0.0]);
        other.symbol = Some(Symbol {
            kind: "fn".into(),
            name: "other".into(),
        });
        index.records.push(other);

        let hits = index.search(&[1.0, 0.0, 0.0], 2);
        assert_eq!(paths(&index, &hits), ["big.rs", "small.rs"]);
    }

    /// A file can declare one name twice, as an overload does. Two such
    /// declarations, each too long for a chunk, are two places, although all
    /// four pieces carry the same name and only the first piece of each
    /// carries the declaration it belongs to.
    #[test]
    fn two_long_declarations_of_one_name_in_one_file_are_two_places() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        let symbol = Symbol {
            kind: "fn".into(),
            name: "Loader::load".into(),
        };
        for (start, end, vector, declared) in [
            (1, 40, vec![1.0, 0.0, 0.0], Some((1, 73))),
            (41, 73, vec![0.95, 0.05, 0.0], None),
            (75, 114, vec![0.9, 0.1, 0.0], Some((75, 146))),
            (115, 146, vec![0.85, 0.15, 0.0], None),
        ] {
            let mut piece = placed("Loader.java", start, end, vector);
            piece.symbol = Some(symbol.clone());
            if let Some((from, to)) = declared {
                piece.declarations = vec![Declaration {
                    symbol: symbol.clone(),
                    start_line: from,
                    end_line: to,
                }]
                .into();
            }
            index.records.push(piece);
        }

        let hits = index.search(&[1.0, 0.0, 0.0], 5);
        let lines: Vec<usize> = hits
            .iter()
            .map(|h| index.records[h.record_idx].start_line)
            .collect();
        assert_eq!(lines, [1, 75]);
    }

    /// A type and its `impl` blocks share a name but are separate places.
    #[test]
    fn a_type_and_its_impl_are_two_places() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        for (start, kind, vector) in [
            (1, "struct", vec![1.0, 0.0, 0.0]),
            (50, "impl", vec![0.9, 0.1, 0.0]),
        ] {
            let mut record = placed("config.rs", start, start + 10, vector);
            let symbol = Symbol {
                kind: kind.into(),
                name: "Config".into(),
            };
            record.declarations = vec![Declaration {
                symbol: symbol.clone(),
                start_line: start,
                end_line: start + 10,
            }]
            .into();
            record.symbol = Some(symbol);
            index.records.push(record);
        }

        let hits = index.search(&[1.0, 0.0, 0.0], 2);
        assert_eq!(hits.len(), 2);
    }

    #[test]
    fn a_literal_match_outside_code_outranks_declarations_lacking_it() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        index.records.push(text_record(
            ".github/workflows/ci.yml",
            "- uses: Swatinem/rust-cache@v2",
            vec![0.0, 0.0, 1.0],
        ));
        for i in 0..5 {
            let mut code = text_record(
                &format!("src/m{i}.rs"),
                "fn cache() {}",
                vec![1.0, 0.0, 0.0],
            );
            code.symbol = Some(Symbol {
                kind: "fn".into(),
                name: "cache".into(),
            });
            index.records.push(code);
        }

        let hits = index.search_fused(&[1.0, 0.0, 0.0], &terms("Swatinem"), &[], 3, None);
        assert_eq!(paths(&index, &hits)[0], ".github/workflows/ci.yml");
    }

    /// Prose ranks below code but is not dropped: without declarations (no
    /// parser for the language) it is all there is.
    #[test]
    fn prose_still_fills_the_results_when_there_is_no_code() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        for i in 0..4 {
            let mut record = text_record(
                "notes.md",
                "retry backoff",
                vec![1.0 - i as f32 * 0.1, 0.0, 0.0],
            );
            record.symbol = None;
            record.start_line = i * 10 + 1;
            record.end_line = i * 10 + 5;
            index.records.push(record);
        }

        assert_eq!(index.search(&[1.0, 0.0, 0.0], 3).len(), 3);
    }

    #[test]
    fn a_heading_is_prose_for_ranking_and_never_one_piece_of_another() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        let mut docs = text_record("notes.md", "retry backoff", vec![1.0, 0.0, 0.0]);
        docs.symbol = Some(Symbol::heading("Retry".into()));
        let mut code = text_record("src/retry.rs", "retry backoff", vec![0.9, 0.1, 0.0]);
        code.symbol = Some(Symbol {
            kind: "fn".into(),
            name: "retry".into(),
        });
        index.records.push(docs);
        index.records.push(code);
        let hits = index.search(&[1.0, 0.0, 0.0], 2);
        assert_eq!(paths(&index, &hits), ["src/retry.rs", "notes.md"]);

        let mut index = Index::new(3, Backend::Hash, "test".into());
        for i in 0..2 {
            let mut piece =
                text_record("notes.md", "retry backoff", vec![1.0 - i as f32, 0.0, 0.0]);
            piece.symbol = Some(Symbol::heading("Retry".into()));
            piece.start_line = i * 10 + 1;
            piece.end_line = i * 10 + 5;
            index.records.push(piece);
        }
        assert_eq!(index.search(&[1.0, 0.0, 0.0], 2).len(), 2);
    }

    #[test]
    fn two_records_describing_the_same_lines_yield_one_result() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        index
            .records
            .push(placed("a.rs", 1, 10, vec![1.0, 0.0, 0.0]));
        index
            .records
            .push(placed("a.rs", 8, 15, vec![0.9, 0.1, 0.0]));
        index
            .records
            .push(placed("a.rs", 20, 30, vec![0.8, 0.2, 0.0]));

        let hits = index.search(&[1.0, 0.0, 0.0], 10);
        assert_eq!(hits.len(), 2, "the overlapping pair collapses into one");
        assert_eq!(index.records[hits[0].record_idx].start_line, 1);
        assert_eq!(index.records[hits[1].record_idx].start_line, 20);
    }

    #[test]
    fn the_same_lines_in_different_files_are_both_kept() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        index
            .records
            .push(placed("a.rs", 1, 10, vec![1.0, 0.0, 0.0]));
        index
            .records
            .push(placed("b.rs", 1, 10, vec![0.9, 0.1, 0.0]));

        assert_eq!(index.search(&[1.0, 0.0, 0.0], 10).len(), 2);
    }

    /// Duplicates are collapsed before the cut to `k`, not after.
    #[test]
    fn a_full_set_of_results_survives_the_duplicates() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        for i in 0..10 {
            let line = i * 10 + 1;
            let vector = vec![1.0 - i as f32 * 0.01, 0.0, 0.0];
            index
                .records
                .push(placed("a.rs", line, line + 5, vector.clone()));
            index.records.push(placed("a.rs", line, line + 5, vector));
        }

        assert_eq!(index.search(&[1.0, 0.0, 0.0], 5).len(), 5);
    }

    #[test]
    fn a_query_with_no_indexable_terms_falls_back_to_pure_similarity() {
        let index = sample_index();
        let hits = index.search_fused(&[0.9, 0.1, 0.0], &terms("a b c"), &[], 2, None);
        assert_eq!(index.records[hits[0].record_idx].path, "x.rs");
    }

    #[test]
    fn search_ranks_nearest_first() {
        let index = sample_index();
        let hits = index.search(&[0.9, 0.1, 0.0], 2);
        assert_eq!(hits.len(), 2);
        assert_eq!(index.records[hits[0].record_idx].path, "x.rs");
        assert!(hits[0].score >= hits[1].score);
    }

    #[test]
    fn search_truncates_to_k() {
        let index = sample_index();
        assert_eq!(index.search(&[1.0, 0.0, 0.0], 1).len(), 1);
    }

    /// `k` comes from `-k` or an MCP client. A huge value must return what
    /// exists, not abort on a capacity overflow.
    #[test]
    fn a_k_larger_than_the_index_returns_everything_it_has() {
        let index = sample_index();
        assert_eq!(index.search(&[1.0, 0.0, 0.0], usize::MAX).len(), 3);
    }

    #[test]
    fn keeps_the_best_k_in_order_without_sorting_the_rest() {
        let scores = [0.3, 0.9, 0.1, 0.7, 0.5, 0.8, 0.2];
        let hits = || -> Vec<Hit> {
            scores
                .iter()
                .enumerate()
                .map(|(record_idx, &score)| Hit { score, record_idx })
                .collect()
        };
        let kept = |k: usize| {
            let mut scored = hits();
            sort_and_truncate(&mut scored, k, &[]);
            scored.iter().map(|h| h.score).collect::<Vec<f32>>()
        };
        assert_eq!(kept(3), vec![0.9, 0.8, 0.7]);
        assert_eq!(kept(1), vec![0.9]);
        assert_eq!(kept(7), vec![0.9, 0.8, 0.7, 0.5, 0.3, 0.2, 0.1]);
        assert_eq!(kept(50), kept(7));
        assert!(kept(0).is_empty());
    }

    #[test]
    fn round_trips_through_disk() {
        let dir = TempDir::new();
        let path = dir.path().join(".ripsem/index.bin");
        let index = sample_index();
        index.save(&path).unwrap();

        let loaded = Index::load(&path).unwrap();
        assert_eq!(loaded.dims, 3);
        assert_eq!(loaded.records.len(), 3);
        assert_eq!(loaded.records[1].path, "y.rs");
    }

    /// Files in an order that is not the walk's, one path twice in separate
    /// runs, text that is not ASCII, and records with and without symbols.
    fn varied_index() -> Index {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        index.noise_floor = Some(0.25);
        index.embedded_since_floor = 7;
        index.ann = Some(vec![1, 2, 3]);
        for (i, (path, text)) in [
            ("src/a.rs", "fn caf\u{e9}() {}"),
            ("src/a.rs", "fn second() {}"),
            (
                "docs/b.md",
                "\u{43f}\u{440}\u{438}\u{432}\u{435}\u{442} world",
            ),
            ("src/a.rs", ""),
            ("c.rs", "fn c() {}"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut record = placed(path, i + 1, i + 3, vec![1.0 - i as f32 / 5.0, 0.5, 0.25]);
            record.snippet = text.into();
            record.terms = TermVector::new(text, path, None);
            record.file_hash = if i == 3 { 99 } else { path.len() as u64 };
            record.text_hash = i as u64 * 31;
            if i % 2 == 0 {
                let symbol = Symbol {
                    kind: "fn".into(),
                    name: format!("item{i}"),
                };
                record.declarations = vec![Declaration {
                    symbol: symbol.clone(),
                    start_line: i + 1,
                    end_line: i + 2,
                }]
                .into();
                record.symbol = Some(symbol);
            }
            index.records.push(record);
        }
        index
    }

    fn assert_same(a: &Index, b: &Index) {
        assert_eq!(format!("{a:?}"), format!("{b:?}"));
        for (x, y) in a.records.iter().zip(&b.records) {
            assert_eq!(x.terms.length(), y.terms.length());
            assert_eq!(x.vector.scale, y.vector.scale);
        }
    }

    #[test]
    fn every_field_of_every_record_survives_the_columns() {
        let dir = TempDir::new();
        let path = dir.path().join("index.bin");
        let index = varied_index();
        index.save(&path).unwrap();
        let loaded = Index::load(&path).unwrap();
        assert_same(&index, &loaded);
        assert_eq!(
            loaded.records[2].snippet,
            "\u{43f}\u{440}\u{438}\u{432}\u{435}\u{442} world"
        );
        assert_eq!(loaded.records[3].path, "src/a.rs");
        assert_eq!(loaded.records[3].file_hash, 99);
        let second = crate::lexical::query_terms("second");
        assert_eq!(loaded.records[0].terms.presence(&second), 0);
        assert_ne!(loaded.records[1].terms.presence(&second), 0);
    }

    /// An index built before the columns, which a large repository would take
    /// minutes to embed again, keeps loading, and its next save is current.
    #[test]
    fn an_index_in_the_previous_format_still_loads() {
        let index = varied_index();
        let old = bitcode::encode(&legacy::Index::from(&index));
        let mut loaded = Index::decode(&with_header(LEGACY_VERSION, &old)).unwrap();
        assert!(std::mem::take(&mut loaded.outdated));
        assert_same(&index, &loaded);

        let dir = TempDir::new();
        let path = dir.path().join("index.bin");
        loaded.save(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes[MAGIC.len()..][..4], FORMAT_VERSION.to_le_bytes());
        assert_same(&index, &Index::load(&path).unwrap());
    }

    #[test]
    fn a_vector_of_the_wrong_length_is_not_saved() {
        let mut index = sample_index();
        index.records[1].vector = quant::quantize(&[1.0, 0.0]);
        let dir = TempDir::new();
        let err = index.save(&dir.path().join("index.bin")).unwrap_err();
        assert!(err.to_string().contains("vector values"), "got: {err}");
        assert!(!dir.path().join("index.bin").exists());
    }

    #[test]
    fn save_replaces_without_leaving_a_temp_file() {
        let dir = TempDir::new();
        let path = dir.path().join(".ripsem/index.bin");
        sample_index().save(&path).unwrap();
        sample_index().save(&path).unwrap();
        assert!(Index::load(&path).is_ok());
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["index.bin"]);
    }

    #[test]
    fn a_failed_save_leaves_no_temp_file() {
        let dir = TempDir::new();
        let path = dir.path().join("index.bin");
        std::fs::create_dir(&path).unwrap();
        assert!(sample_index().save(&path).is_err());
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["index.bin"]);
    }

    fn with_header(version: u32, body: &[u8]) -> Vec<u8> {
        [MAGIC.as_slice(), &version.to_le_bytes(), body].concat()
    }

    #[test]
    fn a_version_other_than_this_one_says_which_side_it_is_on() {
        let body = sample_index().encode_body().unwrap();
        let err = |version| {
            Index::decode(&with_header(version, &body))
                .unwrap_err()
                .to_string()
        };
        assert!(err(LEGACY_VERSION - 1).contains("older ripsem"));
        assert!(err(FORMAT_VERSION + 1).contains("newer ripsem"));
        assert!(Index::decode(&with_header(FORMAT_VERSION, &body)).is_ok());
    }

    /// An empty index as ripsem wrote it before the header: bincode's legacy
    /// layout of format version 6, 3 dims, model "test", no records, no graph.
    #[test]
    fn an_index_from_before_the_header_is_reported_as_older() {
        let mut headerless = Vec::new();
        headerless.extend_from_slice(&6u32.to_le_bytes());
        headerless.extend_from_slice(&3u64.to_le_bytes());
        headerless.extend_from_slice(&4u64.to_le_bytes());
        headerless.extend_from_slice(b"test");
        headerless.extend_from_slice(&0u64.to_le_bytes());
        headerless.push(0);

        let dir = TempDir::new();
        let path = dir.path().join(".ripsem/index.bin");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, headerless).unwrap();
        let err = Index::load(&path).unwrap_err().to_string();
        assert!(err.contains("from an older ripsem"), "got: {err}");
        assert!(err.contains("index --force"), "got: {err}");
    }

    #[test]
    fn a_cut_short_header_or_body_is_corrupt() {
        let err = Index::decode(&MAGIC[..]).unwrap_err().to_string();
        assert!(err.contains("unreadable or corrupt"), "got: {err}");
        let err = Index::decode(&with_header(FORMAT_VERSION, b"\x01"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("unreadable or corrupt"), "got: {err}");
    }

    /// A seeded xorshift, so every mutation below is the same on every run.
    struct Xorshift(u64);

    impl Xorshift {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// Loads `bytes` and, when that works, searches the result. A corrupt file
    /// may fail to load; what it must not do is panic or allocate by a length
    /// it read from the file.
    fn decodes_or_fails_cleanly(bytes: &[u8]) {
        if let Ok(index) = Index::decode(bytes) {
            let terms = crate::lexical::query_terms("second retry");
            let _ = index.search_fused(&[0.5, 0.25, 0.75], &terms, &[], 5, None);
        }
    }

    /// Every prefix, a few thousand random byte changes, and every 4- and
    /// 8-byte field of the body set to a huge value.
    fn fuzz_file(version: u32, body: &[u8], seed: u64) {
        let base = with_header(version, body);
        for cut in 0..base.len() {
            decodes_or_fails_cleanly(&base[..cut]);
        }
        let mut rng = Xorshift(seed);
        for _ in 0..1000 {
            let mut bytes = base.clone();
            for _ in 0..1 + rng.below(4) {
                let at = rng.below(bytes.len());
                bytes[at] = rng.next() as u8;
            }
            decodes_or_fails_cleanly(&bytes);
        }
        let start = MAGIC.len() + 4;
        for at in start..base.len().saturating_sub(3) {
            for value in [u32::MAX, 1 << 30] {
                let mut bytes = base.clone();
                bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
                decodes_or_fails_cleanly(&bytes);
            }
        }
        for at in start..base.len().saturating_sub(7) {
            let mut bytes = base.clone();
            bytes[at..at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
            decodes_or_fails_cleanly(&bytes);
        }
    }

    #[test]
    fn a_corrupt_column_file_never_panics_or_over_allocates() {
        let body = varied_index().encode_body().unwrap();
        fuzz_file(FORMAT_VERSION, &body, 0x9e37_79b9_7f4a_7c15);
    }

    #[test]
    fn a_corrupt_previous_format_file_never_panics_or_over_allocates() {
        let body = bitcode::encode(&legacy::Index::from(&varied_index()));
        fuzz_file(LEGACY_VERSION, &body, 0x2545_f491_4f6c_dd1d);
    }

    /// An index that ripsem itself wrote for a few dozen files, with the
    /// graph a test build adds, as the bytes of `index.bin`.
    fn real_index_file() -> Vec<u8> {
        let dir = TempDir::new();
        for i in 0..40 {
            dir.write(
                &format!("src/m{i}.rs"),
                &format!(
                    "/// caf\u{e9} \u{43f}\u{440}\u{438}\u{432}\u{435}\u{442} {i}\nfn handler_{i}(x: u32) -> u32 {{\n    x + {i}\n}}\n\nfn other_{i}() {{ handler_{i}(1); }}\n"
                ),
            );
        }
        let config = crate::config::Config {
            root: dir.path().to_path_buf(),
            backend: Backend::Hash,
            ..Default::default()
        };
        crate::pipeline::index_repo(&config, false).unwrap();
        std::fs::read(config.index_path()).unwrap()
    }

    /// Loads `bytes` as a file and, when that works, asks the index everything
    /// a command asks it.
    fn used_cleanly(path: &Path, bytes: &[u8]) {
        std::fs::write(path, bytes).unwrap();
        let Ok(index) = Index::load(path) else {
            return;
        };
        let dims = index.records.first().map_or(384, |r| r.vector.len());
        let query = vec![0.1f32; dims];
        let terms = crate::lexical::query_terms("handler other caf\u{e9}");
        let names = crate::lexical::query_names("handler");
        let _ = index.search_fused(&query, &terms, &names, 10, None);
        let _ = index.search_scoped(&query, 5, Some(&Scope::under("src")));
        let _ = index.similar(&query, 5, |_| false, None);
        let _ = index.lexical_ranking(&terms, 10, None);
        let _ = index.file_hashes();
        let _ = index.built_with();
    }

    #[test]
    fn a_mutated_real_index_file_never_panics_or_over_allocates() {
        let base = real_index_file();
        assert!(base.len() > 1000, "{}", base.len());
        let dir = TempDir::new();
        let path = dir.path().join("index.bin");
        used_cleanly(&path, &base);
        used_cleanly(&path, &[]);
        used_cleanly(&path, b"ripsen\x0c\0\0\0");
        used_cleanly(&path, &[0u8; 64]);
        used_cleanly(&path, &base[..MAGIC.len() + 2]);
        let mut rng = Xorshift(0x5851_f42d_4c95_7f2d);
        for _ in 0..80 {
            used_cleanly(&path, &base[..rng.below(base.len())]);
        }
        for _ in 0..400 {
            let mut bytes = base.clone();
            for _ in 0..1 + rng.below(3) {
                let at = rng.below(bytes.len());
                bytes[at] ^= 1 << rng.below(8);
            }
            used_cleanly(&path, &bytes);
        }
        for _ in 0..200 {
            let mut bytes = base.clone();
            let at = rng.below(bytes.len() - 8);
            match rng.below(3) {
                0 => bytes[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes()),
                1 => bytes[at..at + 8].copy_from_slice(&u64::MAX.to_le_bytes()),
                _ => bytes[at..at + 4].copy_from_slice(&(1u32 << 30).to_le_bytes()),
            }
            used_cleanly(&path, &bytes);
        }
    }

    /// The header cannot tell one bitcode release from another, so a change in
    /// the bytes has to come with a new FORMAT_VERSION and fails here until it
    /// does. Update both together.
    #[test]
    fn the_encoding_is_pinned_to_the_format_version() {
        let bytes = sample_index().encode_body().unwrap();
        assert_eq!(
            (FORMAT_VERSION, crate::fingerprint::content_hash(&bytes)),
            (12, 0xbaf5_6623_858a_ea1c)
        );
    }

    #[test]
    fn corrupt_index_reports_a_decode_error_not_old_format() {
        let dir = TempDir::new();
        let path = dir.path().join(".ripsem/index.bin");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, [0xde, 0xad, 0xbe, 0xef, 0x00, 0xff, 0x42, 0x13]).unwrap();

        let err = Index::load(&path).unwrap_err().to_string();
        assert!(err.contains("unreadable or corrupt"), "got: {err}");
        assert!(!err.contains("from an older ripsem"), "got: {err}");
    }

    #[test]
    fn answers_only_queries_from_the_same_backend_and_model() {
        let index = sample_index();
        assert!(index.built_for(Backend::Hash, "test"));
        assert!(!index.built_for(Backend::Fastembed, "test"));
        assert!(!index.built_for(Backend::Hash, "other"));
    }

    /// Saves from several threads of one process at once, as the MCP server
    /// does when its watcher and a search both refresh the index. Each save
    /// writes its own temporary file, so none renames another's away.
    #[test]
    fn concurrent_saves_in_one_process_do_not_share_a_temporary_file() {
        let dir = TempDir::new();
        let path = dir.path().join(".ripsem/index.bin");
        let index = std::sync::Arc::new(Index::new(2, Backend::Hash, "hash".into()));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let (index, path) = (std::sync::Arc::clone(&index), path.clone());
                std::thread::spawn(move || {
                    for _ in 0..25 {
                        index.save(&path).unwrap();
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        assert!(Index::load(&path).is_ok());
    }

    #[test]
    fn save_removes_only_the_old_temporary_files_of_a_killed_save() {
        let dir = TempDir::new();
        let path = dir.path().join("index.bin");
        let long_ago = std::time::SystemTime::now() - Duration::from_secs(3 * 60 * 60);
        let killed = dir.path().join("index.bin.4242.7.tmp");
        let running = dir.path().join("index.bin.4243.0.tmp");
        let other = dir.path().join("index.bin.notes.tmp");
        for file in [&killed, &other] {
            std::fs::write(file, "partial").unwrap();
            std::fs::File::options()
                .write(true)
                .open(file)
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }
        std::fs::write(&running, "partial").unwrap();
        Index::new(2, Backend::Hash, "hash".into())
            .save(&path)
            .unwrap();
        assert!(!killed.exists());
        assert!(running.exists());
        assert!(other.exists());
        assert!(path.exists());
    }

    #[test]
    fn file_hashes_map_every_path() {
        let mut index = sample_index();
        index.records[0].file_hash = 42;
        let hashes = index.file_hashes();
        assert_eq!(hashes.get("x.rs"), Some(&42));
        assert_eq!(hashes.len(), 3);
    }

    #[test]
    fn file_hashes_keep_the_last_hash_of_a_path_whose_chunks_do_not_follow_each_other() {
        let mut index = Index::new(3, Backend::Hash, "test".into());
        for (path, hash) in [("a.rs", 1), ("a.rs", 4), ("b.rs", 2), ("a.rs", 3)] {
            let mut chunk = record(path, vec![1.0, 0.0, 0.0]);
            chunk.file_hash = hash;
            index.records.push(chunk);
        }
        let hashes = index.file_hashes();
        assert_eq!(hashes.len(), 2);
        assert_eq!(hashes["a.rs"], 3);
        assert_eq!(hashes["b.rs"], 2);
    }

    /// Run: cargo test --release bench_fused_search -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_fused_search() {
        const RECORDS: usize = 20_000;
        const DIMS: usize = 64;
        const QUERIES: usize = 50;

        struct Lcg(u64);
        impl Lcg {
            fn next(&mut self) -> u64 {
                self.0 = self
                    .0
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                self.0
            }
            fn next_signed_f32(&mut self) -> f32 {
                (self.next() >> 32) as f32 / u32::MAX as f32 * 2.0 - 1.0
            }
        }

        let mut rng = Lcg(0xdeadbeef_cafebabe);
        let mut index = Index::new(DIMS, Backend::Hash, "bench".into());
        for i in 0..RECORDS {
            let vector: Vec<f32> = (0..DIMS).map(|_| rng.next_signed_f32()).collect();
            let path = format!("src/module_{}.rs", i % 200);
            let snippet = format!(
                "fn handle_request_{i}(request) {{ let parsed = parse_body(request); \
                 let session = lookup_session(parsed.token); respond(session) }}"
            );
            index.records.push(text_record(&path, &snippet, vector));
        }

        let queries: Vec<(Vec<f32>, Vec<TermHash>)> = (0..QUERIES)
            .map(|i| {
                let vector: Vec<f32> = (0..DIMS).map(|_| rng.next_signed_f32()).collect();
                (
                    vector,
                    terms(&format!("handle_request_{} lookup_session token", i * 7)),
                )
            })
            .collect();

        let _ = index.search_fused(&queries[0].0, &queries[0].1, &[], 20, None);

        let start = std::time::Instant::now();
        for (vector, query_terms) in &queries {
            let _ = index.search_fused(vector, query_terms, &[], 20, None);
        }
        let elapsed = start.elapsed();
        println!(
            "bench_fused_search: {RECORDS} records, {QUERIES} queries → {:.2?} total ({:.2?}/query)",
            elapsed,
            elapsed / QUERIES as u32
        );
    }
}
