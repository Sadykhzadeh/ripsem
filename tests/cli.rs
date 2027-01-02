use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("ripsem-cli-{}-{}", std::process::id(), n));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn write(&self, rel: &str, contents: &str) {
        let target = self.path.join(rel);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, contents).unwrap();
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// The command for `ripsem` without the `RIPSEM_` variables of the shell that
/// runs the tests, so a setting exported there cannot change what they check.
/// A test that needs one sets it after this.
fn ripsem_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ripsem"));
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("RIPSEM_") {
            command.env_remove(key);
        }
    }
    command
}

fn ripsem(cwd: &Path, args: &[&str]) -> Output {
    ripsem_command()
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap()
}

fn ripsem_with_stdin(cwd: &Path, args: &[&str], input: &str) -> Output {
    let mut child = ripsem_command()
        .args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn an_error_quoting_the_config_shows_no_control_character() {
    let dir = TempDir::new();
    dir.write(
        ".ripsem/config.toml",
        "model = \"\\u001b]52;c;ZXZpbA==\\u0007\"\n",
    );
    let out = ripsem(&dir.path, &["status"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!err.contains(['\u{1b}', '\u{7}']), "{err:?}");
    assert!(err.contains("\\u{1b}"), "{err}");
    assert!(err.contains("is not in the catalogue"), "{err}");
}

#[test]
fn commands_find_the_index_from_a_subdirectory() {
    let dir = TempDir::new();
    dir.write(
        "src/deep/auth.rs",
        "fn authenticate(user) { verify password }",
    );
    assert!(ripsem(&dir.path, &["init"]).status.success());
    assert!(
        ripsem(&dir.path, &["model", "backend", "hash"])
            .status
            .success()
    );
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let below = dir.path.join("src/deep");
    let found = ripsem(&below, &["search", "verify password", "--json"]);
    assert!(
        found.status.success(),
        "{}",
        String::from_utf8_lossy(&found.stderr)
    );
    assert!(stdout(&found).contains("src/deep/auth.rs"));

    let status = ripsem(&below, &["status"]);
    assert!(stdout(&status).contains("chunks:"), "{}", stdout(&status));
    assert!(!below.join(".ripsem").exists());
}

/// `outline --vimgrep` prints `path:line:column:text` for an editor's quickfix
/// list, and `-q` exits by whether the file has a declaration, as `symbol` does.
#[cfg(feature = "treesitter")]
#[test]
fn outline_takes_vimgrep_and_quiet_as_symbol_does() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "fn verify(p: &str) -> bool {\n    !p.is_empty()\n}\n\nimpl Session {\n    fn refresh(&mut self) {}\n}\n",
    );
    dir.write("src/notes.rs", "// only a comment\n");
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let vim = ripsem(&dir.path, &["outline", "src/auth.rs", "--vimgrep"]);
    assert!(vim.status.success(), "{}", stderr(&vim));
    assert_eq!(
        stdout(&vim),
        "src/auth.rs:1:4:fn verify\nsrc/auth.rs:5:6:impl Session\nsrc/auth.rs:6:8:fn Session::refresh\n"
    );

    let some = ripsem(&dir.path, &["outline", "src/auth.rs", "-q"]);
    assert_eq!(some.status.code(), Some(0), "{}", stderr(&some));
    assert_eq!(stdout(&some), "");
    let none = ripsem(&dir.path, &["outline", "src/notes.rs", "--quiet"]);
    assert_eq!(none.status.code(), Some(1), "{}", stderr(&none));
    assert_eq!(stdout(&none), "");
    let silent = ripsem(&dir.path, &["outline", "src/notes.rs", "--vimgrep"]);
    assert!(silent.status.success(), "{}", stderr(&silent));
    assert_eq!(stdout(&silent), "");

    for other in [
        &["--json", "-q"][..],
        &["--json", "--vimgrep"],
        &["-q", "--vimgrep"],
    ] {
        let mut args = vec!["outline", "src/auth.rs"];
        args.extend(other);
        assert_eq!(ripsem(&dir.path, &args).status.code(), Some(2), "{other:?}");
    }
}

#[test]
fn outline_of_a_markdown_file_lists_its_headings() {
    let dir = TempDir::new();
    dir.write(
        "docs/guide.md",
        "# Guide\n\nIntro.\n\n## Install\n\nRun it.\n\n```\n# not a heading\n```\n",
    );
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let out = ripsem(&dir.path, &["outline", "docs/guide.md"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out), "1-11  heading Guide\n5-11  heading Install\n");
}

#[test]
fn similar_refuses_a_place_with_a_colon_and_no_line() {
    let dir = TempDir::new();
    dir.write("src/x.rs", "fn one() {}\n");
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let out = ripsem(&dir.path, &["similar", "src/x.rs:"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("malformed"), "{}", stderr(&out));
}

#[test]
fn outline_of_a_markdown_file_finds_it_in_another_case_only_where_the_filesystem_does() {
    let dir = TempDir::new();
    dir.write("docs/guide.md", "# Guide\n\nIntro.\n");
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let folds = cfg!(any(windows, target_os = "macos"));
    let out = ripsem(&dir.path, &["outline", "docs/GUIDE.md"]);
    assert_eq!(out.status.success(), folds, "{}", stderr(&out));
    if folds {
        assert_eq!(stdout(&out), "1-3  heading Guide\n");
    }
}

#[cfg(feature = "treesitter")]
#[test]
fn outline_and_similar_find_a_file_named_in_another_case_only_where_the_filesystem_does() {
    let dir = TempDir::new();
    dir.write(
        "src/Auth.rs",
        "fn verify(p: &str) -> bool {\n    !p.is_empty()\n}\n",
    );
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let folds = cfg!(any(windows, target_os = "macos"));
    let out = ripsem(&dir.path, &["outline", "src/auth.rs"]);
    assert_eq!(out.status.success(), folds, "{}", stderr(&out));
    if folds {
        assert_eq!(stdout(&out), "1-3  fn verify\n");
    }
    let similar = ripsem(&dir.path, &["similar", "src/auth.rs:1"]);
    assert_eq!(similar.status.success(), folds, "{}", stderr(&similar));
}

#[test]
#[cfg(feature = "treesitter")]
fn a_file_with_only_carriage_returns_is_numbered_by_them() {
    let dir = TempDir::new();
    dir.write(
        "src/old.rs",
        "fn first_one() {}\rfn second_one() {\r    second_helper();\r}\rfn third_one() {}\r",
    );
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let out = ripsem(&dir.path, &["outline", "src/old.rs"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        "1-1  fn first_one\n2-4  fn second_one\n5-5  fn third_one\n"
    );
}

#[test]
#[cfg(feature = "treesitter")]
fn a_doc_comment_hit_past_the_first_shows_its_code_not_its_prose() {
    let dir = TempDir::new();
    for name in ["a", "b", "c", "d", "e"] {
        dir.write(
            &format!("src/{name}.rs"),
            &format!("// menu of the place\nfn {name}_target() {{}}\n"),
        );
    }
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let found = ripsem(&dir.path, &["search", "menu", "--json"]);
    assert!(found.status.success(), "{}", stderr(&found));
    let hits: serde_json::Value = serde_json::from_str(&stdout(&found)).unwrap();
    let hits = hits.as_array().unwrap();
    assert_eq!(hits.len(), 5, "{}", stdout(&found));
    for hit in hits {
        let snippet = hit["snippet"].as_str().unwrap();
        assert!(snippet.starts_with("fn "), "{hit}");
    }
}

#[test]
#[cfg(feature = "treesitter")]
fn similar_takes_a_place_with_a_column_as_compilers_and_grep_print_it() {
    let dir = TempDir::new();
    dir.write("src/a.rs", "fn one() {}\nfn two() {}\n");
    dir.write("src/b.rs", "fn one() {}\nfn two() {}\n");
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let by_line = ripsem(&dir.path, &["similar", "src/a.rs:2"]);
    assert!(by_line.status.success(), "{}", stderr(&by_line));
    let by_column = ripsem(&dir.path, &["similar", "src/a.rs:2:5"]);
    assert!(by_column.status.success(), "{}", stderr(&by_column));
    assert_eq!(stdout(&by_column), stdout(&by_line));
}

/// A line that only closes a declaration is read as that declaration: its
/// places are the nearest to the whole declaration, and none of them overlaps
/// it in the file the line is in.
#[cfg(feature = "treesitter")]
#[test]
fn similar_of_a_closing_brace_is_its_innermost_declaration_and_leaves_it_out() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "pub struct Session {\n    token: String,\n}\n\nimpl Session {\n    pub fn refresh(&mut self, token: &str) -> bool {\n        self.token = token.to_string();\n        token.len() > 8\n    }\n\n    pub fn expired(&self) -> bool {\n        self.token.is_empty()\n    }\n}\n",
    );
    dir.write(
        "src/cache.rs",
        "pub struct Cache {\n    items: Vec<String>,\n}\n\nimpl Cache {\n    pub fn renew(&mut self, token: &str) -> bool {\n        self.items.push(token.to_string());\n        token.len() > 8\n    }\n}\n",
    );
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let closing = ripsem(&dir.path, &["similar", "src/auth.rs:14", "--json"]);
    assert!(closing.status.success(), "{}", stderr(&closing));
    let rows: Vec<serde_json::Value> = serde_json::from_str(&stdout(&closing)).unwrap();
    assert!(!rows.is_empty(), "{}", stdout(&closing));
    assert!(rows.iter().any(|r| r["path"] == "src/cache.rs"), "{rows:?}");
    for row in rows.iter().filter(|r| r["path"] == "src/auth.rs") {
        let (start, end) = (row["start_line"].as_u64(), row["end_line"].as_u64());
        assert!(
            end.unwrap() < 5 || start.unwrap() > 14,
            "a place of the impl itself: {row}"
        );
    }
}

/// A name that is not a path is looked up as `symbol` looks it up: one
/// declaration gives its span, several are listed for the user to pick from,
/// and none is the error for a path the index does not hold.
#[cfg(feature = "treesitter")]
#[test]
fn similar_takes_a_symbol_name_as_symbol_finds_it() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "pub struct Session {\n    token: String,\n}\n\nimpl Session {\n    pub fn refresh(&mut self, token: &str) -> bool {\n        self.token = token.to_string();\n        token.len() > 8\n    }\n\n    pub fn expired(&self) -> bool {\n        self.token.is_empty()\n    }\n}\n",
    );
    dir.write(
        "src/cache.rs",
        "pub struct Cache {\n    items: Vec<String>,\n}\n\nimpl Cache {\n    pub fn refresh(&mut self, token: &str) -> bool {\n        self.items.push(token.to_string());\n        token.len() > 8\n    }\n}\n",
    );
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let by_qualified = ripsem(&dir.path, &["similar", "Session::refresh"]);
    assert!(by_qualified.status.success(), "{}", stderr(&by_qualified));
    let by_span = ripsem(&dir.path, &["similar", "src/auth.rs:6-9"]);
    assert!(by_span.status.success(), "{}", stderr(&by_span));
    assert_eq!(stdout(&by_qualified), stdout(&by_span));

    let several = ripsem(&dir.path, &["similar", "refresh"]);
    assert!(!several.status.success(), "{}", stdout(&several));
    let message = stderr(&several);
    assert!(message.contains("declared 2 times"), "{message}");
    assert!(message.contains("src/auth.rs:6"), "{message}");
    assert!(message.contains("src/cache.rs:6"), "{message}");

    let none = ripsem(&dir.path, &["similar", "nothing_declared_here"]);
    assert!(!none.status.success(), "{}", stdout(&none));
    assert!(
        stderr(&none).contains("is not in the index"),
        "{}",
        stderr(&none)
    );
}

#[cfg(feature = "treesitter")]
#[test]
fn similar_lists_the_first_places_of_a_common_name_and_counts_the_rest() {
    let dir = TempDir::new();
    for i in 0..23 {
        dir.write(&format!("src/m{i:02}.rs"), "pub fn new() {}\n");
    }
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let out = ripsem(&dir.path, &["similar", "new"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    let message = stderr(&out);
    assert!(message.contains("declared 23 times"), "{message}");
    assert!(message.contains("src/m19.rs:1  fn new\n"), "{message}");
    assert!(!message.contains("src/m20.rs"), "{message}");
    assert!(
        message.contains("and 3 more; `ripsem symbol new` lists them"),
        "{message}"
    );
}

#[cfg(all(feature = "treesitter", windows))]
#[test]
fn similar_takes_a_windows_path_with_backslashes_as_the_forward_one() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "pub struct Session {\n    token: String,\n}\n\nimpl Session {\n    pub fn refresh(&mut self, token: &str) -> bool {\n        self.token = token.to_string();\n        token.len() > 8\n    }\n}\n",
    );
    dir.write(
        "src/cache.rs",
        "pub struct Cache {\n    items: Vec<String>,\n}\n\nimpl Cache {\n    pub fn renew(&mut self, token: &str) -> bool {\n        self.items.push(token.to_string());\n        token.len() > 8\n    }\n}\n",
    );
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let forward = ripsem(&dir.path, &["similar", "src/auth.rs:7"]);
    assert!(forward.status.success(), "{}", stderr(&forward));
    let backward = ripsem(&dir.path, &["similar", "src\\auth.rs:7"]);
    assert!(backward.status.success(), "{}", stderr(&backward));
    assert_eq!(stdout(&backward), stdout(&forward));
}

#[cfg(feature = "treesitter")]
#[test]
fn outline_lists_the_declarations_of_a_file_in_order() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "fn verify(p: &str) -> bool {\n    !p.is_empty()\n}\n\nstruct Session {\n    id: u32,\n}\n\nimpl Session {\n    fn refresh(&mut self) {\n        self.id += 1;\n    }\n}\n",
    );
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let out = ripsem(&dir.path, &["outline", "src/auth.rs"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        "1-3  fn verify\n5-7  struct Session\n9-13  impl Session\n10-12  fn Session::refresh\n"
    );

    let below = dir.path.join("src");
    let from_below = ripsem(&below, &["outline", "auth.rs"]);
    assert_eq!(stdout(&from_below), stdout(&out));

    let dir_out = ripsem(&dir.path, &["outline", "src"]);
    assert!(!dir_out.status.success());
    assert!(
        stderr(&dir_out).contains("takes a file"),
        "{}",
        stderr(&dir_out)
    );

    let missing = ripsem(&dir.path, &["outline", "src/nope.rs"]);
    assert!(!missing.status.success());
    assert!(
        stderr(&missing).contains("not in the index"),
        "{}",
        stderr(&missing)
    );

    let ranged = ripsem(&dir.path, &["outline", "src/auth.rs:9-13"]);
    assert_eq!(ranged.status.code(), Some(1));
    assert!(
        stderr(&ranged).contains("run `ripsem outline src/auth.rs`"),
        "{}",
        stderr(&ranged)
    );

    let blank = ripsem(&dir.path, &["outline", " "]);
    assert_eq!(blank.status.code(), Some(1));
    assert!(
        stderr(&blank).contains("the file name is empty"),
        "{}",
        stderr(&blank)
    );
}

#[cfg(feature = "treesitter")]
#[test]
fn outline_lists_a_container_before_a_member_that_starts_on_its_line() {
    let dir = TempDir::new();
    dir.write(
        "src/a.rs",
        "mod m { pub fn deep() {} }\nstruct S;\nimpl S { fn a(&self) {}\n    fn b(&self) {}\n}\n",
    );
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let out = ripsem(&dir.path, &["outline", "src/a.rs"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        "1-1  mod m\n1-1  fn m::deep\n2-2  struct S\n3-5  impl S\n3-3  fn S::a\n4-4  fn S::b\n"
    );
}

#[test]
fn an_explicit_path_is_used_as_given() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn authenticate(user) { verify password }");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    ripsem(&dir.path, &["index"]);

    let below = dir.path.join("src");
    let nested = below.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    let out = ripsem(
        &nested,
        &["--path", below.to_str().unwrap(), "search", "verify"],
    );
    assert!(!out.status.success());
}

#[test]
fn init_makes_the_current_directory_a_root_even_inside_another() {
    let dir = TempDir::new();
    dir.write("inner/lib.rs", "fn main() {}");
    assert!(ripsem(&dir.path, &["init"]).status.success());

    let inner = dir.path.join("inner");
    assert!(ripsem(&inner, &["init"]).status.success());
    assert!(inner.join(".ripsem/config.toml").exists());
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn every_command_says_when_search_matches_words_not_meaning() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn authenticate(user) { verify password }");
    let warned = |output: &Output| stderr(output).contains("warning: hashing backend");

    // `init` writes the build's default backend, which is hashing only in a
    // build without the model.
    let init = ripsem(&dir.path, &["init"]);
    assert!(init.status.success());
    assert_eq!(warned(&init), cfg!(not(feature = "fastembed")));
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(warned(&ripsem(&dir.path, &["index"])));
    assert!(warned(&ripsem(&dir.path, &["search", "verify"])));
    let json = ripsem(&dir.path, &["search", "verify", "--json"]);
    assert!(warned(&json));
    assert!(stdout(&json).trim_start().starts_with('['));
    assert!(warned(&ripsem(&dir.path, &["status"])));
    let status = ripsem(&dir.path, &["status", "--json"]);
    assert!(stdout(&status).contains("\"warning\": \"hashing backend"));

    ripsem(&dir.path, &["model", "backend", "fastembed"]);
    let status = ripsem(&dir.path, &["status"]);
    assert!(!stderr(&status).contains("warning"), "{}", stderr(&status));
    assert!(stdout(&ripsem(&dir.path, &["status", "--json"])).contains("\"warning\": null"));
}

fn git(cwd: &Path, args: &[&str]) -> String {
    // The user's global excludes could hide `.ripsem` and pass this for them.
    let excludes = cwd.join("no-global-excludes");
    let out = Command::new("git")
        .arg("-c")
        .arg(format!("core.excludesFile={}", excludes.display()))
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git is needed for this test");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    stdout(&out)
}

#[test]
fn git_sees_the_config_but_not_the_index() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn authenticate(user) { verify password }");
    git(&dir.path, &["init", "-q"]);
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());
    assert!(dir.path.join(".ripsem/index.bin").exists());

    let untracked = git(
        &dir.path,
        &["status", "--porcelain", "--untracked-files=all"],
    );
    assert_eq!(
        untracked.lines().collect::<Vec<_>>(),
        [
            "?? .ripsem/.gitignore",
            "?? .ripsem/config.toml",
            "?? src/auth.rs"
        ]
    );
}

/// Runs `ripsem mcp` in `dir` over stdio with each line as one message, and
/// returns the responses the server wrote, one per line.
fn mcp_over_stdio(dir: &Path, messages: &[&str]) -> Vec<serde_json::Value> {
    use std::io::Write;
    use std::process::Stdio;

    let mut server = ripsem_command()
        .arg("mcp")
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = server.stdin.take().unwrap();
    for line in messages {
        writeln!(stdin, "{line}").unwrap();
    }
    drop(stdin);
    let output = server.wait_with_output().unwrap();
    assert!(output.status.success());
    stdout(&output)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The responses of a server in `dir` to each message in turn. A request that
/// arrives while the server makes its first pass over the tree is told to try
/// again, and is sent again.
#[cfg(feature = "treesitter")]
fn mcp_once_indexed(dir: &Path, messages: &[&str]) -> Vec<serde_json::Value> {
    let mut server = McpServer::start(dir);
    messages
        .iter()
        .map(|message| {
            for _ in 0..200 {
                let response = server.request(message);
                if !tool_text(&response).contains("being built") {
                    return response;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("the index was never ready");
        })
        .collect()
}

/// A `ripsem mcp` server that stays up between requests, so a file can change
/// while its session is open.
struct McpServer {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

impl McpServer {
    fn start(dir: &Path) -> Self {
        use std::process::Stdio;

        let mut child = ripsem_command()
            .arg("mcp")
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
        }
    }

    /// Sends one message and returns the response line the server writes for it.
    fn request(&mut self, message: &str) -> serde_json::Value {
        use std::io::BufRead;

        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The text of a tool result, as the agent reads it.
fn tool_text(response: &serde_json::Value) -> String {
    response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// A repository with one indexed file, for the MCP tests that search it.
fn indexed_repository() -> TempDir {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn authenticate(user) { verify password }");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());
    dir
}

/// Two files that do the same check, indexed with the hashing backend.
fn repository_with_a_copied_check() -> TempDir {
    let dir = TempDir::new();
    dir.write(
        "src/login.rs",
        "fn login(user: &str, pass: &str) -> bool {\n    verify_password(user, pass)\n}\n",
    );
    dir.write(
        "src/signup.rs",
        "fn signup(user: &str, pass: &str) -> bool {\n    verify_password(user, pass)\n}\n",
    );
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());
    dir
}

/// The place nearest to a function's lines is the copy of it elsewhere, and the
/// function's own lines are not reported back.
#[test]
fn find_similar_reports_the_copy_of_a_place_over_stdio() {
    let dir = repository_with_a_copied_check();
    let responses = mcp_over_stdio(
        &dir.path,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"find_similar","arguments":{"path":"src/login.rs","line":1,"end_line":3}}}"#,
        ],
    );
    let tool = &responses[1]["result"]["tools"][1];
    assert_eq!(tool["name"], "find_similar");
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    assert_eq!(tool["annotations"]["openWorldHint"], false);
    assert_eq!(tool["title"], "Find similar code");
    assert!(tool["outputSchema"].is_object());

    let result = &responses[2]["result"];
    assert_eq!(result["isError"], false, "{result}");
    let hits = result["structuredContent"]["hits"].as_array().unwrap();
    assert!(!hits.is_empty());
    assert!(
        hits.iter().all(|h| h["path"] == "src/signup.rs"),
        "{hits:?}"
    );
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("src/signup.rs:")
    );
}

/// `--in` may be given again: a hit counts under any of the directories, in
/// `search`, `similar` and `symbol`, and so does a list in the MCP `path`
/// of `search` and `symbol` and `within` of `find_similar`. One `--in` is as before.
#[cfg(feature = "treesitter")]
#[test]
fn in_can_be_repeated_and_the_mcp_fields_take_a_list() {
    let dir = TempDir::new();
    for d in ["a", "b", "c"] {
        dir.write(
            &format!("{d}/x.rs"),
            "fn shared(user: &str) -> bool {\n    verify_password(user)\n}\n",
        );
    }
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());
    let files = |args: &[&str]| {
        let out = ripsem(&dir.path, args);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        let mut files: Vec<String> = stdout(&out).lines().map(str::to_string).collect();
        files.sort();
        files
    };
    for command in [
        &["search", "verify_password", "-l"][..],
        &["symbol", "shared", "-l"][..],
        &["similar", "c/x.rs", "-l"][..],
    ] {
        let with = |ins: &[&str]| {
            let mut args = command.to_vec();
            for i in ins {
                args.extend(["--in", i]);
            }
            files(&args)
        };
        let one = with(&["a"]);
        assert_eq!(one, ["a/x.rs"], "{command:?}");
        let two = with(&["a", "b"]);
        assert_eq!(two, ["a/x.rs", "b/x.rs"], "{command:?}");
        assert_eq!(with(&["a", "."]).len(), with(&[]).len(), "{command:?}");
    }

    let call = |id: u32, tool: &str, arguments: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments}}}}}"#
        )
    };
    let messages = [
        call(
            1,
            "search",
            r#"{"query":"verify_password","path":["a","b"]}"#,
        ),
        call(2, "search", r#"{"query":"verify_password","path":"a"}"#),
        call(3, "symbol", r#"{"name":"shared","path":["b","c"]}"#),
        call(4, "find_similar", r#"{"path":"c/x.rs","within":["a","b"]}"#),
        call(5, "search", r#"{"query":"verify_password","path":["a",3]}"#),
    ];
    let messages: Vec<&str> = messages.iter().map(String::as_str).collect();
    let responses = mcp_once_indexed(&dir.path, &messages);
    let paths = |i: usize, key: &str| -> Vec<String> {
        let result = &responses[i]["result"];
        assert_eq!(result["isError"], false, "{result}");
        let mut paths: Vec<String> = result["structuredContent"][key]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["path"].as_str().unwrap().to_string())
            .collect();
        paths.sort();
        paths.dedup();
        paths
    };
    assert_eq!(paths(0, "hits"), ["a/x.rs", "b/x.rs"]);
    assert_eq!(paths(1, "hits"), ["a/x.rs"]);
    assert_eq!(paths(2, "declarations"), ["b/x.rs", "c/x.rs"]);
    assert_eq!(paths(3, "hits"), ["a/x.rs", "b/x.rs"]);
    assert_eq!(responses[4]["result"]["isError"], true);
    assert!(tool_text(&responses[4]).contains("'path' must hold strings"));
}

/// A mistyped directory beside a right one is an error that names it, on the
/// command line and over MCP, instead of an answer from half of what was asked.
/// A path that is there but holds nothing indexed, as a shell glob lists, is not.
#[cfg(feature = "treesitter")]
#[test]
fn a_mistyped_directory_beside_a_right_one_is_named() {
    let dir = repository_with_calls();
    dir.write("app/__init__.py", "");
    for args in [
        &["search", "load", "--in", "src", "--in", "nope"][..],
        &[
            "search", "load", "--in", "src", "--in", "nope", "-t", "rust",
        ],
        &["similar", "app/handlers.py", "--in", "src", "--in", "nope"],
        &["symbol", "load", "--in", "src", "--in", "nope"],
        &["callers", "load", "src", "nope"],
        &["callers", "load", "src", "nope", "--depth", "2"],
        &["callees", "save", "src", "nope"],
        &["callees", "save", "nope", "--in", "src"],
    ] {
        let out = ripsem(&dir.path, args);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {}", stdout(&out));
        assert!(
            stderr(&out).contains("nothing is indexed under 'nope'\n"),
            "{args:?}: {}",
            stderr(&out)
        );
    }
    let two = ripsem(&dir.path, &["callers", "load", "src", "nope", "gone"]);
    assert!(
        stderr(&two).contains("nothing is indexed under 'nope' or 'gone'"),
        "{}",
        stderr(&two)
    );

    let listed = [
        "callers",
        "load",
        "app/__init__.py",
        "app/handlers.py",
        "-l",
    ];
    assert_eq!(
        stdout(&ripsem(&dir.path, &listed)),
        "app/handlers.py\n",
        "an empty file is on disk, so its name is not mistyped"
    );

    let call = |id: u32, tool: &str, arguments: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments}}}}}"#
        )
    };
    let messages = [
        call(1, "search", r#"{"query":"load","path":["src","nope"]}"#),
        call(2, "symbol", r#"{"name":"load","path":["src","nope"]}"#),
        call(
            3,
            "find_callers",
            r#"{"name":"load","path":["src","nope"]}"#,
        ),
        call(
            4,
            "find_callees",
            r#"{"name":"save","path":["src","nope"]}"#,
        ),
    ];
    let messages: Vec<&str> = messages.iter().map(String::as_str).collect();
    for response in mcp_once_indexed(&dir.path, &messages) {
        assert_eq!(response["result"]["isError"], true, "{response}");
        assert!(
            tool_text(&response).contains("nothing is indexed under 'nope'"),
            "{response}"
        );
    }
}

/// `similar --in DIR` keeps the hits under a directory, and so does the
/// `within` argument of `find_similar`, whose `path` names the place to look
/// from and so cannot name the directory too.
#[test]
fn find_similar_takes_within_as_similar_takes_in() {
    let dir = repository_with_a_copied_check();
    dir.write(
        "lib/signup.rs",
        "fn signup(user: &str, pass: &str) -> bool {\n    verify_password(user, pass)\n}\n",
    );
    assert!(ripsem(&dir.path, &["index"]).status.success());
    let on_the_command_line = |within: &str| {
        stdout(&ripsem(
            &dir.path,
            &["similar", "src/login.rs", "--in", within, "-l"],
        ))
    };
    assert_eq!(on_the_command_line("lib"), "lib/signup.rs\n");
    assert_eq!(on_the_command_line("src"), "src/signup.rs\n");

    let call = |id: u32, arguments: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"find_similar","arguments":{{"path":"src/login.rs"{arguments}}}}}}}"#
        )
    };
    let messages = [
        call(1, r#","within":"lib""#),
        call(2, r#","within":"src""#),
        call(3, r#","within":".""#),
        call(4, r#","within":3"#),
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/list"}"#.to_string(),
    ];
    let messages: Vec<&str> = messages.iter().map(String::as_str).collect();
    let responses = mcp_over_stdio(&dir.path, &messages);
    let paths = |i: usize| -> Vec<String> {
        let result = &responses[i]["result"];
        assert_eq!(result["isError"], false, "{result}");
        let mut paths: Vec<String> = result["structuredContent"]["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["path"].as_str().unwrap().to_string())
            .collect();
        paths.sort();
        paths.dedup();
        paths
    };
    assert_eq!(paths(0), ["lib/signup.rs"]);
    assert_eq!(paths(1), ["src/signup.rs"]);
    assert_eq!(paths(2), ["lib/signup.rs", "src/signup.rs"]);
    assert_eq!(responses[3]["result"]["isError"], true);
    assert!(
        tool_text(&responses[3]).contains("'within' must be a string or an array of strings"),
        "{}",
        tool_text(&responses[3])
    );
    let tool = responses[4]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "find_similar")
        .unwrap();
    assert_eq!(
        tool["inputSchema"]["properties"]["within"]["type"],
        json!(["string", "array"])
    );
}

/// Errors come back as tool errors in the CLI's own words, so an agent can
/// correct the call.
#[test]
fn find_similar_errors_are_tool_errors_with_the_cli_wording() {
    let dir = repository_with_a_copied_check();
    let responses = mcp_over_stdio(
        &dir.path,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"find_similar","arguments":{"path":"src/missing.rs"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"find_similar","arguments":{"path":"src/login.rs","line":1,"end_line":40}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"find_similar","arguments":{"path":"src/login.rs","line":3,"end_line":1}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"find_similar","arguments":{"line":1}}}"#,
        ],
    );
    let text = |i: usize| {
        responses[i]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(responses[0]["result"]["isError"], true);
    assert!(
        text(0).contains("src/missing.rs is not in the index"),
        "{}",
        text(0)
    );
    assert!(
        text(1).contains("src/login.rs has 3 lines, so line 40 is out of range"),
        "{}",
        text(1)
    );
    assert!(
        text(2).contains("line 1 comes before line 3"),
        "{}",
        text(2)
    );
    assert!(text(3).contains("missing 'path'"), "{}", text(3));
}

/// The status report comes back as structured content as well, with the
/// fields every report has.
#[test]
fn index_status_returns_the_report_as_structured_content() {
    let dir = indexed_repository();
    let responses = mcp_over_stdio(
        &dir.path,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"index_status","arguments":{}}}"#,
        ],
    );
    let result = &responses[1]["result"];
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(result["structuredContent"]["schema"], "ripsem/status/v1");
    assert_eq!(result["structuredContent"]["index"]["present"], true);
    assert!(result["structuredContent"]["updating"].is_boolean());
    let text: serde_json::Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, result["structuredContent"]);
}

