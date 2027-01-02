use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{CommandFactory, Parser, Subcommand};
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::config::{Backend, Config, replace_file};
use crate::index::{self, Index};
use crate::jsonc;
use crate::scope::Scope;
use crate::{embed, mcp, model, pipeline, walk, watch};

/// Prints a line to stdout. A reader that has gone away, as `head` does once it
/// has what it wants, ends the program quietly instead of panicking.
macro_rules! out {
    () => {
        write_line(format_args!(""))
    };
    ($($arg:tt)*) => {
        write_line(format_args!($($arg)*))
    };
}

fn write_line(line: std::fmt::Arguments) {
    let mut stdout = std::io::stdout().lock();
    if let Err(e) = stdout
        .write_fmt(line)
        .and_then(|()| stdout.write_all(b"\n"))
    {
        stdout_failed(&e);
    }
}

/// Writes bytes that do not end a line. They are flushed here, since a failure
/// of the flush at exit is not reported.
fn write_bytes(bytes: &[u8]) {
    let mut stdout = std::io::stdout().lock();
    if let Err(e) = stdout.write_all(bytes).and_then(|()| stdout.flush()) {
        stdout_failed(&e);
    }
}

fn stdout_failed(e: &std::io::Error) -> ! {
    if e.kind() != std::io::ErrorKind::BrokenPipe {
        eprintln!("Error: failed printing to stdout: {e}");
        std::process::exit(1);
    }
    std::process::exit(0);
}

fn limit(text: &str) -> Result<usize, String> {
    match text.parse::<usize>() {
        Ok(0) | Err(_) => Err("must be a whole number, 1 or more".to_string()),
        Ok(n) => Ok(n),
    }
}

fn tree_depth(text: &str) -> Result<usize, String> {
    match text.parse::<usize>() {
        Ok(n) if (1..=8).contains(&n) => Ok(n),
        _ => Err("must be a whole number from 1 to 8".to_string()),
    }
}

fn offset(text: &str) -> Result<usize, String> {
    text.parse::<usize>()
        .map_err(|_| "must be a whole number, 0 or more".to_string())
}

fn score(text: &str) -> Result<f32, String> {
    match text.parse::<f32>() {
        Ok(score) if (0.0..=1.0).contains(&score) => Ok(score),
        _ => Err("must be a number from 0 to 1".to_string()),
    }
}

#[derive(Parser)]
#[command(name = "ripsem", version, about = "Local semantic code search")]
pub struct Cli {
    /// Project directory. Defaults to the nearest parent of the current
    /// directory that holds a `.ripsem` directory, or the current directory.
    #[arg(long, global = true)]
    pub path: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Create the local config for this directory.
    #[command(after_long_help = "Examples:
  ripsem init
  ripsem --path ../other-repo init")]
    Init,
    /// Build or update the index for this directory.
    #[command(after_long_help = "Examples:
  ripsem index
  ripsem index --force                re-embed every file
  ripsem index --dry-run              list what would be indexed, and why files are left out")]
    Index {
        /// Embed every file again instead of reusing the unchanged ones.
        #[arg(long)]
        force: bool,
        /// List the files that would be indexed, then count the files left out
        /// and why, and exit, without building embeddings or writing the index.
        /// Useful for checking which ignore/exclude/config patterns are in
        /// effect.
        #[arg(long)]
        dry_run: bool,
    },
    /// Find code by an identifier, an error message or a description.
    #[command(after_long_help = "Examples:
  ripsem search where is auth set up
  ripsem search retry on failure -k 5 --lang rust
  ripsem search verify_password -l -0 | xargs -0 wc -l
  ripsem search -e 'backoff|jitter' retry on failure
  ripsem search --since main 'retry on failure'
  echo 'parse_header' | ripsem search - --context 0")]
    Search {
        /// What to look for, in any of those shapes. Several words need no
        /// quotes: `ripsem search where is auth set up` is one query. `-`, or
        /// no words with stdin piped, reads the query from stdin instead, so a
        /// long question or an editor selection can be piped in.
        #[arg(num_args = 0..)]
        query: Vec<String>,
        #[command(flatten)]
        opts: SearchOpts,
    },
    /// Find the code nearest to a location already in the index.
    ///
    /// Takes `src/auth.rs:40-72`, a single line such as `src/auth.rs:40` (or
    /// `src/auth.rs:40:5` with a column), a bare path for the whole file, or a
    /// declaration's name such as `refresh` or `Session::refresh`. It uses the
    /// stored vectors, so no model runs.
    #[command(after_long_help = "Examples:
  ripsem similar src/auth.rs:40-72
  ripsem similar src/auth.rs:40
  ripsem similar Session::refresh
  ripsem similar src/auth.rs --lang rust -k 5")]
    Similar {
        /// `path`, `path:LINE`, `path:LINE:COLUMN` or `path:START-END`, relative
        /// to the current directory, or a declaration's name. The lines are
        /// 1-based. A name must declare exactly one place; with several, the
        /// error lists them with their `path:line` to pick from.
        target: String,
        #[command(flatten)]
        opts: SearchOpts,
    },
    /// List the declarations the index holds for a file, in order.
    ///
    /// Each declaration starts at its own keyword or name line, past any
    /// annotation, attribute or decorator above it. A Markdown file lists its
    /// headings, and a front matter block is skipped. An HTML file lists the
    /// declarations in its JavaScript `<script>` elements, at their lines in the page.
    #[command(after_long_help = "Examples:
  ripsem outline src/auth.rs
  ripsem outline src/auth.rs --json | jq -r '.[].symbol'")]
    Outline {
        /// The file, relative to the current directory.
        file: String,
        /// Print the declarations as JSON. Cannot be combined with `-q` or
        /// `--vimgrep`.
        #[arg(long)]
        json: bool,
        /// Print nothing. The exit status says whether the file has a
        /// declaration: 0 when it has, 1 when it has none. Cannot be combined
        /// with `--json` or `--vimgrep`.
        #[arg(short = 'q', long, conflicts_with_all = ["json", "vimgrep"])]
        quiet: bool,
        /// One `path:line:column:text` line per declaration, as `symbol
        /// --vimgrep` prints them. Cannot be combined with `--json` or `-q`.
        #[arg(long, conflicts_with_all = ["json", "quiet"])]
        vimgrep: bool,
    },
    /// Find where a declaration with this name is defined.
    ///
    /// Matches the whole qualified name, such as `Session::refresh`, or the
    /// last part of it, such as `refresh`. A `.` may stand for the `::` between
    /// the parts, so `Session.refresh` finds the same declarations; a dotted
    /// namespace such as `App.Models` is matched as written. No model runs
    /// unless a changed file has to be embedded again.
    #[command(after_long_help = "Examples:
  ripsem symbol refresh
  ripsem symbol Session::refresh --code
  ripsem symbol refresh --in src --lang rust
  ripsem symbol Session::refresh --json | jq -r '.[].path'")]
    Symbol {
        /// The name, qualified or not.
        name: String,
        #[command(flatten)]
        opts: SymbolOpts,
    },
    /// Find the calls to a function or method, by its name, in the indexed files.
    ///
    /// Where is `load` called? Calls are read from the syntax tree, so a name in
    /// a string or a comment is not one. Matching is by name, not by type: a
    /// method `open` on two types gives the calls of both.
    Callers {
        /// The function or method name, such as `load`. A qualifier narrows
        /// the match to calls written with it: `Index::load` or `module.load`.
        /// A receiver's type is not known, so `s.load()` on a variable is not
        /// narrowed to `Index`. A call through the class it sits in is: `Self`
        /// in a Rust `impl`, `self` or `static` in a PHP class, and `cls` in a
        /// Python method, all name that class, so `Self::load()` in `impl Index`
        /// matches `Index::load`. Rust's `self::load()` names the module and is
        /// not narrowed.
        name: String,
        /// Only files under these paths, as `--in` reads them. With none,
        /// every indexed file is searched.
        paths: Vec<String>,
        /// How many levels of callers to list: 2 adds the calls of each function
        /// a call sits in, 3 those of theirs, and so on. Above the first level a
        /// function is asked for by its bare name, and each name once, so a
        /// cycle ends where it returns. The list stops at 10000 calls.
        #[arg(long, default_value_t = 1, value_name = "N", value_parser = tree_depth)]
        depth: usize,
        #[command(flatten)]
        opts: SearchOpts,
    },
    /// List the calls inside a function or method, by its name, with where each leads.
    ///
    /// What does `load` call? The declaration is the one `symbol` finds, and
    /// the calls are read from its syntax tree as `callers` reads them, so a
    /// name in a string or a comment is not one. Each call shows the one
    /// declaration of its name in the index, how many there are when several
    /// answer it, or `external` when none does. Matching is by name, not by
    /// type. A name declared more than once is refused with the places listed;
    /// qualify it, as `Index::load`, or give the file as a path.
    Callees {
        /// The function or method name, such as `load`, qualified as `symbol`
        /// takes it: `Index::load` or `Index.load`.
        name: String,
        /// Only declarations in files under these paths, as `--in` reads them.
        /// With none, every indexed file is searched for the name.
        paths: Vec<String>,
        /// How many levels of calls to list: 2 adds the calls inside each
        /// declaration a call leads to, 3 those inside theirs, and so on. A
        /// declaration is opened once, so a cycle ends where it returns.
        #[arg(long, default_value_t = 1, value_name = "N", value_parser = tree_depth)]
        depth: usize,
        /// Only the calls that lead to a declaration in the index, which with
        /// `--depth` is a tree of the repository's own code.
        #[arg(long, conflicts_with = "external")]
        declared: bool,
        /// Only the calls that lead to no declaration in the index: libraries,
        /// and files left out of it.
        #[arg(long)]
        external: bool,
        #[command(flatten)]
        opts: SearchOpts,
    },
    /// Index and keep the index in sync as files change.
    #[command(after_long_help = "Examples:
  ripsem watch
  ripsem watch --path ../other-repo")]
    Watch,
    /// Show index health and configuration for this directory.
    #[command(after_long_help = "Examples:
  ripsem status
  ripsem status --json | jq .index.drift")]
    Status {
        /// Emit machine-readable JSON (schema `ripsem/status/v1`) instead of the
        /// human summary — for tooling or an agent checking whether the index
        /// exists, is stale, or needs rebuilding.
        #[arg(long)]
        json: bool,
        /// Read every indexed file and list the ones whose content no longer
        /// matches the index, including a rewrite that kept its size and time.
        #[arg(long)]
        verify: bool,
    },
    /// Run the MCP server over stdio.
    #[command(after_long_help = "Examples:
  ripsem install claude-code      register this server with the agent
  ripsem mcp                      run by the agent; reads and writes stdio")]
    Mcp,
    /// Inspect and choose the embedding model and backend.
    #[command(after_long_help = "Examples:
  ripsem model list
  ripsem model set bge-base-en-v1.5
  ripsem model backend hash")]
    Model {
        #[command(subcommand)]
        action: ModelCmd,
    },
    /// Wire ripsem into a coding agent.
    #[command(after_long_help = "Examples:
  ripsem install claude-code
  ripsem install opencode
  ripsem install cursor --dry-run   show what would be written, write nothing")]
    Install {
        /// Say what would be written and write nothing.
        #[arg(long, global = true)]
        dry_run: bool,
        #[command(subcommand)]
        target: InstallCmd,
    },
    /// Take ripsem out of a coding agent's config, as `install` put it in.
    #[command(after_long_help = "Examples:
  ripsem uninstall claude-code
  ripsem uninstall cursor --dry-run   show what would be removed, change nothing")]
    Uninstall {
        /// Say what would be removed and change nothing.
        #[arg(long, global = true)]
        dry_run: bool,
        #[command(subcommand)]
        target: InstallCmd,
    },
    /// Print the completion script for a shell.
    #[command(after_long_help = "Examples:
  ripsem completions bash > ~/.local/share/bash-completion/completions/ripsem
  ripsem completions powershell >> $PROFILE")]
    Completions {
        /// bash, zsh, fish, powershell or elvish.
        shell: clap_complete::Shell,
    },
}

/// The options `search` and `similar` share: how many places, which filters
/// and how they are printed.
#[derive(clap::Args)]
pub struct SearchOpts {
    /// Number of results.
    #[arg(short = 'k', long, default_value_t = 10, value_parser = limit)]
    limit: usize,
    /// Skip this many results, taken from the ranking after every filter,
    /// to read the next page: the output says when more follow and what
    /// to pass.
    #[arg(long, default_value_t = 0, value_name = "N", value_parser = offset)]
    offset: usize,
    /// Print the results as JSON. Cannot be combined with `--vimgrep` or `-0`.
    #[arg(long)]
    json: bool,
    /// Print the results as JSON Lines: one object per hit on its own line,
    /// the same objects as `--json`, and nothing when there is no hit. For
    /// `jq -c`, `while read` and other line readers. Cannot be combined with
    /// `--json`, `-l`, `-c`, `-q` or `--vimgrep`.
    #[arg(
        long,
        conflicts_with_all = ["json", "files_with_matches", "count_by_file", "quiet", "vimgrep", "null"]
    )]
    jsonl: bool,
    /// Colour the path and line numbers of each hit, and the query's words in
    /// its snippet: `auto` colours a terminal unless `NO_COLOR` is set,
    /// `always` and `never` decide it.
    #[arg(long, value_enum, default_value_t = ColorWhen::Auto, value_name = "WHEN")]
    color: ColorWhen,
    /// Limit results to a subdirectory, e.g. `--in src/embed`. A relative
    /// path starts from the current directory, as in the shell, so `.`
    /// is the directory you are in; a path outside the repository is an
    /// error. Repeat the flag for several: a hit counts under any of them.
    #[arg(long = "in", value_name = "PREFIX")]
    within: Vec<String>,
    /// Keep only hits in files of this language, by name or extension:
    /// `--lang rust`, `--lang py`, `--lang toml`. Repeat the flag or
    /// separate values with commas for several. A leading `!` leaves a
    /// language out: `--lang '!json'`. A file is matched by its name, so a
    /// script with no extension and a `#!` line is not taken by `--lang bash`.
    #[arg(short = 't', long, alias = "type", value_name = "LANG")]
    lang: Vec<String>,
    /// Keep only hits whose path matches this glob, as with ripgrep's
    /// `-g`; a leading `!` leaves matching paths out. `-g '*.rs' -g
    /// '!*_test.rs'`. Repeat for several; a path counts when it or a
    /// directory above it matches.
    #[arg(short = 'g', long, value_name = "GLOB")]
    glob: Vec<String>,
    /// Keep only hits whose code matches this regular expression, to find
    /// the place that does something and also mentions a name: `-e
    /// 'retry|backoff'`, `-e '(?i)argon2'`. It is matched against each
    /// hit's whole chunk and tried on the best 200 places of the ranking, more
    /// when `-k` and `--offset` reach further, so it narrows an answer; to find
    /// every occurrence use grep.
    #[arg(short = 'e', long, value_name = "PATTERN")]
    regex: Option<String>,
    /// Number of snippet lines to print per hit in the human output: 3 in
    /// a terminal, and the whole snippet when the output goes to another
    /// program, such as an agent's shell tool. `0` prints just the
    /// location header with no snippet body. Ignored by `--json`, `--jsonl`, `--vimgrep`, `-l` and `-c`,
    /// which do not print snippet lines.
    #[arg(long, value_name = "LINES")]
    context: Option<usize>,
    /// Snippet lines to print before the line that names most of the query's
    /// words, as grep's `-B` does. Ignored by `--json`, `--jsonl`, `--vimgrep`, `-l` and `-c`. Cannot be combined with `--context`.
    #[arg(
        short = 'B',
        long = "before-context",
        value_name = "N",
        conflicts_with = "context"
    )]
    before: Option<usize>,
    /// Snippet lines to print after that line, as grep's `-A` does. Ignored by `--json`, `--jsonl`, `--vimgrep`, `-l` and `-c`. Cannot be combined with `--context`.
    #[arg(
        short = 'A',
        long = "after-context",
        value_name = "N",
        conflicts_with = "context"
    )]
    after: Option<usize>,
    /// Snippet lines to print on each side of that line, as grep's `-C` does.
    /// `-B` and `-A` take their side over from it. Ignored by `--json`, `--jsonl`, `--vimgrep`, `-l` and `-c`. Cannot be combined with `--context`.
    #[arg(short = 'C', value_name = "N", conflicts_with = "context")]
    around: Option<usize>,
    /// Drop hits scoring below this, keeping only strong matches. A score
    /// runs from 0, no closer than unrelated text in this repository, to
    /// 1, every term of the query found literally or an identical text,
    /// and falls with rank, so this keeps the top of the ranking. Absent
    /// means no filtering. Applies to both the human and `--json` output.
    #[arg(long, value_name = "SCORE", value_parser = score)]
    min_score: Option<f32>,
    /// Summarise as one line per file with its hit count (sorted by count),
    /// instead of listing each hit. Aggregates the top-`k` matches, so pair
    /// it with a larger `-k` for a wider view. Honoured by `--json` too.
    /// Cannot be combined with `-l` or `--vimgrep`.
    #[arg(short = 'c', long)]
    count_by_file: bool,
    /// Print nothing. The exit status says whether a hit is left after the
    /// filters and `--min-score`: 0 when one is, 1 when none is, so a
    /// script can branch on a match as with `grep -q`. With `--json`, `-l` or `-c` it still prints nothing. Cannot be combined with `--vimgrep`.
    #[arg(short = 'q', long)]
    quiet: bool,
    /// List each file with a hit once, in the order of its best hit, instead
    /// of the hits. Like `--count-by-file` it reads the top `-k` places.
    /// With `--json` it prints a JSON array of the paths, as strings, rather
    /// than of hits. Cannot be combined with `--count-by-file` or `--vimgrep`.
    #[arg(short = 'l', long, conflicts_with = "count_by_file")]
    files_with_matches: bool,
    /// With `-l`, end each path with a NUL byte instead of a line break, for
    /// `xargs -0` and other readers of NUL-separated names, so a path with a
    /// space or a newline stays whole. Prints nothing when no file has a hit.
    /// Requires `-l` and cannot be combined with `--json`.
    #[arg(
        short = '0',
        long = "null",
        requires = "files_with_matches",
        conflicts_with_all = ["json", "count_by_file", "vimgrep"]
    )]
    null: bool,
    /// One `path:line:column:text` line per hit, the format editors load into
    /// a quickfix list and grep tools read: column is 1, and text is the
    /// hit's first non-blank line. Vim loads it with
    /// `:cexpr system('ripsem search --vimgrep retry')`. No colour, and no
    /// note about more results. Cannot be combined with `--json`, `-l`, `-q`
    /// or `--count-by-file`.
    #[arg(
        long,
        conflicts_with_all = ["json", "files_with_matches", "quiet", "count_by_file"]
    )]
    vimgrep: bool,
    /// The order of the hits: `score`, the ranking, or `path`, by file and then
    /// by line. `path` orders the hits of the page shown; `--offset` still
    /// reads the ranking by score.
    #[arg(long, value_enum, default_value_t = SortBy::Score, value_name = "ORDER")]
    sort: SortBy,
    /// Keep only hits in files that differ from this git revision, as the
    /// working tree has them: committed, staged and unstaged changes and
    /// untracked files. Useful for reviewing a branch, e.g. `--since main`.
    #[arg(long, value_name = "REV")]
    since: Option<String>,
}

