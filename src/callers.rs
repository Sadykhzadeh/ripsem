//! The call sites of one name across the files the index holds: the matching
//! rule of `ripsem callers` and the MCP `find_callers` tool, and the parallel
//! read of the files behind them.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Result, bail};
use rayon::prelude::*;

use crate::calls::{self, CallSite};
use crate::walk;

/// The name a caller asks about, with the qualifier it was written with:
/// `load` matches every call to a `load`, `Index::load` only those whose
/// receiver or path ends in `Index`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    /// The name as it was asked for, for messages.
    pub raw: String,
    pub callee: String,
    pub qualifier: Vec<String>,
}

/// The kinds the answers print before a declaration's name.
const KIND_LABELS: &[&str] = &[
    "class",
    "concept",
    "const",
    "enum",
    "event",
    "fn",
    "impl",
    "interface",
    "macro",
    "mod",
    "object",
    "property",
    "record",
    "static",
    "struct",
    "trait",
    "type",
    "union",
    "val",
    "var",
];

impl Query {
    /// Splits `Index::load`, `module.load` or `load` into its segments. Each
    /// segment must be a name, so `Index::` or `::load` is refused. The empty
    /// parentheses of `load()`, as prose names a function, are left out.
    pub fn parse(raw: &str) -> Result<Query> {
        let name = without_parentheses(raw.trim());
        let mut segments: Vec<&str> = without_kind(name)
            .split("::")
            .flat_map(|part| part.split('.'))
            .map(str::trim)
            .collect();
        // A Ruby method may end in `?` or `!`; only the callee can.
        let last = segments.len().saturating_sub(1);
        let well_formed = segments.iter().enumerate().all(|(at, s)| {
            // A C++ operator function, `operator+` or `operator()`, is named by its symbol.
            if at == last
                && s.strip_prefix("operator").is_some_and(|symbol| {
                    !symbol.is_empty() && symbol.chars().all(|c| "+-*/%^&|~!=<>[](),".contains(c))
                })
            {
                return true;
            }
            let s = match at == last {
                true => s.strip_suffix(['?', '!']).unwrap_or(s),
                false => s,
            };
            let s = without_raw_prefix(s);
            !s.is_empty()
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.chars().all(|c| {
                    c.is_alphanumeric()
                        || matches!(c, '_' | '-' | '$')
                        // A PHP namespace, `App\Models`, is the first part of a name.
                        || (c == '\\' && at != last)
                })
        });
        if !well_formed {
            bail!("'{raw}' is not a function name; give a name such as load or Index::load");
        }
        let callee = segments.pop().unwrap_or_default().to_string();
        let qualifier = segments.into_iter().map(str::to_string).collect();
        Ok(Query {
            raw: name.to_string(),
            callee,
            qualifier,
        })
    }

    /// Whether a call site is one the query names. The site's qualifier must
    /// end with the query's, so `crate::index::Index::load` answers
    /// `Index::load`. A query without a qualifier takes every call of the name.
    /// Rust's `r#type` and `type` are one name, on either side.
    pub fn matches(&self, site: &CallSite) -> bool {
        if without_raw_prefix(&site.callee) != without_raw_prefix(&self.callee) {
            return false;
        }
        // A script named by its file name answers a query that names the file,
        // not the bare extension: `callers sh` is for commands called `sh`.
        if site.file_name && self.qualifier.is_empty() {
            return false;
        }
        let (have, want) = (&site.qualifier, &self.qualifier);
        have.len() >= want.len()
            && have[have.len() - want.len()..]
                .iter()
                .zip(want)
                .all(|(have, want)| without_raw_prefix(have) == without_raw_prefix(want))
    }
}

/// `Session::refresh` for `fn Session::refresh`, as the answers print a
/// declaration: a call has no kind, so the name after it is the one matched.
pub(crate) fn without_kind(name: &str) -> &str {
    match name.split_once(' ') {
        Some((kind, rest)) if KIND_LABELS.contains(&kind) => rest.trim_start(),
        _ => name,
    }
}

/// The name of a Rust raw identifier: `type` for `r#type`.
pub(crate) fn without_raw_prefix(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

/// `load` for `load()`. The parentheses of `operator()` are its name.
fn without_parentheses(name: &str) -> &str {
    match name.strip_suffix("()") {
        Some(rest) if rest.rsplit([':', '.']).next() != Some("operator") => rest.trim_end(),
        _ => name,
    }
}

/// A call site in the files of the index, with the source line it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: String,
    pub site: CallSite,
    /// The line of the call, trimmed.
    pub text: String,
}

