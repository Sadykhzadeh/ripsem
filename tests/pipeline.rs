use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ripsem::config::{Backend, Config};
use ripsem::pipeline;
use ripsem::scope::Scope;

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("ripsem-it-{}-{}", std::process::id(), n));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn write(&self, rel: &str, contents: &str) {
        std::fs::write(self.path.join(rel), contents).unwrap();
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn config_for(root: &Path) -> Config {
    Config {
        backend: Backend::Hash,
        root: root.to_path_buf(),
        ..Default::default()
    }
}

#[test]
fn indexes_and_searches_by_overlapping_terms() {
    let dir = TempDir::new();
    dir.write(
        "auth.rs",
        "fn authenticate(user) { verify password create session token logout }",
    );
    dir.write(
        "math.rs",
        "fn add(a, b) { return arithmetic sum product divide remainder }",
    );
    let config = config_for(&dir.path);

    let stats = pipeline::index_repo(&config, false).unwrap();
    assert_eq!(stats.files, 2);
    assert_eq!(stats.embedded, 2);
    assert_eq!(stats.reused, 0);

    let hits = pipeline::search(&config, "verify password session token", 5).unwrap();
    assert!(!hits.is_empty());
    assert_eq!(hits[0].path, "auth.rs");
}

#[test]
fn indexes_correctly_across_embedding_batches() {
    let dir = TempDir::new();
    // Each file is 32 windows of 40 lines, so 140 of them queue more chunks
    // than one embedding window holds.
    for file in 0..140 {
        let mut body = String::new();
        for i in 0..1000 {
            if file == 120 && i == 500 {
                body.push_str("zebraquux singular beacon token\n");
            } else {
                body.push_str(&format!("filler row {i}\n"));
            }
        }
        dir.write(&format!("part{file}.txt"), &body);
    }
    let config = config_for(&dir.path);

    let stats = pipeline::index_repo(&config, false).unwrap();
    assert!(stats.chunks > 4096, "{} chunks", stats.chunks);

    let hits = pipeline::search(&config, "zebraquux singular beacon", 5).unwrap();
    assert_eq!(hits[0].path, "part120.txt");
    assert!(hits[0].start_line <= 501 && hits[0].end_line >= 501);
}

/// Chunks are embedded shortest first and stored in walk order, so a slip
/// in putting the vectors back would give a record somebody else's vector.
/// The hash backend is deterministic, so each record's vector can be checked
/// against its own text.
#[test]
fn every_record_keeps_its_own_vector_when_embedded_out_of_order() {
    use ripsem::embed::Embedder;
    use ripsem::embed::hashing::HashEmbedder;
    use ripsem::index::Index;

    let dir = TempDir::new();
    for i in 0..50 {
        let words: Vec<String> = (0..(i * 7 % 23 + 1))
            .map(|w| format!("word{i}x{w}"))
            .collect();
        dir.write(&format!("f{i}.rs"), &words.join(" "));
    }
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let embedder = HashEmbedder::new(config.dims());
    let index = Index::load(&config.index_path()).unwrap();
    assert_eq!(index.records.len(), 50);
    for record in &index.records {
        let input = ripsem::embed::document_input(&record.path, None, &record.snippet);
        let own = embedder.embed_query(&input).unwrap();
        let similarity = ripsem::quant::dot(&record.vector, &own);
        assert!(similarity > 0.99, "{} got {similarity}", record.path);
    }
}

#[test]
fn files_cut_in_parallel_keep_their_records_across_batches() {
    let dir = TempDir::new();
    let count = 600;
    for i in 0..count {
        dir.write(
            &format!("file{i}.rs"),
            &format!("fn handler_{i}() {{ marker_{i} }}\n"),
        );
    }
    let config = config_for(&dir.path);

    let stats = pipeline::index_repo(&config, false).unwrap();
    assert_eq!(
        (stats.files, stats.embedded, stats.chunks),
        (count, count, count)
    );
    for i in [0, 255, 256, 257, count - 1] {
        let hits = pipeline::search(&config, &format!("marker_{i}"), 1).unwrap();
        assert_eq!(hits[0].path, format!("file{i}.rs"));
    }

    dir.write("file300.rs", "fn handler_300() { renamed_marker }\n");
    let stats = pipeline::index_repo(&config, false).unwrap();
    assert_eq!((stats.embedded, stats.reused), (1, count - 1));
    let hits = pipeline::search(&config, "renamed_marker", 1).unwrap();
    assert_eq!(hits[0].path, "file300.rs");
}

#[test]
fn unchanged_files_are_reused_on_reindex() {
    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie delta echo foxtrot");
    dir.write("b.rs", "golf hotel india juliet kilo lima");
    let config = config_for(&dir.path);

    let first = pipeline::index_repo(&config, false).unwrap();
    assert_eq!(first.embedded, 2);

    dir.write(
        "a.rs",
        "alpha bravo charlie delta echo foxtrot mike november",
    );
    let second = pipeline::index_repo(&config, false).unwrap();
    assert_eq!(second.embedded, 1);
    assert_eq!(second.reused, 1);
}

/// A backend this build cannot load stands in for the model here: if a
/// reindex with nothing to embed still built the embedder, it would fail.
#[cfg(not(feature = "fastembed"))]
#[test]
fn a_reindex_with_nothing_to_embed_never_loads_the_model() {
    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie delta echo foxtrot");
    dir.write("b.rs", "golf hotel india juliet kilo lima");
    let mut config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();
    // Records are reused only for the backend that embedded them.
    let mut index = ripsem::index::Index::load(&config.index_path()).unwrap();
    index.backend = Backend::Fastembed;
    index.save(&config.index_path()).unwrap();

    config.backend = Backend::Fastembed;
    let unchanged = pipeline::index_repo(&config, false).unwrap();
    assert_eq!(unchanged.embedded, 0);

    std::fs::remove_file(dir.path.join("b.rs")).unwrap();
    let removed = pipeline::index_repo(&config, false).unwrap();
    assert_eq!(removed.chunks, 1);

    dir.write("a.rs", "alpha bravo charlie delta echo foxtrot mike");
    let err = pipeline::index_repo(&config, false).unwrap_err();
    assert!(err.to_string().contains("fastembed"), "got: {err}");
}

fn modified(path: &Path) -> std::time::SystemTime {
    std::fs::metadata(path).unwrap().modified().unwrap()
}

/// Gives the index a modification time long past, so the write after it leaves
/// a different one, whatever the clock the file system keeps the times from.
fn stamp_index(path: &Path) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000))
        .unwrap();
}

/// A running server re-reads the index whenever its mtime moves, and the
/// graph is rebuilt whenever the file is written, so an unchanged tree has to
/// leave the file alone. A removal has to reach it all the same. The index is
/// stamped as old first, so a rewrite shows as a new time.
#[test]
fn an_unchanged_tree_leaves_the_index_file_alone() {
    use ripsem::index::Index;

    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie delta echo foxtrot");
    dir.write("b.rs", "golf hotel india juliet kilo lima");
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();
    stamp_index(&config.index_path());
    let written = modified(&config.index_path());

    let again = pipeline::index_repo(&config, false).unwrap();
    assert_eq!(again.reused, 2);
    assert_eq!(again.chunks, 2);
    assert_eq!(modified(&config.index_path()), written);

    std::fs::remove_file(dir.path.join("b.rs")).unwrap();
    pipeline::index_repo(&config, false).unwrap();
    assert_ne!(modified(&config.index_path()), written);
    let on_disk = Index::load(&config.index_path()).unwrap();
    assert!(on_disk.records.iter().all(|r| r.path == "a.rs"));
}

#[test]
fn a_file_with_nothing_in_it_does_not_hide_a_change() {
    use ripsem::index::Index;

    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie delta echo foxtrot");
    dir.write("blank.rs", "\n\n");
    dir.write("c.rs", "golf hotel india juliet kilo lima");
    // Files written just before a walk are racy and are read again once they
    // age past the margin, which re-saves the index; backdate them so the
    // unchanged run is the one that is checked.
    for name in ["a.rs", "blank.rs", "c.rs"] {
        std::fs::File::options()
            .write(true)
            .open(dir.path.join(name))
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
            .unwrap();
    }
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();
    stamp_index(&config.index_path());
    let written = modified(&config.index_path());
    let paths = |index: Index| -> Vec<String> {
        let mut paths: Vec<String> = index
            .records
            .into_iter()
            .map(|r| r.path.to_string())
            .collect();
        paths.sort();
        paths.dedup();
        paths
    };

    let again = pipeline::index_repo(&config, false).unwrap();
    assert_eq!((again.reused, again.embedded, again.chunks), (2, 0, 2));
    assert_eq!(modified(&config.index_path()), written);

    dir.write("blank.rs", "mike november oscar papa quebec romeo");
    let filled = pipeline::index_repo(&config, false).unwrap();
    assert_eq!((filled.reused, filled.embedded, filled.chunks), (2, 1, 3));
    let on_disk = Index::load(&config.index_path()).unwrap();
    assert_eq!(paths(on_disk), ["a.rs", "blank.rs", "c.rs"]);

    dir.write("c.rs", "sierra tango uniform victor whiskey xray");
    let edited = pipeline::index_repo(&config, false).unwrap();
    assert_eq!((edited.reused, edited.embedded), (2, 1));

    dir.write("b.rs", "yankee zulu alpha bravo charlie delta");
    let added = pipeline::index_repo(&config, false).unwrap();
    assert_eq!((added.reused, added.embedded, added.chunks), (3, 1, 4));
    let on_disk = Index::load(&config.index_path()).unwrap();
    assert_eq!(paths(on_disk), ["a.rs", "b.rs", "blank.rs", "c.rs"]);

    let settled = pipeline::index_repo(&config, false).unwrap();
    assert_eq!((settled.reused, settled.embedded), (4, 0));
}