/// The options `symbol` takes: the filters `search` takes, and whether to print
/// JSON.
#[derive(clap::Args)]
pub struct SymbolOpts {
    /// Limit the declarations to a subdirectory, as `search --in` does.
    /// Repeat the flag for several.
    #[arg(long = "in", value_name = "PREFIX")]
    within: Vec<String>,
    /// Keep only declarations in files of this language, as `search --lang`
    /// does. A leading `!` leaves a language out. A file is matched by its
    /// name, so a script with no extension is not taken by `--lang bash`.
    #[arg(short = 't', long, alias = "type", value_name = "LANG")]
    lang: Vec<String>,
    /// Keep only declarations whose path matches this glob, as `search -g`
    /// does.
    #[arg(short = 'g', long, value_name = "GLOB")]
    glob: Vec<String>,
    /// Keep only declarations in files that differ from this git revision,
    /// as `search --since` does.
    #[arg(long, value_name = "REV")]
    since: Option<String>,
    /// Print the declarations as JSON. Cannot be combined with `-q`,
    /// `--vimgrep` or `-l`.
    #[arg(long)]
    json: bool,
    /// Print nothing. The exit status says whether a declaration is found: 0
    /// when one is, 1 when none is, so a script can branch on it as with
    /// `search -q`. Cannot be combined with `--json`.
    #[arg(short = 'q', long, conflicts_with = "json")]
    quiet: bool,
    /// One `path:line:column:text` line per declaration, as `search --vimgrep`
    /// prints a hit: column is where the declared name starts on the declaration's
    /// first line (1 when it is not there), and text is the declaration's kind and
    /// name.
    /// Vim loads it with `:cexpr system('ripsem symbol --vimgrep refresh')`.
    /// Cannot be combined with `--json` or `-q`.
    #[arg(long, conflicts_with_all = ["json", "quiet"])]
    vimgrep: bool,
    /// List each file that declares the name once, instead of the declarations.
    /// Cannot be combined with `--json`, `--vimgrep` or `-q`.
    #[arg(short = 'l', long, conflicts_with_all = ["json", "quiet", "vimgrep"])]
    files_with_matches: bool,
    /// Print the code of each declaration under it, all of its lines as the
    /// file has them now, so that the definition is read without opening the
    /// file. With `--json` each row has it as `code`. Cannot be combined with
    /// `-q`, `--vimgrep` or `-l`.
    #[arg(long, conflicts_with_all = ["quiet", "vimgrep", "files_with_matches"])]
    code: bool,
    /// With `-l`, end each path with a NUL byte instead of a line break, for
    /// `xargs -0`, as `search -0` does. Requires `-l`, so it cannot be
    /// combined with `--json`, `--vimgrep` or `-q` either.
    #[arg(
        short = '0',
        long = "null",
        requires = "files_with_matches",
        conflicts_with_all = ["json", "quiet", "vimgrep"]
    )]
    null: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SortBy {
    Score,
    Path,
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ColorWhen {
    Auto,
    Always,
    Never,
}

/// Whether hit headers get colour. `auto` colours a terminal, and a
/// `NO_COLOR` that is set to anything but an empty string turns it off.
fn use_color(when: ColorWhen, terminal: bool, no_color: bool) -> bool {
    match when {
        ColorWhen::Always => true,
        ColorWhen::Never => false,
        ColorWhen::Auto => terminal && !no_color,
    }
}

/// `text` in the SGR code `code`, or `text` as it is when `color` is off.
fn paint(text: &str, code: &str, color: bool) -> String {
    match color {
        true => format!("\x1b[{code}m{text}\x1b[0m"),
        false => text.to_string(),
    }
}

/// `line` with each word of it that is one of the query's `words` painted,
/// compared without case. A word is a run of letters and digits, as the
/// query's words are cut, so `parse_config` holds `parse` and `config`.
fn highlight(line: &str, words: &[String], color: bool) -> String {
    if !color {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find(char::is_alphanumeric) {
        let (before, from) = rest.split_at(start);
        let end = from
            .find(|c: char| !c.is_alphanumeric())
            .unwrap_or(from.len());
        let (word, after) = from.split_at(end);
        out.push_str(before);
        match words.contains(&word.to_lowercase()) {
            true => out.push_str(&paint(word, "1;31", true)),
            false => out.push_str(word),
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

#[derive(Subcommand)]
pub enum ModelCmd {
    /// List the available embedding models.
    List,
    /// Set the embedding model for this directory.
    Set {
        /// A model id from `ripsem model list`.
        id: String,
    },
    /// Set the embedding backend (hash or fastembed).
    Backend {
        /// `hash` or `fastembed`.
        name: String,
    },
}

#[derive(Subcommand)]
pub enum InstallCmd {
    /// Claude Code: `.mcp.json` and a note in `CLAUDE.md`.
    ClaudeCode,
    /// Cursor: `.cursor/mcp.json` and a rule in `.cursor/rules`.
    Cursor,
    /// GitHub Copilot in VS Code: `.vscode/mcp.json` and `.github/copilot-instructions.md`.
    Vscode,
    /// Gemini CLI: `.gemini/settings.json` and a note in `GEMINI.md`.
    Gemini,
    /// OpenCode: `opencode.json` and a note in `AGENTS.md`.
    #[command(name = "opencode", alias = "open-code")]
    OpenCode,
    /// Codex CLI: `.codex/config.toml` and a note in `AGENTS.md`.
    Codex,
    /// Roo Code: `.roo/mcp.json` and a rule in `.roo/rules`.
    Roo,
}

/// The command line as clap reads it, with the options `callers` and `callees`
/// refuse or do not use left out of their help; they still parse, and are
/// refused by name where that applies.
pub fn command() -> clap::Command {
    let hide = |sub: clap::Command| {
        let sub = sub.mut_arg("sort", |arg| {
            arg.long_help(
                "The order of the hits: `score`, the ranking, or `path`, by file and then by line. \
                 `path` orders the hits of the page shown, so with `--depth` it takes the tree out of its order",
            )
        });
        ["regex", "min_score", "before", "after", "around"]
            .into_iter()
            .fold(sub, |sub, id| sub.mut_arg(id, |arg| arg.hide(true)))
    };
    Cli::command()
        .mut_subcommand("callers", hide)
        .mut_subcommand("callees", hide)
}

/// [`command`] for the completion scripts, which list an option even when it is
/// hidden: `callers` and `callees` are rebuilt with the options they show only.
fn completion_command() -> clap::Command {
    let shown = |name: &'static str| {
        move |sub: clap::Command| {
            let mut rebuilt = clap::Command::new(name);
            if let Some(about) = sub.get_about() {
                rebuilt = rebuilt.about(about.clone());
            }
            rebuilt.args(sub.get_arguments().filter(|a| !a.is_hide_set()).cloned())
        }
    };
    command()
        .mut_subcommand("callers", shown("callers"))
        .mut_subcommand("callees", shown("callees"))
}

/// Reads the process arguments through [`command`].
pub fn parse() -> Cli {
    use clap::FromArgMatches;
    let matches = command().get_matches();
    Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit())
}

pub fn run(cli: Cli) -> Result<()> {
    if let Command::Search { opts, .. }
    | Command::Similar { opts, .. }
    | Command::Callers { opts, .. }
    | Command::Callees { opts, .. } = &cli.command
        && opts.count_by_file
        && opts.sort == SortBy::Path
    {
        Cli::command()
            .error(
                clap::error::ErrorKind::ArgumentConflict,
                "'--sort path' does not change '--count-by-file', which lists the files by count",
            )
            .exit();
    }
    let root = match &cli.path {
        Some(path) => {
            let root = path
                .canonicalize()
                .map_err(|_| anyhow::anyhow!("no such directory: {}", path.display()))?;
            anyhow::ensure!(root.is_dir(), "not a directory: {}", path.display());
            root
        }
        None => {
            let here = Path::new(".").canonicalize().unwrap_or_else(|_| ".".into());
            match cli.command {
                Command::Init => here,
                _ => Config::find_root(&here),
            }
        }
    };
    match cli.command {
        Command::Init => cmd_init(&root),
        Command::Index { force, dry_run } => cmd_index(&root, force, dry_run),
        Command::Search { query, opts } => cmd_search(&root, &query, &opts),
        Command::Similar { target, opts } => cmd_similar(&root, &target, &opts),
        Command::Outline {
            file,
            json,
            quiet,
            vimgrep,
        } => cmd_outline(&root, &file, json, quiet, vimgrep),
        Command::Symbol { name, opts } => cmd_symbol(&root, &name, &opts),
        Command::Callers {
            name,
            paths,
            depth,
            opts,
        } => cmd_callers(&root, &name, &paths, depth, &opts),
        Command::Callees {
            name,
            paths,
            depth,
            declared,
            external,
            opts,
        } => cmd_callees(&root, &name, &paths, (depth, declared, external), &opts),
        Command::Watch => watch::run(load_config(&root)?),
        Command::Status { json, verify } => cmd_status(&root, json, verify),
        Command::Mcp => mcp::serve(load_config(&root)?, cli.path.is_some()),
        Command::Model { action } => cmd_model(&root, action),
        Command::Install { target, dry_run } => cmd_install(&root, target, dry_run),
        Command::Uninstall { target, dry_run } => cmd_uninstall(&root, target, dry_run),
        Command::Completions { shell } => {
            let mut script = Vec::new();
            clap_complete::generate(shell, &mut completion_command(), "ripsem", &mut script);
            if let Err(e) = std::io::stdout().write_all(&script) {
                stdout_failed(&e);
            }
            Ok(())
        }
    }
}

/// Writes the default config, or keeps the one already there: it holds the
/// model the index was built with and the user's excludes.
fn cmd_init(root: &Path) -> Result<()> {
    let config = Config::load(root)?;
    let path = show_path(&config.config_path());
    if config.config_path().exists() {
        config.create_data_dir()?;
        out!("kept {path}, which already exists");
    } else {
        config.save()?;
        out!("wrote {path}");
    }
    out!("model: {} ({:?} backend)", config.model, config.backend);
    warn_about_backend(&config);
    if let Some(warning) = shadowed_index_warning(root) {
        eprintln!("{warning}");
    }
    Ok(())
}

/// The warning `init` gives in a directory below one that already has an
/// index. Every command run here then searches the new `.ripsem` and misses
/// the rest of the project, so the warning names both.
fn shadowed_index_warning(root: &Path) -> Option<String> {
    let above = root
        .ancestors()
        .skip(1)
        .find(|dir| dir.join(".ripsem").is_dir())?;
    Some(format!(
        "warning: {} already indexes this directory. Commands run here will use {} instead, which holds only this directory. Remove that .ripsem directory to search the whole project again.",
        show_path(&above.join(".ripsem")),
        show_path(&root.join(".ripsem")),
    ))
}

/// Hashing-backend results look like any others, so every command that builds
/// or reads vectors says on stderr that they match words, not meaning.
fn warn_about_backend(config: &Config) {
    if let Some(warning) = embed::backend_warning(config.backend) {
        eprintln!("warning: {warning}");
    }
}

/// Index-health facts gathered for the `status` output (both human and JSON).
struct IndexFacts {
    path: String,
    size_bytes: u64,
    chunks: usize,
    files: usize,
    named: usize,
    ann: bool,
    index_backend: Backend,
    index_model: String,
    stale: bool,
    /// Built under other chunk settings, so `ripsem index` cuts every file
    /// again.
    rechunk: bool,
    /// Seconds since the Unix epoch when the index file was last written.
    written: Option<u64>,
    /// `None` when the tree could not be walked to compare against.
    drift: Option<pipeline::Drift>,
    /// The indexed files whose content differs, read and hashed; `None`
    /// unless `status --verify` asked for them.
    changed: Option<Vec<String>>,
}

/// How long before `now` the index was written, in one unit of time.
fn written_ago(written: u64, now: u64) -> String {
    let secs = now.saturating_sub(written);
    match secs {
        0..60 => "just now".to_string(),
        60..3_600 => format!("{} min ago", secs / 60),
        3_600..86_400 => format!("{} h ago", secs / 3_600),
        _ => format!("{} ago", plural((secs / 86_400) as usize, "day")),
    }
}

/// The `tree:` line of `status`: what rebuilding would touch, or that it would
/// touch nothing. Counts are files, and only the non-zero kinds are named.
fn drift_line(drift: &pipeline::Drift) -> String {
    if drift.is_current() {
        return "matches the index".to_string();
    }
    let counted: Vec<String> = [
        (drift.modified, "changed"),
        (drift.added, "new"),
        (drift.removed, "gone"),
    ]
    .into_iter()
    .filter(|&(count, _)| count > 0)
    .map(|(count, label)| format!("{count} {label}"))
    .collect();
    format!("out of date: {} — run `ripsem index`", counted.join(", "))
}

/// Renders `status` as JSON (schema `ripsem/status/v1`). `index` is `None` when
/// the index is missing or unreadable; `error` is set only for unreadable.
fn status_json(
    model: &str,
    backend: Backend,
    dims: usize,
    index: Option<&IndexFacts>,
    error: Option<&str>,
) -> String {
    let doc = status_value(model, backend, dims, index, error);
    serde_json::to_string_pretty(&doc).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
}

/// The document `status --json` prints, for the MCP `index_status` tool.
/// `held` is an index the caller already holds, which must be the one the
/// index file holds, so a server that has it does not decode the file again
/// to say what is in it.
pub(crate) fn status_report(config: &Config, held: Option<&Index>) -> Value {
    let (facts, error) = match held {
        Some(index) => (Some(facts_of(config, index, false)), None),
        None => index_facts(config, false, false),
    };
    status_value(
        &config.model,
        config.backend,
        config.dims(),
        facts.as_ref(),
        error.as_deref(),
    )
}

/// `index` with the files `status --verify` found changed, when it ran.
fn with_changed(mut index: Value, changed: Option<&[String]>) -> Value {
    if let Some(changed) = changed {
        index["changed_on_disk"] = json!(changed);
    }
    index
}

fn status_value(
    model: &str,
    backend: Backend,
    dims: usize,
    index: Option<&IndexFacts>,
    error: Option<&str>,
) -> Value {
    let index_json = match index {
        Some(f) => with_changed(
            json!({
                "present": true,
                "path": f.path,
                "size_bytes": f.size_bytes,
                "chunks": f.chunks,
                "files": f.files,
                "named": f.named,
                "ann": f.ann,
                "backend": f.index_backend,
                "model": f.index_model,
                "stale": f.stale,
                "rechunk": f.rechunk,
                "written_unix": f.written,
                "drift": match f.drift {
                    Some(d) => json!({
                        "added": d.added,
                        "modified": d.modified,
                        "removed": d.removed,
                    }),
                    None => Value::Null,
                },
            }),
            f.changed.as_deref(),
        ),
        None => json!({ "present": false, "error": error }),
    };
    json!({
        "schema": "ripsem/status/v1",
        "model": model,
        "backend": backend,
        "dims": dims,
        "warning": embed::backend_warning(backend),
        "index": index_json,
    })
}

/// What the index file on disk holds, and how far the tree has drifted from
/// it. A missing file and an unreadable index both yield no facts; only the
/// latter carries an error. A caller that exits right after, as `ripsem status`
/// does, passes `exiting` so the index is left to the exit, not freed record by
/// record.
fn index_facts(
    config: &Config,
    verify: bool,
    exiting: bool,
) -> (Option<IndexFacts>, Option<String>) {
    let path = config.index_path();
    if !path.exists() {
        (None, None)
    } else {
        match Index::load(&path) {
            Ok(index) => {
                let facts = facts_of(config, &index, verify);
                if exiting {
                    pipeline::leave_to_exit(index);
                }
                (Some(facts), None)
            }
            Err(e) => (None, Some(format!("{e:#}"))),
        }
    }
}

/// [`index_facts`] for an index already read, with the size and the time taken
/// from the file it was read from.
fn facts_of(config: &Config, index: &Index, verify: bool) -> IndexFacts {
    let path = config.index_path();
    let meta = std::fs::metadata(&path).ok();
    IndexFacts {
        path: show_path(&path),
        size_bytes: meta.as_ref().map_or(0, |m| m.len()),
        chunks: index.records.len(),
        files: index.file_hashes().len(),
        named: index.records.iter().filter(|r| r.symbol.is_some()).count(),
        ann: index.ann.is_some(),
        index_backend: index.backend,
        index_model: index.model.clone(),
        stale: !index.built_for(config.backend, &config.model),
        rechunk: index.chunking != crate::chunk::Chunking::of(config),
        written: meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs()),
        drift: pipeline::drift(config, index).ok(),
        changed: verify.then(|| pipeline::changed_on_disk(config, index)),
    }
}

fn cmd_status(root: &Path, as_json: bool, verify: bool) -> Result<()> {
    let config = load_config(root)?;
    let (facts, error) = index_facts(&config, verify, true);

    if as_json {
        out!(
            "{}",
            status_json(
                &config.model,
                config.backend,
                config.dims(),
                facts.as_ref(),
                error.as_deref()
            )
        );
        return Ok(());
    }

    out!(
        "model:  {} ({:?} backend, {} dims)",
        config.model,
        config.backend,
        config.dims()
    );
    match (&facts, &error) {
        (None, None) => out!("index:  missing — run `ripsem index`"),
        (None, Some(e)) => out!("index:  unreadable ({e})"),
        (Some(f), _) => {
            out!("index:  {} ({})", f.path, human_size(f.size_bytes));
            out!("chunks: {} across {}", f.chunks, plural(f.files, "file"));
            out!("named:  {} with a declaration", plural(f.named, "chunk"));
            if let Some(drift) = &f.drift {
                out!("tree:   {}", drift_line(drift));
            }
            if let Some(changed) = &f.changed {
                match changed.is_empty() {
                    true => out!("verify: every indexed file matches its content"),
                    false => {
                        out!(
                            "verify: {} changed or gone on disk since indexed; run `ripsem index --force`",
                            plural(changed.len(), "file")
                        );
                        for path in changed {
                            out!("  {}", printable(path));
                        }
                    }
                }
            }
            if let Some(written) = f.written {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(written, |d| d.as_secs());
                out!("built:  {}", written_ago(written, now));
            }
            if f.ann {
                out!("ann:    present (approximate search)");
            }
            if f.rechunk {
                out!(
                    "note:   the index was cut by other chunk settings or an older ripsem; \
                     `ripsem index` chunks every file again"
                );
            }
            if f.stale {
                out!(
                    "note:   index built with {}, config wants {}; run `ripsem index`",
                    index::embedded_by(f.index_backend, &f.index_model),
                    index::embedded_by(config.backend, &config.model)
                );
            }
        }
    }
    warn_about_backend(&config);
    Ok(())
}

/// `n` with its noun, in the plural unless `n` is 1: "1 file", "3 files".
pub(crate) fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        return format!("1 {noun}");
    }
    // "directory" is the one noun here that does not take a plain "s".
    match noun.strip_suffix('y') {
        Some(stem) if !stem.ends_with(['a', 'e', 'i', 'o', 'u']) => format!("{n} {stem}ies"),
        _ => format!("{n} {noun}s"),
    }
}

