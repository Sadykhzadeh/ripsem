//! The calls inside one declaration: the rule behind `ripsem callees` and the
//! MCP `find_callees` tool. The call sites are the ones `callers` reads; each
//! is then matched with the declarations the index holds.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use anyhow::{Result, bail};
use tree_sitter::Node;

use crate::callers::{Found, family_of, has_word, without_raw_prefix};
use crate::calls::{self, CallSite};
use crate::lang::LangSpec;
use crate::symbol::{self, Declaration, Symbol};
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

/// What a call can lead to: a function, a macro, a type built by calling it,
/// or a variant of a Rust enum.
fn is_callable(symbol: &Symbol) -> bool {
    matches!(
        symbol.kind.as_str(),
        "fn" | "macro" | "class" | "struct" | "record" | "enum"
    )
}

/// The one declaration a name asks about among `found`. A function is
/// preferred to the type and impl blocks of the same name, so `load` is
/// `Index::load` and not also `impl Index`, and the one impl block of a type to
/// the type, whose own lines call nothing. A function with no code of its own
/// gives way to the one that has it, as for a call; more than one of the same
/// sort is a refusal that lists them.
pub fn choose(root: &Path, name: &str, found: Vec<Declared>) -> Result<Option<Declared>> {
    let functions = found.iter().filter(|(_, d)| d.symbol.kind == "fn").count();
    let pool: Vec<Declared> = match functions {
        0 => found,
        _ => found
            .into_iter()
            .filter(|(_, d)| d.symbol.kind == "fn")
            .collect(),
    };
    let mut settled: Vec<Candidate> = pool
        .iter()
        .map(|(path, declaration)| Candidate {
            path,
            declaration,
            family: family_of(path),
        })
        .collect();
    Sources::new(root).settle(&mut settled, &[]);
    let mut pool: Vec<Declared> = settled
        .iter()
        .map(|c| (c.path.to_string(), c.declaration.clone()))
        .collect();
    let impls = pool.iter().filter(|(_, d)| d.is_extension()).count();
    let one_type = pool.iter().all(|(_, d)| {
        (d.is_extension() || matches!(d.symbol.kind.as_str(), "struct" | "enum" | "union"))
            && d.symbol.name == pool[0].1.symbol.name
    });
    if impls == 1 && one_type {
        pool.retain(|(_, d)| d.is_extension());
    }
    match pool.len() {
        0 => Ok(None),
        1 => Ok(pool.pop()),
        n => {
            let places: Vec<String> = pool
                .iter()
                .map(|(path, d)| format!("  {path}:{}  {}", d.start_line, d.symbol.label()))
                .collect();
            bail!(
                "'{name}' is declared {n} times; {}:\n{}",
                how_to_pick(name, &pool),
                places.join("\n")
            )
        }
    }
}

/// What tells the declarations of `pool` apart, with one of them as the
/// example: a longer name, the file, or nothing that can be asked for.
fn how_to_pick(name: &str, pool: &[Declared]) -> String {
    let once = |of: &dyn Fn(&Declared) -> String| -> Option<String> {
        let all: Vec<String> = pool.iter().map(of).collect();
        all.iter()
            .filter(|one| one.as_str() != name)
            .find(|one| all.iter().filter(|other| other == one).count() == 1)
            .cloned()
    };
    let qualified = once(&|(_, d)| d.symbol.name.clone())
        .map(|full| format!("say which with its qualifier, as {full}"));
    let file = once(&|(path, _)| path.clone())
        .map(|path| format!("give the file it is in as the path, as {path}"));
    let ways: Vec<String> = qualified.into_iter().chain(file).collect();
    match (ways.is_empty(), pool.iter().any(|(_, d)| d.is_container())) {
        (false, _) => ways.join(", or "),
        (true, true) => format!(
            "neither a qualifier nor a path tells them apart, so ask for a function in one, as {name}::new"
        ),
        (true, false) => "neither a qualifier nor a path tells them apart".to_string(),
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

/// How a declaration stands to others of its name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Standing {
    /// It holds no code of its own and gives way to a declaration that does: a
    /// C prototype, a TypeScript overload signature, a method of a trait or an
    /// interface. The setter of a property gives way to its getter.
    gives_way: bool,
    /// What the type it sits in is declared with, `class Disk : public Store`,
    /// or the trait a Rust `impl` is of; None outside a type.
    heritage: Option<Rc<str>>,
}

/// A source file as a call tree reads it, parsed when it is first asked for
/// its calls or for how its declarations stand.
struct Source {
    text: String,
    /// The byte each line starts at.
    starts: Vec<usize>,
    spec: LangSpec,
    /// A Python stub file, `.pyi`, whose functions have no code.
    stub: bool,
    sites: OnceCell<Vec<CallSite>>,
    standings: OnceCell<HashMap<usize, Vec<(String, Standing)>>>,
    /// What [`Source::gives_name`] told of each type.
    names: RefCell<HashMap<String, bool>>,
}

impl Source {
    /// None for a file that is gone or in no language with call syntax.
    fn read(root: &Path, rel: &str) -> Option<Source> {
        let bytes = std::fs::read(root.join(rel)).ok()?;
        let text = walk::decode_text(&bytes).into_owned();
        let spec = crate::lang::detect_text(Path::new(rel), &text)?;
        let breaks = text.match_indices('\n').map(|(at, _)| at + 1);
        Some(Source {
            starts: std::iter::once(0).chain(breaks).collect(),
            text,
            spec,
            stub: rel.ends_with(".pyi"),
            sites: OnceCell::new(),
            standings: OnceCell::new(),
            names: RefCell::new(HashMap::new()),
        })
    }

    /// The line of a 1-based number, empty past the end.
    fn line(&self, number: usize) -> &str {
        let start = number.checked_sub(1).and_then(|at| self.starts.get(at));
        start
            .and_then(|&at| self.text[at..].lines().next())
            .unwrap_or("")
    }

    /// Whether the file itself gives something the name `name`: `use a::B as
    /// Name`, `type Name = B`, `using Name = B` or the type parameter `Name: B`.
    fn gives_name(&self, name: &str) -> bool {
        if let Some(&known) = self.names.borrow().get(name) {
            return known;
        }
        let in_word = |c: char| c.is_alphanumeric() || c == '_';
        let given = self.text.match_indices(name).any(|(at, _)| {
            let (before, after) = (&self.text[..at], &self.text[at + name.len()..]);
            !before.ends_with(in_word)
                && !after.starts_with(in_word)
                && (before.ends_with(" as ")
                    || after.trim_start().starts_with('=')
                    || after.starts_with(':') && !after.starts_with("::"))
        });
        self.names.borrow_mut().insert(name.to_string(), given);
        given
    }

    /// Its call sites, in source order.
    fn sites(&self) -> &[CallSite] {
        self.sites
            .get_or_init(|| calls::call_sites(&self.text, &self.spec))
    }

    /// How `declaration` stands to others of its name.
    fn standing(&self, declaration: &Declaration) -> Standing {
        let standings = self
            .standings
            .get_or_init(|| standings(&self.text, &self.spec));
        let mut same = standings
            .get(&declaration.start_line)
            .into_iter()
            .flatten()
            .filter(|(leaf, _)| leaf == declaration.symbol.leaf())
            .map(|(_, standing)| standing);
        let Some(first) = same.next() else {
            return Standing::default();
        };
        Standing {
            gives_way: self.stub || first.gives_way && same.all(|s| s.gives_way),
            heritage: first.heritage.clone(),
        }
    }

    /// Whether `declaration` can give way, told from its lines alone, so a file
    /// is parsed for its [`Standing`] only when that can matter: one that runs
    /// over several lines and ends in a brace has a body, and a Python function
    /// is told by its decorators.
    fn may_give_way(&self, declaration: &Declaration) -> bool {
        let (first, last) = (declaration.start_line, declaration.end_line);
        match self.spec.name {
            "go" | "ruby" | "bash" => false,
            "python" => {
                let above = self.line(first.saturating_sub(1)).trim();
                self.stub || above.starts_with('@') || above.ends_with(')')
            }
            _ => {
                let end = self.line(last).trim_end();
                first == last
                    || !end.trim_end_matches([';', ',', ')']).ends_with('}')
                    || has_word(self.line(first), "set")
            }
        }
    }
}

/// How the declarations of `text` stand, by the line they start on and the last
/// part of their name.
fn standings(text: &str, spec: &LangSpec) -> HashMap<usize, Vec<(String, Standing)>> {
    let mut all: HashMap<usize, Vec<(String, Standing)>> = HashMap::new();
    let Some(tree) = crate::semantic::parse(text, spec) else {
        return all;
    };
    // An explicit stack, as a file can nest deeper than a thread's stack.
    // The parent travels with each node, as asking for it walks down from the root.
    type Pending<'t> = (Node<'t>, Option<Node<'t>>, Option<Rc<str>>);
    let mut pending: Vec<Pending> = vec![(tree.root_node(), None, None)];
    while let Some((node, parent, heritage)) = pending.pop() {
        let mut within = heritage.clone();
        if let Some((kind, (start, end))) = symbol::raw_declaration(&node, text) {
            let symbol = symbol::named(kind, &text[start..end], None);
            let holds_methods = symbol.kind != "mod" && (symbol.is_container() || kind == "enum");
            within = holds_methods.then(|| declared_with(&node, text));
            let standing = Standing {
                gives_way: has_no_code(&node, parent, text, spec.name),
                heritage,
            };
            all.entry(symbol::declaration_row(&node) + 1)
                .or_default()
                .push((symbol.leaf().to_string(), standing));
        }
        let mut cursor = node.walk();
        let children = node.children(&mut cursor);
        pending.extend(children.map(|child| (child, Some(node), within.clone())));
    }
    all
}

/// The text a type is declared with before its body, which names what it
/// extends and implements; for a Rust `impl`, the trait it is of.
fn declared_with(node: &Node, text: &str) -> Rc<str> {
    if node.kind() == "impl_item" {
        return node
            .child_by_field_name("trait")
            .map_or("", |t| &text[t.start_byte()..t.end_byte()])
            .into();
    }
    let mut cursor = node.walk();
    let body = node.child_by_field_name("body").or_else(|| {
        node.children(&mut cursor)
            .find(|child| child.kind().ends_with("_body"))
    });
    let end = body.map_or(node.end_byte(), |body| body.start_byte());
    text[node.start_byte()..end].into()
}

/// Whether a declaration of a function is written without its code: a C or C++
/// prototype, an overload signature, a method of a trait or an interface. The
/// setter of a property counts as one, as its getter is what the name reads.
fn has_no_code(node: &Node, parent: Option<Node>, text: &str, lang: &str) -> bool {
    match (lang, node.kind()) {
        ("c" | "cpp", "function_declarator") => true,
        ("rust", "function_signature_item") => true,
        (
            "typescript" | "tsx",
            "function_signature" | "method_signature" | "abstract_method_signature",
        ) => true,
        (
            "java" | "kotlin" | "csharp" | "php" | "scala",
            "method_declaration" | "function_declaration",
        ) => {
            let mut cursor = node.walk();
            node.child_by_field_name("body").is_none()
                && !node
                    .children(&mut cursor)
                    .any(|child| child.kind() == "function_body")
        }
        ("javascript" | "typescript" | "tsx", "method_definition") => {
            let mut cursor = node.walk();
            node.children(&mut cursor)
                .any(|child| child.kind() == "set")
        }
        ("python", "function_definition") => parent
            .filter(|p| p.kind() == "decorated_definition")
            .is_some_and(|decorated| {
                let mut cursor = decorated.walk();
                decorated
                    .children(&mut cursor)
                    .filter(|child| child.kind() == "decorator")
                    .any(|child| {
                        let written = &text[child.start_byte() + 1..child.end_byte()];
                        let name = written.rsplit('.').next().unwrap_or(written).trim();
                        matches!(name, "overload" | "abstractmethod" | "setter" | "deleter")
                    })
            }),
        _ => false,
    }
}

/// Where a call is to a declaration that shares its line, by the names of the
/// declarations the call sits in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Inside,
    /// In what the declaration sits in, or in nothing: next to the declaration,
    /// or in one that the whole file, cut in parts for a syntax error when it
    /// was indexed, does not show.
    Around,
    /// In another declaration.
    Beside,
}

