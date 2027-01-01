use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

/// The files under `root` that differ from `rev` as the working tree has them:
/// the tracked files changed or removed since `rev`, and the untracked ones.
/// Paths are relative to `root` with forward slashes, as the index holds them.
/// Git runs with explicit arguments and no shell.
pub fn changed_since(root: &Path, rev: &str) -> Result<HashSet<String>> {
    if rev.is_empty() || rev.starts_with('-') {
        bail!("'{rev}' is not a revision");
    }
    let dir = crate::cli::show_path(root);
    let probe = command(&dir)
        .args(["rev-parse", "--is-inside-work-tree"])
        // The message is told apart below by its English wording.
        .env("LC_ALL", "C")
        .output()
        .context("could not run git, which --since needs; is it installed and on PATH?")?;
    if !probe.status.success() {
        let said = String::from_utf8_lossy(&probe.stderr);
        let said = said.trim();
        // "(or any of the parent directories)" is said when there is no
        // repository; one that git refuses or cannot read has another reason,
        // such as an owner it does not trust, and often the command to run.
        anyhow::ensure!(
            !said.is_empty() && !said.contains("not a git repository (or any"),
            "{dir} is not in a git repository"
        );
        bail!(
            "git refuses the repository at {dir}: {}",
            said.strip_prefix("fatal: ").unwrap_or(said)
        );
    }
    // Named first as git reads it, then peeled: `:/text` takes the rest of the
    // string as its pattern, so `^{commit}` cannot be appended to it.
    let named = git(&dir, &["rev-parse", "--verify", "--quiet", rev])
        .map_err(|_| unknown_revision(&dir, rev))?;
    git(
        &dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{}^{{commit}}", named.trim()),
        ],
    )
    .map_err(|_| unknown_revision(&dir, rev))?;
    let tracked = git(
        &dir,
        &["diff", "--name-only", "-z", "--relative", rev, "--"],
    )?;
    let untracked = git(&dir, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    let mut changed: HashSet<String> = tracked
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect();
    // A repository cloned inside is listed as one untracked directory, and a
    // submodule is one entry of the diff, so their files are asked for there.
    for path in untracked.split('\0').filter(|path| !path.is_empty()) {
        match path.strip_suffix('/') {
            Some(nested) if is_repository(&root.join(nested)) => {
                add_under(&mut changed, nested, all_files(&root.join(nested))?)
            }
            _ => {
                changed.insert(path.to_string());
            }
        }
    }
    for entry in git(&dir, &["ls-files", "--stage", "-z"])?.split('\0') {
        let Some((_, path)) = entry
            .split_once('\t')
            .filter(|(mode, _)| mode.starts_with("160000 "))
        else {
            continue;
        };
        let below = root.join(path);
        if !is_repository(&below) {
            continue;
        }
        // The commit the submodule was at in `rev`. All of its files count
        // when it was not there then, or no longer holds that commit.
        let then = git(
            &dir,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{}:./{path}", named.trim()),
            ],
        )
        .and_then(|commit| changed_since(&below, commit.trim()));
        let files = match then {
            Ok(files) => files,
            Err(_) => all_files(&below)?,
        };
        add_under(&mut changed, path, files);
    }
    Ok(changed)
}

fn add_under(changed: &mut HashSet<String>, dir: &str, files: HashSet<String>) {
    changed.extend(files.into_iter().map(|file| format!("{dir}/{file}")));
}

/// Whether `path` is the top of a repository that git can read. A link to one is
/// not followed, since it can lead back to where it lies, and for a `.git` that
/// holds no repository git answers for the one around it.
fn is_repository(path: &Path) -> bool {
    !path.is_symlink()
        && path.join(".git").exists()
        && git(&crate::cli::show_path(path), &["rev-parse", "--show-cdup"])
            .is_ok_and(|up| up.trim().is_empty())
}

/// Every file of the repository at `root`, those of the repositories inside it
/// included.
fn all_files(root: &Path) -> Result<HashSet<String>> {
    // Its configuration came with its files, so the monitor it may name, a
    // command git would run to list them, is turned off.
    let listed = git(
        &crate::cli::show_path(root),
        &[
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ],
    )?;
    let mut files = HashSet::new();
    for path in listed.split('\0').filter(|path| !path.is_empty()) {
        let path = path.trim_end_matches('/');
        let below = root.join(path);
        match is_repository(&below) {
            true => add_under(&mut files, path, all_files(&below)?),
            false => {
                files.insert(path.to_string());
            }
        }
    }
    Ok(files)
}

/// Whether a revision of this shape names a commit that a shallow clone may
/// lack: one counted back from another (`HEAD~1`, `HEAD^`) or a hexadecimal
/// object name. A plain name such as `nosuchrev` is not one of those.
fn could_be_missing_history(rev: &str) -> bool {
    let relative = rev.contains('~') || rev.contains('^');
    let hex = (4..=40).contains(&rev.len()) && rev.bytes().all(|b| b.is_ascii_hexdigit());
    relative || hex
}