/// Text from the repository as a terminal shows it. A control character, such
/// as the escape that starts a sequence for the terminal to act on, is written
/// as `\u{1b}`, and so is a bidirectional override or isolate, which would
/// otherwise show a line in an order the code does not have. A tab is left as
/// it is.
pub(crate) fn printable(text: &str) -> Cow<'_, str> {
    escape_controls(text, false)
}

/// [`printable`] for a message that runs over lines, such as a parser's, which
/// quotes the line it failed on: its line breaks are kept.
pub fn printable_message(text: &str) -> Cow<'_, str> {
    escape_controls(text, true)
}

fn escape_controls(text: &str, keep_breaks: bool) -> Cow<'_, str> {
    let escaped = |c: char| {
        (c.is_control() && c != '\t' && !(keep_breaks && c == '\n')) || is_bidi_control(c)
    };
    if !text.chars().any(escaped) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match escaped(c) {
            true => out.extend(c.escape_unicode()),
            false => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// The embeddings, overrides and isolates of the Unicode bidirectional
/// algorithm, the characters that make source read differently on screen from
/// how the compiler reads it.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub(crate) fn show_path(path: &Path) -> String {
    let shown = path.display().to_string();
    match shown.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => shown
            .strip_prefix(r"\\?\")
            .map(str::to_string)
            .unwrap_or(shown),
    }
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

/// [`Config::load`], with the settings the environment can turn on.
fn load_config(root: &Path) -> Result<Config> {
    let mut config = Config::load(root)?;
    config.hash_all = std::env::var_os("RIPSEM_HASH_ALL").is_some_and(|v| v == "1");
    Ok(config)
}

fn cmd_index(root: &Path, force: bool, dry_run: bool) -> Result<()> {
    let config = load_config(root)?;
    if dry_run {
        let (files, counts) = walk::tally(&config)?;
        for path in &files {
            let rel = pipeline::relative(&config.root, path);
            out!("{}", printable(&rel));
        }
        out!("{} would be indexed", plural(files.len(), "file"));
        if let Some(left) = left_out_line(&counts) {
            out!("{} seen, {left}", plural(counts.seen(), "file"));
        }
        return Ok(());
    }
    let stats = pipeline::index_repo_once(&config, force)?;
    out!(
        "{}: {} changed, {} unchanged -> {}, {} embedded",
        plural(stats.files, "file"),
        stats.embedded,
        stats.reused,
        plural(stats.chunks, "chunk"),
        stats.vectors
    );
    if !stats.unreadable.is_empty() {
        eprintln!("warning: {}", skipped_line(&stats.unreadable));
    }
    if let Some(reason) = &stats.rebuilt {
        eprintln!("warning: {}", pipeline::rebuilt_line(reason));
    }
    warn_about_backend(&config);
    Ok(())
}

/// What a run skipped, as one line counting each kind and naming the first
/// three paths.
fn skipped_line(paths: &[pipeline::Skipped]) -> String {
    const SHOWN: usize = 3;
    let shown = paths[..paths.len().min(SHOWN)]
        .iter()
        .map(|skipped| match skipped.why {
            pipeline::SkipReason::Directory => format!("{}/", printable(&skipped.path)),
            _ => printable(&skipped.path).into_owned(),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let more = paths.len().saturating_sub(SHOWN);
    let count = |why| paths.iter().filter(|skipped| skipped.why == why).count();
    let (files, dirs, names) = (
        count(pipeline::SkipReason::File),
        count(pipeline::SkipReason::Directory),
        count(pipeline::SkipReason::Name),
    );
    let mut kinds = Vec::new();
    if files > 0 {
        kinds.push(plural(files, "unreadable file"));
    }
    if dirs > 0 {
        kinds.push(match dirs {
            1 => "1 unreadable directory".to_string(),
            n => format!("{n} unreadable directories"),
        });
    }
    if names > 0 {
        kinds.push(match names {
            1 => "1 file whose name is not valid UTF-8".to_string(),
            n => format!("{n} files whose names are not valid UTF-8"),
        });
    }
    let what = kinds.join(", ");
    match more {
        0 => format!("skipped {what}: {shown}"),
        _ => format!("skipped {what}: {shown}, and {more} more"),
    }
}

/// Warns about the files an update could not read, so an answer that is missing
/// a declaration or a call of theirs does not read as a complete one. Nothing is
/// said with `-q`, which prints only the answer.
fn warn_unreadable(skipped: &[pipeline::Skipped], quiet: bool) {
    if !quiet && !skipped.is_empty() {
        eprintln!("warning: {}", skipped_line(skipped));
    }
}

/// The files a run left out and why, as one line; `None` when it left none out.
fn left_out_line(counts: &walk::Tally) -> Option<String> {
    let reasons: Vec<String> = [
        (counts.binary, "binary"),
        (counts.minified, "minified"),
        (counts.blank, "blank"),
        (counts.unreadable, "unreadable"),
        (counts.too_large, "over max_file_kb"),
        (counts.excluded, "excluded by pattern"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, why)| format!("{n} {why}"))
    .collect();
    (!reasons.is_empty()).then(|| format!("left out: {}", reasons.join(", ")))
}

/// A score to three places for the human output. One that rounds to zero
/// prints as `0.000`, never `-0.000`.
fn show_score(score: f32) -> String {
    let shown = format!("{score:.3}");
    match shown.strip_prefix('-') {
        Some(digits) if digits.bytes().all(|b| b == b'0' || b == b'.') => digits.to_string(),
        _ => shown,
    }
}

/// `context` lines of a snippet for the human output: its first ones, or,
/// when the line naming most of the query's words comes later, the lines
/// around that one.
fn snippet_lines<'a>(snippet: &'a str, context: usize, words: &[String]) -> Vec<&'a str> {
    let lines: Vec<&str> = snippet.lines().collect();
    if context == 0 || lines.len() <= context {
        return lines.into_iter().take(context).collect();
    }
    let best = pipeline::best_line(&lines, words).unwrap_or(0);
    let start = match best < context {
        true => 0,
        false => (best - (context - 1) / 2).min(lines.len() - context),
    };
    lines[start..start + context].to_vec()
}

/// The `before` lines above and `after` lines below the line that names most
/// of the query's words, as grep shows the lines around a match. Clipped to
/// the snippet at both ends.
fn snippet_around<'a>(
    snippet: &'a str,
    before: usize,
    after: usize,
    words: &[String],
) -> Vec<&'a str> {
    let lines: Vec<&str> = snippet.lines().collect();
    let best = pipeline::best_line(&lines, words).unwrap_or(0);
    let start = best.saturating_sub(before);
    let end = lines
        .len()
        .min(best.saturating_add(after).saturating_add(1));
    lines[start..end].to_vec()
}

/// Width a snippet line is broken at in a terminal. A doc record is one
/// run of prose, which a terminal would otherwise split in the middle of a word.
const WRAP: usize = 96;

/// Breaks a line longer than [`WRAP`] at spaces, keeping its indentation on
/// every piece. Shorter lines are left exactly as they are.
fn wrap(line: &str) -> Vec<String> {
    if line.chars().count() <= WRAP {
        return vec![line.to_string()];
    }
    let indent = &line[..line.len() - line.trim_start().len()];
    let mut pieces = Vec::new();
    let mut current = String::new();
    for word in line.split_whitespace() {
        let width = indent.len() + current.chars().count() + 1 + word.chars().count();
        if !current.is_empty() && width > WRAP {
            pieces.push(format!("{indent}{current}"));
            current.clear();
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    pieces.push(format!("{indent}{current}"));
    pieces
}

/// Drops hits scoring below `min`; `None` keeps everything.
fn apply_min_score(hits: Vec<pipeline::SearchHit>, min: Option<f32>) -> Vec<pipeline::SearchHit> {
    match min {
        Some(min) => hits.into_iter().filter(|h| h.score >= min).collect(),
        None => hits,
    }
}

/// The line of a hit's snippet that holds its first text, with its number in
/// the file and the line trimmed. A snippet with no text names the hit's first
/// line with an empty text.
fn first_text_line(hit: &pipeline::SearchHit) -> (usize, &str) {
    hit.snippet
        .lines()
        .enumerate()
        .find(|(_, line)| !line.trim().is_empty())
        .map_or((hit.start_line, ""), |(i, line)| {
            (hit.start_line + i, line.trim())
        })
}

/// What the output formats print for one place: a hit of `search` or `similar`,
/// or a call site of `callers`. The formats are the same for both.
trait Place {
    fn path(&self) -> &str;
    fn start_line(&self) -> usize;
    /// The header of a grouped result: where the place is and what holds it.
    fn header(&self, color: bool) -> String;
    fn snippet(&self) -> &str;
    /// Line, column and text of a `--vimgrep` line.
    fn vimgrep(&self) -> (usize, usize, &str);
    fn json(&self) -> Value;
}

impl Place for pipeline::SearchHit {
    fn path(&self) -> &str {
        &self.path
    }

    fn start_line(&self) -> usize {
        self.start_line
    }

    fn header(&self, color: bool) -> String {
        let place = format!(
            "{}:{}",
            paint(&printable(&self.path), "1", color),
            paint(
                &format!("{}-{}", self.start_line, self.end_line),
                "32",
                color
            )
        );
        match &self.symbol {
            Some(s) => format!(
                "{place}  {}  ({})",
                printable(&s.label()),
                show_score(self.score)
            ),
            None => format!("{place}  ({})", show_score(self.score)),
        }
    }

    fn snippet(&self) -> &str {
        &self.snippet
    }

    fn vimgrep(&self) -> (usize, usize, &str) {
        let (line, text) = first_text_line(self);
        (line, 1, text)
    }

    fn json(&self) -> Value {
        json!({
            "path": self.path,
            "start_line": self.start_line,
            "end_line": self.end_line,
            "score": self.score,
            "kind": self.symbol.as_ref().map(|s| &s.kind),
            "symbol": self.symbol.as_ref().map(|s| &s.name),
            "snippet": self.snippet,
        })
    }
}

#[cfg(feature = "treesitter")]
impl Place for crate::callers::Found {
    fn path(&self) -> &str {
        &self.path
    }

    fn start_line(&self) -> usize {
        self.site.line
    }

    fn header(&self, color: bool) -> String {
        let at = format!(
            "{}:{}",
            paint(&printable(&self.path), "1", color),
            paint(
                &format!("{}:{}", self.site.line, self.site.column),
                "32",
                color
            )
        );
        match &self.site.enclosing {
            Some(s) => format!("{at}  {}", printable(&s.label())),
            None => at,
        }
    }

    fn snippet(&self) -> &str {
        &self.text
    }

    fn vimgrep(&self) -> (usize, usize, &str) {
        (self.site.line, self.site.column, &self.text)
    }

    fn json(&self) -> Value {
        json!({
            "path": self.path,
            "line": self.site.line,
            "column": self.site.column,
            "callee": self.site.callee,
            "qualifier": self.site.qualifier,
            "kind": self.site.enclosing.as_ref().map(|s| &s.kind),
            "symbol": self.site.enclosing.as_ref().map(|s| &s.name),
            "snippet": self.text,
        })
    }
}

#[cfg(feature = "treesitter")]
impl Place for crate::callers::Up {
    fn path(&self) -> &str {
        self.found.path()
    }

    fn start_line(&self) -> usize {
        self.found.start_line()
    }

    fn header(&self, color: bool) -> String {
        format!(
            "{}{}",
            "  ".repeat(self.depth - 1),
            self.found.header(color)
        )
    }

    fn snippet(&self) -> &str {
        self.found.snippet()
    }

    fn vimgrep(&self) -> (usize, usize, &str) {
        self.found.vimgrep()
    }

    fn json(&self) -> Value {
        let mut row = self.found.json();
        row["depth"] = json!(self.depth);
        row["from"] = json!(self.from);
        row
    }
}

#[cfg(feature = "treesitter")]
impl Place for crate::callees::Callee {
    fn path(&self) -> &str {
        &self.found.path
    }

    fn start_line(&self) -> usize {
        self.found.site.line
    }

    fn header(&self, color: bool) -> String {
        let site = &self.found.site;
        let at = format!(
            "{}:{}",
            paint(&printable(&self.found.path), "1", color),
            paint(&format!("{}:{}", site.line, site.column), "32", color)
        );
        let leads = match &self.resolved {
            crate::callees::Resolved::External => "external".to_string(),
            crate::callees::Resolved::One((path, d)) => format!(
                "{}:{}  {}",
                printable(path),
                d.start_line,
                printable(&d.symbol.label())
            ),
            crate::callees::Resolved::Many(n) => format!("{n} declarations"),
        };
        format!(
            "{}{at}  {}  ->  {leads}",
            "  ".repeat(self.depth - 1),
            printable(&self.written)
        )
    }

    fn snippet(&self) -> &str {
        &self.found.text
    }

    fn vimgrep(&self) -> (usize, usize, &str) {
        (
            self.found.site.line,
            self.found.site.column,
            &self.found.text,
        )
    }

    fn json(&self) -> Value {
        let site = &self.found.site;
        let declaration = match &self.resolved {
            crate::callees::Resolved::One((path, d)) => Some(definition_row(path, d)),
            _ => None,
        };
        json!({
            "path": self.found.path,
            "line": site.line,
            "column": site.column,
            "callee": site.callee,
            "qualifier": site.qualifier,
            "snippet": self.found.text,
            "candidates": self.resolved.candidates(),
            "depth": self.depth,
            "from": self.from,
            "declaration": declaration,
        })
    }
}

/// Counts hits per file for `--count-by-file`, most hits first, then by path.
fn file_hit_counts<P: Place>(hits: &[P]) -> Vec<(String, usize)> {
    let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for h in hits {
        *counts.entry(h.path()).or_insert(0) += 1;
    }
    let mut pairs: Vec<(String, usize)> = counts
        .into_iter()
        .map(|(p, c)| (p.to_string(), c))
        .collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    pairs
}

/// The query as the words given, or as stdin when it is `-` or absent and
/// stdin is not a terminal. One trailing line break is not part of it.
fn query_text(words: &[String]) -> Result<String> {
    let from_stdin = match words {
        [dash] => dash == "-",
        [] => !std::io::stdin().is_terminal(),
        _ => false,
    };
    if from_stdin {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
            .context("reading the query from stdin")?;
        if let Some(line) = text.strip_suffix('\n') {
            text = line.strip_suffix('\r').unwrap_or(line).to_string();
        }
        return Ok(text);
    }
    if words.is_empty() {
        anyhow::bail!("no query: give the words after `search`, or pipe one in on stdin");
    }
    Ok(words.join(" "))
}

/// Which snippet lines the human output prints for each hit.
#[derive(Clone, Copy)]
enum Shown {
    /// The first lines, or the lines around the best one: `--context`.
    Lines(usize),
    /// The lines before and after the best one: `-B`, `-A` and `-C`.
    Around { before: usize, after: usize },
}

fn shown(opts: &SearchOpts) -> Shown {
    if opts.before.is_none() && opts.after.is_none() && opts.around.is_none() {
        return Shown::Lines(context_lines(opts));
    }
    Shown::Around {
        before: opts.before.or(opts.around).unwrap_or(0),
        after: opts.after.or(opts.around).unwrap_or(0),
    }
}

fn context_lines(opts: &SearchOpts) -> usize {
    opts.context
        .unwrap_or(match std::io::stdout().is_terminal() {
            true => 3,
            false => usize::MAX,
        })
}

fn cmd_search(root: &Path, words: &[String], opts: &SearchOpts) -> Result<()> {
    let query = query_text(words)?;
    let text = opts
        .regex
        .as_deref()
        .map(crate::scope::text_pattern)
        .transpose()?;
    let config = load_config(root)?;
    let scope = scope_for(&config, opts)?;
    let page = pipeline::search_page(
        &config,
        &query,
        opts.limit,
        opts.offset,
        scope.as_ref(),
        text.as_ref(),
    )?;
    warn_unreadable(&page.unreadable, opts.quiet);
    show(page, opts, shown(opts), &pipeline::query_words(&query))?;
    warn_about_backend(&config);
    Ok(())
}

/// Whether a `similar` target names a declaration rather than a file: it has
/// no path separator and no file of that name exists under the root. The name
/// may still be qualified with `::` or `.`, as `symbol` takes it.
pub(crate) fn is_symbol_name(raw: &str, root: &Path) -> bool {
    let raw = raw.trim();
    !raw.is_empty() && !raw.contains(['/', '\\']) && !root.join(from_here(raw, root)).exists()
}

/// The name `symbol` and `similar` look up for `raw`: `refresh` for the
/// `refresh()` prose writes, and an error for one with an empty part, as
/// `Session::`, which no declaration can have. The parentheses of a C++
/// `operator()` are its name.
pub(crate) fn declared_name(raw: &str) -> Result<&str> {
    let raw = raw.trim();
    let name = match raw.strip_suffix("()").map(str::trim_end) {
        Some(rest) if rest.rsplit([':', '.']).next() != Some("operator") => rest,
        _ => raw,
    };
    anyhow::ensure!(
        name.split("::").all(|part| !part.trim().is_empty()),
        "'{raw}' is not a declaration's name; give a name such as refresh or Session::refresh"
    );
    Ok(name)
}

/// What `similar` and `find_similar` say to a target with nothing in it.
pub(crate) const EMPTY_TARGET: &str =
    "the target is empty; say which file to compare, such as src/auth.rs:40-72";

fn cmd_similar(root: &Path, target: &str, opts: &SearchOpts) -> Result<()> {
    anyhow::ensure!(!target.trim().is_empty(), "{EMPTY_TARGET}");
    let config = load_config(root)?;
    let given = target;
    let (raw, lines) = parse_target(target)?;
    let text = opts
        .regex
        .as_deref()
        .map(crate::scope::text_pattern)
        .transpose()?;
    let scope = scope_for(&config, opts)?;
    pipeline::build_first_index(&config)?;
    // A name is looked up in the index the page is read from, so the two
    // together read it once.
    let named = match lines {
        None if is_symbol_name(raw, &config.root) => pipeline::similar_to_name(
            &config,
            declared_name(raw)?,
            opts.limit,
            opts.offset,
            scope.as_ref(),
            text.as_ref(),
        )
        .map_err(|e| similar_line_hint(given, e))?,
        _ => None,
    };
    let page = match named {
        Some(page) => page,
        None => {
            anyhow::ensure!(
                !config.root.join(from_here(raw, &config.root)).is_dir(),
                "{raw} is a directory; `similar` takes a file, or a line range in one such as src/auth.rs:40-72"
            );
            let path = mcp::scope_prefix(&from_here(raw, &config.root), &config.root)?
                .ok_or_else(|| anyhow::anyhow!("'{target}' names no file"))?;
            let target = pipeline::Target { path, lines };
            pipeline::similar_page(
                &config,
                &target,
                opts.limit,
                opts.offset,
                scope.as_ref(),
                text.as_ref(),
            )
            .map_err(|e| similar_line_hint(given, e))?
        }
    };
    warn_unreadable(&page.unreadable, opts.quiet);
    show(page, opts, shown(opts), &[])?;
    warn_about_backend(&config);
    Ok(())
}

fn cmd_outline(root: &Path, raw: &str, as_json: bool, quiet: bool, vimgrep: bool) -> Result<()> {
    anyhow::ensure!(
        !raw.trim().is_empty(),
        "the file name is empty; say which file to outline"
    );
    let config = load_config(root)?;
    let (file, lines) = parse_target(raw)?;
    anyhow::ensure!(
        lines.is_none(),
        "{raw} names lines, but `outline` takes a file; run `ripsem outline {file}`"
    );
    anyhow::ensure!(
        !config.root.join(from_here(raw, &config.root)).is_dir(),
        "{raw} is a directory; `outline` takes a file"
    );
    let path = mcp::scope_prefix(&from_here(raw, &config.root), &config.root)?
        .ok_or_else(|| anyhow::anyhow!("'{raw}' names no file"))?;
    pipeline::build_first_index(&config)?;
    let (declarations, unreadable) = pipeline::outline_once(&config, &path)?;
    warn_unreadable(&unreadable, quiet);
    if quiet {
        std::process::exit(i32::from(declarations.is_empty()));
    }
    if vimgrep {
        print_vimgrep(&config, declarations.iter().map(|d| (path.as_str(), d)));
        return Ok(());
    }
    if as_json {
        let rows: Vec<Value> = declarations.iter().map(declaration_row).collect();
        out!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if declarations.is_empty() {
        out!("{}", no_declarations_message(&config.root, &path));
    }
    for d in &declarations {
        out!(
            "{}-{}  {}",
            d.start_line,
            d.end_line,
            printable(&d.symbol.label())
        );
    }
    Ok(())
}

/// What `outline` says of an indexed file with no declaration: that there is
/// none, or that ripsem has no grammar to find one with.
pub(crate) fn no_declarations_message(root: &Path, path: &str) -> String {
    let shown = printable(path);
    let bytes = std::fs::read(root.join(path)).unwrap_or_default();
    let read = crate::markdown::is_markdown(Path::new(path))
        || crate::lang::has_grammar(Path::new(path), &walk::decode_text(&bytes));
    match read {
        true => format!("no declarations in {shown}"),
        false => format!(
            "no declarations in {shown}: ripsem reads none in a file of this kind, only its text"
        ),
    }
}

fn cmd_symbol(root: &Path, name: &str, opts: &SymbolOpts) -> Result<()> {
    anyhow::ensure!(
        !name.trim().is_empty(),
        "the name is empty; say which declaration to find"
    );
    let name = declared_name(name)?;
    let config = load_config(root)?;
    let scope = scope_from(
        &config,
        &opts.within,
        &opts.lang,
        &opts.glob,
        opts.since.as_deref(),
    )?;
    pipeline::build_first_index(&config)?;
    let pipeline::Definitions {
        found,
        other_case,
        unreadable,
    } = pipeline::definitions_once(&config, name, scope.as_ref())?;
    warn_unreadable(&unreadable, opts.quiet);
    if opts.quiet {
        std::process::exit(i32::from(found.is_empty()));
    }
    let code = match opts.code {
        true => declared_code(&config.root, &found),
        false => Vec::new(),
    };
    if opts.json {
        let mut rows: Vec<Value> = found
            .iter()
            .map(|(path, d)| definition_row(path, d))
            .collect();
        for (row, code) in rows.iter_mut().zip(code) {
            row["code"] = json!(code);
        }
        out!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if found.is_empty() && !opts.null {
        let kept = match scope.is_some() {
            true => "in the files the filters keep",
            false => "in the index",
        };
        match scope.as_ref().and_then(Scope::without_grammar) {
            Some(why) => eprintln!("no declaration named {}: {why}", printable(name)),
            None => eprintln!(
                "no declaration named {} {kept}{}",
                printable(name),
                other_case_note(&other_case)
            ),
        }
    }
    if opts.vimgrep {
        print_vimgrep(&config, found.iter().map(|(path, d)| (path.as_str(), d)));
        return Ok(());
    }
    if opts.files_with_matches {
        let mut seen = std::collections::HashSet::new();
        let paths: Vec<&str> = found
            .iter()
            .map(|(path, _)| path.as_str())
            .filter(|path| seen.insert(*path))
            .collect();
        if opts.null {
            let bytes: Vec<u8> = paths
                .iter()
                .flat_map(|path| path.bytes().chain(std::iter::once(0)))
                .collect();
            write_bytes(&bytes);
        } else {
            for path in paths {
                out!("{}", printable(path));
            }
        }
        return Ok(());
    }
    for (i, (path, d)) in found.iter().enumerate() {
        out!(
            "{}:{}-{}  {}",
            printable(path),
            d.start_line,
            d.end_line,
            printable(&d.symbol.label())
        );
        if let Some(code) = code.get(i) {
            for line in code.as_deref().unwrap_or_default().lines() {
                out!("    {}", printable(line));
            }
            out!();
        }
    }
    Ok(())
}

/// The lines of each declaration as its file has them, None for a file that
/// can no longer be read or has become too short to hold them.
pub(crate) fn declared_code(
    root: &Path,
    found: &[(String, crate::symbol::Declaration)],
) -> Vec<Option<String>> {
    // The declarations of one file are next to each other, so it is read once.
    found
        .chunk_by(|a, b| a.0 == b.0)
        .flat_map(|of_one_file| {
            // The index is data on disk, and a repository can ship one: a
            // path that leaves the root is not read.
            let path = Path::new(&of_one_file[0].0);
            let inside = path
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)));
            let bytes = match inside {
                true => std::fs::read(root.join(path)).unwrap_or_default(),
                false => Vec::new(),
            };
            let text = walk::decode_text(&bytes);
            let lines: Vec<&str> = text.lines().collect();
            let code = of_one_file.iter().map(|(_, d)| {
                let span = d.start_line.checked_sub(1)?..d.end_line;
                lines.get(span).map(|lines| lines.join("\n"))
            });
            code.collect::<Vec<_>>()
        })
        .collect()
}

/// What an answer that finds no declaration of a name adds when the name is
/// declared in another case.
pub(crate) fn other_case_note(names: &[String]) -> String {
    let shown: Vec<Cow<str>> = names.iter().map(|name| printable(name)).collect();
    match shown.len() {
        0 => String::new(),
        1 => format!(", but {} is declared", shown[0]),
        _ => format!(", but {} are declared", shown.join(" and ")),
    }
}

/// [`other_case_note`], or advice to look at the spelling when no declared name
/// is that close.
#[cfg(feature = "treesitter")]
fn spelling_note(names: &[String]) -> String {
    match names.is_empty() {
        true => "; check the spelling".to_string(),
        false => other_case_note(names),
    }
}

/// Prints each declaration as `path:line:column:text`, for an editor's quickfix
/// list. The index keeps the lines of a declaration, not where its name is: the
/// column is the name's first whole-word match on its first line, and 1 when
/// that line does not hold it.
fn print_vimgrep<'a>(
    config: &Config,
    declarations: impl Iterator<Item = (&'a str, &'a crate::symbol::Declaration)>,
) {
    // The line each declaration starts on is looked up by its number, so the
    // start of every line of a file is noted once rather than counted from the
    // top for each, which costs the square of their number.
    let mut file: Option<(&str, String, Vec<usize>)> = None;
    for (path, d) in declarations {
        if file.as_ref().is_none_or(|(held, ..)| *held != path) {
            let bytes = std::fs::read(config.root.join(path)).unwrap_or_default();
            let text = walk::decode_text(&bytes).into_owned();
            let starts = std::iter::once(0)
                .chain(text.match_indices('\n').map(|(at, _)| at + 1))
                .collect();
            file = Some((path, text, starts));
        }
        let line = file
            .as_ref()
            .and_then(|(_, text, starts)| {
                let from = *starts.get(d.start_line.checked_sub(1)?)?;
                let to = starts.get(d.start_line).map_or(text.len(), |&at| at);
                let whole = &text[from..to];
                Some(match whole.strip_suffix('\n') {
                    Some(line) => line.strip_suffix('\r').unwrap_or(line),
                    None => whole,
                })
            })
            .unwrap_or_default();
        let column = name_column(line, d.symbol.leaf());
        out!(
            "{}:{}:{column}:{}",
            printable(path),
            d.start_line,
            printable(&d.symbol.label())
        );
    }
}

