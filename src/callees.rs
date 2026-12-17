//! The calls inside one declaration: the rule behind `ripsem callees` and the
//! MCP `find_callees` tool. The call sites are the ones `callers` reads; each
//! is then matched with the declarations the index holds.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Result, bail};

use crate::callers::Found;
use crate::calls;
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
    pub resolved: Resolved,
}

impl Callee {
    /// The callee as the call wrote it: `Index::load`, `self::load` or `load`.
    pub fn written(&self) -> String {
        let site = &self.found.site;
        site.qualifier
            .iter()
            .map(String::as_str)
            .chain(std::iter::once(site.callee.as_str()))
            .collect::<Vec<_>>()
            .join("::")
    }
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

/// The calls whose name sits within the lines of `declaration` in the file
/// `rel`, in source order, those of a function nested in it included.
pub fn calls_in(root: &Path, rel: &str, declaration: &Declaration) -> Vec<Found> {
    let Ok(bytes) = std::fs::read(root.join(rel)) else {
        return Vec::new();
    };
    let text = walk::decode_text(&bytes);
    let Some(spec) = crate::lang::detect_text(Path::new(rel), &text) else {
        return Vec::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    calls::call_sites(&text, &spec)
        .into_iter()
        .filter(|site| declaration.start_line <= site.line && site.line <= declaration.end_line)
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

/// The callable declarations of the index by the last part of their name.
pub struct Known<'a> {
    by_leaf: HashMap<&'a str, Vec<(&'a str, &'a Declaration)>>,
}

impl<'a> Known<'a> {
    pub fn new(declared: impl Iterator<Item = (&'a str, &'a Declaration)>) -> Self {
        let mut by_leaf: HashMap<&str, Vec<(&str, &Declaration)>> = HashMap::new();
        for (path, d) in declared.filter(|(_, d)| is_callable(&d.symbol)) {
            by_leaf.entry(d.symbol.leaf()).or_default().push((path, d));
        }
        Known { by_leaf }
    }

    /// Where a call of `callee`, written with `qualifier`, leads. A qualifier
    /// narrows the declarations when some are named under it; otherwise the
    /// name alone decides, since the type of a receiver is not known. Of
    /// several that remain, those in the file `from` the call is in are kept
    /// when it holds any.
    pub fn resolve(&self, callee: &str, qualifier: &[String], from: &str) -> Resolved {
        let Some(all) = self.by_leaf.get(callee) else {
            return Resolved::External;
        };
        let mut seen = std::collections::HashSet::new();
        let mut all: Vec<&(&str, &Declaration)> = all
            .iter()
            .filter(|(path, d)| seen.insert((*path, d.start_line, d.end_line)))
            .collect();
        if !qualifier.is_empty() {
            let wanted = format!("{}::{callee}", qualifier.join("::"));
            let named: Vec<&(&str, &Declaration)> = all
                .iter()
                .copied()
                .filter(|(_, d)| d.symbol.is_named(&wanted))
                .collect();
            if !named.is_empty() {
                all = named;
            }
        }
        if all.len() > 1 {
            let here: Vec<&(&str, &Declaration)> = all
                .iter()
                .copied()
                .filter(|(path, _)| *path == from)
                .collect();
            if !here.is_empty() {
                all = here;
            }
        }
        match all.as_slice() {
            [] => Resolved::External,
            [(path, d)] => Resolved::One((path.to_string(), (*d).clone())),
            many => Resolved::Many(many.len()),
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
        assert_eq!(index.resolve("B", &[], "z.rs"), Resolved::External);
        let Resolved::One((path, _)) = index.resolve("load", &[], "a.rs") else {
            panic!("a call in a.rs reads the load in a.rs");
        };
        assert_eq!(path, "a.rs");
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
            .map(|f| (f.site.callee.as_str(), f.site.line))
            .collect();
        assert_eq!(names, [("two", 2), ("load", 3)]);
        assert_eq!(found[0].text, "two();");
        assert!(calls_in(dir.path(), "gone.rs", &declaration("fn", "x", 1, 2)).is_empty());
    }
}