#[test]
fn a_reindex_with_nothing_to_do_still_writes_the_data_gitignore() {
    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie delta echo foxtrot");
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();
    let gitignore = config.data_dir().join(".gitignore");
    assert!(gitignore.exists());

    // A data directory that holds an index but no `.gitignore`.
    std::fs::remove_file(&gitignore).unwrap();
    let again = pipeline::index_repo(&config, false).unwrap();
    assert_eq!(again.reused, 1);
    assert!(gitignore.exists());
}

#[test]
fn switching_model_reembeds_without_force() {
    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie");
    dir.write("b.rs", "delta echo foxtrot");
    let mut config = config_for(&dir.path);

    pipeline::index_repo(&config, false).unwrap();

    config.model = "bge-base-en-v1.5".into();
    let after = pipeline::index_repo(&config, false).unwrap();
    assert_eq!(after.reused, 0);
    assert_eq!(after.embedded, 2);
}

#[test]
fn switching_to_the_code_model_reembeds_and_a_search_asks_for_a_rebuild() {
    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie");
    dir.write("b.rs", "delta echo foxtrot");
    let mut config = config_for(&dir.path);
    assert_eq!(config.dims(), 384);

    pipeline::index_repo(&config, false).unwrap();

    config.model = "jina-embeddings-v2-base-code".into();
    assert_eq!(config.dims(), 768);
    match pipeline::open(&config) {
        Ok(_) => panic!("an index from another model must not open"),
        Err(e) => assert!(e.to_string().contains("bge-small-en-v1.5"), "{e}"),
    }
    let after = pipeline::index_repo(&config, false).unwrap();
    assert_eq!((after.reused, after.embedded), (0, 2));
    assert_eq!(
        pipeline::open(&config).unwrap().model(),
        "jina-embeddings-v2-base-code"
    );
}

#[test]
fn scoped_search_limits_results_to_a_subdirectory() {
    let dir = TempDir::new();
    std::fs::create_dir_all(dir.path.join("src")).unwrap();
    std::fs::create_dir_all(dir.path.join("docs")).unwrap();
    dir.write("src/auth.rs", "verify password create session token");
    dir.write("docs/auth.md", "verify password create session token");
    let config = config_for(&dir.path);

    pipeline::index_repo(&config, false).unwrap();
    let searcher = pipeline::open(&config).unwrap();

    let hits = searcher
        .query_scoped(
            "verify password session token",
            10,
            Some(&Scope::under("src")),
        )
        .unwrap();
    assert!(!hits.is_empty());
    assert!(hits.iter().all(|h| h.path.starts_with("src/")));
}

fn scope(prefix: Option<&str>, langs: &[&str], globs: &[&str]) -> Scope {
    let owned = |values: &[&str]| values.iter().map(|v| v.to_string()).collect::<Vec<_>>();
    Scope::new(prefix, &owned(langs), &owned(globs))
        .unwrap()
        .unwrap()
}

/// Many files of two kinds that all fit the query, the one that ranks first
/// written to fit it best.
fn mixed_tree(dir: &TempDir) {
    std::fs::create_dir_all(dir.path.join("src")).unwrap();
    std::fs::create_dir_all(dir.path.join("docs")).unwrap();
    for i in 0..6 {
        dir.write(
            &format!("docs/auth{i}.md"),
            "verify password create session token",
        );
        dir.write(
            &format!("src/auth{i}.rs"),
            &format!("fn auth{i}() {{ verify password session }}"),
        );
    }
    dir.write("src/notes.txt", "verify password create session token");
}

#[test]
fn a_language_limits_results_and_k_counts_what_is_left() {
    let dir = TempDir::new();
    mixed_tree(&dir);
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();
    let query = "verify password create session token";

    let open = pipeline::search_scoped(&config, query, 3, None).unwrap();
    assert!(open.iter().all(|h| !h.path.ends_with(".rs")), "{open:?}");

    let rust = scope(None, &["rust"], &[]);
    let hits = pipeline::search_scoped(&config, query, 3, Some(&rust)).unwrap();
    assert_eq!(hits.len(), 3);
    assert!(hits.iter().all(|h| h.path.ends_with(".rs")), "{hits:?}");

    let several = scope(None, &["rs,txt"], &[]);
    let hits = pipeline::search_scoped(&config, query, 20, Some(&several)).unwrap();
    assert!(hits.iter().any(|h| h.path.ends_with(".txt")));
    assert!(hits.iter().all(|h| !h.path.ends_with(".md")), "{hits:?}");
}

#[test]
fn a_language_that_matches_no_indexed_file_is_reported() {
    let dir = TempDir::new();
    mixed_tree(&dir);
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let go = scope(Some("src"), &["go"], &[]);
    let err = pipeline::search_scoped(&config, "verify password", 5, Some(&go)).unwrap_err();
    assert!(
        err.to_string()
            .contains("no indexed file matches path 'src' and lang go"),
        "{err}"
    );
}

#[test]
fn a_glob_limits_results_and_k_counts_what_is_left() {
    let dir = TempDir::new();
    mixed_tree(&dir);
    std::fs::create_dir_all(dir.path.join("src/gen")).unwrap();
    dir.write("src/gen/auth.rs", "verify password create session token");
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();
    let query = "verify password create session token";
    let search = |k: usize, scope: &Scope| {
        let hits = pipeline::search_scoped(&config, query, k, Some(scope)).unwrap();
        hits.into_iter().map(|h| h.path).collect::<Vec<_>>()
    };

    let rust = search(3, &scope(None, &[], &["*.rs"]));
    assert_eq!(rust.len(), 3);
    assert!(rust.iter().all(|p| p.ends_with(".rs")), "{rust:?}");

    let docs = search(20, &scope(None, &[], &["docs/**"]));
    assert!(!docs.is_empty() && docs.iter().all(|p| p.starts_with("docs/")));

    let not_gen = search(20, &scope(None, &[], &["*.rs", "!src/gen/"]));
    assert!(!not_gen.is_empty());
    assert!(
        not_gen
            .iter()
            .all(|p| p.ends_with(".rs") && !p.contains("gen/"))
    );

    let not_md = search(20, &scope(None, &[], &["!*.md"]));
    assert!(not_md.iter().any(|p| p.ends_with(".txt")));
    assert!(not_md.iter().all(|p| !p.ends_with(".md")), "{not_md:?}");
}

#[test]
fn a_language_and_a_glob_apply_together() {
    let dir = TempDir::new();
    mixed_tree(&dir);
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let both = scope(Some("src"), &["rust"], &["!*auth0*"]);
    let hits = pipeline::search_scoped(&config, "verify password", 20, Some(&both)).unwrap();
    assert_eq!(hits.len(), 5);
    assert!(hits.iter().all(|h| h.path.starts_with("src/auth")
        && h.path.ends_with(".rs")
        && !h.path.contains("auth0")));

    let none = scope(None, &["rust"], &["*.md"]);
    let err = pipeline::search_scoped(&config, "verify password", 5, Some(&none)).unwrap_err();
    assert!(
        err.to_string()
            .contains("no indexed file matches lang rust and glob *.md"),
        "{err}"
    );
}
#[test]
fn a_searcher_answers_the_same_after_warming_the_model() {
    let dir = TempDir::new();
    dir.write("auth.rs", "verify password create session token");
    dir.write("math.rs", "add subtract multiply divide numbers");
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let cold = pipeline::open(&config).unwrap();
    let warmed = pipeline::open(&config).unwrap();
    warmed.warm();

    let paths = |s: &pipeline::Searcher| -> Vec<String> {
        s.query("verify password session token", 5)
            .unwrap()
            .into_iter()
            .map(|h| h.path)
            .collect()
    };
    assert_eq!(paths(&cold), paths(&warmed));
    assert_eq!(paths(&warmed)[0], "auth.rs");
}

#[test]
fn search_scoped_convenience_limits_results_to_a_prefix() {
    // The `search_scoped` convenience (backing the CLI `search --in`) scopes the
    // whole-index search to a path prefix, returning only matching files.
    let dir = TempDir::new();
    std::fs::create_dir_all(dir.path.join("src")).unwrap();
    std::fs::create_dir_all(dir.path.join("docs")).unwrap();
    dir.write("src/auth.rs", "verify password create session token");
    dir.write("docs/auth.md", "verify password create session token");
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let scoped = pipeline::search_scoped(
        &config,
        "verify password session token",
        10,
        Some(&Scope::under("src")),
    )
    .unwrap();
    assert!(!scoped.is_empty());
    assert!(scoped.iter().all(|h| h.path.starts_with("src/")));

    // No scope (None) searches the whole index — docs/ is reachable too.
    let all = pipeline::search_scoped(&config, "verify password session token", 10, None).unwrap();
    assert!(all.iter().any(|h| h.path.starts_with("docs/")));

    // A scope that matches no file is a mistake to report, not an empty answer.
    let err = pipeline::search_scoped(&config, "verify password", 10, Some(&Scope::under("srcc")))
        .unwrap_err();
    assert!(
        err.to_string().contains("nothing is indexed under 'srcc'"),
        "{err}"
    );
}