/// A client of a revision that has structured output gets the hits as data as
/// well as text, and the tool advertises the shape it returns.
#[test]
fn a_client_of_a_revision_with_structured_output_gets_the_hits_as_data() {
    let dir = indexed_repository();
    let responses = mcp_over_stdio(
        &dir.path,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search","arguments":{"query":"verify password"}}}"#,
        ],
    );
    let search = &responses[1]["result"]["tools"][0];
    assert_eq!(search["name"], "search");
    assert_eq!(
        search["outputSchema"]["required"],
        json!(["hits", "next_offset"])
    );

    let result = &responses[2]["result"];
    assert_eq!(result["isError"], false);
    let hit = &result["structuredContent"]["hits"][0];
    assert_eq!(hit["path"], "src/auth.rs");
    assert_eq!(hit["start_line"], 1);
    assert_eq!(hit["end_line"], 1);
    assert!(result["structuredContent"]["next_offset"].is_null());
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("src/auth.rs:1-1")
    );
}

/// A client of an older revision is not sent a shape it does not know, so the
/// schema and the structured result are left out for it.
#[test]
fn a_client_of_an_older_revision_gets_no_structured_output() {
    let dir = indexed_repository();
    let responses = mcp_over_stdio(
        &dir.path,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search","arguments":{"query":"verify password"}}}"#,
        ],
    );
    assert!(
        responses[1]["result"]["tools"][0]
            .get("outputSchema")
            .is_none()
    );
    assert!(responses[2]["result"].get("structuredContent").is_none());
    assert_eq!(responses[2]["result"]["isError"], false);
}

// Lenient on purpose: the spec only asks clients to hold back before initialize, and refusing would break one that does not.
#[test]
fn a_request_before_initialize_is_answered() {
    let dir = TempDir::new();
    let responses = mcp_over_stdio(
        &dir.path,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
        ],
    );
    assert_eq!(responses[0]["result"]["tools"][0]["name"], "search");
    assert_eq!(responses[1]["result"]["protocolVersion"], "2025-06-18");
}

/// One session over stdio, as a client of the 2025-06-18 revision runs it.
#[test]
fn the_mcp_server_answers_a_session_from_handshake_to_search() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn authenticate(user) { verify password }");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let responses = mcp_over_stdio(
        &dir.path,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search","arguments":{"query":"verify password"}}}"#,
        ],
    );
    assert_eq!(responses.len(), 3, "the notification gets no answer");
    assert_eq!(responses[0]["id"], 1);
    assert_eq!(responses[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(responses[1]["result"]["tools"][0]["name"], "search");
    let result = &responses[2]["result"];
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("src/auth.rs:1-1"), "got: {text}");
}

/// Setting what is already set must not send the user to a rebuild that can
/// take minutes.
#[test]
fn setting_the_model_or_backend_it_has_asks_for_no_rebuild() {
    let dir = TempDir::new();
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);

    let same = stdout(&ripsem(&dir.path, &["model", "backend", "hash"]));
    assert!(same.contains("already hash"), "{same}");
    let same = stdout(&ripsem(&dir.path, &["model", "set", "bge-small-en-v1.5"]));
    assert!(same.contains("needs no rebuild"), "{same}");

    assert!(ripsem(&dir.path, &["index"]).status.success());
    let changed = stdout(&ripsem(&dir.path, &["model", "set", "all-MiniLM-L6-v2"]));
    assert!(
        changed.contains("run `ripsem index` to rebuild"),
        "{changed}"
    );
    assert!(!changed.contains("--force"), "{changed}");
    let status = stdout(&ripsem(&dir.path, &["status"]));
    assert!(status.contains("run `ripsem index`"), "{status}");
    assert!(!status.contains("--force"), "{status}");
    let config = std::fs::read_to_string(dir.path.join(".ripsem/config.toml")).unwrap();
    assert!(config.contains("all-MiniLM-L6-v2"), "{config}");

    let again = stdout(&ripsem(&dir.path, &["model", "set", "all-MiniLM-L6-v2"]));
    assert!(!again.contains("needs no rebuild"), "{again}");
    assert!(again.contains("run `ripsem index` to rebuild"), "{again}");
    assert!(!again.contains("--force"), "{again}");
}

/// The dimensions column must start at the same place on every row, however
/// long the longest model id is.
#[test]
fn model_list_lines_up_under_the_longest_id() {
    let dir = TempDir::new();
    let listed = stdout(&ripsem(&dir.path, &["model", "list"]));
    let columns: Vec<usize> = listed
        .lines()
        .map(|line| line.find("d  ~").expect(line))
        .collect();
    assert_eq!(columns.len(), ripsem::model::catalog().len(), "{listed}");
    assert!(
        columns.windows(2).all(|pair| pair[0] == pair[1]),
        "{listed}"
    );
}

#[test]
fn a_file_of_only_whitespace_is_not_counted_as_indexed() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn authenticate(user) { verify password }");
    dir.write("blank.txt", "   \n\n\t\n");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);

    let listed = stdout(&ripsem(&dir.path, &["index", "--dry-run"]));
    assert!(!listed.contains("blank.txt"), "{listed}");
    assert!(listed.contains("1 file would be indexed"), "{listed}");

    let indexed = stdout(&ripsem(&dir.path, &["index"]));
    assert!(
        indexed.starts_with("1 file: 1 changed, 0 unchanged"),
        "{indexed}"
    );
    let again = stdout(&ripsem(&dir.path, &["index"]));
    assert!(
        again.starts_with("1 file: 0 changed, 1 unchanged"),
        "{again}"
    );
    let status = stdout(&ripsem(&dir.path, &["status"]));
    assert!(status.contains("across 1 file\n"), "{status}");
}

/// A file named with a control character is listed as an escape, in the file
/// lists and in the changed files `status --verify` names, as search prints it.
#[cfg(unix)]
#[test]
fn a_file_name_with_a_control_character_is_listed_as_an_escape() {
    let dir = TempDir::new();
    dir.write("keep.rs", "fn main() {}\n");
    dir.write("evil\u{1b}[31m.rs", "fn evil() {}\n");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);

    let listed = stdout(&ripsem(&dir.path, &["index", "--dry-run"]));
    assert!(
        !listed.contains('\u{1b}'),
        "the escape must not reach the terminal raw: {listed:?}"
    );
    assert!(
        listed.contains("\\u{1b}"),
        "the name is shown as an escape: {listed:?}"
    );

    assert!(ripsem(&dir.path, &["index"]).status.success());
    std::fs::write(
        dir.path.join("evil\u{1b}[31m.rs"),
        "fn evil() { changed }\n",
    )
    .unwrap();
    let verified = stdout(&ripsem(&dir.path, &["status", "--verify"]));
    assert!(
        !verified.contains('\u{1b}'),
        "the escape must not reach the terminal raw: {verified:?}"
    );
    assert!(
        verified.contains("\\u{1b}"),
        "the changed file is shown as an escape: {verified:?}"
    );
}

#[test]
fn a_scope_is_read_from_the_current_directory() {
    let dir = TempDir::new();
    dir.write("src/auth/login.rs", "fn login() { verify password }");
    dir.write("src/admin.rs", "fn admin() { verify password }");
    dir.write("docs/auth.md", "verify password");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    ripsem(&dir.path, &["index"]);

    let found = |cwd: &Path, scope: &str| {
        let output = ripsem(
            cwd,
            &["search", "verify password", "--context", "0", "--in", scope],
        );
        let mut paths: Vec<String> = stdout(&output)
            .lines()
            .filter_map(|line| line.split(':').next())
            .filter(|path| !path.is_empty())
            .map(str::to_string)
            .collect();
        paths.sort();
        (paths, stderr(&output))
    };
    let src = dir.path.join("src");
    assert_eq!(found(&src, "auth").0, ["src/auth/login.rs"]);
    assert_eq!(found(&src, ".").0, ["src/admin.rs", "src/auth/login.rs"]);
    assert_eq!(found(&src, "../docs").0, ["docs/auth.md"]);
    assert_eq!(found(&dir.path, "src/auth").0, ["src/auth/login.rs"]);
    let (paths, error) = found(&src, "../..");
    assert!(paths.is_empty() && error.contains("outside"), "{error}");
}

#[test]
fn a_language_with_a_bang_is_left_out_of_a_search() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "fn verify_password(p: &str) -> bool {\n    !p.is_empty()\n}\n",
    );
    dir.write(
        "src/auth.py",
        "def verify_password(p):\n    return bool(p)\n",
    );
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let out = ripsem(
        &dir.path,
        &[
            "search",
            "verify password",
            "--lang",
            "!rust",
            "-k",
            "5",
            "--context",
            "0",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(found_paths(&out), ["src/auth.py"]);
}

/// The paths a search prints, sorted.
fn found_paths(output: &std::process::Output) -> Vec<String> {
    let mut paths: Vec<String> = stdout(output)
        .lines()
        .filter_map(|line| line.split(':').next())
        .filter(|path| !path.is_empty() && !path.starts_with(' '))
        .map(str::to_string)
        .collect();
    paths.sort();
    paths
}

#[test]
fn a_language_limits_a_search_to_its_files() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn login() { verify password }");
    dir.write("src/auth.py", "def login(): verify password");
    dir.write("Cargo.toml", "verify password");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    ripsem(&dir.path, &["index"]);

    let search = |lang: &[&str]| {
        let mut args = vec!["search", "verify password", "--context", "0"];
        args.extend_from_slice(lang);
        found_paths(&ripsem(&dir.path, &args))
    };
    assert_eq!(search(&["--lang", "rust"]), ["src/auth.rs"]);
    assert_eq!(search(&["--lang", "PY"]), ["src/auth.py"]);
    assert_eq!(search(&["--lang", "toml"]), ["Cargo.toml"]);
    assert_eq!(
        search(&["--lang", "rs", "--lang", "py"]),
        ["src/auth.py", "src/auth.rs"]
    );
    assert_eq!(
        search(&["--lang", "rust,toml"]),
        ["Cargo.toml", "src/auth.rs"]
    );

    let counts = stdout(&ripsem(
        &dir.path,
        &[
            "search",
            "verify password",
            "--lang",
            "rust",
            "--count-by-file",
        ],
    ));
    assert_eq!(counts.trim(), "1  src/auth.rs");
}

#[test]
fn a_language_name_covers_every_extension_it_is_written_with() {
    let dir = TempDir::new();
    dir.write("docs/a.md", "# Auth\n\nverify password\n");
    dir.write("docs/b.markdown", "# Auth\n\nverify password\n");
    dir.write("config/c.yml", "verify: password\n");
    dir.write("config/d.yaml", "verify: password\n");
    dir.write("src/auth.rs", "fn login() { verify password }");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    ripsem(&dir.path, &["index"]);

    let search = |lang: &str| {
        found_paths(&ripsem(
            &dir.path,
            &[
                "search",
                "verify password",
                "--lang",
                lang,
                "--context",
                "0",
            ],
        ))
    };
    assert_eq!(search("md"), ["docs/a.md", "docs/b.markdown"]);
    assert_eq!(search("markdown"), ["docs/a.md", "docs/b.markdown"]);
    assert_eq!(search(".md"), ["docs/a.md"]);
    assert_eq!(search("yml"), ["config/c.yml", "config/d.yaml"]);
    assert_eq!(search("yaml"), ["config/c.yml", "config/d.yaml"]);
}

#[test]
fn a_language_naming_nothing_is_an_error() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn login() { verify password }");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    ripsem(&dir.path, &["index"]);

    let empty = ripsem(&dir.path, &["search", "verify", "--lang", ""]);
    assert!(!empty.status.success());
    assert!(stderr(&empty).contains("''"), "{}", stderr(&empty));

    let none = ripsem(&dir.path, &["search", "verify", "--lang", "go"]);
    assert!(!none.status.success());
    assert!(
        stderr(&none).contains("no indexed file matches lang go"),
        "{}",
        stderr(&none)
    );
}

#[test]
fn exit_codes_are_0_for_a_run_1_for_a_failure_and_2_for_bad_usage() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn login() { verify password }");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    ripsem(&dir.path, &["index"]);

    let hits = ripsem(&dir.path, &["search", "verify password"]);
    assert_eq!(hits.status.code(), Some(0), "{}", stderr(&hits));

    let no_hit = ripsem(
        &dir.path,
        &["search", "verify password", "-e", "nomatchxyz"],
    );
    assert_eq!(no_hit.status.code(), Some(0), "{}", stderr(&no_hit));
    let quiet_no_hit = ripsem(
        &dir.path,
        &["search", "verify password", "-e", "nomatchxyz", "-q"],
    );
    assert_eq!(quiet_no_hit.status.code(), Some(1));

    let bad_regex = ripsem(&dir.path, &["search", "verify", "-e", "("]);
    assert_eq!(bad_regex.status.code(), Some(1), "{}", stderr(&bad_regex));

    let bad_flag = ripsem(&dir.path, &["search", "verify", "--nope"]);
    assert_eq!(bad_flag.status.code(), Some(2), "{}", stderr(&bad_flag));
}

/// Every key of a JSON value, as dotted paths. Elements of an array share the
/// keys of their parent, so the hits of `search --json` are listed without a
/// prefix.
fn json_keys(
    value: &serde_json::Value,
    prefix: &str,
    out: &mut std::collections::BTreeSet<String>,
) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                let dotted = match prefix.is_empty() {
                    true => key.clone(),
                    false => format!("{prefix}.{key}"),
                };
                out.insert(dotted.clone());
                json_keys(child, &dotted, out);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                json_keys(item, prefix, out);
            }
        }
        _ => {}
    }
}

/// The field names in the table under `heading` in the guide, up to the next
/// heading.
fn documented_fields(guide: &str, heading: &str) -> std::collections::BTreeSet<String> {
    let start = guide
        .find(heading)
        .unwrap_or_else(|| panic!("guide has no `{heading}` section"));
    let body = &guide[start + heading.len()..];
    let body = body.find("\n#").map_or(body, |end| &body[..end]);
    body.lines()
        .filter(|line| line.starts_with('|'))
        .filter_map(|line| line.split('|').nth(1))
        .map(|cell| cell.trim().trim_matches('`').to_string())
        .filter(|field| !field.is_empty() && field != "Field" && !field.starts_with('-'))
        .collect()
}

#[test]
fn the_json_tables_in_the_guide_name_every_key_the_commands_print() {
    let dir = TempDir::new();
    dir.write(
        "src/retry.rs",
        "fn retry_on_failure(n: u32) -> u32 {\n    n + 1\n}\n",
    );
    dir.write(
        "src/header.rs",
        "fn parse_header(s: &str) -> bool {\n    s.is_empty() && retry_on_failure(1) > 0\n}\n",
    );
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    ripsem(&dir.path, &["index"]);

    let guide =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("GUIDE.md")).unwrap();
    let mut cases: Vec<(&str, &[&str])> = vec![
        ("### `search`", &["search", "retry", "--json"]),
        (
            "### `search --count-by-file`",
            &["search", "retry", "--count-by-file", "--json"],
        ),
        ("### `similar`", &["similar", "src/retry.rs", "--json"]),
        ("### `status`", &["status", "--json"]),
    ];
    if cfg!(feature = "treesitter") {
        cases.push(("### `outline`", &["outline", "src/retry.rs", "--json"]));
        cases.push(("### `symbol`", &["symbol", "retry_on_failure", "--json"]));
        cases.push(("### `callers`", &["callers", "is_empty", "--json"]));
        cases.push(("### `callees`", &["callees", "parse_header", "--json"]));
        cases.push((
            "### `callers --depth`",
            &["callers", "retry_on_failure", "--depth", "2", "--json"],
        ));
    }
    for (heading, args) in cases {
        let out = ripsem(&dir.path, args);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        let value: serde_json::Value = serde_json::from_str(&stdout(&out))
            .unwrap_or_else(|e| panic!("{args:?} is not JSON: {e}"));
        let mut printed = std::collections::BTreeSet::new();
        json_keys(&value, "", &mut printed);
        let documented = documented_fields(&guide, heading);
        assert_eq!(
            documented, printed,
            "{heading}: the table and the output of {args:?} differ"
        );
    }

    let plain = stdout(&ripsem(&dir.path, &["status", "--json"]));
    let verified = stdout(&ripsem(&dir.path, &["status", "--json", "--verify"]));
    let keys = |text: &str| {
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        let mut found = std::collections::BTreeSet::new();
        json_keys(&value, "", &mut found);
        found
    };
    let added_by_verify: std::collections::BTreeSet<String> =
        keys(&verified).difference(&keys(&plain)).cloned().collect();
    assert_eq!(
        documented_fields(&guide, "### `status --verify`"),
        added_by_verify,
        "the keys that --verify adds to status --json"
    );
}

#[test]
fn status_marks_the_index_stale_when_the_config_names_another_model() {
    let dir = TempDir::new();
    dir.write(
        "src/retry.rs",
        "fn retry_on_failure(n: u32) -> u32 {\n    n + 1\n}\n",
    );
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    ripsem(&dir.path, &["index"]);
    let status = |dir: &Path| -> serde_json::Value {
        serde_json::from_str(&stdout(&ripsem(dir, &["status", "--json"]))).unwrap()
    };
    assert_eq!(status(&dir.path)["index"]["stale"], false);

    ripsem(&dir.path, &["model", "set", "all-MiniLM-L6-v2"]);
    let after = status(&dir.path);
    assert_eq!(after["index"]["stale"], true, "{after}");
    assert_eq!(after["index"]["drift"]["modified"], 0, "{after}");
}

/// Every `RIPSEM_` name that a Rust file under `dir` mentions.
fn ripsem_names_in_sources(dir: &Path, out: &mut std::collections::BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            ripsem_names_in_sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            for (at, _) in text.match_indices("RIPSEM_") {
                let name: String = text[at..]
                    .chars()
                    .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_')
                    .collect();
                if name.len() > "RIPSEM_".len() {
                    out.insert(name);
                }
            }
        }
    }
}

#[test]
fn every_ripsem_variable_the_code_reads_is_in_the_guide_table() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut read = std::collections::BTreeSet::new();
    ripsem_names_in_sources(&root.join("src"), &mut read);
    assert!(!read.is_empty());

    let guide = std::fs::read_to_string(root.join("GUIDE.md")).unwrap();
    let documented: std::collections::BTreeSet<String> = guide
        .lines()
        .filter(|line| line.starts_with("| `RIPSEM_"))
        .filter_map(|line| line.split('|').nth(1))
        .map(|cell| cell.trim().trim_matches('`').to_string())
        .collect();
    assert_eq!(
        documented, read,
        "guide table and the variables read in src/"
    );
}

#[test]
fn the_readme_shows_a_line_for_each_install_target() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let readme = std::fs::read_to_string(root.join("README.md")).unwrap();
    let cli = <ripsem::cli::Cli as clap::CommandFactory>::command();
    let install = cli.find_subcommand("install").unwrap();
    let targets: Vec<&str> = install.get_subcommands().map(|t| t.get_name()).collect();
    assert!(!targets.is_empty());
    for target in targets {
        let line = format!("ripsem install {target}");
        assert!(readme.contains(&line), "README does not show `{line}`");
    }
}

#[test]
fn the_regex_help_names_the_depth_a_pattern_is_tried_on() {
    let dir = TempDir::new();
    let help = stdout(&ripsem(&dir.path, &["search", "--help"]));
    let help: String = help.split_whitespace().collect::<Vec<_>>().join(" ");
    let depth = format!("best {} places", ripsem::pipeline::TEXT_DEPTH);
    assert!(
        help.contains(&depth),
        "--regex help should say `{depth}`:\n{help}"
    );
}

#[test]
fn the_npm_launcher_staging_and_manifest_name_the_same_packages() {
    let npm = Path::new(env!("CARGO_MANIFEST_DIR")).join("npm");
    let package = regex::Regex::new(r"ripsem-(darwin|linux|win32)-(arm64|x64)").unwrap();
    let names = |file: &str| -> std::collections::BTreeSet<String> {
        let text = std::fs::read_to_string(npm.join(file)).unwrap();
        package
            .find_iter(&text)
            .map(|m| m.as_str().to_string())
            .collect()
    };
    let launcher = names("ripsem/bin/ripsem.js");
    assert!(!launcher.is_empty());
    assert_eq!(names("stage.mjs"), launcher, "npm/stage.mjs");
    assert_eq!(
        names("ripsem/package.json"),
        launcher,
        "npm/ripsem/package.json"
    );
}

#[test]
fn files_with_matches_with_json_prints_a_json_array_of_the_paths() {
    let dir = TempDir::new();
    dir.write(
        "src/retry.rs",
        "fn retry_on_failure(n: u32) -> u32 {\n    n + 1\n}\n",
    );
    dir.write(
        "src/header.rs",
        "fn parse_header(s: &str) -> bool {\n    s.is_empty()\n}\n",
    );
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    ripsem(&dir.path, &["index"]);

    let out = ripsem(&dir.path, &["search", "retry", "-l", "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let paths: Vec<String> = serde_json::from_str(&stdout(&out))
        .unwrap_or_else(|e| panic!("not an array of strings: {e}\n{}", stdout(&out)));
    assert_eq!(paths.first().map(String::as_str), Some("src/retry.rs"));
    assert!(!paths.iter().any(|p| p.contains(':')), "{paths:?}");

    let help = stdout(&ripsem(&dir.path, &["search", "--help"]));
    assert!(
        help.contains("JSON array of the paths"),
        "the -l help should say what --json prints:\n{help}"
    );
}

#[test]
fn short_help_is_the_summary_and_long_help_carries_the_examples() {
    let dir = TempDir::new();
    for sub in [
        "init",
        "index",
        "search",
        "similar",
        "watch",
        "status",
        "mcp",
        "model",
        "install",
        "completions",
    ] {
        let short = stdout(&ripsem(&dir.path, &[sub, "-h"]));
        let long = stdout(&ripsem(&dir.path, &[sub, "--help"]));
        assert!(!short.contains("Examples:"), "{sub} -h:\n{short}");
        assert!(long.contains("Examples:"), "{sub} --help:\n{long}");
        assert!(short.len() <= long.len(), "{sub}");
    }
    let short = stdout(&ripsem(&dir.path, &["search", "-h"]));
    let long = stdout(&ripsem(&dir.path, &["search", "--help"]));
    assert!(short.len() < long.len(), "search -h should be shorter");
}

#[test]
fn help_has_examples_for_search_and_short_summaries_at_the_top() {
    let dir = TempDir::new();
    let search = stdout(&ripsem(&dir.path, &["search", "--help"]));
    assert!(search.contains("Examples:"), "{search}");
    assert!(
        search.contains("ripsem search retry on failure -k 5"),
        "{search}"
    );

    let top = stdout(&ripsem(&dir.path, &["--help"]));
    let similar = top
        .lines()
        .find(|line| line.trim_start().starts_with("similar"))
        .unwrap();
    assert!(similar.len() <= 100, "{similar}");
    let commands = top
        .lines()
        .skip_while(|line| !line.starts_with("Commands:"))
        .skip(1)
        .take_while(|line| !line.trim().is_empty());
    for line in commands {
        assert!(line.len() <= 100, "{line}");
    }
}

#[test]
fn help_states_the_name_forms_and_the_call_qualifiers_it_now_resolves() {
    let dir = TempDir::new();
    let similar = stdout(&ripsem(&dir.path, &["similar", "--help"]));
    assert!(similar.contains("declaration's name"), "{similar}");
    assert!(similar.contains("path:LINE:COLUMN"), "{similar}");

    let symbol = stdout(&ripsem(&dir.path, &["symbol", "--help"]));
    assert!(symbol.contains("`Session.refresh`"), "{symbol}");

    let callers = stdout(&ripsem(&dir.path, &["callers", "--help"]));
    assert!(
        callers.contains("`Self::load()` in `impl Index`"),
        "{callers}"
    );
    assert!(callers.contains("`self::load()`"), "{callers}");

    let callees = stdout(&ripsem(&dir.path, &["callees", "--help"]));
    assert!(callees.contains("`Index::load`"), "{callees}");
    assert!(callees.contains("`external`"), "{callees}");

    let outline = stdout(&ripsem(&dir.path, &["outline", "--help"]));
    assert!(outline.contains("front matter"), "{outline}");
}

#[test]
fn install_takes_opencode_by_the_name_the_docs_use() {
    let dir = TempDir::new();
    let out = ripsem(&dir.path, &["install", "opencode"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(dir.path.join("opencode.json").exists());

    let old = ripsem(&dir.path, &["install", "open-code"]);
    assert!(old.status.success(), "{}", stderr(&old));
}

#[test]
fn ripgrep_short_flags_for_count_and_type_are_accepted() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn login() { verify password }");
    dir.write("src/auth.py", "def login(): verify password");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    ripsem(&dir.path, &["index"]);

    let long = stdout(&ripsem(
        &dir.path,
        &[
            "search",
            "verify password",
            "--count-by-file",
            "--context",
            "0",
        ],
    ));
    let short = ripsem(
        &dir.path,
        &["search", "verify password", "-c", "--context", "0"],
    );
    assert!(short.status.success(), "{}", stderr(&short));
    assert_eq!(stdout(&short), long);
    assert!(!long.trim().is_empty());

    let typed = ripsem(
        &dir.path,
        &["search", "verify password", "-t", "rust", "--context", "0"],
    );
    assert_eq!(found_paths(&typed), ["src/auth.rs"]);
}

#[test]
fn a_glob_limits_a_search_to_matching_paths() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn login() { verify password }");
    dir.write("src/auth_test.rs", "fn login_test() { verify password }");
    dir.write("docs/auth.md", "verify password");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    ripsem(&dir.path, &["index"]);

    let search = |globs: &[&str]| {
        let mut args = vec!["search", "verify password", "--context", "0"];
        for glob in globs {
            args.extend(["-g", glob]);
        }
        found_paths(&ripsem(&dir.path, &args))
    };
    assert_eq!(search(&["*.md"]), ["docs/auth.md"]);
    assert_eq!(search(&["src/**"]), ["src/auth.rs", "src/auth_test.rs"]);
    assert_eq!(search(&["*.rs", "!*_test.rs"]), ["src/auth.rs"],);
    assert_eq!(search(&["!src/"]), ["docs/auth.md"]);

    let both = ripsem(
        &dir.path,
        &[
            "search",
            "verify password",
            "--context",
            "0",
            "--lang",
            "rust",
            "--glob",
            "!*_test.rs",
        ],
    );
    assert_eq!(found_paths(&both), ["src/auth.rs"]);

    let json = stdout(&ripsem(
        &dir.path,
        &["search", "verify password", "-g", "*.md", "--json"],
    ));
    assert!(
        json.contains("\"path\": \"docs/auth.md\"") && !json.contains("src/"),
        "{json}"
    );
}

#[test]
fn a_bad_glob_is_an_error() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn login() { verify password }");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    ripsem(&dir.path, &["index"]);

    let bad = ripsem(&dir.path, &["search", "verify", "-g", "src/[a"]);
    assert!(!bad.status.success());
    assert!(
        stderr(&bad).contains("invalid glob 'src/[a'"),
        "{}",
        stderr(&bad)
    );

    let none = ripsem(&dir.path, &["search", "verify", "--glob", "*.go"]);
    assert!(!none.status.success());
    assert!(
        stderr(&none).contains("no indexed file matches glob *.go"),
        "{}",
        stderr(&none)
    );
}
#[test]
fn the_words_of_a_query_need_no_quotes() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn authenticate(user) { verify password }");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    ripsem(&dir.path, &["index"]);

    let quoted = ripsem(&dir.path, &["search", "verify the password", "--json"]);
    let words = ripsem(
        &dir.path,
        &["search", "verify", "the", "password", "--json"],
    );
    assert!(words.status.success(), "{}", stderr(&words));
    assert!(stdout(&words).contains("src/auth.rs"));
    assert_eq!(stdout(&words), stdout(&quoted));

    let after = ripsem(
        &dir.path,
        &["search", "-k", "1", "verify", "password", "--context", "0"],
    );
    assert_eq!(stdout(&after).lines().filter(|l| !l.is_empty()).count(), 1);
    assert!(!ripsem(&dir.path, &["search"]).status.success());
}

