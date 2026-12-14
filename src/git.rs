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
    let probe = Command::new("git")
        .arg("-C")
        .arg(&dir)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .context("could not run git, which --since needs; is it installed and on PATH?")?;
    anyhow::ensure!(probe.status.success(), "{dir} is not in a git repository");
    git(
        &dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
    )
    .map_err(|_| unknown_revision(&dir, rev))?;
    let tracked = git(
        &dir,
        &["diff", "--name-only", "-z", "--relative", rev, "--"],
    )?;
    let untracked = git(&dir, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    Ok(tracked
        .split('\0')
        .chain(untracked.split('\0'))
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect())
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

fn git(dir: &str, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .context("could not run git")?;
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            args[0],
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
}
