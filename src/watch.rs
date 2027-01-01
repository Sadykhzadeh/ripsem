use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use anyhow::{Context, Result};
use notify::event::ModifyKind;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::cli::plural;
use crate::config::Config;
use crate::pipeline::{self, IndexStats};
use crate::walk;

static INDEXING: AtomicBool = AtomicBool::new(false);

/// Why the last attempt to bring a root's index up to date failed, until one
/// succeeds. A server reports it, since nothing else here reaches the client,
/// and it is held per root because one server moves between projects.
static FAILURES: std::sync::Mutex<std::collections::BTreeMap<PathBuf, String>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Whether this process is building or updating the index right now.
pub fn indexing() -> bool {
    INDEXING.load(Ordering::Relaxed)
}

/// Why the index under `root` could not be brought up to date, when this
/// process last tried and failed. `None` once one of its attempts succeeded.
pub fn last_failure(root: &Path) -> Option<String> {
    failures().get(root).cloned()
}

fn failures() -> std::sync::MutexGuard<'static, std::collections::BTreeMap<PathBuf, String>> {
    FAILURES.lock().unwrap_or_else(|e| e.into_inner())
}

/// A line for whoever reads the terminal or the log.
enum Note {
    /// What was indexed, or what is no longer being watched.
    Said(String),
    /// The index could not be brought up to date, or not kept current.
    Failed(String),
}

impl Note {
    fn line(&self) -> &str {
        match self {
            Note::Said(line) | Note::Failed(line) => line,
        }
    }
}

