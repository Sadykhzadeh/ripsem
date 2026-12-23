//! The calls inside one declaration: the rule behind `ripsem callees` and the
//! MCP `find_callees` tool. The call sites are the ones `callers` reads; each
//! is then matched with the declarations the index holds.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Result, bail};

use crate::callers::{Found, family_of, without_raw_prefix};
use crate::calls::{self, CallSite};
use crate::symbol::{Declaration, Symbol};
use crate::walk;

/// A declaration as the index holds it: the file and the declaration.
pub type Declared = (String, Declaration);

/// Where a call goes, as far as the index can tell by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// No declaration of the name in the index: a library, or a file left out.
    External,
    /// Exactly one declaration answers the name.
    One(Declared),
    /// This many declarations answer the name.
    Many(usize),
}

impl Resolved {
    pub fn candidates(&self) -> usize {
        match self {
            Resolved::External => 0,
            Resolved::One(_) => 1,
            Resolved::Many(n) => *n,
        }
    }
}

/// One call inside the declaration, with where it leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Callee {
    pub found: Found,
    /// The callee as the source wrote it: `s.load`, `Index::load` or `load`.
    pub written: String,
    pub resolved: Resolved,
    /// 1 for a call in the declaration asked about, 2 for one in a declaration
    /// that call leads to, and so on.
    pub depth: usize,
    /// The place, `path:line:column`, of the call that led to the declaration
    /// this call is in; None at depth 1.
    pub from: Option<String>,
}

/// Which calls of a tree are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Only {
    #[default]
    All,
    /// Calls that lead to a declaration in the index.
    Declared,
    /// Calls that lead to none.
    External,
}

impl Only {
    fn keeps(self, resolved: &Resolved) -> bool {
        match self {
            Only::All => true,
            Only::Declared => !matches!(resolved, Resolved::External),
            Only::External => matches!(resolved, Resolved::External),
        }
    }
}

/// What a call tree reads: how many levels, and which calls it lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Walk {
    pub depth: usize,
    pub only: Only,
}

/// What a call tree holds and the files it read the declarations of.
#[derive(Debug, Default)]
pub struct Tree {
    pub calls: Vec<Callee>,
    pub opened: Vec<String>,
    /// The list was cut at [`TREE_CAP`], so calls past the last one are not in it.
    pub capped: bool,
}

/// What a call can lead to: a function, or a type built by calling it.
fn is_callable(symbol: &Symbol) -> bool {
    matches!(symbol.kind.as_str(), "fn" | "class" | "struct" | "record")
}

/// The one declaration a name asks about among `found`. A function is
/// preferred to the type and impl blocks of the same name, so `load` is
/// `Index::load` and not also `impl Index`; more than one of the same sort is
/// a refusal that lists them.
pub fn choose(name: &str, found: Vec<Declared>) -> Result<Option<Declared>> {
    let functions = found.iter().filter(|(_, d)| d.symbol.kind == "fn").count();
    let mut pool: Vec<Declared> = match functions {
        0 => found,
        _ => found
            .into_iter()
            .filter(|(_, d)| d.symbol.kind == "fn")
            .collect(),
    };
    match pool.len() {
        0 => Ok(None),
        1 => Ok(pool.pop()),
        n => {
            let places: Vec<String> = pool
                .iter()
                .map(|(path, d)| format!("  {path}:{}  {}", d.start_line, d.symbol.label()))
                .collect();
            bail!(
                "'{name}' is declared {n} times; say which with a qualifier such as Type::{name} or with the file as a path, as `ripsem callees {name} src/a.rs`:\n{}",
                places.join("\n")
            )
        }
    }
}

/// The callee of a call as the line wrote it, with the receiver or path before
/// it: `s.load` for `s.load(x)`, `std::fs::read` for `std::fs::read(p)`, and
/// the bare name when what precedes is not a name, as in `a().b()`.
fn written_in(line: &str, column: usize, callee: &str) -> String {
    let end = column.saturating_sub(1).min(line.len());
    let Some(head) = line.get(..end) else {
        return callee.to_string();
    };
    let mut start = head.len();
    loop {
        let before = &head[..start];
        let Some(rest) = ["?.", "&.", "::", "->", "."]
            .iter()
            .find_map(|sep| before.strip_suffix(sep))
        else {
            break;
        };
        let name = rest.trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$'));
        if name.len() == rest.len() {
            break;
        }
        start = name.len();
    }
    match line.get(start..end) {
        Some(prefix) if line.get(end..end + callee.len()) == Some(callee) => {
            format!("{prefix}{callee}")
        }
        _ => callee.to_string(),
    }
}

