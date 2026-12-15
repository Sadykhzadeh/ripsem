use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use anyhow::Result;
use notify::event::ModifyKind;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::cli::plural;
use crate::config::Config;
use crate::pipeline::{self, IndexStats};
use crate::walk;

static INDEXING: AtomicBool = AtomicBool::new(false);

/// Whether this process is building or updating the index right now.
pub fn indexing() -> bool {
    INDEXING.load(Ordering::Relaxed)
}

/// The reports are for whoever reads the terminal or the log. A reader that has
/// gone, such as a pipe closed by `| head`, does not stop the index being kept.
pub fn run(config: Config) -> Result<()> {
    keep_current(config, true, |line| {
        let _ = writeln!(
            std::io::stderr(),
            "{}",
            crate::cli::printable_message(&line)
        );
    })
}

/// Keeps the index current from a thread of its own, for `ripsem mcp`: an
/// agent edits files all day, and a server that only reads the index would
/// answer from code that no longer exists.
///
/// The first index counts as underway from here, not from the thread's first
/// walk, so a search that arrives while the watcher is being set up is told the
/// index is on its way instead of that there is none.
pub fn spawn(config: Config) {
    INDEXING.store(true, Ordering::Relaxed);
    std::thread::spawn(move || {
        if let Err(e) = keep_current(config, false, |line| tracing::info!("{line}")) {
            tracing::warn!("stopped keeping the index current: {e:#}");
        }
        // A watch that never got as far as an index must not leave searches
        // waiting for one.
        INDEXING.store(false, Ordering::Relaxed);
    });
}

/// `strict` ends the watch when the first index fails, as a command run by hand
/// should, where a server answering an agent keeps watching and retries on the
/// next change, as it does after any later failure.
fn keep_current(config: Config, strict: bool, report: impl Fn(String)) -> Result<()> {
    // Watching starts first, so an edit made while the first index is built
    // still reaches it.
    let (tx, rx) = channel();
    let mut watcher = RecommendedWatcher::new(
        move |res: notify::Result<notify::Event>| {
            if !is_read(&res) {
                let _ = tx.send(res);
            }
        },
        notify::Config::default().with_follow_symlinks(false),
    )?;
    let recursive = watch_tree(&mut watcher, &config.root, &report);
    follow(config, strict, &report, &rx, |paths| {
        // Directories made since the watch began get their own watches when
        // the watch is one directory at a time.
        if !recursive {
            for path in paths {
                if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
                    watch_directories(&mut watcher, path, &report);
                }
            }
        }
    })
}

/// The index, then the index again after each burst of `events` that reaches a
/// file it keeps, until the events end. `watch_new` is given the paths of each
/// burst before it is indexed. The events come from the caller, so a test can
/// send them without a watcher of the operating system, whose number the
/// system limits for every process of the user together.
fn follow(
    mut config: Config,
    strict: bool,
    report: impl Fn(String),
    events: &Receiver<notify::Result<notify::Event>>,
    mut watch_new: impl FnMut(&[PathBuf]),
) -> Result<()> {
    match index(&config) {
        Ok(stats) => {
            if let Some(reason) = &stats.rebuilt {
                report(pipeline::rebuilt_line(reason));
            }
            report(format!(
                "indexed {} ({}); watching for changes",
                plural(stats.files, "file"),
                plural(stats.chunks, "chunk")
            ))
        }
        Err(e) if strict => return Err(e),
        Err(e) => report(format!("indexing failed, still watching: {e:#}")),
    }

    while let Ok(first) = events.recv() {
        let mut burst = Burst::default();
        burst.add(first);
        std::thread::sleep(Duration::from_millis(300));
        while let Ok(more) = events.try_recv() {
            burst.add(more);
        }
        // A project whose `.ripsem` directory was removed, with its root, has
        // opted out. Indexing on would write a new index with default settings
        // into the directory it was removed from.
        if !config.data_dir().is_dir() {
            let data_dir = config.data_dir();
            let gone = crate::cli::printable(&crate::cli::show_path(&data_dir)).into_owned();
            report(format!("stopped watching: {gone} is gone"));
            return Ok(());
        }
        watch_new(&burst.paths);
        // `ripsem model set` and a rebuild may have happened since the last
        // burst. Indexing under the old settings would overwrite that index.
        match Config::load_again(&config.root, &config) {
            Ok(fresh) => config = fresh,
            Err(e) => report(format!(
                "config unreadable, keeping the previous one: {e:#}"
            )),
        }
        // Writes under an ignored `target/` or inside `.git` cannot change the
        // index, so they should not cost a walk of the whole tree.
        if !burst.rescan && !walk::reaches_any(&config, &burst.paths) {
            continue;
        }
        match index(&config) {
            Ok(stats) => {
                if let Some(reason) = &stats.rebuilt {
                    report(pipeline::rebuilt_line(reason));
                }
                report(format!("reindexed: {}", plural(stats.chunks, "chunk")))
            }
            // Failures are often transient (a file removed mid-scan, a scanner
            // holding the index open). Quitting would leave the index frozen
            // while a running session keeps querying it.
            Err(e) => report(format!("reindex failed, still watching: {e:#}")),
        }
    }
    Ok(())
}