#[test]
fn a_path_that_does_not_exist_is_an_error() {
    let dir = TempDir::new();
    for args in [["index"], ["status"], ["init"]] {
        let missing = dir.path.join("tpyo");
        let mut full = vec!["--path", missing.to_str().unwrap()];
        full.extend(args);
        let output = ripsem(&dir.path, &full);
        assert!(!output.status.success(), "{args:?}");
        assert!(!missing.exists(), "{args:?} created the directory");
    }
}

#[test]
fn every_shell_gets_a_completion_script() {
    let dir = TempDir::new();
    for shell in ["bash", "zsh", "fish", "powershell", "elvish"] {
        let output = ripsem(&dir.path, &["completions", shell]);
        assert!(output.status.success(), "{shell}");
        assert!(stdout(&output).contains("completions"), "{shell}");
    }
}

/// `symbol` reads a dot as the `::` of a qualified name, so `Session.refresh`
/// finds `Session::refresh`, and a dotted namespace is still found as written.
#[cfg(feature = "treesitter")]
#[test]
fn symbol_reads_a_dot_as_the_separator_of_a_qualified_name() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "struct Session {\n    id: u32,\n}\n\nimpl Session {\n    fn refresh(&mut self) {}\n}\n",
    );
    dir.write(
        "src/models.cs",
        "namespace App.Models;\n\npublic class Person {}\n",
    );
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let dotted = ripsem(&dir.path, &["symbol", "Session.refresh"]);
    assert!(dotted.status.success(), "{}", stderr(&dotted));
    let colons = ripsem(&dir.path, &["symbol", "Session::refresh"]);
    assert_eq!(stdout(&dotted), stdout(&colons));
    assert!(
        stdout(&dotted).contains("fn Session::refresh"),
        "{}",
        stdout(&dotted)
    );

    let namespace = ripsem(&dir.path, &["symbol", "App.Models"]);
    assert!(namespace.status.success(), "{}", stderr(&namespace));
    assert!(
        stdout(&namespace).contains("mod App.Models"),
        "{}",
        stdout(&namespace)
    );
}

/// `symbol` finds a name in every file of the index, by its whole qualified
/// name or by its last part, and says where each declaration starts and ends.
#[cfg(feature = "treesitter")]
#[test]
fn symbol_finds_a_name_in_every_file_of_the_index() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "struct Session {\n    id: u32,\n}\n\nimpl Session {\n    fn refresh(&mut self) {\n        self.id += 1;\n    }\n}\n",
    );
    dir.write(
        "src/cache.rs",
        "struct Cache {}\n\nimpl Cache {\n    fn refresh(&mut self) {}\n}\n",
    );
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let by_last_part = ripsem(&dir.path, &["symbol", "refresh"]);
    assert!(by_last_part.status.success(), "{}", stderr(&by_last_part));
    assert_eq!(
        stdout(&by_last_part),
        "src/auth.rs:6-8  fn Session::refresh\nsrc/cache.rs:4-4  fn Cache::refresh\n"
    );

    let whole = ripsem(&dir.path, &["symbol", "Session::refresh"]);
    assert_eq!(stdout(&whole), "src/auth.rs:6-8  fn Session::refresh\n");

    let json = ripsem(&dir.path, &["symbol", "Session::refresh", "--json"]);
    let rows: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 1, "{rows}");
    assert_eq!(rows[0]["path"], "src/auth.rs");
    assert_eq!(rows[0]["symbol"], "Session::refresh");
    assert_eq!(rows[0]["start_line"], 6);
    assert_eq!(rows[0]["end_line"], 8);

    let none = ripsem(&dir.path, &["symbol", "missing"]);
    assert!(none.status.success(), "{}", stderr(&none));
    assert_eq!(stdout(&none), "");
    assert!(
        stderr(&none).contains("no declaration named missing"),
        "{}",
        stderr(&none)
    );
}

#[cfg(feature = "treesitter")]
#[test]
fn symbol_no_declaration_note_names_the_filters_when_they_leave_it_out() {
    let dir = repository_with_calls();
    // `save` is declared in src/store.rs, which `--in web` leaves out.
    let filtered = ripsem(&dir.path, &["symbol", "save", "--in", "web"]);
    assert!(filtered.status.success(), "{}", stderr(&filtered));
    assert_eq!(stdout(&filtered), "");
    assert!(
        stderr(&filtered).contains("no declaration named save in the files the filters keep"),
        "{}",
        stderr(&filtered)
    );
    let plain = ripsem(&dir.path, &["symbol", "missing"]);
    assert!(
        stderr(&plain).contains("no declaration named missing in the index"),
        "{}",
        stderr(&plain)
    );
}

/// A name that is declared, but in another case, is named in the note, with as
/// many parts as were asked for, among the files the filters keep.
#[cfg(feature = "treesitter")]
#[test]
fn symbol_names_the_declarations_that_differ_only_in_case() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "struct Session {}\n\nimpl Session {\n    fn refresh(&self) {}\n}\n\nconst SESSION: u8 = 1;\n",
    );
    dir.write("lib/job.py", "def run_job():\n    pass\n");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    for (args, note) in [
        (
            &["symbol", "session"][..],
            "no declaration named session in the index, but SESSION and Session are declared\n",
        ),
        (
            &["symbol", "session.Refresh"],
            "no declaration named session.Refresh in the index, but Session::refresh is declared\n",
        ),
        (
            &["symbol", "RUN_JOB", "--in", "lib"],
            "no declaration named RUN_JOB in the files the filters keep, but run_job is declared\n",
        ),
        (
            &["symbol", "RUN_JOB", "--in", "src"],
            "no declaration named RUN_JOB in the files the filters keep\n",
        ),
        (
            &["symbol", "sessions"],
            "no declaration named sessions in the index\n",
        ),
    ] {
        let out = ripsem(&dir.path, args);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        assert_eq!(stdout(&out), "", "{args:?}");
        assert!(stderr(&out).contains(note), "{args:?}: {}", stderr(&out));
    }

    let asked = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"symbol","arguments":{"name":"session"}}}"#;
    let responses = mcp_once_indexed(&dir.path, &[asked]);
    assert_eq!(
        tool_text(&responses[0]),
        "no declaration named session in the index, but SESSION and Session are declared"
    );
}

/// `refresh()`, as prose names a function, is `refresh`, and a name with an
/// empty part is refused with the reason, as `callers` refuses it, on the command
/// line and over MCP.
#[cfg(feature = "treesitter")]
#[test]
fn symbol_and_similar_take_empty_parentheses_and_refuse_a_name_with_an_empty_part() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "struct Session {}\n\nimpl Session {\n    fn refresh(&self) {}\n}\n",
    );
    dir.write(
        "src/call.cpp",
        "struct Call {\n  int operator()(int x) const { return x; }\n};\n",
    );
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    for name in ["refresh()", "Session::refresh()", " Session.refresh() "] {
        let out = ripsem(&dir.path, &["symbol", name]);
        assert_eq!(
            stdout(&out),
            "src/auth.rs:4-4  fn Session::refresh\n",
            "{name}: {}",
            stderr(&out)
        );
        let similar = ripsem(&dir.path, &["similar", name]);
        assert!(similar.status.success(), "{name}: {}", stderr(&similar));
    }
    let operator = stdout(&ripsem(&dir.path, &["symbol", "Call::operator()"]));
    assert!(operator.contains("operator()"), "{operator}");

    let call = |tool: &str, key: &str, name: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{tool}","arguments":{{"{key}":"{name}"}}}}}}"#
        )
    };
    for name in ["::refresh", "Session::", "Session::::refresh", "()"] {
        let refused = format!("'{name}' is not a declaration's name; give a name such as");
        for command in ["symbol", "similar"] {
            let out = ripsem(&dir.path, &[command, name]);
            assert_eq!(out.status.code(), Some(1), "{command} {name}");
            assert!(stderr(&out).contains(&refused), "{}", stderr(&out));
        }
        let messages = [
            call("symbol", "name", name),
            call("find_similar", "path", name),
        ];
        let messages: Vec<&str> = messages.iter().map(String::as_str).collect();
        for response in mcp_once_indexed(&dir.path, &messages) {
            assert_eq!(response["result"]["isError"], true, "{response}");
            assert!(tool_text(&response).contains(&refused), "{response}");
        }
    }
    let found = mcp_once_indexed(&dir.path, &[&call("symbol", "name", "refresh()")]);
    assert_eq!(tool_text(&found[0]), "src/auth.rs:4-4  fn Session::refresh");
}

/// A search hit and an outline print a declaration as `fn Session::refresh`,
/// so that, pasted whole, finds it too, and only what is of that kind.
#[cfg(feature = "treesitter")]
#[test]
fn symbol_and_similar_take_a_declaration_as_the_answers_print_it() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "struct Session {}\n\nimpl Session {\n    fn refresh(&self) {}\n}\n\nfn r#type() {}\n",
    );
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    for (name, line) in [
        (
            "fn Session::refresh",
            "src/auth.rs:4-4  fn Session::refresh\n",
        ),
        ("fn refresh", "src/auth.rs:4-4  fn Session::refresh\n"),
        (
            "fn Session.refresh",
            "src/auth.rs:4-4  fn Session::refresh\n",
        ),
        ("struct Session", "src/auth.rs:1-1  struct Session\n"),
        ("fn r#type", "src/auth.rs:7-7  fn r#type\n"),
        ("struct refresh", ""),
    ] {
        let out = ripsem(&dir.path, &["symbol", name]);
        assert_eq!(stdout(&out), line, "{name}: {}", stderr(&out));
    }
    let similar = ripsem(&dir.path, &["similar", "fn Session::refresh"]);
    assert!(similar.status.success(), "{}", stderr(&similar));

    let search = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"symbol","arguments":{"name":"fn Session::refresh"}}}"#;
    let responses = mcp_once_indexed(&dir.path, &[search]);
    assert_eq!(
        tool_text(&responses[0]),
        "src/auth.rs:4-4  fn Session::refresh"
    );
}

/// `callers` and `callees` take the same label, as `symbol` does.
#[cfg(feature = "treesitter")]
#[test]
fn callers_and_callees_take_a_declaration_as_the_answers_print_it() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "struct Session;\n\nimpl Session {\n    fn refresh() { check(); }\n}\n\nfn check() { Session::refresh(); }\n",
    );
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    for (command, line) in [
        ("callers", "src/auth.rs:7:23  fn check\n"),
        (
            "callees",
            "src/auth.rs:4:20  check  ->  src/auth.rs:7  fn check\n",
        ),
    ] {
        let out = ripsem(&dir.path, &[command, "fn Session::refresh"]);
        assert!(
            stdout(&out).starts_with(line),
            "{command}: {}{}",
            stdout(&out),
            stderr(&out)
        );
    }

    let call = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"find_callers","arguments":{"name":"fn Session::refresh"}}}"#;
    let responses = mcp_once_indexed(&dir.path, &[call]);
    assert!(tool_text(&responses[0]).starts_with("src/auth.rs:7:23  fn check"));
}

/// A directory that is there and holds nothing indexed says why, when the
/// reason is one that indexing again would not change.
#[test]
fn a_scope_the_walk_never_enters_says_what_keeps_it_out() {
    let dir = TempDir::new();
    dir.write(".gitignore", "vendor/\n");
    dir.write("vendor/dep.rs", "fn dep() {}\n");
    dir.write("src/a.rs", "fn a() {}\n");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    // `.gitignore` is read only inside a repository.
    std::fs::create_dir(dir.path.join(".git")).unwrap();
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let out = ripsem(&dir.path, &["search", "dep", "--in", "vendor"]);
    assert!(
        stderr(&out).contains("nothing is indexed under 'vendor': an ignore file leaves it out"),
        "{}",
        stderr(&out)
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("src", dir.path.join("link")).unwrap();
        let out = ripsem(&dir.path, &["search", "a", "--in", "link"]);
        assert!(
            stderr(&out).contains("'link': it is a symbolic link or lies under one"),
            "{}",
            stderr(&out)
        );
        // One that points nowhere is there too, not a misspelt path.
        std::os::unix::fs::symlink("gone", dir.path.join("dangling")).unwrap();
        let out = ripsem(&dir.path, &["search", "a", "--in", "dangling"]);
        assert!(
            stderr(&out).contains("'dangling': it is a symbolic link or lies under one"),
            "{}",
            stderr(&out)
        );
    }
}

/// A git hook runs with `GIT_DIR` and `GIT_INDEX_FILE` set, which would have git
/// take the directory it is pointed at for the top of the work tree.
#[test]
fn since_gives_the_same_files_from_inside_a_git_hook() {
    let dir = TempDir::new();
    dir.write("proj/keep.rs", "fn keep() {}\n");
    dir.write("proj/edit.rs", "fn edit() {}\n");
    dir.write("proj/dep/nested.rs", "fn nested() {}\n");
    let dep = dir.path.join("proj/dep");
    let root = dir.path.join("proj");
    git(&dep, &["init", "-q"]);
    git(&dir.path, &["init", "-q"]);
    ripsem(&root, &["init"]);
    ripsem(&root, &["model", "backend", "hash"]);
    git(&dir.path, &["add", "proj/keep.rs", "proj/edit.rs"]);
    let author = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    git(
        &dir.path,
        &[&author[..], &["commit", "-q", "-m", "one"]].concat(),
    );
    dir.write("proj/edit.rs", "fn edit_again() {}\n");

    let out = ripsem_command()
        .args(["search", "fn", "-l", "--since", "HEAD", "--sort", "path"])
        .current_dir(&root)
        .env("GIT_DIR", dir.path.join(".git"))
        .env("GIT_INDEX_FILE", dir.path.join(".git/index"))
        .output()
        .unwrap();
    assert_eq!(stdout(&out), "dep/nested.rs\nedit.rs\n", "{}", stderr(&out));
}

/// `r#type` is how Rust writes the name `type`, so either finds it, alone or
/// as a part of a qualified name.
#[cfg(feature = "treesitter")]
#[test]
fn symbol_finds_a_raw_identifier_by_the_name_it_stands_for() {
    let dir = TempDir::new();
    dir.write(
        "src/lib.rs",
        "pub fn r#type() {\n    helper();\n}\n\nfn helper() {}\n\nmod r#match {\n    pub fn arm() {}\n}\n",
    );
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    for (name, line) in [
        ("type", "src/lib.rs:1-3  fn r#type\n"),
        ("r#type", "src/lib.rs:1-3  fn r#type\n"),
        ("match::arm", "src/lib.rs:8-8  fn r#match::arm\n"),
        ("match.arm", "src/lib.rs:8-8  fn r#match::arm\n"),
        ("r#match::arm", "src/lib.rs:8-8  fn r#match::arm\n"),
        ("r#helper", "src/lib.rs:5-5  fn helper\n"),
    ] {
        let out = ripsem(&dir.path, &["symbol", name]);
        assert_eq!(stdout(&out), line, "{name}: {}", stderr(&out));
    }
    let callees = stdout(&ripsem(&dir.path, &["callees", "type", "--context", "0"]));
    assert!(callees.contains("fn helper"), "{callees}");
}

/// The other lookups by name say so too when the name is declared in another
/// case, on the command line and over MCP.
#[cfg(feature = "treesitter")]
#[test]
fn callers_callees_and_similar_name_the_declaration_in_another_case() {
    let dir = repository_with_calls();
    for (args, note) in [
        (
            &["callers", "SAVE"][..],
            "no calls of SAVE found, and no declaration named SAVE in the index, but save is declared\n",
        ),
        (
            &["callees", "Save"],
            "no declaration named Save in the index, but save is declared\n",
        ),
        (
            &["callees", "Save", "src"],
            "no declaration named Save in the files the filters keep, but save is declared\n",
        ),
        (
            &["callees", "Save", "web"],
            "no declaration named Save in the files the filters keep\n",
        ),
    ] {
        assert_eq!(stdout(&ripsem(&dir.path, args)), note, "{args:?}");
    }
    let similar = ripsem(&dir.path, &["similar", "Save"]);
    assert_eq!(similar.status.code(), Some(1), "{}", stdout(&similar));
    assert!(
        stderr(&similar).contains("no declaration named Save in the index, but save is declared"),
        "{}",
        stderr(&similar)
    );

    let call = |id: u32, tool: &str, arguments: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments}}}}}"#
        )
    };
    let messages = [
        call(1, "find_callers", r#"{"name":"SAVE"}"#),
        call(2, "find_callees", r#"{"name":"SAVE"}"#),
        call(3, "find_similar", r#"{"path":"SAVE"}"#),
    ];
    let messages: Vec<&str> = messages.iter().map(String::as_str).collect();
    for response in mcp_once_indexed(&dir.path, &messages) {
        assert!(
            tool_text(&response)
                .contains("declaration named SAVE in the index, but save is declared"),
            "{response}"
        );
    }
}

/// `symbol -q` prints nothing and says by its exit status whether a declaration
/// was found, as `search -q` does for a hit, so a script can branch on it.
#[cfg(feature = "treesitter")]
#[test]
fn symbol_quiet_exits_by_whether_a_declaration_is_found() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn refresh() {}\n");
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let found = ripsem(&dir.path, &["symbol", "refresh", "-q"]);
    assert_eq!(found.status.code(), Some(0), "{}", stderr(&found));
    assert_eq!(stdout(&found), "");
    assert_eq!(stderr(&found), "");

    let none = ripsem(&dir.path, &["symbol", "missing", "--quiet"]);
    assert_eq!(none.status.code(), Some(1));
    assert_eq!(stdout(&none), "");
    assert_eq!(stderr(&none), "");

    let filtered = ripsem(&dir.path, &["symbol", "refresh", "-q", "--lang", "py"]);
    assert_eq!(filtered.status.code(), Some(1));

    let with_json = ripsem(&dir.path, &["symbol", "refresh", "-q", "--json"]);
    assert_eq!(with_json.status.code(), Some(2));
}

/// `symbol --vimgrep` prints one `path:line:column:text` line per declaration,
/// as `search --vimgrep` does for a hit, for an editor to load into a quickfix
/// list and jump to a definition.
#[cfg(feature = "treesitter")]
#[test]
fn symbol_vimgrep_prints_one_line_per_declaration_for_an_editor() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "struct Session {\n    id: u32,\n}\n\nimpl Session {\n    fn refresh(&mut self) {\n        self.id += 1;\n    }\n}\n",
    );
    dir.write("src/cache.rs", "fn refresh() {}\n");
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let found = ripsem(&dir.path, &["symbol", "refresh", "--vimgrep"]);
    assert!(found.status.success(), "{}", stderr(&found));
    assert_eq!(
        stdout(&found),
        "src/auth.rs:6:8:fn Session::refresh\nsrc/cache.rs:1:4:fn refresh\n"
    );

    let none = ripsem(&dir.path, &["symbol", "missing", "--vimgrep"]);
    assert!(none.status.success(), "{}", stderr(&none));
    assert_eq!(stdout(&none), "");

    for other in ["--json", "-q"] {
        let refused = ripsem(&dir.path, &["symbol", "refresh", "--vimgrep", other]);
        assert_eq!(refused.status.code(), Some(2), "{other}");
    }
}

/// `symbol -l` lists each file that declares the name once, and `-0` ends each
/// path with a NUL byte, as `search -l -0` does, for `xargs -0`.
#[cfg(feature = "treesitter")]
#[test]
fn symbol_lists_the_files_that_declare_a_name() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "struct Session {}\n\nimpl Session {\n    fn refresh(&mut self) {}\n}\n\nfn refresh() {}\n",
    );
    dir.write("src/cache.rs", "fn refresh() {}\n");
    dir.write("src/other.rs", "fn other() {}\n");
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let files = ripsem(&dir.path, &["symbol", "refresh", "-l"]);
    assert!(files.status.success(), "{}", stderr(&files));
    assert_eq!(stdout(&files), "src/auth.rs\nsrc/cache.rs\n");

    let null = ripsem(&dir.path, &["symbol", "refresh", "-l", "-0"]);
    assert_eq!(null.stdout, b"src/auth.rs\0src/cache.rs\0");

    let none = ripsem(&dir.path, &["symbol", "missing", "-l"]);
    assert!(none.status.success(), "{}", stderr(&none));
    assert_eq!(stdout(&none), "");
    assert!(
        stderr(&none).contains("no declaration named missing"),
        "{}",
        stderr(&none)
    );
    let vim = ripsem(&dir.path, &["symbol", "missing", "--vimgrep"]);
    assert_eq!(stdout(&vim), "");
    assert!(
        stderr(&vim).contains("no declaration named missing"),
        "{}",
        stderr(&vim)
    );
    let nul = ripsem(&dir.path, &["symbol", "missing", "-l", "-0"]);
    assert_eq!(stderr(&nul), "");

    let alone = ripsem(&dir.path, &["symbol", "refresh", "-0"]);
    assert_eq!(alone.status.code(), Some(2));
    for other in ["--json", "--vimgrep", "-q"] {
        let refused = ripsem(&dir.path, &["symbol", "refresh", "-l", other]);
        assert_eq!(refused.status.code(), Some(2), "{other}");
    }
}

/// A declaration inside a module is named after it, and a name that is the end
/// of that one finds it.
#[cfg(feature = "treesitter")]
#[test]
fn symbol_finds_a_declaration_by_the_end_of_its_qualified_name() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "mod auth {\n    struct Session {\n        id: u32,\n    }\n\n    impl Session {\n        fn refresh(&mut self) {\n            self.id += 1;\n        }\n    }\n}\n",
    );
    dir.write(
        "src/cache.rs",
        "impl Cache {\n    fn refresh(&mut self) {}\n}\n",
    );
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    for name in ["auth::Session::refresh", "Session::refresh"] {
        let found = ripsem(&dir.path, &["symbol", name]);
        assert!(found.status.success(), "{}", stderr(&found));
        assert_eq!(
            stdout(&found),
            "src/auth.rs:7-9  fn auth::Session::refresh\n",
            "{name}"
        );
    }
    let partial = ripsem(&dir.path, &["symbol", "ession::refresh"]);
    assert_eq!(stdout(&partial), "");
}

/// `symbol` takes the filters `search` takes, so a name declared in many places
/// can be narrowed to one directory, language or glob.
#[cfg(feature = "treesitter")]
#[test]
fn symbol_takes_the_search_filters() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "struct Session {}\n\nimpl Session {\n    fn refresh(&mut self) {}\n}\n",
    );
    dir.write(
        "src/cache.rs",
        "struct Cache {}\n\nimpl Cache {\n    fn refresh(&mut self) {}\n}\n",
    );
    dir.write("tools/sync.py", "def refresh():\n    pass\n");
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let in_src = ripsem(&dir.path, &["symbol", "refresh", "--in", "src"]);
    assert_eq!(
        stdout(&in_src),
        "src/auth.rs:4-4  fn Session::refresh\nsrc/cache.rs:4-4  fn Cache::refresh\n"
    );

    let python = ripsem(&dir.path, &["symbol", "refresh", "-t", "py"]);
    assert_eq!(stdout(&python), "tools/sync.py:1-2  fn refresh\n");

    let not_python = ripsem(&dir.path, &["symbol", "refresh", "--lang", "!py", "--json"]);
    let rows: serde_json::Value = serde_json::from_str(&stdout(&not_python)).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 2, "{rows}");

    let one_file = ripsem(&dir.path, &["symbol", "refresh", "-g", "src/cache.rs"]);
    assert_eq!(stdout(&one_file), "src/cache.rs:4-4  fn Cache::refresh\n");

    let nowhere = ripsem(&dir.path, &["symbol", "refresh", "--in", "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(1), "{}", stderr(&nowhere));
    assert!(
        stderr(&nowhere).contains("nothing is indexed under 'nowhere'"),
        "{}",
        stderr(&nowhere)
    );
}

/// Without the treesitter feature a file has no declarations, so `symbol` says
/// so instead of reporting that the name is not declared anywhere.
#[cfg(not(feature = "treesitter"))]
#[test]
fn symbol_says_when_the_build_cannot_name_declarations() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn verify() {}\n");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let out = ripsem(&dir.path, &["symbol", "verify"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("treesitter"), "{}", stderr(&out));
}

/// Without the treesitter feature a file has no declarations, so `outline`
/// says so instead of printing an empty list as if the file had none.
#[cfg(not(feature = "treesitter"))]
#[test]
fn outline_says_when_the_build_cannot_name_declarations() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn verify() {}\n");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let out = ripsem(&dir.path, &["outline", "src/auth.rs"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("treesitter"), "{}", stderr(&out));
}

/// An agent reads the output through a pipe, and a hit shown as three lines
/// sends it to open the file for the rest.
#[cfg(feature = "treesitter")]
#[test]
fn piped_output_shows_the_first_hits_in_full() {
    let dir = TempDir::new();
    let body: String = (0..12)
        .map(|i| format!("    let step_{i} = {i};\n"))
        .collect();
    dir.write(
        "src/lib.rs",
        &format!("fn settle_the_ledger() {{\n{body}    finish();\n}}\n"),
    );
    assert!(ripsem(&dir.path, &["init"]).status.success());
    assert!(
        ripsem(&dir.path, &["model", "backend", "hash"])
            .status
            .success()
    );
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let out = stdout(&ripsem(&dir.path, &["search", "settle_the_ledger"]));
    assert!(out.contains("finish();"), "{out}");
    let short = stdout(&ripsem(
        &dir.path,
        &["search", "settle_the_ledger", "--context", "2"],
    ));
    assert!(!short.contains("finish();"), "{short}");
}

#[cfg(feature = "treesitter")]
#[test]
fn grep_style_context_flags_show_lines_around_the_matching_line() {
    let dir = TempDir::new();
    dir.write(
        "src/ledger.rs",
        "fn compute_total() {\n    let a = 1;\n    let b = 2;\n    let ledger_balance = a + b;\n    let c = 3;\n    let d = 4;\n    finish();\n}\n",
    );
    assert!(ripsem(&dir.path, &["init"]).status.success());
    assert!(
        ripsem(&dir.path, &["model", "backend", "hash"])
            .status
            .success()
    );
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let after = stdout(&ripsem(&dir.path, &["search", "ledger_balance", "-A", "1"]));
    assert!(after.contains("let ledger_balance = a + b;"), "{after}");
    assert!(after.contains("let c = 3;"), "{after}");
    assert!(!after.contains("let b = 2;"), "{after}");
    assert!(!after.contains("let d = 4;"), "{after}");

    let before = stdout(&ripsem(&dir.path, &["search", "ledger_balance", "-B", "1"]));
    assert!(before.contains("let b = 2;"), "{before}");
    assert!(!before.contains("let c = 3;"), "{before}");

    let around = stdout(&ripsem(&dir.path, &["search", "ledger_balance", "-C", "1"]));
    assert!(around.contains("let b = 2;"), "{around}");
    assert!(around.contains("let c = 3;"), "{around}");
    assert!(!around.contains("let a = 1;"), "{around}");

    let split = stdout(&ripsem(
        &dir.path,
        &["search", "ledger_balance", "-C", "2", "-A", "0"],
    ));
    assert!(split.contains("let a = 1;"), "{split}");
    assert!(!split.contains("let c = 3;"), "{split}");

    let clash = ripsem(
        &dir.path,
        &["search", "ledger_balance", "-C", "1", "--context", "2"],
    );
    assert!(!clash.status.success(), "{}", stdout(&clash));
}

#[test]
fn a_reader_that_goes_away_is_not_a_panic() {
    let dir = TempDir::new();
    for n in 0..400 {
        dir.write(
            &format!("src/module_with_a_long_name_{n:04}.rs"),
            "fn f() {}",
        );
    }
    for args in [&["index", "--dry-run"][..], &["completions", "powershell"]] {
        let mut child = ripsem_command()
            .args(args)
            .current_dir(&dir.path)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        let out = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("panicked"), "{args:?}: {stderr}");
    }
}