/// The 1-based byte column of the first whole-word `name` in `line`, or 1.
fn name_column(line: &str, name: &str) -> usize {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut from = 0;
    while let Some(at) = line[from..].find(name).map(|at| at + from) {
        let end = at + name.len();
        let before = line[..at].chars().next_back().is_some_and(word);
        let after = line[end..].chars().next().is_some_and(word);
        if !before && !after {
            return at + 1;
        }
        from = end;
    }
    1
}

/// One declaration as `outline --json` and the MCP `outline` tool print it.
pub(crate) fn declaration_row(d: &crate::symbol::Declaration) -> Value {
    json!({
        "kind": d.symbol.kind,
        "symbol": d.symbol.name,
        "start_line": d.start_line,
        "end_line": d.end_line,
    })
}

/// One declaration found in a file, as `symbol --json` and the MCP `symbol`
/// tool print it: the file, then what `declaration_row` gives.
pub(crate) fn definition_row(path: &str, d: &crate::symbol::Declaration) -> Value {
    let mut row = declaration_row(d);
    row["path"] = json!(path);
    row
}

/// When the part after the last colon is not a line number and the path is not
/// in the index, says what a line range looks like: a colon in a path is
/// otherwise taken for a path that is simply missing.
pub(crate) fn similar_line_hint(raw: &str, err: anyhow::Error) -> anyhow::Error {
    let asks_for_lines = raw
        .rsplit_once(':')
        .is_some_and(|(_, spec)| !spec.is_empty() && !is_line_spec(spec));
    let past_column = without_column(raw)
        .rsplit_once(':')
        .and_then(|(path, _)| path.rsplit_once(':'))
        .is_some_and(|(_, spec)| is_line_spec(spec));
    if !err.to_string().contains("is not in the index") {
        err
    } else if past_column {
        anyhow::anyhow!("{err}; a place is PATH:LINE:COLUMN at most, with nothing after the column")
    } else if asks_for_lines {
        anyhow::anyhow!(
            "{err}; a line range is PATH:LINE or PATH:LINE-LINE, such as src/auth.rs:40-72"
        )
    } else {
        err
    }
}

#[cfg(feature = "treesitter")]
fn cmd_callers(
    root: &Path,
    name: &str,
    paths: &[String],
    depth: usize,
    opts: &SearchOpts,
) -> Result<()> {
    anyhow::ensure!(
        opts.min_score.is_none() && opts.regex.is_none(),
        "callers does not rank by score, so --min-score and -e do not apply"
    );
    let query = crate::callers::Query::parse(name)?;
    let config = load_config(root)?;
    let scope = scope_for(&config, opts)?;
    let prefixes: Vec<Option<String>> = paths
        .iter()
        .map(|raw| mcp::scope_prefix(&from_here(raw, &config.root), &config.root))
        .collect::<Result<_>>()?;
    // A path that is the whole repository (`.`) is no restriction at all.
    let prefixes: Vec<String> = match prefixes.iter().all(Option::is_some) {
        true => prefixes.into_iter().flatten().collect(),
        false => Vec::new(),
    };
    let plain = !(opts.quiet
        || opts.json
        || opts.jsonl
        || opts.vimgrep
        || opts.files_with_matches
        || opts.count_by_file);
    let page = match depth > 1 {
        true => {
            let up = pipeline::callers_up_page(
                &config,
                &query,
                depth,
                opts.limit,
                opts.offset,
                scope.as_ref(),
                &prefixes,
                plain,
            )?;
            // A tree with no call is told the way a lookup with no call is,
            // from what the tree itself found, below.
            match up.no_calls {
                Some(page) => page,
                None => {
                    warn_unreadable(&up.unreadable, opts.quiet);
                    let note = up.capped && !up.more && !opts.quiet;
                    show_places(up.hits, up.more, opts, shown(opts), &[])?;
                    if note {
                        eprintln!("note: {}", crate::callers::UP_CAP_NOTE);
                    }
                    return Ok(());
                }
            }
        }
        false => pipeline::callers_page(
            &config,
            &query,
            opts.limit,
            opts.offset,
            scope.as_ref(),
            &prefixes,
            plain,
        )?,
    };
    warn_unreadable(&page.unreadable, opts.quiet);
    if plain && page.hits.is_empty() && opts.offset == 0 {
        match scope.as_ref().and_then(Scope::without_grammar) {
            Some(why) => out!("no calls of {} found: {why}", printable(&query.raw)),
            None => out!("{}", no_calls_message(&query, &page)),
        }
        return Ok(());
    }
    show_places(page.hits, page.more, opts, shown(opts), &[])
}

/// What a `callers` lookup with no call says. A name that is called, but not
/// with the qualifier asked for, is told from one the index declares but nothing
/// calls, and that from one it has never seen.
#[cfg(feature = "treesitter")]
pub(crate) fn no_calls_message(query: &crate::callers::Query, page: &pipeline::CallPage) -> String {
    let (name, callee) = (printable(&query.raw), printable(&query.callee));
    if let Some((paths, n)) = &page.elsewhere {
        return format!(
            "no calls of {name} found under {}, but it is called {} elsewhere; `ripsem callers {}` lists them",
            printable(paths),
            plural(*n, "time"),
            crate::callers::without_kind(&name)
        );
    }
    if page.otherwise_qualified > 0 {
        return format!(
            "no calls of {name} found, but {callee} is called {} with another qualifier or none; `ripsem callers {callee}` lists them",
            plural(page.otherwise_qualified, "time")
        );
    }
    match page.declared {
        0 => format!(
            "no calls of {name} found, and no declaration named {callee} in the index{}",
            spelling_note(&page.other_case)
        ),
        n => format!(
            "no calls of {name} found, but {callee} is declared {} in the index; `ripsem symbol {callee}` shows where",
            plural(n, "time")
        ),
    }
}

#[cfg(feature = "treesitter")]
fn cmd_callees(
    root: &Path,
    name: &str,
    paths: &[String],
    (depth, declared, external): (usize, bool, bool),
    opts: &SearchOpts,
) -> Result<()> {
    anyhow::ensure!(
        opts.min_score.is_none() && opts.regex.is_none(),
        "callees does not rank by score, so --min-score and -e do not apply"
    );
    let query = crate::callers::Query::parse(name)?;
    let only = match (declared, external) {
        (true, _) => crate::callees::Only::Declared,
        (_, true) => crate::callees::Only::External,
        _ => crate::callees::Only::All,
    };
    let walk = crate::callees::Walk { depth, only };
    let config = load_config(root)?;
    let scope = scope_for(&config, opts)?;
    let prefixes: Vec<Option<String>> = paths
        .iter()
        .map(|raw| mcp::scope_prefix(&from_here(raw, &config.root), &config.root))
        .collect::<Result<_>>()?;
    // A path that is the whole repository (`.`) is no restriction at all.
    let prefixes: Vec<String> = match prefixes.iter().all(Option::is_some) {
        true => prefixes.into_iter().flatten().collect(),
        false => Vec::new(),
    };
    let filtered = scope.is_some() || !prefixes.is_empty();
    let page = pipeline::callees_page(
        &config,
        &query.raw,
        walk,
        opts.limit,
        opts.offset,
        scope.as_ref(),
        &prefixes,
    )?;
    warn_unreadable(&page.unreadable, opts.quiet);
    if let Some(path) = page.stale.first() {
        anyhow::bail!(
            "{path} changed since it was indexed and the index could not be updated; run `ripsem index`"
        );
    }
    let plain = !(opts.quiet
        || opts.json
        || opts.jsonl
        || opts.vimgrep
        || opts.files_with_matches
        || opts.count_by_file);
    if plain && page.hits.is_empty() && opts.offset == 0 {
        match scope.as_ref().and_then(Scope::without_grammar) {
            Some(why) => out!("no declaration named {}: {why}", printable(&query.raw)),
            None => out!("{}", no_callees_message(&query, &page, only, filtered)),
        }
        return Ok(());
    }
    let note = page.capped && !page.more && !opts.quiet;
    show_places(page.hits, page.more, opts, shown(opts), &[])?;
    if note {
        eprintln!("note: {}", crate::callees::TREE_CAP_NOTE);
    }
    Ok(())
}

/// What a `callees` lookup with no call says: a name the index does not
/// declare is told from a declaration that calls nothing.
#[cfg(feature = "treesitter")]
pub(crate) fn no_callees_message(
    query: &crate::callers::Query,
    page: &pipeline::CalleePage,
    only: crate::callees::Only,
    filtered: bool,
) -> String {
    let name = printable(&query.raw);
    match &page.declaration {
        None if filtered => format!(
            "no declaration named {name} in the files the filters keep{}",
            other_case_note(&page.other_case)
        ),
        None => format!(
            "no declaration named {name} in the index{}",
            spelling_note(&page.other_case)
        ),
        Some((path, d)) => format!(
            "no{} calls found inside {} at {}:{}-{}",
            match only {
                crate::callees::Only::All => "",
                crate::callees::Only::Declared => " declared",
                crate::callees::Only::External => " external",
            },
            printable(&d.symbol.label()),
            printable(path),
            d.start_line,
            d.end_line
        ),
    }
}

#[cfg(not(feature = "treesitter"))]
fn cmd_callees(
    _: &Path,
    _: &str,
    _: &[String],
    _: (usize, bool, bool),
    _: &SearchOpts,
) -> Result<()> {
    anyhow::bail!(
        "this build has no call-site grammars, so `ripsem callees` is unavailable; \
         build with the default features"
    )
}

#[cfg(not(feature = "treesitter"))]
fn cmd_callers(_: &Path, _: &str, _: &[String], _: usize, _: &SearchOpts) -> Result<()> {
    anyhow::bail!(
        "this build has no call-site grammars, so `ripsem callers` is unavailable; \
         build with the default features"
    )
}