fn in_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `name` stands in `text` as a whole word, not inside a longer
/// identifier. A call site is read from an identifier of the tree, so a file
/// where the name only ever sits inside other words has no call of it.
pub(crate) fn has_word(text: &str, name: &str) -> bool {
    let mut from = 0;
    while let Some(at) = text[from..].find(name).map(|at| at + from) {
        let end = at + name.len();
        let before = text[..at].chars().next_back().is_some_and(in_word);
        let after = text[end..].chars().next().is_some_and(in_word);
        if !before && !after {
            return true;
        }
        from = end;
    }
    false
}

/// Every call to the query in `files`, which are repository-relative paths in
/// the order given. A file that does not hold the query's name as a word is
/// not parsed at all, which is most files for most names.
pub fn find(root: &Path, files: &[&str], query: &Query) -> Vec<Found> {
    files
        .par_iter()
        .flat_map_iter(|rel| in_file(root, rel, query))
        .collect()
}

/// How many files are read at once by [`find_upto`]. Large enough that a
/// repository of ordinary size is one or two rounds, small enough that a page
/// of calls near the front of the tree does not read the whole of it.
const READ_AT_ONCE: usize = 64;

/// The calls [`find`] would give, but only as far as `wanted` of them: the
/// files are read in batches in the order given, and no further batch is read
/// once there are more than `wanted` calls in hand. The calls are the same, in
/// the same order, and the count is exact whenever it is not above `wanted`,
/// which is what a page needs to say whether anything follows it. An answer
/// with no call still reads every file, since nothing short of that can tell
/// that there is none.
pub fn find_upto(root: &Path, files: &[&str], query: &Query, wanted: usize) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    for batch in files.chunks(READ_AT_ONCE) {
        out.par_extend(
            batch
                .par_iter()
                .flat_map_iter(|rel| in_file(root, rel, query)),
        );
        if out.len() > wanted {
            break;
        }
    }
    out
}

fn in_file(root: &Path, rel: &str, query: &Query) -> Vec<Found> {
    let Ok(bytes) = std::fs::read(root.join(rel)) else {
        return Vec::new();
    };
    let text = walk::decode_text(&bytes);
    let Some(spec) = crate::lang::detect_text(Path::new(rel), &text) else {
        return Vec::new();
    };
    if !has_word(&text, without_raw_prefix(&query.callee)) {
        return Vec::new();
    }
    let lines: Vec<&str> = text.lines().collect();
    calls::call_sites(&text, &spec)
        .into_iter()
        .filter(|site| query.matches(site))
        .map(|site| {
            let line = lines.get(site.line - 1).map_or("", |l| l.trim());
            Found {
                path: rel.to_string(),
                text: line.to_string(),
                site,
            }
        })
        .collect()
}

/// A call in an upward call tree: who calls the function, then who calls
/// those functions, and so on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Up {
    pub found: Found,
    /// 1 for a call of the name asked about, 2 for a call of the function that
    /// one sits in, and so on.
    pub depth: usize,
    /// The place, `path:line:column`, of the call at the level below whose
    /// enclosing function this call is of; None at depth 1.
    pub from: Option<String>,
}

/// The most calls an upward tree lists.
pub const UP_CAP: usize = 10_000;

/// What is said when a tree was cut at [`UP_CAP`], by the command and the MCP tool alike.
pub const UP_CAP_NOTE: &str =
    "the call tree stops at 10000 calls; ask with fewer levels or a qualified name to see the rest";

/// The most call sites a climb keeps from one level to the next. The files past
/// it are parsed again at each level that needs them, so a large repository
/// costs time and not memory.
const HELD_SITES: usize = 500_000;

/// The languages whose code calls each other's by name, under one name: C and
/// C++, JavaScript and TypeScript, and those of the JVM.
pub(crate) fn family(lang: &'static str) -> &'static str {
    match lang {
        "c" | "cpp" => "c",
        "javascript" | "typescript" | "tsx" | "html" => "javascript",
        "java" | "kotlin" | "scala" => "java",
        other => other,
    }
}

/// The [`family`] a path is in by its name, None for a script with no
/// extension and a file in no language with a grammar.
pub(crate) fn family_of(path: &str) -> Option<&'static str> {
    crate::lang::detect(Path::new(path)).map(|spec| family(spec.name))
}