/// Watches `root` and everything under it. Where the system refuses a
/// directory, as it does one the process cannot read, the tree is watched one
/// directory at a time instead, so the rest of it stays watched. Returns whether
/// the recursive watch holds.
fn watch_tree(watcher: &mut RecommendedWatcher, root: &Path, report: &impl Fn(String)) -> bool {
    if watcher.watch(root, RecursiveMode::Recursive).is_ok() {
        return true;
    }
    let _ = watcher.unwatch(root);
    watch_directories(watcher, root, report);
    false
}

/// Watches each directory under `dir` on its own, without following symbolic
/// links, and reports the ones that could not be watched.
fn watch_directories(watcher: &mut RecommendedWatcher, dir: &Path, report: &impl Fn(String)) {
    let mut failed: Vec<PathBuf> = Vec::new();
    for entry in ignore::WalkBuilder::new(dir)
        .standard_filters(false)
        .hidden(false)
        .build()
        .flatten()
    {
        if entry.file_type().is_some_and(|t| t.is_dir())
            && watcher
                .watch(entry.path(), RecursiveMode::NonRecursive)
                .is_err()
        {
            failed.push(entry.into_path());
        }
    }
    let Some(first) = failed.first() else {
        return;
    };
    let shown = crate::cli::printable(&crate::cli::show_path(first)).into_owned();
    match failed.len() {
        1 => report(format!(
            "could not watch {shown}; changes in it will not be seen"
        )),
        n => report(format!(
            "could not watch {}, starting with {shown}; changes in them will not be seen",
            plural(n, "directory")
        )),
    }
}

fn index(config: &Config) -> Result<IndexStats> {
    INDEXING.store(true, Ordering::Relaxed);
    let result = pipeline::index_repo(config, false);
    INDEXING.store(false, Ordering::Relaxed);
    result
}

/// Everything that arrived within one debounce window.
#[derive(Default)]
struct Burst {
    paths: Vec<PathBuf>,
    /// The watcher lost events or reported an error, so `paths` is incomplete.
    rescan: bool,
}

/// Reading a file changes nothing. inotify reports every open, and a reindex
/// opens every file, so counting reads would set off the next reindex forever.
/// The watch also reads the config on each burst, so a read that woke the watch
/// would make it read the config again, and so on for as long as it ran.
fn is_read(event: &notify::Result<notify::Event>) -> bool {
    matches!(event, Ok(event) if matches!(event.kind, EventKind::Access(_)))
}