/// Splits `path`, `path:LINE`, `path:START-END` or `path:LINE:COLUMN`, the last
/// as compilers and grep print a place. A colon that is not followed by line
/// numbers belongs to the path.
pub(crate) fn parse_target(raw: &str) -> Result<(&str, Option<(usize, usize)>)> {
    anyhow::ensure!(
        !raw.ends_with(':') || raw.ends_with("::"),
        "'{raw}' is a malformed place: a colon must be followed by a line, as in src/auth.rs:40"
    );
    let (path, spec) = match without_column(raw).rsplit_once(':') {
        Some((path, spec)) if !path.is_empty() && is_line_spec(spec) => (path, spec),
        _ => return Ok((raw, None)),
    };
    let (first, last) = spec.split_once('-').unwrap_or((spec, spec));
    let number = |s: &str| {
        s.parse::<usize>().map_err(|e| match e.kind() {
            std::num::IntErrorKind::PosOverflow => {
                anyhow::anyhow!("'{s}' is too large to be a line number")
            }
            _ => anyhow::anyhow!("'{s}' is not a line number"),
        })
    };
    let (first, last) = line_range(raw, number(first)?, number(last)?)?;
    Ok((path, Some((first, last))))
}

/// `path:LINE` for a `path:LINE:COLUMN`, which is `raw` as it is otherwise.
fn without_column(raw: &str) -> &str {
    let Some((head, column)) = raw.rsplit_once(':') else {
        return raw;
    };
    let Some((path, line)) = head.rsplit_once(':') else {
        return raw;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match !path.is_empty() && digits(line) && digits(column) {
        true => head,
        false => raw,
    }
}

/// `LINE` or `START-END`, both made of digits and neither empty.
fn is_line_spec(spec: &str) -> bool {
    let parts: Vec<&str> = spec.split('-').collect();
    parts.len() <= 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// A 1-based line range as `similar` takes it, from `raw` as the user wrote it.
pub(crate) fn line_range(raw: &str, first: usize, last: usize) -> Result<(usize, usize)> {
    anyhow::ensure!(first >= 1, "line numbers start at 1, not 0");
    anyhow::ensure!(
        last >= first,
        "line {last} comes before line {first} in '{raw}'"
    );
    Ok((first, last))
}

/// The filters the options ask for, as one scope. `None` when nothing limits
/// the search.
fn scope_for(config: &Config, opts: &SearchOpts) -> Result<Option<Scope>> {
    scope_from(
        config,
        &opts.within,
        &opts.lang,
        &opts.glob,
        opts.since.as_deref(),
    )
}

fn scope_from(
    config: &Config,
    within: &[String],
    lang: &[String],
    glob: &[String],
    since: Option<&str>,
) -> Result<Option<Scope>> {
    // Same normalisation as the MCP `search` tool.
    let resolved: Vec<String> = within
        .iter()
        .map(|raw| from_here(raw, &config.root))
        .collect();
    let prefixes = mcp::scope_prefixes(&resolved, &config.root)?;
    let scope = Scope::within(&prefixes, lang, glob)?;
    match since {
        Some(rev) => Scope::since_rev(scope, &config.root, rev),
        None => Ok(scope),
    }
}

/// Prints one page of results as the options ask, after `-q` and
/// `--min-score` have had their say.
fn show(page: pipeline::Page, opts: &SearchOpts, shown: Shown, words: &[String]) -> Result<()> {
    let more = page.more(opts.min_score);
    let hits = apply_min_score(page.hits, opts.min_score);
    show_places(hits, more, opts, shown, words)
}

/// Prints one page of places as the options ask, after `-q` has had its say.
fn show_places<P: Place>(
    mut hits: Vec<P>,
    more: bool,
    opts: &SearchOpts,
    shown: Shown,
    words: &[String],
) -> Result<()> {
    if opts.quiet {
        std::process::exit(i32::from(hits.is_empty()));
    }
    if opts.sort == SortBy::Path {
        hits.sort_by(|a, b| {
            a.path()
                .cmp(b.path())
                .then(a.start_line().cmp(&b.start_line()))
        });
    }
    if opts.jsonl {
        for h in &hits {
            out!("{}", h.json());
        }
        return Ok(());
    }
    let next = more.then_some(opts.offset + hits.len());
    let terminal = std::io::stdout().is_terminal();
    let color = use_color(
        opts.color,
        terminal,
        std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()),
    );
    print_hits(
        &hits,
        opts.json,
        shown,
        words,
        opts.count_by_file,
        opts.files_with_matches,
        opts.null,
        opts.vimgrep,
        opts.offset,
        next,
        terminal,
        color,
    )
}

/// A relative `--in` read from the current directory, as the shell and git
/// read a path, when that directory is inside the project. Run from `src`,
/// `--in embed` means `src/embed`. From elsewhere, as with a `--path`, it is
/// read from the project root.
fn from_here(raw: &str, root: &Path) -> String {
    let raw = raw.trim();
    let here = Path::new(".").canonicalize().unwrap_or_default();
    match here.strip_prefix(root) {
        Ok(below) if !below.as_os_str().is_empty() && Path::new(raw).is_relative() => {
            format!("{}/{raw}", below.to_string_lossy().replace('\\', "/"))
        }
        _ => raw.to_string(),
    }
}

/// What a search with no hits to show says: a page past the last one has
/// matches behind it, so it is not "no matches".
fn no_hits_message(offset: usize) -> &'static str {
    match offset > 0 {
        true => "no further matches",
        false => "no matches",
    }
}

/// Prints search results in the shape the flags ask for. `next` is the offset
/// of the page that follows, when there is one.
#[allow(clippy::too_many_arguments)]
fn print_hits<P: Place>(
    hits: &[P],
    as_json: bool,
    shown: Shown,
    words: &[String],
    count_by_file: bool,
    files_with_matches: bool,
    null: bool,
    vimgrep: bool,
    offset: usize,
    next: Option<usize>,
    terminal: bool,
    color: bool,
) -> Result<()> {
    if vimgrep {
        for h in hits {
            let (line, column, text) = h.vimgrep();
            out!(
                "{}:{line}:{column}:{}",
                printable(h.path()),
                printable(text)
            );
        }
        return Ok(());
    }

    if files_with_matches {
        let mut seen = std::collections::HashSet::new();
        let paths: Vec<&str> = hits
            .iter()
            .map(|h| h.path())
            .filter(|path| seen.insert(*path))
            .collect();
        if as_json {
            out!("{}", serde_json::to_string_pretty(&paths)?);
        } else if null {
            let bytes: Vec<u8> = paths
                .iter()
                .flat_map(|path| path.bytes().chain(std::iter::once(0)))
                .collect();
            write_bytes(&bytes);
        } else if paths.is_empty() {
            eprintln!("{}", no_hits_message(offset));
        } else {
            for path in paths {
                out!("{}", printable(path));
            }
        }
        return Ok(());
    }

    if count_by_file {
        let counts = file_hit_counts(hits);
        if as_json {
            let rows: Vec<Value> = counts
                .into_iter()
                .map(|(path, count)| json!({ "path": path, "count": count }))
                .collect();
            out!("{}", serde_json::to_string_pretty(&rows)?);
        } else if counts.is_empty() {
            out!("{}", no_hits_message(offset));
        } else {
            for (path, count) in counts {
                out!("{count:>5}  {}", printable(&path));
            }
        }
        return Ok(());
    }

    if as_json {
        let rows: Vec<Value> = hits.iter().map(Place::json).collect();
        out!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    if hits.is_empty() {
        out!("{}", no_hits_message(offset));
        return Ok(());
    }
    for h in hits {
        out!("{}", h.header(color));
        let lines = match shown {
            Shown::Lines(n) => snippet_lines(h.snippet(), n, words),
            Shown::Around { before, after } => snippet_around(h.snippet(), before, after, words),
        };
        for l in lines {
            let l = printable(l);
            // Breaking a line also closes up the spaces in it, and what reads
            // a pipe asked for the code as it is.
            let pieces = match terminal {
                true => wrap(&l),
                false => vec![l.into_owned()],
            };
            for piece in pieces {
                out!("    {}", highlight(&piece, words, color));
            }
        }
        out!();
    }
    if let Some(next) = next {
        out!("more results below this; pass --offset {next} to see them");
    }
    Ok(())
}

fn cmd_model(root: &Path, action: ModelCmd) -> Result<()> {
    match action {
        ModelCmd::List => {
            let current = Config::load(root).map(|c| c.model).unwrap_or_default();
            let width = model::catalog()
                .iter()
                .map(|m| m.id.len())
                .max()
                .unwrap_or(0);
            for m in model::catalog() {
                let mark = if m.id == current { "*" } else { " " };
                let lang = if m.multilingual { "multi" } else { "en" };
                let disk = format!("~{}MB", m.disk_mb);
                out!(
                    "{mark} {:<width$} {}d  {disk:<6}  {lang:<5}  {}",
                    m.id,
                    m.dims,
                    m.note
                );
            }
            Ok(())
        }
        ModelCmd::Set { id } => {
            if model::find(&id).is_none() {
                anyhow::bail!("unknown model '{id}'; see `ripsem model list`");
            }
            let mut config = Config::load_with_any_model(root)?;
            if config.model == id && config.config_path().exists() && index_is_current(&config) {
                out!("model is already {id}; the index needs no rebuild");
                return Ok(());
            }
            config.model = id.clone();
            config.save_setting("model")?;
            out!("model set to {id} (run `ripsem index` to rebuild)");
            Ok(())
        }
        ModelCmd::Backend { name } => {
            let backend = match name.as_str() {
                "hash" => Backend::Hash,
                "fastembed" => Backend::Fastembed,
                other => anyhow::bail!("unknown backend '{other}' (hash | fastembed)"),
            };
            let mut config = Config::load(root)?;
            if config.backend == backend
                && config.config_path().exists()
                && index_is_current(&config)
            {
                out!("backend is already {name}; the index needs no rebuild");
                return Ok(());
            }
            config.backend = backend;
            config.save_setting("backend")?;
            out!("backend set to {name} (run `ripsem index` to rebuild)");
            Ok(())
        }
    }
}

/// Whether the index on disk is missing or was built with the model and backend
/// the config names. A setting that is already in place needs no rebuild only
/// then.
fn index_is_current(config: &Config) -> bool {
    !config.index_path().exists()
        || Index::load(&config.index_path())
            .is_ok_and(|index| index.built_for(config.backend, &config.model))
}

fn agent_name(target: &InstallCmd) -> &'static str {
    match target {
        InstallCmd::ClaudeCode => "Claude Code",
        InstallCmd::Cursor => "Cursor",
        InstallCmd::Vscode => "VS Code",
        InstallCmd::Gemini => "Gemini CLI",
        InstallCmd::OpenCode => "OpenCode",
        InstallCmd::Codex => "Codex CLI",
        InstallCmd::Roo => "Roo Code",
    }
}

/// Writes the config as `init` does, because a `.ripsem` directory is what lets
/// the server keep the index current, then the server entry and the note.
fn cmd_install(root: &Path, target: InstallCmd, dry_run: bool) -> Result<()> {
    let config = Config::load(root)?;
    if !config.config_path().exists() {
        match dry_run {
            true => out!("would write {}", show_path(&config.config_path())),
            false => config.save()?,
        }
    }
    add_server(root, &target, dry_run)?;
    add_note(root, &target, dry_run)?;
    match dry_run {
        true => out!("dry run: nothing was written"),
        false => out!(
            "restart {} in this directory to pick it up",
            agent_name(&target)
        ),
    }
    Ok(())
}

/// Refuses an install target that is not a regular file, such as a pipe, which
/// would block the read, and one that leaves the project through a link: the
/// file itself, or a directory between it and the root, that points outside the
/// root or nowhere. A link that stays inside the project, such as a `CLAUDE.md`
/// that names `AGENTS.md`, is written through as usual.
fn check_inside_root(root: &Path, path: &Path) -> Result<()> {
    anyhow::ensure!(
        std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
            || std::fs::symlink_metadata(path).is_err(),
        "{} is not a regular file; ripsem writes its setup only into regular files",
        show_path(path)
    );
    let real_root = root.canonicalize()?;
    for link in path.ancestors().take_while(|p| *p != root) {
        if !std::fs::symlink_metadata(link).is_ok_and(|meta| meta.is_symlink()) {
            continue;
        }
        let inside = link
            .canonicalize()
            .is_ok_and(|real| real.starts_with(&real_root));
        anyhow::ensure!(
            inside,
            "{} is a link out of the project; ripsem writes only inside it",
            show_path(link)
        );
    }
    Ok(())
}

/// The first sentence of the note, which only `install` writes. A file that
/// names ripsem in passing does not contain it.
const NOTE_MARKER: &str = "This repository is indexed by ripsem.";

/// The file `install` adds its note to, this version's note, and the notes
/// earlier versions wrote there.
fn notes_for(root: &Path, target: &InstallCmd) -> (PathBuf, String, Vec<String>) {
    let (path, note) = note_for(root, target, mcp::INSTRUCTIONS);
    let older = mcp::OLDER_INSTRUCTIONS
        .iter()
        .map(|text| note_for(root, target, text).1)
        .collect();
    (path, note, older)
}

/// Where one of `notes` stands in `text`, as `install` wrote it with either
/// line break: where it starts, how long it is, and that line break. The notes
/// are tried in the order given, this version's first.
fn note_span(text: &str, notes: &[String]) -> Option<(usize, usize, &'static str)> {
    notes.iter().find_map(|note| {
        ["\n", "\r\n"].into_iter().find_map(|newline| {
            let note = note.replace('\n', newline);
            text.find(&note).map(|at| (at, note.len(), newline))
        })
    })
}

/// The file `install` adds its note to, and the note as it reads with
/// `instructions` in it.
fn note_for(root: &Path, target: &InstallCmd, instructions: &str) -> (PathBuf, String) {
    match target {
        InstallCmd::ClaudeCode => (
            root.join("CLAUDE.md"),
            format!("## Code search\n\n{}\n", instructions),
        ),
        InstallCmd::Cursor => (
            root.join(".cursor/rules/ripsem.mdc"),
            format!(
                "---\ndescription: Finding code in this repository\nalwaysApply: true\n---\n\n{}\n",
                instructions
            ),
        ),
        InstallCmd::Vscode => (
            root.join(".github/copilot-instructions.md"),
            format!("## Code search\n\n{}\n", instructions),
        ),
        InstallCmd::Gemini => (
            root.join("GEMINI.md"),
            format!("## Code search\n\n{}\n", instructions),
        ),
        InstallCmd::OpenCode | InstallCmd::Codex => (
            root.join("AGENTS.md"),
            format!("## Code search\n\n{}\n", instructions),
        ),
        InstallCmd::Roo => (
            root.join(".roo/rules/ripsem.md"),
            format!("## Code search\n\n{}\n", instructions),
        ),
    }
}

fn add_note(root: &Path, target: &InstallCmd, dry: bool) -> Result<()> {
    let (path, note, older) = notes_for(root, target);
    check_inside_root(root, &path)?;
    let existing = match crate::config::read_config(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", show_path(&path))),
    };
    if existing.contains(NOTE_MARKER) {
        // The note of an earlier version is replaced, so an upgrade leaves the
        // file saying what this version's server can do. A note the user
        // changed matches none of them and is left as it is.
        let Some((at, len, newline)) = note_span(&existing, &older) else {
            out!(
                "{} already has the ripsem note; left as it is",
                show_path(&path)
            );
            return Ok(());
        };
        let text = format!(
            "{}{}{}",
            &existing[..at],
            note.replace('\n', newline),
            &existing[at + len..]
        );
        put(&path, &text, dry)?;
        out!(
            "{} the ripsem note in {} to this version's",
            match dry {
                true => "would update",
                false => "updated",
            },
            show_path(&path)
        );
        return Ok(());
    }
    let newline = line_ending(&existing);
    let note = note.replace('\n', newline);
    let text = match existing.trim().is_empty() {
        true => note,
        false => format!("{}{}{note}", existing.trim_end(), newline.repeat(2)),
    };
    put(&path, &text, dry)?;
    out!(
        "{} a note on when to use it to {}",
        added(dry),
        show_path(&path)
    );
    Ok(())
}

/// The line break a text already uses, so a line added to it matches the rest.
/// A text with no CRLF gets LF, which is also what a new file gets.
fn line_ending(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// Writes `text` to `path`, making the directories on the way. A dry run prints
/// the text the file would hold instead, and writes nothing.
fn put(path: &Path, text: &str, dry: bool) -> Result<()> {
    if dry {
        out!("resulting {}:", show_path(path));
        out!("{}", text.trim_end_matches(['\r', '\n']));
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", show_path(parent)))?;
    }
    replace_file(path, text)
}

fn added(dry: bool) -> &'static str {
    match dry {
        true => "would add",
        false => "added",
    }
}

/// Codex keeps its servers in TOML, so the table is appended as text and the
/// rest of the file stays as it is.
fn add_codex_server(path: &Path, dry: bool) -> Result<()> {
    let text = match crate::config::read_config(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", show_path(path))),
    };
    let doc: toml::Table = crate::config::toml_from_file(text.trim_start_matches('\u{feff}'))
        .with_context(|| {
            format!(
                "{} is not valid TOML; fix it and run this again",
                show_path(path)
            )
        })?;
    match doc.get("mcp_servers") {
        None => {}
        Some(toml::Value::Table(servers)) => match servers.get("ripsem") {
            Some(toml::Value::Table(_)) => {
                out!("ripsem is already in {}; left as it is", show_path(path));
                return Ok(());
            }
            Some(_) => anyhow::bail!(
                "mcp_servers.ripsem in {} is not a table; fix it and run this again",
                show_path(path)
            ),
            None => {}
        },
        Some(_) => anyhow::bail!(
            "mcp_servers in {} is not a table; fix it and run this again",
            show_path(path)
        ),
    }
    let newline = line_ending(&text);
    let mut written = text.trim_end().to_string();
    if !written.is_empty() {
        written.push_str(&newline.repeat(2));
    }
    written.push_str(
        &"[mcp_servers.ripsem]\ncommand = \"ripsem\"\nargs = [\"mcp\"]\n".replace('\n', newline),
    );
    // A table header cannot add to `mcp_servers = { .. }` written on one line.
    if toml::from_str::<toml::Table>(&written).is_err() {
        anyhow::bail!(
            "could not add a [mcp_servers.ripsem] table to {}; add it by hand",
            show_path(path)
        );
    }
    put(path, &written, dry)?;
    out!("{} ripsem to {}", added(dry), show_path(path));
    Ok(())
}