#[test]
fn searcher_hot_reloads_a_rebuilt_index() {
    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie delta echo");
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();
    stamp_index(&config.index_path());

    let mut searcher = pipeline::open(&config).unwrap();
    let before = searcher.query("zulu yankee xray", 5).unwrap();
    assert!(before.iter().all(|h| h.path == "a.rs"));

    dir.write("b.rs", "zulu yankee xray whiskey victor");
    pipeline::index_repo(&config, false).unwrap();

    assert!(searcher.refresh().unwrap());
    let after = searcher.query("zulu yankee xray", 5).unwrap();
    assert!(after.iter().any(|h| h.path == "b.rs"));
}

#[test]
fn searcher_rejects_a_same_dim_different_model_index() {
    use ripsem::index::Index;

    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie delta echo");
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();
    stamp_index(&config.index_path());

    let mut searcher = pipeline::open(&config).unwrap();
    let original_model = searcher.model().to_string();
    let original_records = searcher.record_count();

    // Rewrite the on-disk index with the SAME dimensionality but a different
    // model (both 384-d). Cross-model vectors are not comparable, so the
    // long-running searcher must keep its current index.
    let mut rebuilt = Index::load(&config.index_path()).unwrap();
    assert_ne!(rebuilt.model, "all-MiniLM-L6-v2");
    rebuilt.model = "all-MiniLM-L6-v2".into();
    rebuilt.records.clear();
    rebuilt.save(&config.index_path()).unwrap();

    let err = searcher.refresh().unwrap_err().to_string();
    assert!(err.contains("all-MiniLM-L6-v2"), "got: {err}");
    assert_eq!(searcher.model(), original_model);
    assert_eq!(searcher.record_count(), original_records);

    // Until the file changes again it is not read again: decoding a large
    // index on every request would cost each search as much as opening one.
    // Bytes that do not decode, under the same mtime, show it is not read.
    let refused = modified(&config.index_path());
    std::fs::write(config.index_path(), b"not an index").unwrap();
    std::fs::File::options()
        .write(true)
        .open(config.index_path())
        .unwrap()
        .set_modified(refused)
        .unwrap();
    assert!(!searcher.refresh().unwrap());
    assert_eq!(searcher.record_count(), original_records);
}

/// Changing the model without rebuilding leaves an index whose vectors came
/// from a different model than the one the query is embedded with. A long-lived
/// searcher already refuses that swap; opening one has to refuse it too, rather
/// than ranking on the comparison of two unrelated spaces.
#[test]
fn opening_an_index_built_with_another_model_is_a_clear_error() {
    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie delta echo");
    let mut config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    config.model = "all-MiniLM-L6-v2".into();
    let err = match pipeline::open(&config) {
        Ok(_) => panic!("an index from another model must not open"),
        Err(e) => e.to_string(),
    };
    assert!(
        err.contains("run `ripsem index` to rebuild it"),
        "got: {err}"
    );
    assert!(!err.contains("--force"), "got: {err}");
    assert!(err.contains("all-MiniLM-L6-v2"), "got: {err}");

    // Rebuilding for the configured model clears it.
    pipeline::index_repo(&config, false).unwrap();
    assert_eq!(pipeline::open(&config).unwrap().model(), "all-MiniLM-L6-v2");
}

/// What `status` reports as drift has to be exactly what a rebuild would touch,
/// and has to return to nothing once that rebuild has happened — including for
/// a file the indexer never produces a chunk for.
#[test]
fn drift_counts_what_a_rebuild_would_touch() {
    use ripsem::index::Index;
    use ripsem::pipeline::Drift;

    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie");
    dir.write("b.rs", "delta echo foxtrot");
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let measured = || {
        let index = Index::load(&config.index_path()).unwrap();
        pipeline::drift(&config, &index).unwrap()
    };
    assert!(measured().is_current());

    dir.write("a.rs", "alpha bravo charlie golf");
    dir.write("c.rs", "hotel india juliet");
    std::fs::remove_file(dir.path.join("b.rs")).unwrap();
    // Whitespace alone yields no chunks, so it is never in the index and must
    // not be reported as something a rebuild would add.
    dir.write("blank.rs", "   \n\n");

    assert_eq!(
        measured(),
        Drift {
            added: 1,
            modified: 1,
            removed: 1
        }
    );

    pipeline::index_repo(&config, false).unwrap();
    assert!(
        measured().is_current(),
        "a rebuild has to settle the count it reported"
    );
}

#[test]
fn empty_repository_indexes_without_error() {
    let dir = TempDir::new();
    let config = config_for(&dir.path);

    let stats = pipeline::index_repo(&config, false).unwrap();
    assert_eq!(stats.files, 0);
    assert_eq!(stats.chunks, 0);

    let hits = pipeline::search(&config, "anything at all", 5).unwrap();
    assert!(hits.is_empty());
}

#[test]
fn searching_without_an_index_is_a_clear_error() {
    let dir = TempDir::new();
    let config = config_for(&dir.path);

    let err = pipeline::search(&config, "where is auth", 5).unwrap_err();
    assert!(err.to_string().contains("ripsem index"));
}

#[test]
fn a_search_finds_code_written_after_the_index_was_built() {
    let dir = TempDir::new();
    dir.write("auth.rs", "fn authenticate(user) { verify password }");
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    dir.write("beacon.rs", "fn zebraquux_beacon() { singular }");
    let hits = pipeline::search_scoped(&config, "zebraquux beacon", 5, None).unwrap();
    assert_eq!(hits[0].path, "beacon.rs");
}

#[test]
fn the_first_search_in_a_repository_builds_its_index() {
    let dir = TempDir::new();
    std::fs::create_dir(dir.path.join(".git")).unwrap();
    dir.write("auth.rs", "fn authenticate(user) { verify password }");
    let config = config_for(&dir.path);

    let hits = pipeline::search_scoped(&config, "verify password", 5, None).unwrap();
    assert_eq!(hits[0].path, "auth.rs");
    assert!(config.index_path().exists());
}

#[test]
fn the_first_search_after_init_builds_the_index() {
    let dir = TempDir::new();
    dir.write("auth.rs", "fn authenticate(user) { verify password }");
    let config = config_for(&dir.path);
    config.save().unwrap();

    let hits = pipeline::search_scoped(&config, "verify password", 5, None).unwrap();
    assert_eq!(hits[0].path, "auth.rs");
    assert!(config.index_path().exists());
}

#[test]
fn a_search_outside_a_repository_does_not_build_an_index() {
    let dir = TempDir::new();
    dir.write("auth.rs", "fn authenticate(user) { verify password }");
    let config = config_for(&dir.path);

    let err = pipeline::search_scoped(&config, "verify password", 5, None).unwrap_err();
    assert!(err.to_string().contains("ripsem index"));
    assert!(!config.index_path().exists());
}

/// The hash backend gives its own vectors under any model name, so an index it
/// built cannot answer a query embedded by the model, or the other way round.
#[test]
fn opening_an_index_built_by_another_backend_is_a_clear_error() {
    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie delta echo");
    let mut config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    config.backend = Backend::Fastembed;
    let err = match pipeline::open(&config) {
        Ok(_) => panic!("an index from another backend must not open"),
        Err(e) => e.to_string(),
    };
    assert!(
        err.contains("run `ripsem index` to rebuild it"),
        "got: {err}"
    );
    assert!(!err.contains("--force"), "got: {err}");
    assert!(err.contains("Hash backend"), "got: {err}");
    assert!(err.contains("Fastembed backend"), "got: {err}");
}

#[test]
fn switching_backend_reembeds_without_force() {
    use ripsem::index::Index;

    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie");
    dir.write("b.rs", "delta echo foxtrot");
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    // The same files and model, embedded by the other backend.
    let mut other = Index::load(&config.index_path()).unwrap();
    other.backend = Backend::Fastembed;
    other.save(&config.index_path()).unwrap();

    let stats = pipeline::index_repo(&config, false).unwrap();
    assert_eq!(stats.reused, 0);
    assert_eq!(stats.embedded, 2);
    assert!(pipeline::open(&config).is_ok());
}

/// An index file from a ripsem that wrote another format: searching names the
/// cause, and a plain `ripsem index` replaces it.
#[test]
fn an_index_from_an_older_ripsem_is_reported_and_rebuilt() {
    let dir = TempDir::new();
    dir.write("auth.rs", "fn authenticate(user) { verify password }");
    let config = config_for(&dir.path);
    std::fs::create_dir_all(config.data_dir()).unwrap();
    // The first bytes of a format 6 index, which had no header.
    std::fs::write(config.index_path(), [6, 0, 0, 0, 0, 1, 0, 0]).unwrap();

    let err = format!("{:#}", pipeline::search(&config, "verify", 5).unwrap_err());
    assert!(err.contains("from an older ripsem"), "got: {err}");
    assert!(!err.contains("no index yet"), "got: {err}");

    let stats = pipeline::index_repo(&config, false).unwrap();
    assert_eq!(stats.embedded, 1);
    let hits = pipeline::search(&config, "verify password", 5).unwrap();
    assert_eq!(hits[0].path, "auth.rs");
}

#[test]
fn force_reindex_reembeds_everything() {
    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie");
    dir.write("b.rs", "delta echo foxtrot");
    let config = config_for(&dir.path);

    pipeline::index_repo(&config, false).unwrap();
    let forced = pipeline::index_repo(&config, true).unwrap();
    assert_eq!(forced.embedded, 2);
    assert_eq!(forced.reused, 0);
}