fn place_in(site: &CallSite, symbol: &Symbol) -> Place {
    let Some(within) = &site.enclosing else {
        return Place::Around;
    };
    let mut around = Some(within.name.as_str());
    while let Some(name) = around {
        if is_same_function(&symbol.name, name) {
            return Place::Inside;
        }
        around = name.rsplit_once("::").map(|(outer, _)| outer);
    }
    match symbol.name.starts_with(&format!("{}::", within.name)) {
        true => Place::Around,
        false => Place::Beside,
    }
}

/// The most source text a call tree holds parsed at once. Past it the files
/// read before are let go and read again when they are needed, so a tree over
/// a large repository costs time and not memory, as a climb does.
const HELD_TEXT: usize = 64 << 20;

/// The files a call tree has read, each parsed once however many of its
/// declarations the tree opens.
struct Sources<'a> {
    root: &'a Path,
    read: HashMap<String, Option<Source>>,
    /// The bytes of the files it holds, against [`HELD_TEXT`].
    held: usize,
}

impl<'a> Sources<'a> {
    fn new(root: &'a Path) -> Self {
        Sources {
            root,
            read: HashMap::new(),
            held: 0,
        }
    }

    fn get(&mut self, rel: &str) -> Option<&Source> {
        if !self.read.contains_key(rel) {
            let source = Source::read(self.root, rel);
            let bytes = source.as_ref().map_or(0, |source| source.text.len());
            if self.held.saturating_add(bytes) > HELD_TEXT {
                self.read.clear();
                self.held = 0;
            }
            self.held += bytes;
            self.read.insert(rel.to_string(), source);
        }
        self.read.get(rel)?.as_ref()
    }

    /// Whether a path starts in the standard library, as `std::fs::read` does.
    /// Rust's `core` and `alloc` are also names of modules, so one that holds
    /// any of `all` is meant before the library.
    fn is_standard(&mut self, qualifier: &[String], from: &str, all: &[Candidate]) -> bool {
        let lang = self.get(from).map(|source| source.spec.name);
        match (lang, qualifier.first().map(String::as_str)) {
            (Some("rust" | "cpp"), Some("std")) => true,
            (Some("rust"), Some(library @ ("core" | "alloc"))) => {
                !all.iter().any(|c| is_under(c, library))
            }
            _ => false,
        }
    }

    /// What stands before the name of a call, on its line or the one above.
    fn link(&mut self, call: &Found) -> Link {
        let before = self.get(&call.path).and_then(|source| {
            let line = source.starts.get(call.site.line - 1)?;
            source.text.get(..line + call.site.column - 1)
        });
        let before = before.unwrap_or_default().trim_end();
        match before {
            // The end of a range, `0..len()`, or of a spread stands alone.
            _ if before.ends_with("..") => Link::Bare,
            _ if before.ends_with('.') || before.ends_with("->") => Link::Member,
            _ if before.ends_with("::") => Link::Path,
            _ => Link::Bare,
        }
    }

    /// Whether the name of a call is followed by a `!`.
    fn has_bang(&mut self, call: &Found) -> bool {
        let end = call.site.column - 1 + call.site.callee.len();
        self.get(&call.path)
            .and_then(|source| source.line(call.site.line).get(end..))
            .is_some_and(|rest| rest.starts_with('!'))
    }

    /// How a candidate stands. A file that is gone, or that changed so the
    /// declaration is no longer at its line, says nothing.
    fn standing(&mut self, candidate: &Candidate) -> Standing {
        self.get(candidate.path)
            .map(|source| source.standing(candidate.declaration))
            .unwrap_or_default()
    }

    fn gives_way(&mut self, candidate: &Candidate) -> bool {
        self.get(candidate.path)
            .is_some_and(|source| source.may_give_way(candidate.declaration))
            && self.standing(candidate).gives_way
    }