/// The config file `install` adds the server to, under the root, and the key of
/// the object that lists servers in it.
fn server_file(target: &InstallCmd) -> (&'static str, &'static str) {
    match target {
        InstallCmd::ClaudeCode => (".mcp.json", "mcpServers"),
        InstallCmd::Cursor => (".cursor/mcp.json", "mcpServers"),
        InstallCmd::Vscode => (".vscode/mcp.json", "servers"),
        InstallCmd::Gemini => (".gemini/settings.json", "mcpServers"),
        InstallCmd::OpenCode => ("opencode.json", "mcp"),
        InstallCmd::Codex => (".codex/config.toml", "mcp_servers"),
        InstallCmd::Roo => (".roo/mcp.json", "mcpServers"),
    }
}

fn add_server(root: &Path, target: &InstallCmd, dry: bool) -> Result<()> {
    let (rel, key) = server_file(target);
    let path = root.join(rel);
    check_inside_root(root, &path)?;
    if let InstallCmd::Codex = target {
        return add_codex_server(&path, dry);
    }

    // The file usually lists other servers. If it is not a readable JSON object
    // it is left alone, since a fresh file would drop them.
    let text = match crate::config::read_config(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", show_path(&path))),
    };
    // Windows PowerShell writes a byte-order mark that JSON does not allow.
    let text = text.trim_start_matches('\u{feff}');
    let doc: Value = if text.trim().is_empty() {
        json!({})
    } else {
        match serde_json::from_str(text) {
            Ok(doc) => doc,
            // VS Code and OpenCode read comments and trailing commas in these
            // files, so a file that has them is edited as text.
            Err(_) if matches!(target, InstallCmd::Vscode | InstallCmd::OpenCode) => {
                return add_jsonc_server(&path, key, &server_entry(target), text, dry);
            }
            Err(e) => {
                return Err(e).with_context(|| {
                    format!(
                        "{} is not valid JSON; fix it and run this again",
                        show_path(&path)
                    )
                });
            }
        }
    };
    if !doc.is_object() {
        anyhow::bail!(
            "{} does not hold a JSON object; fix it and run this again",
            show_path(&path)
        );
    }

    match doc.get(key) {
        None => {}
        Some(servers) if !servers.is_object() => anyhow::bail!(
            "{key} in {} is not a JSON object; fix it and run this again",
            show_path(&path)
        ),
        Some(servers) => match servers.get("ripsem") {
            // An entry already there may carry a --path or env the user added.
            Some(entry) if entry.is_object() => {
                out!("ripsem is already in {}; left as it is", show_path(&path));
                return Ok(());
            }
            Some(_) => anyhow::bail!(
                "{key}.ripsem in {} is not a JSON object; fix it and run this again",
                show_path(&path)
            ),
            None => {}
        },
    }
    let entry = server_entry(target);

    let written = if text.trim().is_empty() {
        serde_json::to_string_pretty(&json!({ key: { "ripsem": entry } }))? + "\n"
    } else {
        // Only text is added, so the other servers keep their order and layout.
        let top: HashMap<&str, &RawValue> = serde_json::from_str(text)?;
        match top.get(key) {
            Some(servers) => add_member(text, servers.get(), "ripsem", &entry),
            None => add_member(text, text.trim(), key, &json!({ "ripsem": entry })),
        }
    };
    put(&path, &written, dry)?;
    out!("{} ripsem to {}", added(dry), show_path(&path));
    Ok(())
}

/// The entry `install` writes for an agent.
fn server_entry(target: &InstallCmd) -> Value {
    // Claude Code, Gemini CLI and OpenCode start a project's server in the
    // directory they run in, and Roo Code starts it in the first workspace
    // folder. Cursor and VS Code do not say where they start one, but expand
    // `${workspaceFolder}`, which keeps the file free of this machine's paths.
    match target {
        InstallCmd::ClaudeCode | InstallCmd::Gemini | InstallCmd::Roo => {
            json!({ "command": "ripsem", "args": ["mcp"] })
        }
        InstallCmd::OpenCode => json!({
            "type": "local",
            "command": ["ripsem", "mcp"],
            "enabled": true,
        }),
        InstallCmd::Codex => unreachable!("Codex is written as TOML"),
        InstallCmd::Cursor => json!({
            "command": "ripsem",
            "args": ["mcp", "--path", "${workspaceFolder}"],
        }),
        InstallCmd::Vscode => json!({
            "type": "stdio",
            "command": "ripsem",
            "args": ["mcp", "--path", "${workspaceFolder}"],
        }),
    }
}

/// JSON with comments or trailing commas: the entry is spliced in with the
/// file's own layout and the text is never rewritten. What the reader cannot
/// place with certainty is refused.
fn add_jsonc_server(path: &Path, key: &str, entry: &Value, text: &str, dry: bool) -> Result<()> {
    let fix =
        |what: &str| anyhow::anyhow!("{what} in {}; fix it and run this again", show_path(path));
    let root = jsonc::parse(text).ok_or_else(|| fix("the file is not valid JSON"))?;
    fn member_of<'a>(
        object: &'a jsonc::Object,
        key: &str,
        fix: &dyn Fn(&str) -> anyhow::Error,
    ) -> Result<Option<&'a jsonc::Node>> {
        let found = object.find(key).map_err(|e| fix(&e))?;
        Ok(found.map(|m| &m.value))
    }
    let written = match member_of(&root, key, &fix)? {
        None => {
            let style = style_for(text, &root);
            let member = jsonc::member_text(key, &json!({ "ripsem": entry }), &style);
            jsonc::insert(text, &root, &member, &style)
        }
        Some(jsonc::Node::Object(servers)) => {
            if member_of(servers, "ripsem", &fix)?.is_some() {
                out!("ripsem is already in {}; left as it is", show_path(path));
                return Ok(());
            }
            let style = style_for(text, servers);
            let member = jsonc::member_text("ripsem", entry, &style);
            jsonc::insert(text, servers, &member, &style)
        }
        Some(_) => return Err(fix(&format!("{key} is not a JSON object"))),
    };
    put(path, &written, dry)?;
    out!("{} ripsem to {}", added(dry), show_path(path));
    Ok(())
}

/// Takes out what `install` added for an agent: the server entry and the note.
/// The `.ripsem` directory stays, since the index and the config in it are of
/// use without an agent.
fn cmd_uninstall(root: &Path, target: InstallCmd, dry_run: bool) -> Result<()> {
    let server = remove_server(root, &target, dry_run)?;
    let note = remove_note(root, &target, dry_run)?;
    match dry_run {
        true => out!("dry run: nothing was written"),
        false if server || note => out!(
            "restart {} in this directory so it stops starting ripsem",
            agent_name(&target)
        ),
        false => {}
    }
    Ok(())
}

fn removed(dry: bool) -> &'static str {
    match dry {
        true => "would remove",
        false => "removed",
    }
}

/// Deletes a file that held nothing but what `install` added, and the
/// directories that leaves empty on the way up to the root.
fn discard(root: &Path, path: &Path, dry: bool) -> Result<()> {
    out!(
        "{} {}, which held nothing else",
        if dry { "would delete" } else { "deleted" },
        show_path(path)
    );
    if dry {
        return Ok(());
    }
    std::fs::remove_file(path).with_context(|| format!("deleting {}", show_path(path)))?;
    for dir in path.ancestors().skip(1).take_while(|dir| *dir != root) {
        if std::fs::remove_dir(dir).is_err() {
            break;
        }
    }
    Ok(())
}

/// What is left of a file once ripsem is taken out of it.
enum Edited {
    Text(String),
    /// Nothing else was in the file.
    Empty,
}

fn is_hollow(text: &str, object: &jsonc::Object) -> bool {
    object.members.is_empty() && text[object.open + 1..object.close].trim().is_empty()
}

/// `text` without the `ripsem` member of the object under `key`, which `install`
/// added. An object that held only that is taken out too, and so is the file
/// when that leaves it `{}`. Comments, other members and layout stay as they
/// were. `None` when there is no such entry.
fn without_server(text: &str, key: &str) -> Result<Option<Edited>, String> {
    let root = jsonc::parse(text).ok_or("the file is not valid JSON")?;
    let Some(member) = root.find(key)? else {
        return Ok(None);
    };
    let jsonc::Node::Object(servers) = &member.value else {
        return Err(format!("{key} is not a JSON object"));
    };
    let Some(text) = jsonc::remove(text, servers, "ripsem")? else {
        return Ok(None);
    };
    let again = |text: &str| jsonc::parse(text).ok_or_else(|| "the result is not JSON".to_string());
    let root = again(&text)?;
    let hollow = match root.find(key)?.map(|m| &m.value) {
        Some(jsonc::Node::Object(servers)) => is_hollow(&text, servers),
        _ => false,
    };
    if !hollow {
        return Ok(Some(Edited::Text(text)));
    }
    let text = jsonc::remove(&text, &root, key)?.unwrap_or(text);
    let root = again(&text)?;
    Ok(Some(match is_hollow(&text, &root) {
        true => Edited::Empty,
        false => Edited::Text(text),
    }))
}

/// Takes the ripsem entry out of the agent's server file. The result says
/// whether there was one to take out, or would be.
fn remove_server(root: &Path, target: &InstallCmd, dry: bool) -> Result<bool> {
    let (rel, key) = server_file(target);
    let path = root.join(rel);
    check_inside_root(root, &path)?;
    let text = match crate::config::read_config(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            out!("{} does not exist; nothing to remove", show_path(&path));
            return Ok(false);
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", show_path(&path))),
    };
    let text = text.trim_start_matches('\u{feff}');
    let edited = match target {
        InstallCmd::Codex => without_codex_table(text),
        _ => without_server(text, key),
    }
    .map_err(|what| anyhow::anyhow!("{what} in {}; fix it and run this again", show_path(&path)))?;
    match edited {
        None => {
            out!("ripsem is not in {}; left as it is", show_path(&path));
            Ok(false)
        }
        Some(Edited::Text(text)) => {
            put(&path, &text, dry)?;
            out!("{} ripsem from {}", removed(dry), show_path(&path));
            Ok(true)
        }
        Some(Edited::Empty) => {
            out!("{} ripsem from {}", removed(dry), show_path(&path));
            discard(root, &path, dry)?;
            Ok(true)
        }
    }
}

/// The part of a TOML header line that names the table, without the brackets,
/// as its dotted segments; `None` for any other line.
fn table_path(line: &str) -> Option<Vec<&str>> {
    let line = line.trim();
    let inner = line.strip_prefix('[')?;
    let inner = inner.strip_prefix('[').unwrap_or(inner);
    let inner = &inner[..inner.find(']')?];
    Some(
        inner
            .split('.')
            .map(|part| part.trim().trim_matches(['"', '\'']))
            .collect(),
    )
}

/// `text` without the `[mcp_servers.ripsem]` table `install` appended, and any
/// table below it. Comments and blank lines that follow it belong to what comes
/// next and stay. `None` when the file has no such table.
fn without_codex_table(text: &str) -> Result<Option<Edited>, String> {
    let has_entry = |text: &str| -> Result<bool, String> {
        let doc: toml::Table = crate::config::toml_from_file(text)
            .map_err(|_| "the file is not valid TOML".to_string())?;
        Ok(doc
            .get("mcp_servers")
            .and_then(toml::Value::as_table)
            .is_some_and(|servers| servers.contains_key("ripsem")))
    };
    if !has_entry(text)? {
        return Ok(None);
    }
    let names_ripsem = |line: &str| {
        table_path(line).is_some_and(|path| path.starts_with(&["mcp_servers", "ripsem"]))
    };
    // Blank lines and comments between one table and the next go with the next.
    let idle = |line: &str| line.trim().is_empty() || line.trim().starts_with('#');
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut kept: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if !names_ripsem(lines[i]) {
            kept.push(lines[i]);
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < lines.len() && (table_path(lines[end]).is_none() || names_ripsem(lines[end])) {
            end += 1;
        }
        while end > i + 1 && idle(lines[end - 1]) {
            end -= 1;
        }
        // The blank lines that set the table apart from what came before go
        // with it, unless something that follows needs them.
        let mut apart = false;
        while kept.last().is_some_and(|l| l.trim().is_empty()) {
            kept.pop();
            apart = true;
        }
        i = end;
        if apart && !kept.is_empty() && lines.get(i).is_some_and(|l| !l.trim().is_empty()) {
            kept.push(line_ending(text));
        }
    }
    let kept = kept.concat();
    if has_entry(&kept)? {
        return Err("the ripsem table is written in a form this cannot edit".to_string());
    }
    Ok(Some(match kept.trim().is_empty() {
        true => Edited::Empty,
        false => Edited::Text(kept),
    }))
}

/// Takes the ripsem note out of the agent's notes file. The result says whether
/// there was one to take out, or would be.
fn remove_note(root: &Path, target: &InstallCmd, dry: bool) -> Result<bool> {
    let (path, note, older) = notes_for(root, target);
    check_inside_root(root, &path)?;
    let text = match crate::config::read_config(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            out!("{} does not exist; nothing to remove", show_path(&path));
            return Ok(false);
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", show_path(&path))),
    };
    if !text.contains(NOTE_MARKER) {
        out!("{} has no ripsem note; left as it is", show_path(&path));
        return Ok(false);
    }
    // The note of an earlier version is taken out too, so a note nobody
    // touched is never left behind by an upgrade.
    let notes: Vec<String> = std::iter::once(note).chain(older).collect();
    let Some((at, len, newline)) = note_span(&text, &notes) else {
        out!(
            "the ripsem note in {} was changed after it was added; remove it by hand",
            show_path(&path)
        );
        return Ok(false);
    };
    let before = text[..at].trim_end();
    let mut after = &text[at + len..];
    while let Some((line, rest)) = after.split_once('\n') {
        if !line.trim().is_empty() {
            break;
        }
        after = rest;
    }
    let kept = match (before.is_empty(), after.trim().is_empty()) {
        (true, true) => String::new(),
        (true, false) => after.to_string(),
        (false, true) => format!("{before}{newline}"),
        (false, false) => format!("{before}{newline}{newline}{after}"),
    };
    out!("{} the ripsem note from {}", removed(dry), show_path(&path));
    match kept.is_empty() {
        true => discard(root, &path, dry),
        false => put(&path, &kept, dry),
    }
    .map(|()| true)
}

/// The layout a member written into `object` takes, read from the file: its line
/// break, the indentation of the members already in it (or one step past the
/// line that opens it), and the indentation of its closing brace.
fn style_for(text: &str, object: &jsonc::Object) -> jsonc::Style {
    let line_indent = |pos: usize| -> String {
        let start = text[..pos].rfind('\n').map_or(0, |i| i + 1);
        text[start..]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect()
    };
    let unit = match text.lines().find(|line| line.starts_with([' ', '\t'])) {
        Some(line) if line.starts_with('\t') => "\t".to_string(),
        Some(line) => line.chars().take_while(|c| *c == ' ').collect(),
        None => "  ".to_string(),
    };
    let indent = match object.members.last() {
        Some(last) => line_indent(last.key_start),
        None => format!("{}{unit}", line_indent(object.open)),
    };
    jsonc::Style {
        newline: line_ending(text).to_string(),
        indent,
        close_indent: line_indent(object.close),
        unit,
        multi: text[object.open..object.close].contains('\n'),
    }
}