#[test]
fn changing_the_chunk_settings_chunks_every_file_again() {
    use ripsem::index::Index;

    let dir = TempDir::new();
    let lines: String = (1..=30)
        .map(|n| format!("row {n} of the notes\n"))
        .collect();
    dir.write("a.txt", &lines);
    dir.write("b.txt", &lines);
    let mut config = config_for(&dir.path);
    let first = pipeline::index_repo(&config, false).unwrap();
    assert_eq!(first.chunks, 2);

    config.chunk_lines = 10;
    config.chunk_overlap = 0;
    let built = Index::load(&config.index_path()).unwrap();
    let drift = pipeline::drift(&config, &built).unwrap();
    assert_eq!(drift.modified, 2, "a rebuild would cut both files again");

    let second = pipeline::index_repo(&config, false).unwrap();
    assert_eq!((second.embedded, second.reused), (2, 0));
    assert_eq!(second.chunks, 6);
    let rebuilt = Index::load(&config.index_path()).unwrap();
    assert!(pipeline::drift(&config, &rebuilt).unwrap().is_current());

    let third = pipeline::index_repo(&config, false).unwrap();
    assert_eq!((third.embedded, third.reused), (0, 2));
}

#[test]
fn an_empty_query_is_an_error_not_a_ranking() {
    let dir = TempDir::new();
    dir.write("auth.rs", "fn authenticate(user) { verify password }");
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    for query in ["", "   \n"] {
        let err = pipeline::search(&config, query, 5).unwrap_err();
        assert!(err.to_string().contains("query is empty"), "got: {err}");
    }
    assert!(!pipeline::search(&config, "???", 5).unwrap().is_empty());
}

/// What `ripsem mcp` runs beside the server: the first index is built without
/// anyone running `ripsem index`, and a file written afterwards is searchable
/// without anyone running it again.
#[test]
fn the_index_keeps_itself_current() {
    let dir = TempDir::new();
    dir.write("auth.rs", "fn authenticate(user) { verify password }");
    let config = config_for(&dir.path);
    config.save().unwrap();
    ripsem::watch::spawn(config.clone());

    let finds = |query: &str, path: &str| {
        pipeline::search(&config, query, 5)
            .map(|hits| hits.iter().any(|h| h.path == path))
            .unwrap_or(false)
    };
    let within = |seconds: u64, done: &dyn Fn() -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
        while std::time::Instant::now() < deadline {
            if done() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        false
    };

    assert!(within(30, &|| finds("verify password", "auth.rs")));
    dir.write(
        "billing.rs",
        "fn charge_invoice(customer) { stripe ledger }",
    );
    assert!(within(30, &|| finds("stripe ledger", "billing.rs")));
}

/// The field case: three small functions share one chunk, and the one asked
/// for is neither the first nor the only place its name occurs.
#[cfg(feature = "treesitter")]
/// Windows tools save text as UTF-16 with a byte order mark. The file is text,
/// so it is indexed, and its code is found and shown like any other file's.
#[test]
fn a_utf16_file_is_indexed_as_its_text() {
    let dir = TempDir::new();
    let src = "fn verify_password(user) {\n    check_secret(user)\n}\n";
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(src.encode_utf16().flat_map(u16::to_le_bytes));
    std::fs::write(dir.path.join("login.rs"), &bytes).unwrap();
    dir.write(
        "math.rs",
        "fn add(a, b) { return arithmetic sum product divide remainder }",
    );
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let hits = pipeline::search(&config, "verify password", 5).unwrap();
    assert!(
        !hits.is_empty() && hits[0].path == "login.rs",
        "got {hits:#?}"
    );
    assert_eq!((hits[0].start_line, hits[0].end_line), (1, 3));
    assert!(
        hits[0].snippet.contains("check_secret"),
        "{}",
        hits[0].snippet
    );
}

#[cfg(feature = "treesitter")]
#[test]
fn a_search_by_name_reports_the_declaration_not_its_chunk() {
    let dir = TempDir::new();
    let mut src = String::from(
        "struct Road;\n\nimpl Road {\n    fn preview(&self) -> u32 {\n        self.quote_cost() + 1\n    }\n\n",
    );
    for i in 0..6 {
        src.push_str(&format!(
            "    fn filler_{i}(&self) -> u32 {{\n        {i}\n    }}\n\n"
        ));
    }
    src.push_str("    pub fn quote_cost(&self) -> u32 {\n        let base = 3;\n        base * 2\n    }\n}\n");
    dir.write("road.rs", &src);
    dir.write(
        "ui.rs",
        "fn show(road: &Road) {\n    let total = road.quote_cost();\n    println!(\"{total}\");\n}\n",
    );
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let declared_at = src
        .lines()
        .position(|l| l.contains("pub fn quote_cost"))
        .unwrap()
        + 1;
    for query in [
        "quote_cost",
        "fn quote_cost",
        "Road::quote_cost",
        "quote cost",
    ] {
        let hits = pipeline::search(&config, query, 5).unwrap();
        let first = &hits[0];
        assert_eq!(
            (first.path.as_str(), first.start_line, first.end_line),
            ("road.rs", declared_at, declared_at + 3),
            "{query}: {hits:#?}"
        );
        assert_eq!(
            first.symbol.as_ref().map(|s| s.label()),
            Some("fn Road::quote_cost".to_string()),
            "{query}"
        );
        assert!(
            first.snippet.starts_with("pub fn quote_cost"),
            "{query}: {}",
            first.snippet
        );
    }
}

/// An edit to one function embeds that function again, not its whole file.
#[cfg(feature = "treesitter")]
#[test]
fn an_edit_embeds_only_the_chunks_it_changed() {
    let dir = TempDir::new();
    let body = |edited: &str| {
        let mut src = String::new();
        for i in 0..8 {
            src.push_str(&format!("fn step_{i}() -> u32 {{\n"));
            for line in 0..30 {
                src.push_str(&format!("    let v{line} = {i} + {line};\n"));
            }
            if i == 5 {
                src.push_str(edited);
            }
            src.push_str("    0\n}\n\n");
        }
        src
    };
    dir.write("big.rs", &body(""));
    let config = config_for(&dir.path);
    let first = pipeline::index_repo(&config, false).unwrap();
    assert!(first.vectors >= 8, "{first:?}");

    dir.write("big.rs", &body("    // changed\n"));
    let second = pipeline::index_repo(&config, false).unwrap();
    assert_eq!((second.embedded, second.vectors), (1, 1), "{second:?}");
    assert_eq!(second.chunks, first.chunks);

    let fresh = TempDir::new();
    fresh.write("big.rs", &body("    // changed\n"));
    let rebuilt = pipeline::index_repo(&config_for(&fresh.path), false).unwrap();
    let a = ripsem::index::Index::load(&config.index_path()).unwrap();
    let b = ripsem::index::Index::load(&config_for(&fresh.path).index_path()).unwrap();
    assert_eq!(rebuilt.chunks, second.chunks);
    for (x, y) in a.records.iter().zip(&b.records) {
        assert_eq!(
            (x.start_line, x.end_line, x.text_hash),
            (y.start_line, y.end_line, y.text_hash)
        );
        assert_eq!(
            (x.vector.scale, &x.vector.data),
            (y.vector.scale, &y.vector.data),
            "a reused vector differs from a fresh one"
        );
    }
}

/// A declaration longer than a chunk is cut into pieces; a search for its name
/// reports the whole of it from its first line.
#[cfg(feature = "treesitter")]
#[test]
fn a_search_for_a_large_declaration_reports_all_of_it() {
    let dir = TempDir::new();
    let mut src = String::from("pub enum Command {\n");
    for i in 0..80 {
        src.push_str(&format!("    Variant{i},\n"));
    }
    src.push_str("}\n\nimpl Command {\n    fn run(&self) {}\n}\n");
    dir.write("cli.rs", &src);
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let hits = pipeline::search(&config, "Command", 5).unwrap();
    let first = &hits[0];
    assert_eq!((first.start_line, first.end_line), (1, 82), "{hits:#?}");
    assert_eq!(
        first.symbol.as_ref().map(|s| s.label()),
        Some("enum Command".to_string())
    );
    assert!(
        first.snippet.starts_with("pub enum Command {"),
        "{}",
        first.snippet
    );
    assert!(
        hits[1..]
            .iter()
            .all(|h| h.path != "cli.rs" || h.end_line > 82 || h.start_line < 1),
        "a piece of the declaration repeats its lines: {hits:#?}"
    );
}

/// Other chunk settings cut files again, but a chunk whose text the new cut
/// leaves as it was keeps its vector.
#[test]
fn new_chunk_settings_keep_the_vectors_of_unchanged_chunks() {
    let dir = TempDir::new();
    let body: String = (0..200).map(|i| format!("line {i}\n")).collect();
    dir.write("notes.txt", &body);
    let config = Config {
        chunk_lines: 40,
        chunk_overlap: 0,
        ..config_for(&dir.path)
    };
    let first = pipeline::index_repo(&config, false).unwrap();
    assert_eq!(first.vectors, 5);

    let wider = Config {
        chunk_lines: 80,
        ..config
    };
    let second = pipeline::index_repo(&wider, false).unwrap();
    assert_eq!(
        (second.chunks, second.vectors),
        (3, 2),
        "lines 161-200 are a window under both cuts"
    );
    let back = pipeline::index_repo(
        &Config {
            chunk_lines: 40,
            ..wider
        },
        false,
    )
    .unwrap();
    assert_eq!((back.chunks, back.vectors), (5, 4));
}