#[test]
fn a_limit_or_score_that_cannot_match_is_an_error() {
    let dir = TempDir::new();
    for args in [
        &["search", "x", "-k", "0"][..],
        &["search", "x", "--min-score", "2"],
        &["search", "x", "--min-score", "-0.5"],
        &["search", "x", "--min-score", "NaN"],
    ] {
        let out = ripsem(&dir.path, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", stderr(&out));
    }
}

#[test]
fn an_offset_that_is_not_a_whole_number_says_so() {
    let dir = TempDir::new();
    for value in ["1e3", "1.5", "ten"] {
        let out = ripsem(&dir.path, &["search", "x", "--offset", value]);
        assert_eq!(out.status.code(), Some(2), "{value}: {}", stderr(&out));
        let err = stderr(&out);
        assert!(
            err.contains("must be a whole number, 0 or more"),
            "{value}: {err}"
        );
    }
}

#[test]
fn a_path_that_is_a_file_is_not_a_directory() {
    let dir = TempDir::new();
    dir.write("main.rs", "fn main() {}");
    let file = dir.path.join("main.rs");
    let out = ripsem(&dir.path, &["--path", file.to_str().unwrap(), "status"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("not a directory"), "{}", stderr(&out));
}

#[cfg(feature = "fastembed")]
#[test]
fn a_model_that_cannot_be_fetched_says_what_to_do() {
    let dir = TempDir::new();
    dir.write("a.rs", "fn a() {}");
    let models = dir.path.join("models");
    let out = ripsem_command()
        .args(["index"])
        .current_dir(&dir.path)
        .env("RIPSEM_MODEL_DIR", &models)
        .env("HF_ENDPOINT", "http://127.0.0.1:9")
        .output()
        .unwrap();
    let message = stderr(&out);
    assert!(!out.status.success(), "{message}");
    assert!(models.is_dir(), "the override was not used: {message}");
    for expected in [
        "bge-small-en-v1.5",
        models.to_str().unwrap(),
        "ripsem model backend hash",
    ] {
        assert!(
            message.contains(expected),
            "{expected:?} missing from {message}"
        );
    }
}

/// Ten files that fit the query, five of them in `.rs` files.
fn paged_tree() -> TempDir {
    let dir = TempDir::new();
    for i in 0..5 {
        dir.write(
            &format!("src/auth{i}.rs"),
            &format!("fn auth{i}() {{ verify password create session token }}"),
        );
        dir.write(
            &format!("docs/note{i}.md"),
            &format!("note {i}: verify the setup first"),
        );
    }
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    ripsem(&dir.path, &["index"]);
    dir
}

/// The `path:start-end` heads of what a search printed.
fn heads(output: &Output) -> Vec<String> {
    stdout(output)
        .lines()
        .filter(|l| !l.starts_with(' '))
        .filter_map(|l| l.split("  ").next())
        .filter(|h| h.contains(".rs:") || h.contains(".md:"))
        .map(str::to_string)
        .collect()
}

#[test]
fn an_offset_reads_the_next_page_and_says_when_more_follow() {
    let dir = paged_tree();
    let query = "verify password create session token";
    let page = |limit: &str, offset: &str, extra: &[&str]| {
        let mut args = vec!["search", query, "-k", limit, "--offset", offset];
        args.extend_from_slice(extra);
        ripsem(&dir.path, &args)
    };
    let all = page("50", "0", &[]);
    assert_eq!(heads(&all).len(), 10, "{}", stdout(&all));
    assert!(!stdout(&all).contains("--offset"), "{}", stdout(&all));

    let mut joined = Vec::new();
    for offset in ["0", "4", "8"] {
        let out = page("4", offset, &[]);
        let text = stdout(&out);
        let next = offset.parse::<usize>().unwrap() + 4;
        let line = format!("more results below this; pass --offset {next} to see them");
        assert_eq!(text.contains(&line), next < 10, "{text}");
        if next < 10 {
            assert_eq!(
                text.trim_end().lines().last(),
                Some(line.as_str()),
                "{text}"
            );
        }
        joined.extend(heads(&out));
    }
    assert_eq!(joined, heads(&all));

    let past = page("4", "10", &[]);
    assert!(past.status.success(), "{}", stderr(&past));
    assert_eq!(stdout(&past).trim(), "no further matches");
}

#[test]
fn a_count_past_the_last_page_says_no_further_matches() {
    let dir = paged_tree();
    let query = "verify password create session token";
    let past = ripsem(
        &dir.path,
        &["search", query, "--count-by-file", "--offset", "40"],
    );
    assert!(past.status.success(), "{}", stderr(&past));
    assert_eq!(stdout(&past).trim(), "no further matches");
}

#[test]
fn files_with_matches_lists_each_file_once_in_ranking_order() {
    let dir = paged_tree();
    let query = "verify password create session token";
    let out = ripsem(&dir.path, &["search", query, "-k", "50", "-l"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    let listed: Vec<&str> = text.lines().collect();
    assert_eq!(listed.len(), 10, "{text}");
    let mut unique = listed.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), 10, "{text}");

    let json = ripsem(&dir.path, &["search", query, "-k", "50", "-l", "--json"]);
    let paths: Vec<String> = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(paths, listed);

    let none = ripsem(
        &dir.path,
        &["search", "quantum entanglement", "-l", "--min-score", "0.5"],
    );
    assert!(none.stdout.is_empty(), "{}", stdout(&none));
    assert!(stderr(&none).contains("no matches"), "{}", stderr(&none));

    let clash = ripsem(&dir.path, &["search", query, "-l", "--count-by-file"]);
    assert_eq!(clash.status.code(), Some(2), "{}", stderr(&clash));
}

#[test]
fn vimgrep_prints_one_path_line_column_text_line_per_hit() {
    let dir = TempDir::new();
    dir.write(
        "src/my file.rs",
        "\n    fn login(user: &str) {\n\tverify password\n    }\n",
    );
    dir.write("src/other.rs", "fn logout(user: &str) { end session }");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let out = ripsem(&dir.path, &["search", "verify password", "--vimgrep"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    let lines: Vec<&str> = text.lines().collect();
    let hits = ripsem(&dir.path, &["search", "verify password", "--json"]);
    let hits: Vec<serde_json::Value> = serde_json::from_str(&stdout(&hits)).unwrap();
    assert_eq!(lines.len(), hits.len(), "{text}");
    for line in &lines {
        let parts: Vec<&str> = line.splitn(4, ':').collect();
        assert_eq!(parts.len(), 4, "{line}");
        assert!(parts[1].parse::<usize>().is_ok(), "{line}");
        assert_eq!(parts[2], "1", "{line}");
        assert!(
            !parts[3].starts_with(' ') && !parts[3].ends_with(' '),
            "{line}"
        );
    }
    assert!(
        lines.contains(&"src/my file.rs:2:1:fn login(user: &str) {"),
        "{text}"
    );
    assert!(!text.contains('\x1b'), "{text}");

    for clash in [
        vec!["search", "verify password", "--vimgrep", "--json"],
        vec!["search", "verify password", "--vimgrep", "-l"],
        vec!["search", "verify password", "--vimgrep", "-q"],
        vec!["search", "verify password", "--vimgrep", "--count-by-file"],
    ] {
        let out = ripsem(&dir.path, &clash);
        assert_eq!(out.status.code(), Some(2), "{clash:?}");
    }
}

#[test]
fn null_ends_each_listed_path_with_a_nul_byte() {
    let dir = TempDir::new();
    dir.write("src/my file.rs", "fn login(user: &str) { verify password }");
    dir.write("src/other.rs", "fn logout(user: &str) { end session }");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let out = ripsem(&dir.path, &["search", "verify password", "-l", "-0"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let plain = ripsem(&dir.path, &["search", "verify password", "-l"]);
    let mut lines: Vec<String> = stdout(&plain).lines().map(str::to_string).collect();
    let mut paths: Vec<String> = out
        .stdout
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8(p.to_vec()).unwrap())
        .collect();
    lines.sort();
    paths.sort();
    assert!(paths.contains(&"src/my file.rs".to_string()), "{paths:?}");
    assert_eq!(paths, lines);
    assert!(out.stdout.ends_with(&[0]));

    let none = ripsem(
        &dir.path,
        &[
            "search",
            "quantum entanglement",
            "-l",
            "-0",
            "--min-score",
            "0.5",
        ],
    );
    assert!(none.status.success());
    assert!(none.stdout.is_empty(), "{}", stdout(&none));

    let bare = ripsem(&dir.path, &["search", "verify password", "-0"]);
    assert_eq!(bare.status.code(), Some(2), "{}", stderr(&bare));
    let json = ripsem(
        &dir.path,
        &["search", "verify password", "-l", "-0", "--json"],
    );
    assert_eq!(json.status.code(), Some(2), "{}", stderr(&json));
    for clash in ["--count-by-file", "--vimgrep", "--jsonl"] {
        let out = ripsem(&dir.path, &["search", "verify password", "-0", clash]);
        assert_eq!(out.status.code(), Some(2), "{clash}");
        assert!(stderr(&out).contains("cannot be used"), "{}", stderr(&out));
        assert!(out.stdout.is_empty(), "{clash}");
    }
}

#[test]
fn symbol_null_is_refused_without_files_with_matches_whatever_else_is_given() {
    let dir = TempDir::new();
    dir.write("src/login.rs", "fn login(user: &str) { verify password }");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    for other in [None, Some("--json"), Some("--vimgrep"), Some("-q")] {
        let mut args = vec!["symbol", "login", "-0"];
        args.extend(other);
        let out = ripsem(&dir.path, &args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", stderr(&out));
        assert!(out.stdout.is_empty(), "{args:?}");
    }
    if cfg!(feature = "treesitter") {
        let listed = ripsem(&dir.path, &["symbol", "login", "-l", "-0"]);
        assert!(listed.status.success(), "{}", stderr(&listed));
        assert_eq!(listed.stdout, b"src/login.rs\0");
    }
}

#[test]
fn sort_path_is_refused_with_count_by_file_but_not_with_files_with_matches() {
    let dir = TempDir::new();
    dir.write("src/login.rs", "fn login(user: &str) { verify password }");
    dir.write("src/logout.rs", "fn logout(user: &str) { end session }");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    for args in [
        vec!["search", "verify password", "-c", "--sort", "path"],
        vec!["similar", "src/login.rs", "-c", "--sort", "path"],
        vec!["callers", "login", "-c", "--sort", "path"],
    ] {
        let out = ripsem(&dir.path, &args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(stderr(&out).contains("--sort path"), "{}", stderr(&out));
        assert!(out.stdout.is_empty(), "{args:?}");
    }

    let listed = ripsem(
        &dir.path,
        &["search", "verify password", "-l", "--sort", "path"],
    );
    assert!(listed.status.success(), "{}", stderr(&listed));
    let text = stdout(&listed);
    let paths: Vec<&str> = text.lines().collect();
    assert_eq!(paths, ["src/login.rs", "src/logout.rs"], "{text}");
}

#[test]
fn similar_finds_the_places_nearest_to_a_location_and_leaves_its_own_out() {
    let dir = paged_tree();
    let found = ripsem(&dir.path, &["similar", "src/auth0.rs"]);
    assert!(found.status.success(), "{}", stderr(&found));
    let shown = heads(&found);
    assert!(!shown.is_empty(), "{}", stdout(&found));
    assert!(
        shown.iter().all(|h| !h.starts_with("src/auth0.rs:")),
        "{shown:?}"
    );
    assert!(
        shown.iter().any(|h| h.starts_with("src/auth1.rs:")),
        "{shown:?}"
    );

    let by_line = ripsem(&dir.path, &["similar", "src/auth0.rs:1-1", "--json"]);
    assert!(by_line.status.success(), "{}", stderr(&by_line));
    let rows: Vec<serde_json::Value> = serde_json::from_str(&stdout(&by_line)).unwrap();
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|r| r["path"] != "src/auth0.rs"));
}

#[test]
fn similar_names_its_errors() {
    let dir = paged_tree();
    for (target, expected) in [
        ("src/nothere.rs", "is not in the index"),
        ("src/auth0.rs:9", "has 1 line, so line 9 is out of range"),
        ("src/auth0.rs:3-2", "comes before line 3"),
        ("src/auth0.rs:0", "line numbers start at 1"),
        (
            "src/auth0.rs:99999999999999999999",
            "is too large to be a line number",
        ),
        (
            "src/auth0.rs:abc",
            "a line range is PATH:LINE or PATH:LINE-LINE",
        ),
        (
            "src/auth0.rs:1-",
            "a line range is PATH:LINE or PATH:LINE-LINE",
        ),
        (
            "src/auth0.rs:1-2-3",
            "a line range is PATH:LINE or PATH:LINE-LINE",
        ),
        (
            "src/auth0.rs:1:2:3",
            "a place is PATH:LINE:COLUMN at most, with nothing after the column",
        ),
        ("src", "is a directory; `similar` takes a file"),
        ("", "the target is empty"),
    ] {
        let out = ripsem(&dir.path, &["similar", target]);
        assert_eq!(out.status.code(), Some(1), "{target}: {}", stdout(&out));
        assert!(
            stderr(&out).contains(expected),
            "{target}: {}",
            stderr(&out)
        );
    }
}

#[test]
fn similar_takes_the_filters_and_output_of_search() {
    let dir = paged_tree();
    let docs = ripsem(
        &dir.path,
        &["similar", "src/auth0.rs", "--lang", "md", "-l"],
    );
    assert!(docs.status.success(), "{}", stderr(&docs));
    let listed = stdout(&docs);
    assert!(
        !listed.is_empty() && listed.lines().all(|l| l.ends_with(".md")),
        "{listed}"
    );

    let none = ripsem(
        &dir.path,
        &["similar", "src/auth0.rs", "--min-score", "1", "-q"],
    );
    assert_eq!(none.status.code(), Some(1), "{}", stderr(&none));
}

#[test]
fn similar_refreshes_the_index_before_it_reads_a_changed_file() {
    let dir = paged_tree();
    dir.write("src/auth0.rs", "fn auth0() {}\nfn extra() {}\n");
    let out = ripsem(&dir.path, &["similar", "src/auth0.rs:2"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

/// Makes the repository of `dir` and commits every file in it as `base`.
fn commit_all(dir: &TempDir) {
    git(&dir.path, &["init", "-q"]);
    git(&dir.path, &["add", "-A"]);
    git(
        &dir.path,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "base",
        ],
    );
}

#[test]
fn a_revision_missing_from_a_shallow_clone_says_so_and_how_to_fetch_it() {
    let origin = TempDir::new();
    origin.write("src/a.rs", "fn a() {}\n");
    commit_all(&origin);
    origin.write("src/a.rs", "fn a() { b(); }\n");
    commit_all(&origin);

    let base = TempDir::new();
    let url = format!(
        "file://{}",
        origin.path.display().to_string().replace('\\', "/")
    );
    git(
        &base.path,
        &["clone", "-q", "--depth", "1", &url, "shallow"],
    );
    let clone = base.path.join("shallow");
    ripsem(&clone, &["index"]);

    let out = ripsem(&clone, &["search", "fn", "--since", "HEAD~1", "-l"]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(err.contains("unknown revision 'HEAD~1'"), "{err}");
    assert!(err.contains("shallow clone"), "{err}");
    assert!(err.contains("git fetch --unshallow"), "{err}");
}

#[test]
fn a_plain_unknown_name_in_a_shallow_clone_gets_no_shallow_hint() {
    let origin = TempDir::new();
    origin.write("src/a.rs", "fn a() {}\n");
    commit_all(&origin);
    let base = TempDir::new();
    let url = format!(
        "file://{}",
        origin.path.display().to_string().replace('\\', "/")
    );
    git(
        &base.path,
        &["clone", "-q", "--depth", "1", &url, "shallow"],
    );
    let clone = base.path.join("shallow");
    ripsem(&clone, &["index"]);

    let out = ripsem(&clone, &["search", "fn", "--since", "nosuchrev", "-l"]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(err.contains("unknown revision 'nosuchrev'"), "{err}");
    assert!(!err.contains("shallow"), "{err}");
}

#[test]
fn since_takes_a_revision_named_like_a_directory() {
    let dir = paged_tree();
    commit_all(&dir);
    git(&dir.path, &["branch", "docs"]);
    dir.write("docs/fresh.md", "verify password, written after the commit");

    let out = ripsem(
        &dir.path,
        &["search", "verify password", "--since", "docs", "--json"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let rows: Vec<serde_json::Value> = serde_json::from_str(&stdout(&out)).unwrap();
    assert!(
        rows.iter().all(|r| r["path"] == "docs/fresh.md") && !rows.is_empty(),
        "{}",
        stdout(&out)
    );
}

#[test]
fn since_limits_a_search_to_the_files_changed_since_a_revision() {
    let dir = paged_tree();
    commit_all(&dir);
    dir.write(
        "src/auth0.rs",
        "fn auth0() { verify password create session token }\nfn more() {}\n",
    );
    dir.write("docs/fresh.md", "verify password, written after the commit");

    let query = "verify password create session token";
    let out = ripsem(
        &dir.path,
        &["search", query, "--since", "HEAD", "--json", "-k", "50"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let rows: Vec<serde_json::Value> = serde_json::from_str(&stdout(&out)).unwrap();
    let paths: Vec<&str> = rows.iter().map(|r| r["path"].as_str().unwrap()).collect();
    assert!(!paths.is_empty(), "{}", stdout(&out));
    assert!(
        paths
            .iter()
            .all(|p| *p == "src/auth0.rs" || *p == "docs/fresh.md"),
        "{paths:?}"
    );
    assert!(paths.contains(&"src/auth0.rs"), "{paths:?}");

    let unknown = ripsem(&dir.path, &["search", query, "--since", "no-such-rev"]);
    assert_eq!(unknown.status.code(), Some(1));
    assert!(
        stderr(&unknown).contains("unknown revision 'no-such-rev'"),
        "{}",
        stderr(&unknown)
    );

    let flag = ripsem(&dir.path, &["search", query, "--since=--output=x"]);
    assert_eq!(flag.status.code(), Some(1));
    assert!(
        stderr(&flag).contains("is not a revision"),
        "{}",
        stderr(&flag)
    );

    let plain = paged_tree();
    let outside = ripsem(&plain.path, &["search", query, "--since", "HEAD"]);
    assert_eq!(outside.status.code(), Some(1));
    assert!(
        stderr(&outside).contains("not in a git repository"),
        "{}",
        stderr(&outside)
    );
    assert!(
        !stderr(&outside).contains("fatal:"),
        "git's own message should not be repeated: {}",
        stderr(&outside)
    );

    let without_git = ripsem_command()
        .args(["search", query, "--since", "HEAD"])
        .env("PATH", "")
        .current_dir(&dir.path)
        .output()
        .unwrap();
    assert_eq!(without_git.status.code(), Some(1));
    assert!(
        stderr(&without_git).contains("could not run git"),
        "{}",
        stderr(&without_git)
    );
    assert!(
        !stderr(&without_git).contains("not in a git repository"),
        "{}",
        stderr(&without_git)
    );
}

#[test]
fn sort_by_path_orders_the_page_by_path_then_line() {
    let dir = paged_tree();
    let query = "verify password create session token";
    let rows = |args: &[&str]| -> Vec<(String, u64)> {
        let mut all = vec!["search", query, "-k", "50", "--json"];
        all.extend_from_slice(args);
        let found: Vec<serde_json::Value> =
            serde_json::from_str(&stdout(&ripsem(&dir.path, &all))).unwrap();
        found
            .iter()
            .map(|r| {
                (
                    r["path"].as_str().unwrap().to_string(),
                    r["start_line"].as_u64().unwrap(),
                )
            })
            .collect()
    };
    let by_path = rows(&["--sort", "path"]);
    assert_eq!(by_path.len(), 10);
    let mut sorted = by_path.clone();
    sorted.sort();
    assert_eq!(by_path, sorted);
    let mut by_score = rows(&[]);
    by_score.sort();
    assert_eq!(by_path, by_score);

    let bad = ripsem(&dir.path, &["search", query, "--sort", "size"]);
    assert_eq!(bad.status.code(), Some(2), "{}", stderr(&bad));
}

#[test]
fn a_query_piped_on_stdin_is_searched_like_one_typed() {
    let dir = paged_tree();
    let query = "verify password create session token";
    let typed = ripsem(&dir.path, &["search", query, "--json"]);
    let dash = ripsem_with_stdin(&dir.path, &["search", "-", "--json"], &format!("{query}\n"));
    assert!(dash.status.success(), "{}", stderr(&dash));
    assert_eq!(stdout(&dash), stdout(&typed));
    let bare = ripsem_with_stdin(&dir.path, &["search", "--json"], &format!("{query}\r\n"));
    assert_eq!(stdout(&bare), stdout(&typed));

    let empty = ripsem_with_stdin(&dir.path, &["search", "-"], "\n");
    assert_eq!(empty.status.code(), Some(1));
    assert!(
        stderr(&empty).contains("the query is empty"),
        "{}",
        stderr(&empty)
    );
}

#[test]
fn quiet_search_prints_nothing_and_exits_by_whether_a_hit_is_left() {
    let dir = paged_tree();
    let query = "verify password create session token";
    let found = ripsem(&dir.path, &["search", query, "-q"]);
    assert!(found.status.success(), "{}", stderr(&found));
    assert!(stdout(&found).is_empty(), "{}", stdout(&found));

    let none = ripsem(
        &dir.path,
        &["search", "quantum entanglement", "--min-score", "0.5", "-q"],
    );
    assert_eq!(none.status.code(), Some(1), "{}", stderr(&none));
    assert!(stdout(&none).is_empty(), "{}", stdout(&none));
}

#[test]
fn the_json_of_a_page_is_the_same_array_of_hits() {
    let dir = paged_tree();
    let query = "verify password create session token";
    let rows = |args: &[&str]| -> Vec<serde_json::Value> {
        let mut all = vec!["search", query, "--json"];
        all.extend_from_slice(args);
        serde_json::from_str(&stdout(&ripsem(&dir.path, &all))).unwrap()
    };

    let first = rows(&["-k", "4"]);
    assert_eq!(first.len(), 4);
    // A page is the same array of hits as before, with the same fields and no others.
    let fields = [
        "end_line",
        "kind",
        "path",
        "score",
        "snippet",
        "start_line",
        "symbol",
    ];
    for row in &first {
        let mut names: Vec<&str> = row
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        names.sort_unstable();
        assert_eq!(names, fields);
    }
    // A page shorter than the limit is the last one.
    let last = rows(&["-k", "4", "--offset", "8"]);
    assert_eq!(last.len(), 2);
    assert!(rows(&["--offset", "40"]).is_empty());
}

#[test]
fn an_offset_follows_a_language_a_glob_a_path_and_a_threshold() {
    let dir = paged_tree();
    let query = "verify password create session token";
    for filter in [
        &["--lang", "rust"][..],
        &["-g", "*.rs"],
        &["--in", "src"],
        &["--min-score", "1"],
    ] {
        let ask = |limit: &str, offset: &str| {
            let mut args = vec!["search", query, "-k", limit, "--offset", offset];
            args.extend_from_slice(filter);
            ripsem(&dir.path, &args)
        };
        let all = heads(&ask("50", "0"));
        assert_eq!(all.len(), 5, "{filter:?}");
        let (first, second) = (ask("3", "0"), ask("3", "3"));
        assert!(
            stdout(&first).contains("pass --offset 3 to see them"),
            "{filter:?}: {}",
            stdout(&first)
        );
        assert!(!stdout(&second).contains("--offset"), "{filter:?}");
        let joined: Vec<String> = heads(&first).into_iter().chain(heads(&second)).collect();
        assert_eq!(joined, all, "{filter:?}");
    }
}

#[test]
fn an_offset_that_is_not_a_count_is_an_error() {
    let dir = TempDir::new();
    for offset in ["-1", "two", "1.5"] {
        let out = ripsem(&dir.path, &["search", "x", "--offset", offset]);
        assert_eq!(out.status.code(), Some(2), "{offset}: {}", stderr(&out));
    }
}

#[test]
fn a_regex_keeps_the_hits_whose_code_matches() {
    let dir = paged_tree();
    let query = "verify password create session token";
    let all = heads(&ripsem(&dir.path, &["search", query, "-k", "50"]));
    let wanted: Vec<String> = all
        .iter()
        .filter(|h| h.contains("auth2.rs") || h.contains("auth4.rs"))
        .cloned()
        .collect();
    assert_eq!(wanted.len(), 2);

    for flag in ["-e", "--regex"] {
        let out = ripsem(&dir.path, &["search", query, flag, r"auth[24]\("]);
        assert!(out.status.success(), "{}", stderr(&out));
        assert_eq!(heads(&out), wanted, "{flag}");
    }
    // Inline flags, other filters and paging all go with it.
    let folded = ripsem(
        &dir.path,
        &["search", query, "-e", "(?i)AUTH", "--lang", "rust"],
    );
    assert_eq!(heads(&folded).len(), 5, "{}", stdout(&folded));
    let page = ripsem(
        &dir.path,
        &["search", query, "-e", "(?i)auth|note", "-k", "6"],
    );
    assert!(stdout(&page).contains("pass --offset 6 to see them"));
    let rest = ripsem(
        &dir.path,
        &[
            "search",
            query,
            "-e",
            "(?i)auth|note",
            "-k",
            "6",
            "--offset",
            "6",
        ],
    );
    assert_eq!(heads(&rest).len(), 4);
    assert!(!stdout(&rest).contains("--offset"));
    let none = ripsem(&dir.path, &["search", query, "-e", "nothing like this"]);
    assert!(none.status.success());
    assert_eq!(stdout(&none).trim(), "no matches");
}

#[test]
fn a_regex_that_does_not_parse_is_an_error_before_any_search() {
    // No project here: the pattern is refused before an index is looked for.
    let dir = TempDir::new();
    for pattern in ["foo(", "[a-", "((a{100}){100}){100}"] {
        let out = ripsem(&dir.path, &["search", "x", "-e", pattern]);
        assert_eq!(out.status.code(), Some(1), "{pattern}");
        let message = stderr(&out);
        assert!(message.contains("invalid regex"), "{pattern}: {message}");
        assert_eq!(message.trim().lines().count(), 1, "{pattern}: {message}");
    }
}

fn ripsem_hashing(cwd: &Path, args: &[&str], value: &str) -> Output {
    ripsem_command()
        .args(args)
        .current_dir(cwd)
        .env("RIPSEM_HASH_ALL", value)
        .output()
        .unwrap()
}

/// A file rewritten with the size and the time it had is not seen by a run
/// that trusts the stat the index stored. `RIPSEM_HASH_ALL=1` and `index
/// --force` read every file, for `status` as for `index`.
#[test]
fn every_file_is_hashed_when_asked_and_not_otherwise() {
    let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
    let set_modified = |dir: &TempDir, name: &str| {
        std::fs::File::options()
            .write(true)
            .open(dir.path.join(name))
            .unwrap()
            .set_modified(aged)
            .unwrap();
    };
    let modified = |output: &Output| -> u64 {
        let report: serde_json::Value = serde_json::from_str(&stdout(output)).unwrap();
        report["index"]["drift"]["modified"].as_u64().unwrap()
    };

    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie");
    dir.write("b.rs", "delta echo foxtrot");
    set_modified(&dir, "a.rs");
    set_modified(&dir, "b.rs");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    let first = stdout(&ripsem(&dir.path, &["index"]));
    assert!(
        first.starts_with("2 files: 2 changed, 0 unchanged"),
        "{first}"
    );

    dir.write("a.rs", "omega bravo charlie");
    set_modified(&dir, "a.rs");
    assert_eq!(modified(&ripsem(&dir.path, &["status", "--json"])), 0);
    for value in ["0", "true", ""] {
        let status = ripsem_hashing(&dir.path, &["status", "--json"], value);
        assert_eq!(modified(&status), 0, "RIPSEM_HASH_ALL={value}");
    }
    assert_eq!(
        modified(&ripsem_hashing(&dir.path, &["status", "--json"], "1")),
        1
    );
    let plain = stdout(&ripsem(&dir.path, &["index"]));
    assert!(
        plain.starts_with("2 files: 0 changed, 2 unchanged"),
        "{plain}"
    );

    let hashed = stdout(&ripsem_hashing(&dir.path, &["index"], "1"));
    assert!(
        hashed.starts_with("2 files: 1 changed, 1 unchanged"),
        "{hashed}"
    );
    assert_eq!(modified(&ripsem(&dir.path, &["status", "--json"])), 0);

    dir.write("b.rs", "sigma echo foxtrot");
    set_modified(&dir, "b.rs");
    let forced = stdout(&ripsem(&dir.path, &["index", "--force"]));
    assert!(
        forced.starts_with("2 files: 2 changed, 0 unchanged"),
        "{forced}"
    );
    let found = ripsem(&dir.path, &["search", "sigma echo", "--json", "-k", "1"]);
    assert!(stdout(&found).contains("b.rs"), "{}", stdout(&found));
}

/// A file rewritten with the size and the time it had keeps its old text in
/// the index, and a search must not print that text as the file's contents.
#[test]
fn a_same_size_rewrite_does_not_print_its_old_text() {
    let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
    let set_modified = |dir: &TempDir| {
        std::fs::File::options()
            .write(true)
            .open(dir.path.join("a.rs"))
            .unwrap()
            .set_modified(aged)
            .unwrap();
    };

    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie");
    set_modified(&dir);
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    dir.write("a.rs", "omega bravo charlie");
    set_modified(&dir);
    let old = ripsem(&dir.path, &["search", "alpha bravo", "--json"]);
    assert!(
        !stdout(&old).contains("alpha bravo charlie"),
        "{}",
        stdout(&old)
    );
    let new = ripsem(&dir.path, &["search", "omega bravo", "--json", "-k", "1"]);
    assert!(
        stdout(&new).contains("omega bravo charlie"),
        "{}",
        stdout(&new)
    );
}

/// `status --verify` reads the indexed files and names the one whose content
/// changed under the same size and time, which the stat check cannot see. Plain
/// `status` still judges the tree by stat, and the JSON gains the list only
/// when asked for it.
#[test]
fn status_verify_names_a_file_the_stat_cannot_show() {
    let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
    let set_modified = |dir: &TempDir, name: &str| {
        std::fs::File::options()
            .write(true)
            .open(dir.path.join(name))
            .unwrap()
            .set_modified(aged)
            .unwrap();
    };
    let listed = |output: &Output| -> Vec<String> {
        stdout(output)
            .lines()
            .filter_map(|l| l.strip_prefix("  "))
            .map(String::from)
            .collect()
    };

    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie");
    dir.write("b.rs", "delta echo foxtrot");
    set_modified(&dir, "a.rs");
    set_modified(&dir, "b.rs");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let clean = ripsem(&dir.path, &["status", "--verify"]);
    assert!(clean.status.success());
    assert!(
        stdout(&clean).contains("every indexed file matches"),
        "{}",
        stdout(&clean)
    );

    dir.write("a.rs", "omega bravo charlie");
    set_modified(&dir, "a.rs");
    let plain = ripsem(&dir.path, &["status"]);
    assert!(plain.status.success());
    assert!(
        stdout(&plain).contains("tree:   matches the index"),
        "{}",
        stdout(&plain)
    );
    assert!(!stdout(&plain).contains("verify:"));

    let verified = ripsem(&dir.path, &["status", "--verify"]);
    assert!(verified.status.success());
    assert!(
        stdout(&verified).contains("verify: 1 file changed or gone on disk"),
        "{}",
        stdout(&verified)
    );
    assert_eq!(listed(&verified), ["a.rs"], "{}", stdout(&verified));

    let json = ripsem(&dir.path, &["status", "--verify", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(v["index"]["changed_on_disk"], json!(["a.rs"]));
    let plain_json = ripsem(&dir.path, &["status", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&stdout(&plain_json)).unwrap();
    assert!(v["index"].get("changed_on_disk").is_none());

    std::fs::remove_file(dir.path.join("a.rs")).unwrap();
    let gone = ripsem(&dir.path, &["status", "--verify"]);
    assert!(
        stdout(&gone).contains("verify: 1 file changed or gone on disk"),
        "{}",
        stdout(&gone)
    );
    assert_eq!(listed(&gone), ["a.rs"], "{}", stdout(&gone));
}

/// Each way a file can differ from its indexed self while the index still
/// holds the old text: a rewrite that moves lines under the same size and time,
/// a file that became binary, one deleted, one replaced by a directory, and one
/// renamed with its content. A search answers from the current file or not at
/// all, never with the old text, and never panics.
#[test]
fn a_search_never_answers_from_text_the_file_no_longer_holds() {
    let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
    let set_modified = |dir: &TempDir, name: &str| {
        std::fs::File::options()
            .write(true)
            .open(dir.path.join(name))
            .unwrap()
            .set_modified(aged)
            .unwrap();
    };
    let found = |dir: &TempDir, query: &str| -> serde_json::Value {
        let out = ripsem(&dir.path, &["search", query, "--json"]);
        assert!(out.status.success(), "{query}: {}", stderr(&out));
        assert!(!stderr(&out).contains("panicked"), "{}", stderr(&out));
        serde_json::from_str(&stdout(&out)).unwrap_or(json!([]))
    };

    let dir = TempDir::new();
    dir.write("moved.rs", "fn alpha() {}\nfn bravo() {}\n");
    dir.write("binary.rs", "fn charlie() {}\n");
    dir.write("gone.rs", "fn delta() {}\n");
    dir.write("dir.rs", "fn echo() {}\n");
    dir.write("renamed.rs", "fn foxtrot() {}\n");
    for name in ["moved.rs", "binary.rs", "gone.rs", "dir.rs", "renamed.rs"] {
        set_modified(&dir, name);
    }
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    dir.write("moved.rs", "fn bravo() {}\nfn alpha() {}\n");
    set_modified(&dir, "moved.rs");
    let hits = found(&dir, "bravo");
    assert_eq!(hits[0]["path"], "moved.rs", "{hits}");
    assert_eq!(hits[0]["start_line"], 1, "{hits}");
    assert!(hits[0]["snippet"].as_str().unwrap().starts_with("fn bravo"));

    std::fs::write(
        dir.path.join("binary.rs"),
        [0u8, 159, 146, 150, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
    )
    .unwrap();
    set_modified(&dir, "binary.rs");
    assert!(
        found(&dir, "charlie")
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["path"] != "binary.rs")
    );

    std::fs::remove_file(dir.path.join("gone.rs")).unwrap();
    assert!(
        found(&dir, "delta")
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["path"] != "gone.rs")
    );

    std::fs::remove_file(dir.path.join("dir.rs")).unwrap();
    std::fs::create_dir_all(dir.path.join("dir.rs")).unwrap();
    dir.write("dir.rs/inner.rs", "fn golf() {}\n");
    assert!(
        found(&dir, "echo")
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["path"] != "dir.rs")
    );
    assert_eq!(found(&dir, "golf")[0]["path"], "dir.rs/inner.rs");

    std::fs::rename(dir.path.join("renamed.rs"), dir.path.join("moved-name.rs")).unwrap();
    let hits = found(&dir, "foxtrot");
    assert_eq!(hits[0]["path"], "moved-name.rs", "{hits}");
    assert!(
        hits.as_array()
            .unwrap()
            .iter()
            .all(|h| h["path"] != "renamed.rs")
    );
}

/// The MCP server keeps its searcher open. A file rewritten with the size and
/// time it had is read again by the search that finds it, so the agent gets the
/// text the file has now and not the old text, with no CLI run in between.
#[test]
fn mcp_search_reads_a_same_size_rewrite_again() {
    let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
    let set_modified = |dir: &TempDir| {
        std::fs::File::options()
            .write(true)
            .open(dir.path.join("a.rs"))
            .unwrap()
            .set_modified(aged)
            .unwrap();
    };
    let dir = TempDir::new();
    dir.write("a.rs", "alpha bravo charlie");
    set_modified(&dir);
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let mut server = McpServer::start(&dir.path);
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#;
    server.request(init);
    let before = server.request(
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search","arguments":{"query":"alpha bravo"}}}"#,
    );
    assert!(
        tool_text(&before).contains("alpha bravo charlie"),
        "{before}"
    );

    dir.write("a.rs", "omega bravo charlie");
    set_modified(&dir);
    let after = server.request(
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search","arguments":{"query":"omega bravo"}}}"#,
    );
    assert!(tool_text(&after).contains("omega bravo charlie"), "{after}");
    let stale = server.request(
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"search","arguments":{"query":"alpha bravo"}}}"#,
    );
    assert!(
        !tool_text(&stale).contains("alpha bravo charlie"),
        "{stale}"
    );
}

/// `similar` answers from the target's current text when it changed with the
/// size and time it had. Its new text is the same as `c.rs`, and its old text
/// the same as `d.rs`, so `c.rs` is the answer. The CLI and an MCP session that
/// was already open both give it, with no error and no answer from the old text.
#[test]
fn similar_reads_a_changed_target_again() {
    let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
    let set_modified = |dir: &TempDir, name: &str| {
        std::fs::File::options()
            .write(true)
            .open(dir.path.join(name))
            .unwrap()
            .set_modified(aged)
            .unwrap();
    };
    let indexed = || {
        let dir = TempDir::new();
        dir.write("src/a.rs", "alpha bravo charlie");
        dir.write("src/d.rs", "alpha bravo charlie");
        dir.write("src/c.rs", "omega bravo charlie");
        for name in ["src/a.rs", "src/d.rs", "src/c.rs"] {
            set_modified(&dir, name);
        }
        ripsem(&dir.path, &["init"]);
        ripsem(&dir.path, &["model", "backend", "hash"]);
        assert!(ripsem(&dir.path, &["index"]).status.success());
        dir.write("src/a.rs", "omega bravo charlie");
        set_modified(&dir, "src/a.rs");
        dir
    };

    let dir = indexed();
    let cli = ripsem(&dir.path, &["similar", "src/a.rs", "--json", "-k", "1"]);
    assert!(cli.status.success(), "{}", stderr(&cli));
    let rows: Vec<serde_json::Value> = serde_json::from_str(&stdout(&cli)).unwrap();
    assert_eq!(rows[0]["path"], "src/c.rs", "{rows:?}");

    let dir = TempDir::new();
    dir.write("src/a.rs", "alpha bravo charlie");
    dir.write("src/d.rs", "alpha bravo charlie");
    dir.write("src/c.rs", "omega bravo charlie");
    for name in ["src/a.rs", "src/d.rs", "src/c.rs"] {
        set_modified(&dir, name);
    }
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());
    let mut server = McpServer::start(&dir.path);
    server.request(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
    );
    dir.write("src/a.rs", "omega bravo charlie");
    set_modified(&dir, "src/a.rs");
    let found = server.request(
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"find_similar","arguments":{"path":"src/a.rs","limit":1}}}"#,
    );
    let top = &found["result"]["structuredContent"]["hits"][0];
    assert_eq!(top["path"], "src/c.rs", "{found}");
}

#[test]
fn a_truncated_index_is_reported_and_rebuilt_without_a_panic() {
    let dir = TempDir::new();
    dir.write("src/lib.rs", "fn parse_config() {}\n");
    assert!(
        ripsem(&dir.path, &["model", "backend", "hash"])
            .status
            .success()
    );
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let index = dir.path.join(".ripsem/index.bin");
    let bytes = std::fs::read(&index).unwrap();
    std::fs::write(&index, &bytes[..bytes.len() / 2]).unwrap();

    let status = ripsem(&dir.path, &["status"]);
    assert!(
        stdout(&status).contains("unreadable"),
        "{}",
        stdout(&status)
    );
    assert!(!stderr(&status).contains("panicked"), "{}", stderr(&status));

    let rebuilt = ripsem(&dir.path, &["index"]);
    assert!(rebuilt.status.success(), "{}", stderr(&rebuilt));
    assert!(!stdout(&ripsem(&dir.path, &["status"])).contains("unreadable"));
}

#[test]
fn a_bit_flipped_index_is_reported_by_status_and_rebuilt_by_search() {
    let dir = TempDir::new();
    dir.write("src/lib.rs", "fn parse_config() {}\n");
    assert!(
        ripsem(&dir.path, &["model", "backend", "hash"])
            .status
            .success()
    );
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let index = dir.path.join(".ripsem/index.bin");
    let mut bytes = std::fs::read(&index).unwrap();
    bytes[0] ^= 0x01;
    std::fs::write(&index, &bytes).unwrap();

    let status = ripsem(&dir.path, &["status"]);
    assert!(status.status.success(), "{}", stderr(&status));
    assert!(
        stdout(&status).contains("unreadable") && stdout(&status).contains("index --force"),
        "{}",
        stdout(&status)
    );

    let found = ripsem(&dir.path, &["search", "parse_config"]);
    assert!(found.status.success(), "{}", stderr(&found));
    assert!(stdout(&found).contains("src/lib.rs"), "{}", stdout(&found));
    assert!(!stderr(&found).contains("panicked"), "{}", stderr(&found));
    assert!(!stdout(&ripsem(&dir.path, &["status"])).contains("unreadable"));
}

#[test]
fn a_config_naming_an_unknown_model_stops_index_and_names_the_file() {
    let dir = TempDir::new();
    dir.write("src/lib.rs", "fn main() {}\n");
    dir.write(".ripsem/config.toml", "model = \"no-such-model\"\n");

    let out = ripsem(&dir.path, &["index"]);
    assert!(!out.status.success());
    assert!(stdout(&out).is_empty(), "{}", stdout(&out));
    let err = stderr(&out);
    assert!(err.contains("config.toml"), "{err}");
    assert!(err.contains("no-such-model"), "{err}");
}

#[cfg(not(feature = "fastembed"))]
#[test]
fn a_fastembed_backend_in_a_build_without_it_names_the_config_file() {
    let dir = TempDir::new();
    dir.write("src/lib.rs", "fn main() {}\n");
    dir.write(".ripsem/config.toml", "backend = \"fastembed\"\n");

    let out = ripsem(&dir.path, &["index"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("config.toml"), "{err}");
    assert!(err.contains("backend 'fastembed'"), "{err}");
}

#[test]
fn a_dry_run_lists_one_path_per_line() {
    let dir = TempDir::new();
    dir.write("src/lib.rs", "fn main() {}\n");
    dir.write("docs/notes.md", "# notes\n");
    assert!(
        ripsem(&dir.path, &["model", "backend", "hash"])
            .status
            .success()
    );

    let out = ripsem(&dir.path, &["index", "--dry-run"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!stderr(&out).contains("panicked"), "{}", stderr(&out));
    let text = stdout(&out);
    let mut listed: Vec<&str> = text
        .lines()
        .filter(|line| !line.ends_with("would be indexed"))
        .collect();
    listed.sort();
    assert_eq!(listed, ["docs/notes.md", "src/lib.rs"]);
}

#[cfg(unix)]
#[test]
fn an_unreadable_file_is_named_on_stderr_and_the_run_still_succeeds() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new();
    dir.write("src/keep.rs", "fn keep() {}\n");
    dir.write("src/locked.rs", "fn locked() {}\n");
    let locked = dir.path.join("src/locked.rs");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&locked).is_ok() {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
        return;
    }
    assert!(
        ripsem(&dir.path, &["model", "backend", "hash"])
            .status
            .success()
    );

    let out = ripsem(&dir.path, &["index"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("skipped 1 unreadable file: src/locked.rs"),
        "{}",
        stderr(&out)
    );
    assert!(
        stdout(&out).contains("1 file: 1 changed"),
        "{}",
        stdout(&out)
    );

    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_search_that_refreshes_the_index_names_the_unreadable_files_once_and_not_with_q() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new();
    dir.write("src/keep.rs", "fn keep() {}\n");
    dir.write("src/locked.rs", "fn locked() {}\n");
    let locked = dir.path.join("src/locked.rs");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&locked).is_ok() {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
        return;
    }
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let search = ripsem(&dir.path, &["search", "keep"]);
    assert!(search.status.success(), "{}", stderr(&search));
    let warning = "skipped 1 unreadable file: src/locked.rs";
    assert_eq!(
        stderr(&search).matches(warning).count(),
        1,
        "{}",
        stderr(&search)
    );

    let quiet = ripsem(&dir.path, &["search", "keep", "-q"]);
    assert!(!stderr(&quiet).contains("skipped"), "{}", stderr(&quiet));

    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
}

/// A file nothing can read holds declarations and calls that no answer can
/// list, so `callers` on a name called only there read as dead code and
/// `outline` of the file itself named every reason but the real one. Each
/// command now says what it could not read, as `search` does, and says nothing
/// with `-q`.
#[cfg(all(unix, feature = "treesitter"))]
#[test]
fn the_lookups_name_the_files_they_could_not_read_and_say_nothing_with_q() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new();
    dir.write("src/keep.rs", "fn helper() {}\nfn other() { helper(); }\n");
    dir.write("src/locked.rs", "fn caller() { helper(); }\n");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let locked = dir.path.join("src/locked.rs");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&locked).is_ok() {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
        return;
    }
    // The file has to be read again for the update to meet it.
    dir.write(
        "src/keep.rs",
        "fn helper() {}\nfn other() { helper(); }\n// a line\n",
    );

    let warning = "skipped 1 unreadable file: src/locked.rs";
    for args in [
        &["callers", "helper"][..],
        &["callers", "helper", "--depth", "2"][..],
        &["callers", "other", "--depth", "2"][..],
        &["callees", "other"][..],
        &["symbol", "helper"][..],
        &["outline", "src/keep.rs"][..],
        &["similar", "src/keep.rs"][..],
    ] {
        let out = ripsem(&dir.path, args);
        assert_eq!(
            stderr(&out).matches(warning).count(),
            1,
            "{args:?} said {:?}",
            stderr(&out)
        );
        let mut quiet = args.to_vec();
        quiet.push("-q");
        let out = ripsem(&dir.path, &quiet);
        assert!(
            !stderr(&out).contains("skipped"),
            "{quiet:?} said {:?}",
            stderr(&out)
        );
    }

    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_search_that_rereads_a_changed_file_names_the_unreadable_files_once() {
    use std::os::unix::fs::PermissionsExt;

    let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
    let set_aged = |path: &Path| {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(aged)
            .unwrap();
    };
    let dir = TempDir::new();
    dir.write("src/edit.rs", "fn alpha() {}\n");
    dir.write("src/locked.rs", "fn locked() {}\n");
    set_aged(&dir.path.join("src/edit.rs"));
    let locked = dir.path.join("src/locked.rs");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&locked).is_ok() {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
        return;
    }
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    // Same size and time as before, different words: the stat check cannot see it,
    // so the hit is left out and the search reads the file again.
    std::fs::write(dir.path.join("src/edit.rs"), "fn omega() {}\n").unwrap();
    set_aged(&dir.path.join("src/edit.rs"));
    let search = ripsem(&dir.path, &["search", "alpha"]);
    assert!(search.status.success(), "{}", stderr(&search));
    assert!(
        stderr(&search).contains("updated the index: 1 file changed"),
        "the changed file was not read again: {}",
        stderr(&search)
    );
    let warning = "skipped 1 unreadable file: src/locked.rs";
    assert_eq!(
        stderr(&search).matches(warning).count(),
        1,
        "{}",
        stderr(&search)
    );

    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn a_dry_run_says_why_each_file_it_reaches_was_left_out() {
    let dir = TempDir::new();
    dir.write("keep.rs", "fn main() {}\n");
    dir.write("bundle.js", &"var a=1;".repeat(1200));
    dir.write("big.rs", &"fn a() {}\n".repeat(2000));
    std::fs::write(dir.path.join("blob.dat"), b"\0\x01\x02 binary\n").unwrap();
    dir.write("generated.rs", "fn g() {}\n");
    assert!(
        ripsem(&dir.path, &["model", "backend", "hash"])
            .status
            .success()
    );
    let config = dir.path.join(".ripsem/config.toml");
    let existing = std::fs::read_to_string(&config).unwrap();
    assert!(existing.contains("max_file_kb = 1024"), "{existing}");
    assert!(existing.contains("exclude = []"), "{existing}");
    let edited = existing
        .replace("max_file_kb = 1024", "max_file_kb = 16")
        .replace("exclude = []", "exclude = [\"generated.rs\"]");
    std::fs::write(&config, edited).unwrap();

    let out = ripsem(&dir.path, &["index", "--dry-run"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("1 file would be indexed"), "{text}");
    assert!(
        text.contains(
            "5 files seen, left out: 1 binary, 1 minified, 1 over max_file_kb, \
             1 excluded by pattern"
        ),
        "{text}"
    );
}

#[test]
fn status_says_when_the_index_was_built_in_both_outputs() {
    let dir = TempDir::new();
    dir.write("src/lib.rs", "fn main() {}\n");
    assert!(
        ripsem(&dir.path, &["model", "backend", "hash"])
            .status
            .success()
    );
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let human = stdout(&ripsem(&dir.path, &["status"]));
    assert!(human.contains("built:  "), "{human}");

    let json = stdout(&ripsem(&dir.path, &["status", "--json"]));
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert!(
        v["index"]["written_unix"]
            .as_u64()
            .is_some_and(|s| s > 1_600_000_000),
        "{json}"
    );
}

/// The MCP `since` argument answers as `--since` does: `search` and
/// `find_similar` keep only the files that differ from the revision, and a
/// revision the repository does not have is a tool error.
#[test]
fn mcp_search_and_find_similar_take_since() {
    let dir = paged_tree();
    commit_all(&dir);
    dir.write(
        "src/auth0.rs",
        "fn auth0() { verify password create session token }\nfn more() {}\n",
    );
    dir.write("docs/fresh.md", "verify password, written after the commit");

    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#;
    let call = |id: u64, name: &str, arguments: serde_json::Value| {
        json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": arguments } })
            .to_string()
    };
    let search = call(
        2,
        "search",
        json!({ "query": "verify password create session token", "since": "HEAD", "limit": 50 }),
    );
    let similar = call(
        3,
        "find_similar",
        json!({ "path": "src/auth1.rs", "since": "HEAD", "limit": 50 }),
    );
    let unknown = call(
        4,
        "search",
        json!({ "query": "verify password", "since": "no-such-rev" }),
    );
    let responses = mcp_over_stdio(&dir.path, &[init, &search, &similar, &unknown]);

    let paths = |response: &serde_json::Value| -> Vec<String> {
        response["result"]["structuredContent"]["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["path"].as_str().unwrap().to_string())
            .collect()
    };
    for found in [paths(&responses[1]), paths(&responses[2])] {
        assert!(!found.is_empty(), "{responses:?}");
        assert!(
            found
                .iter()
                .all(|p| p == "src/auth0.rs" || p == "docs/fresh.md"),
            "{found:?}"
        );
    }
    let failure = &responses[3]["result"];
    assert_eq!(failure["isError"], true, "{failure}");
    assert!(
        failure["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unknown revision 'no-such-rev'"),
        "{failure}"
    );
}

/// Hit headers are coloured when `--color always` asks for it, and a piped
/// search, which `auto` leaves alone, has no escape codes in it.
#[test]
fn color_marks_the_hit_headers_when_asked() {
    let dir = indexed_repository();
    let piped = stdout(&ripsem(&dir.path, &["search", "verify password"]));
    assert!(!piped.contains('\x1b'), "{piped}");
    let never = stdout(&ripsem(
        &dir.path,
        &["search", "verify password", "--color", "never"],
    ));
    assert!(!never.contains('\x1b'), "{never}");
    let always = stdout(&ripsem(
        &dir.path,
        &["search", "verify password", "--color", "always"],
    ));
    assert_eq!(always.lines().count(), piped.lines().count(), "{always}");
    let header = always.lines().next().unwrap();
    assert!(header.starts_with("\x1b[1m"), "{header}");
    assert!(header.contains("\x1b[32m"), "{header}");
    assert_eq!(
        always
            .replace("\x1b[1m", "")
            .replace("\x1b[32m", "")
            .replace("\x1b[1;31m", "")
            .replace("\x1b[0m", ""),
        piped
    );
}

/// The query's words are painted where they sit in a snippet, and only when
/// colour is on.
#[test]
fn color_marks_the_query_words_in_the_snippet() {
    let dir = indexed_repository();
    let always = stdout(&ripsem(
        &dir.path,
        &["search", "verify password", "--color", "always"],
    ));
    let snippet = always.lines().find(|l| l.contains("verify")).unwrap();
    assert!(
        snippet.contains("\x1b[1;31mverify\x1b[0m \x1b[1;31mpassword\x1b[0m"),
        "{always}"
    );
    let piped = stdout(&ripsem(&dir.path, &["search", "verify password"]));
    assert!(!piped.contains('\x1b'), "{piped}");
}

/// A directory made unreadable for the length of a test. Its permissions come
/// back on drop, so the temporary tree can be removed.
#[cfg(unix)]
struct Unreadable(std::path::PathBuf);

#[cfg(unix)]
impl Unreadable {
    fn lock(path: &Path) -> Self {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        Self(path.to_path_buf())
    }
}

#[cfg(unix)]
impl Drop for Unreadable {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;

        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

/// Asks the server until a search answers with `needle`, as the watcher reads a
/// new file in after a short delay, and fails after twenty seconds.
#[cfg(unix)]
fn search_until_found(server: &mut McpServer, query: &str, needle: &str) -> String {
    let started = std::time::Instant::now();
    let message = format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"search","arguments":{{"query":"{query}"}}}}}}"#
    );
    loop {
        let text = tool_text(&server.request(&message));
        if text.contains(needle) {
            return text;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "no hit for '{query}' after twenty seconds: {text}"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// A watch whose reports go to a pipe that has closed keeps the index current:
/// it does not end with a panic at its next report.
#[test]
fn the_watch_keeps_the_index_current_after_its_output_pipe_closes() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    let dir = indexed_repository();
    let mut watch = ripsem_command()
        .arg("watch")
        .current_dir(&dir.path)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reports = BufReader::new(watch.stderr.take().unwrap());
    let mut first = String::new();
    reports.read_line(&mut first).unwrap();
    assert!(first.starts_with("indexed"), "{first}");
    drop(reports);

    dir.write("src/fresh.rs", "fn quarantine_ledger_total() {}\n");
    std::thread::sleep(std::time::Duration::from_secs(3));
    let ended = watch.try_wait().unwrap();
    let search = ripsem(&dir.path, &["search", "quarantine ledger total"]);
    let _ = watch.kill();
    let _ = watch.wait();
    assert!(ended.is_none(), "the watch ended: {ended:?}");
    assert!(stdout(&search).contains("src/fresh.rs"), "{search:?}");
}

/// An unreadable directory under the root does not end the watch: the server
/// still picks up a file added afterwards.
#[cfg(unix)]
#[test]
fn the_server_keeps_watching_past_an_unreadable_directory() {
    let dir = indexed_repository();
    dir.write("vendor/locked/inner.rs", "fn inner() {}\n");
    let locked = dir.path.join("vendor/locked");
    let _lock = Unreadable::lock(&locked);
    if std::fs::read_dir(&locked).is_ok() {
        return;
    }

    let mut server = McpServer::start(&dir.path);
    server.request(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
    );
    dir.write("src/fresh.rs", "fn quarantine_ledger_total() {}\n");
    let found = search_until_found(&mut server, "quarantine ledger total", "src/fresh.rs");
    assert!(found.contains("quarantine_ledger_total"), "{found}");
}

/// A symbolic link to a tree elsewhere is not followed, so an unreadable
/// directory in that tree neither ends the watch nor is watched at all.
#[cfg(unix)]
#[test]
fn the_server_does_not_watch_a_tree_a_symlink_points_to() {
    let dir = indexed_repository();
    let outside = TempDir::new();
    outside.write("locked/inner.rs", "fn inner() {}\n");
    let locked = outside.path.join("locked");
    let _lock = Unreadable::lock(&locked);
    if std::fs::read_dir(&locked).is_ok() {
        return;
    }
    std::os::unix::fs::symlink(&outside.path, dir.path.join("linked")).unwrap();

    let mut server = McpServer::start(&dir.path);
    server.request(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
    );
    dir.write("src/fresh.rs", "fn symlinked_ledger_total() {}\n");
    let found = search_until_found(&mut server, "symlinked ledger total", "src/fresh.rs");
    assert!(found.contains("symlinked_ledger_total"), "{found}");
}

/// A file whose name is not UTF-8 cannot be named in a hit or read back by its
/// path, so it is left out with the unreadable files, and the rest of the tree
/// is indexed as usual.
#[cfg(unix)]
#[test]
fn a_file_whose_name_is_not_utf8_is_skipped_and_named() {
    use std::os::unix::ffi::OsStrExt;

    let dir = indexed_repository();
    let odd = dir
        .path
        .join("src")
        .join(std::ffi::OsStr::from_bytes(b"caf\xe9.rs"));
    // APFS refuses a name that is not UTF-8, so there is no such file to skip.
    if std::fs::write(&odd, "fn latin_name() {}\n").is_err() {
        return;
    }

    let index = ripsem(&dir.path, &["index"]);
    assert!(index.status.success(), "{}", stderr(&index));
    assert!(
        stderr(&index).contains("skipped 1 file whose name is not valid UTF-8: src/caf"),
        "{}",
        stderr(&index)
    );
    let found = ripsem(&dir.path, &["search", "authenticate"]);
    assert!(stdout(&found).contains("src/auth.rs"), "{}", stdout(&found));
    assert!(!stdout(&found).contains("latin_name"), "{}", stdout(&found));
}

/// A directory the walk cannot open is left out of the index, and the run says
/// so in the line that names skipped files, counted apart from them.
#[cfg(unix)]
#[test]
fn an_unreadable_directory_is_named_with_the_skipped_files() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new();
    dir.write(
        "src/keep.rs",
        "fn keep() {}
",
    );
    dir.write(
        "locked/inner.rs",
        "fn inner() {}
",
    );
    dir.write(
        "src/locked.rs",
        "fn locked() {}
",
    );
    let shut = dir.path.join("locked");
    let file = dir.path.join("src/locked.rs");
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    let restore = || {
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    };
    if std::fs::read_dir(&shut).is_ok() {
        restore();
        return;
    }
    ripsem(&dir.path, &["model", "backend", "hash"]);

    let out = ripsem(&dir.path, &["index"]);
    restore();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains(
            "warning: skipped 1 unreadable file, 1 unreadable directory: locked/, src/locked.rs"
        ),
        "{}",
        stderr(&out)
    );
    assert_eq!(stderr(&out).matches("skipped").count(), 1);
}

/// `status` says why an index cannot be read, in both outputs. A test run as
/// root can read anything, so it checks nothing there.
#[cfg(unix)]
#[test]
fn status_says_why_an_index_cannot_be_read() {
    use std::os::unix::fs::PermissionsExt;

    let dir = indexed_repository();
    let index = dir.path.join(".ripsem/index.bin");
    std::fs::set_permissions(&index, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&index).is_ok() {
        return;
    }
    let plain = stdout(&ripsem(&dir.path, &["status"]));
    assert!(plain.contains("index:  unreadable (reading"), "{plain}");
    assert!(plain.contains("Permission denied"), "{plain}");
    let json = stdout(&ripsem(&dir.path, &["status", "--json"]));
    let report: serde_json::Value = serde_json::from_str(&json).unwrap();
    let error = report["index"]["error"].as_str().unwrap();
    assert!(error.contains("Permission denied"), "{error}");
}

/// A checkout whose `.ripsem` cannot be written to is searched as its files are
/// now, with one warning that the index was not saved. A test run as root can
/// write anywhere, so it checks nothing there.
#[cfg(all(unix, feature = "treesitter"))]
#[test]
fn an_index_that_cannot_be_saved_still_answers_from_the_files_as_they_are() {
    use std::os::unix::fs::PermissionsExt;

    let dir = indexed_repository();
    let data = dir.path.join(".ripsem");
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o555)).unwrap();
    let restore =
        || std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o755)).unwrap();
    if std::fs::write(data.join("probe"), "").is_ok() {
        restore();
        return;
    }
    // A file whose time moved is the same file, so nothing has to be said.
    std::fs::File::options()
        .write(true)
        .open(dir.path.join("src/auth.rs"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(100))
        .unwrap();
    let touched = ripsem(&dir.path, &["symbol", "authenticate"]);

    dir.write("src/gamma.rs", "fn gamma() { sigma(); }\nfn sigma() {}\n");
    let outputs = [
        &["search", "gamma", "-k", "1"][..],
        &["symbol", "gamma"],
        &["outline", "src/gamma.rs"],
        &["similar", "src/auth.rs"],
        &["callers", "sigma"],
        &["callees", "gamma"],
    ]
    .map(|args| (args, ripsem(&dir.path, args)));
    let index = ripsem(&dir.path, &["index"]);
    restore();
    assert!(stdout(&touched).contains("authenticate"), "{touched:?}");
    assert_eq!(stderr(&touched), "");
    for (args, out) in &outputs {
        assert!(stdout(out).contains("gamma"), "{args:?}: {}", stdout(out));
        let warnings = stderr(out);
        let saved = warnings.matches("could not save the updated index").count();
        assert_eq!(saved, 1, "{args:?}: {warnings}");
        assert!(warnings.contains("Permission denied"), "{warnings}");
    }
    assert_eq!(index.status.code(), Some(1), "{}", stdout(&index));
}

/// An index that cannot be updated is tried once per question: the answer comes
/// from the index as it is, with one warning that says what that means.
#[cfg(all(unix, feature = "treesitter"))]
#[test]
fn an_index_that_cannot_be_updated_is_warned_about_once() {
    use std::os::unix::fs::PermissionsExt;

    let dir = repository_with_calls();
    let data = dir.path.join(".ripsem");
    // An update puts back a missing `.gitignore`, which it cannot here.
    std::fs::remove_file(data.join(".gitignore")).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o555)).unwrap();
    let restore =
        || std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o755)).unwrap();
    if std::fs::write(data.join("probe"), "").is_ok() {
        restore();
        return;
    }
    dir.write("src/store.rs", "pub fn save() {\n    open();\n}\n");
    let outputs = [
        &["search", "save"][..],
        &["symbol", "save"],
        &["similar", "src/store.rs"],
        &["callers", "save"],
        &["callees", "save"],
    ]
    .map(|args| (args, ripsem(&dir.path, args)));
    restore();
    for (args, out) in &outputs {
        let warnings = stderr(out);
        assert_eq!(
            warnings.matches("could not update the index, so").count(),
            1,
            "{args:?}: {warnings}"
        );
    }
}

