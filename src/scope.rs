use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::{Result, anyhow, bail};
use ignore::overrides::{Override, OverrideBuilder};
use regex::{Regex, RegexBuilder};

use crate::index::path_in_scope;
use crate::walk::glob_text;

/// What a search is limited to: a path prefix, the languages of the files and
/// globs on the path, all of which a hit's file must satisfy. Built once per
/// query, so a hit is kept or dropped before the ranking is cut to its depth.
#[derive(Debug)]
pub struct Scope {
    /// A file must lie under any one of these; none limits nothing.
    prefixes: Vec<String>,
    /// Lowercase extensions, with the languages as given for messages.
    langs: Option<(Vec<String>, Vec<String>)>,
    /// The same for the languages a `!` puts out: a file of one is left out.
    not_langs: Option<(Vec<String>, Vec<String>)>,
    globs: Option<Globs>,
    /// The revision the files were changed since, and those files.
    changed: Option<(String, HashSet<String>)>,
}

/// A glob without `!` includes, one with it excludes. A path counts when it
/// or a directory above it matches, as `vendor/` takes in everything inside.
/// Exclusion wins over inclusion.
#[derive(Debug)]
struct Globs {
    include: Option<Override>,
    exclude: Option<Override>,
    given: Vec<String>,
}

/// The most globs a search takes. Each one is compiled before the index is
/// read, so an agent sending thousands would hold the server for as long as
/// that takes.
const MAX_GLOBS: usize = 256;

impl Globs {
    fn new(raw: &[String]) -> Result<Option<Globs>> {
        if raw.is_empty() {
            return Ok(None);
        }
        anyhow::ensure!(
            raw.len() <= MAX_GLOBS,
            "a search takes at most {MAX_GLOBS} globs, not {}",
            raw.len()
        );
        // Both sets take their patterns as inclusions; which set a pattern is
        // in says what a match means.
        let mut include = (OverrideBuilder::new(""), false);
        let mut exclude = (OverrideBuilder::new(""), false);
        for glob in raw {
            let glob = glob.trim();
            let (set, pattern) = match glob.strip_prefix('!') {
                Some(rest) => (&mut exclude, rest),
                None => (&mut include, glob),
            };
            if pattern.is_empty() {
                bail!("'{glob}' is not a glob");
            }
            set.0
                .add(&glob_text(pattern, cfg!(windows)))
                .map_err(|e| match e {
                    ignore::Error::Glob { err, .. } => anyhow!("invalid glob '{glob}': {err}"),
                    other => anyhow!("invalid glob '{glob}': {other}"),
                })?;
            set.1 = true;
        }
        let build = |(builder, used): (OverrideBuilder, bool)| match used {
            true => builder.build().map(Some).map_err(anyhow::Error::from),
            false => Ok(None),
        };
        Ok(Some(Globs {
            include: build(include)?,
            exclude: build(exclude)?,
            given: raw.iter().map(|g| g.trim().to_string()).collect(),
        }))
    }

    fn admits(&self, path: &str) -> bool {
        self.include.as_ref().is_none_or(|set| reaches(set, path))
            && !self.exclude.as_ref().is_some_and(|set| reaches(set, path))
    }
}

fn reaches(set: &Override, path: &str) -> bool {
    set.matched(path, false).is_whitelist()
        || Path::new(path)
            .ancestors()
            .skip(1)
            .filter(|dir| !dir.as_os_str().is_empty())
            .any(|dir| set.matched(dir, true).is_whitelist())
}

/// The most a pattern may compile to. The engine matches in time linear in
/// the text whatever the pattern, so this is what bounds a pattern from an
/// agent: one that would need more is refused rather than built.
const PATTERN_BYTES: usize = 1 << 20;