/// A source file as a call tree reads it.
struct Source {
    lines: Vec<String>,
    /// Its call sites, in source order.
    sites: Vec<CallSite>,
}

impl Source {
    /// None for a file that is gone or in no language with call syntax.
    fn read(root: &Path, rel: &str) -> Option<Source> {
        let bytes = std::fs::read(root.join(rel)).ok()?;
        let text = walk::decode_text(&bytes);
        let spec = crate::lang::detect_text(Path::new(rel), &text)?;
        Some(Source {
            lines: text.lines().map(str::to_string).collect(),
            sites: calls::call_sites(&text, &spec),
        })
    }
}

/// The files a call tree has read, each parsed once however many of its
/// declarations the tree opens.
struct Sources<'a> {
    root: &'a Path,
    read: HashMap<String, Option<Source>>,
}

impl<'a> Sources<'a> {
    fn new(root: &'a Path) -> Self {
        Sources {
            root,
            read: HashMap::new(),
        }
    }

    fn get(&mut self, rel: &str) -> Option<&Source> {
        if !self.read.contains_key(rel) {
            let source = Source::read(self.root, rel);
            self.read.insert(rel.to_string(), source);
        }
        self.read.get(rel)?.as_ref()
    }

    /// The calls whose name sits within the lines of `declaration` in the file
    /// `rel`, in source order, those of a function nested in it included, each
    /// with the callee as the line wrote it.
    fn calls_in(&mut self, rel: &str, declaration: &Declaration) -> Vec<(Found, String)> {
        let Some(source) = self.get(rel) else {
            return Vec::new();
        };
        let from = source
            .sites
            .partition_point(|site| site.line < declaration.start_line);
        source.sites[from..]
            .iter()
            .take_while(|site| site.line <= declaration.end_line)
            .map(|site| {
                let whole = source.lines.get(site.line - 1).map_or("", String::as_str);
                let written = written_in(whole, site.column, &site.callee);
                let found = Found {
                    path: rel.to_string(),
                    text: whole.trim().to_string(),
                    site: site.clone(),
                };
                (found, written)
            })
            .collect()
    }
}

/// The calls whose name sits within the lines of `declaration` in the file
/// `rel`, in source order, those of a function nested in it included, each
/// with the callee as the line wrote it.
pub fn calls_in(root: &Path, rel: &str, declaration: &Declaration) -> Vec<(Found, String)> {
    Sources::new(root).calls_in(rel, declaration)
}

/// Whether a declaration sits in one that `owner` names, whole or by its last
/// parts: `auth::Session::refresh` is a member of `Session`.
fn is_member_of(symbol: &Symbol, owner: &str) -> bool {
    let Some((within, _)) = symbol.name.rsplit_once("::") else {
        return false;
    };
    within
        .strip_suffix(owner)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with("::"))
}

/// A callable declaration of the index, with the family of languages its file
/// is in when the path tells.
#[derive(Clone, Copy)]
struct Candidate<'a> {
    path: &'a str,
    declaration: &'a Declaration,
    family: Option<&'static str>,
}

/// The callable declarations of the index by the last part of their name.
pub struct Known<'a> {
    by_leaf: HashMap<&'a str, Vec<Candidate<'a>>>,
}