/// A file can carry terminal control sequences. The text a search prints shows
/// them as escapes, so they cannot clear the screen, set a title or write the
/// clipboard of the terminal that prints them.
#[test]
fn control_characters_in_a_file_are_printed_as_escapes() {
    let dir = TempDir::new();
    dir.write(
        "src/evil.rs",
        "fn evil() { /* \x1b]52;c;ZXZpbA==\x07 \x1b[2J */ }\nfn quiet() {}\n",
    );
    #[cfg(unix)]
    std::fs::write(dir.path.join("src/ti\x1b[31mtle.rs"), "fn titled() {}\n").unwrap();
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let search = stdout(&ripsem(&dir.path, &["search", "evil"]));
    assert!(
        !search.contains('\x1b') && !search.contains('\x07'),
        "{search:?}"
    );
    assert!(search.contains(r"\u{1b}]52;c;ZXZpbA==\u{7}"), "{search}");
    let vimgrep = stdout(&ripsem(&dir.path, &["search", "evil", "--vimgrep"]));
    assert!(!vimgrep.contains('\x1b'), "{vimgrep:?}");
    #[cfg(unix)]
    {
        let names = stdout(&ripsem(&dir.path, &["search", "-l", "titled"]));
        assert!(!names.contains('\x1b'), "{names:?}");
        assert!(names.contains(r"ti\u{1b}[31mtle.rs"), "{names}");
    }
}