impl Burst {
    fn add(&mut self, event: notify::Result<notify::Event>) {
        match event {
            Ok(event) => {
                self.rescan |= event.need_rescan();
                // Windows reports a directory as modified, after the event for
                // the file in it, whenever an entry is added or removed. The
                // entry has its own event; a rename of the directory does not
                // come as this kind.
                let touched = matches!(
                    event.kind,
                    EventKind::Modify(ModifyKind::Any | ModifyKind::Metadata(_))
                );
                self.paths
                    .extend(event.paths.into_iter().filter(|p| !(touched && p.is_dir())));
            }
            Err(_) => self.rescan = true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::Event;
    use notify::event::{
        AccessKind, AccessMode, CreateKind, DataChange, Flag, MetadataKind, ModifyKind, RenameMode,
    };

    #[test]
    fn reading_a_file_is_not_a_change() {
        for access in [
            AccessKind::Open(AccessMode::Any),
            AccessKind::Close(AccessMode::Read),
        ] {
            assert!(is_read(&Ok(
                Event::new(EventKind::Access(access)).add_path("a.rs".into())
            )));
        }
        let write = Ok(
            Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
                .add_path("a.rs".into()),
        );
        assert!(!is_read(&write));
        let mut burst = Burst::default();
        burst.add(write);
        assert_eq!(burst.paths, [PathBuf::from("a.rs")]);
    }

    #[test]
    fn a_directory_whose_entries_changed_is_not_a_change_of_its_own() {
        let dir = crate::testutil::TempDir::new();
        dir.write("src/a.rs", "fn a() {}");
        let src = dir.path().join("src");
        let on = |kind: ModifyKind, path: &PathBuf| {
            let mut burst = Burst::default();
            burst.add(Ok(
                Event::new(EventKind::Modify(kind)).add_path(path.clone())
            ));
            burst.paths
        };
        assert!(on(ModifyKind::Any, &src).is_empty());
        assert!(on(ModifyKind::Metadata(MetadataKind::Any), &src).is_empty());
        assert_eq!(on(ModifyKind::Any, &src.join("a.rs")), [src.join("a.rs")]);
        assert_eq!(
            on(ModifyKind::Name(RenameMode::Any), &src),
            vec![src.clone()]
        );

        let mut burst = Burst::default();
        burst.add(Ok(
            Event::new(EventKind::Create(CreateKind::Folder)).add_path(src.clone())
        ));
        assert_eq!(burst.paths, [src]);
    }

    #[test]
    fn a_rescan_event_is_a_change_of_its_own() {
        let mut burst = Burst::default();
        burst.add(Ok(Event::new(EventKind::Other).set_flag(Flag::Rescan)));
        assert!(burst.rescan);
        assert!(burst.paths.is_empty());
    }

    /// The watch reads the config after each burst. Those reads must not wake it
    /// again, or a config it cannot parse is reported once a second with nothing
    /// changed.
    #[test]
    fn reading_the_config_does_not_wake_the_watch() {
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "fn a() {}\n");
        let config = Config {
            root: dir.path().to_path_buf(),
            backend: crate::config::Backend::Hash,
            ..Default::default()
        };
        config.create_data_dir().unwrap();

        let (tx, reports) = channel();
        std::thread::spawn(move || {
            let _ = keep_current(config, false, |line| {
                let _ = tx.send(line);
            });
        });
        let wait = Duration::from_secs(20);
        let first = reports
            .recv_timeout(wait)
            .expect("a report of the first index");
        assert!(first.starts_with("indexed"), "{first}");

        std::fs::write(dir.path().join(".ripsem/config.toml"), "broken = [\n").unwrap();
        let report = reports
            .recv_timeout(wait)
            .expect("a report of the unreadable config");
        assert!(report.starts_with("config unreadable"), "{report}");
        // One write can arrive as more than one burst when the system is slow,
        // and each of those reports the config again. Let them all arrive, then
        // see whether reading the config keeps the watch waking on its own.
        std::thread::sleep(Duration::from_millis(1500));
        let _ = reports.try_iter().count();
        std::thread::sleep(Duration::from_millis(1500));
        let after: Vec<String> = reports.try_iter().collect();
        let unreadable = after
            .iter()
            .filter(|line| line.starts_with("config unreadable"))
            .count();
        assert_eq!(unreadable, 0, "{after:?}");
    }

    /// Removing the `.ripsem` directory opts the project out, as `README.md`
    /// says of a subdirectory. The watch must not write a new index into the
    /// directory it left, so it ends with a report instead.
    #[test]
    fn a_watch_ends_when_its_data_directory_is_removed() {
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "fn a() {}\n");
        let config = Config {
            root: dir.path().to_path_buf(),
            backend: crate::config::Backend::Hash,
            ..Default::default()
        };
        config.create_data_dir().unwrap();

        let (tx, reports) = channel();
        let (events, incoming) = channel();
        let (done, finished) = channel();
        let data_dir = config.data_dir();
        std::thread::spawn(move || {
            let _ = follow(
                config,
                false,
                |line| {
                    let _ = tx.send(line);
                },
                &incoming,
                |_| {},
            );
            let _ = done.send(());
        });
        let wait = Duration::from_secs(20);
        let first = reports
            .recv_timeout(wait)
            .expect("a report of the first index");
        assert!(first.starts_with("indexed"), "{first}");

        std::fs::remove_dir_all(&data_dir).unwrap();
        events
            .send(Ok(Event::new(EventKind::Modify(ModifyKind::Data(
                DataChange::Content,
            )))
            .add_path(dir.path().join("a.rs"))))
            .unwrap();
        finished
            .recv_timeout(wait)
            .expect("the watch ends once its directory is gone");
        assert!(
            !data_dir.exists(),
            "the watch wrote {} again",
            data_dir.display()
        );
        let last: Vec<String> = reports.try_iter().collect();
        assert!(
            last.iter().any(|line| line.starts_with("stopped watching")),
            "{last:?}"
        );
    }

    /// A scanner holding the index file open fails a save, and the server
    /// that watches for an agent's edits must not stop watching for it.
    #[test]
    fn a_first_index_that_fails_does_not_end_the_watch() {
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "fn a() {}\n");
        let config = Config {
            root: dir.path().to_path_buf(),
            backend: crate::config::Backend::Hash,
            ..Default::default()
        };
        config.create_data_dir().unwrap();
        // A rename cannot replace a directory, so saving the index fails.
        std::fs::create_dir(config.index_path()).unwrap();

        // The events are sent by hand: a watcher of the operating system needs
        // one of the few inotify instances the system gives all of a user's
        // processes, and a test run beside others can find none left.
        let (tx, reports) = channel();
        let (events, incoming) = channel();
        std::thread::spawn(move || {
            let _ = follow(
                config,
                false,
                |line| {
                    let _ = tx.send(line);
                },
                &incoming,
                |_| {},
            );
        });
        let wait = Duration::from_secs(20);
        let first = reports.recv_timeout(wait).expect("a report of the failure");
        assert!(first.contains("failed"), "{first}");

        std::fs::remove_dir(dir.path().join(".ripsem/index.bin")).unwrap();
        dir.write("b.rs", "fn b() {}\n");
        events
            .send(Ok(
                Event::new(EventKind::Create(CreateKind::File)).add_path(dir.path().join("b.rs"))
            ))
            .unwrap();
        let next = reports.recv_timeout(wait).expect("a report of the reindex");
        assert!(next.starts_with("reindexed"), "{next}");
        assert!(dir.path().join(".ripsem/index.bin").is_file());
    }
}