/// The reports are for whoever reads the terminal or the log. A reader that has
/// gone, such as a pipe closed by `| head`, does not stop the index being kept.
pub fn run(config: Config) -> Result<()> {
    keep_current(config, true, |note: Note| {
        let _ = writeln!(
            std::io::stderr(),
            "{}",
            crate::cli::printable_message(note.line())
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
    let root = config.root.clone();
    std::thread::spawn(move || {
        // A failure is logged as one: the default filter shows warnings only,
        // so at `info` the reason an agent's searches find no index would be
        // nowhere at all.
        let report = |note: Note| match &note {
            Note::Said(line) => tracing::info!("{line}"),
            Note::Failed(line) => tracing::warn!("{line}"),
        };
        if let Err(e) = keep_current(config, false, report) {
            let line = format!("stopped keeping the index current: {e:#}");
            failures().insert(root, line.clone());
            tracing::warn!("{line}");
        }
        // A watch that never got as far as an index must not leave searches
        // waiting for one.
        INDEXING.store(false, Ordering::Relaxed);
    });
}

/// What to look at when the system gives this process no watcher. The limits
/// are per user, and a container often has low ones.
const WATCHER_LIMIT: &str = "a system allows each user only so many watchers; on Linux see `fs.inotify.max_user_instances` and `fs.inotify.max_user_watches`";

/// Makes the watcher that sends what it sees to `tx`. Taken as an argument of
/// [`keep_current_with`], so a test can see what a system that gives none
/// leads to; the number of them is limited for all of a user's processes
/// together, which a test run beside others cannot arrange.
type NewWatcher = fn(
    std::sync::mpsc::Sender<notify::Result<notify::Event>>,
) -> notify::Result<RecommendedWatcher>;

fn watcher_sending_to(
    tx: std::sync::mpsc::Sender<notify::Result<notify::Event>>,
) -> notify::Result<RecommendedWatcher> {
    RecommendedWatcher::new(
        move |res: notify::Result<notify::Event>| {
            if !is_read(&res) {
                let _ = tx.send(res);
            }
        },
        notify::Config::default().with_follow_symlinks(false),
    )
}

/// `strict` ends the watch when the first index fails, as a command run by hand
/// should, where a server answering an agent keeps watching and retries on the
/// next change, as it does after any later failure.
fn keep_current(config: Config, strict: bool, report: impl Fn(Note)) -> Result<()> {
    keep_current_with(config, strict, report, watcher_sending_to)
}

fn keep_current_with(
    config: Config,
    strict: bool,
    report: impl Fn(Note),
    new_watcher: NewWatcher,
) -> Result<()> {
    // Watching starts first, so an edit made while the first index is built
    // still reaches it.
    let (tx, rx) = channel();
    let mut watcher = match new_watcher(tx) {
        Ok(watcher) => watcher,
        // `ripsem watch` is run by hand and reports back to whoever ran it, so
        // it stops. A server has an agent waiting on searches and no index to
        // answer them from, so it builds one and goes on without keeping it
        // current: the sender went with the watcher, so the walk below ends
        // once that index is built.
        Err(e) if strict => {
            return Err(anyhow::Error::new(e))
                .with_context(|| format!("could not watch for changes; {WATCHER_LIMIT}"));
        }
        Err(e) => {
            report(Note::Failed(format!(
                "could not watch for changes, so the index is built once and not kept current: {e}; {WATCHER_LIMIT}"
            )));
            return follow(config, strict, &report, &rx, |_| {});
        }
    };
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
    report: &impl Fn(Note),
    events: &Receiver<notify::Result<notify::Event>>,
    mut watch_new: impl FnMut(&[PathBuf]),
) -> Result<()> {
    // Every failure is kept, so a server can say why it has no index to
    // search: its thread reports to a log that shows warnings only.
    let root = config.root.clone();
    let report = |note: Note| {
        if let Note::Failed(line) = &note {
            failures().insert(root.clone(), line.clone());
        }
        report(note);
    };
    match index(&config) {
        Ok(stats) => {
            if let Some(reason) = &stats.rebuilt {
                report(Note::Said(pipeline::rebuilt_line(reason)));
            }
            report(Note::Said(format!(
                "indexed {} ({}); watching for changes",
                plural(stats.files, "file"),
                plural(stats.chunks, "chunk")
            )))
        }
        Err(e) if strict => return Err(e),
        Err(e) => report(Note::Failed(format!(
            "indexing failed, still watching: {e:#}"
        ))),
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
            report(Note::Said(format!("stopped watching: {gone} is gone")));
            return Ok(());
        }
        watch_new(&burst.paths);
        // `ripsem model set` and a rebuild may have happened since the last
        // burst. Indexing under the old settings would overwrite that index.
        match Config::load_again(&config.root, &config) {
            Ok(fresh) => config = fresh,
            Err(e) => report(Note::Failed(format!(
                "config unreadable, keeping the previous one: {e:#}"
            ))),
        }
        // Writes under an ignored `target/` or inside `.git` cannot change the
        // index, so they should not cost a walk of the whole tree.
        if !burst.rescan && !walk::reaches_any(&config, &burst.paths) {
            continue;
        }
        match index(&config) {
            Ok(stats) => {
                if let Some(reason) = &stats.rebuilt {
                    report(Note::Said(pipeline::rebuilt_line(reason)));
                }
                report(Note::Said(format!(
                    "reindexed: {}",
                    plural(stats.chunks, "chunk")
                )))
            }
            // Failures are often transient (a file removed mid-scan, a scanner
            // holding the index open). Quitting would leave the index frozen
            // while a running session keeps querying it.
            Err(e) => report(Note::Failed(format!(
                "reindex failed, still watching: {e:#}"
            ))),
        }
    }
    Ok(())
}

/// Watches `root` and everything under it. Where the system refuses a
/// directory, as it does one the process cannot read, the tree is watched one
/// directory at a time instead, so the rest of it stays watched. Returns whether
/// the recursive watch holds.
fn watch_tree(watcher: &mut RecommendedWatcher, root: &Path, report: &impl Fn(Note)) -> bool {
    if watcher.watch(root, RecursiveMode::Recursive).is_ok() {
        return true;
    }
    let _ = watcher.unwatch(root);
    watch_directories(watcher, root, report);
    false
}

/// Watches each directory under `dir` on its own, without following symbolic
/// links, and reports the ones that could not be watched.
fn watch_directories(watcher: &mut RecommendedWatcher, dir: &Path, report: &impl Fn(Note)) {
    let mut failed: Vec<(PathBuf, notify::Error)> = Vec::new();
    for entry in ignore::WalkBuilder::new(dir)
        .standard_filters(false)
        .hidden(false)
        .build()
        .flatten()
    {
        if entry.file_type().is_some_and(|t| t.is_dir())
            && let Err(e) = watcher.watch(entry.path(), RecursiveMode::NonRecursive)
        {
            failed.push((entry.into_path(), e));
        }
    }
    let Some((first, why)) = failed.first() else {
        return;
    };
    let shown = crate::cli::printable(&crate::cli::show_path(first)).into_owned();
    match failed.len() {
        1 => report(Note::Failed(format!(
            "could not watch {shown}: {why}; changes in it will not be seen"
        ))),
        n => report(Note::Failed(format!(
            "could not watch {}, starting with {shown}: {why}; {WATCHER_LIMIT}; changes in them will not be seen",
            plural(n, "directory")
        ))),
    }
}

fn index(config: &Config) -> Result<IndexStats> {
    INDEXING.store(true, Ordering::Relaxed);
    let result = pipeline::index_repo(config, false);
    INDEXING.store(false, Ordering::Relaxed);
    if result.is_ok() {
        failures().remove(&config.root);
    }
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
            let _ = keep_current(config, false, |note: Note| {
                let _ = tx.send(note.line().to_string());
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

    /// Removing the `.ripsem` directory opts the project out, as `GUIDE.md`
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
                &|note: Note| {
                    let _ = tx.send(note.line().to_string());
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

    /// A system with no watcher left to give used to leave a server with no
    /// index at all, and a search there said to run `ripsem index`, which is
    /// what the server was doing. It builds the index once instead, and says
    /// that it is not kept current and what limit to look at.
    #[test]
    fn a_server_the_system_gives_no_watcher_still_builds_the_index_once() {
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "fn alpha() {}\n");
        let config = Config {
            root: dir.path().to_path_buf(),
            backend: crate::config::Backend::Hash,
            ..Default::default()
        };
        config.create_data_dir().unwrap();
        let none = |_tx| Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch));

        let reports = std::sync::Mutex::new(Vec::new());
        keep_current_with(
            config.clone(),
            false,
            |note: Note| reports.lock().unwrap().push(note.line().to_string()),
            none,
        )
        .expect("a server goes on without a watch");
        let reports = reports.into_inner().unwrap();
        let said = reports.join("\n");
        assert!(said.contains("not kept current"), "{said}");
        assert!(said.contains("max_user_instances"), "{said}");
        assert!(
            reports.iter().any(|line| line.starts_with("indexed")),
            "{said}"
        );
        assert!(config.index_path().is_file());

        // Run by hand it still fails, and names the same limit.
        let refused = match keep_current_with(config, true, |_| {}, none) {
            Err(e) => format!("{e:#}"),
            Ok(()) => panic!("`ripsem watch` has nothing to watch with"),
        };
        assert!(refused.contains("max_user_instances"), "{refused}");
    }

    /// A server builds the first index in a thread of its own, where a failure
    /// reaches nobody: the log shows warnings only, and a search then says
    /// there is no index without saying that building one failed, or why. The
    /// reason is kept for the search to name. Here the data directory is a
    /// file; in practice it is one the process may not write.
    #[test]
    fn the_reason_the_first_index_failed_is_kept_for_a_search_to_name() {
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "fn alpha() {}\n");
        let config = Config {
            root: dir.path().to_path_buf(),
            backend: crate::config::Backend::Hash,
            ..Default::default()
        };
        std::fs::write(config.data_dir(), "not a directory").unwrap();
        assert!(last_failure(&config.root).is_none());

        let (tx, reports) = channel();
        // No event will come, so the watch ends after the first index.
        let (_, incoming) = channel();
        let watched = config.clone();
        std::thread::spawn(move || {
            let _ = follow(
                watched,
                false,
                &|note: Note| {
                    let _ = tx.send((matches!(note, Note::Failed(_)), note.line().to_string()));
                },
                &incoming,
                |_| {},
            );
        });
        let (failed, line) = reports.recv().expect("a report of the failure");
        assert!(failed, "reported as a failure: {line}");
        assert!(line.contains("is not a directory"), "{line}");

        let kept = last_failure(&config.root).expect("the reason is kept");
        assert!(kept.contains("is not a directory"), "{kept}");
        let refused = match pipeline::definitions(&config, "alpha", None) {
            Err(e) => e,
            Ok(_) => panic!("there is no index to answer from"),
        };
        let message = format!("{refused:#}");
        assert!(message.contains("no index yet"), "{message}");
        assert!(message.contains("is not a directory"), "{message}");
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
                &|note: Note| {
                    let _ = tx.send(note.line().to_string());
                },
                &incoming,
                |_| {},
            );
        });
        // Waits as long as the watch takes: a loaded machine can hold an index
        // of two files up for longer than any bound worth setting.
        let first = reports.recv().expect("a report of the failure");
        assert!(first.contains("failed"), "{first}");

        std::fs::remove_dir(dir.path().join(".ripsem/index.bin")).unwrap();
        dir.write("b.rs", "fn b() {}\n");
        events
            .send(Ok(
                Event::new(EventKind::Create(CreateKind::File)).add_path(dir.path().join("b.rs"))
            ))
            .unwrap();
        // The watch ends once it has seen the last event, so a reindex it never
        // reports fails the line below instead of leaving it waiting.
        drop(events);
        let next = reports.recv().expect("a report of the reindex");
        assert!(next.starts_with("reindexed"), "{next}");
        assert!(dir.path().join(".ripsem/index.bin").is_file());
    }
}