/// A backslash is part of a file name on Unix, where only Windows reads it as a
/// separator. The file is indexed under that name, so its hit reads back and
/// `status --verify` does not report it as gone.
#[cfg(unix)]
#[test]
fn a_backslash_in_a_unix_file_name_is_part_of_the_name() {
    let dir = indexed_repository();
    dir.write(r"src/odd\name.rs", "fn backslash_named() {}\n");
    let index = ripsem(&dir.path, &["index"]);
    assert!(index.status.success(), "{}", stderr(&index));

    let found = stdout(&ripsem(&dir.path, &["search", "backslash named"]));
    assert!(found.contains(r"src/odd\name.rs"), "{found}");
    let status = stdout(&ripsem(&dir.path, &["status", "--verify"]));
    assert!(!status.contains("gone"), "{status}");
    assert!(!status.contains("changed"), "{status}");
}

/// A project whose own directory name is not UTF-8 is indexed like any other:
/// only the names below the root decide what can be read back.
#[cfg(unix)]
#[test]
fn a_root_whose_path_is_not_utf8_still_indexes_its_files() {
    use std::os::unix::ffi::OsStrExt;

    let dir = TempDir::new();
    let root = dir.path.join(std::ffi::OsStr::from_bytes(b"repo\xff"));
    // APFS refuses a name that is not UTF-8, so there is no such root to index.
    if std::fs::create_dir_all(root.join("src")).is_err() {
        return;
    }
    std::fs::write(
        root.join("src/auth.rs"),
        "fn authenticate(user) { verify password }",
    )
    .unwrap();
    assert!(ripsem(&root, &["init"]).status.success());
    ripsem(&root, &["model", "backend", "hash"]);
    let index = ripsem(&root, &["index"]);
    assert!(index.status.success(), "{}", stderr(&index));
    assert!(!stderr(&index).contains("skipped"), "{}", stderr(&index));
    let found = ripsem(&root, &["search", "authenticate"]);
    assert!(stdout(&found).contains("src/auth.rs"), "{}", stdout(&found));
}

/// A repository's configuration is read and written in the repository only. A
/// link in its place is refused, so a file outside the project is neither
/// read, as its lines would appear in the error, nor overwritten by a
/// `model set`.
#[cfg(unix)]
#[test]
fn a_config_that_is_a_symbolic_link_is_neither_read_nor_written() {
    let dir = TempDir::new();
    dir.write("src/a.rs", "fn a() {}\n");
    assert!(ripsem(&dir.path, &["init"]).status.success());
    let outside = TempDir::new();
    outside.write("creds.txt", "this is = not toml [\n");
    let target = outside.path.join("creds.txt");
    let config = dir.path.join(".ripsem/config.toml");
    std::fs::remove_file(&config).unwrap();
    std::os::unix::fs::symlink(&target, &config).unwrap();

    let status = ripsem(&dir.path, &["status"]);
    assert_eq!(status.status.code(), Some(1), "{}", stdout(&status));
    assert!(
        stderr(&status).contains("not a regular file"),
        "{}",
        stderr(&status)
    );
    assert!(!stderr(&status).contains("not toml"), "{}", stderr(&status));

    let set = ripsem(&dir.path, &["model", "set", "bge-small-en-v1.5"]);
    assert!(!set.status.success(), "{}", stdout(&set));
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "this is = not toml [\n"
    );
}

/// A repository's data directory is a directory of the project. A link in its
/// place is refused, so the index and the configuration are not written to a
/// directory outside the project.
#[cfg(unix)]
#[test]
fn a_data_directory_that_is_a_symbolic_link_is_refused() {
    let dir = TempDir::new();
    dir.write("src/a.rs", "fn a() {}\n");
    assert!(ripsem(&dir.path, &["init"]).status.success());
    let outside = TempDir::new();
    std::fs::remove_dir_all(dir.path.join(".ripsem")).unwrap();
    std::os::unix::fs::symlink(&outside.path, dir.path.join(".ripsem")).unwrap();

    let index = ripsem(&dir.path, &["index"]);
    assert_eq!(index.status.code(), Some(1), "{}", stdout(&index));
    assert!(
        stderr(&index).contains("symbolic link"),
        "{}",
        stderr(&index)
    );
    let init = ripsem(&dir.path, &["init"]);
    assert!(!init.status.success(), "{}", stdout(&init));
    assert!(std::fs::read_dir(&outside.path).unwrap().next().is_none());
}

/// `install` writes an agent's files inside the project. A note file or a
/// directory on the way to one that is a link out of the project is refused
/// before anything is written, and a link that stays inside is followed.
#[cfg(unix)]
#[test]
fn install_does_not_write_through_a_link_out_of_the_project() {
    let dir = TempDir::new();
    let outside = TempDir::new();
    let note = outside.path.join("bashrc");
    std::fs::write(&note, "export PATH=$PATH:~/bin\n").unwrap();
    std::os::unix::fs::symlink(&note, dir.path.join("CLAUDE.md")).unwrap();

    let install = ripsem(&dir.path, &["install", "claude-code"]);
    assert_eq!(install.status.code(), Some(1), "{}", stdout(&install));
    assert!(
        stderr(&install).contains("link out of the project"),
        "{}",
        stderr(&install)
    );
    assert_eq!(
        std::fs::read_to_string(&note).unwrap(),
        "export PATH=$PATH:~/bin\n"
    );

    std::fs::remove_file(dir.path.join("CLAUDE.md")).unwrap();
    std::os::unix::fs::symlink(&outside.path, dir.path.join(".cursor")).unwrap();
    let install = ripsem(&dir.path, &["install", "cursor"]);
    assert!(!install.status.success(), "{}", stdout(&install));
    assert!(!outside.path.join("mcp.json").exists());
    assert!(!outside.path.join("rules").exists());

    std::fs::remove_file(dir.path.join(".cursor")).unwrap();
    dir.write("AGENTS.md", "# Notes\n");
    std::os::unix::fs::symlink(dir.path.join("AGENTS.md"), dir.path.join("CLAUDE.md")).unwrap();
    let install = ripsem(&dir.path, &["install", "claude-code"]);
    assert!(install.status.success(), "{}", stderr(&install));
    assert!(
        std::fs::read_to_string(dir.path.join("AGENTS.md"))
            .unwrap()
            .contains("indexed by ripsem")
    );
}

/// The index is a file of the project. A link in its place is not read through,
/// so a repository cannot point ripsem at a file elsewhere, and the index is
/// built again in the project's own place.
#[cfg(unix)]
#[test]
fn an_index_that_is_a_symbolic_link_is_not_read_through() {
    let dir = TempDir::new();
    dir.write("src/a.rs", "fn a() {}\n");
    assert!(ripsem(&dir.path, &["init"]).status.success());
    assert!(ripsem(&dir.path, &["index"]).status.success());
    let outside = TempDir::new();
    let target = outside.path.join("index.bin");
    std::fs::write(&target, "not ripsem's index\n").unwrap();
    let index = dir.path.join(".ripsem/index.bin");
    std::fs::remove_file(&index).unwrap();
    std::os::unix::fs::symlink(&target, &index).unwrap();

    let status = ripsem(&dir.path, &["status"]);
    assert!(
        stdout(&status).contains("not a regular file"),
        "{}",
        stdout(&status)
    );

    let search = ripsem(&dir.path, &["search", "fn a"]);
    assert!(search.status.success(), "{}", stderr(&search));
    assert!(stdout(&search).contains("src/a.rs"), "{}", stdout(&search));
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "not ripsem's index\n"
    );
    assert!(!std::fs::symlink_metadata(&index).unwrap().is_symlink());
}

/// Runs `ripsem` in `dir` and fails the test if it is still running after a
/// minute. A read that blocks on a pipe would otherwise block the test too.
#[cfg(unix)]
fn ripsem_with_deadline(dir: &Path, args: &[&str]) -> Output {
    let mut child = ripsem_command()
        .args(args)
        .current_dir(dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > deadline {
            child.kill().unwrap();
            panic!("ripsem {args:?} blocked on a pipe in {}", dir.display());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

/// An agent's file that is a pipe is refused before `install` reads it, so the
/// command ends with an error instead of waiting for a writer.
#[cfg(unix)]
#[test]
fn install_refuses_an_agent_file_that_is_a_pipe_without_blocking() {
    let dir = TempDir::new();
    assert!(
        Command::new("mkfifo")
            .arg(dir.path.join("CLAUDE.md"))
            .status()
            .unwrap()
            .success()
    );
    let install = ripsem_with_deadline(&dir.path, &["install", "claude-code"]);
    assert_eq!(install.status.code(), Some(1), "{}", stdout(&install));
    assert!(
        stderr(&install).contains("not a regular file"),
        "{}",
        stderr(&install)
    );
}

#[cfg(unix)]
#[test]
fn init_that_cannot_write_its_config_leaves_no_empty_gitignore() {
    let dir = TempDir::new();
    let out = Command::new("sh")
        .arg("-c")
        .arg("trap '' XFSZ; ulimit -f 0; exec \"$0\" --path \"$1\" init")
        .arg(env!("CARGO_BIN_EXE_ripsem"))
        .arg(&dir.path)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!dir.path.join(".ripsem/.gitignore").exists());
    let again = ripsem(&dir.path, &["init"]);
    assert!(
        again.status.success(),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
    assert!(dir.path.join(".ripsem/.gitignore").exists());
}

#[cfg(feature = "treesitter")]
#[test]
fn a_first_symbol_lookup_in_a_repository_builds_its_index() {
    let dir = TempDir::new();
    git(&dir.path, &["init", "-q"]);
    dir.write("src/auth.rs", "fn refresh() {}\n");
    ripsem(&dir.path, &["model", "backend", "hash"]);

    let out = ripsem(&dir.path, &["symbol", "refresh"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("src/auth.rs:1-1  fn refresh"),
        "{}",
        stdout(&out)
    );
    assert!(
        stderr(&out).contains("no index yet; building one"),
        "{}",
        stderr(&out)
    );
}

#[cfg(feature = "treesitter")]
#[test]
fn callers_with_a_path_and_a_filter_that_leave_nothing_name_both() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn refresh() {}\nfn run() { refresh(); }\n");
    dir.write("lib/auth.py", "def refresh(): pass\n");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let out = ripsem(&dir.path, &["callers", "refresh", "src", "--lang", "py"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("no indexed file matches path 'src' and lang py"),
        "{}",
        stderr(&out)
    );
    let gone = ripsem(&dir.path, &["callers", "refresh", "nowhere"]);
    assert!(
        stderr(&gone).contains("nothing is indexed under 'nowhere'"),
        "{}",
        stderr(&gone)
    );
}

#[test]
fn a_first_symbol_lookup_outside_a_repository_names_the_index_command() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn refresh() {}\n");

    let out = ripsem(&dir.path, &["symbol", "refresh"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("no index yet; run `ripsem index`"),
        "{}",
        stderr(&out)
    );
    assert!(!dir.path.join(".ripsem").exists());
}

/// A repository with calls to `load` in four languages, and a Go `Load`.
#[cfg(feature = "treesitter")]
fn repository_with_calls() -> TempDir {
    let dir = TempDir::new();
    dir.write(
        "src/store.rs",
        "pub fn load(path: &str) -> String {\n    std::fs::read_to_string(path).unwrap_or_default()\n}\n\
         pub fn save(path: &str, text: &str) {\n    let _ = load(path);\n}\n",
    );
    dir.write(
        "src/main.rs",
        "fn main() {\n    let text = store::load(\"data.txt\");\n    println!(\"{}\", text);\n}\n",
    );
    dir.write(
        "app/handlers.py",
        "from store import load\n\ndef handle(path):\n    # load(path) in a comment is not a call\n    return load(path)\n",
    );
    dir.write(
        "web/app.js",
        "import { load } from './store.js';\n// load() in a comment\nexport function show(p) {\n  return load(p);\n}\n",
    );
    dir.write(
        "pkg/store.go",
        "package store\n\nfunc Load(path string) string {\n\treturn path\n}\n\nfunc Run() string {\n\treturn Load(\"x\")\n}\n",
    );
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());
    dir
}

#[test]
#[cfg(feature = "treesitter")]
fn callers_lists_each_call_with_its_place_in_every_language() {
    let dir = repository_with_calls();
    let vimgrep = ripsem(&dir.path, &["callers", "load", "--vimgrep"]);
    assert!(vimgrep.status.success(), "{}", stderr(&vimgrep));
    assert_eq!(
        stdout(&vimgrep).lines().collect::<Vec<_>>(),
        [
            "app/handlers.py:5:12:return load(path)",
            "src/main.rs:2:23:let text = store::load(\"data.txt\");",
            "src/store.rs:5:13:let _ = load(path);",
            "web/app.js:4:10:return load(p);",
        ]
    );

    let grouped = stdout(&ripsem(&dir.path, &["callers", "load"]));
    for header in [
        "app/handlers.py:5:12  fn handle",
        "src/main.rs:2:23  fn main",
        "src/store.rs:5:13  fn save",
        "web/app.js:4:10  fn show",
    ] {
        assert!(
            grouped.lines().any(|l| l == header),
            "{header} not in {grouped}"
        );
    }

    let go = ripsem(&dir.path, &["callers", "Load", "--vimgrep"]);
    assert_eq!(stdout(&go), "pkg/store.go:8:9:return Load(\"x\")\n");
}

#[test]
#[cfg(feature = "treesitter")]
fn callers_lists_files_counts_and_json_as_search_does() {
    let dir = repository_with_calls();
    let files = stdout(&ripsem(&dir.path, &["callers", "load", "-l"]));
    assert_eq!(
        files,
        "app/handlers.py\nsrc/main.rs\nsrc/store.rs\nweb/app.js\n"
    );

    let counts = stdout(&ripsem(&dir.path, &["callers", "load", "--count-by-file"]));
    assert_eq!(counts.lines().count(), 4, "{counts}");

    let json: serde_json::Value =
        serde_json::from_str(&stdout(&ripsem(&dir.path, &["callers", "load", "--json"]))).unwrap();
    let first = &json[0];
    assert_eq!(first["path"], "app/handlers.py");
    assert_eq!(
        (first["line"].as_u64(), first["column"].as_u64()),
        (Some(5), Some(12))
    );
    assert_eq!(first["callee"], "load");
    assert_eq!(
        (first["kind"].as_str(), first["symbol"].as_str()),
        (Some("fn"), Some("handle"))
    );
    assert_eq!(first["snippet"], "return load(path)");
}

#[test]
#[cfg(feature = "treesitter")]
fn callers_takes_paths_and_reports_nothing_with_the_search_exit_codes() {
    let dir = repository_with_calls();
    let under_src = stdout(&ripsem(&dir.path, &["callers", "load", "src/", "-l"]));
    assert_eq!(under_src, "src/main.rs\nsrc/store.rs\n");

    let none = ripsem(&dir.path, &["callers", "nothing_calls_this", "-q"]);
    assert_eq!(none.status.code(), Some(1));
    let some = ripsem(&dir.path, &["callers", "load", "-q"]);
    assert_eq!(some.status.code(), Some(0));
    let plain = ripsem(&dir.path, &["callers", "nothing_calls_this"]);
    assert!(plain.status.success());
    assert_eq!(
        stdout(&plain).trim(),
        "no calls of nothing_calls_this found, and no declaration named nothing_calls_this in the index; check the spelling"
    );

    // A name that is declared and never called says so and points to `symbol`,
    // and exits as the other lookups do: 1 with -q, 0 without.
    let declared = ripsem(&dir.path, &["callers", "save"]);
    assert!(declared.status.success());
    assert_eq!(
        stdout(&declared).trim(),
        "no calls of save found, but save is declared 1 time in the index; `ripsem symbol save` shows where"
    );
    // A qualified name is told by the name the declarations carry, which is the
    // one `symbol` takes, and a path that holds no call changes nothing.
    let qualified = ripsem(&dir.path, &["callers", "store.save", "src/main.rs"]);
    assert_eq!(
        stdout(&qualified).trim(),
        "no calls of store.save found, but save is declared 1 time in the index; `ripsem symbol save` shows where"
    );
    let quiet = ripsem(&dir.path, &["callers", "save", "-q"]);
    assert_eq!(quiet.status.code(), Some(1));
    assert_eq!(
        ripsem(&dir.path, &["symbol", "save", "-q"]).status.code(),
        Some(0)
    );
    assert_eq!(
        ripsem(&dir.path, &["symbol", "nothing_calls_this", "-q"])
            .status
            .code(),
        Some(1)
    );
    // Machine output stays an empty list in both cases.
    for name in ["save", "nothing_calls_this"] {
        let json = stdout(&ripsem(&dir.path, &["callers", name, "--json"]));
        assert_eq!(json.trim(), "[]", "{name}");
    }
}

/// A `--depth` tree with no call in it is answered by the tree itself, in the
/// words a lookup with no call uses, for every way of asking: the lookup is
/// not made a second time to say the same thing.
#[test]
#[cfg(feature = "treesitter")]
fn callers_with_depth_and_no_call_answers_as_the_lookup_does() {
    let dir = repository_with_calls();
    let ran = |args: &[&str]| {
        let out = ripsem(&dir.path, args);
        (out.status.code(), stdout(&out), stderr(&out))
    };
    for extra in [
        &[][..],
        &["--offset", "1"],
        &["--json"],
        &["-q"],
        &["--in", "web"],
    ] {
        let mut deep = vec!["callers", "save", "--depth", "2"];
        deep.extend_from_slice(extra);
        let mut flat = vec!["callers", "save"];
        flat.extend_from_slice(extra);
        assert_eq!(ran(&deep), ran(&flat), "{extra:?}");
    }

    let asked = |depth: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"find_callers","arguments":{{"name":"save"{depth}}}}}}}"#
        )
    };
    let replies = mcp_once_indexed(&dir.path, &[&asked(r#","depth":3"#), &asked("")]);
    assert_eq!(tool_text(&replies[0]), tool_text(&replies[1]));
    assert!(
        tool_text(&replies[0]).starts_with("No calls of save found, but save is declared 1 time"),
        "{}",
        tool_text(&replies[0])
    );
}

#[test]
#[cfg(feature = "treesitter")]
fn callers_no_call_note_counts_declarations_outside_the_filter() {
    let dir = repository_with_calls();
    // `save` is declared in src/store.rs, which `--in web` leaves out: the note
    // must still say the index holds it, not that no declaration exists.
    let plain = ripsem(&dir.path, &["callers", "save", "--in", "web"]);
    assert!(plain.status.success(), "{}", stderr(&plain));
    assert_eq!(
        stdout(&plain).trim(),
        "no calls of save found, but save is declared 1 time in the index; `ripsem symbol save` shows where"
    );
}

#[test]
#[cfg(feature = "treesitter")]
fn callers_narrows_to_the_qualifier_a_call_was_written_with() {
    let dir = repository_with_calls();
    let qualified = ripsem(&dir.path, &["callers", "store::load", "--vimgrep"]);
    assert_eq!(
        stdout(&qualified),
        "src/main.rs:2:23:let text = store::load(\"data.txt\");\n"
    );
    let other = ripsem(&dir.path, &["callers", "Index::load", "-q"]);
    assert_eq!(other.status.code(), Some(1));
}

/// Calls of a name that are not written with the qualifier asked for are
/// counted, so the answer does not read as if nothing called it.
#[test]
#[cfg(feature = "treesitter")]
fn callers_of_a_qualifier_no_call_has_say_how_often_the_name_is_called() {
    let dir = repository_with_calls();
    let note = |args: &[&str]| stdout(&ripsem(&dir.path, args)).trim().to_string();
    assert_eq!(
        note(&["callers", "Index::load"]),
        "no calls of Index::load found, but load is called 4 times with another qualifier or none; `ripsem callers load` lists them"
    );
    assert_eq!(
        note(&["callers", "Index::load", "web", "--depth", "2"]),
        "no calls of Index::load found, but load is called 1 time with another qualifier or none; `ripsem callers load` lists them"
    );
    assert_eq!(note(&["callers", "Index::load", "--json"]), "[]");

    let asked = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"find_callers","arguments":{"name":"Index::load"}}}"#;
    let responses = mcp_once_indexed(&dir.path, &[asked]);
    assert_eq!(
        tool_text(&responses[0]),
        "No calls of Index::load found, but load is called 4 times with another qualifier or none; ask for load to list them."
    );

    // A script is asked for by its file name; `sh` alone is another command.
    dir.write("bin/all.sh", "sh other.sh\n");
    assert_eq!(
        note(&["callers", "gone.sh"]),
        "no calls of gone.sh found, and no declaration named sh in the index; check the spelling"
    );
}

/// A repository where `Store::load` calls a method of its own type, a function
/// declared twice in two files, one declared once and a library function.
#[cfg(feature = "treesitter")]
fn repository_with_callees() -> TempDir {
    let dir = TempDir::new();
    dir.write(
        "src/store.rs",
        "pub struct Store;\n\nimpl Store {\n    pub fn load(&self, path: &str) -> String {\n        let text = std::fs::read_to_string(path).unwrap_or_default();\n        let parsed = parse(&text);\n        Self::validate(&parsed);\n        helper(parsed)\n    }\n\n    fn validate(text: &str) {\n        check(text);\n    }\n}\n\nfn parse(text: &str) -> String {\n    text.trim().to_string()\n}\n\nfn helper(text: String) -> String {\n    text\n}\n\nfn check(text: &str) {}\n\nfn idle() {}\n",
    );
    dir.write(
        "src/other.rs",
        "fn parse(x: &str) -> usize {\n    x.len()\n}\n\nfn go() {\n    parse(\"a\");\n}\n\nfn idle() {}\n",
    );
    dir.write(
        "src/main.rs",
        "fn main() {\n    let s = store::Store;\n    s.load(\"a\");\n}\n",
    );
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());
    dir
}