fn unknown_revision(dir: &str, rev: &str) -> anyhow::Error {
    if git(dir, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_err() {
        return anyhow::anyhow!("unknown revision '{rev}': this repository has no commits yet");
    }
    let shallow =
        git(dir, &["rev-parse", "--is-shallow-repository"]).is_ok_and(|out| out.trim() == "true");
    if shallow && could_be_missing_history(rev) {
        anyhow::anyhow!(
            "unknown revision '{rev}': this is a shallow clone, which holds only part of the history; `git fetch --unshallow` fetches the rest"
        )
    } else {
        anyhow::anyhow!("unknown revision '{rev}'")
    }
}

/// `git -C dir`. A hook is run with variables that name the repository it runs
/// for, under which git takes `dir` for the top of its work tree and answers
/// for that repository inside a nested one. They are left out wherever git
/// finds a repository from `dir` without them.
fn command(dir: &str) -> Command {
    const HOOK: [&str; 3] = ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"];
    let mut command = Command::new("git");
    command.arg("-C").arg(dir);
    if HOOK.iter().any(|name| std::env::var_os(name).is_some()) {
        let mut probe = Command::new("git");
        probe.arg("-C").arg(dir).args(["rev-parse", "--git-dir"]);
        for name in HOOK {
            probe.env_remove(name);
        }
        if probe.output().is_ok_and(|out| out.status.success()) {
            for name in HOOK {
                command.env_remove(name);
            }
        }
    }
    command
}

fn git(dir: &str, args: &[&str]) -> Result<String> {
    let output = command(dir)
        .args(args)
        .output()
        .context("could not run git")?;
    if !output.status.success() {
        let command = match args {
            ["-c", _, command, ..] => command,
            _ => &args[0],
        };
        bail!(
            "git {command} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_relative_or_hex_revision_can_be_missing_for_want_of_history() {
        for rev in [
            "HEAD~1",
            "HEAD^",
            ":/^one",
            "main~3",
            "v1.2^2",
            "1a2b3c4",
            "deadbeefcafe",
        ] {
            assert!(could_be_missing_history(rev), "{rev}");
        }
        for rev in ["nosuchrev", "feature-x", "v1.2", "docs", "HEAD", "fab1z"] {
            assert!(!could_be_missing_history(rev), "{rev}");
        }
    }

    fn run(dir: &Path, args: &[&str]) -> bool {
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    fn have_git() -> bool {
        cfg!(unix) && Command::new("git").arg("--version").output().is_ok()
    }

    fn sorted(set: HashSet<String>) -> Vec<String> {
        let mut v: Vec<String> = set.into_iter().collect();
        v.sort();
        v
    }

    #[test]
    fn since_reads_a_rename_a_delete_and_a_new_file_in_a_subdirectory_root() {
        if !have_git() {
            return;
        }
        let dir = crate::testutil::TempDir::new();
        dir.write("sub/old.rs", "fn a() {}\n");
        dir.write("sub/gone.rs", "fn b() {}\n");
        dir.write("outside.rs", "fn c() {}\n");
        assert!(run(dir.path(), &["init", "-q"]));
        assert!(run(dir.path(), &["add", "-A"]));
        assert!(run(dir.path(), &["commit", "-q", "-m", "one"]));
        std::fs::rename(dir.path().join("sub/old.rs"), dir.path().join("sub/new.rs")).unwrap();
        std::fs::remove_file(dir.path().join("sub/gone.rs")).unwrap();
        dir.write("sub/fresh.rs", "fn d() {}\n");
        dir.write("outside.rs", "fn e() {}\n");
        let found = sorted(changed_since(&dir.path().join("sub"), "HEAD").unwrap());
        assert!(found.contains(&"new.rs".to_string()), "{found:?}");
        assert!(found.contains(&"fresh.rs".to_string()), "{found:?}");
        assert!(found.contains(&"gone.rs".to_string()), "{found:?}");
        assert!(!found.iter().any(|p| p.contains("outside")), "{found:?}");
    }

    #[test]
    fn since_names_what_is_wrong_with_the_repository_or_the_revision() {
        if !have_git() {
            return;
        }
        let dir = crate::testutil::TempDir::new();
        let err = changed_since(dir.path(), "HEAD").unwrap_err().to_string();
        assert!(err.contains("not in a git repository"), "{err}");
        assert!(run(dir.path(), &["init", "-q"]));
        dir.write("a.rs", "fn a() {}\n");
        let err = changed_since(dir.path(), "HEAD").unwrap_err().to_string();
        assert!(err.contains("no commits yet"), "{err}");
        assert!(run(dir.path(), &["add", "-A"]));
        assert!(run(dir.path(), &["commit", "-q", "-m", "one"]));
        dir.write("b.rs", "fn b() {}\n");
        assert!(run(dir.path(), &["add", "-A"]));
        assert!(run(dir.path(), &["commit", "-q", "-m", "two"]));
        let err = changed_since(dir.path(), "nosuchrev")
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown revision 'nosuchrev'"), "{err}");
        for odd in ["HEAD:a.rs", "HEAD^{tree}", "a.rs", "..", "HEAD..HEAD", "\n"] {
            assert!(changed_since(dir.path(), odd).is_err(), "{odd:?}");
        }
    }

    #[test]
    fn since_works_on_a_detached_head_and_with_unusual_ref_names() {
        if !have_git() {
            return;
        }
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "fn a() {}\n");
        assert!(run(dir.path(), &["init", "-q"]));
        assert!(run(dir.path(), &["add", "-A"]));
        assert!(run(dir.path(), &["commit", "-q", "-m", "one"]));
        assert!(run(
            dir.path(),
            &["tag", "-a", "-m", "release", "v1.0\u{e9}"]
        ));
        assert!(run(dir.path(), &["branch", "feature/a.b/\u{4e2d}"]));
        dir.write("b.rs", "fn b() {}\n");
        assert!(run(dir.path(), &["add", "-A"]));
        assert!(run(dir.path(), &["commit", "-q", "-m", "fix: one"]));
        assert!(run(dir.path(), &["checkout", "-q", "--detach", "HEAD"]));
        for rev in ["v1.0\u{e9}", "feature/a.b/\u{4e2d}", "HEAD~1", "HEAD^"] {
            let found = changed_since(dir.path(), rev);
            assert_eq!(
                found.map(sorted).ok(),
                Some(vec!["b.rs".to_string()]),
                "{rev}"
            );
        }
    }

    #[test]
    fn since_in_a_shallow_clone_explains_the_missing_history() {
        if !have_git() {
            return;
        }
        let origin = crate::testutil::TempDir::new();
        origin.write("a.rs", "fn a() {}\n");
        assert!(run(origin.path(), &["init", "-q"]));
        assert!(run(origin.path(), &["add", "-A"]));
        assert!(run(origin.path(), &["commit", "-q", "-m", "one"]));
        origin.write("b.rs", "fn b() {}\n");
        assert!(run(origin.path(), &["add", "-A"]));
        assert!(run(origin.path(), &["commit", "-q", "-m", "two"]));
        let clone = crate::testutil::TempDir::new();
        let url = format!("file://{}", origin.path().display());
        assert!(run(
            clone.path(),
            &["clone", "-q", "--depth", "1", &url, "."]
        ));
        let err = changed_since(clone.path(), "HEAD~1")
            .unwrap_err()
            .to_string();
        assert!(err.contains("shallow clone"), "{err}");
        assert!(changed_since(clone.path(), "HEAD").unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn since_does_not_descend_through_a_link_or_a_broken_repository_in_a_nested_one() {
        if !have_git() {
            return;
        }
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "fn a() {}\n");
        assert!(run(dir.path(), &["init", "-q"]));
        assert!(run(dir.path(), &["add", "-A"]));
        assert!(run(dir.path(), &["commit", "-q", "-m", "one"]));
        let nested = dir.path().join("nested");
        dir.write("nested/c.rs", "fn c() {}\n");
        assert!(run(&nested, &["init", "-q"]));
        std::os::unix::fs::symlink(".", nested.join("loop")).unwrap();
        for sub in ["emptied", "moved"] {
            dir.write(&format!("nested/{sub}/b.rs"), "fn b() {}\n");
            let at = nested.join(sub);
            assert!(run(&at, &["init", "-q"]));
            assert!(run(&at, &["add", "-A"]));
            assert!(run(&at, &["commit", "-q", "-m", "one"]));
            assert!(run(&nested, &["add", sub]));
            std::fs::remove_dir_all(at.join(".git")).unwrap();
        }
        // What is left of a submodule whose repository was removed: git answers
        // for the one around it, or for none.
        std::fs::create_dir(nested.join("emptied/.git")).unwrap();
        std::fs::write(nested.join("moved/.git"), "gitdir: /nonexistent\n").unwrap();
        let found = sorted(changed_since(dir.path(), "HEAD").unwrap());
        assert_eq!(
            found,
            [
                "nested/c.rs",
                "nested/emptied",
                "nested/loop",
                "nested/moved"
            ]
        );
    }

    #[test]
    fn since_runs_no_monitor_that_a_nested_repository_configures() {
        if !have_git() {
            return;
        }
        let dir = crate::testutil::TempDir::new();
        assert!(run(dir.path(), &["init", "-q"]));
        dir.write("a.rs", "fn a() {}\n");
        assert!(run(dir.path(), &["add", "-A"]));
        assert!(run(dir.path(), &["commit", "-q", "-m", "one"]));
        dir.write("nested/c.rs", "fn c() {}\n");
        let nested = dir.path().join("nested");
        assert!(run(&nested, &["init", "-q"]));
        assert!(run(&nested, &["add", "-A"]));
        let marker = dir.path().join(".git/ran");
        let monitor = format!("echo >'{}'; false", marker.display());
        assert!(run(&nested, &["config", "core.fsmonitor", &monitor]));
        let found = sorted(changed_since(dir.path(), "HEAD").unwrap());
        assert_eq!(found, ["nested/c.rs"]);
        assert!(!marker.exists());
    }
}