#[test]
fn a_repository_with_nothing_to_index_is_written_once() {
    let dir = TempDir::new();
    dir.write("empty.txt", "   \n");
    // A file written just before a walk is racy and is read again once it
    // ages past the margin, which re-saves the index; backdate it so the
    // test only sees the second run's own decision.
    std::fs::File::options()
        .write(true)
        .open(dir.path.join("empty.txt"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
        .unwrap();
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();
    stamp_index(&config.index_path());
    let written = std::fs::metadata(config.index_path())
        .unwrap()
        .modified()
        .unwrap();
    pipeline::index_repo(&config, false).unwrap();
    let again = std::fs::metadata(config.index_path())
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(written, again);
}

#[test]
fn a_huge_result_count_is_not_reserved_up_front() {
    let dir = TempDir::new();
    dir.write("a.rs", "fn alpha() {}\n");
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();
    let hits = pipeline::search(&config, "alpha", usize::MAX).unwrap();
    assert_eq!(hits.len(), 1);
}

/// A search for a large block's name reports the whole block, and the
/// methods inside it, which carry its name too, are still answers of their own.
#[cfg(feature = "treesitter")]
#[test]
fn a_named_block_does_not_hide_the_methods_inside_it() {
    let dir = TempDir::new();
    let mut src = String::from("impl Searcher {\n");
    for i in 0..3 {
        src.push_str(&format!(
            "    fn helper{i}(&self) -> u32 {{\n        {i}\n    }}\n\n"
        ));
    }
    src.push_str("    fn refresh(&self, mtime: u64) -> bool {\n        mtime > 0\n    }\n}\n");
    dir.write("searcher.rs", &src);
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let refresh = src.lines().position(|l| l.contains("fn refresh")).unwrap() + 1;
    let hits = pipeline::search(&config, "Searcher", 5).unwrap();
    assert!(
        hits.iter().any(|h| h.start_line <= refresh
            && refresh <= h.end_line
            && h.symbol.as_ref().is_some_and(|s| s.kind == "fn")),
        "{hits:#?}"
    );
}

#[test]
fn a_single_long_line_is_indexed_in_pieces() {
    let dir = TempDir::new();
    let filler: String = (0..20_000).map(|n| format!("a{n},")).collect();
    dir.write(
        "bundle.js",
        &format!("{}var t=[{filler}];{filler}", "// note\n".repeat(200)),
    );
    let config = config_for(&dir.path);
    let stats = pipeline::index_repo(&config, false).unwrap();
    assert!(stats.chunks > 100, "{} chunks", stats.chunks);

    let hits = pipeline::search(&config, "a19999", 3).unwrap();
    assert_eq!(hits[0].path, "bundle.js");
}

#[test]
fn a_hit_deep_in_a_long_line_shows_that_part_of_it() {
    let dir = TempDir::new();
    let filler: String = (0..20_000).map(|n| format!("a{n},")).collect();
    dir.write(
        "bundle.js",
        &format!(
            "{}var t=[{filler}zebracrossing,{filler}];",
            "// note\n".repeat(200)
        ),
    );
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let hits = pipeline::search(&config, "zebracrossing", 3).unwrap();
    assert_eq!(hits[0].path, "bundle.js");
    assert!(
        !hits[0].snippet.starts_with("var t=[a0,"),
        "{}",
        hits[0].snippet
    );
}

#[test]
fn a_hit_in_a_long_line_shows_the_words_it_matched() {
    let dir = TempDir::new();
    let pad: String = (0..300).map(|n| format!("a{n},")).collect();
    dir.write(
        "bundle.js",
        &format!("var t=[{pad}zebracrossing,{pad}];{pad}"),
    );
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let hits = pipeline::search(&config, "zebracrossing", 3).unwrap();
    assert_eq!(hits[0].path, "bundle.js");
    assert!(
        hits[0].snippet.contains("zebracrossing"),
        "{}",
        hits[0].snippet
    );
    assert!(hits[0].snippet.len() < 500, "{}", hits[0].snippet.len());
}

#[test]
fn a_later_piece_of_a_long_line_shows_the_words_it_matched() {
    let dir = TempDir::new();
    let pad: String = (0..300).map(|n| format!("a{n},")).collect();
    dir.write(
        "bundle.js",
        &format!("var t=[{pad}{pad}{pad}{pad}zebracrossing,{pad}];"),
    );
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let hits = pipeline::search(&config, "zebracrossing", 3).unwrap();
    assert!(
        hits[0].snippet.contains("zebracrossing"),
        "{}",
        hits[0].snippet
    );
}

fn guide() -> String {
    let filler = |what: &str| {
        (1..=6)
            .map(|n| format!("{what} step {n}\n"))
            .collect::<String>()
    };
    format!(
        "# Guide\n\nIntro text.\n\n## Install\n{}\n## Rotate credentials\n{}\n\
         ```sh\n# quokka comment\nrotate --all\n```\n\n## Uninstall\n{}",
        filler("install"),
        filler("rotation"),
        filler("removal")
    )
}

#[test]
fn a_markdown_section_is_found_by_its_heading_with_exact_lines() {
    let dir = TempDir::new();
    dir.write("guide.md", &guide());
    dir.write("notes.md", "plain notes\nwithout any heading\n");
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let hits = pipeline::search(&config, "rotate credentials", 3).unwrap();
    assert_eq!(hits[0].path, "guide.md");
    assert_eq!((hits[0].start_line, hits[0].end_line), (13, 24));
    assert!(hits[0].snippet.starts_with("## Rotate credentials"));
    let symbol = hits[0].symbol.as_ref().unwrap();
    assert_eq!(
        (symbol.kind.as_str(), symbol.name.as_str()),
        ("heading", "Rotate credentials")
    );
}

#[test]
fn a_fenced_block_stays_in_one_chunk_and_its_hash_is_not_a_heading() {
    let dir = TempDir::new();
    dir.write("guide.md", &guide().replace('\n', "\r\n"));
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let hits = pipeline::search(&config, "quokka", 3).unwrap();
    assert_eq!(hits[0].path, "guide.md");
    assert_eq!((hits[0].start_line, hits[0].end_line), (13, 24));
    assert!(
        hits[0]
            .snippet
            .contains("# quokka comment\nrotate --all\n```")
    );
}

#[test]
fn markdown_without_headings_is_cut_into_line_windows() {
    let dir = TempDir::new();
    let text: String = (1..=100).map(|n| format!("note {n}\n")).collect();
    dir.write("notes.md", &text);
    let config = config_for(&dir.path);
    let stats = pipeline::index_repo(&config, false).unwrap();
    assert_eq!(stats.chunks, 3);
}

fn places(hits: &[pipeline::SearchHit]) -> Vec<(String, usize, usize)> {
    hits.iter()
        .map(|h| (h.path.clone(), h.start_line, h.end_line))
        .collect()
}

#[test]
fn pages_are_disjoint_and_together_make_one_big_page() {
    let dir = TempDir::new();
    mixed_tree(&dir);
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();
    let query = "verify password create session token";

    let big = pipeline::search_page(&config, query, 50, 0, None, None).unwrap();
    assert_eq!(big.hits.len(), 13);
    assert!(big.next.is_none());

    let mut joined = Vec::new();
    for offset in (0..13).step_by(4) {
        let page = pipeline::search_page(&config, query, 4, offset, None, None).unwrap();
        assert_eq!(
            page.next.is_some(),
            offset + 4 < 13,
            "offset {offset} says whether more follow"
        );
        joined.extend(places(&page.hits));
    }
    assert_eq!(joined, places(&big.hits));
}

/// A long declaration is reported as the whole of itself, which covers the
/// records inside it, and those records are what ranks next. The page has to
/// be filled from further down the ranking: ending it early says that nothing
/// follows, and the next offset then says the same.
#[cfg(feature = "treesitter")]
#[test]
fn a_page_whose_next_places_lie_inside_the_first_hit_is_filled_from_deeper() {
    let dir = TempDir::new();
    let mut store = String::from("export function createStore(reducer) {\n");
    for k in 0..14 {
        store.push_str(&format!(
            "  function storeAction{k}(store) {{\n    // create store reducer action\n"
        ));
        for i in 0..42 {
            store.push_str(&format!("    const store{k}_{i} = reducer(store, {i});\n"));
        }
        store.push_str("    return store;\n  }\n\n");
    }
    store.push_str("  return { storeAction0 };\n}\n");
    dir.write("store.js", &store);
    for k in 0..12 {
        dir.write(
            &format!("use{k}.js"),
            &format!("export function openPage{k}(a) {{\n  const store = a.reducer;\n  return store;\n}}\n"),
        );
    }
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let big = pipeline::search_page(&config, "createStore", 50, 0, None, None).unwrap();
    assert_eq!(big.hits.len(), 13);
    assert!(big.next.is_none());

    let first = pipeline::search_page(&config, "createStore", 5, 0, None, None).unwrap();
    assert_eq!(places(&first.hits), places(&big.hits[..5]));
    assert!(first.next.is_some(), "eight more places follow this page");

    let second = pipeline::search_page(&config, "createStore", 5, 5, None, None).unwrap();
    assert_eq!(places(&second.hits), places(&big.hits[5..10]));

    // The same with a pattern that all of these places match.
    let text = regex::Regex::new("store").unwrap();
    let matching = pipeline::search_page(&config, "createStore", 5, 0, None, Some(&text)).unwrap();
    assert_eq!(places(&matching.hits), places(&big.hits[..5]));
    assert!(matching.next.is_some());
}

#[test]
fn an_offset_past_the_last_hit_is_an_empty_page() {
    let dir = TempDir::new();
    mixed_tree(&dir);
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();
    let query = "verify password create session token";

    for offset in [13, 14, 1000, usize::MAX] {
        let page = pipeline::search_page(&config, query, 5, offset, None, None).unwrap();
        assert!(page.hits.is_empty(), "offset {offset}");
        assert!(page.next.is_none(), "offset {offset}");
    }
}

#[test]
fn a_page_ending_exactly_at_the_last_hit_has_nothing_after_it() {
    let dir = TempDir::new();
    mixed_tree(&dir);
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();
    let query = "verify password create session token";

    let last = pipeline::search_page(&config, query, 3, 10, None, None).unwrap();
    assert_eq!(last.hits.len(), 3);
    assert!(last.next.is_none());
    let before = pipeline::search_page(&config, query, 3, 9, None, None).unwrap();
    assert_eq!(before.hits.len(), 3);
    assert!(before.next.is_some());
}

#[test]
fn paging_follows_a_language_a_glob_and_a_path() {
    let dir = TempDir::new();
    mixed_tree(&dir);
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();
    let query = "verify password create session token";
    let scopes = [
        scope(None, &["rust"], &[]),
        scope(None, &[], &["docs/**"]),
        scope(Some("src"), &[], &["!*.txt"]),
    ];
    for scope in &scopes {
        let big = pipeline::search_page(&config, query, 50, 0, Some(scope), None).unwrap();
        assert_eq!(big.hits.len(), 6, "{scope:?}");
        let mut joined = Vec::new();
        for offset in [0, 2, 4, 6] {
            let page = pipeline::search_page(&config, query, 2, offset, Some(scope), None).unwrap();
            assert_eq!(page.next.is_some(), offset + 2 < 6, "{scope:?} {offset}");
            joined.extend(places(&page.hits));
        }
        assert_eq!(joined, places(&big.hits), "{scope:?}");
    }
}

#[test]
fn the_score_of_the_next_hit_decides_whether_a_threshold_leaves_more() {
    let dir = TempDir::new();
    mixed_tree(&dir);
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();
    let query = "verify password create session token";

    let page = pipeline::search_page(&config, query, 2, 0, None, None).unwrap();
    let next = page.next.expect("more hits follow");
    assert!(page.more(None));
    assert!(page.more(Some(next)));
    assert!(!page.more(Some(next + 0.001)));
}

/// Files that all fit the query; some also name `Argon2`, in the code or the
/// docs.
fn tree_with_a_word(dir: &TempDir) {
    std::fs::create_dir_all(dir.path.join("src")).unwrap();
    std::fs::create_dir_all(dir.path.join("docs")).unwrap();
    for i in 0..6 {
        let extra = if i % 2 == 1 { " Argon2 hash" } else { "" };
        dir.write(
            &format!("src/auth{i}.rs"),
            &format!("fn auth{i}() {{ verify password create session token{extra} }}"),
        );
    }
    for i in 0..3 {
        dir.write(
            &format!("docs/note{i}.md"),
            &format!("verify password create session token with argon2 note {i}"),
        );
    }
}

const WORD_QUERY: &str = "verify password create session token";

fn matching(
    config: &Config,
    pattern: &str,
    limit: usize,
    offset: usize,
    scope: Option<&Scope>,
) -> pipeline::Page {
    let re = ripsem::scope::text_pattern(pattern).unwrap();
    pipeline::search_page(config, WORD_QUERY, limit, offset, scope, Some(&re)).unwrap()
}

#[test]
fn a_pattern_keeps_the_hits_whose_chunk_matches_in_rank_order() {
    let dir = TempDir::new();
    tree_with_a_word(&dir);
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let everything = pipeline::search_page(&config, WORD_QUERY, 50, 0, None, None).unwrap();
    assert_eq!(everything.hits.len(), 9);
    let wanted: Vec<_> = places(&everything.hits)
        .into_iter()
        .filter(|(path, _, _)| {
            ["src/auth1.rs", "src/auth3.rs", "src/auth5.rs"].contains(&path.as_str())
        })
        .collect();
    assert_eq!(wanted.len(), 3);

    let kept = matching(&config, "Argon2", 50, 0, None);
    assert_eq!(places(&kept.hits), wanted);
    assert!(kept.next.is_none());
}

#[test]
fn a_pattern_can_ignore_case_with_an_inline_flag() {
    let dir = TempDir::new();
    tree_with_a_word(&dir);
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let exact = matching(&config, "argon2", 50, 0, None);
    assert_eq!(places(&exact.hits).len(), 3, "only the docs spell it so");
    assert!(exact.hits.iter().all(|h| h.path.starts_with("docs/")));
    let any = matching(&config, "(?i)argon2", 50, 0, None);
    assert_eq!(any.hits.len(), 6);
}

#[test]
fn a_pattern_combines_with_a_scope_and_with_paging() {
    let dir = TempDir::new();
    tree_with_a_word(&dir);
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let rust = scope(None, &["rust"], &[]);
    let only_rust = matching(&config, "(?i)argon2", 50, 0, Some(&rust));
    assert_eq!(only_rust.hits.len(), 3);
    assert!(only_rust.hits.iter().all(|h| h.path.ends_with(".rs")));

    let all = matching(&config, "(?i)argon2", 50, 0, None);
    assert_eq!(all.hits.len(), 6);
    let mut joined = Vec::new();
    for offset in [0, 4] {
        let page = matching(&config, "(?i)argon2", 4, offset, None);
        assert_eq!(page.next.is_some(), offset + 4 < 6, "offset {offset}");
        joined.extend(places(&page.hits));
    }
    assert_eq!(joined, places(&all.hits));
    assert!(matching(&config, "(?i)argon2", 4, 6, None).hits.is_empty());
}

#[test]
fn a_pattern_nothing_matches_gives_an_empty_page() {
    let dir = TempDir::new();
    tree_with_a_word(&dir);
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let page = matching(&config, "zzz_not_there", 5, 0, None);
    assert!(page.hits.is_empty() && page.next.is_none());
}

#[test]
fn a_pattern_reads_the_whole_chunk_not_only_its_snippet() {
    let dir = TempDir::new();
    // The deep word is far below the 400 bytes a snippet keeps.
    let filler = "// verify password create session token\n".repeat(30);
    dir.write(
        "long.rs",
        &format!("fn long() {{\n{filler}    let deep_marker = 1;\n}}\n"),
    );
    dir.write(
        "other.rs",
        "fn other() { verify password create session token }",
    );
    let config = config_for(&dir.path);
    pipeline::index_repo(&config, false).unwrap();

    let page = matching(&config, "deep_marker", 5, 0, None);
    assert_eq!(page.hits.len(), 1, "{page:?}");
    assert_eq!(page.hits[0].path, "long.rs");
}

mod stat_cache {
    use std::time::{Duration, SystemTime};

    use ripsem::fingerprint::FileStat;
    use ripsem::index::Index;

    use super::*;

    fn set_modified(path: &Path, time: SystemTime) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    fn modified(path: &Path) -> SystemTime {
        std::fs::metadata(path).unwrap().modified().unwrap()
    }

    fn ago(seconds: u64) -> SystemTime {
        SystemTime::now() - Duration::from_secs(seconds)
    }

    /// Written, then dated well before any walk's racy margin.
    fn old_file(dir: &TempDir, name: &str, contents: &str) {
        dir.write(name, contents);
        set_modified(&dir.path.join(name), ago(100));
    }

    fn held(config: &Config) -> Index {
        Index::load(&config.index_path()).unwrap()
    }

    fn stat_of(config: &Config, path: &str) -> FileStat {
        held(config)
            .records
            .iter()
            .find(|r| r.path.as_str() == path)
            .unwrap()
            .stat
    }

    fn counts(stats: &pipeline::IndexStats) -> (usize, usize, usize, usize) {
        (stats.files, stats.embedded, stats.reused, stats.chunks)
    }

    /// `a.rs` is indexed, then rewritten with other text of the same length and
    /// the modification time it had.
    fn rewritten_in_place() -> (TempDir, Config) {
        let dir = TempDir::new();
        old_file(&dir, "a.rs", "alpha bravo charlie");
        old_file(&dir, "b.rs", "delta echo foxtrot");
        let config = config_for(&dir.path);
        pipeline::index_repo(&config, false).unwrap();

        let path = dir.path.join("a.rs");
        let before = modified(&path);
        dir.write("a.rs", "omega bravo charlie");
        set_modified(&path, before);
        (dir, config)
    }

    #[test]
    fn a_run_that_finds_nothing_changed_leaves_the_index_file_alone() {
        let dir = TempDir::new();
        old_file(&dir, "a.rs", "alpha bravo charlie");
        old_file(&dir, "b.rs", "delta echo foxtrot");
        let config = config_for(&dir.path);
        let first = pipeline::index_repo(&config, false).unwrap();
        let written = std::fs::read(config.index_path()).unwrap();

        let second = pipeline::index_repo(&config, false).unwrap();
        assert_eq!(counts(&first), (2, 2, 0, 2));
        assert_eq!(counts(&second), (2, 0, 2, 2));
        assert_eq!(std::fs::read(config.index_path()).unwrap(), written);
    }

    #[test]
    fn an_edit_that_changes_the_size_is_picked_up() {
        let dir = TempDir::new();
        old_file(&dir, "a.rs", "alpha bravo charlie");
        old_file(&dir, "b.rs", "delta echo foxtrot");
        let config = config_for(&dir.path);
        pipeline::index_repo(&config, false).unwrap();

        dir.write("a.rs", "alpha bravo charlie golf");
        let stats = pipeline::index_repo(&config, false).unwrap();
        assert_eq!((stats.embedded, stats.reused), (1, 1));
    }

    #[test]
    fn an_edit_that_keeps_the_size_but_not_the_time_is_picked_up() {
        let dir = TempDir::new();
        old_file(&dir, "a.rs", "alpha bravo charlie");
        let config = config_for(&dir.path);
        pipeline::index_repo(&config, false).unwrap();

        dir.write("a.rs", "omega bravo charlie");
        set_modified(&dir.path.join("a.rs"), ago(50));
        let stats = pipeline::index_repo(&config, false).unwrap();
        assert_eq!((stats.embedded, stats.reused), (1, 0));
    }

    /// The trade-off of trusting a stat: a rewrite that restores the size and
    /// the time is not seen, until the file is hashed on request.
    #[test]
    fn a_rewrite_with_the_same_size_and_time_is_missed_unless_asked_for() {
        let (_dir, config) = rewritten_in_place();
        let plain = pipeline::index_repo(&config, false).unwrap();
        assert_eq!((plain.embedded, plain.reused), (0, 2));

        let hashed = Config {
            hash_all: true,
            ..config_for(&config.root)
        };
        let stats = pipeline::index_repo(&hashed, false).unwrap();
        assert_eq!((stats.embedded, stats.reused), (1, 1));
    }

    #[test]
    fn a_rewrite_with_the_same_size_and_time_is_seen_by_a_forced_index() {
        let (_dir, config) = rewritten_in_place();
        let stats = pipeline::index_repo(&config, true).unwrap();
        assert_eq!((stats.embedded, stats.reused), (2, 0));
    }

    #[test]
    fn blank_and_binary_files_are_remembered_and_not_rewritten() {
        let dir = TempDir::new();
        old_file(&dir, "keep.rs", "alpha bravo charlie");
        old_file(&dir, "blank.txt", "   \n\n");
        old_file(&dir, "blob.bin", "head\0\0\0\u{1}\u{2}tail");
        let config = config_for(&dir.path);
        let first = pipeline::index_repo(&config, false).unwrap();
        let written = std::fs::read(config.index_path()).unwrap();
        let empties = held(&config).empties;
        let names: Vec<&str> = empties.iter().map(|e| e.0.as_str()).collect();
        assert_eq!(names, ["blank.txt", "blob.bin"]);
        assert!(empties.iter().all(|e| e.2 != FileStat::UNKNOWN));

        let second = pipeline::index_repo(&config, false).unwrap();
        assert_eq!(counts(&first), (1, 1, 0, 1));
        assert_eq!(counts(&second), (1, 0, 1, 1));
        assert_eq!(std::fs::read(config.index_path()).unwrap(), written);
    }

    #[test]
    fn a_blank_file_that_gets_content_is_indexed() {
        let dir = TempDir::new();
        old_file(&dir, "keep.rs", "alpha bravo charlie");
        old_file(&dir, "blank.txt", "   \n\n");
        let config = config_for(&dir.path);
        pipeline::index_repo(&config, false).unwrap();
        assert_eq!(held(&config).empties.len(), 1);

        dir.write("blank.txt", "delta echo foxtrot");
        let stats = pipeline::index_repo(&config, false).unwrap();
        assert_eq!((stats.files, stats.embedded, stats.reused), (2, 1, 1));
        assert!(held(&config).empties.is_empty());
    }

    #[test]
    fn a_touched_blank_file_is_remembered_at_its_new_time() {
        let dir = TempDir::new();
        old_file(&dir, "keep.rs", "alpha bravo charlie");
        old_file(&dir, "blank.txt", "   \n\n");
        let config = config_for(&dir.path);
        pipeline::index_repo(&config, false).unwrap();
        let before = held(&config).empties[0].2;

        set_modified(&dir.path.join("blank.txt"), ago(50));
        pipeline::index_repo(&config, false).unwrap();
        assert_ne!(held(&config).empties[0].2, before);
        let written = std::fs::read(config.index_path()).unwrap();
        pipeline::index_repo(&config, false).unwrap();
        assert_eq!(std::fs::read(config.index_path()).unwrap(), written);
    }

    #[test]
    fn a_file_touched_without_a_change_is_kept_and_remembered_at_its_new_time() {
        let dir = TempDir::new();
        old_file(&dir, "a.rs", "alpha bravo charlie");
        old_file(&dir, "b.rs", "delta echo foxtrot");
        let config = config_for(&dir.path);
        pipeline::index_repo(&config, false).unwrap();
        let before = stat_of(&config, "a.rs");

        // Nothing else changed.
        set_modified(&dir.path.join("a.rs"), ago(50));
        let touched = pipeline::index_repo(&config, false).unwrap();
        assert_eq!((touched.embedded, touched.reused), (0, 2));
        let after = stat_of(&config, "a.rs");
        assert_ne!(after, before);

        // Another file changed too, so the index is put together again.
        set_modified(&dir.path.join("a.rs"), ago(40));
        dir.write("b.rs", "delta echo foxtrot golf");
        let mixed = pipeline::index_repo(&config, false).unwrap();
        assert_eq!((mixed.embedded, mixed.reused), (1, 1));
        assert_ne!(stat_of(&config, "a.rs"), after);
    }

    #[test]
    fn a_deleted_file_is_dropped() {
        let dir = TempDir::new();
        old_file(&dir, "a.rs", "alpha bravo charlie");
        old_file(&dir, "b.rs", "delta echo foxtrot");
        old_file(&dir, "blob.bin", "head\0\0\0tail");
        let config = config_for(&dir.path);
        pipeline::index_repo(&config, false).unwrap();

        std::fs::remove_file(dir.path.join("b.rs")).unwrap();
        std::fs::remove_file(dir.path.join("blob.bin")).unwrap();
        let stats = pipeline::index_repo(&config, false).unwrap();
        assert_eq!((stats.files, stats.reused), (1, 1));
        let index = held(&config);
        assert!(index.records.iter().all(|r| r.path.as_str() == "a.rs"));
        assert!(index.empties.is_empty());
    }

    /// A file written within the racy margin of a walk is stored with a stat
    /// that matches nothing, so the next run hashes it again, and only once it
    /// has aged is its stat stored and trusted.
    #[test]
    fn a_fresh_file_is_hashed_again_and_trusted_once_it_has_aged() {
        let dir = TempDir::new();
        dir.write("a.rs", "alpha bravo charlie");
        let path = dir.path.join("a.rs");
        let config = config_for(&dir.path);
        pipeline::index_repo(&config, false).unwrap();
        assert_eq!(stat_of(&config, "a.rs"), FileStat::UNKNOWN);

        let written = std::fs::read(config.index_path()).unwrap();
        pipeline::index_repo(&config, false).unwrap();
        assert_eq!(std::fs::read(config.index_path()).unwrap(), written);

        set_modified(&path, ago(100));
        let aged = pipeline::index_repo(&config, false).unwrap();
        assert_eq!((aged.embedded, aged.reused), (0, 1));
        assert_ne!(stat_of(&config, "a.rs"), FileStat::UNKNOWN);

        let before = modified(&path);
        dir.write("a.rs", "omega bravo charlie");
        set_modified(&path, before);
        let trusted = pipeline::index_repo(&config, false).unwrap();
        assert_eq!((trusted.embedded, trusted.reused), (0, 1));
    }

    #[test]
    fn a_file_dated_in_the_future_is_never_trusted() {
        let dir = TempDir::new();
        dir.write("a.rs", "alpha bravo charlie");
        let path = dir.path.join("a.rs");
        set_modified(&path, SystemTime::now() + Duration::from_secs(3600));
        let config = config_for(&dir.path);
        pipeline::index_repo(&config, false).unwrap();
        assert_eq!(stat_of(&config, "a.rs"), FileStat::UNKNOWN);

        let before = modified(&path);
        dir.write("a.rs", "omega bravo charlie");
        set_modified(&path, before);
        let stats = pipeline::index_repo(&config, false).unwrap();
        assert_eq!((stats.embedded, stats.reused), (1, 0));
    }

    /// What the walk keeps is decided on every run; only a file's content is
    /// taken from the index.
    #[test]
    fn a_changed_limit_or_exclude_applies_to_files_the_index_remembers() {
        let dir = TempDir::new();
        old_file(&dir, "keep.rs", "alpha bravo charlie");
        old_file(&dir, "big.txt", &"delta echo foxtrot\n".repeat(150));
        old_file(&dir, "Cargo.lock", "golf hotel india");
        old_file(&dir, "blob.bin", "head\0\0\0tail");
        let narrow = Config {
            max_file_kb: 1,
            ..config_for(&dir.path)
        };
        let first = pipeline::index_repo(&narrow, false).unwrap();
        assert_eq!(first.files, 1);

        let wide = Config {
            max_file_kb: 4,
            skip_generated: false,
            ..config_for(&dir.path)
        };
        let second = pipeline::index_repo(&wide, false).unwrap();
        assert_eq!((second.files, second.embedded, second.reused), (3, 2, 1));

        let back = pipeline::index_repo(&narrow, false).unwrap();
        assert_eq!(back.files, 1);
        assert!(
            held(&narrow)
                .records
                .iter()
                .all(|r| r.path.as_str() == "keep.rs")
        );
    }

    fn hashing(config: &Config) -> Config {
        Config {
            hash_all: true,
            ..config_for(&config.root)
        }
    }

    fn paths_of(page: &pipeline::Page) -> Vec<&str> {
        page.hits.iter().map(|h| h.path.as_str()).collect()
    }

    fn found_by(config: &Config, pattern: &str) -> Vec<String> {
        let re = ripsem::scope::text_pattern(pattern).unwrap();
        let page = pipeline::search_page(config, "bravo charlie", 5, 0, None, Some(&re)).unwrap();
        paths_of(&page).into_iter().map(String::from).collect()
    }

    /// A pattern is matched against the file on disk, after the update the
    /// search starts with. A file changed in a way the stat shows is read as it
    /// now is.
    #[test]
    fn a_pattern_sees_an_edit_that_the_stat_shows() {
        let (dir, config) = rewritten_in_place();
        set_modified(&dir.path.join("a.rs"), ago(50));
        assert_eq!(found_by(&config, "omega"), ["a.rs"]);
        assert!(found_by(&config, "alpha").is_empty());
    }

    /// A rewrite that keeps the size and the time is not noticed by the update.
    /// The file no longer hashes to what the index holds, so the search reads
    /// it again before it answers: the pattern finds the text the file has now,
    /// and not the text the index still holds. A run that hashes every file
    /// answers the same way.
    #[test]
    fn a_pattern_is_not_fooled_by_a_rewrite_the_stat_cannot_show() {
        let (_dir, config) = rewritten_in_place();
        assert!(found_by(&config, "alpha").is_empty());
        assert_eq!(found_by(&config, "omega"), ["a.rs"]);

        let hashed = hashing(&config);
        assert_eq!(found_by(&hashed, "omega"), ["a.rs"]);
        assert!(found_by(&hashed, "alpha").is_empty());
    }

    /// Status counts what an update would touch, so a stat that is the same
    /// again is not a change to it either; with every file hashed it is.
    #[test]
    fn drift_follows_the_rule_an_update_follows() {
        let (dir, config) = rewritten_in_place();
        let index = held(&config);
        let written = std::fs::read(config.index_path()).unwrap();

        let drift = pipeline::drift(&config, &index).unwrap();
        assert!(drift.is_current(), "{drift:?}");
        let hashed = pipeline::drift(&hashing(&config), &index).unwrap();
        assert_eq!((hashed.modified, hashed.added, hashed.removed), (1, 0, 0));

        set_modified(&dir.path.join("a.rs"), ago(50));
        let touched = pipeline::drift(&config, &index).unwrap();
        assert_eq!(touched.modified, 1);

        dir.write("new.rs", "golf hotel india");
        std::fs::remove_file(dir.path.join("b.rs")).unwrap();
        let moved = pipeline::drift(&config, &index).unwrap();
        assert_eq!((moved.modified, moved.added, moved.removed), (1, 1, 1));
        assert_eq!(std::fs::read(config.index_path()).unwrap(), written);
    }

    #[test]
    fn drift_does_not_count_a_blank_or_binary_file_the_index_remembers() {
        let dir = TempDir::new();
        old_file(&dir, "keep.rs", "alpha bravo charlie");
        old_file(&dir, "blank.txt", "   \n\n");
        old_file(&dir, "blob.bin", "head\0\0\0\u{1}\u{2}tail");
        let config = config_for(&dir.path);
        pipeline::index_repo(&config, false).unwrap();
        let drift = pipeline::drift(&config, &held(&config)).unwrap();
        assert!(drift.is_current(), "{drift:?}");

        dir.write("late.txt", "  \n");
        let drift = pipeline::drift(&config, &held(&config)).unwrap();
        assert!(drift.is_current(), "{drift:?}");
    }

    /// Chunks are cut from files the stat says are the same, so what decides
    /// whether to cut again is how the index was cut, not the files. A revision
    /// of the chunker is part of that, and an index cut by another one stands
    /// in for it here.
    #[test]
    fn a_chunking_revision_cuts_every_file_again_when_every_stat_matches() {
        let dir = TempDir::new();
        old_file(&dir, "a.rs", "alpha bravo charlie");
        old_file(&dir, "b.rs", "delta echo foxtrot");
        old_file(&dir, "c.txt", "golf hotel india");
        let config = config_for(&dir.path);
        pipeline::index_repo(&config, false).unwrap();
        let mut older = held(&config);
        assert_eq!(older.chunking, ripsem::chunk::Chunking::of(&config));
        older.chunking = ripsem::chunk::Chunking::default();
        older.save(&config.index_path()).unwrap();
        assert!(held(&config).records.iter().all(|r| r.stat.size > 0));

        let stats = pipeline::index_repo(&config, false).unwrap();
        assert_eq!(counts(&stats), (3, 3, 0, 3));
        assert_eq!(held(&config).chunking, ripsem::chunk::Chunking::of(&config));
        let again = pipeline::index_repo(&config, false).unwrap();
        assert_eq!(counts(&again), (3, 0, 3, 3));
    }

    #[test]
    fn other_chunk_settings_cut_every_file_again_when_every_stat_matches() {
        let dir = TempDir::new();
        let lines: String = (1..=100).map(|n| format!("row {n} bravo\n")).collect();
        old_file(&dir, "long.txt", &lines);
        old_file(&dir, "short.txt", "alpha bravo charlie");
        old_file(&dir, "blank.txt", "  \n");
        let wide = config_for(&dir.path);
        let first = pipeline::index_repo(&wide, false).unwrap();

        let narrow = Config {
            chunk_lines: 10,
            chunk_overlap: 2,
            ..config_for(&dir.path)
        };
        let second = pipeline::index_repo(&narrow, false).unwrap();
        assert_eq!((second.files, second.embedded, second.reused), (2, 2, 0));
        assert!(second.chunks > first.chunks, "{first:?} {second:?}");
        assert_eq!(held(&narrow).chunking, ripsem::chunk::Chunking::of(&narrow));
        assert_eq!(held(&narrow).empties.len(), 1);

        let third = pipeline::index_repo(&wide, false).unwrap();
        assert_eq!((third.embedded, third.chunks), (2, first.chunks));
    }

    /// The model the index was embedded with decides whether anything in it can
    /// be kept, whatever the files look like.
    #[test]
    fn another_model_embeds_every_file_again_when_every_stat_matches() {
        for (model, dims) in [("all-MiniLM-L6-v2", 384), ("bge-base-en-v1.5", 768)] {
            let dir = TempDir::new();
            old_file(&dir, "a.rs", "alpha bravo charlie");
            old_file(&dir, "b.rs", "delta echo foxtrot");
            old_file(&dir, "blank.txt", "  \n");
            let config = config_for(&dir.path);
            pipeline::index_repo(&config, false).unwrap();

            let other = Config {
                model: model.into(),
                ..config_for(&dir.path)
            };
            let stats = pipeline::index_repo(&other, false).unwrap();
            assert_eq!(counts(&stats), (2, 2, 0, 2), "{model}");
            assert_eq!(stats.vectors, 2, "{model}");
            let index = held(&other);
            assert_eq!((index.model.as_str(), index.dims), (model, dims));

            let back = pipeline::index_repo(&config, false).unwrap();
            assert_eq!((back.embedded, back.vectors), (2, 2), "{model}");
        }
    }

    /// The path is part of what a chunk is embedded as, so a file that has only
    /// moved is cut and embedded again, though its size and time are the same
    /// and nothing in it changed.
    #[test]
    fn a_moved_file_is_embedded_again_under_its_new_path() {
        let dir = TempDir::new();
        old_file(&dir, "a.rs", "alpha bravo charlie");
        old_file(&dir, "keep.rs", "delta echo foxtrot");
        old_file(&dir, "blank.txt", "  \n");
        let config = config_for(&dir.path);
        pipeline::index_repo(&config, false).unwrap();
        let before = modified(&dir.path.join("a.rs"));

        std::fs::rename(dir.path.join("a.rs"), dir.path.join("b.rs")).unwrap();
        std::fs::rename(dir.path.join("blank.txt"), dir.path.join("empty.txt")).unwrap();
        assert_eq!(
            modified(&dir.path.join("b.rs")),
            before,
            "a rename keeps the time"
        );
        let stats = pipeline::index_repo(&config, false).unwrap();
        assert_eq!(counts(&stats), (2, 1, 1, 2));
        assert_eq!(stats.vectors, 1);

        let index = held(&config);
        let mut paths: Vec<&str> = index.records.iter().map(|r| r.path.as_str()).collect();
        paths.sort_unstable();
        assert_eq!(paths, ["b.rs", "keep.rs"]);
        assert_ne!(stat_of(&config, "b.rs"), FileStat::UNKNOWN);
        let empties: Vec<&str> = index.empties.iter().map(|e| e.0.as_str()).collect();
        assert_eq!(empties, ["empty.txt"]);
        let hits = pipeline::search(&config, "alpha bravo charlie", 1).unwrap();
        assert_eq!(hits[0].path, "b.rs");

        let again = pipeline::index_repo(&config, false).unwrap();
        assert_eq!(counts(&again), (2, 0, 2, 2));
    }

    #[test]
    fn identical_copies_rank_in_the_same_order_after_an_update_and_a_rebuild() {
        let dir = TempDir::new();
        let body = "fn copy_me() { retry_backoff(); }\n";
        dir.write("z.rs", body);
        let config = config_for(&dir.path);
        pipeline::index_repo(&config, false).unwrap();
        dir.write("a.rs", body);
        pipeline::index_repo(&config, false).unwrap();
        let paths = |hits: Vec<pipeline::SearchHit>| -> Vec<String> {
            hits.into_iter().map(|h| h.path).collect()
        };
        let updated = paths(pipeline::search(&config, "retry backoff", 5).unwrap());
        pipeline::index_repo(&config, true).unwrap();
        let rebuilt = paths(pipeline::search(&config, "retry backoff", 5).unwrap());
        assert_eq!(updated, ["a.rs", "z.rs"]);
        assert_eq!(updated, rebuilt);
    }
}