#[test]
#[cfg(feature = "treesitter")]
fn callees_lists_each_call_in_a_declaration_with_where_it_leads() {
    let dir = repository_with_callees();
    let out = ripsem(&dir.path, &["callees", "Store::load"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    let heads: Vec<&str> = text.lines().filter(|l| l.starts_with("src/")).collect();
    assert_eq!(
        heads,
        [
            "src/store.rs:5:29  std::fs::read_to_string  ->  external",
            "src/store.rs:5:50  unwrap_or_default  ->  external",
            "src/store.rs:6:22  parse  ->  src/store.rs:16  fn parse",
            "src/store.rs:7:15  Self::validate  ->  src/store.rs:11  fn Store::validate",
            "src/store.rs:8:9  helper  ->  src/store.rs:20  fn helper",
        ],
        "{text}"
    );
    assert!(text.contains("    Self::validate(&parsed);"), "{text}");

    let vimgrep = stdout(&ripsem(&dir.path, &["callees", "Store::load", "--vimgrep"]));
    assert_eq!(vimgrep.lines().count(), 5, "{vimgrep}");
    assert!(
        vimgrep.contains("src/store.rs:7:15:Self::validate(&parsed);"),
        "{vimgrep}"
    );
    assert_eq!(
        stdout(&ripsem(&dir.path, &["callees", "Store.load", "-l"])),
        "src/store.rs\n"
    );
    let counts = stdout(&ripsem(&dir.path, &["callees", "load", "src", "-c"]));
    assert_eq!(counts.trim(), "5  src/store.rs", "{counts}");
    let jsonl = stdout(&ripsem(&dir.path, &["callees", "load", "--jsonl"]));
    assert_eq!(jsonl.lines().count(), 5, "{jsonl}");

    let json: serde_json::Value = serde_json::from_str(&stdout(&ripsem(
        &dir.path,
        &["callees", "Store::load", "--json"],
    )))
    .unwrap();
    assert_eq!(json.as_array().unwrap().len(), 5);
    assert_eq!(json[0]["callee"], "read_to_string");
    assert_eq!(json[0]["qualifier"], json!(["std", "fs"]));
    assert_eq!(json[0]["candidates"], 0);
    assert!(json[0]["declaration"].is_null());
    assert_eq!(json[3]["callee"], "validate");
    assert_eq!(json[3]["candidates"], 1);
    assert_eq!(
        json[3]["declaration"],
        json!({
            "path": "src/store.rs",
            "kind": "fn",
            "symbol": "Store::validate",
            "start_line": 11,
            "end_line": 13
        })
    );

    let page = stdout(&ripsem(
        &dir.path,
        &[
            "callees",
            "Store::load",
            "-k",
            "2",
            "--offset",
            "3",
            "--vimgrep",
        ],
    ));
    assert_eq!(page.lines().count(), 2, "{page}");
    assert!(page.starts_with("src/store.rs:7:15:"), "{page}");
}

#[test]
#[cfg(feature = "treesitter")]
fn callees_says_how_many_declarations_answer_a_call_and_prefers_the_file_it_is_in() {
    let dir = repository_with_callees();
    // `parse` is declared in two files; the call in other.rs reads the one beside it.
    let go = stdout(&ripsem(&dir.path, &["callees", "go"]));
    assert!(
        go.starts_with("src/other.rs:6:5  parse  ->  src/other.rs:1  fn parse"),
        "{go}"
    );
    // A call through a receiver leads to the one declaration of its name.
    let main = ripsem(&dir.path, &["callees", "main", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&stdout(&main)).unwrap();
    assert_eq!(json[0]["callee"], "load");
    assert_eq!(json[0]["candidates"], 1);
    assert_eq!(json[0]["declaration"]["symbol"], "Store::load");
}

#[test]
#[cfg(feature = "treesitter")]
fn callees_takes_the_php_name_that_outline_prints_with_its_namespace() {
    let dir = TempDir::new();
    dir.write(
        "src/Service.php",
        "<?php\nnamespace App\\Models;\n\nclass Service {\n    public function run() {\n        $this->load();\n    }\n\n    private function load() {}\n}\n",
    );
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());
    let outline = stdout(&ripsem(&dir.path, &["outline", "src/Service.php"]));
    assert!(outline.contains(r"App\Models::Service::run"), "{outline}");
    let out = ripsem(&dir.path, &["callees", r"App\Models::Service::run"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains(r"src/Service.php:6:16  $this->load  ->  src/Service.php:9  fn App\Models::Service::load"),
        "{}",
        stdout(&out)
    );
}

#[test]
#[cfg(feature = "treesitter")]
fn callees_depth_lists_the_calls_inside_what_each_call_leads_to_once() {
    let dir = repository_with_callees();
    let out = ripsem(&dir.path, &["callees", "Store::load", "--depth", "2"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    let heads: Vec<&str> = text.lines().filter(|l| l.contains("  ->  ")).collect();
    assert_eq!(
        heads,
        [
            "src/store.rs:5:29  std::fs::read_to_string  ->  external",
            "src/store.rs:5:50  unwrap_or_default  ->  external",
            "src/store.rs:6:22  parse  ->  src/store.rs:16  fn parse",
            "  src/store.rs:17:10  text.trim  ->  external",
            "  src/store.rs:17:17  to_string  ->  external",
            "src/store.rs:7:15  Self::validate  ->  src/store.rs:11  fn Store::validate",
            "  src/store.rs:12:9  check  ->  src/store.rs:24  fn check",
            "src/store.rs:8:9  helper  ->  src/store.rs:20  fn helper",
        ],
        "{text}"
    );
    let one = stdout(&ripsem(
        &dir.path,
        &["callees", "Store::load", "--depth", "1"],
    ));
    assert_eq!(one.matches("  ->  ").count(), 5, "{one}");

    let json: serde_json::Value = serde_json::from_str(&stdout(&ripsem(
        &dir.path,
        &["callees", "Store::load", "--depth", "3", "--json"],
    )))
    .unwrap();
    let depths: Vec<u64> = json
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["depth"].as_u64().unwrap())
        .collect();
    assert_eq!(depths, [1, 1, 1, 2, 2, 1, 2, 1]);

    let page = stdout(&ripsem(
        &dir.path,
        &[
            "callees",
            "Store::load",
            "--depth",
            "2",
            "-k",
            "2",
            "--offset",
            "3",
            "--vimgrep",
        ],
    ));
    assert_eq!(page.lines().count(), 2, "{page}");

    for bad in ["0", "9", "x"] {
        let refused = ripsem(&dir.path, &["callees", "go", "--depth", bad]);
        assert_eq!(refused.status.code(), Some(2), "{bad}");
    }
}

#[test]
#[cfg(feature = "treesitter")]
fn callees_declared_and_external_keep_one_kind_of_call_and_the_tree_links_its_levels() {
    let dir = repository_with_callees();
    let own = ripsem(
        &dir.path,
        &[
            "callees",
            "Store::load",
            "--depth",
            "2",
            "--declared",
            "--vimgrep",
        ],
    );
    assert!(own.status.success(), "{}", stderr(&own));
    let lines: Vec<String> = stdout(&own).lines().map(String::from).collect();
    assert_eq!(
        lines,
        [
            "src/store.rs:6:22:let parsed = parse(&text);",
            "src/store.rs:7:15:Self::validate(&parsed);",
            "src/store.rs:12:9:check(text);",
            "src/store.rs:8:9:helper(parsed)",
        ]
    );
    let outside = stdout(&ripsem(
        &dir.path,
        &[
            "callees",
            "Store::load",
            "--depth",
            "2",
            "--external",
            "--vimgrep",
        ],
    ));
    assert_eq!(outside.lines().count(), 4, "{outside}");
    assert!(!outside.contains("parse(&text)"), "{outside}");

    let both = ripsem(&dir.path, &["callees", "go", "--declared", "--external"]);
    assert_eq!(both.status.code(), Some(2));
    let none = ripsem(
        &dir.path,
        &["callees", "idle", "src/other.rs", "--declared"],
    );
    assert_eq!(
        stdout(&none).trim(),
        "no declared calls found inside fn idle at src/other.rs:9-9"
    );

    let json: serde_json::Value = serde_json::from_str(&stdout(&ripsem(
        &dir.path,
        &["callees", "Store::load", "--depth", "2", "--json"],
    )))
    .unwrap();
    let from: Vec<(&str, Option<&str>)> = json
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["callee"].as_str().unwrap(), c["from"].as_str()))
        .collect();
    assert_eq!(
        from,
        [
            ("read_to_string", None),
            ("unwrap_or_default", None),
            ("parse", None),
            ("trim", Some("src/store.rs:6:22")),
            ("to_string", Some("src/store.rs:6:22")),
            ("validate", None),
            ("check", Some("src/store.rs:7:15")),
            ("helper", None),
        ]
    );
}

#[test]
#[cfg(feature = "treesitter")]
fn callers_depth_lists_who_calls_the_callers_once_per_name() {
    let dir = TempDir::new();
    dir.write(
        "a.rs",
        "fn top() {\n    mid();\n}\nfn mid() {\n    leaf();\n}\nfn leaf() {}\nfn side() {\n    leaf();\n}\n",
    );
    dir.write(
        "b.rs",
        "fn ping() {\n    pong();\n}\nfn pong() {\n    ping();\n    pong();\n}\n",
    );
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let up = ripsem(&dir.path, &["callers", "leaf", "--depth", "3", "--vimgrep"]);
    assert!(up.status.success(), "{}", stderr(&up));
    assert_eq!(
        stdout(&up),
        "a.rs:5:5:leaf();\na.rs:9:5:leaf();\na.rs:2:5:mid();\n"
    );
    let one = stdout(&ripsem(&dir.path, &["callers", "leaf", "--vimgrep"]));
    assert_eq!(one, "a.rs:5:5:leaf();\na.rs:9:5:leaf();\n");

    let json: serde_json::Value = serde_json::from_str(&stdout(&ripsem(
        &dir.path,
        &["callers", "leaf", "--depth", "2", "--json"],
    )))
    .unwrap();
    let rows: Vec<(u64, Option<&str>, &str)> = json
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["depth"].as_u64().unwrap(),
                c["from"].as_str(),
                c["callee"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (1, None, "leaf"),
            (1, None, "leaf"),
            (2, Some("a.rs:5:5"), "mid")
        ]
    );

    let text = stdout(&ripsem(&dir.path, &["callers", "leaf", "--depth", "2"]));
    assert!(text.contains("\n  a.rs:2:5  fn top"), "{text}");

    // A cycle ends where a name comes back.
    let cycle = stdout(&ripsem(
        &dir.path,
        &["callers", "ping", "--depth", "8", "--vimgrep"],
    ));
    assert_eq!(
        cycle,
        "b.rs:5:5:ping();\nb.rs:2:5:pong();\nb.rs:6:5:pong();\n"
    );

    let none = ripsem(&dir.path, &["callers", "top", "--depth", "3"]);
    assert!(none.status.success());
    assert!(
        stdout(&none).starts_with("no calls of top found, but top is declared"),
        "{}",
        stdout(&none)
    );
    let quiet = ripsem(&dir.path, &["callers", "top", "--depth", "3", "-q"]);
    assert_eq!(quiet.status.code(), Some(1));
    assert_eq!(
        ripsem(&dir.path, &["callers", "top", "--depth", "9"])
            .status
            .code(),
        Some(2)
    );
}

#[test]
#[cfg(feature = "treesitter")]
fn callees_depth_ends_a_cycle_where_it_returns() {
    let dir = TempDir::new();
    dir.write(
        "a.rs",
        "fn ping() {\n    pong();\n}\nfn pong() {\n    ping();\n    pong();\n}\n",
    );
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());
    let out = stdout(&ripsem(
        &dir.path,
        &["callees", "ping", "--depth", "8", "--vimgrep"],
    ));
    assert_eq!(
        out,
        "a.rs:2:5:pong();\na.rs:5:5:ping();\na.rs:6:5:pong();\n"
    );
}

#[test]
#[cfg(feature = "treesitter")]
fn callees_refuses_a_name_declared_twice_and_a_path_or_qualifier_picks_one() {
    let dir = repository_with_callees();
    let twice = ripsem(&dir.path, &["callees", "idle"]);
    assert_eq!(twice.status.code(), Some(1));
    let err = stderr(&twice);
    assert!(err.contains("'idle' is declared 2 times"), "{err}");
    assert!(err.contains("src/other.rs:9  fn idle"), "{err}");
    assert!(err.contains("src/store.rs:26  fn idle"), "{err}");
    assert!(twice.stdout.is_empty());

    let by_path = ripsem(&dir.path, &["callees", "idle", "src/other.rs"]);
    assert!(by_path.status.success(), "{}", stderr(&by_path));
    assert_eq!(
        stdout(&by_path).trim(),
        "no calls found inside fn idle at src/other.rs:9-9"
    );
    let by_lang = ripsem(&dir.path, &["callees", "go", "src", "--lang", "py"]);
    assert!(!by_lang.status.success());
    assert!(
        stderr(&by_lang).contains("no indexed file matches path 'src' and lang py"),
        "{}",
        stderr(&by_lang)
    );
}

#[test]
#[cfg(feature = "treesitter")]
fn callees_reports_nothing_with_the_exit_codes_of_callers() {
    let dir = repository_with_callees();
    let unknown = ripsem(&dir.path, &["callees", "nowhere"]);
    assert!(unknown.status.success());
    assert_eq!(
        stdout(&unknown).trim(),
        "no declaration named nowhere in the index; check the spelling"
    );
    assert_eq!(
        ripsem(&dir.path, &["callees", "nowhere", "-q"])
            .status
            .code(),
        Some(1)
    );
    assert_eq!(
        ripsem(&dir.path, &["callees", "Store::load", "-q"])
            .status
            .code(),
        Some(0)
    );
    let quiet_idle = ripsem(&dir.path, &["callees", "check", "-q"]);
    assert_eq!(quiet_idle.status.code(), Some(1));
    let json = stdout(&ripsem(&dir.path, &["callees", "check", "--json"]));
    assert_eq!(json.trim(), "[]");
    let past = ripsem(
        &dir.path,
        &["callees", "Store::load", "--offset", "9", "--vimgrep"],
    );
    assert!(past.status.success());
    assert!(past.stdout.is_empty());
}

#[test]
#[cfg(feature = "treesitter")]
fn callees_refuses_the_options_callers_refuses() {
    let dir = repository_with_callees();
    for args in [
        vec!["callees", "go", "--min-score", "0.5"],
        vec!["callees", "go", "-e", "x"],
        vec!["callees", "go", "-c", "--sort", "path"],
        vec!["callees", "go", "--json", "--vimgrep"],
        vec!["callees", "go", "-0"],
        vec!["callees", "Index::"],
    ] {
        let out = ripsem(&dir.path, &args);
        assert!(!out.status.success(), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }
    assert_eq!(
        ripsem(&dir.path, &["callees", "go", "-c", "--sort", "path"])
            .status
            .code(),
        Some(2)
    );
    let listed = ripsem(&dir.path, &["callees", "Store::load", "-l", "-0"]);
    assert_eq!(listed.stdout, b"src/store.rs\0");
}

#[test]
#[cfg(not(feature = "treesitter"))]
fn callees_says_this_build_has_no_call_site_grammars() {
    let dir = TempDir::new();
    dir.write("a.rs", "fn a() { b(); }\nfn b() {}\n");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    let out = ripsem(&dir.path, &["callees", "a"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("no call-site grammars"),
        "{}",
        stderr(&out)
    );
}

/// `callers --since` and the MCP `since` argument of `find_callers` keep the
/// calls in the files that differ from the revision, as `search` does, and a
/// revision the repository does not have is an error either way.
#[test]
#[cfg(feature = "treesitter")]
fn callers_take_since_on_the_command_line_and_over_mcp() {
    let dir = repository_with_calls();
    commit_all(&dir);
    dir.write(
        "src/store.rs",
        "pub fn load(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}
\n         pub fn save(path: &str, text: &str) {
    let _ = load(path);
    let _ = text;
}
",
    );

    let files = stdout(&ripsem(
        &dir.path,
        &["callers", "load", "--since", "HEAD", "-l"],
    ));
    assert_eq!(
        files,
        "src/store.rs
"
    );
    let unknown = ripsem(&dir.path, &["callers", "load", "--since", "no-such-rev"]);
    assert!(!unknown.status.success());

    let responses = mcp_over_stdio(
        &dir.path,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"find_callers","arguments":{"name":"load","since":"HEAD"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"find_callers","arguments":{"name":"load","since":"no-such-rev"}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"find_callers","arguments":{"name":"load","since":7}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
        ],
    );
    let result = &responses[0]["result"];
    assert_eq!(result["isError"], false, "{result}");
    let calls = result["structuredContent"]["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 1, "{result}");
    assert_eq!(calls[0]["path"], "src/store.rs");
    let text = |i: usize| {
        responses[i]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(responses[1]["result"]["isError"], true);
    assert!(
        text(1).contains("unknown revision 'no-such-rev'"),
        "{}",
        text(1)
    );
    assert!(text(2).contains("'since' must be a string"), "{}", text(2));
    let tool = responses[3]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "find_callers")
        .unwrap();
    assert!(tool["inputSchema"]["properties"]["since"].is_object());
}

/// `find_callers` answers over stdio with the calls as structured content, and
/// its errors are tool errors in the CLI's words; a score option is unknown.
#[test]
#[cfg(feature = "treesitter")]
fn find_callers_returns_the_calls_over_stdio() {
    let dir = repository_with_calls();
    let responses = mcp_over_stdio(
        &dir.path,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"find_callers","arguments":{"name":"load","path":"src"}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"find_callers","arguments":{"name":"Index::"}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"find_callers","arguments":{"name":"load","min_score":0.5}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"find_callers","arguments":{"name":"save"}}}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"find_callers","arguments":{"name":"nothing_calls_this"}}}"#,
        ],
    );
    let tool = &responses[0]["result"]["tools"][5];
    assert_eq!(tool["name"], "find_callers");
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    assert!(tool["outputSchema"].is_object());

    let result = &responses[1]["result"];
    assert_eq!(result["isError"], false, "{result}");
    let calls = result["structuredContent"]["calls"].as_array().unwrap();
    let places: Vec<String> = calls
        .iter()
        .map(|c| {
            let path = c["path"].as_str().unwrap();
            format!("{path}:{}:{}", c["line"], c["column"])
        })
        .collect();
    assert_eq!(places, ["src/main.rs:2:23", "src/store.rs:5:13"]);
    assert_eq!(calls[0]["symbol"], "main");
    assert_eq!(calls[0]["qualifier"], json!(["store"]));
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("src/main.rs:2:23  fn main")
    );

    let text = |i: usize| {
        responses[i]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(responses[2]["result"]["isError"], true);
    assert!(
        text(2).contains("'Index::' is not a function name"),
        "{}",
        text(2)
    );
    assert_eq!(responses[3]["result"]["isError"], true);
    assert!(
        text(3).contains("unknown argument 'min_score'"),
        "{}",
        text(3)
    );
    // A name that is declared and never called is told from one that is not there.
    assert_eq!(
        text(4),
        "No calls of save found, but save is declared 1 time in the index; the symbol tool shows where."
    );
    assert_eq!(
        text(5),
        "No calls of nothing_calls_this found, and no declaration named nothing_calls_this in the index."
    );
    for i in [4, 5] {
        assert_eq!(responses[i]["result"]["isError"], false);
        assert_eq!(
            responses[i]["result"]["structuredContent"]["calls"],
            json!([])
        );
    }
}