/// One name a level of a climb asks for.
struct Asked {
    query: Query,
    /// The family of languages the function is written in, whose files alone
    /// can call it; None for the name the climb starts from.
    family: Option<&'static str>,
    /// The place of the call that sits in the function.
    from: Option<String>,
}

/// A file a climb has parsed.
#[derive(Clone)]
struct Parsed {
    family: &'static str,
    sites: Vec<CallSite>,
}

/// A call of one of the names asked for, with the family of its file.
type Answer = (Found, &'static str);

/// What one file answers a level with: the calls, each with the place of the
/// name it calls, and what was parsed when the file was parsed for it.
type Read = (Vec<(usize, Answer)>, Option<Parsed>);

/// The names one level of a climb asks for, so a file is read for all of them
/// at once.
struct Level<'q> {
    asked: &'q [Asked],
    /// The queries of each callee.
    by_callee: HashMap<&'q str, Vec<usize>>,
    /// The callees that are more than one word, as `valid?` and `apt-get` are.
    phrases: Vec<&'q str>,
}

impl<'q> Level<'q> {
    fn new(asked: &'q [Asked]) -> Self {
        let mut by_callee: HashMap<&str, Vec<usize>> = HashMap::new();
        for (at, one) in asked.iter().enumerate() {
            by_callee
                .entry(without_raw_prefix(&one.query.callee))
                .or_default()
                .push(at);
        }
        let phrases = by_callee
            .keys()
            .copied()
            .filter(|name| !name.chars().all(in_word))
            .collect();
        Level {
            asked,
            by_callee,
            phrases,
        }
    }

    /// Whether `text` holds one of the callees as a word, as [`has_word`] tells
    /// for one name: in one pass however many there are.
    fn is_in(&self, text: &str) -> bool {
        self.phrases.iter().any(|name| has_word(text, name))
            || text
                .split(|c| !in_word(c))
                .any(|word| self.by_callee.contains_key(word))
    }

    /// The sites a query names, each with the place of its query.
    fn answers<'s>(&self, file: &'s Parsed) -> Vec<(usize, &'s CallSite)> {
        let mut found = Vec::new();
        for site in &file.sites {
            let asking = self.by_callee.get(without_raw_prefix(&site.callee));
            for &at in asking.into_iter().flatten() {
                let asked = &self.asked[at];
                let spoken = asked.family.is_none_or(|family| family == file.family);
                if spoken && asked.query.matches(site) {
                    found.push((at, site));
                }
            }
        }
        found
    }

    /// The calls of the queries in the file `rel`, and what was parsed when it
    /// was parsed here: `held` is that of an earlier level, and a file that
    /// holds none of the names is not parsed.
    fn read(&self, root: &Path, rel: &str, held: Option<&Parsed>) -> Read {
        if held.is_some_and(|file| self.answers(file).is_empty()) {
            return (Vec::new(), None);
        }
        let Ok(bytes) = std::fs::read(root.join(rel)) else {
            return (Vec::new(), None);
        };
        let text = walk::decode_text(&bytes);
        let parsed = match held {
            Some(_) => None,
            None => match crate::lang::detect_text(Path::new(rel), &text) {
                Some(spec) if self.is_in(&text) => Some(Parsed {
                    family: family(spec.name),
                    sites: calls::call_sites(&text, &spec),
                }),
                _ => return (Vec::new(), None),
            },
        };
        let Some(file) = held.or(parsed.as_ref()) else {
            return (Vec::new(), None);
        };
        let lines: Vec<&str> = text.lines().collect();
        let found = self
            .answers(file)
            .into_iter()
            .map(|(at, site)| {
                let line = lines.get(site.line - 1).map_or("", |l| l.trim());
                let found = Found {
                    path: rel.to_string(),
                    text: line.to_string(),
                    site: site.clone(),
                };
                (at, (found, file.family))
            })
            .collect();
        (found, parsed)
    }
}

/// The files of a climb, with the call sites of those it has parsed.
struct Climb<'a> {
    root: &'a Path,
    files: &'a [&'a str],
    held: Vec<Option<Parsed>>,
    /// The most sites to hold, and how many were offered to be held so far.
    room: usize,
    offered: AtomicUsize,
}