impl<'a> Known<'a> {
    pub fn new(declared: impl Iterator<Item = (&'a str, &'a Declaration)>) -> Self {
        let mut by_leaf: HashMap<&str, Vec<Candidate>> = HashMap::new();
        // The declarations of a file come together, so its family is read once.
        let mut last: Option<(&str, Option<&'static str>)> = None;
        for (path, declaration) in declared.filter(|(_, d)| is_callable(&d.symbol)) {
            let family = match last {
                Some((of, family)) if of == path => family,
                _ => family_of(path),
            };
            last = Some((path, family));
            let leaf = without_raw_prefix(declaration.symbol.leaf());
            by_leaf.entry(leaf).or_default().push(Candidate {
                path,
                declaration,
                family,
            });
        }
        Known { by_leaf }
    }

    /// Where a call of `callee`, written with `qualifier`, leads. Only what is
    /// written in the language of the file `from` the call is in, or in one
    /// that is called by name from it, answers. A qualifier narrows the
    /// declarations when some are named under it; otherwise the name alone
    /// decides, since the type of a receiver is not known. Of several that
    /// remain, those in `from` are kept when it holds any.
    pub fn resolve(&self, callee: &str, qualifier: &[String], from: &str) -> Resolved {
        let Some(all) = self.by_leaf.get(without_raw_prefix(callee)) else {
            return Resolved::External;
        };
        let family = match family_of(from) {
            // Go calls a C function as a member of the package `C`.
            Some("go") if matches!(qualifier, [package] if package == "C") => Some("c"),
            family => family,
        };
        let mut seen = std::collections::HashSet::new();
        let mut all: Vec<Candidate> = all
            .iter()
            .copied()
            .filter(|c| c.family.is_none() || family.is_none() || c.family == family)
            .filter(|c| seen.insert((c.path, c.declaration.start_line, c.declaration.end_line)))
            .collect();
        if !qualifier.is_empty() {
            let owner = qualifier.join("::");
            narrow(&mut all, |c| is_member_of(&c.declaration.symbol, &owner));
        }
        if all.len() > 1 {
            narrow(&mut all, |c| c.path == from);
        }
        match all.as_slice() {
            [] => Resolved::External,
            [one] => Resolved::One((one.path.to_string(), one.declaration.clone())),
            many => Resolved::Many(many.len()),
        }
    }
}

/// Keeps those `wanted` picks, or all of them when it picks none.
fn narrow(all: &mut Vec<Candidate>, wanted: impl Fn(&Candidate) -> bool) {
    if all.iter().any(&wanted) {
        all.retain(wanted);
    }
}

/// The most calls a call tree lists, so a deep tree of a large repository
/// stays an answer that can be read.
pub const TREE_CAP: usize = 10_000;

/// What is said when a tree was cut at [`TREE_CAP`], by the command and the MCP tool alike.
pub const TREE_CAP_NOTE: &str = "the call tree stops at 10000 calls; ask with fewer levels, or with only the declared or the external calls, to see the rest";

/// The calls inside `start`, each followed by the calls inside the one
/// declaration it leads to, down to `walk.depth` levels, and only those
/// `walk.only` keeps. A declaration is opened once, the first time a call
/// leads to it, so a cycle ends where it comes back, and the list stops at
/// [`TREE_CAP`] calls.
pub fn tree(root: &Path, known: &Known, start: &Declared, walk: Walk) -> Tree {
    let mut seen = std::collections::HashSet::new();
    seen.insert((start.0.clone(), start.1.start_line));
    let mut all = Tree {
        calls: Vec::new(),
        opened: vec![start.0.clone()],
        capped: false,
    };
    let mut kept = 0;
    open(
        &mut Sources::new(root),
        known,
        start,
        (1, None),
        walk,
        &mut seen,
        &mut all,
        &mut kept,
    );
    all
}

#[allow(clippy::too_many_arguments)]
fn open(
    sources: &mut Sources,
    known: &Known,
    from: &Declared,
    (level, via): (usize, Option<String>),
    walk: Walk,
    seen: &mut std::collections::HashSet<(String, usize)>,
    out: &mut Tree,
    kept: &mut usize,
) {
    for (found, written) in sources.calls_in(&from.0, &from.1) {
        let resolved = known.resolve(&found.site.callee, &found.site.qualifier, &found.path);
        let place = format!("{}:{}:{}", found.path, found.site.line, found.site.column);
        let next = match &resolved {
            Resolved::One(target) if level < walk.depth => Some(target.clone()),
            _ => None,
        };
        if walk.only.keeps(&resolved) {
            if *kept >= TREE_CAP {
                out.capped = true;
                return;
            }
            *kept += 1;
            out.calls.push(Callee {
                found,
                written,
                resolved,
                depth: level,
                from: via.clone(),
            });
        }
        if let Some(target) = next
            && seen.insert((target.0.clone(), target.1.start_line))
        {
            out.opened.push(target.0.clone());
            open(
                sources,
                known,
                &target,
                (level + 1, Some(place)),
                walk,
                seen,
                out,
                kept,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declaration(kind: &str, name: &str, start: usize, end: usize) -> Declaration {
        Declaration {
            symbol: Symbol {
                kind: kind.into(),
                name: name.into(),
            },
            start_line: start,
            end_line: end,
        }
    }

    fn known(list: &[(&'static str, Declaration)]) -> Vec<Declared> {
        list.iter()
            .map(|(p, d)| (p.to_string(), d.clone()))
            .collect()
    }

    #[test]
    fn a_function_is_chosen_over_the_type_and_impl_of_its_name() {
        let found = known(&[
            ("a.rs", declaration("struct", "load", 1, 3)),
            ("a.rs", declaration("fn", "Index::load", 5, 9)),
        ]);
        let (path, d) = choose("load", found).unwrap().unwrap();
        assert_eq!((path.as_str(), d.start_line), ("a.rs", 5));
    }

    #[test]
    fn nothing_found_is_no_choice_and_two_functions_are_refused_with_their_places() {
        assert!(choose("x", Vec::new()).unwrap().is_none());
        let found = known(&[
            ("a.rs", declaration("fn", "A::load", 1, 3)),
            ("b.rs", declaration("fn", "B::load", 4, 6)),
        ]);
        let err = choose("load", found).unwrap_err().to_string();
        assert!(err.contains("declared 2 times"), "{err}");
        assert!(err.contains("a.rs:1  fn A::load"), "{err}");
        assert!(err.contains("b.rs:4  fn B::load"), "{err}");
    }

    #[test]
    fn a_call_leads_to_the_declaration_its_qualifier_and_name_pick() {
        let all = [
            ("a.rs", declaration("fn", "A::load", 1, 3)),
            ("b.rs", declaration("fn", "B::load", 4, 6)),
            ("b.rs", declaration("fn", "solo", 8, 9)),
            ("b.rs", declaration("impl", "B", 3, 7)),
            ("b.rs", declaration("heading", "solo", 10, 11)),
        ];
        let index = Known::new(all.iter().map(|(p, d)| (*p, d)));
        let q = |parts: &[&str]| -> Vec<String> { parts.iter().map(|s| s.to_string()).collect() };
        assert_eq!(index.resolve("nowhere", &[], "z.rs"), Resolved::External);
        assert_eq!(index.resolve("load", &[], "z.rs"), Resolved::Many(2));
        assert_eq!(index.resolve("load", &q(&["x"]), "z.rs"), Resolved::Many(2));
        let Resolved::One((path, d)) = index.resolve("load", &q(&["B"]), "z.rs") else {
            panic!("B::load is one declaration");
        };
        assert_eq!((path.as_str(), d.start_line), ("b.rs", 4));
        assert_eq!(index.resolve("solo", &[], "z.rs").candidates(), 1);
        assert_eq!(index.resolve("r#solo", &[], "z.rs").candidates(), 1);
        assert_eq!(index.resolve("r#load", &q(&["B"]), "z.rs").candidates(), 1);
        assert_eq!(index.resolve("B", &[], "z.rs"), Resolved::External);
        let Resolved::One((path, _)) = index.resolve("load", &[], "a.rs") else {
            panic!("a call in a.rs reads the load in a.rs");
        };
        assert_eq!(path, "a.rs");
    }

    #[test]
    fn a_call_leads_only_to_what_its_language_can_call_by_name() {
        let all = [
            ("a.rs", declaration("fn", "build", 1, 2)),
            ("b.py", declaration("fn", "parse", 1, 2)),
            ("c.h", declaration("fn", "crc", 1, 2)),
            ("tool", declaration("fn", "deploy", 1, 2)),
        ];
        let index = Known::new(all.iter().map(|(p, d)| (*p, d)));
        let leads = |name: &str, from: &str| index.resolve(name, &[], from).candidates();
        assert_eq!(leads("build", "z.rs"), 1);
        assert_eq!(leads("build", "z.py"), 0);
        assert_eq!(leads("parse", "z.rs"), 0);
        assert_eq!(leads("crc", "z.cpp"), 1);
        assert_eq!(leads("crc", "z.go"), 0);
        let package = ["C".to_string()];
        assert_eq!(index.resolve("crc", &package, "z.go").candidates(), 1);
        // The path of a script with no extension does not say its language.
        assert_eq!(leads("deploy", "z.sh"), 1);
        assert_eq!(leads("build", "tool"), 1);
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_call_tree_opens_each_declaration_once_and_stops_at_its_depth() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "a.rs",
            "fn a() {\n    b();\n    b();\n}\nfn b() {\n    c();\n}\nfn c() {\n    a();\n    d();\n}\n",
        );
        let all = [
            ("a.rs", declaration("fn", "a", 1, 4)),
            ("a.rs", declaration("fn", "b", 5, 7)),
            ("a.rs", declaration("fn", "c", 8, 11)),
        ];
        let known = Known::new(all.iter().map(|(p, d)| (*p, d)));
        let start = ("a.rs".to_string(), all[0].1.clone());
        let shown = |depth: usize| -> Vec<(usize, String)> {
            let walk = Walk {
                depth,
                only: Only::All,
            };
            tree(dir.path(), &known, &start, walk)
                .calls
                .iter()
                .map(|c| (c.depth, c.written.clone()))
                .collect()
        };
        let one = |n: usize, name: &str| (n, name.to_string());
        assert_eq!(shown(1), [one(1, "b"), one(1, "b")]);
        assert_eq!(shown(2), [one(1, "b"), one(2, "c"), one(1, "b")]);
        // `a` leads back to the declaration the tree began in and is not opened again.
        assert_eq!(
            shown(9),
            [
                one(1, "b"),
                one(2, "c"),
                one(3, "a"),
                one(3, "d"),
                one(1, "b")
            ]
        );
    }

    #[test]
    fn a_callee_is_written_as_the_line_wrote_it() {
        let at = |line: &str, callee: &str| {
            let column = line.find(callee).unwrap() + 1;
            written_in(line, column, callee)
        };
        assert_eq!(at("    let t = s.load(x);", "load"), "s.load");
        assert_eq!(at("    std::fs::read(p);", "read"), "std::fs::read");
        assert_eq!(at("    text.trim().to_string()", "to_string"), "to_string");
        assert_eq!(at("    $this->save($a);", "save"), "$this->save");
        assert_eq!(at("    a?.b.run();", "run"), "a?.b.run");
        assert_eq!(at("    go(1);", "go"), "go");
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn only_keeps_the_calls_that_lead_where_it_says_and_the_tree_still_opens_through_them() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "a.rs",
            "fn a() {\n    b();\n    lib();\n}\nfn b() {\n    c();\n    lib();\n}\nfn c() {}\n",
        );
        let all = [
            ("a.rs", declaration("fn", "a", 1, 4)),
            ("a.rs", declaration("fn", "b", 5, 8)),
            ("a.rs", declaration("fn", "c", 9, 9)),
        ];
        let known = Known::new(all.iter().map(|(p, d)| (*p, d)));
        let start = ("a.rs".to_string(), all[0].1.clone());
        let list = |only: Only| -> Vec<(usize, String, Option<String>)> {
            tree(dir.path(), &known, &start, Walk { depth: 3, only })
                .calls
                .iter()
                .map(|c| (c.depth, c.written.clone(), c.from.clone()))
                .collect()
        };
        let entry = |d: usize, n: &str, f: Option<&str>| (d, n.to_string(), f.map(String::from));
        assert_eq!(
            list(Only::All),
            [
                entry(1, "b", None),
                entry(2, "c", Some("a.rs:2:5")),
                entry(2, "lib", Some("a.rs:2:5")),
                entry(1, "lib", None),
            ]
        );
        assert_eq!(
            list(Only::Declared),
            [entry(1, "b", None), entry(2, "c", Some("a.rs:2:5"))]
        );
        assert_eq!(
            list(Only::External),
            [entry(2, "lib", Some("a.rs:2:5")), entry(1, "lib", None)]
        );
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn only_the_calls_within_the_declaration_are_read() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "a.rs",
            "fn one() {\n    two();\n    Index::load(1);\n}\nfn two() {\n    three();\n}\n",
        );
        let found = calls_in(dir.path(), "a.rs", &declaration("fn", "one", 1, 4));
        let names: Vec<(&str, usize)> = found
            .iter()
            .map(|(f, _)| (f.site.callee.as_str(), f.site.line))
            .collect();
        assert_eq!(names, [("two", 2), ("load", 3)]);
        assert_eq!(found[0].0.text, "two();");
        assert_eq!(found[1].1, "Index::load");
        assert!(calls_in(dir.path(), "gone.rs", &declaration("fn", "x", 1, 2)).is_empty());
    }
}