    /// Keeps the declarations a bare `load()` written in `within` can mean: those
    /// of the innermost declaration around it that holds any, then those at the
    /// top of a file. A method is one of them where a method is called without
    /// its object, as in Java, and not in Rust or Python.
    fn in_scope(
        &mut self,
        all: &mut Vec<Candidate>,
        within: Option<&Symbol>,
        family: Option<&'static str>,
    ) {
        let bare_methods = matches!(family, Some("c" | "java" | "csharp" | "ruby"));
        // Go writes a method as `Store::Load` and holds it in no node that stands for the type, so
        // its heritage is empty; it has no implicit receiver either, and a bare `Load()` there is
        // the function of the package and never the method of the type the call sits in.
        let methods_of_the_type = family != Some("go");
        let mut scope = methods_of_the_type
            .then(|| within.map(|within| within.name.as_str()))
            .flatten();
        while let Some(name) = scope {
            let found: Vec<Candidate> = all
                .iter()
                .copied()
                .filter(|c| is_member_of(&c.declaration.symbol, name))
                .filter(|c| bare_methods || self.standing(c).heritage.is_none())
                .collect();
            if !found.is_empty() {
                *all = found;
                return;
            }
            scope = name.rsplit_once("::").map(|(outer, _)| outer);
        }
        if !bare_methods || within.is_none_or(|within| !within.name.contains("::")) {
            narrow(all, |c| !c.declaration.symbol.name.contains("::"));
        }
    }

    /// Puts the constructors of a class in its place where `new Store(1)` can run
    /// no other code: in Java, C# and C++. A Kotlin or Scala class is a
    /// constructor itself, and so is a record.
    fn construct<'k>(&mut self, all: &mut Vec<Candidate<'k>>, pool: &[Candidate<'k>]) {
        let classes: Vec<Candidate> = all
            .iter()
            .copied()
            .filter(|c| matches!(c.declaration.symbol.kind.as_str(), "class" | "struct"))
            .collect();
        for class in classes {
            let lang = self.get(class.path).map(|source| source.spec.name);
            if !matches!(lang, Some("java" | "csharp" | "cpp")) {
                continue;
            }
            let name = class.declaration.symbol.name.as_str();
            let built: Vec<Candidate> = pool
                .iter()
                .copied()
                .filter(|c| {
                    let within = c.declaration.symbol.name.rsplit_once("::");
                    within.is_some_and(|(owner, _)| ends_in(owner, name) || ends_in(name, owner))
                })
                .filter(|c| belongs_to(c.path, class.path, lang))
                .filter(|c| c.declaration.symbol.kind == "fn" && !self.gives_way(c))
                .collect();
            if built.is_empty() {
                continue;
            }
            all.retain(|c| !same_place(c, &class));
            for one in built {
                if !all.iter().any(|c| same_place(c, &one)) {
                    all.push(one);
                }
            }
        }
    }

    /// Whether `other` answers `one`, which gives way: it is the code of the same
    /// function, or a method of a type that names the trait, the interface or the
    /// class `one` sits in.
    fn answers(&mut self, other: &Candidate, one: &Candidate) -> bool {
        if other.family != one.family {
            return false;
        }
        let (symbol, by) = (&one.declaration.symbol, &other.declaration.symbol);
        if is_same_function(&symbol.name, &by.name) {
            return !self.gives_way(other);
        }
        let Some(owner) = symbol.name.rsplit("::").nth(1) else {
            return false;
        };
        self.standing(one).heritage.is_some()
            && self
                .standing(other)
                .heritage
                .is_some_and(|heritage| has_word(&heritage, owner))
    }

    /// Leaves out of `all` the declarations with no code of their own that one of
    /// the others answers. When none has code, those of `pool` that answer them
    /// take their place, also through one in between, as a class that extends
    /// the one asked about and declares a method defined outside it.
    fn settle<'k>(&mut self, all: &mut Vec<Candidate<'k>>, pool: &[Candidate<'k>]) {
        if all.len() > SETTLED {
            return;
        }
        let (giving, coded): (Vec<Candidate>, Vec<Candidate>) =
            all.iter().copied().partition(|c| self.gives_way(c));
        if giving.is_empty() {
            return;
        }
        if !coded.is_empty() {
            let among = all.clone();
            all.retain(|one| {
                !self.gives_way(one)
                    || !among
                        .iter()
                        .any(|other| !same_place(other, one) && self.answers(other, one))
            });
            return;
        }
        if pool.len() > SETTLED {
            return;
        }
        let mut left: Vec<Candidate> = pool
            .iter()
            .copied()
            .filter(|c| !all.iter().any(|one| same_place(c, one)))
            .collect();
        let (mut asked, mut code) = (giving, Vec::new());
        while let Some(one) = asked.pop() {
            let (found, rest): (Vec<Candidate>, Vec<Candidate>) =
                left.into_iter().partition(|c| self.answers(c, &one));
            left = rest;
            for candidate in found {
                match self.gives_way(&candidate) {
                    true => asked.push(candidate),
                    false => code.push(candidate),
                }
            }
        }
        if !code.is_empty() {
            *all = code;
        }
    }

    /// The calls whose name sits within the lines of `declaration` in the file
    /// `rel`, in source order, those of a function nested in it included, each
    /// with the callee as the line wrote it. On its first and last line another
    /// declaration can sit beside it, whose calls are left out.
    fn calls_in(&mut self, rel: &str, declaration: &Declaration) -> Vec<(Found, String)> {
        let Some(source) = self.get(rel) else {
            return Vec::new();
        };
        let sites = source.sites();
        let from = sites.partition_point(|site| site.line < declaration.start_line);
        let to = sites.partition_point(|site| site.line <= declaration.end_line);
        let sites = sites.get(from..to).unwrap_or_default();
        let symbol = &declaration.symbol;
        let named = sites
            .iter()
            .any(|site| place_in(site, symbol) == Place::Inside);
        let edges = [declaration.start_line, declaration.end_line];
        sites
            .iter()
            .filter(|site| {
                !edges.contains(&site.line)
                    || match place_in(site, symbol) {
                        Place::Inside => true,
                        Place::Around => !named,
                        Place::Beside => false,
                    }
            })
            .map(|site| {
                let whole = source.line(site.line);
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

/// Whether two declarations name one function: by the whole name, or one by the
/// last parts of the other, as `Store::load` defined under `using namespace db`
/// is `db::Store::load`. A bare `load` is not `Store::load`.
fn is_same_function(a: &str, b: &str) -> bool {
    a == b || (a.contains("::") && b.contains("::")) && (ends_in(a, b) || ends_in(b, a))
}

/// Whether the last parts of `path` are `end`, or all of it is.
fn ends_in(path: &str, end: &str) -> bool {
    path.strip_suffix(end)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with("::"))
}

/// What makes two declarations of one name the same one.
fn place<'a>(c: &Candidate<'a>) -> (&'a str, usize, &'a str) {
    (c.path, c.declaration.start_line, &c.declaration.symbol.name)
}

fn same_place(a: &Candidate, b: &Candidate) -> bool {
    a.path == b.path && a.declaration == b.declaration
}

/// Whether a constructor written in `one` can be the one of a class written in `other`: the same
/// file, or the header and the source C++ splits a class over. Two packages that both declare a
/// `class A` are two classes, and the constructor of the one is none of the other.
fn belongs_to(one: &str, other: &str, lang: Option<&str>) -> bool {
    fn stem(path: &str) -> &str {
        let name = path.rsplit('/').next().unwrap_or(path);
        name.rsplit_once('.').map_or(name, |(stem, _)| stem)
    }
    one == other || lang == Some("cpp") && stem(one) == stem(other)
}

/// The most declarations of one name that are read to tell which of them have
/// code. A call that more of them answer leads to none in particular anyway.
const SETTLED: usize = 100;

/// Whether a declaration sits in one that `owner` names, whole or by its last
/// parts: `auth::Session::refresh` is a member of `Session`.
fn is_member_of(symbol: &Symbol, owner: &str) -> bool {
    symbol
        .name
        .rsplit_once("::")
        .is_some_and(|(within, _)| ends_in(within, owner))
}

/// What stands before the name of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Link {
    /// Nothing: `load()`.
    Bare,
    /// An object, which need not be a name: `a.b().load()`, `p->load()`.
    Member,
    /// A path: `Store::load()`.
    Path,
}

/// A call as it is looked up.
#[derive(Clone, Copy)]
struct Called<'a> {
    callee: &'a str,
    qualifier: &'a [String],
    /// The file the call is in.
    from: &'a str,
    /// The declaration the call is in.
    within: Option<&'a Symbol>,
    link: Link,
    /// It is written `callee!`, so in Rust it is a call of a macro.
    bang: bool,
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
    /// The names of the types and modules it declares.
    types: HashSet<&'a str>,
    /// Whether a name holds one declaration more than once, told on the first
    /// call of it.
    repeated: RefCell<HashMap<&'a str, bool>>,
}