impl<'a> Climb<'a> {
    fn new(root: &'a Path, files: &'a [&'a str], room: usize) -> Self {
        Climb {
            root,
            files,
            held: vec![None; files.len()],
            room,
            offered: AtomicUsize::new(0),
        }
    }

    /// The calls of every name asked for, each name's own in the order of the
    /// files and the source.
    fn find(&mut self, asked: &[Asked]) -> Vec<Vec<Answer>> {
        let level = Level::new(asked);
        let (room, offered) = (self.room, &self.offered);
        let read: Vec<Read> = self
            .files
            .par_iter()
            .zip(&self.held)
            .map(|(rel, held)| {
                let (found, parsed) = level.read(self.root, rel, held.as_ref());
                let kept = parsed.filter(|file| {
                    let sites = file.sites.len();
                    offered.fetch_add(sites, Ordering::Relaxed) + sites <= room
                });
                (found, kept)
            })
            .collect();
        let mut by_query = vec![Vec::new(); asked.len()];
        for (held, (found, parsed)) in self.held.iter_mut().zip(read) {
            for (at, found) in found {
                by_query[at].push(found);
            }
            if parsed.is_some() {
                *held = parsed;
            }
        }
        by_query
    }
}

/// The calls of `query`, then of each function those calls sit in, down to
/// `depth` levels, one pass over the files for each level, each file parsed
/// once. Above the first level a function is asked for by its bare name, as its
/// receiver's type is not known, in the files of its own [`family`] of
/// languages, and each name is asked once, so a cycle ends where it returns.
/// The list stops at [`UP_CAP`] calls, and the flag says it was cut there.
pub fn find_up(root: &Path, files: &[&str], query: &Query, depth: usize) -> (Vec<Up>, bool) {
    let start = without_raw_prefix(&query.callee);
    let mut seen: HashSet<(&'static str, String)> = HashSet::new();
    let mut asked = vec![Asked {
        query: query.clone(),
        family: None,
        from: None,
    }];
    let mut out: Vec<Up> = Vec::new();
    let mut climb = Climb::new(root, files, HELD_SITES);
    for level in 1..=depth {
        let found = climb.find(&asked);
        let mut next: Vec<Asked> = Vec::new();
        for (one, calls) in asked.iter().zip(found) {
            for (call, family) in calls {
                if out.len() >= UP_CAP {
                    return (out, true);
                }
                if let Some(within) = &call.site.enclosing
                    && without_raw_prefix(within.leaf()) != start
                    && seen.insert((family, without_raw_prefix(within.leaf()).to_string()))
                    && let Ok(upper) = Query::parse(within.leaf())
                {
                    let place = format!("{}:{}:{}", call.path, call.site.line, call.site.column);
                    next.push(Asked {
                        query: upper,
                        family: Some(family),
                        from: Some(place),
                    });
                }
                out.push(Up {
                    found: call,
                    depth: level,
                    from: one.from.clone(),
                });
            }
        }
        if next.is_empty() {
            break;
        }
        asked = next;
    }
    (out, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(callee: &str, qualifier: &[&str]) -> CallSite {
        CallSite {
            callee: callee.into(),
            qualifier: qualifier.iter().map(|q| q.to_string()).collect(),
            line: 1,
            column: 1,
            file_name: false,
            enclosing: None,
        }
    }

    #[test]
    fn a_name_splits_into_its_qualifier_and_callee() {
        let parsed = |raw: &str| {
            let q = Query::parse(raw).unwrap();
            (q.qualifier, q.callee)
        };
        assert_eq!(parsed("load"), (vec![], "load".to_string()));
        assert_eq!(
            parsed("Index::load"),
            (vec!["Index".to_string()], "load".to_string())
        );
        assert_eq!(
            parsed("crate::db.open"),
            (
                vec!["crate".to_string(), "db".to_string()],
                "open".to_string()
            )
        );
    }

    #[test]
    fn a_php_namespace_with_backslashes_is_part_of_a_name_outline_prints() {
        let q = Query::parse(r"App\Models::User::save").unwrap();
        assert_eq!(q.qualifier, [r"App\Models", "User"]);
        assert_eq!(q.callee, "save");
        for raw in [r"App\save", r"Index::\load", r"\load"] {
            assert!(Query::parse(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn a_hyphen_may_sit_inside_a_name_but_not_at_its_ends() {
        let parsed = |raw: &str| {
            let q = Query::parse(raw).unwrap();
            (q.qualifier, q.callee)
        };
        assert_eq!(parsed("apt-get"), (vec![], "apt-get".to_string()));
        assert_eq!(
            parsed("my-script.sh"),
            (vec!["my-script".to_string()], "sh".to_string())
        );
        for raw in ["-x", "x-", "a.-b", "a-.b", "-", "a::-b"] {
            assert!(Query::parse(raw).is_err(), "{raw}");
        }
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_ruby_predicate_or_bang_method_can_be_asked_for_by_its_name() {
        let spec = crate::lang::detect(Path::new("a.rb")).unwrap();
        let src = "class A\n  def go(x)\n    x.valid?\n    x.save!\n    x.save\n  end\nend\n";
        let sites = calls::call_sites(src, &spec);
        for (raw, lines) in [("valid?", vec![3]), ("save!", vec![4]), ("A::go", vec![])] {
            let q = Query::parse(raw).unwrap();
            let found: Vec<usize> = sites
                .iter()
                .filter(|s| q.matches(s))
                .map(|s| s.line)
                .collect();
            assert_eq!(found, lines, "{raw}");
        }
        for raw in ["!valid", "?x", "a?b", "a!!", "Index?::load"] {
            assert!(Query::parse(raw).is_err(), "{raw}");
        }
    }

    /// The first page of calls used to read and parse every file that holds
    /// the name, which for a common name is the whole repository and takes
    /// seconds. It reads as far as it must and no further, and the calls it
    /// gives are the ones a full pass gives, in the same order.
    #[cfg(feature = "treesitter")]
    #[test]
    fn a_page_of_calls_reads_no_further_than_it_must() {
        let dir = crate::testutil::TempDir::new();
        let names: Vec<String> = (0..300).map(|at| format!("f{at:03}.rs")).collect();
        for name in &names {
            dir.write(name, "fn f() {\n    load();\n}\n");
        }
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let query = Query::parse("load").unwrap();
        let all = find(dir.path(), &names, &query);
        assert_eq!(all.len(), 300);

        let page = find_upto(dir.path(), &names, &query, 5);
        assert!(page.len() > 5, "a page of 5 knows that more follow");
        assert!(page.len() < all.len(), "{} of 300 files read", page.len());
        assert_eq!(page[..6], all[..6]);

        // A name nothing calls is only known to be uncalled once every file
        // has been read, and a page past the last call still counts them all.
        let none = Query::parse("missing").unwrap();
        assert!(find_upto(dir.path(), &names, &none, 5).is_empty());
        assert_eq!(find_upto(dir.path(), &names, &query, 1_000).len(), 300);
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_rust_raw_identifier_is_found_with_and_without_its_prefix() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "a.rs",
            "fn f() {\n    r#type();\n    r#go();\n    go();\n    r#mod::load();\n}\n",
        );
        let lines = |raw: &str| -> Vec<usize> {
            let query = Query::parse(raw).unwrap();
            find(dir.path(), &["a.rs"], &query)
                .iter()
                .map(|f| f.site.line)
                .collect()
        };
        for (raw, found) in [
            ("type", vec![2]),
            ("r#type", vec![2]),
            ("go", vec![3, 4]),
            ("r#go", vec![3, 4]),
            ("mod::load", vec![5]),
            ("r#mod::load", vec![5]),
            ("other::load", vec![]),
        ] {
            assert_eq!(lines(raw), found, "{raw}");
        }
        for raw in ["r#", "r#r#go", "x#go", "#go"] {
            assert!(Query::parse(raw).is_err(), "{raw}");
        }
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_climb_goes_through_a_function_named_by_a_raw_identifier() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "a.rs",
            "fn r#match() {\n    go();\n}\nfn top() {\n    r#match();\n}\n",
        );
        let (up, _) = find_up(dir.path(), &["a.rs"], &Query::parse("go").unwrap(), 3);
        let places: Vec<(usize, usize)> = up.iter().map(|u| (u.depth, u.found.site.line)).collect();
        assert_eq!(places, [(1, 2), (2, 5)]);
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_javascript_name_with_a_dollar_sign_can_be_asked_for() {
        let spec = crate::lang::detect(Path::new("a.js")).unwrap();
        let src = "function f() {\n  $('x');\n  $scope.$watch(g);\n  other();\n}\n";
        let sites = calls::call_sites(src, &spec);
        for (raw, lines) in [
            ("$", vec![2]),
            ("$watch", vec![3]),
            ("$scope.$watch", vec![3]),
        ] {
            let q = Query::parse(raw).unwrap();
            let found: Vec<usize> = sites
                .iter()
                .filter(|s| q.matches(s))
                .map(|s| s.line)
                .collect();
            assert_eq!(found, lines, "{raw}");
        }
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_cpp_operator_function_can_be_asked_for_by_its_name() {
        let spec = crate::lang::detect(Path::new("a.cpp")).unwrap();
        let src =
            "void f(V a, V b) {\n  V::operator+(a, b);\n  V::operator==(a, b);\n  a.go(b);\n}\n";
        let sites = calls::call_sites(src, &spec);
        for (raw, lines) in [
            ("operator+", vec![2]),
            ("V::operator==", vec![3]),
            ("W::operator==", vec![]),
            ("operator==", vec![3]),
        ] {
            let q = Query::parse(raw).unwrap();
            let found: Vec<usize> = sites
                .iter()
                .filter(|s| q.matches(s))
                .map(|s| s.line)
                .collect();
            assert_eq!(found, lines, "{raw}");
        }
        for raw in ["operator+x", "a+b", "+"] {
            assert!(Query::parse(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn a_script_named_by_its_file_answers_only_a_query_that_names_the_file() {
        let mut file = site("sh", &["run"]);
        file.file_name = true;
        assert!(Query::parse("run.sh").unwrap().matches(&file));
        assert!(!Query::parse("sh").unwrap().matches(&file));
        assert!(!Query::parse("other.sh").unwrap().matches(&file));
        let command = site("sh", &[]);
        assert!(Query::parse("sh").unwrap().matches(&command));
        assert!(!Query::parse("run.sh").unwrap().matches(&command));
    }

    #[test]
    fn a_name_inside_a_longer_word_does_not_make_a_file_a_candidate() {
        assert!(!has_word("renew(); news(); new_x(); x2new()", "new"));
        assert!(has_word("a.new(1)", "new"));
        assert!(has_word("new", "new"));
        assert!(has_word("renew new", "new"));
        assert!(has_word("Foo::new;", "new"));
        assert!(has_word("run.sh", "sh"));
        assert!(has_word("apt-get install", "apt-get"));
        assert!(!has_word("aaa", "aa"));
        assert!(!has_word("naïve", "ve"));
        assert!(has_word("é new", "new"));
    }

    fn asked_for(names: &[&str]) -> Vec<Asked> {
        let one = |raw: &&str| Asked {
            query: Query::parse(raw).unwrap(),
            family: None,
            from: None,
        };
        names.iter().map(one).collect()
    }

    /// The name asked about is looked for in every language, a function above it
    /// only where its own language can call it.
    #[cfg(feature = "treesitter")]
    #[test]
    fn a_climb_stays_in_the_language_of_the_function_it_goes_through() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "a.rs",
            "fn build() {\n    go();\n}\nfn top() {\n    build();\n}\n",
        );
        dir.write("b.py", "def parse():\n    build()\n    go()\n");
        dir.write("c.c", "int run(void) { return go(); }\n");
        dir.write("d.cpp", "int main() { return run(); }\n");
        let files = ["a.rs", "b.py", "c.c", "d.cpp"];
        let (up, _) = find_up(dir.path(), &files, &Query::parse("go").unwrap(), 2);
        let places: Vec<(usize, &str, usize)> = up
            .iter()
            .map(|u| (u.depth, u.found.path.as_str(), u.found.site.line))
            .collect();
        assert_eq!(
            places,
            [
                (1, "a.rs", 2),
                (1, "b.py", 3),
                (1, "c.c", 1),
                (2, "a.rs", 5),
                (2, "d.cpp", 1),
            ]
        );
    }

    #[test]
    fn a_text_holds_one_of_many_names_when_it_holds_one_of_them_as_a_word() {
        let asked = asked_for(&["new", "valid?", "apt-get", "r#type"]);
        let level = Level::new(&asked);
        for (text, held) in [
            ("a.new(1)", true),
            ("renew(); new_x()", false),
            ("x.valid?", true),
            ("x.valid", false),
            ("apt-get install", true),
            ("apt install; get", false),
            ("r#type()", true),
            ("", false),
        ] {
            assert_eq!(level.is_in(text), held, "{text}");
        }
    }

    /// A climb that keeps the call sites of every file, of some and of none
    /// finds the same calls.
    #[cfg(feature = "treesitter")]
    #[test]
    fn a_climb_finds_the_same_calls_whatever_it_keeps_of_the_files() {
        let dir = crate::testutil::TempDir::new();
        dir.write("a.rs", "fn a() {\n    go();\n}\nfn b() {\n    a();\n}\n");
        dir.write("b.rs", "fn c() {\n    b();\n    go();\n}\n");
        dir.write("c.rs", "fn d() {\n    c();\n    S::c();\n}\n");
        let files = ["a.rs", "b.rs", "c.rs"];
        let levels = [vec!["go"], vec!["a", "c"], vec!["b", "S::c"]];
        let climb = |room: usize| -> Vec<Vec<(String, usize)>> {
            let mut climb = Climb::new(dir.path(), &files, room);
            let mut all = Vec::new();
            for names in &levels {
                for found in climb.find(&asked_for(names)) {
                    let places = found.into_iter().map(|(f, _)| (f.path, f.site.line));
                    all.push(places.collect());
                }
            }
            all
        };
        let at = |path: &str, line: usize| (path.to_string(), line);
        let expected = [
            vec![at("a.rs", 2), at("b.rs", 3)],
            vec![at("a.rs", 5)],
            vec![at("c.rs", 2), at("c.rs", 3)],
            vec![at("b.rs", 2)],
            vec![at("c.rs", 3)],
        ];
        for room in [0, 2, 100] {
            assert_eq!(climb(room), expected, "{room}");
        }
    }

    #[test]
    fn a_name_with_an_empty_or_odd_segment_is_refused() {
        for raw in [
            "",
            "Index::",
            "::load",
            "a..b",
            "()",
            "load(x)",
            "load()()",
            "a b",
            "Vec<u8>::new",
        ] {
            let err = Query::parse(raw).unwrap_err().to_string();
            assert!(
                err.contains(&format!("'{raw}' is not a function name")),
                "{raw}: {err}"
            );
        }
    }

    #[test]
    fn the_empty_parentheses_after_a_name_are_left_out() {
        for (raw, name) in [
            ("load()", "load"),
            (" Index::load() ", "Index::load"),
            ("valid?()", "valid?"),
            ("myoperator()", "myoperator"),
            ("V::operator()", "V::operator()"),
            ("V::operator()()", "V::operator()"),
        ] {
            let q = Query::parse(raw).unwrap();
            assert_eq!(q.raw, name, "{raw}");
            assert_eq!(Some(q.callee.as_str()), name.rsplit("::").next(), "{raw}");
        }
    }

    #[test]
    fn an_unqualified_name_takes_every_call_of_it() {
        let q = Query::parse("load").unwrap();
        assert!(q.matches(&site("load", &[])));
        assert!(q.matches(&site("load", &["Index"])));
        assert!(!q.matches(&site("loads", &[])));
    }

    #[test]
    fn a_qualified_name_needs_the_qualifier_at_the_end_of_the_call_path() {
        let q = Query::parse("Index::load").unwrap();
        assert!(q.matches(&site("load", &["Index"])));
        assert!(q.matches(&site("load", &["crate", "index", "Index"])));
        assert!(
            !q.matches(&site("load", &[])),
            "a receiver that is not a name is not narrowed in"
        );
        assert!(!q.matches(&site("load", &["Store"])));
        assert!(!q.matches(&site("load", &["Index", "inner"])));
    }

    /// The same call written as `Type.method`, as `Type::method` and as the bare
    /// name finds the same calls in each language: the type-qualified call is
    /// found by both qualified forms and the bare name finds it and the call on
    /// an instance too. The expected lines are the type-qualified calls.
    #[cfg(feature = "treesitter")]
    #[test]
    fn a_method_is_found_the_same_way_in_each_language_whatever_the_form() {
        const CASES: &[(&str, &str, &str, &[usize])] = &[
            (
                "a.rs",
                "struct Store;\nimpl Store {\n    fn load() {}\n}\nfn main() {\n    Store::load();\n    let s = Store;\n    s.load();\n}\n",
                "load",
                &[6],
            ),
            (
                "b.py",
                "class Store:\n    @staticmethod\n    def load():\n        pass\n\ndef main():\n    Store.load()\n    s = Store()\n    s.load()\n",
                "load",
                &[7],
            ),
            (
                "c.js",
                "class Store {\n  static load() {}\n}\nfunction main() {\n  Store.load();\n  const s = new Store();\n  s.load();\n}\n",
                "load",
                &[5],
            ),
            (
                "d.ts",
                "class Store {\n  static load(): void {}\n}\nfunction main(): void {\n  Store.load();\n  const s = new Store();\n  s.load();\n}\n",
                "load",
                &[5],
            ),
            (
                "e.go",
                "package main\n\ntype Store struct{}\n\nfunc (s Store) Load() {}\n\nfunc main() {\n\tStore.Load(Store{})\n\tvar s Store\n\ts.Load()\n}\n",
                "Load",
                &[8],
            ),
            (
                "f.java",
                "class Store {\n    static void load() {}\n}\nclass Main {\n    void run() {\n        Store.load();\n        Store s = new Store();\n        s.load();\n    }\n}\n",
                "load",
                &[6],
            ),
            (
                "g.cs",
                "class Store\n{\n    public static void Load() {}\n}\nclass Main\n{\n    void Run()\n    {\n        Store.Load();\n        var s = new Store();\n        s.Load();\n    }\n}\n",
                "Load",
                &[9],
            ),
            (
                "h.kt",
                "class Store {\n    companion object {\n        fun load() {}\n    }\n}\nfun main() {\n    Store.load()\n    val s = Store()\n    s.load()\n}\n",
                "load",
                &[7],
            ),
            (
                "i.rb",
                "class Store\n  def self.load\n  end\nend\ndef main\n  Store.load\n  Store::load\n  s = Store.new\n  s.load\nend\n",
                "load",
                &[6, 7],
            ),
            (
                "j.php",
                "<?php\nclass Store {\n    public static function load() {}\n}\nfunction main() {\n    Store::load();\n    $s = new Store();\n    $s->load();\n}\n",
                "load",
                &[6],
            ),
        ];
        let dir = crate::testutil::TempDir::new();
        for (file, src, _, _) in CASES {
            dir.write(file, src);
        }
        let root = dir.path();
        let found = |file: &str, raw: &str| -> Vec<usize> {
            let query = Query::parse(raw).unwrap();
            let mut lines: Vec<usize> = find(root, &[file], &query)
                .iter()
                .map(|f| f.site.line)
                .collect();
            lines.sort_unstable();
            lines
        };
        for (file, _, method, typed) in CASES {
            let dotted = found(file, &format!("Store.{method}"));
            let scoped = found(file, &format!("Store::{method}"));
            let bare = found(file, method);
            assert_eq!(dotted, *typed, "{file}: Store.{method}");
            assert_eq!(scoped, *typed, "{file}: Store::{method}");
            assert!(
                typed.iter().all(|line| bare.contains(line)) && bare.len() > typed.len(),
                "{file}: the bare name finds the type call and the instance call, got {bare:?}"
            );
        }
    }

    /// A call through the keyword of the type it sits in, `Self` in Rust, `self`
    /// and `static` in PHP and `cls` in Python, is a call of that type.
    #[cfg(feature = "treesitter")]
    #[test]
    fn a_call_through_its_own_type_keyword_is_found_by_the_type_name() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "a.rs",
            "struct Store;\nimpl Store {\n    fn load() {}\n    fn run() {\n        Self::load();\n    }\n}\n",
        );
        dir.write(
            "b.php",
            "<?php\nclass Store {\n    public static function load() {}\n    public static function run() {\n        self::load();\n        static::load();\n    }\n}\n",
        );
        dir.write(
            "c.py",
            "class Store:\n    @classmethod\n    def load(cls):\n        pass\n\n    @classmethod\n    def run(cls):\n        cls.load()\n",
        );
        let root = dir.path();
        let lines = |file: &str| -> Vec<usize> {
            let query = Query::parse("Store::load").unwrap();
            find(root, &[file], &query)
                .iter()
                .map(|f| f.site.line)
                .collect()
        };
        assert_eq!(lines("a.rs"), [5]);
        assert_eq!(lines("b.php"), [5, 6]);
        assert_eq!(lines("c.py"), [8]);
    }
}