/// A regular expression a hit's chunk must match, for `--regex` and the MCP
/// `regex` argument. A flag such as `(?i)` goes in the pattern. The error is
/// one line, so a command line or a tool result shows it as it is.
pub fn text_pattern(raw: &str) -> Result<Regex> {
    RegexBuilder::new(raw)
        .size_limit(PATTERN_BYTES)
        .dfa_size_limit(PATTERN_BYTES)
        .build()
        .map_err(|e| {
            let why = match &e {
                regex::Error::Syntax(message) => message
                    .lines()
                    .rev()
                    .find_map(|line| line.strip_prefix("error: "))
                    .unwrap_or(message)
                    .to_string(),
                regex::Error::CompiledTooBig(_) => "the pattern is too large".to_string(),
                other => other.to_string(),
            };
            anyhow!("invalid regex '{raw}': {}", why.replace('\n', " "))
        })
}

/// Whether each path of `paths` is admitted, in their order, with `admits`
/// asked once per distinct path. Matching a glob tries the path and every
/// directory above it, which costs far more than looking a path up, and the
/// index holds a path per chunk rather than one per file. The answers are kept
/// by path and not by the path before, since nothing says that the chunks of
/// one file lie together.
pub fn admits_each<'a>(
    paths: impl Iterator<Item = &'a str>,
    admits: impl Fn(&str) -> bool,
) -> Vec<bool> {
    let mut seen: HashMap<&str, bool> = HashMap::new();
    paths
        .map(|path| *seen.entry(path).or_insert_with(|| admits(path)))
        .collect()
}

impl Scope {
    /// `None` when nothing limits the search. A `lang` may hold several values
    /// separated by commas, and one with a leading `!` leaves its language out.
    pub fn new(prefix: Option<&str>, langs: &[String], globs: &[String]) -> Result<Option<Scope>> {
        let prefixes: Vec<String> = prefix.map(str::to_string).into_iter().collect();
        Scope::within(&prefixes, langs, globs)
    }

    /// As [`Scope::new`], with a file allowed under any of several prefixes.
    pub fn within(
        prefixes: &[String],
        langs: &[String],
        globs: &[String],
    ) -> Result<Option<Scope>> {
        let mut given = Vec::new();
        let mut exts = Vec::new();
        let mut not_given = Vec::new();
        let mut not_exts = Vec::new();
        for raw in langs {
            for piece in raw.split(',') {
                let (negated, name) = match piece.trim().strip_prefix('!') {
                    Some(rest) => (true, rest),
                    None => (false, piece),
                };
                let found = crate::lang::extensions(name);
                if found.is_empty() {
                    bail!(
                        "'{}' names no language; give a name such as rust or an extension such as toml",
                        piece.trim()
                    );
                }
                match negated {
                    true => {
                        not_given.push(piece.trim().to_string());
                        not_exts.extend(found);
                    }
                    false => {
                        given.push(piece.trim().to_string());
                        exts.extend(found);
                    }
                }
            }
        }
        let langs = (!exts.is_empty()).then_some((exts, given));
        let not_langs = (!not_exts.is_empty()).then_some((not_exts, not_given));
        let globs = Globs::new(globs)?;
        if prefixes.is_empty() && langs.is_none() && not_langs.is_none() && globs.is_none() {
            return Ok(None);
        }
        Ok(Some(Scope {
            prefixes: prefixes.to_vec(),
            langs,
            not_langs,
            globs,
            changed: None,
        }))
    }

    /// `scope`, further limited to `paths`, the files changed since `rev`.
    pub fn changed_since(scope: Option<Scope>, rev: &str, paths: HashSet<String>) -> Scope {
        let changed = Some((rev.to_string(), paths));
        match scope {
            Some(scope) => Scope { changed, ..scope },
            None => Scope {
                prefixes: Vec::new(),
                langs: None,
                not_langs: None,
                globs: None,
                changed,
            },
        }
    }