impl<'a> Known<'a> {
    pub fn new(declared: impl Iterator<Item = (&'a str, &'a Declaration)>) -> Self {
        let mut by_leaf: HashMap<&str, Vec<Candidate>> = HashMap::new();
        // The declarations of a file come together, so its family is read once.
        let mut last: Option<(&str, Option<&'static str>)> = None;
        let mut types: HashSet<&str> = HashSet::new();
        for (path, declaration) in declared {
            let symbol = &declaration.symbol;
            if !symbol.is_heading() && symbol.kind != "fn" {
                types.insert(symbol.leaf());
            }
            if !is_callable(symbol) {
                continue;
            }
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
        Known {
            by_leaf,
            types,
            repeated: RefCell::default(),
        }
    }

    /// Whether the declarations of `leaf`, which are `all`, hold one of them
    /// twice. Looked for once and not at every call: a name such as `new` can
    /// have tens of thousands of declarations.
    fn repeats(&self, leaf: &'a str, all: &[Candidate<'a>]) -> bool {
        *self.repeated.borrow_mut().entry(leaf).or_insert_with(|| {
            let mut seen = HashSet::new();
            !all.iter().all(|c| seen.insert(place(c)))
        })
    }

    /// Whether `name`, written in the file `from`, is a type that neither the
    /// index nor that file declares or gives a name to.
    fn is_foreign_type(&self, sources: &mut Sources, name: &str, from: &str) -> bool {
        let Some(source) = sources.get(from) else {
            return false;
        };
        // `Vec` is a type; `T` may be a type parameter and `LOG` a constant.
        matches!(
            source.spec.name,
            "rust" | "java" | "kotlin" | "scala" | "csharp"
        ) && name.starts_with(char::is_uppercase)
            && name.contains(char::is_lowercase)
            && !self.types.contains(name)
            && !source.gives_name(name)
    }

    /// Where a call leads. Only what is written in the language of the file
    /// `from` the call is in, or in one that is called by name from it,
    /// answers, and in Rust a macro only a call with a `!`. A path of the standard
    /// library leads outside, and so does a type declared nowhere when more than
    /// one declaration has the name of the function. A qualifier, or the
    /// longest end of it that names something, narrows the declarations when
    /// some are named under it, or are functions of the file it names, as
    /// `config::load` is the `load` of `config.rs`; `self` and `this` are the
    /// type the call sits in, when that has the method; a name written alone is
    /// looked up in the scopes around it; otherwise the name alone decides, since
    /// the type of a receiver is not known. Of several that remain, those in
    /// `from` are kept when it holds any, and a declaration with no body gives
    /// way to the one with it, see [`Sources::settle`].
    fn resolve(&self, sources: &mut Sources, call: Called) -> Resolved {
        let Called {
            callee,
            qualifier,
            from,
            within,
            link,
            bang,
        } = call;
        let Some((&leaf, all)) = self.by_leaf.get_key_value(without_raw_prefix(callee)) else {
            return Resolved::External;
        };
        if sources.is_standard(qualifier, from, all) {
            return Resolved::External;
        }
        let family = match family_of(from) {
            // Go calls a C function as a member of the package `C`.
            Some("go") if matches!(qualifier, [package] if package == "C") => Some("c"),
            family => family,
        };
        let mut seen = self.repeats(leaf, all).then(HashSet::new);
        let mut all: Vec<Candidate> = all
            .iter()
            .copied()
            .filter(|c| c.family.is_none() || family.is_none() || c.family == family)
            .filter(|c| family != Some("rust") || bang == (c.declaration.symbol.kind == "macro"))
            // `Shape::Sq(1)` builds a variant; a bare `Ok(1)` is not one of `Status`.
            .filter(|c| {
                let symbol = &c.declaration.symbol;
                symbol.kind != "enum"
                    || family == Some("rust")
                        && qualifier
                            .last()
                            .is_some_and(|within| is_member_of(symbol, within))
            })
            .filter(|c| seen.as_mut().is_none_or(|seen| seen.insert(place(c))))
            .collect();
        let pool = all.clone();
        // In Rust `s.load()` is a method, never the `load` of a module.
        if link == Link::Member && family == Some("rust") {
            narrow(&mut all, |c| c.declaration.symbol.name.contains("::"));
        }
        let own_type = within
            .and_then(|within| within.name.rsplit_once("::"))
            .map(|(owner, _)| owner)
            .filter(|_| matches!(qualifier, [word] if word == "self" || word == "this"));
        if let Some(owner) = own_type {
            narrow(&mut all, |c| is_member_of(&c.declaration.symbol, owner));
        } else if !qualifier.is_empty() {
            // Of `crate::index::Index` a declaration may name `Index` alone, so the
            // qualifier is cut from its front until something sits in it.
            let owner = (0..qualifier.len())
                .map(|from| qualifier[from..].join("::"))
                .find(|owner| {
                    all.iter()
                        .any(|c| is_member_of(&c.declaration.symbol, owner))
                });
            match (owner, qualifier.last()) {
                (Some(owner), _) => {
                    all.retain(|c| is_member_of(&c.declaration.symbol, &owner));
                }
                (None, Some(name))
                    if all.len() > 1 && self.is_foreign_type(sources, name, from) =>
                {
                    return Resolved::External;
                }
                (None, Some(module)) => narrow(&mut all, |c| is_in_module(c, module)),
                (None, None) => {}
            }
        } else if link == Link::Bare && all.len() > 1 {
            sources.in_scope(&mut all, within, family);
        }
        if all.len() > 1 {
            narrow(&mut all, |c| c.path == from);
        }
        sources.construct(&mut all, &pool);
        sources.settle(&mut all, &pool);
        match all.as_slice() {
            [] => Resolved::External,
            [one] => Resolved::One((one.path.to_string(), one.declaration.clone())),
            many => Resolved::Many(many.len()),
        }
    }
}

/// Whether a declaration that sits in no other is at the top of the module
/// `name`: the file of that name, or the directory for `name/mod.rs` and its
/// like and for a Go package.
fn is_in_module(candidate: &Candidate, name: &str) -> bool {
    let path = Path::new(candidate.path);
    let is_named = |part: Option<&std::ffi::OsStr>| part.is_some_and(|part| part == name);
    let stem = path.file_stem();
    let by_directory = candidate.family == Some("go")
        || stem.is_some_and(|stem| stem == "mod" || stem == "index" || stem == "__init__");
    let by_file = candidate.family != Some("go") && is_named(stem);
    !candidate.declaration.symbol.name.contains("::")
        && (by_file || by_directory && is_named(path.parent().and_then(Path::file_name)))
}

/// Whether a declaration is in the module `name` or in one inside it, by the
/// files and directories of its path or by its own name.
fn is_under(candidate: &Candidate, name: &str) -> bool {
    let path = Path::new(candidate.path).with_extension("");
    path.iter().any(|part| part == name)
        || candidate
            .declaration
            .symbol
            .name
            .split("::")
            .any(|part| part == name)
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
    let mut seen = HashSet::new();
    seen.insert((start.0.clone(), start.1.start_line, start.1.symbol.clone()));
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
    seen: &mut HashSet<(String, usize, Symbol)>,
    out: &mut Tree,
    kept: &mut usize,
) {
    for (found, written) in sources.calls_in(&from.0, &from.1) {
        let call = Called {
            callee: &found.site.callee,
            qualifier: &found.site.qualifier,
            from: &found.path,
            within: found.site.enclosing.as_ref(),
            link: sources.link(&found),
            bang: sources.has_bang(&found),
        };
        let resolved = known.resolve(sources, call);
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
            && seen.insert((
                target.0.clone(),
                target.1.start_line,
                target.1.symbol.clone(),
            ))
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

    /// Where a call leads in files that are not there, so by the index alone.
    fn resolve(index: &Known, callee: &str, qualifier: &[String], from: &str) -> Resolved {
        let mut sources = Sources::new(Path::new("no such directory"));
        let call = Called {
            callee,
            qualifier,
            from,
            within: None,
            link: Link::Bare,
            bang: false,
        };
        index.resolve(&mut sources, call)
    }

    /// What is chosen in files that are not there, so by the index alone.
    fn chosen(name: &str, found: Vec<Declared>) -> Result<Option<Declared>> {
        choose(Path::new("no such directory"), name, found)
    }

    #[test]
    fn a_function_is_chosen_over_the_type_and_impl_of_its_name() {
        let found = known(&[
            ("a.rs", declaration("struct", "load", 1, 3)),
            ("a.rs", declaration("fn", "Index::load", 5, 9)),
        ]);
        let (path, d) = chosen("load", found).unwrap().unwrap();
        assert_eq!((path.as_str(), d.start_line), ("a.rs", 5));
    }

    #[test]
    fn the_one_impl_block_of_a_type_is_chosen_over_the_type() {
        let mut found = known(&[
            ("a.rs", declaration("struct", "Session", 1, 3)),
            ("a.rs", declaration("impl", "Session", 5, 9)),
        ]);
        let (_, d) = chosen("Session", found.clone()).unwrap().unwrap();
        assert_eq!((d.symbol.kind.as_str(), d.start_line), ("impl", 5));
        found.push(("b.rs".into(), declaration("impl", "Session", 1, 4)));
        assert!(chosen("Session", found.clone()).is_err(), "two impl blocks");
        found.pop();
        found.push(("b.rs".into(), declaration("struct", "web::Session", 1, 4)));
        assert!(chosen("Session", found).is_err(), "two types");
    }

    #[test]
    fn nothing_found_is_no_choice_and_two_functions_are_refused_with_their_places() {
        assert!(chosen("x", Vec::new()).unwrap().is_none());
        let found = known(&[
            ("a.rs", declaration("fn", "A::load", 1, 3)),
            ("b.rs", declaration("fn", "B::load", 4, 6)),
        ]);
        let err = chosen("load", found).unwrap_err().to_string();
        assert!(err.contains("declared 2 times"), "{err}");
        assert!(err.contains("a.rs:1  fn A::load"), "{err}");
        assert!(err.contains("b.rs:4  fn B::load"), "{err}");
    }

    #[test]
    fn a_refusal_advises_only_what_tells_the_declarations_apart() {
        let refused = |name: &str, list: &[(&'static str, Declaration)]| -> String {
            let err = chosen(name, known(list)).unwrap_err().to_string();
            err.lines().next().unwrap().to_string()
        };
        assert_eq!(
            refused(
                "load",
                &[
                    ("a.rs", declaration("fn", "A::load", 1, 3)),
                    ("b.rs", declaration("fn", "B::load", 4, 6)),
                ]
            ),
            "'load' is declared 2 times; say which with its qualifier, as A::load, or give the file it is in as the path, as a.rs:"
        );
        assert_eq!(
            refused(
                "load",
                &[
                    ("a.rs", declaration("fn", "load", 1, 3)),
                    ("a.rs", declaration("fn", "B::load", 4, 6)),
                ]
            ),
            "'load' is declared 2 times; say which with its qualifier, as B::load:"
        );
        assert_eq!(
            refused(
                "A::load",
                &[
                    ("a.java", declaration("fn", "A::load", 1, 3)),
                    ("a.java", declaration("fn", "A::load", 4, 6)),
                ]
            ),
            "'A::load' is declared 2 times; neither a qualifier nor a path tells them apart:"
        );
        let blocks = [
            ("a.rs", declaration("impl", "A", 1, 3)),
            ("a.rs", declaration("impl", "A", 4, 6)),
        ];
        let err = refused("A", &blocks);
        assert!(
            err.ends_with("ask for a function in one, as A::new:"),
            "{err}"
        );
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
        assert_eq!(resolve(&index, "nowhere", &[], "z.rs"), Resolved::External);
        assert_eq!(resolve(&index, "load", &[], "z.rs"), Resolved::Many(2));
        assert_eq!(
            resolve(&index, "load", &q(&["x"]), "z.rs"),
            Resolved::Many(2)
        );
        let Resolved::One((path, d)) = resolve(&index, "load", &q(&["B"]), "z.rs") else {
            panic!("B::load is one declaration");
        };
        assert_eq!((path.as_str(), d.start_line), ("b.rs", 4));
        assert_eq!(resolve(&index, "solo", &[], "z.rs").candidates(), 1);
        assert_eq!(resolve(&index, "r#solo", &[], "z.rs").candidates(), 1);
        assert_eq!(
            resolve(&index, "r#load", &q(&["B"]), "z.rs").candidates(),
            1
        );
        assert_eq!(resolve(&index, "B", &[], "z.rs"), Resolved::External);
        let Resolved::One((path, _)) = resolve(&index, "load", &[], "a.rs") else {
            panic!("a call in a.rs reads the load in a.rs");
        };
        assert_eq!(path, "a.rs");
    }

    #[test]
    fn a_long_qualifier_narrows_by_the_longest_end_of_it_that_names_something() {
        let all = [
            ("a.rs", declaration("fn", "Index::load", 1, 3)),
            ("b.rs", declaration("fn", "Store::load", 4, 6)),
            ("c.rs", declaration("fn", "old::Store::load", 4, 6)),
        ];
        let index = Known::new(all.iter().map(|(p, d)| (*p, d)));
        let leads = |path: &[&str]| {
            let qualifier: Vec<String> = path.iter().map(|s| s.to_string()).collect();
            resolve(&index, "load", &qualifier, "z.rs")
        };
        let to = |path: &str, at: usize| Resolved::One((path.to_string(), all[at].1.clone()));
        assert_eq!(leads(&["crate", "index", "Index"]), to("a.rs", 0));
        assert_eq!(leads(&["crate", "old", "Store"]), to("c.rs", 2));
        assert_eq!(leads(&["crate", "Store"]), Resolved::Many(2));
        assert_eq!(leads(&["crate", "other"]), Resolved::Many(3));
    }

    #[test]
    fn a_declaration_held_twice_is_one_place_at_every_call() {
        let load = ("a.rs", declaration("fn", "load", 1, 3));
        let save = ("a.rs", declaration("fn", "save", 4, 6));
        let all = [load.clone(), save, load.clone()];
        let index = Known::new(all.iter().map(|(p, d)| (*p, d)));
        let to = Resolved::One((load.0.to_string(), load.1));
        for _ in 0..2 {
            assert_eq!(resolve(&index, "load", &[], "z.rs"), to);
        }
    }

    #[test]
    fn a_call_through_a_module_leads_to_the_function_of_its_file() {
        let all = [
            ("src/config.rs", declaration("fn", "load", 1, 3)),
            ("src/store/mod.rs", declaration("fn", "load", 1, 3)),
            ("src/store/disk.rs", declaration("fn", "load", 1, 3)),
            ("src/cache.rs", declaration("fn", "Cache::load", 1, 3)),
            ("src/index.rs", declaration("fn", "load", 1, 3)),
            ("pkg/auth/token.go", declaration("fn", "Load", 1, 3)),
            ("pkg/token/auth.go", declaration("fn", "Load", 1, 3)),
        ];
        let index = Known::new(all.iter().map(|(p, d)| (*p, d)));
        let leads = |name: &str, path: &[&str], from: &str| {
            let qualifier: Vec<String> = path.iter().map(|s| s.to_string()).collect();
            resolve(&index, name, &qualifier, from)
        };
        let to = |at: usize| Resolved::One((all[at].0.to_string(), all[at].1.clone()));
        assert_eq!(leads("load", &["crate", "config"], "z.rs"), to(0));
        assert_eq!(leads("load", &["store"], "z.rs"), to(1));
        assert_eq!(leads("Load", &["auth"], "z.go"), to(5));
        assert_eq!(leads("load", &["index"], "z.rs"), to(4));
        // A method is no function of its file, and `cache` may be a value.
        assert_eq!(leads("load", &["cache"], "z.rs"), Resolved::Many(5));
        // The module is told before the file the call is in.
        assert_eq!(leads("load", &["config"], "src/store/mod.rs"), to(0));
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
        let leads = |name: &str, from: &str| resolve(&index, name, &[], from).candidates();
        assert_eq!(leads("build", "z.rs"), 1);
        assert_eq!(leads("build", "z.py"), 0);
        assert_eq!(leads("parse", "z.rs"), 0);
        assert_eq!(leads("crc", "z.cpp"), 1);
        assert_eq!(leads("crc", "z.go"), 0);
        let package = ["C".to_string()];
        assert_eq!(resolve(&index, "crc", &package, "z.go").candidates(), 1);
        // The path of a script with no extension does not say its language.
        assert_eq!(leads("deploy", "z.sh"), 1);
        assert_eq!(leads("build", "tool"), 1);
    }

    /// The declarations the index holds of `files`, as the chunker cuts them.
    #[cfg(feature = "treesitter")]
    fn indexed(files: &[(&str, &str)]) -> (crate::testutil::TempDir, Vec<Declared>) {
        let dir = crate::testutil::TempDir::new();
        let mut all = Vec::new();
        for (path, text) in files {
            dir.write(path, text);
            let spec = crate::lang::detect_text(Path::new(path), text).unwrap();
            let chunks = crate::semantic::chunk(text, &spec, 100, 0).unwrap();
            let declared = chunks.into_iter().flat_map(|chunk| chunk.declarations);
            all.extend(declared.map(|d| (path.to_string(), d)));
        }
        (dir, all)
    }

    /// Where the calls inside the longest declaration of `files` named `name` lead, one
    /// `callee -> where` for each: `path:line`, a count or `external`.
    #[cfg(feature = "treesitter")]
    fn leads(files: &[(&str, &str)], name: &str) -> Vec<String> {
        let (dir, all) = indexed(files);
        let named = all.iter().filter(|(_, d)| d.symbol.name == name);
        let start = named
            .max_by_key(|(_, d)| d.end_line - d.start_line)
            .unwrap();
        let known = Known::new(all.iter().map(|(p, d)| (p.as_str(), d)));
        let walk = Walk {
            depth: 1,
            only: Only::All,
        };
        tree(dir.path(), &known, start, walk)
            .calls
            .iter()
            .map(|call| {
                let to = match &call.resolved {
                    Resolved::External => "external".to_string(),
                    Resolved::One((path, d)) => format!("{path}:{}", d.start_line),
                    Resolved::Many(n) => n.to_string(),
                };
                format!("{} -> {to}", call.written)
            })
            .collect()
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn the_declaration_with_the_code_is_chosen_over_those_with_none() {
        let files = [
            ("f.h", "int top(int a);\n"),
            (
                "f.c",
                "int in(void);\nint top(int a) {\n  return in();\n}\n",
            ),
            (
                "a.cpp",
                "class A {\n  void f();\n};\nvoid A::f() {\n  g();\n}\n",
            ),
            (
                "o.ts",
                "function over(a: string): void;\nfunction over(a: any) {\n  g(a);\n}\n",
            ),
            (
                "p.py",
                "@overload\ndef ov(a: int): ...\ndef ov(a):\n    g()\n\n\
                 class P:\n    @property\n    def v(self):\n        return g()\n    \
                 @v.setter\n    def v(self, x):\n        h(x)\n",
            ),
            (
                "r.rs",
                "fn both() {\n    a();\n}\nfn both() {\n    b();\n}\n",
            ),
            ("s.rs", "extern \"C\" {\n    fn top(a: i32);\n}\n"),
        ];
        let (dir, all) = indexed(&files);
        let pick = |name: &str, path: &str| -> Result<usize> {
            let found = all
                .iter()
                .filter(|(at, d)| d.symbol.is_named(name) && at.starts_with(path))
                .cloned()
                .collect();
            Ok(choose(dir.path(), name, found)?.unwrap().1.start_line)
        };
        assert_eq!(pick("top", "f.").unwrap(), 2);
        assert_eq!(pick("A::f", "").unwrap(), 4);
        assert_eq!(pick("over", "").unwrap(), 2);
        assert_eq!(pick("ov", "").unwrap(), 3);
        assert_eq!(pick("P::v", "").unwrap(), 8);
        assert!(pick("both", "").is_err());
        assert!(pick("top", "").is_err(), "one in C and one in Rust");

        // What a file no longer shows is not told, so the name stays refused.
        std::fs::write(dir.path().join("o.ts"), "\n\n\n").unwrap();
        assert!(pick("over", "").is_err(), "a file changed since the index");
        std::fs::remove_file(dir.path().join("f.h")).unwrap();
        assert!(pick("top", "f.").is_err(), "a file that is gone");
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_call_leads_to_the_definition_and_not_to_the_prototype_of_a_function() {
        let header = "int top(int a);\nint gone(int a);\nint twice(int a);\n\
                      static inline int up(int a) { return top(a); }\n";
        let source = "#include \"f.h\"\nstatic int in(int a);\n\
                      int top(int a) {\n    return in(a);\n}\n\
                      static int in(int a) {\n    return a;\n}\n";
        let main = "int main(void) {\n    top(1);\n    gone(1);\n    twice(1);\n}\n";
        let files = [
            ("f.c", source),
            ("f.h", header),
            ("main.c", main),
            ("a.c", "int twice(int a) { return a; }\n"),
            ("b.c", "int twice(int a) { return a + a; }\n"),
        ];
        assert_eq!(
            leads(&files, "main"),
            ["top -> f.c:3", "gone -> f.h:2", "twice -> 2"]
        );
        // From the header that holds the prototype, and past the one above it in the file.
        assert_eq!(leads(&files, "up"), ["top -> f.c:3"]);
        assert_eq!(leads(&files, "top"), ["in -> f.c:6"]);
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_member_function_leads_to_its_definition_outside_the_class() {
        let header = "namespace db {\nclass Store {\n  void load();\n  void idle();\n};\n}\n";
        let source = "using namespace db;\nvoid Store::load() {\n  this->idle();\n}\n\
                      void Store::idle() {\n}\nvoid idle() {\n}\n";
        assert_eq!(
            leads(&[("s.hpp", header), ("s.cpp", source)], "Store::load"),
            ["this->idle -> s.cpp:5"]
        );
        let one = "class A {\n  void f();\n  void g();\n};\nvoid A::f() {\n  A::g();\n}\n\
                   void A::g() {\n}\n";
        let (_, all) = indexed(&[("a.cpp", one)]);
        assert_eq!(
            all.iter().filter(|(_, d)| d.symbol.name == "A::g").count(),
            2
        );
        let other = ("b.cpp", "void run(A a) {\n  a.g();\n}\n");
        assert_eq!(leads(&[("a.cpp", one), other], "run"), ["a.g -> a.cpp:8"]);
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_call_leads_to_the_implementation_and_not_to_an_overload_signature() {
        let text = "export function over(a: string): void;\nexport function over(a: {\n  \
                    b: number;\n}): void;\nexport function over(a: any) {\n  console.log(a);\n}\n\
                    export class S {\n  go(a: string): void;\n  go(a: any) {\n    over(a);\n  }\n}\n\
                    export function main(s: S) {\n  over(1);\n  s.go(1);\n}\n";
        assert_eq!(
            leads(&[("o.ts", text)], "main"),
            ["over -> o.ts:5", "s.go -> o.ts:10"]
        );
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_python_call_leads_past_the_overloads_the_stubs_and_the_abstract_method() {
        let text = "import typing\n@typing.overload\ndef over(a: int): ...\n@overload\n\
                    def over(a: str): ...\ndef over(a):\n    pass\n\n\
                    class Tr:\n    @abstractmethod\n    def go(self):\n        pass\n\n\
                    class P(Tr):\n    @cached\n    def go(self):\n        pass\n\n\
                    def main(t):\n    over(1)\n    t.go()\n    typed()\n";
        let files = [
            ("a.py", text),
            ("t.pyi", "def typed() -> None: ...\n"),
            ("t.py", "def typed():\n    pass\n"),
        ];
        assert_eq!(
            leads(&files, "main"),
            ["over -> a.py:6", "t.go -> a.py:16", "typed -> t.py:1"]
        );
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_call_of_a_macro_leads_to_it_and_in_rust_only_with_its_bang() {
        let rust = "macro_rules! mk {\n    ($x:expr) => { $x };\n}\nfn info() {}\n\
                    fn main() {\n    mk!(1);\n    info!(\"x\");\n    info();\n    mk(2);\n}\n";
        assert_eq!(
            leads(&[("a.rs", rust)], "main"),
            [
                "mk -> a.rs:1",
                "info -> external",
                "info -> a.rs:4",
                "mk -> external"
            ]
        );
        let c = "#define TWICE(x) ((x) * 2)\nint main(void) {\n  return TWICE(1);\n}\n";
        assert_eq!(leads(&[("a.c", c)], "main"), ["TWICE -> a.c:1"]);
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn building_an_enum_variant_leads_to_it_when_the_enum_is_named() {
        let text = "pub enum Shape {\n    Sq(u32),\n    Ok(u32),\n}\nimpl Shape {\n    \
                    fn all() {\n        Shape::Sq(1);\n        Self::Sq(1);\n        \
                    crate::Shape::Sq(1);\n        Ok(1);\n        Other::Sq(1);\n        \
                    Shape(1);\n    }\n}\n";
        assert_eq!(
            leads(&[("a.rs", text)], "Shape::all"),
            [
                "Shape::Sq -> a.rs:2",
                "Self::Sq -> a.rs:2",
                "crate::Shape::Sq -> a.rs:2",
                "Ok -> external",
                "Other::Sq -> external",
                "Shape -> external",
            ]
        );
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn declarations_on_one_line_each_list_their_own_calls() {
        let text = "fn a() { b(); } fn b() { c(); } fn c() {} fn d() {\n    x();\n} fn e() { y(); }\n\
                    impl S { fn f() { x(); } } impl T { fn f() { y(); } }\n\
                    mod m { fn g() { x(); fn h() { y(); } } }\n";
        let (dir, all) = indexed(&[("a.rs", text)]);
        let known = Known::new(all.iter().map(|(p, d)| (p.as_str(), d)));
        let written = |name: &str, depth: usize| -> Vec<String> {
            let start = all.iter().find(|(_, d)| d.symbol.name == name).unwrap();
            let only = Only::All;
            let tree = tree(dir.path(), &known, start, Walk { depth, only });
            tree.calls.into_iter().map(|call| call.written).collect()
        };
        assert_eq!(written("a", 1), ["b"]);
        assert_eq!(written("a", 3), ["b", "c"], "b on the same line is opened");
        assert!(written("c", 1).is_empty());
        assert_eq!(written("d", 1), ["x"]);
        assert_eq!(written("e", 1), ["y"]);
        assert_eq!(written("S::f", 1), ["x"]);
        assert_eq!(written("T::f", 1), ["y"]);
        assert_eq!(written("m::g", 1), ["x", "y"]);
        assert_eq!(written("m", 1), ["x", "y"]);
        let to = |callee: &str| resolve(&known, callee, &[], "b.rs").candidates();
        assert_eq!((to("f"), to("a")), (2, 1));
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_call_of_a_type_the_index_does_not_declare_is_external() {
        let rust = "use lib::Far as Near;\nstruct Disk;\nimpl Disk {\n    fn new() {}\n    \
                    fn read() {}\n}\nstruct Tape;\nimpl Tape {\n    fn new() {}\n}\nfn run<Kind: Make, T: Make>() {\n    Vec::new();\n    \
                    std::fs::read(p);\n    Disk::new();\n    Near::new();\n    \
                    Kind::new();\n    T::new();\n    lib::new();\n}\n";
        assert_eq!(
            leads(&[("a.rs", rust)], "run"),
            [
                "Vec::new -> external",
                "std::fs::read -> external",
                "Disk::new -> a.rs:4",
                "Near::new -> 2",
                "Kind::new -> 2",
                "T::new -> 2",
                "lib::new -> 2",
            ]
        );
        let own = "use crate::core;\nfn run() {\n    core::load();\n    core::disk::read();\n    \
                   core::mem::swap();\n    alloc::load();\n}\n";
        let files = [
            ("src/a.rs", own),
            ("src/core/mod.rs", "pub fn load() {}\n"),
            ("src/core/disk.rs", "pub fn read() {}\n"),
            ("src/b.rs", "pub fn swap() {}\n"),
        ];
        assert_eq!(
            leads(&files, "run"),
            [
                "core::load -> src/core/mod.rs:1",
                "core::disk::read -> src/core/disk.rs:1",
                "core::mem::swap -> external",
                "alloc::load -> external",
            ],
            "a module of the repository named as a part of the library"
        );
        let java = "class A {\n  int max(int a) { return a; }\n  void run() {\n    \
                    Math.max(1, 2);\n    LOG.max(1);\n  }\n}\n\
                    class B {\n  int max(int a) { return a; }\n}\n";
        assert_eq!(
            leads(&[("A.java", java)], "A::run"),
            ["Math.max -> external", "LOG.max -> 2"]
        );
        let cpp = "void move(int a) {}\nvoid run(int a) {\n  std::move(a);\n  move(a);\n}\n";
        assert_eq!(
            leads(&[("a.cpp", cpp)], "run"),
            ["std::move -> external", "move -> a.cpp:1"]
        );
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn building_a_class_leads_to_its_constructor_when_it_has_one() {
        let java = "class A {\n  A(int x) {\n    init();\n  }\n}\nclass B {}\nclass C {\n  \
                    C() {}\n  C(int x) {}\n}\nclass M {\n  void run() {\n    new A(1);\n    \
                    new B();\n    new C();\n  }\n}\n";
        assert_eq!(
            leads(&[("M.java", java)], "M::run"),
            ["A -> M.java:2", "B -> M.java:6", "C -> 2"]
        );
        let cs = "class A\n{\n    public A() { Init(); }\n}\nclass M\n{\n    \
                  void run() { new A(); }\n}\n";
        assert_eq!(leads(&[("M.cs", cs)], "M::run"), ["A -> M.cs:3"]);
        let files = [
            ("a.hpp", "class A {\n public:\n  A(int x);\n};\n"),
            ("a.cpp", "#include \"a.hpp\"\nA::A(int x) {\n  init();\n}\n"),
            ("m.cpp", "void run() {\n  auto a = new A(1);\n}\n"),
        ];
        assert_eq!(leads(&files, "run"), ["A -> a.cpp:2"]);
        let kotlin = "class A(val x: Int) {\n    constructor() : this(1) {\n    }\n}\n\
                      fun run() {\n    A(1)\n}\n";
        assert_eq!(leads(&[("a.kt", kotlin)], "run"), ["A -> a.kt:1"]);
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn building_one_of_two_classes_of_a_name_leads_nowhere_in_particular() {
        let files = [
            (
                "p/A.java",
                "package p;\nclass A {\n  A(int x) {\n    init();\n  }\n}\n",
            ),
            ("q/A.java", "package q;\nclass A {\n}\n"),
            (
                "M.java",
                "class M {\n  void run() {\n    new A(1);\n  }\n}\n",
            ),
        ];
        assert_eq!(leads(&files, "M::run"), ["A -> 2"]);
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_bare_name_is_looked_up_in_the_scopes_around_the_call() {
        let rust = "struct S;\nimpl S {\n    fn load() {}\n    fn run() {\n        load();\n    }\n}\n\
                    fn load() {}\nmod inner {\n    fn load() {}\n    fn go() {\n        \
                    load();\n    }\n}\n";
        assert_eq!(leads(&[("a.rs", rust)], "S::run"), ["load -> a.rs:8"]);
        assert_eq!(leads(&[("a.rs", rust)], "inner::go"), ["load -> a.rs:10"]);
        // The method in the file of the call is no match for the function in another one.
        let user = "struct T;\nimpl T {\n    fn load() {}\n}\nfn top() {\n    load();\n}\n";
        assert_eq!(
            leads(&[("b.rs", user), ("a.rs", rust)], "top"),
            ["load -> a.rs:8"]
        );
        // A name after a call or on an object is a method, whatever the line it is on.
        let method = "fn load() {}\nimpl S {\n    fn load(&self) {}\n}\nfn top(s: S) {\n    \
                      s.load();\n    s.get().load();\n    s.get()\n        .load();\n    \
                      (0..load());\n}\n";
        assert_eq!(
            leads(&[("a.rs", method)], "top"),
            [
                "s.load -> a.rs:3",
                "s.get -> external",
                "load -> a.rs:3",
                "s.get -> external",
                "load -> a.rs:3",
                "load -> a.rs:1"
            ]
        );
        let python = "def outer():\n    def load():\n        pass\n    load()\n\n\
                      class A:\n    def load(self):\n        pass\n    def f(self):\n        \
                      load()\n\ndef load():\n    pass\n";
        let nested = leads(&[("a.py", python)], "outer");
        assert_eq!(nested, ["load -> a.py:2"]);
        assert_eq!(leads(&[("a.py", python)], "A::f"), ["load -> a.py:12"]);
        let java = "class A {\n  void load() {}\n  void f() {\n    load();\n  }\n}\n\
                    class B {\n  void load() {}\n}\n";
        assert_eq!(leads(&[("A.java", java)], "A::f"), ["load -> A.java:2"]);
        let cpp = "void load() {}\nclass A {\n  void load() {}\n  void f() {\n    load();\n  }\n};\n\
                   void g() {\n  load();\n}\n";
        assert_eq!(leads(&[("a.cpp", cpp)], "A::f"), ["load -> a.cpp:3"]);
        assert_eq!(leads(&[("a.cpp", cpp)], "g"), ["load -> a.cpp:1"]);
        // Go has no implicit receiver: the method of the receiver type is no answer to `Load()`.
        let go = "package main\n\ntype Store struct{}\n\nfunc (s Store) Load() {}\n\n\
                  func Load() {}\n\nfunc (s Store) Save() {\n\tLoad()\n}\n";
        assert_eq!(leads(&[("a.go", go)], "Store::Save"), ["Load -> a.go:7"]);
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_call_on_the_own_type_leads_to_its_method_when_it_has_one() {
        const CASES: &[(&str, &str, &str)] = &[
            (
                "a.rs",
                "impl A {\n    fn f(&self) {\n        self.g();\n        self.h();\n    }\n    \
                 fn g(&self) {}\n}\nimpl B {\n    fn g(&self) {}\n    fn h(&self) {}\n}\n\
                 impl C {\n    fn h(&self) {}\n}\n",
                "a.rs:6",
            ),
            (
                "a.php",
                "<?php\nclass A {\n    function f() {\n        $this->g();\n        $this->h();\n    }\n    \
                 function g() {}\n}\nclass B {\n    function g() {}\n    function h() {}\n}\n\
                 class C {\n    function h() {}\n}\n",
                "a.php:7",
            ),
            (
                "a.rb",
                "class A\n  def f\n    self.g\n    self.h\n  end\n  def g\n  end\nend\n\
                 class B\n  def g\n  end\n  def h\n  end\nend\nclass C\n  def h\n  end\nend\n",
                "a.rb:6",
            ),
            (
                "a.cpp",
                "class A {\n  void f();\n  void g();\n};\nvoid A::f() {\n  this->g();\n  \
                 this->h();\n}\nvoid A::g() {\n}\nclass B {\n  void g() {}\n  void h() {}\n};\n\
                 class C {\n  void h() {}\n};\n",
                "a.cpp:9",
            ),
        ];
        for (path, text, own) in CASES {
            let calls = leads(&[(path, text)], "A::f");
            let to: Vec<&str> = calls
                .iter()
                .map(|call| call.split(" -> ").nth(1).unwrap())
                .collect();
            assert_eq!(to, [*own, "2"], "{path}: {calls:?}");
        }
    }

    /// In each language: a call through the abstract type leads to the one type
    /// that implements it, two of them are counted without it, and a method of
    /// a type that does not name it is no implementation.
    #[cfg(feature = "treesitter")]
    #[test]
    fn a_call_through_a_trait_or_an_interface_leads_to_what_implements_it() {
        const CASES: &[(&str, &str, &str, &str, &str)] = &[
            (
                "rs",
                "trait Tr {\n    fn go(&self);\n}\nfn run(t: &dyn Tr) {\n    t.go();\n}\n",
                "impl Tr for P {\n    fn go(&self) {\n    }\n}\n",
                "impl crate::Tr for Q {\n    fn go(&self) {}\n}\n",
                "impl Other {\n    fn go(&self) {\n    }\n}\n",
            ),
            (
                "ts",
                "interface Tr {\n  go(): void;\n}\nfunction run(t: Tr) {\n  t.go();\n}\n",
                "class P implements Tr {\n  go() {\n  }\n}\n",
                "class Q extends Base implements Tr {\n  go() {}\n}\n",
                "class Other {\n  go() {\n  }\n}\n",
            ),
            (
                "java",
                "interface Tr {\n  void go();\n}\nclass M {\n  void run(Tr t) {\n    t.go();\n  }\n}\n",
                "class P implements Tr {\n  public void go() {\n  }\n}\n",
                "enum Q implements Tr {\n  A;\n  public void go() {}\n}\n",
                "class Other {\n  void go() {\n  }\n}\n",
            ),
            (
                "cs",
                "interface Tr\n{\n    void Go();\n}\nclass M\n{\n    void run(Tr t)\n    {\n        t.Go();\n    }\n}\n",
                "class P : Tr\n{\n    public void Go()\n    {\n    }\n}\n",
                "class Q : Base, Tr\n{\n    public void Go() => X();\n}\n",
                "class Other\n{\n    public void Go()\n    {\n    }\n}\n",
            ),
            (
                "kt",
                "interface Tr {\n    fun go()\n}\nfun run(t: Tr) {\n    t.go()\n}\n",
                "class P : Tr {\n    override fun go() {\n    }\n}\n",
                "object Q : Tr {\n    override fun go() = x()\n}\n",
                "class Other {\n    fun go() {\n    }\n}\n",
            ),
            (
                "php",
                "<?php\ninterface Tr {\n    function go();\n}\nfunction run($t) {\n    $t->go();\n}\n",
                "<?php\nclass P implements Tr {\n    function go() {\n    }\n}\n",
                "<?php\nclass Q extends B implements Tr {\n    function go() {}\n}\n",
                "<?php\nclass Other {\n    function go() {\n    }\n}\n",
            ),
            (
                "scala",
                "trait Tr {\n  def go(): Unit\n}\nobject M {\n  def run(t: Tr) = {\n    t.go()\n  }\n}\n",
                "class P extends Tr {\n  def go(): Unit = {\n  }\n}\n",
                "class Q extends B with Tr {\n  def go(): Unit = x()\n}\n",
                "class Other {\n  def go(): Unit = {\n  }\n}\n",
            ),
            (
                "cpp",
                "class Tr {\n  virtual void go() = 0;\n};\nvoid run(Tr *t) {\n  t->go();\n}\n",
                "class P : public Tr {\n  void go();\n};\nvoid P::go() {\n}\n",
                "class Q : public Tr {\n  void go() override {}\n};\n",
                "class Other {\n  void go() {\n  }\n};\n",
            ),
        ];
        for (ext, user, first, second, other) in CASES {
            let names: Vec<String> = ["a", "p", "q", "z"]
                .iter()
                .map(|name| format!("{name}.{ext}"))
                .collect();
            let all = [
                (names[0].as_str(), *user),
                (names[1].as_str(), *first),
                (names[2].as_str(), *second),
                (names[3].as_str(), *other),
            ];
            let run = match *ext {
                "java" | "cs" | "scala" => "M::run",
                _ => "run",
            };
            let to = |files: &[(&str, &str)]| -> String {
                let calls = leads(files, run);
                assert_eq!(calls.len(), 1, "{ext}: {calls:?}");
                calls[0].split(" -> ").nth(1).unwrap().to_string()
            };
            let place = to(&all[..2]);
            assert!(place.starts_with("p."), "{ext}: {place}");
            assert_eq!(to(&all[..3]), "2", "{ext}");
            // `Other` does not name the type, so the call still reads its own file's method.
            let apart = to(&[all[0], all[3]]);
            assert!(apart.starts_with("a."), "{ext}: {apart}");
        }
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