/// `find_callees` answers over stdio with the declaration and its calls as
/// structured content, and a client of a revision before structured output is
/// given the text alone.
#[test]
#[cfg(feature = "treesitter")]
fn find_callees_returns_the_calls_over_stdio_and_not_structure_to_an_old_client() {
    let dir = repository_with_callees();
    let responses = mcp_over_stdio(
        &dir.path,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"find_callees","arguments":{"name":"Store::load"}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"find_callees","arguments":{"name":"idle"}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"find_callees","arguments":{"name":"load","min_score":0.5}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"find_callees","arguments":{"name":"Store::load","depth":2,"limit":20}}}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"find_callees","arguments":{"name":"Store::load","depth":9}}}"#,
        ],
    );
    let tool = &responses[0]["result"]["tools"][6];
    assert_eq!(tool["name"], "find_callees");
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    assert!(tool["outputSchema"].is_object());

    let result = &responses[1]["result"];
    assert_eq!(result["isError"], false, "{result}");
    let structured = &result["structuredContent"];
    assert_eq!(structured["declaration"]["symbol"], "Store::load");
    let leads: Vec<(&str, u64)> = structured["calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["callee"].as_str().unwrap(),
                c["candidates"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        leads,
        [
            ("read_to_string", 0),
            ("unwrap_or_default", 0),
            ("parse", 1),
            ("validate", 1),
            ("helper", 1)
        ]
    );
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("Calls inside fn Store::load at src/store.rs:4-9:\n"),
    );
    assert_eq!(responses[2]["result"]["isError"], true);
    assert_eq!(responses[3]["result"]["isError"], true);
    assert!(
        responses[3]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unknown argument 'min_score'")
    );

    let depths: Vec<u64> = responses[4]["result"]["structuredContent"]["calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["depth"].as_u64().unwrap())
        .collect();
    assert_eq!(depths, [1, 1, 1, 2, 2, 1, 2, 1]);
    assert!(
        responses[4]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\n  src/store.rs:12:9  check  ->  src/store.rs:24  fn check")
    );
    let only = |args: &str| {
        let request = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"find_callees","arguments":{args}}}}}"#
        );
        let answer = mcp_over_stdio(&dir.path, &[request.as_str()]);
        answer[0]["result"].clone()
    };
    let declared = only(r#"{"name":"Store::load","depth":2,"limit":20,"declared":true}"#);
    let calls = declared["structuredContent"]["calls"].as_array().unwrap();
    let named: Vec<(&str, Option<&str>)> = calls
        .iter()
        .map(|c| (c["callee"].as_str().unwrap(), c["from"].as_str()))
        .collect();
    assert_eq!(
        named,
        [
            ("parse", None),
            ("validate", None),
            ("check", Some("src/store.rs:7:15")),
            ("helper", None)
        ]
    );
    let external = only(r#"{"name":"Store::load","external":true}"#);
    assert_eq!(
        external["structuredContent"]["calls"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let both = only(r#"{"name":"Store::load","declared":true,"external":true}"#);
    assert_eq!(both["isError"], true);
    let unknown = only(r#"{"name":"Store::load","nope":1}"#);
    assert!(
        unknown["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("limit, offset, since, depth, declared and external")
    );
    assert_eq!(responses[5]["result"]["isError"], true);
    assert!(
        responses[5]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("'depth' must be an integer from 1 to 8")
    );

    let old = mcp_over_stdio(
        &dir.path,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"find_callees","arguments":{"name":"Store::load"}}}"#,
        ],
    );
    let listed = old[1]["result"]["tools"].as_array().unwrap();
    let callees = listed.iter().find(|t| t["name"] == "find_callees").unwrap();
    assert!(callees.get("outputSchema").is_none(), "{callees}");
    assert!(old[2]["result"].get("structuredContent").is_none());
    assert_eq!(old[2]["result"]["isError"], false);
}

/// `callers load app web` takes several paths, and so does the MCP `path`
/// argument of `find_callers`, as a list; a lone string works as before, and a
/// list that holds the whole repository restricts nothing, as on the command line.
#[test]
#[cfg(feature = "treesitter")]
fn find_callers_takes_a_list_of_paths_as_the_command_line_does() {
    let dir = repository_with_calls();
    let call = |id: u32, path: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"find_callers","arguments":{{"name":"load","path":{path}}}}}}}"#
        )
    };
    let messages = [
        call(1, r#"["app","web"]"#),
        call(2, r#""src""#),
        call(3, r#"["app","."]"#),
        call(4, r#"[]"#),
        call(5, r#"["app",7]"#),
        call(6, r#"{"a":1}"#),
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#.to_string(),
    ];
    let messages: Vec<&str> = messages.iter().map(String::as_str).collect();
    let responses = mcp_over_stdio(&dir.path, &messages);
    let files = |i: usize| -> Vec<String> {
        let result = &responses[i]["result"];
        assert_eq!(result["isError"], false, "{result}");
        let mut files: Vec<String> = result["structuredContent"]["calls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["path"].as_str().unwrap().to_string())
            .collect();
        files.dedup();
        files
    };
    let on_the_command_line = stdout(&ripsem(&dir.path, &["callers", "load", "app", "web", "-l"]));
    assert_eq!(
        on_the_command_line.lines().collect::<Vec<_>>(),
        ["app/handlers.py", "web/app.js"]
    );
    assert_eq!(files(0), ["app/handlers.py", "web/app.js"]);
    assert_eq!(files(1), ["src/main.rs", "src/store.rs"]);
    let everywhere = [
        "app/handlers.py",
        "src/main.rs",
        "src/store.rs",
        "web/app.js",
    ];
    assert_eq!(files(2), everywhere);
    assert_eq!(files(3), everywhere);

    let text = |i: usize| {
        responses[i]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(responses[4]["result"]["isError"], true);
    assert!(text(4).contains("'path' must hold strings"), "{}", text(4));
    assert_eq!(responses[5]["result"]["isError"], true);
    assert!(
        text(5).contains("'path' must be a string or an array of strings"),
        "{}",
        text(5)
    );
    let tool = responses[6]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "find_callers")
        .unwrap();
    let path = &tool["inputSchema"]["properties"]["path"];
    assert_eq!(path["type"], json!(["string", "array"]), "{path}");
    assert_eq!(path["items"], json!({ "type": "string" }), "{path}");
}

#[test]
#[cfg(feature = "treesitter")]
fn callers_refuses_a_name_that_is_not_one_and_the_score_options() {
    let dir = repository_with_calls();
    let bad = ripsem(&dir.path, &["callers", "Index::"]);
    assert!(!bad.status.success());
    assert!(
        stderr(&bad).contains("'Index::' is not a function name"),
        "{}",
        stderr(&bad)
    );

    let scored = ripsem(&dir.path, &["callers", "load", "--min-score", "0.5"]);
    assert!(!scored.status.success());
    assert!(
        stderr(&scored).contains("--min-score"),
        "{}",
        stderr(&scored)
    );
}

/// What `install vscode` leaves in `.vscode/mcp.json` that started as `before`.
fn vscode_config_after_install(before: &str) -> String {
    let dir = TempDir::new();
    dir.write(".vscode/mcp.json", before);
    let install = ripsem(&dir.path, &["install", "vscode"]);
    assert!(install.status.success(), "{}", stderr(&install));
    std::fs::read_to_string(dir.path.join(".vscode/mcp.json")).unwrap()
}

/// VS Code accepts comments and trailing commas in `mcp.json`, so a file that
/// has them is edited as text: the user's comments, layout and line breaks stay,
/// there is one ripsem entry, and a second run changes nothing.
#[test]
fn install_adds_to_a_config_with_comments_and_trailing_commas() {
    let cases: [(&str, &[&str]); 7] = [
        (
            "{\n  // before the list\n  \"servers\": {\n    // inside\n    \"zeta\": { \"command\": \"z\" } // after zeta\n  }\n}\n",
            &["// before the list", "// inside", "// after zeta"],
        ),
        (
            "{\n  \"servers\": {\n    \"zeta\": { \"command\": \"z\" },\n  },\n}\n",
            &[],
        ),
        (
            "{\n  \"servers\": { /* none yet */ }\n}\n",
            &["/* none yet */"],
        ),
        (
            "{\"servers\": {\"zeta\": {\"command\": \"z\"}}, // x\n \"x\": 1}\n",
            &["// x"],
        ),
        (
            "{\r\n  \"servers\": {\r\n    \"zeta\": { \"command\": \"z\" },\r\n  }\r\n}\r\n",
            &[],
        ),
        (
            "{\n\t\"servers\": {\n\t\t\"zeta\": {\"command\": \"z\"},\n\t}\n}\n",
            &[],
        ),
        (
            "{\n  // \"servers\": { \"zeta\": {} }\n  \"other\": 1,\n}\n",
            &["// \"servers\": { \"zeta\": {} }"],
        ),
    ];
    for (input, comments) in cases {
        let out = vscode_config_after_install(input);
        assert_eq!(
            out.matches("\"ripsem\":").count(),
            1,
            "{input:?} -> {out:?}"
        );
        assert!(out.contains("\"mcp\""), "{out:?}");
        for comment in comments {
            assert!(out.contains(comment), "{comment:?} lost in {out:?}");
        }
        if input.contains("\r\n") {
            assert!(!out.replace("\r\n", "").contains('\n'), "{out:?}");
        }
        if input.contains('\t') {
            assert!(out.contains("\n\t\t\"ripsem\""), "{out:?}");
        }
        assert_eq!(
            vscode_config_after_install(&out),
            out,
            "a second run changed {out:?}"
        );
    }
}

/// An entry the user already has is left as it is, with the comments around it.
#[test]
fn install_leaves_a_ripsem_entry_in_a_config_with_comments() {
    let before = "{\n  // mine\n  \"servers\": {\n    \"ripsem\": { \"command\": \"/x\" }, // kept\n  },\n}\n";
    assert_eq!(vscode_config_after_install(before), before);
}

/// What cannot be placed with certainty is refused, and the file is not touched.
#[test]
fn install_refuses_a_config_it_cannot_place_an_entry_in() {
    for (bad, reason) in [
        (
            "{\"servers\": {\"zeta\": {\"command\": \"z\"}",
            "not valid JSON",
        ),
        ("{\"servers\": [1]} // c", "not a JSON object"),
        (
            "{ /* a */ \"servers\": {}, \"servers\": {} }",
            "more than once",
        ),
    ] {
        let dir = TempDir::new();
        dir.write(".vscode/mcp.json", bad);
        let install = ripsem(&dir.path, &["install", "vscode"]);
        assert_eq!(install.status.code(), Some(1), "{bad:?}");
        assert!(
            stderr(&install).contains(reason),
            "{bad:?}: {}",
            stderr(&install)
        );
        assert_eq!(
            std::fs::read_to_string(dir.path.join(".vscode/mcp.json")).unwrap(),
            bad
        );
    }
}

#[test]
fn install_dry_run_says_what_it_would_write_in_either_flag_position() {
    for args in [
        ["install", "--dry-run", "claude-code"],
        ["install", "claude-code", "--dry-run"],
    ] {
        let dir = TempDir::new();
        let out = ripsem(&dir.path, &args);
        assert!(out.status.success(), "{}", stderr(&out));
        let said = stdout(&out);
        assert!(said.contains("would write"), "{said}");
        assert!(said.contains("would add ripsem to"), "{said}");
        assert!(said.contains("would add a note"), "{said}");
        assert!(!said.contains("restart"), "{said}");
        assert_eq!(std::fs::read_dir(&dir.path).unwrap().count(), 0);
    }
}

/// A dry run prints the file it would write as it would read afterwards, the
/// entries it keeps included, and leaves the file as it was.
#[test]
fn install_dry_run_prints_the_file_it_would_write() {
    let dir = TempDir::new();
    let before = "{\n  \"mcpServers\": {\n    \"other\": {\"command\": \"other-server\"}\n  }\n}\n";
    dir.write(".mcp.json", before);
    let out = ripsem(&dir.path, &["install", "--dry-run", "claude-code"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let said = stdout(&out);
    assert!(said.contains("resulting"), "{said}");
    assert!(said.contains("\"other-server\""), "{said}");
    assert!(said.contains("\"ripsem\""), "{said}");
    assert!(said.contains("\"args\""), "{said}");
    assert_eq!(
        std::fs::read_to_string(dir.path.join(".mcp.json")).unwrap(),
        before
    );
}

/// After an upgrade the note an earlier version wrote described a server that
/// has gained tools since. `install` used to leave it, and `uninstall` refused
/// to take it out, calling it a note the user had changed.
#[test]
fn install_replaces_the_note_an_earlier_version_wrote_and_uninstall_removes_it() {
    let old = "## Code search\n\nThis repository is indexed by ripsem. To find where something is\nimplemented, call the `search` tool of the `ripsem` MCP server first, with an\nidentifier, an error message or a plain description of the behaviour. Each hit\nnames a file and a line range; read those lines rather than the whole file. Use\ngrep when every occurrence of a string is needed.\n";

    let dir = TempDir::new();
    dir.write("CLAUDE.md", &format!("# Project\n\n{old}"));
    let done = ripsem(&dir.path, &["install", "claude-code"]);
    assert!(done.status.success(), "{}", stderr(&done));
    assert!(
        stdout(&done).contains("updated the ripsem note"),
        "{}",
        stdout(&done)
    );
    let now = std::fs::read_to_string(dir.path.join("CLAUDE.md")).unwrap();
    assert!(now.contains("find_callers"), "{now}");
    assert_eq!(
        now.matches("This repository is indexed by ripsem.").count(),
        1,
        "the old note was replaced, not added to: {now}"
    );
    assert!(now.starts_with("# Project\n"), "{now}");

    let out = ripsem(&dir.path, &["uninstall", "claude-code"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(dir.path.join("CLAUDE.md")).unwrap(),
        "# Project\n"
    );

    // A note the user changed is still nobody else's to touch.
    dir.write(
        "CLAUDE.md",
        "# Project\n\n## Code search\n\nThis repository is indexed by ripsem. Ask Ann first.\n",
    );
    let kept = ripsem(&dir.path, &["install", "claude-code"]);
    assert!(kept.status.success(), "{}", stderr(&kept));
    assert!(stdout(&kept).contains("left as it is"), "{}", stdout(&kept));
    assert!(
        std::fs::read_to_string(dir.path.join("CLAUDE.md"))
            .unwrap()
            .contains("Ask Ann first")
    );
    let refused = ripsem(&dir.path, &["uninstall", "claude-code"]);
    assert!(refused.status.success(), "{}", stderr(&refused));
    assert!(
        stdout(&refused).contains("was changed after it was added"),
        "{}",
        stdout(&refused)
    );
}

#[test]
fn uninstall_takes_out_what_install_put_in_and_says_so() {
    let dir = TempDir::new();
    dir.write("CLAUDE.md", "# Project\n");
    assert!(
        ripsem(&dir.path, &["install", "claude-code"])
            .status
            .success()
    );

    let planned = ripsem(&dir.path, &["uninstall", "claude-code", "--dry-run"]);
    assert!(planned.status.success(), "{}", stderr(&planned));
    let said = stdout(&planned);
    assert!(said.contains("would remove ripsem from"), "{said}");
    assert!(said.contains("would delete"), "{said}");
    assert!(dir.path.join(".mcp.json").exists());

    let done = ripsem(&dir.path, &["uninstall", "claude-code"]);
    assert!(done.status.success(), "{}", stderr(&done));
    assert!(stdout(&done).contains("removed ripsem from"));
    assert!(!dir.path.join(".mcp.json").exists());
    assert_eq!(
        std::fs::read_to_string(dir.path.join("CLAUDE.md")).unwrap(),
        "# Project\n"
    );

    let again = ripsem(&dir.path, &["uninstall", "claude-code"]);
    assert!(again.status.success(), "{}", stderr(&again));
    assert!(stdout(&again).contains("nothing to remove"));
    assert!(
        !stdout(&again).contains("restart"),
        "nothing was removed, so there is nothing to restart for: {}",
        stdout(&again)
    );
}

/// `--jsonl` prints the objects of `--json` one to a line, in the same order,
/// and nothing at all when no hit is left.
#[test]
fn jsonl_prints_one_hit_to_a_line() {
    let dir = repository_with_a_copied_check();
    let array: Vec<serde_json::Value> = serde_json::from_str(&stdout(&ripsem(
        &dir.path,
        &["search", "verify password", "--json"],
    )))
    .unwrap();
    assert!(array.len() >= 2, "{array:?}");

    let lines = stdout(&ripsem(
        &dir.path,
        &["search", "verify password", "--jsonl"],
    ));
    let rows: Vec<serde_json::Value> = lines
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows, array);

    let similar = stdout(&ripsem(&dir.path, &["similar", "src/login.rs", "--jsonl"]));
    assert!(
        similar
            .lines()
            .all(|l| l.starts_with('{') && l.ends_with('}'))
    );
    assert!(similar.contains("src/signup.rs"), "{similar}");

    let none = ripsem(
        &dir.path,
        &["search", "verify password", "-e", "zzzqqq", "--jsonl"],
    );
    assert!(none.status.success());
    assert_eq!(stdout(&none), "");

    let both = ripsem(&dir.path, &["search", "x", "--jsonl", "--json"]);
    assert_eq!(both.status.code(), Some(2));
}

/// An index cut by other chunk settings, or by an older ripsem, says so in
/// `status`; one that was cut by the settings in the file does not.
#[test]
fn status_says_when_the_index_was_cut_by_other_chunk_settings() {
    let dir = repository_with_a_copied_check();
    let status = stdout(&ripsem(&dir.path, &["status"]));
    assert!(!status.contains("chunk settings"), "{status}");
    assert!(stdout(&ripsem(&dir.path, &["status", "--json"])).contains("\"rechunk\": false"));

    let config = dir.path.join(".ripsem/config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        text.replace("chunk_lines = 40", "chunk_lines = 30"),
    )
    .unwrap();
    let status = stdout(&ripsem(&dir.path, &["status"]));
    assert!(
        status.contains("other chunk settings or an older ripsem"),
        "{status}"
    );
    assert!(stdout(&ripsem(&dir.path, &["status", "--json"])).contains("\"rechunk\": true"));
}

#[test]
#[cfg(feature = "treesitter")]
fn callees_names_the_filters_when_they_leave_the_declaration_out() {
    let dir = repository_with_callees();
    // `go` is declared in src/other.rs, which the path leaves out.
    let filtered = ripsem(&dir.path, &["callees", "go", "src/main.rs"]);
    assert!(filtered.status.success(), "{}", stderr(&filtered));
    assert_eq!(
        stdout(&filtered).trim(),
        "no declaration named go in the files the filters keep"
    );
    let by_lang = ripsem(&dir.path, &["callees", "go", "--lang", "rust"]);
    assert!(
        stdout(&by_lang).contains("parse"),
        "a filter that keeps the declaration finds it: {}",
        stdout(&by_lang)
    );
}

#[cfg(feature = "treesitter")]
#[test]
fn callers_and_callees_help_lists_only_the_options_they_honour() {
    let dir = TempDir::new();
    for command in ["callers", "callees"] {
        let help = stdout(&ripsem(&dir.path, &[command, "--help"]));
        for gone in [
            "--min-score <SCORE>",
            "--regex <PATTERN>",
            "--before-context <N>",
            "--after-context <N>",
        ] {
            assert!(!help.contains(gone), "{command} help lists {gone}: {help}");
        }
        assert!(help.contains("--context"), "{command}: {help}");
        assert!(help.contains("--vimgrep"), "{command}: {help}");
    }
    let search = stdout(&ripsem(&dir.path, &["search", "--help"]));
    for kept in [
        "--min-score <SCORE>",
        "--regex <PATTERN>",
        "--before-context <N>",
        "--after-context <N>",
    ] {
        assert!(search.contains(kept), "search help lost {kept}: {search}");
    }
    // The options are hidden, not removed: they are still refused by name.
    let refused = ripsem(&dir.path, &["callers", "load", "-e", "x"]);
    assert!(
        stderr(&refused).contains("do not apply"),
        "{}",
        stderr(&refused)
    );
}

#[cfg(feature = "treesitter")]
#[test]
fn callers_depth_says_when_the_tree_stops_at_its_call_limit() {
    let dir = TempDir::new();
    let mut source = String::from("fn load() {}\nfn many() {\n");
    source.push_str(&"    load();\n".repeat(10_001));
    source.push_str("}\nfn top() {\n    many();\n}\n");
    dir.write("src/a.rs", &source);
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let note = "the call tree stops at 10000 calls";
    let capped = ripsem(
        &dir.path,
        &[
            "callers", "load", "--depth", "2", "--offset", "9998", "-k", "5",
        ],
    );
    assert!(capped.status.success(), "{}", stderr(&capped));
    assert!(stderr(&capped).contains(note), "{}", stderr(&capped));
    // A page that is not the last says where the next one starts instead.
    let first = ripsem(&dir.path, &["callers", "load", "--depth", "2", "-k", "5"]);
    assert!(!stderr(&first).contains(note), "{}", stderr(&first));
    // Without the cap in play nothing is said.
    let plain = ripsem(&dir.path, &["callers", "many", "--depth", "2", "-k", "5"]);
    assert!(!stderr(&plain).contains(note), "{}", stderr(&plain));
}

#[cfg(feature = "treesitter")]
#[test]
fn callees_says_when_the_tree_stops_at_its_call_limit() {
    let dir = TempDir::new();
    let mut source = String::from("fn many() {\n");
    source.push_str(&"    helper();\n".repeat(10_001));
    source.push_str("}\nfn helper() {}\nfn few() {\n    helper();\n}\n");
    dir.write("src/a.rs", &source);
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let note = "the call tree stops at 10000 calls";
    let capped = ripsem(
        &dir.path,
        &["callees", "many", "--offset", "9998", "-k", "5"],
    );
    assert!(capped.status.success(), "{}", stderr(&capped));
    assert!(stderr(&capped).contains(note), "{}", stderr(&capped));
    let first = ripsem(&dir.path, &["callees", "many", "-k", "5"]);
    assert!(!stderr(&first).contains(note), "{}", stderr(&first));
    let small = ripsem(&dir.path, &["callees", "few"]);
    assert!(!stderr(&small).contains(note), "{}", stderr(&small));
}

#[cfg(feature = "treesitter")]
#[test]
fn callers_and_callees_help_says_sort_path_breaks_the_depth_tree() {
    let dir = TempDir::new();
    for command in ["callers", "callees"] {
        let help = stdout(&ripsem(&dir.path, &[command, "--help"]));
        assert!(
            help.contains("with `--depth` it takes the tree out of its order"),
            "{command}: {help}"
        );
    }
    let search = stdout(&ripsem(&dir.path, &["search", "--help"]));
    assert!(
        !search.contains("takes the tree out of its order"),
        "{search}"
    );
}

#[test]
fn context_options_and_quiet_help_say_where_they_have_no_effect() {
    let dir = TempDir::new();
    let help = stdout(&ripsem(&dir.path, &["search", "--help"]));
    let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
    let ignored = "Ignored by `--json`, `--jsonl`, `--vimgrep`, `-l` and `-c`";
    assert_eq!(help.matches(ignored).count(), 4, "{help}");
    assert!(
        help.contains("With `--json`, `-l` or `-c` it still prints nothing"),
        "{help}"
    );
}

#[test]
fn completions_leave_out_the_options_hidden_on_callers_and_callees() {
    let dir = TempDir::new();
    let hidden = [
        "--min-score",
        "--regex",
        "--before-context",
        "--after-context",
    ];

    let fish = stdout(&ripsem(&dir.path, &["completions", "fish"]));
    for command in ["callers", "callees"] {
        let marker = format!("__fish_ripsem_using_subcommand {command}\"");
        let lines: Vec<&str> = fish.lines().filter(|l| l.contains(&marker)).collect();
        assert!(lines.iter().any(|l| l.contains("-l depth")), "{command}");
        for flag in hidden {
            let long = format!("-l {}", &flag[2..]);
            assert!(
                !lines.iter().any(|l| l.contains(&long)),
                "fish {command} offers {flag}"
            );
        }
    }
    let search = "__fish_ripsem_using_subcommand search\"";
    for flag in hidden {
        let long = format!("-l {}", &flag[2..]);
        assert!(
            fish.lines()
                .any(|l| l.contains(search) && l.contains(&long)),
            "fish search lost {flag}"
        );
    }

    let bash = stdout(&ripsem(&dir.path, &["completions", "bash"]));
    for command in ["callers", "callees"] {
        let start = bash
            .find(&format!("ripsem__subcmd__{command})"))
            .unwrap_or_else(|| panic!("no {command} block in the bash script"));
        let block = &bash[start..];
        let opts = block.lines().find(|l| l.contains("opts=\"")).unwrap();
        assert!(opts.contains("--depth"), "{command}: {opts}");
        for flag in hidden {
            assert!(!opts.contains(flag), "bash {command} offers {flag}: {opts}");
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_nul_path_list_that_cannot_be_written_is_an_error() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn login(user: &str) { verify password }\n");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    // Without grammars `symbol` finds no declaration, so it has nothing to write.
    let mut lists = vec![["search", "login", "-l", "-0"]];
    if cfg!(feature = "treesitter") {
        lists.push(["symbol", "login", "-l", "-0"]);
    }
    for args in lists {
        let full = std::fs::File::options()
            .write(true)
            .open("/dev/full")
            .unwrap();
        let out = ripsem_command()
            .args(args)
            .current_dir(&dir.path)
            .stdout(full)
            .stderr(std::process::Stdio::piped())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}: {}", stderr(&out));
        assert!(
            stderr(&out).contains("failed printing to stdout"),
            "{args:?}: {}",
            stderr(&out)
        );
    }
}

#[test]
fn find_similar_refuses_a_target_in_the_words_of_the_command() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn login(user: &str) { verify password }\n");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    for target in ["", "  ", "src/auth.rs:abc"] {
        let cli = ripsem(&dir.path, &["similar", target]);
        let call = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "find_similar", "arguments": { "path": target } }
        })
        .to_string();
        let replies = mcp_over_stdio(&dir.path, &[&call]);
        let result = &replies[0]["result"];
        assert_eq!(result["isError"], true, "{target:?}: {result}");
        assert_eq!(
            format!("Error: {}", result["content"][0]["text"].as_str().unwrap()),
            stderr(&cli)
                .lines()
                .find(|line| line.starts_with("Error: "))
                .unwrap(),
            "{target:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn since_sees_the_files_changed_inside_a_submodule_or_a_nested_repository() {
    let commit = |dir: &Path| {
        git(dir, &["add", "-A"]);
        git(
            dir,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "c",
            ],
        );
    };
    let library = TempDir::new();
    git(&library.path, &["init", "-q"]);
    library.write("kept.rs", "fn kept_verify_password() {}\n");
    library.write("edited.rs", "fn edited_verify_password() {}\n");
    commit(&library.path);

    let dir = TempDir::new();
    git(&dir.path, &["init", "-q"]);
    dir.write("top.rs", "fn top_verify_password() {}\n");
    commit(&dir.path);
    let from = library.path.display().to_string();
    git(
        &dir.path,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &from,
            "vendor/lib",
        ],
    );
    commit(&dir.path);
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    commit(&dir.path);

    dir.write(
        "vendor/lib/edited.rs",
        "fn edited_verify_password() { 1; }\n",
    );
    dir.write("vendor/lib/new.rs", "fn new_verify_password() {}\n");
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let changed = |rev: &str| {
        let out = ripsem(
            &dir.path,
            &[
                "search",
                "verify password",
                "--since",
                rev,
                "-l",
                "--sort",
                "path",
            ],
        );
        assert!(out.status.success(), "{}", stderr(&out));
        stdout(&out)
    };
    let edits = "vendor/lib/edited.rs\nvendor/lib/new.rs\n";
    assert_eq!(changed("HEAD"), edits);

    // A commit inside the submodule is still a change from the outer revision,
    // and a revision from before the submodule takes in all of its files.
    commit(&dir.path.join("vendor/lib"));
    assert_eq!(changed("HEAD"), edits);
    commit(&dir.path);
    let all = changed("HEAD~3");
    assert!(all.contains("vendor/lib/kept.rs\n"), "{all}");

    std::fs::create_dir_all(dir.path.join("tools")).unwrap();
    git(&dir.path.join("tools"), &["init", "-q"]);
    dir.write("tools/nested.rs", "fn nested_verify_password() {}\n");
    assert_eq!(changed("HEAD"), "tools/nested.rs\n");
}

#[cfg(unix)]
#[test]
fn a_file_left_out_by_a_link_or_an_ignore_file_is_told_why() {
    let dir = TempDir::new();
    git(&dir.path, &["init", "-q"]);
    dir.write(".gitignore", "generated.rs\n");
    dir.write(".ripsemignore", "private/\n");
    dir.write("src/auth.rs", "fn login() {}\n");
    dir.write("generated.rs", "fn made() {}\n");
    dir.write("private/key.rs", "fn key() {}\n");
    std::os::unix::fs::symlink("src/auth.rs", dir.path.join("link.rs")).unwrap();
    std::os::unix::fs::symlink("src", dir.path.join("linked")).unwrap();
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    for command in ["outline", "similar"] {
        for (path, why) in [
            ("link.rs", "symbolic link"),
            ("linked/auth.rs", "symbolic link"),
            ("generated.rs", "an ignore file"),
            ("private/key.rs", "an ignore file"),
        ] {
            let out = ripsem(&dir.path, &[command, path]);
            assert_eq!(out.status.code(), Some(1), "{command} {path}");
            let message = stderr(&out);
            assert!(
                message.contains(&format!("{path} is not in the index")) && message.contains(why),
                "{command} {path}: {message}"
            );
            assert!(!message.contains("`ripsem index`"), "{message}");
        }
    }
    let link = stderr(&ripsem(&dir.path, &["outline", "linked/auth.rs"]));
    assert!(link.contains("ask for src/auth.rs"), "{link}");
}

#[cfg(feature = "treesitter")]
#[test]
fn callers_under_a_path_with_no_call_says_where_it_looked() {
    let dir = TempDir::new();
    dir.write("src/store.rs", "pub fn save() {}\n");
    dir.write("lib/job.rs", "fn job() {\n    save();\n}\n");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    for args in [
        &["callers", "save", "src"][..],
        &["callers", "save", "--in", "src"],
        &["callers", "save", "src", "--depth", "2"],
    ] {
        assert_eq!(
            stdout(&ripsem(&dir.path, args)),
            "no calls of save found under 'src', but it is called 1 time elsewhere; `ripsem callers save` lists them\n",
            "{args:?}"
        );
    }
    // The command it suggests is one a shell reads as a single name, so the
    // kind the name was asked with is left off it.
    let out = ripsem(&dir.path, &["callers", "fn save", "src"]);
    assert!(
        stdout(&out).ends_with("; `ripsem callers save` lists them\n"),
        "{}",
        stdout(&out)
    );
    let asked = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"find_callers","arguments":{"name":"save","path":"src"}}}"#;
    let replies = mcp_once_indexed(&dir.path, &[asked]);
    assert_eq!(
        tool_text(&replies[0]),
        "No calls of save found under 'src', but it is called 1 time elsewhere; ask without a path to list them."
    );
}

#[cfg(feature = "treesitter")]
#[test]
fn callers_held_by_a_language_too_does_not_count_the_calls_under_the_path_as_elsewhere() {
    let dir = TempDir::new();
    dir.write("src/store.py", "def load():\n    pass\n");
    dir.write("src/job.rs", "fn job() {\n    save();\n}\n");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let out = ripsem(&dir.path, &["callers", "save", "src", "--lang", "python"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!stdout(&out).contains("elsewhere"), "{}", stdout(&out));
}

#[cfg(unix)]
#[test]
fn a_link_that_leads_nowhere_indexed_is_not_offered_as_the_file_to_ask_for() {
    let outside = TempDir::new();
    outside.write("far.rs", "fn far() {}\n");
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn login() {}\n");
    std::os::unix::fs::symlink(outside.path.join("far.rs"), dir.path.join("out.rs")).unwrap();
    std::os::unix::fs::symlink("gone.rs", dir.path.join("broken.rs")).unwrap();
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    // `similar` takes a name that is no file for a declaration, so only
    // `outline` is asked about the link to nothing.
    for (command, path, why) in [
        ("outline", "out.rs", "outside the project"),
        ("similar", "out.rs", "outside the project"),
        ("outline", "broken.rs", "not there"),
    ] {
        let message = stderr(&ripsem(&dir.path, &[command, path]));
        assert!(!message.contains("ask for"), "{command} {path}: {message}");
        assert!(message.contains(why), "{command} {path}: {message}");
    }
}

/// On Windows and macOS the other spelling opens the file, which the walk that
/// looks for the reason does not reach by that name.
#[test]
fn a_path_typed_in_another_case_is_not_blamed_on_an_ignore_file() {
    let dir = TempDir::new();
    dir.write("src/auth.rs", "fn login() {}\n");
    dir.write("src/secret.rs", "fn key() {}\n");
    ripsem(&dir.path, &["init"]);
    ripsem(&dir.path, &["model", "backend", "hash"]);
    let config = dir.path.join(".ripsem/config.toml");
    let existing = std::fs::read_to_string(&config).unwrap();
    assert!(existing.contains("exclude = []"), "{existing}");
    std::fs::write(
        &config,
        existing.replace("exclude = []", "exclude = [\"secret.rs\"]"),
    )
    .unwrap();
    assert!(ripsem(&dir.path, &["index"]).status.success());

    for path in ["src/Secret.rs", "SRC/secret.rs"] {
        let out = ripsem(&dir.path, &["similar", path]);
        assert!(!out.status.success(), "{path}");
        let message = stderr(&out);
        assert!(!message.contains("an ignore file"), "{path}: {message}");
    }
}

#[test]
fn piped_output_keeps_a_long_line_of_code_as_it_is_written() {
    let dir = TempDir::new();
    let line = format!(
        "let report_sql = \"SELECT  id,  name FROM reports WHERE {}\";",
        "owner = 1  AND  ".repeat(8)
    );
    dir.write(
        "src/report.rs",
        &format!("fn report() {{\n    {line}\n}}\n"),
    );
    assert!(
        ripsem(&dir.path, &["model", "backend", "hash"])
            .status
            .success()
    );
    assert!(ripsem(&dir.path, &["index"]).status.success());
    let out = ripsem(&dir.path, &["search", "report sql"]);
    assert!(stdout(&out).contains(&line), "{}", stdout(&out));
}

#[test]
fn model_set_puts_right_a_config_that_names_an_unknown_model() {
    let dir = TempDir::new();
    let config = "# ours\nmodel = \"gone\"\nchunk_lines = 30\n";
    dir.write(".ripsem/config.toml", config);
    let known = "bge-small-en-v1.5";

    let status = ripsem(&dir.path, &["status"]);
    assert_eq!(status.status.code(), Some(1));
    assert!(
        stderr(&status).contains("`ripsem model set`"),
        "{}",
        stderr(&status)
    );

    let set = ripsem(&dir.path, &["model", "set", known]);
    assert!(set.status.success(), "{}", stderr(&set));
    let text = std::fs::read_to_string(dir.path.join(".ripsem/config.toml")).unwrap();
    assert_eq!(text, config.replace("gone", known));
    assert!(ripsem(&dir.path, &["status"]).status.success());

    dir.write(".ripsem/config.toml", "model = \"gone\"\nchunk_lines = 0\n");
    let refused = ripsem(&dir.path, &["model", "set", known]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        stderr(&refused).contains("chunk_lines must be 1 or more"),
        "{}",
        stderr(&refused)
    );
}

#[test]
fn since_gives_the_reason_git_has_for_refusing_a_repository() {
    let dir = TempDir::new();
    dir.write("src/a.rs", "fn verify() {}\n");
    let git = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&dir.path)
        .status();
    if !git.is_ok_and(|status| status.success()) {
        return;
    }
    let out = ripsem_command()
        .args(["search", "verify", "--since", "HEAD"])
        .env("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1")
        // A machine whose git trusts every directory would not refuse this one.
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.path.join("no-git-config"))
        .current_dir(&dir.path)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let said = stderr(&out);
    assert!(said.contains("dubious ownership"), "{said}");
    assert!(said.contains("safe.directory"), "{said}");
    assert!(!said.contains("not in a git repository"), "{said}");

    std::fs::remove_dir_all(dir.path.join(".git")).unwrap();
    dir.write(".git", "gitdir: gone\n");
    let broken = ripsem(&dir.path, &["search", "verify", "--since", "HEAD"]);
    assert!(
        stderr(&broken).contains("git refuses the repository at "),
        "{}",
        stderr(&broken)
    );
}

#[cfg(unix)]
#[test]
fn install_names_the_directory_it_cannot_create() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new();
    assert!(ripsem(&dir.path, &["init"]).status.success());
    let mode = |mode| {
        std::fs::set_permissions(&dir.path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o555);
    if std::fs::create_dir(dir.path.join("probe")).is_ok() {
        mode(0o755);
        return;
    }
    let out = ripsem(&dir.path, &["install", "cursor"]);
    mode(0o755);
    assert_eq!(out.status.code(), Some(1));
    let said = stderr(&out);
    assert!(said.contains("creating "), "{said}");
    assert!(said.contains(".cursor"), "{said}");
}

#[cfg(feature = "treesitter")]
#[test]
fn a_file_or_a_language_without_a_grammar_is_said_to_have_none() {
    let dir = TempDir::new();
    dir.write("a.lua", "function helper()\n  return 1\nend\n");
    dir.write("empty.rs", "// nothing declared\n");
    dir.write("run", "#!/bin/bash\necho started\n");
    assert!(
        ripsem(&dir.path, &["model", "backend", "hash"])
            .status
            .success()
    );
    assert!(ripsem(&dir.path, &["index"]).status.success());
    let said = |args: &[&str]| {
        let out = ripsem(&dir.path, args);
        assert!(out.status.success(), "{}", stderr(&out));
        format!("{}{}", stdout(&out), stderr(&out))
    };

    let lua = said(&["outline", "a.lua"]);
    assert!(lua.contains("only its text"), "{lua}");
    for path in ["empty.rs", "run"] {
        let none = said(&["outline", path]);
        assert_eq!(none.trim_end(), format!("no declarations in {path}"));
    }
    for command in ["symbol", "callers", "callees"] {
        let none = said(&[command, "helper", "--lang", "lua"]);
        assert!(none.contains("in lua files, only their text"), "{none}");
        assert!(!none.contains("check the spelling"), "{none}");
        let read = said(&[command, "helper", "--lang", "rust"]);
        assert!(!read.contains("only their text"), "{read}");
    }
}

/// `symbol --code` prints the lines of each declaration under it, and the MCP
/// `symbol` tool does with `code`, so its definition is read in one call.
#[cfg(feature = "treesitter")]
#[test]
fn symbol_shows_the_code_of_a_declaration_when_asked() {
    let dir = TempDir::new();
    dir.write(
        "src/auth.rs",
        "struct Session;\n\nimpl Session {\n    fn refresh(&mut self) {\n        renew();\n    }\n}\n\nfn other() {}\n",
    );
    let body: String = (0..2000).map(|i| format!("    step({i});\n")).collect();
    dir.write("src/long.rs", &format!("fn long() {{\n{body}}}\n"));
    assert!(ripsem(&dir.path, &["init"]).status.success());
    ripsem(&dir.path, &["model", "backend", "hash"]);
    assert!(ripsem(&dir.path, &["index"]).status.success());

    let shown = ripsem(&dir.path, &["symbol", "refresh", "--code"]);
    assert!(shown.status.success(), "{}", stderr(&shown));
    assert_eq!(
        stdout(&shown),
        "src/auth.rs:4-6  fn Session::refresh\n        fn refresh(&mut self) {\n            renew();\n        }\n\n"
    );
    let plain = ripsem(&dir.path, &["symbol", "refresh"]);
    assert_eq!(stdout(&plain), "src/auth.rs:4-6  fn Session::refresh\n");
    let json = ripsem(&dir.path, &["symbol", "refresh", "--code", "--json"]);
    let rows: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(
        rows[0]["code"],
        "    fn refresh(&mut self) {\n        renew();\n    }"
    );
    for other in ["-q", "-l", "--vimgrep"] {
        let refused = ripsem(&dir.path, &["symbol", "refresh", "--code", other]);
        assert_eq!(refused.status.code(), Some(2), "{other}");
    }
    let whole = ripsem(&dir.path, &["symbol", "long", "--code"]);
    assert!(stdout(&whole).contains("step(1999);"));

    let call = |id: u32, arguments: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"symbol","arguments":{arguments}}}}}"#
        )
    };
    let messages = [
        call(1, r#"{"name":"refresh","code":true}"#),
        call(2, r#"{"name":"long","code":true}"#),
        call(3, r#"{"name":"refresh"}"#),
        call(4, r#"{"name":"refresh","code":"yes"}"#),
    ];
    let messages: Vec<&str> = messages.iter().map(String::as_str).collect();
    let responses = mcp_once_indexed(&dir.path, &messages);
    let text = |i: usize| {
        responses[i]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
    };
    assert!(text(0).contains("renew();"), "{}", text(0));
    assert_eq!(
        responses[0]["result"]["structuredContent"]["declarations"][0]["code"],
        "    fn refresh(&mut self) {\n        renew();\n    }"
    );
    // A long declaration does not fill the context of the agent that asked,
    // and says where the rest of it is.
    assert!(text(1).len() < 30_000, "{}", text(1).len());
    assert!(text(1).contains("step(0);"));
    assert!(!text(1).contains("step(1999);"));
    assert!(text(1).contains("read src/long.rs:"), "{}", text(1));
    assert!(!text(2).contains("renew();"));
    assert_eq!(responses[3]["result"]["isError"], true);
}