    /// `scope`, further limited to the files of the repository at `root` that
    /// differ from `rev`, as `--since` and the MCP `since` argument read it.
    pub fn since_rev(scope: Option<Scope>, root: &Path, rev: &str) -> Result<Option<Scope>> {
        let changed = crate::git::changed_since(root, rev)?;
        Ok(Some(Scope::changed_since(scope, rev, changed)))
    }

    pub fn under(prefix: &str) -> Scope {
        Scope {
            prefixes: vec![prefix.to_string()],
            langs: None,
            not_langs: None,
            globs: None,
            changed: None,
        }
    }

    pub fn admits(&self, path: &str) -> bool {
        if !self.prefixes.is_empty() && !self.prefixes.iter().any(|p| path_in_scope(path, p)) {
            return false;
        }
        if let Some((exts, _)) = &self.langs
            && !crate::lang::admits(Path::new(path), exts, true)
        {
            return false;
        }
        if let Some((exts, _)) = &self.not_langs
            && crate::lang::admits(Path::new(path), exts, false)
        {
            return false;
        }
        if let Some((_, paths)) = &self.changed
            && !paths.contains(path)
        {
            return false;
        }
        self.globs.as_ref().is_none_or(|globs| globs.admits(path))
    }

    /// Why a lookup of a declaration or a call finds none when each language
    /// asked for is one ripsem has no grammar for, as the spelling of the name
    /// is not at fault then.
    pub fn without_grammar(&self) -> Option<String> {
        let (exts, given) = self.langs.as_ref()?;
        let read = |ext: &String| crate::lang::has_grammar(Path::new(&format!("x.{ext}")), "");
        (!exts.iter().any(read)).then(|| {
            format!(
                "ripsem reads no declarations or calls in {} files, only their text",
                given.join(" or ")
            )
        })
    }

    /// The directories a file must lie under one of.
    pub fn prefixes(&self) -> &[String] {
        &self.prefixes
    }

    /// The report for a scope no indexed file satisfies.
    pub fn nothing_matches(&self) -> String {
        self.nothing_matches_under(&self.prefixes)
    }

    /// [`Self::nothing_matches`] for a scope whose directories are held apart
    /// from it, as `callers` does with its paths.
    pub fn nothing_matches_under(&self, prefixes: &[String]) -> String {
        match (
            prefixes,
            &self.langs,
            &self.not_langs,
            &self.globs,
            &self.changed,
        ) {
            (prefixes, None, None, None, None) if !prefixes.is_empty() => nothing_under(prefixes),
            _ => {
                let mut parts = Vec::new();
                if !prefixes.is_empty() {
                    parts.push(format!("path {}", quoted(prefixes)));
                }
                if let Some((_, langs)) = &self.langs {
                    parts.push(format!("lang {}", langs.join(",")));
                }
                if let Some((_, langs)) = &self.not_langs {
                    parts.push(format!("lang {}", langs.join(",")));
                }
                if let Some(globs) = &self.globs {
                    parts.push(format!("glob {}", globs.given.join(",")));
                }
                if let Some((rev, _)) = &self.changed {
                    parts.push(format!("changed since {rev}"));
                }
                format!("no indexed file matches {}", parts.join(" and "))
            }
        }
    }
}

/// The report for directories that hold no indexed file.
pub(crate) fn nothing_under(prefixes: &[String]) -> String {
    format!("nothing is indexed under {}", quoted(prefixes))
}