/// `text` with `key: value` added as the last member of `object`, a JSON
/// object that is a slice of `text`. When the object spans several lines the
/// member goes on a line of its own, indented like its neighbours.
fn add_member(text: &str, object: &str, key: &str, value: &Value) -> String {
    let start = object.as_ptr() as usize - text.as_ptr() as usize;
    let inner = &object[1..object.len() - 1];
    let kept = inner.trim_end().len();
    let key = Value::from(key);
    let member = if object.contains('\n') {
        let newline = line_ending(text);
        let close = inner[kept..].rsplit('\n').next().unwrap_or("");
        let indent = match kept {
            0 => format!("{close}  "),
            _ => {
                let first = inner.split_once('\n').map_or("", |(_, rest)| rest);
                first[..first.len() - first.trim_start().len()].to_string()
            }
        };
        let unit = indent.strip_prefix(close).filter(|u| !u.is_empty());
        let mut pretty = Vec::new();
        let format = serde_json::ser::PrettyFormatter::with_indent(unit.unwrap_or("  ").as_bytes());
        let mut serializer = serde_json::Serializer::with_formatter(&mut pretty, format);
        serde::Serialize::serialize(value, &mut serializer).expect("a JSON value serializes");
        let pretty = String::from_utf8_lossy(&pretty).replace('\n', &format!("{newline}{indent}"));
        let comma = if kept == 0 { "" } else { "," };
        let tail = if kept == 0 {
            format!("{newline}{close}")
        } else {
            String::new()
        };
        format!("{comma}{newline}{indent}{key}: {pretty}{tail}")
    } else {
        let comma = if kept == 0 { "" } else { ", " };
        format!("{comma}{key}: {value}")
    };
    // Whitespace inside an empty object is replaced by the member's own.
    let skipped = if kept == 0 { inner.len() } else { 0 };
    let at = start + 1 + kept;
    let mut out = String::with_capacity(text.len() + member.len());
    out.push_str(&text[..at]);
    out.push_str(&member);
    out.push_str(&text[at + skipped..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_declared_name_is_found_as_a_whole_word_on_its_line() {
        assert_eq!(
            name_column("    pub fn refresh(&mut self) {", "refresh"),
            12
        );
        assert_eq!(name_column("fn refresh_all() { refresh() }", "refresh"), 20);
        assert_eq!(name_column("#[derive(Debug)]", "refresh"), 1);
        assert_eq!(name_column("fn run(run: u32) {}", "run"), 4);
        assert_eq!(name_column("", "run"), 1);
    }

    #[test]
    fn counts_one_in_the_singular() {
        assert_eq!(plural(1, "chunk"), "1 chunk");
        assert_eq!(plural(0, "file"), "0 files");
        assert_eq!(plural(3, "file"), "3 files");
        assert_eq!(plural(1, "directory"), "1 directory");
        assert_eq!(plural(3, "directory"), "3 directories");
        assert_eq!(plural(2, "day"), "2 days");
    }

    #[test]
    fn formats_sizes_by_unit() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(5 * 1024 * 1024), "5.0 MB");
    }

    #[test]
    fn a_score_that_rounds_to_zero_has_no_sign() {
        assert_eq!(show_score(-0.0), "0.000");
        assert_eq!(show_score(-0.0004), "0.000");
        assert_eq!(show_score(-0.25), "-0.250");
        assert_eq!(show_score(0.46884), "0.469");
    }

    #[test]
    fn a_long_line_is_broken_at_spaces_and_a_short_one_is_kept() {
        let prose = "Walk walks the router and all its sub-routers, calling walkFn for each route in the tree. The routes are walked in the order they were added.";
        let pieces = wrap(prose);
        assert!(pieces.len() > 1);
        assert!(pieces.iter().all(|p| p.chars().count() <= WRAP));
        assert_eq!(pieces.join(" "), prose);
        assert_eq!(wrap("    let  x = 1;"), vec!["    let  x = 1;"]);
    }

    #[test]
    fn color_follows_the_flag_and_a_terminal_unless_no_color_is_set() {
        use ColorWhen::*;
        assert!(use_color(Always, false, true));
        assert!(!use_color(Never, true, false));
        assert!(use_color(Auto, true, false));
        assert!(!use_color(Auto, false, false));
        assert!(!use_color(Auto, true, true));
    }

    #[test]
    fn paint_wraps_text_only_when_colour_is_on() {
        assert_eq!(paint("a.rs", "1", true), "\x1b[1ma.rs\x1b[0m");
        assert_eq!(paint("a.rs", "1", false), "a.rs");
    }

    #[test]
    fn highlight_paints_the_query_words_as_whole_words() {
        let words = pipeline::query_words("parse config");
        assert_eq!(
            highlight("fn parse_config(path: &str) {", &words, true),
            "fn \x1b[1;31mparse\x1b[0m_\x1b[1;31mconfig\x1b[0m(path: &str) {"
        );
        assert_eq!(
            highlight("Config::load() reads PARSE", &words, true),
            "\x1b[1;31mConfig\x1b[0m::load() reads \x1b[1;31mPARSE\x1b[0m"
        );
        assert_eq!(highlight("parser configs", &words, true), "parser configs");
        assert_eq!(highlight("parse config", &words, false), "parse config");
    }

    #[test]
    fn the_skipped_line_counts_each_kind_and_names_the_first_three() {
        use pipeline::{SkipReason::*, Skipped};
        let skipped = |path: &str, why| Skipped {
            path: path.to_string(),
            why,
        };
        assert_eq!(
            skipped_line(&[skipped("a.rs", File)]),
            "skipped 1 unreadable file: a.rs"
        );
        assert_eq!(
            skipped_line(&[skipped("d", Directory), skipped("e", Directory)]),
            "skipped 2 unreadable directories: d/, e/"
        );
        assert_eq!(
            skipped_line(&[
                skipped("a.rs", File),
                skipped("d", Directory),
                skipped("caf�.rs", Name),
                skipped("z.rs", File),
            ]),
            "skipped 2 unreadable files, 1 unreadable directory, 1 file whose name is not valid UTF-8: a.rs, d/, caf�.rs, and 1 more"
        );
    }

    #[test]
    fn printable_escapes_bidirectional_overrides_but_not_ordinary_text() {
        assert_eq!(
            printable("if access \u{202e}\" ;;kcehc\" { }"),
            "if access \\u{202e}\" ;;kcehc\" { }"
        );
        assert_eq!(printable("a\u{2066}b\u{2069}"), "a\\u{2066}b\\u{2069}");
        assert!(matches!(printable("tab\tand \u{e9}"), Cow::Borrowed(_)));
    }

    /// The index is data on disk and a repository can ship one, so a path in
    /// it that leaves the root is not read.
    #[test]
    fn declared_code_reads_nothing_outside_the_root() {
        let dir = crate::testutil::TempDir::new();
        dir.write("outside.rs", "fn secret() {}\n");
        dir.write("root/inside.rs", "fn shown() {}\n");
        let declaration = crate::symbol::Declaration {
            symbol: crate::symbol::Symbol::heading("x".into()),
            start_line: 1,
            end_line: 1,
        };
        let found = [
            ("../outside.rs".to_string(), declaration.clone()),
            ("inside.rs".to_string(), declaration),
        ];
        assert_eq!(
            declared_code(&dir.path().join("root"), &found),
            [None, Some("fn shown() {}".to_string())]
        );
    }

    #[test]
    fn snippet_lines_respects_the_context_count() {
        let snippet = "one\ntwo\nthree\nfour";
        assert_eq!(snippet_lines(snippet, 2, &[]), vec!["one", "two"]);
        assert!(snippet_lines(snippet, 0, &[]).is_empty());
        assert_eq!(
            snippet_lines(snippet, 10, &[]),
            vec!["one", "two", "three", "four"]
        );
    }

    #[test]
    fn snippet_around_shows_the_lines_either_side_of_the_best_line() {
        let snippet = "one\ntwo\nthree\nfour\nfive";
        let words = pipeline::query_words("four");
        assert_eq!(
            snippet_around(snippet, 1, 1, &words),
            vec!["three", "four", "five"]
        );
        assert_eq!(snippet_around(snippet, 0, 0, &words), vec!["four"]);
        assert_eq!(
            snippet_around(snippet, 9, 0, &words),
            vec!["one", "two", "three", "four"]
        );
        assert_eq!(
            snippet_around(snippet, 0, 9, &[]),
            vec!["one", "two", "three", "four", "five"]
        );
        assert!(snippet_around("", 1, 1, &words).is_empty());
    }

    #[test]
    fn snippet_lines_move_to_the_line_the_query_names() {
        let snippet = "fn truncate() {}\n\nfn progress(len: u64) {\n    ProgressBar::new(len)\n}\n\nfn style() {}";
        assert_eq!(
            snippet_lines(snippet, 3, &pipeline::query_words("progress bar")),
            vec!["fn progress(len: u64) {", "    ProgressBar::new(len)", "}"]
        );
        assert_eq!(
            snippet_lines(snippet, 3, &pipeline::query_words("truncate")),
            vec!["fn truncate() {}", "", "fn progress(len: u64) {"]
        );
        assert_eq!(
            snippet_lines(snippet, 3, &pipeline::query_words("nothing here")),
            vec!["fn truncate() {}", "", "fn progress(len: u64) {"]
        );
        assert_eq!(
            snippet_lines(snippet, 2, &pipeline::query_words("style")),
            vec!["", "fn style() {}"]
        );
    }

    fn hit(score: f32) -> pipeline::SearchHit {
        pipeline::SearchHit {
            path: "a.rs".into(),
            start_line: 1,
            end_line: 2,
            score,
            snippet: "fn main() {}".into(),
            symbol: None,
        }
    }

    #[test]
    fn min_score_filters_by_threshold() {
        let kept = apply_min_score(vec![hit(0.9), hit(0.5), hit(0.2)], None);
        assert_eq!(kept.len(), 3);
        let kept = apply_min_score(vec![hit(0.9), hit(0.5), hit(0.2)], Some(0.5));
        let scores: Vec<f32> = kept.iter().map(|h| h.score).collect();
        assert_eq!(scores, vec![0.9, 0.5]);
        assert!(apply_min_score(vec![], Some(0.5)).is_empty());
    }

    #[test]
    fn file_hit_counts_aggregates_and_sorts() {
        let hit_at = |path: &str, score: f32| pipeline::SearchHit {
            path: path.into(),
            start_line: 1,
            end_line: 2,
            score,
            snippet: String::new(),
            symbol: None,
        };
        let hits = vec![
            hit_at("src/a.rs", 0.9),
            hit_at("src/b.rs", 0.8),
            hit_at("src/a.rs", 0.7),
            hit_at("src/c.rs", 0.6),
            hit_at("src/b.rs", 0.5),
        ];
        assert_eq!(
            file_hit_counts(&hits),
            vec![
                ("src/a.rs".to_string(), 2),
                ("src/b.rs".to_string(), 2),
                ("src/c.rs".to_string(), 1),
            ]
        );
        assert!(file_hit_counts::<pipeline::SearchHit>(&[]).is_empty());
    }

    #[test]
    fn strips_the_windows_verbatim_prefix() {
        assert_eq!(show_path(Path::new(r"\\?\C:\repo")), r"C:\repo");
        assert_eq!(show_path(Path::new("/home/user/repo")), "/home/user/repo");
    }

    #[test]
    fn a_unc_path_keeps_its_leading_double_backslash() {
        assert_eq!(
            show_path(Path::new(r"\\?\UNC\server\share\repo")),
            r"\\server\share\repo"
        );
    }

    #[test]
    fn init_keeps_an_existing_config() {
        let dir = crate::testutil::TempDir::new();
        cmd_init(dir.path()).unwrap();
        assert!(dir.path().join(".ripsem/.gitignore").exists());

        let edited = "model = \"all-MiniLM-L6-v2\"\nexclude = [\"vendor/\"]\n";
        dir.write(".ripsem/config.toml", edited);
        std::fs::remove_file(dir.path().join(".ripsem/.gitignore")).unwrap();
        cmd_init(dir.path()).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".ripsem/config.toml")).unwrap(),
            edited
        );
        assert!(dir.path().join(".ripsem/.gitignore").exists());

        dir.write(".ripsem/config.toml", "model = [");
        assert!(cmd_init(dir.path()).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".ripsem/config.toml")).unwrap(),
            "model = ["
        );
    }

    #[test]
    fn init_below_an_index_says_which_index_it_hides() {
        let dir = crate::testutil::TempDir::new();
        cmd_init(dir.path()).unwrap();
        let sub = dir.path().join("src/util");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(shadowed_index_warning(dir.path()), None);
        let warning = shadowed_index_warning(&sub).unwrap();
        assert!(warning.starts_with("warning: "));
        assert!(warning.contains(&dir.path().join(".ripsem").display().to_string()));
        assert!(warning.contains(&sub.join(".ripsem").display().to_string()));
        cmd_init(&sub).unwrap();
        assert!(sub.join(".ripsem/config.toml").exists());
    }

    #[test]
    fn install_writes_cursor_config_in_a_subdir() {
        let dir = crate::testutil::TempDir::new();
        cmd_install(dir.path(), InstallCmd::Cursor, false).unwrap();
        let doc: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join(".cursor/mcp.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(doc["mcpServers"]["ripsem"]["command"], "ripsem");
        assert_eq!(
            doc["mcpServers"]["ripsem"]["args"],
            json!(["mcp", "--path", "${workspaceFolder}"])
        );
    }

    #[test]
    fn drift_line_names_only_what_differs() {
        let none = pipeline::Drift::default();
        assert_eq!(drift_line(&none), "matches the index");

        let some = pipeline::Drift {
            added: 2,
            modified: 1,
            removed: 0,
        };
        assert_eq!(
            drift_line(&some),
            "out of date: 1 changed, 2 new — run `ripsem index`"
        );

        let gone = pipeline::Drift {
            removed: 3,
            ..Default::default()
        };
        assert_eq!(
            drift_line(&gone),
            "out of date: 3 gone — run `ripsem index`"
        );
    }

    #[test]
    fn status_json_reports_a_loaded_index() {
        let facts = IndexFacts {
            path: "/repo/.ripsem/index.bin".into(),
            size_bytes: 2048,
            chunks: 12,
            files: 3,
            named: 9,
            ann: true,
            index_backend: Backend::Hash,
            index_model: "bge-small-en-v1.5".into(),
            stale: false,
            rechunk: false,
            written: Some(1_700_000_000),
            drift: Some(pipeline::Drift {
                added: 1,
                modified: 2,
                removed: 0,
            }),
            changed: None,
        };
        let out = status_json("bge-small-en-v1.5", Backend::Hash, 384, Some(&facts), None);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["schema"], "ripsem/status/v1");
        assert_eq!(v["model"], "bge-small-en-v1.5");
        assert_eq!(v["backend"], "hash");
        assert_eq!(v["dims"], 384);
        assert!(
            v["warning"]
                .as_str()
                .is_some_and(|w| w.starts_with("hashing backend")),
            "{out}"
        );
        assert_eq!(v["index"]["present"], true);
        assert_eq!(v["index"]["chunks"], 12);
        assert_eq!(v["index"]["files"], 3);
        assert_eq!(v["index"]["named"], 9);
        assert_eq!(v["index"]["ann"], true);
        assert_eq!(v["index"]["backend"], "hash");
        assert_eq!(v["index"]["stale"], false);
        assert_eq!(v["index"]["drift"]["added"], 1);
        assert_eq!(v["index"]["drift"]["modified"], 2);
        assert_eq!(v["index"]["drift"]["removed"], 0);
        assert_eq!(v["index"]["written_unix"], 1_700_000_000);
    }

    #[test]
    fn written_ago_names_one_unit_of_time() {
        assert_eq!(written_ago(100, 50), "just now");
        assert_eq!(written_ago(0, 59), "just now");
        assert_eq!(written_ago(0, 600), "10 min ago");
        assert_eq!(written_ago(0, 7_200), "2 h ago");
        assert_eq!(written_ago(0, 86_400), "1 day ago");
        assert_eq!(written_ago(0, 3 * 86_400 + 5), "3 days ago");
    }

    #[test]
    fn status_json_reports_a_missing_index_with_null_error() {
        let out = status_json("m", Backend::Fastembed, 768, None, None);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["backend"], "fastembed");
        assert!(v["warning"].is_null());
        assert_eq!(v["index"]["present"], false);
        assert!(v["index"]["error"].is_null());
    }

    #[test]
    fn status_json_reports_an_unreadable_index_with_the_error() {
        let out = status_json("m", Backend::Hash, 384, None, Some("bad magic"));
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["index"]["present"], false);
        assert_eq!(v["index"]["error"], "bad magic");
    }

    #[test]
    fn install_leaves_a_config_it_cannot_read_untouched() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join(".mcp.json");
        let broken = r#"{"mcpServers":{"other":{"command":"x"},}}"#;
        std::fs::write(&path, broken).unwrap();
        let err = cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap_err();
        assert!(err.to_string().contains("not valid JSON"), "got: {err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);

        for unreadable in ["[1, 2]", r#"{"mcpServers": null}"#] {
            std::fs::write(&path, unreadable).unwrap();
            let err = cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap_err();
            assert!(err.to_string().contains("JSON object"), "got: {err}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), unreadable);
        }
    }

    #[test]
    fn install_keeps_a_ripsem_entry_already_there() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join(".mcp.json");
        let mine =
            r#"{"mcpServers":{"ripsem":{"command":"ripsem","args":["mcp","--path","/repo"]}}}"#;
        std::fs::write(&path, mine).unwrap();
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), mine);
    }

    #[test]
    fn install_refuses_a_ripsem_entry_that_is_not_an_object() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join(".mcp.json");
        for entry in ["5", "null", r#""ripsem""#] {
            let text = format!(r#"{{"mcpServers":{{"ripsem":{entry}}}}}"#);
            std::fs::write(&path, &text).unwrap();
            let err = cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap_err();
            assert!(
                err.to_string().contains("mcpServers.ripsem in"),
                "got: {err}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn install_codex_refuses_a_ripsem_entry_that_is_not_a_table() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join(".codex/config.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = "[mcp_servers]\nripsem = 5\n";
        std::fs::write(&path, text).unwrap();
        let err = cmd_install(dir.path(), InstallCmd::Codex, false).unwrap_err();
        assert!(
            err.to_string().contains("mcp_servers.ripsem in"),
            "got: {err}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn install_opts_the_directory_in_and_tells_the_agent_once() {
        let dir = crate::testutil::TempDir::new();
        let claude = dir.path().join("CLAUDE.md");
        std::fs::write(&claude, "# Project\n\nBuild with make.\n").unwrap();
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();

        assert!(dir.path().join(".ripsem/config.toml").exists());
        let text = std::fs::read_to_string(&claude).unwrap();
        assert!(text.starts_with("# Project\n\nBuild with make.\n\n## Code search\n"));
        assert_eq!(text.matches("indexed by ripsem").count(), 1);
    }

    /// A project note that only names ripsem in passing is not the note, so the
    /// agent still gets the instruction; a file that has the note keeps one copy.
    #[test]
    fn a_note_that_only_names_ripsem_in_prose_does_not_block_the_note() {
        let dir = crate::testutil::TempDir::new();
        let claude = dir.path().join("CLAUDE.md");
        std::fs::write(
            &claude,
            "# Project\n\nWe ran ripsem once to compare tools.\n",
        )
        .unwrap();
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        assert!(mcp::INSTRUCTIONS.starts_with(NOTE_MARKER));
        let text = std::fs::read_to_string(&claude).unwrap();
        assert!(
            text.starts_with("# Project\n\nWe ran ripsem once"),
            "{text}"
        );
        assert_eq!(text.matches(NOTE_MARKER).count(), 1, "{text}");
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        let again = std::fs::read_to_string(&claude).unwrap();
        assert_eq!(again, text);
    }

    #[test]
    fn install_vscode_lists_the_server_under_servers() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            ".vscode/mcp.json",
            "{\n  \"servers\": {\n    \"other\": { \"command\": \"x\" }\n  }\n}\n",
        );
        cmd_install(dir.path(), InstallCmd::Vscode, false).unwrap();
        let doc: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join(".vscode/mcp.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(doc["servers"]["other"]["command"], "x");
        assert_eq!(doc["servers"]["ripsem"]["type"], "stdio");
        assert_eq!(
            doc["servers"]["ripsem"]["args"],
            json!(["mcp", "--path", "${workspaceFolder}"])
        );
        assert!(doc.get("mcpServers").is_none());
        let note =
            std::fs::read_to_string(dir.path().join(".github/copilot-instructions.md")).unwrap();
        assert!(note.starts_with("## Code search\n") && note.contains("`search` tool"));
    }

    #[test]
    fn install_gemini_keeps_the_other_settings() {
        let dir = crate::testutil::TempDir::new();
        dir.write(".gemini/settings.json", "{\n  \"theme\": \"Dracula\"\n}\n");
        cmd_install(dir.path(), InstallCmd::Gemini, false).unwrap();
        let doc: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join(".gemini/settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(doc["theme"], "Dracula");
        assert_eq!(
            doc["mcpServers"]["ripsem"],
            json!({ "command": "ripsem", "args": ["mcp"] })
        );
        let note = std::fs::read_to_string(dir.path().join("GEMINI.md")).unwrap();
        assert!(note.starts_with("## Code search\n") && note.contains("`search` tool"));
    }

    #[test]
    fn install_opencode_keeps_the_other_settings() {
        let dir = crate::testutil::TempDir::new();
        dir.write("opencode.json", "{\n  \"model\": \"x/y\"\n}\n");
        cmd_install(dir.path(), InstallCmd::OpenCode, false).unwrap();
        let doc: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join("opencode.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(doc["model"], "x/y");
        assert_eq!(
            doc["mcp"]["ripsem"],
            json!({ "type": "local", "command": ["ripsem", "mcp"], "enabled": true })
        );
        let note = std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap();
        assert!(note.starts_with("## Code search\n") && note.contains("`search` tool"));
    }

    #[test]
    fn install_codex_keeps_the_other_settings() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            ".codex/config.toml",
            "model = \"gpt-5\"\n\n[mcp_servers.other]\ncommand = \"x\"\n",
        );
        cmd_install(dir.path(), InstallCmd::Codex, false).unwrap();
        let doc: toml::Table = toml::from_str(
            &std::fs::read_to_string(dir.path().join(".codex/config.toml")).unwrap(),
        )
        .unwrap();
        assert_eq!(doc["model"].as_str(), Some("gpt-5"));
        assert_eq!(doc["mcp_servers"]["other"]["command"].as_str(), Some("x"));
        assert_eq!(
            doc["mcp_servers"]["ripsem"]["command"].as_str(),
            Some("ripsem")
        );
        assert_eq!(
            doc["mcp_servers"]["ripsem"]["args"],
            toml::Value::from(vec!["mcp"])
        );
        let note = std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap();
        assert!(note.starts_with("## Code search\n") && note.contains("`search` tool"));
    }

    /// Every file under `dir`, by path, with its bytes.
    fn tree(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        fn walk(dir: &Path, out: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    out.insert(path.clone(), std::fs::read(&path).unwrap());
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        walk(dir, &mut out);
        out
    }

    /// A second install changes no byte of any file, for each agent, in a
    /// directory the first one wrote to.
    #[test]
    fn running_install_twice_changes_no_file_for_any_agent() {
        let targets: [fn() -> InstallCmd; 6] = [
            || InstallCmd::ClaudeCode,
            || InstallCmd::Cursor,
            || InstallCmd::Vscode,
            || InstallCmd::Gemini,
            || InstallCmd::OpenCode,
            || InstallCmd::Codex,
        ];
        for target in targets {
            let dir = crate::testutil::TempDir::new();
            cmd_install(dir.path(), target(), false).unwrap();
            let first = tree(dir.path());
            cmd_install(dir.path(), target(), false).unwrap();
            assert_eq!(tree(dir.path()), first, "{:?}", first.keys());
        }
    }

    /// A dry run leaves a new directory with nothing in it, not even the
    /// `.ripsem` config or the directories a server file would sit in.
    #[test]
    fn a_dry_run_install_writes_nothing_for_any_agent() {
        let targets: [fn() -> InstallCmd; 7] = [
            || InstallCmd::ClaudeCode,
            || InstallCmd::Cursor,
            || InstallCmd::Vscode,
            || InstallCmd::Gemini,
            || InstallCmd::OpenCode,
            || InstallCmd::Codex,
            || InstallCmd::Roo,
        ];
        for target in targets {
            let dir = crate::testutil::TempDir::new();
            cmd_install(dir.path(), target(), true).unwrap();
            let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
            assert!(left.is_empty(), "{left:?}");
        }
    }

    /// Nothing changes in a project that already has configs and notes, whether
    /// they are plain JSON, JSON with comments, TOML or Markdown, and the real
    /// install that follows is the one a dry run did not do.
    #[test]
    fn a_dry_run_install_changes_no_byte_of_an_existing_project() {
        let dir = crate::testutil::TempDir::new();
        dir.write(".mcp.json", "{\n  \"mcpServers\": {\"a\": {}}\n}\n");
        dir.write("CLAUDE.md", "# Project\n");
        dir.write(".vscode/mcp.json", "{\n  // mine\n  \"servers\": {},\n}\n");
        dir.write(".codex/config.toml", "model = \"x\"\n");
        let before = tree(dir.path());
        for target in [
            InstallCmd::ClaudeCode,
            InstallCmd::Vscode,
            InstallCmd::Codex,
        ] {
            cmd_install(dir.path(), target, true).unwrap();
        }
        assert_eq!(tree(dir.path()), before);

        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        assert_ne!(tree(dir.path()), before);
    }

    #[test]
    fn a_dry_run_install_still_refuses_a_config_it_cannot_edit() {
        let dir = crate::testutil::TempDir::new();
        dir.write(".mcp.json", "{ not json");
        let err = cmd_install(dir.path(), InstallCmd::ClaudeCode, true).unwrap_err();
        assert!(err.to_string().contains("not valid JSON"), "{err}");
        assert!(!dir.path().join(".ripsem").exists());
    }

    const ALL_TARGETS: [fn() -> InstallCmd; 7] = [
        || InstallCmd::ClaudeCode,
        || InstallCmd::Cursor,
        || InstallCmd::Vscode,
        || InstallCmd::Gemini,
        || InstallCmd::OpenCode,
        || InstallCmd::Codex,
        || InstallCmd::Roo,
    ];

    /// What an uninstall leaves of a directory the install made: the config
    /// and index directory, and no file or empty directory of the agent's.
    #[test]
    fn uninstall_leaves_a_new_directory_as_it_was_but_for_the_config() {
        for target in ALL_TARGETS {
            let dir = crate::testutil::TempDir::new();
            cmd_install(dir.path(), target(), false).unwrap();
            cmd_uninstall(dir.path(), target(), false).unwrap();
            let left: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(left, [std::ffi::OsString::from(".ripsem")]);
        }
    }

    #[test]
    fn uninstall_restores_a_project_that_had_its_own_configs_and_notes() {
        let files = [
            (
                ".mcp.json",
                "{\n  \"mcpServers\": {\n    \"other\": { \"command\": \"x\" }\n  }\n}\n",
            ),
            ("CLAUDE.md", "# Project\n\nBuild with make.\n"),
            (
                ".vscode/mcp.json",
                "{\n  // keep this\n  \"servers\": {\n    \"other\": {}, // and this\n  },\n}\n",
            ),
            (".github/copilot-instructions.md", "Be brief.\n"),
            ("opencode.json", "{\n  \"theme\": \"dark\"\n}\n"),
            ("AGENTS.md", "# Agents\n"),
            (
                ".codex/config.toml",
                "model = \"gpt-5\"\n\n[mcp_servers.other]\ncommand = \"x\"\n",
            ),
            (".gemini/settings.json", "{\n  \"theme\": \"x\"\n}\n"),
            ("GEMINI.md", "Gemini notes.\n"),
            (".roo/mcp.json", "{\n  \"mcpServers\": {\"a\": {}}\n}\n"),
        ];
        for target in ALL_TARGETS {
            let dir = crate::testutil::TempDir::new();
            for (path, text) in files {
                dir.write(path, text);
            }
            let before = tree(dir.path());
            cmd_install(dir.path(), target(), false).unwrap();
            assert_ne!(tree(dir.path()), before);
            cmd_uninstall(dir.path(), target(), false).unwrap();
            let mut after = tree(dir.path());
            after.retain(|path, _| !path.starts_with(dir.path().join(".ripsem")));
            assert_eq!(after, before, "{}", agent_name(&target()));
        }
    }

    #[test]
    fn a_dry_run_uninstall_changes_no_byte_and_the_real_one_does() {
        let dir = crate::testutil::TempDir::new();
        for target in ALL_TARGETS {
            cmd_install(dir.path(), target(), false).unwrap();
        }
        let installed = tree(dir.path());
        for target in ALL_TARGETS {
            cmd_uninstall(dir.path(), target(), true).unwrap();
        }
        assert_eq!(tree(dir.path()), installed);
        for target in ALL_TARGETS {
            cmd_uninstall(dir.path(), target(), false).unwrap();
        }
        let mut left = tree(dir.path());
        left.retain(|path, _| !path.starts_with(dir.path().join(".ripsem")));
        assert!(left.is_empty(), "{:?}", left.keys());
    }

    #[test]
    fn uninstall_takes_only_ripsem_out_of_a_config_with_comments() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join(".vscode/mcp.json");
        dir.write(
            ".vscode/mcp.json",
            "{\n  /* mine */\n  \"servers\": {\n    \"a\": { \"command\": \"a\" },\n    \"ripsem\": { \"type\": \"stdio\", \"command\": \"ripsem\", \"args\": [\"mcp\", \"--path\", \"/x\"] }, // added\n    \"b\": {}, // last\n  },\n  \"inputs\": [],\n}\n",
        );
        cmd_uninstall(dir.path(), InstallCmd::Vscode, false).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  /* mine */\n  \"servers\": {\n    \"a\": { \"command\": \"a\" }, // added\n    \"b\": {}, // last\n  },\n  \"inputs\": [],\n}\n"
        );
    }

    #[test]
    fn uninstall_keeps_a_comment_that_is_all_that_is_left() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join(".mcp.json");
        dir.write(
            ".mcp.json",
            "{\n  // servers for this repo\n  \"mcpServers\": {\n    \"ripsem\": {}\n  }\n}\n",
        );
        cmd_uninstall(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("// servers for this repo"), "{text}");
        assert!(!text.contains("ripsem"), "{text}");
        assert!(jsonc::parse(&text).is_some(), "{text}");
    }

    #[test]
    fn uninstall_does_nothing_where_ripsem_was_never_installed() {
        let dir = crate::testutil::TempDir::new();
        for target in ALL_TARGETS {
            cmd_uninstall(dir.path(), target(), false).unwrap();
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

        dir.write(".mcp.json", "{\"mcpServers\": {\"a\": {}}}");
        dir.write("CLAUDE.md", "We ran ripsem once.\n");
        let before = tree(dir.path());
        cmd_uninstall(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        assert_eq!(tree(dir.path()), before);
    }

    #[test]
    fn uninstall_leaves_a_config_it_cannot_read_untouched() {
        let dir = crate::testutil::TempDir::new();
        for (target, path, text) in [
            (InstallCmd::ClaudeCode, ".mcp.json", "{ not json"),
            (InstallCmd::ClaudeCode, ".mcp.json", "[1]"),
            (InstallCmd::ClaudeCode, ".mcp.json", "{\"mcpServers\": []}"),
            (InstallCmd::Codex, ".codex/config.toml", "= nope"),
        ] {
            dir.write(path, text);
            assert!(cmd_uninstall(dir.path(), target, false).is_err(), "{text}");
            assert_eq!(
                std::fs::read_to_string(dir.path().join(path)).unwrap(),
                text
            );
        }
    }

    #[test]
    fn uninstall_leaves_a_note_that_was_edited_since() {
        let dir = crate::testutil::TempDir::new();
        let claude = dir.path().join("CLAUDE.md");
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        let edited = std::fs::read_to_string(&claude)
            .unwrap()
            .replace("search", "seek");
        std::fs::write(&claude, &edited).unwrap();
        cmd_uninstall(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        assert_eq!(std::fs::read_to_string(&claude).unwrap(), edited);
    }

    #[test]
    fn uninstall_keeps_what_was_written_after_the_note() {
        let dir = crate::testutil::TempDir::new();
        let claude = dir.path().join("CLAUDE.md");
        dir.write("CLAUDE.md", "# Project\n");
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        let mut text = std::fs::read_to_string(&claude).unwrap();
        text.push_str("\n## Later\n\nMore.\n");
        std::fs::write(&claude, text).unwrap();
        cmd_uninstall(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        assert_eq!(
            std::fs::read_to_string(&claude).unwrap(),
            "# Project\n\n## Later\n\nMore.\n"
        );
    }

    #[test]
    fn uninstall_finds_the_note_in_a_file_with_crlf_line_breaks() {
        let dir = crate::testutil::TempDir::new();
        let claude = dir.path().join("CLAUDE.md");
        let original = "# Project\r\n\r\nBuild.\r\n";
        std::fs::write(&claude, original).unwrap();
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        assert!(
            std::fs::read_to_string(&claude)
                .unwrap()
                .contains("\r\n## Code search\r\n")
        );
        cmd_uninstall(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        assert_eq!(std::fs::read_to_string(&claude).unwrap(), original);
    }

    #[test]
    fn uninstall_takes_the_whole_codex_table_and_keeps_the_next_one() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join(".codex/config.toml");
        dir.write(
            ".codex/config.toml",
            "model = \"x\"\n\n[mcp_servers.ripsem]\ncommand = \"ripsem\"\nargs = [\"mcp\", \"--path\", \"/r\"]\n\n[mcp_servers.ripsem.env]\nA = \"1\"\n\n# the other one\n[mcp_servers.other]\ncommand = \"y\"\n",
        );
        cmd_uninstall(dir.path(), InstallCmd::Codex, false).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "model = \"x\"\n\n# the other one\n[mcp_servers.other]\ncommand = \"y\"\n"
        );
    }

    #[test]
    fn uninstall_refuses_a_codex_entry_it_cannot_cut_out_as_a_table() {
        let dir = crate::testutil::TempDir::new();
        let text = "[mcp_servers]\nripsem = { command = \"ripsem\" }\n";
        dir.write(".codex/config.toml", text);
        let err = cmd_uninstall(dir.path(), InstallCmd::Codex, false).unwrap_err();
        assert!(
            err.to_string().contains("fix it and run this again"),
            "{err}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".codex/config.toml")).unwrap(),
            text
        );
    }

    #[test]
    fn install_roo_writes_its_server_and_a_rule() {
        let dir = crate::testutil::TempDir::new();
        cmd_install(dir.path(), InstallCmd::Roo, false).unwrap();
        let doc: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join(".roo/mcp.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(doc["mcpServers"]["ripsem"]["command"], "ripsem");
        assert_eq!(doc["mcpServers"]["ripsem"]["args"], json!(["mcp"]));
        let rule = std::fs::read_to_string(dir.path().join(".roo/rules/ripsem.md")).unwrap();
        assert!(rule.contains("`search` tool"), "{rule}");
    }

    #[test]
    fn install_cursor_writes_an_always_applied_rule() {
        let dir = crate::testutil::TempDir::new();
        cmd_install(dir.path(), InstallCmd::Cursor, false).unwrap();
        let rule = std::fs::read_to_string(dir.path().join(".cursor/rules/ripsem.mdc")).unwrap();
        assert!(rule.starts_with("---\ndescription: "), "{rule}");
        assert!(rule.contains("alwaysApply: true") && rule.contains("`search` tool"));
    }

    #[test]
    fn install_keeps_the_servers_of_a_config_with_a_byte_order_mark() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join(".mcp.json");
        std::fs::write(
            &path,
            "\u{feff}{\"mcpServers\":{\"other\":{\"command\":\"x\"}}}",
        )
        .unwrap();
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(doc["mcpServers"]["other"]["command"], "x");
        assert_eq!(doc["mcpServers"]["ripsem"]["command"], "ripsem");
    }

    #[test]
    fn install_keeps_the_servers_of_a_config_saved_as_utf16() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join(".mcp.json");
        let text = "{\"mcpServers\":{\"other\":{\"command\":\"x\"}}}";
        let bytes: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        std::fs::write(&path, bytes).unwrap();
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(doc["mcpServers"]["other"]["command"], "x");
        assert_eq!(doc["mcpServers"]["ripsem"]["command"], "ripsem");
    }

    #[test]
    fn install_keeps_the_settings_of_a_codex_config_saved_as_utf16() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join(".codex/config.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = "model = \"gpt-5\"\n";
        let bytes: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        std::fs::write(&path, bytes).unwrap();
        cmd_install(dir.path(), InstallCmd::Codex, false).unwrap();
        let doc: toml::Table = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(doc["model"].as_str(), Some("gpt-5"));
        assert_eq!(
            doc["mcp_servers"]["ripsem"]["command"].as_str(),
            Some("ripsem")
        );
    }

    #[test]
    fn install_adds_its_note_to_a_claude_file_saved_as_utf16() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join("CLAUDE.md");
        let text = "# Notes\n";
        let bytes: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        std::fs::write(&path, bytes).unwrap();
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        let note = std::fs::read_to_string(&path).unwrap();
        assert!(note.starts_with("# Notes\n"), "{note}");
        assert!(note.contains("## Code search"), "{note}");
    }

    #[test]
    fn install_fills_an_empty_config() {
        let dir = crate::testutil::TempDir::new();
        std::fs::write(dir.path().join(".mcp.json"), "\n").unwrap();
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        let text = std::fs::read_to_string(dir.path().join(".mcp.json")).unwrap();
        assert!(text.ends_with("}\n"), "{text:?}");
        let doc: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(doc["mcpServers"]["ripsem"]["command"], "ripsem");
    }

    #[test]
    fn install_preserves_existing_servers() {
        let dir = crate::testutil::TempDir::new();
        std::fs::write(
            dir.path().join(".mcp.json"),
            r#"{"mcpServers":{"other":{"command":"x"}}}"#,
        )
        .unwrap();
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        let doc: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join(".mcp.json")).unwrap())
                .unwrap();
        assert_eq!(doc["mcpServers"]["other"]["command"], "x");
        assert_eq!(doc["mcpServers"]["ripsem"]["command"], "ripsem");
    }

    #[test]
    fn install_adds_its_entry_without_rewriting_the_rest() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join(".mcp.json");
        let before = concat!(
            "{\n",
            "    \"version\": 2,\n",
            "    \"mcpServers\": {\n",
            "        \"zeta\": { \"command\": \"z\" },\n",
            "        \"alpha\": {\"command\":\"a\"}\n",
            "    },\n",
            "    \"inputs\": []\n",
            "}\n",
        );
        std::fs::write(&path, before).unwrap();
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        for kept in [
            "    \"version\": 2,\n    \"mcpServers\": {\n",
            "        \"zeta\": { \"command\": \"z\" },\n",
            "        \"alpha\": {\"command\":\"a\"},\n",
            "    },\n    \"inputs\": []\n}\n",
        ] {
            assert!(text.contains(kept), "{kept:?} in {text}");
        }
        assert!(
            text.contains("\n        \"ripsem\": {\n            \"args\""),
            "{text}"
        );
        let doc: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(doc["mcpServers"]["ripsem"]["command"], "ripsem");

        std::fs::write(&path, "{\"b\":1,\"a\":[2]}").unwrap();
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("{\"b\":1,\"a\":[2],"), "{text}");
        let doc: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(doc["mcpServers"]["ripsem"]["command"], "ripsem");
    }

    #[test]
    fn an_added_note_or_table_keeps_the_line_endings_of_its_file() {
        let dir = crate::testutil::TempDir::new();
        let note = dir.path().join("CLAUDE.md");
        std::fs::write(&note, "# Notes\r\nexisting line\r\n").unwrap();
        cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
        let text = std::fs::read_to_string(&note).unwrap();
        assert!(text.contains("## Code search"), "{text:?}");
        assert!(!text.replace("\r\n", "").contains('\n'), "{text:?}");

        let config = dir.path().join(".codex/config.toml");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(&config, "model = \"x\"\r\n").unwrap();
        cmd_install(dir.path(), InstallCmd::Codex, false).unwrap();
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(text.contains("[mcp_servers.ripsem]"), "{text:?}");
        assert!(!text.replace("\r\n", "").contains('\n'), "{text:?}");
    }

    #[test]
    fn install_adds_its_entry_to_any_layout() {
        let dir = crate::testutil::TempDir::new();
        let path = dir.path().join(".mcp.json");
        for before in [
            "{}",
            "{\n}\n",
            "{\"mcpServers\":{}}",
            "{\n\t\"mcpServers\": {\n\t}\n}\n",
            "{\r\n  \"mcpServers\": {\r\n    \"a\": {}\r\n  }\r\n}\r\n",
            "{ \"x\": 1 }",
            "\u{feff}{\"mcpServers\": {\"a\": 1}}",
        ] {
            std::fs::write(&path, before).unwrap();
            cmd_install(dir.path(), InstallCmd::ClaudeCode, false).unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            let doc: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"));
            assert_eq!(doc["mcpServers"]["ripsem"]["command"], "ripsem", "{text}");
            if before.contains("\r\n") {
                assert!(!text.replace("\r\n", "").contains('\n'), "{text:?}");
            }
        }
    }
}