/// Paths as a message names them: `'src'`, or `'src' or 'lib'`.
pub(crate) fn quoted(paths: &[String]) -> String {
    let quoted: Vec<String> = paths.iter().map(|p| format!("'{p}'")).collect();
    quoted.join(" or ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    fn scope(prefix: Option<&str>, langs: &[&str], globs: &[&str]) -> Scope {
        Scope::new(prefix, &strings(langs), &strings(globs))
            .unwrap()
            .unwrap()
    }

    #[test]
    fn a_language_takes_files_named_for_it_and_a_header_that_may_be_cpp() {
        let ruby = scope(None, &["ruby"], &[]);
        assert!(ruby.admits("Rakefile") && ruby.admits("a/Gemfile") && ruby.admits("x.rb"));
        assert!(!ruby.admits("Makefile"));
        let cpp = scope(None, &["cpp"], &[]);
        assert!(cpp.admits("a/w.h") && cpp.admits("w.hpp"));
        let c = scope(None, &["c"], &[]);
        assert!(c.admits("w.h") && !c.admits("w.hpp"));
        let not_cpp = scope(None, &["!cpp"], &[]);
        assert!(not_cpp.admits("w.h") && !not_cpp.admits("w.hpp"));
        let not_ruby = scope(None, &["!ruby"], &[]);
        assert!(!not_ruby.admits("Rakefile") && not_ruby.admits("a.py"));
    }

    #[test]
    fn a_file_may_lie_under_any_of_several_prefixes() {
        let two = Scope::within(&strings(&["src", "docs/api"]), &[], &[])
            .unwrap()
            .unwrap();
        assert!(two.admits("src/a.rs"));
        assert!(two.admits("docs/api/x.md"));
        assert!(!two.admits("docs/other.md"));
        assert!(!two.admits("srcs/a.rs"));
        assert_eq!(
            two.nothing_matches(),
            "nothing is indexed under 'src' or 'docs/api'"
        );
        assert!(Scope::within(&[], &[], &[]).unwrap().is_none());
    }

    #[test]
    fn no_limit_is_no_scope() {
        assert!(Scope::new(None, &[], &[]).unwrap().is_none());
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_scope_of_languages_without_a_grammar_says_so() {
        let why = |langs: &[&str]| scope(None, langs, &[]).without_grammar();
        let said = why(&["vue,.lua"]).unwrap();
        assert!(said.contains("in vue or .lua files"), "{said}");
        assert_eq!(why(&["vue", "rust"]), None);
        assert_eq!(why(&["!vue"]), None);
        assert_eq!(scope(None, &[], &["*.vue"]).without_grammar(), None);
    }

    #[test]
    fn a_language_keeps_only_its_files() {
        let rust = scope(None, &["rust"], &[]);
        assert!(rust.admits("src/a.rs"));
        assert!(rust.admits("SRC/A.RS"));
        assert!(!rust.admits("src/a.py"));
        assert!(!rust.admits("Makefile"));
    }

    #[test]
    fn languages_are_alternatives_and_may_be_comma_separated() {
        let both = scope(None, &["rs,py", "toml"], &[]);
        for path in ["a.rs", "b.pyi", "Cargo.toml"] {
            assert!(both.admits(path), "{path}");
        }
        assert!(!both.admits("a.go"));
    }

    #[test]
    fn a_negated_language_leaves_its_files_out() {
        let not_js = scope(None, &["!js"], &[]);
        assert!(!not_js.admits("web/app.js"));
        assert!(!not_js.admits("web/APP.JS"));
        assert!(!not_js.admits("web/app.mjs"));
        assert!(not_js.admits("src/a.rs"));
        assert!(not_js.admits("Makefile"));

        let rust_not_test = scope(None, &["rust,!rs"], &[]);
        assert!(!rust_not_test.admits("src/a.rs"));
        assert!(!rust_not_test.admits("src/b.py"));

        let rust_only = scope(Some("src"), &["rust", "!toml"], &[]);
        assert!(rust_only.admits("src/a.rs"));
        assert!(!rust_only.admits("src/a.toml"));
    }

    #[test]
    fn the_report_names_a_negated_language() {
        assert_eq!(
            scope(None, &["!js"], &[]).nothing_matches(),
            "no indexed file matches lang !js"
        );
    }

    #[test]
    fn prefix_and_language_must_both_hold() {
        let both = scope(Some("src"), &["rust"], &[]);
        assert!(both.admits("src/a.rs"));
        assert!(!both.admits("src/a.md"));
        assert!(!both.admits("tests/a.rs"));
    }

    #[test]
    fn a_glob_matches_as_in_a_gitignore() {
        let rs = scope(None, &[], &["*.rs"]);
        assert!(rs.admits("a.rs"));
        assert!(rs.admits("src/deep/a.rs"));
        assert!(!rs.admits("src/a.md"));

        let rooted = scope(None, &[], &["src/*.rs"]);
        assert!(rooted.admits("src/a.rs"));
        assert!(!rooted.admits("src/deep/a.rs"));
        assert!(!rooted.admits("tests/a.rs"));

        let any = scope(None, &[], &["src/**/*.rs"]);
        assert!(any.admits("src/deep/er/a.rs"));
        let braces = scope(None, &[], &["*.{rs,py}"]);
        assert!(braces.admits("a.py") && !braces.admits("a.go"));
    }

    #[test]
    fn globs_are_alternatives_and_a_negation_excludes() {
        let some = scope(None, &[], &["*.rs", "*.py"]);
        assert!(some.admits("a.rs") && some.admits("a.py") && !some.admits("a.go"));

        let not_tests = scope(None, &[], &["*.rs", "!*_test.rs"]);
        assert!(not_tests.admits("a.rs"));
        assert!(!not_tests.admits("a_test.rs"));

        let only_not = scope(None, &[], &["!*.md"]);
        assert!(only_not.admits("a.rs"));
        assert!(!only_not.admits("docs/a.md"));
    }

    #[test]
    fn a_directory_glob_takes_in_what_is_inside() {
        let skip = scope(None, &[], &["!vendor/"]);
        assert!(!skip.admits("vendor/a.rs"));
        assert!(!skip.admits("src/vendor/deep/a.rs"));
        assert!(skip.admits("src/a.rs"));

        let only = scope(None, &[], &["src/", "!src/gen.rs"]);
        assert!(only.admits("src/deep/a.rs"));
        assert!(!only.admits("src/gen.rs"));
        assert!(!only.admits("docs/a.rs"));
    }

    #[test]
    fn a_directory_glob_does_not_take_in_a_file_of_the_same_name() {
        let vendor = scope(None, &[], &["vendor/"]);
        assert!(vendor.admits("vendor/a.rs"));
        assert!(!vendor.admits("vendor"));
        assert!(!vendor.admits("src/vendor"));
    }

    #[cfg(windows)]
    #[test]
    fn a_glob_written_with_backslashes_matches_as_with_slashes() {
        let skip = scope(None, &[], &[r"!vendor\"]);
        assert!(!skip.admits("vendor/a.rs"));
        assert!(skip.admits("src/a.rs"));

        let inside = scope(None, &[], &[r"src\*.rs"]);
        assert!(inside.admits("src/a.rs"));
        assert!(!inside.admits("tests/a.rs"));
    }

    #[test]
    fn prefix_language_and_glob_must_all_hold() {
        let all = scope(Some("src"), &["rust"], &["!*_test.rs"]);
        assert!(all.admits("src/a.rs"));
        assert!(!all.admits("src/a_test.rs"));
        assert!(!all.admits("src/a.py"));
        assert!(!all.admits("lib/a.rs"));
    }

    #[test]
    fn a_value_naming_no_language_is_an_error() {
        for (bad, entry) in [("", ""), ("  ", ""), (".", "."), (",", ""), ("rust,", "")] {
            let err = Scope::new(None, &[bad.to_string()], &[]).unwrap_err();
            assert!(
                err.to_string()
                    .starts_with(&format!("'{entry}' names no language")),
                "{err}"
            );
        }
    }

    #[test]
    fn the_error_names_the_entry_that_names_no_language() {
        let err = Scope::new(None, &["rust,,py".to_string()], &[]).unwrap_err();
        assert!(err.to_string().starts_with("'' names no language"), "{err}");
        let err = Scope::new(None, &["rust, !".to_string()], &[]).unwrap_err();
        assert!(
            err.to_string().starts_with("'!' names no language"),
            "{err}"
        );
    }

    #[test]
    fn a_flood_of_globs_is_refused_before_it_is_compiled() {
        let globs: Vec<String> = (0..20_000).map(|i| format!("dir{i}/**/*.rs")).collect();
        let err = Scope::new(None, &[], &globs).unwrap_err();
        assert_eq!(
            err.to_string(),
            "a search takes at most 256 globs, not 20000"
        );
        assert!(Scope::new(None, &[], &globs[..256]).unwrap().is_some());
    }

    #[test]
    fn a_bad_glob_is_an_error_naming_it() {
        for bad in ["", "!", "src/[a", "{a,b"] {
            let err = Scope::new(None, &[], &[bad.to_string()]).unwrap_err();
            assert!(err.to_string().contains(&format!("'{bad}'")), "{err}");
        }
        let err = Scope::new(None, &[], &["src/[a".to_string()]).unwrap_err();
        assert_eq!(err.to_string().matches("src/[a").count(), 1, "{err}");
    }

    #[test]
    fn the_report_names_what_was_asked() {
        assert_eq!(
            Scope::under("src").nothing_matches(),
            "nothing is indexed under 'src'"
        );
        assert_eq!(
            scope(Some("src"), &["go"], &[]).nothing_matches(),
            "no indexed file matches path 'src' and lang go"
        );
        assert_eq!(
            scope(None, &["go"], &["!a/**"]).nothing_matches(),
            "no indexed file matches lang go and glob !a/**"
        );
    }

    #[test]
    fn a_pattern_matches_text_and_takes_inline_flags() {
        let plain = text_pattern("Argon2").unwrap();
        assert!(plain.is_match("hash with Argon2id"));
        assert!(!plain.is_match("hash with argon2id"));
        assert!(text_pattern("(?i)argon2").unwrap().is_match("Argon2"));
        assert!(text_pattern(r"fn\s+\w+\(").unwrap().is_match("fn  main()"));
    }

    #[test]
    fn a_pattern_that_does_not_parse_is_a_one_line_error() {
        for raw in ["foo(", "[a-", r"\p{Nope}", "*x", "(?<n>a)(?<n>b)"] {
            let message = text_pattern(raw).unwrap_err().to_string();
            assert!(!message.contains('\n'), "{raw}: {message}");
            assert!(
                message.starts_with(&format!("invalid regex '{raw}': ")),
                "{message}"
            );
        }
    }

    #[test]
    fn a_pattern_that_compiles_to_too_much_is_refused() {
        let message = text_pattern("((a{100}){100}){100}")
            .unwrap_err()
            .to_string();
        assert!(message.contains("too large"), "{message}");
        assert!(!message.contains('\n'), "{message}");
    }

    /// The index holds a path per chunk, and a file is cut into many; the
    /// chunks of one file usually lie together, but the answers are kept by
    /// path, so a file whose chunks are spread out is still tested once.
    #[test]
    fn a_scope_is_asked_once_per_file_however_the_paths_are_ordered() {
        let asked = std::cell::RefCell::new(Vec::new());
        let paths = ["a.rs", "b.rs", "a.rs", "c.md", "b.rs", "a.rs"];
        let answers = admits_each(paths.into_iter(), |path| {
            asked.borrow_mut().push(path.to_string());
            path.ends_with(".rs")
        });
        assert_eq!(answers, [true, true, true, false, true, true]);
        assert_eq!(asked.into_inner(), ["a.rs", "b.rs", "c.md"]);
    }

    /// The engine runs in time linear in the text, so a pattern that makes a
    /// backtracking engine hang is no cost here.
    #[test]
    fn a_pattern_that_backtracks_in_other_engines_is_quick_here() {
        let pattern = text_pattern("(x+x+)+y").unwrap();
        let text = "x".repeat(200_000);
        let start = std::time::Instant::now();
        assert!(!pattern.is_match(&text));
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }
}
