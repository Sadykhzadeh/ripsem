//! Call sites in source text, read from the tree-sitter grammars the chunker
//! already links. A call is a node the grammar gives call syntax: `f(x)`,
//! `a.b()`, `pkg::f()`, `new X()`, a Rust macro invocation. A name inside a
//! string or a comment is no node of that kind, so it is never a call.

use std::collections::HashMap;
use std::rc::Rc;

use tree_sitter::Node;

use crate::lang::LangSpec;
use crate::symbol::{self, Symbol};

/// One place the code calls a function or a method, named by its callee.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSite {
    /// The last segment of the callee's name: `load` for `Index::load`.
    pub callee: String,
    /// The segments written before the name: `["Index"]` for `Index::load`,
    /// `["self"]` for `self.load()`. Empty when the receiver is not a name,
    /// as in `a.b().c()`, or when there is none.
    pub qualifier: Vec<String>,
    /// 1-based line and byte column of the callee's name.
    pub line: usize,
    pub column: usize,
    /// A Bash script named by its file name, as `run.sh` in `./x/run.sh`: the
    /// callee is the last part after a dot and the qualifier the parts before it.
    pub file_name: bool,
    /// The innermost declaration the call sits in, qualified by the ones around
    /// it (`fn Index::load`).
    pub enclosing: Option<Symbol>,
}

/// Replaces the keyword a call uses for the type it sits in by that type, so a
/// call on `Self` inside `impl Store` is a call of `Store`, as `Store::load`
/// names it. Rust's `Self`, PHP's `self` and `static`, and the `cls` of a Python
/// method name the innermost enclosing type, which `owner` holds; a function
/// nested in a method keeps the type of the method, and one at module level has
/// none, so the keyword stays. A call on `self` in Python and on `this` in
/// JavaScript, TypeScript, Java, C#, Kotlin, Scala, PHP and C++ is a call of the type too.
/// So is one on `self` and `self.class` in Ruby. `self::` is left alone in Rust, which names the
/// current module there.
fn qualify_by_enclosing_type(
    qualifier: Vec<String>,
    lang: &str,
    owner: Option<&Symbol>,
) -> Vec<String> {
    match owner {
        Some(owner) if names_own_type(lang, &qualifier) => {
            owner.name.split("::").map(str::to_string).collect()
        }
        _ => qualifier,
    }
}

/// Whether the receiver written before a call is a keyword for the type the call sits in.
fn names_own_type(lang: &str, qualifier: &[String]) -> bool {
    match (lang, qualifier) {
        ("rust", [word]) => word == "Self",
        ("php", [word]) => word == "self" || word == "static" || word == "this",
        ("python", [word]) => word == "cls" || word == "self",
        ("python", [word, class]) => word == "self" && class == "__class__",
        ("javascript" | "typescript" | "tsx", [word]) => word == "this",
        ("javascript" | "typescript" | "tsx", [word, class]) => {
            word == "this" && class == "constructor"
        }
        ("java" | "csharp" | "kotlin" | "scala" | "cpp", [word]) => word == "this",
        ("ruby", [word]) => word == "self",
        ("ruby", [word, class]) => word == "self" && class == "class",
        _ => false,
    }
}

/// Whether a name that reads as called is an operator of the language, as `sizeof` is, that the
/// grammar takes for a function. Read only of a call with nothing in front of it: `$c->empty()` in
/// PHP and `o.nameof()` in C# are methods, which both languages let a reserved word name.
fn is_operator_word(lang: &str, name: &Node, text: &str) -> bool {
    let word = &text[name.start_byte()..name.end_byte()];
    match lang {
        // Outside a directive `defined` is a name like any other.
        "c" | "cpp" => word != "defined" && is_c_operator(word),
        "csharp" => word == "nameof",
        "php" => ["isset", "empty"]
            .iter()
            .any(|w| word.eq_ignore_ascii_case(w)),
        _ => false,
    }
}

/// Whether a word of C or C++ that takes parentheses is part of the language and no function.
fn is_c_operator(word: &str) -> bool {
    matches!(
        word,
        "if" | "while"
            | "for"
            | "switch"
            | "return"
            | "sizeof"
            | "defined"
            | "do"
            | "else"
            | "case"
            | "typeof"
            | "__typeof__"
            | "alignof"
            | "_Alignof"
            | "_Generic"
            | "_Alignas"
            | "alignas"
            | "_Static_assert"
            | "static_assert"
            | "__VA_OPT__"
            | "__has_include"
            | "__has_include_next"
            | "__has_attribute"
            | "__has_builtin"
            | "__has_feature"
            | "__has_cpp_attribute"
            | "decltype"
            | "noexcept"
            | "typeid"
    )
}

/// The last name of a type and the names before it, as a call that builds the type is named.
fn split_path(ty: &Symbol) -> (String, Vec<String>) {
    let mut parts: Vec<String> = ty.name.split("::").map(str::to_string).collect();
    let last = parts.pop().unwrap_or_default();
    (last, parts)
}

/// Every call site in `text`, in source order. A language without call syntax
/// here, such as JSON, has none.
pub fn call_sites(text: &str, spec: &LangSpec) -> Vec<CallSite> {
    if spec.name == "html" {
        return page_script_calls(text);
    }
    let Some(tree) = crate::semantic::parse(text, spec) else {
        return Vec::new();
    };
    let whole = tree_calls(text, spec, &tree);
    let mut read_again = Vec::new();
    let mut sites = Vec::new();
    // One construct the grammar cannot read can leave the rest of the file without a call, so each
    // top-level part it touches is read on its own, as `outline` reads it.
    for (row, part) in unread_parts(text, tree.root_node()) {
        // PHP outside `<?php` is a page, not code.
        let opening = match spec.name == "php" && !part.contains("<?") {
            true => "<?php\n",
            false => "",
        };
        let part = format!("{opening}{part}");
        let Some(tree) = crate::semantic::parse(&part, spec) else {
            continue;
        };
        let above = row - usize::from(!opening.is_empty());
        read_again.push(row + 1..=above + part.lines().count());
        sites.extend(tree_calls(&part, spec, &tree).into_iter().map(|mut site| {
            site.line += above;
            site
        }));
    }
    sites.extend(whole.into_iter().filter(|site| {
        let before = read_again.partition_point(|rows| *rows.end() < site.line);
        !read_again
            .get(before)
            .is_some_and(|rows| rows.contains(&site.line))
    }));
    sites.sort_by_key(|site| (site.line, site.column));
    sites
}

/// The top-level parts of a file that hold something the grammar could not read, each with the row it
/// starts on. None when the file is read, or has only one part.
fn unread_parts<'t>(text: &'t str, root: Node) -> Vec<(usize, &'t str)> {
    // In a root that is an error itself, a bare token is what is left of a declaration.
    let torn = root.is_error();
    let mut cursor = root.walk();
    let lost: Vec<std::ops::Range<usize>> = root
        .children(&mut cursor)
        .filter(|c| c.is_error() || (torn && c.child_count() == 0 && !c.is_extra()))
        .map(|c| c.byte_range())
        .collect();
    if lost.is_empty() {
        return Vec::new();
    }
    let starts = top_level_starts(text, root);
    if starts.len() < 2 {
        return Vec::new();
    }
    let ends = starts[1..].iter().map(|(_, at)| *at);
    starts
        .iter()
        .zip(ends.chain([text.len()]))
        .filter(|((_, from), to)| {
            let before = lost.partition_point(|l| l.end <= *from);
            lost.get(before).is_some_and(|l| l.start < *to)
        })
        .map(|(&(row, from), to)| (row, &text[from..to]))
        .collect()
}

/// The row and the byte each top-level part of a file starts at: a line that starts in the first
/// column, after a blank line or one that closes something, with the comments and annotations right
/// above it.
fn top_level_starts(text: &str, root: Node) -> Vec<(usize, usize)> {
    const CLOSING: [char; 3] = ['}', ')', ']'];
    let tokens = tokens_over_lines(root);
    let in_token = |at: usize| {
        let after = tokens.partition_point(|t| t.start < at);
        after > 0 && tokens[after - 1].end > at
    };
    let mut starts = vec![(0, 0)];
    let mut lead = None;
    let mut closed = true;
    let mut end = 0;
    for (row, line) in text.split_inclusive('\n').enumerate() {
        let here = (row, end, closed);
        end += line.len();
        let written = line.trim_end();
        closed = written.is_empty() || line.starts_with(CLOSING) || written.ends_with('}');
        if written.is_empty() || line.starts_with(CLOSING) || line.starts_with([' ', '\t']) {
            lead = None;
        } else if ["//", "/*", "@", "#"].iter().any(|l| line.starts_with(l)) {
            lead = lead.or(Some(here));
        } else {
            let (row, at, after_close) = lead.take().unwrap_or(here);
            if after_close && at > 0 && !in_token(at) {
                starts.push((row, at));
            }
        }
    }
    starts
}

/// The bytes of each token that runs over a line break, such as a raw string or a comment, in order.
fn tokens_over_lines(root: Node) -> Vec<std::ops::Range<usize>> {
    let mut tokens = Vec::new();
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        if cursor.goto_first_child() {
            continue;
        }
        if !node.is_error() && node.end_position().row > node.start_position().row {
            tokens.push(node.byte_range());
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return tokens;
            }
        }
    }
}

/// The calls in one tree of `text`.
fn tree_calls(text: &str, spec: &LangSpec, tree: &tree_sitter::Tree) -> Vec<CallSite> {
    let mut sites = Vec::new();
    // An explicit stack rather than recursion, so a deeply nested file cannot
    // overflow the stack of a worker thread.
    // The parent travels with each node: asking a node for its parent walks down
    // from the root, which on a deeply nested file makes the walk quadratic.
    type Pending<'t> = (
        Node<'t>,
        Option<Node<'t>>,
        Option<Rc<Symbol>>,
        Option<Rc<Symbol>>,
        Option<Rc<(String, String)>>,
    );
    let mut pending: Vec<Pending> = vec![(tree.root_node(), None, None, None, None)];
    // The bases of each C++ class, and the initializers that may build one: a class can come after
    // its constructors in the walk.
    let mut bases: HashMap<String, Vec<String>> = HashMap::new();
    let mut initializers: Vec<(Node, Rc<Symbol>, Option<Rc<Symbol>>)> = Vec::new();
    while let Some((node, parent, scope, owner, receiver)) = pending.pop() {
        // The body of a `#define` is one piece of text to the grammar, so it is read for calls here.
        if matches!(spec.name, "c" | "cpp")
            && node.kind() == "preproc_arg"
            && parent.is_some_and(|p| matches!(p.kind(), "preproc_def" | "preproc_function_def"))
        {
            // A blank after the name of an empty `#define E ` makes the grammar take the next line
            // for the body, where only a line break after a backslash continues the macro.
            let after = node
                .prev_sibling()
                .map_or(node.start_byte(), |n| n.end_byte());
            let before = &text[after..node.start_byte()];
            if before
                .match_indices('\n')
                .any(|(at, _)| !before[..at].trim_end_matches('\r').ends_with('\\'))
            {
                continue;
            }
            // A parameter of the macro that is called, `f` in `#define CALL(f) f(1)`, is no function.
            let params: Vec<&str> = parent
                .and_then(|p| p.child_by_field_name("parameters"))
                .map(|list| {
                    let mut cursor = list.walk();
                    list.named_children(&mut cursor)
                        .filter(|n| n.kind() == "identifier")
                        .map(|n| &text[n.start_byte()..n.end_byte()])
                        .collect()
                })
                .unwrap_or_default();
            for mut site in macro_body_calls(&node, text, &params) {
                site.enclosing = scope.as_deref().cloned();
                sites.push(site);
            }
            continue;
        }
        if is_attribute_text(&node, parent.as_ref(), text) {
            for (code, group) in attribute_code(&node, text) {
                let place = (scope.clone(), owner.clone(), receiver.clone());
                pending.push((code, Some(group), place.0, place.1, place.2));
            }
            continue;
        }
        // The grammar leaves the substitutions of a heredoc body out when a line starts with a
        // blank, so the body is read for them here, and only when its delimiter is unquoted.
        if spec.name == "bash" && node.kind() == "heredoc_body" {
            if heredoc_expands(parent.as_ref(), text) {
                for mut site in heredoc_calls(&node, text, spec) {
                    site.enclosing = scope.as_deref().cloned();
                    sites.push(site);
                }
            }
            continue;
        }
        if let Some((name, qualifier)) = call_of(&node, parent, spec.name, text, owner.as_deref())
            && !(qualifier.is_empty() && is_operator_word(spec.name, &name, text))
        {
            let (callee, qualifier, shift) = match spec.name {
                "bash" => shell_file_name(&name, text),
                _ => (
                    name_text(&name, text),
                    qualifier,
                    usize::from(is_private_name(&name)),
                ),
            };
            let file_name = spec.name == "bash"
                && !qualifier.is_empty()
                && !text[name.start_byte()..name.end_byte()].contains("::");
            // Ruby's `new(1)`, `self.new(1)` and `self.class.new(1)` in a class build that class, and so
            // do Python's `cls(1)` and `self.__class__(1)` and JavaScript's `new this.constructor(1)`,
            // as `new self(1)` does in PHP.
            let builds_own_type = match (spec.name, callee.as_str()) {
                ("ruby", "new") => match qualifier.as_slice() {
                    [] => node.child_by_field_name("receiver").is_none(),
                    on => names_own_type("ruby", on),
                },
                ("python", "cls") => node
                    .child_by_field_name("function")
                    .is_some_and(|f| f.id() == name.id()),
                ("python", "__class__") => names_own_type("python", &qualifier),
                ("javascript" | "typescript" | "tsx", "constructor") => {
                    node.kind() == "new_expression" && names_own_type(spec.name, &qualifier)
                }
                _ => false,
            };
            let qualifier = qualify_by_enclosing_type(qualifier, spec.name, owner.as_deref());
            let qualifier = match (spec.name, qualifier.as_slice(), receiver.as_deref()) {
                ("go", [word], Some((var, ty))) if word == var => vec![ty.clone()],
                // `Outer.this.f()` in Java and Scala and `this@Outer.f()` in Kotlin name the type.
                ("java" | "scala", [class @ .., word], _)
                    if word == "this" && !class.is_empty() =>
                {
                    class.to_vec()
                }
                ("kotlin", [word], _) => match word.strip_prefix("this@") {
                    // A label of a function, `this@apply`, names no type.
                    Some(class) if class.starts_with(char::is_uppercase) => vec![class.to_string()],
                    _ => qualifier,
                },
                _ => qualifier,
            };
            let (callee, qualifier) = match (spec.name, callee.as_str(), owner.as_deref()) {
                ("php", "self" | "static", Some(owner)) | ("rust", "Self", Some(owner))
                    if qualifier.is_empty() =>
                {
                    split_path(owner)
                }
                // `new` in a module is a method of the class the module is mixed into.
                (_, _, Some(owner)) if builds_own_type && owner.kind != "mod" => split_path(owner),
                // `new this(x)` in a static method constructs the class the method is in.
                ("javascript" | "typescript" | "tsx", "this", Some(owner))
                    if qualifier.is_empty() =>
                {
                    let last = owner.name.rsplit("::").next().unwrap_or_default();
                    (last.to_string(), Vec::new())
                }
                ("java" | "csharp" | "kotlin" | "scala", "this", Some(owner))
                    if scope.as_deref().is_some_and(is_constructor) =>
                {
                    let last = owner.name.rsplit("::").next().unwrap_or_default();
                    (last.to_string(), Vec::new())
                }
                _ => (callee, qualifier),
            };
            sites.push(CallSite {
                callee,
                qualifier,
                line: name.start_position().row + 1,
                column: name.start_position().column + 1 + shift,
                file_name,
                enclosing: scope.as_deref().cloned(),
            });
        } else if spec.name == "cpp"
            && node.kind() == "field_initializer"
            && let Some(class) = &owner
        {
            initializers.push((node, class.clone(), scope.clone()));
        }
        let declared = symbol::raw_declaration(&node, text).map(|(kind, (start, end))| {
            // A Go method belongs to its receiver's type, as the chunker names it.
            let receiver = symbol::receiver_type(&node, text).map(|name| Symbol {
                kind: "type".into(),
                name,
            });
            Rc::new(symbol::named(
                kind,
                &text[start..end],
                receiver.as_ref().or(scope.as_deref()),
            ))
        });
        if spec.name == "cpp"
            && matches!(node.kind(), "class_specifier" | "struct_specifier")
            && node.child_by_field_name("body").is_some()
            && let Some(class) = &declared
        {
            bases.insert(class.name.clone(), cpp_bases(&node, text));
        }
        // A Go method's body calls through the name its receiver is given: `s.save()`
        // in `func (s *Store) load()` is a call of `Store`.
        let receiver_below = match (
            symbol::receiver_type(&node, text),
            symbol::receiver_name(&node, text),
        ) {
            (Some(ty), Some(var)) => Some(Rc::new((var, ty))),
            _ => receiver.clone(),
        };
        let within_type = match declared.as_deref() {
            Some(symbol)
                // A Ruby module has methods of its own, called on `self` as a class's are.
                if (symbol.is_container() && (symbol.kind != "mod" || spec.name == "ruby"))
                    || is_enum(&node) =>
            {
                declared.clone()
            }
            _ if is_unnamed_type(&node, parent.as_ref(), text) => None,
            // `void Widget::draw() {..}` is a method of `Widget`, defined outside the class.
            Some(symbol) if spec.name == "cpp" && is_defined_outside_its_class(&node, text) => {
                symbol.name.rsplit_once("::").map(|(class, _)| {
                    Rc::new(Symbol {
                        kind: "class".into(),
                        name: class.to_string(),
                    })
                })
            }
            // `this` in `fun Store.load() {..}` is the `Store` it extends.
            _ if spec.name == "kotlin" => match kotlin_extended_type(&node, text) {
                Some(extended) => Some(Rc::new(Symbol {
                    kind: "class".into(),
                    name: extended,
                })),
                None => owner,
            },
            _ => owner,
        };
        let inner = declared.or(scope);
        // A file-scoped namespace, `namespace App;`, names what follows it.
        let mut running: Option<Rc<Symbol>> = None;
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            pending.push((
                child,
                Some(node),
                running.clone().or_else(|| inner.clone()),
                within_type.clone(),
                receiver_below.clone(),
            ));
            if symbol::is_file_scoped_namespace(&child)
                && let Some((kind, (start, end))) = symbol::raw_declaration(&child, text)
            {
                let outer = inner.as_deref();
                running = Some(Rc::new(symbol::named(kind, &text[start..end], outer)));
            }
        }
    }
    for (initializer, class, scope) in initializers {
        if let Some((name, qualifier)) = cpp_base_built(&initializer, text, &class, &bases) {
            sites.push(CallSite {
                callee: name_text(&name, text),
                qualifier,
                line: name.start_position().row + 1,
                column: name.start_position().column + 1,
                file_name: false,
                enclosing: scope.as_deref().cloned(),
            });
        }
    }
    sites
}

/// Whether a node is what an attribute says of the code below it, Rust's `#[cfg(any(unix))]`, also
/// inside a macro, or C's `__attribute__((aligned(16)))`.
fn is_attribute_text(node: &Node, parent: Option<&Node>, text: &str) -> bool {
    match node.kind() {
        "attribute_specifier" => true,
        "token_tree" => {
            parent.is_some_and(|p| p.kind() == "attribute")
                || (text.as_bytes().get(node.start_byte()) == Some(&b'[')
                    && text[..node.start_byte()].ends_with(['#', '!'])
                    && text[..node.start_byte()]
                        .trim_end_matches('!')
                        .ends_with('#'))
        }
        _ => false,
    }
}

/// The names an attribute calls and what it calls them with, each with the group it is in. A word of
/// its own, as `any` in `#[cfg(any(unix))]`, calls nothing, but `#[case(Date::from(1))]` and
/// `#[arg(value_parser = port(1))]` hold code: a name with a path, a receiver, a `!` or a capital, or
/// one after `=`.
fn attribute_code<'t>(attribute: &Node<'t>, text: &str) -> Vec<(Node<'t>, Node<'t>)> {
    let mut code = Vec::new();
    let mut words = vec![*attribute];
    while let Some(group) = words.pop() {
        if group.kind() != "token_tree" {
            continue;
        }
        // In a macro the brackets are read too: up to a `=` they hold the attribute's own name.
        let mut own_name =
            group.id() == attribute.id() && text[group.byte_range()].starts_with('[');
        let (mut before, mut in_code) = ("", false);
        let mut cursor = group.walk();
        for node in group.children(&mut cursor) {
            match node.kind() {
                "token_tree" if in_code => code.push((node, group)),
                "token_tree" => words.push(node),
                "identifier" => {
                    // `#[case(sample_data())]`: a word a cfg predicate names holds other words,
                    // never an empty pair of parentheses, so this one is a call.
                    let called =
                        |n: &Node| n.kind() == "token_tree" && text[n.byte_range()].trim() == "()";
                    in_code = !own_name
                        && (matches!(before, "." | "::" | "=")
                            || text[node.byte_range()].starts_with(char::is_uppercase)
                            || node.next_sibling().is_some_and(|n| n.kind() == "!")
                            || node.next_sibling().as_ref().is_some_and(called));
                    if in_code {
                        code.push((node, group));
                    }
                }
                "=" => own_name = false,
                // `name!(..)` and `name::<T>(..)`
                "!" | "::" | "<" | ">" | "primitive_type" => {}
                _ => in_code = false,
            }
            before = node.kind();
        }
    }
    code
}

/// Whether a C++ function is defined with its class in front of its name, `void Widget::draw() {..}`.
fn is_defined_outside_its_class(node: &Node, text: &str) -> bool {
    node.kind() == "function_definition"
        && symbol::raw_declaration(node, text)
            .is_some_and(|(_, (start, end))| text[start..end].contains("::"))
}

/// Whether a node declares an enum. A constant of the enum is no type of its own: `this` in the body
/// a Java or Kotlin constant has is still a value of the enum.
fn is_enum(node: &Node) -> bool {
    match node.kind() {
        "enum_declaration" | "enum_definition" => true,
        // Kotlin's `enum class`
        "class_declaration" => {
            let mut cursor = node.walk();
            node.named_children(&mut cursor)
                .any(|c| c.kind() == "enum_class_body")
        }
        _ => false,
    }
}

/// Whether a node is the body of a class with no name, or a method of an object literal: `this` and
/// `self` in it are not the type around it, and the type they are has no name to call it by.
fn is_unnamed_type(node: &Node, parent: Option<&Node>, text: &str) -> bool {
    let within = parent.map_or("", |p| p.kind());
    match node.kind() {
        // `new Runnable() { .. }` in Java and Scala, `object : Runnable { .. }` in Kotlin
        "class_body" | "template_body" => matches!(
            within,
            "object_creation_expression" | "instance_expression" | "object_literal"
        ),
        // `new class { .. }` in PHP
        "declaration_list" => within == "anonymous_class",
        "method_definition" => within == "object",
        // `const View = class { .. }` is declared as `View` by the node around the class.
        "class" => {
            node.child_by_field_name("name").is_none()
                && !parent.is_some_and(|p| {
                    symbol::raw_declaration(p, text).is_some_and(|(kind, _)| kind == "class")
                })
        }
        _ => false,
    }
}

/// The calls in the `<script>` elements of an HTML page, each at its line in
/// the page. The first line of a script body starts where the body does, so
/// its columns move by that.
fn page_script_calls(text: &str) -> Vec<CallSite> {
    let Some(js) = crate::lang::detect(std::path::Path::new("page.js")) else {
        return Vec::new();
    };
    let mut sites = Vec::new();
    for script in crate::lang::page_scripts(text) {
        for mut site in call_sites(&text[script.start..script.end], &js) {
            if site.line == 1 {
                site.column += script.column;
            }
            site.line += script.row;
            sites.push(site);
        }
    }
    sites.sort_by_key(|site| (site.line, site.column));
    sites
}

/// The calls in the body of a C `#define`, which the grammar keeps as one piece of text: each name
/// followed by `(`, outside strings, character constants and comments, and no keyword.
fn macro_body_calls(body: &Node, text: &str, parameters: &[&str]) -> Vec<CallSite> {
    let source = &text.as_bytes()[body.start_byte()..body.end_byte()];
    let mut found = Vec::new();
    let (mut row, mut line_start) = (body.start_position().row, None::<usize>);
    let mut at = 0;
    while at < source.len() {
        match source[at] {
            b'\n' => {
                row += 1;
                line_start = Some(at + 1);
                at += 1;
            }
            quote @ (b'"' | b'\'') => {
                at += 1;
                while at < source.len() && source[at] != quote && source[at] != b'\n' {
                    at += if source[at] == b'\\' { 2 } else { 1 };
                }
                at += 1;
            }
            b'/' if source.get(at + 1) == Some(&b'*') => {
                at += 2;
                while at < source.len() && !source[at..].starts_with(b"*/") {
                    if source[at] == b'\n' {
                        row += 1;
                        line_start = Some(at + 1);
                    }
                    at += 1;
                }
                at += 2;
            }
            b'/' if source.get(at + 1) == Some(&b'/') => {
                while at < source.len() && source[at] != b'\n' {
                    at += 1;
                }
            }
            // A number is no name: `0x10 (1)` and `1UL (2)` hold no call, and a `'` between digits,
            // `1'000`, is a separator, not the start of a character constant.
            b'0'..=b'9' => {
                while at < source.len()
                    && (source[at].is_ascii_alphanumeric()
                        || matches!(source[at], b'_' | b'.')
                        || (source[at] == b'\''
                            && source.get(at + 1).is_some_and(u8::is_ascii_alphanumeric)))
                {
                    at += 1;
                }
            }
            // A byte of a non-ASCII character belongs to the name it is in.
            c if c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 => {
                let start = at;
                while at < source.len()
                    && (source[at].is_ascii_alphanumeric()
                        || source[at] == b'_'
                        || source[at] >= 0x80)
                {
                    at += 1;
                }
                let word = &text[body.start_byte() + start..body.start_byte() + at];
                if matches!(
                    word,
                    "__attribute__" | "__declspec" | "__asm__" | "__asm" | "asm" | "_Pragma"
                ) {
                    let mut depth = 0usize;
                    while at < source.len() {
                        match source[at] {
                            b'(' => depth += 1,
                            b')' => depth = depth.saturating_sub(1),
                            b'\n' => {
                                row += 1;
                                line_start = Some(at + 1);
                            }
                            _ => {}
                        }
                        at += 1;
                        if depth == 0 && source[at - 1] == b')' {
                            break;
                        }
                    }
                    continue;
                }
                let mut next = at;
                while source.get(next).is_some_and(|b| *b == b' ' || *b == b'\t') {
                    next += 1;
                }
                let keyword = is_c_operator(word);
                if source.get(next) == Some(&b'(') && !keyword && !parameters.contains(&word) {
                    let column = match line_start {
                        Some(begin) => start - begin,
                        None => body.start_position().column + start,
                    };
                    found.push(CallSite {
                        callee: word.to_string(),
                        qualifier: Vec::new(),
                        line: row + 1,
                        column: column + 1,
                        file_name: false,
                        enclosing: None,
                    });
                }
            }
            _ => at += 1,
        }
    }
    found
}

/// Whether the heredoc whose body is read under `redirect` expands `$( )` and backticks: its
/// delimiter has no quote or backslash in it.
fn heredoc_expands(redirect: Option<&Node>, text: &str) -> bool {
    let Some(redirect) = redirect else {
        return false;
    };
    let mut cursor = redirect.walk();
    let start = redirect
        .children(&mut cursor)
        .find(|c| c.kind() == "heredoc_start");
    start.is_some_and(|s| !text[s.start_byte()..s.end_byte()].contains(['\'', '"', '\\']))
}

/// The calls in the `$( )` and backtick substitutions of a heredoc body, each at its place in the
/// file. A substitution written `\$(` is no substitution.
fn heredoc_calls(body: &Node, text: &str, spec: &LangSpec) -> Vec<CallSite> {
    let source = &text[body.start_byte()..body.end_byte()];
    let bytes = source.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        // A backslash escapes it, unless that backslash is itself escaped.
        let escaped = || {
            let before = bytes[..at].iter().rev();
            before.take_while(|b| **b == b'\\').count() % 2 == 1
        };
        let (open, close) = match (bytes[at], bytes.get(at + 1)) {
            (b'$', Some(b'(')) if !escaped() => (at + 2, b')'),
            (b'`', _) if !escaped() => (at + 1, b'`'),
            _ => {
                at += 1;
                continue;
            }
        };
        // `$(( n * 2 ))` is arithmetic, not a command; only a substitution inside it is a call.
        if close == b')' && bytes.get(open) == Some(&b'(') {
            at = open + 1;
            continue;
        }
        let mut depth = 0usize;
        let mut end = open;
        while end < bytes.len() {
            match bytes[end] {
                b'\\' => end += 1,
                // A parenthesis in a string is no end: the quoted text is skipped. A substitution
                // inside a double-quoted string is not read for quotes of its own.
                b'\'' if close == b')' => {
                    end += 1;
                    while end < bytes.len() && bytes[end] != b'\'' {
                        end += 1;
                    }
                }
                b'"' if close == b')' => {
                    end += 1;
                    while end < bytes.len() && bytes[end] != b'"' {
                        end += if bytes[end] == b'\\' { 2 } else { 1 };
                    }
                }
                b'(' if close == b')' => depth += 1,
                b')' if close == b')' && depth > 0 => depth -= 1,
                b if b == close => break,
                _ => {}
            }
            end += 1;
        }
        let end = end.min(bytes.len());
        let start = body.start_byte() + open;
        let row = text[..start].matches('\n').count();
        let column = start - text[..start].rfind('\n').map_or(0, |n| n + 1);
        for mut site in call_sites(&source[open..end], spec) {
            if site.line == 1 {
                site.column += column;
            }
            site.line += row;
            site.enclosing = None;
            found.push(site);
        }
        at = end + 1;
    }
    found
}

/// Whether a declaration is a constructor: its name ends in its class's name, as `Store::Store` does.
fn is_constructor(owner: &Symbol) -> bool {
    let mut parts = owner.name.rsplit("::");
    let last = parts.next();
    last.is_some() && last == parts.next()
}

/// The name node a call node calls, and the qualifier written before it.
fn call_of<'t>(
    node: &Node<'t>,
    parent: Option<Node<'t>>,
    lang: &str,
    text: &str,
    owner: Option<&Symbol>,
) -> Option<(Node<'t>, Vec<String>)> {
    let parent_kind = parent.map(|p| p.kind());
    let kind = node.kind();
    match (lang, kind) {
        ("rust", "call_expression") => callee(node.child_by_field_name("function")?, text),
        ("rust", "macro_invocation") => callee(node.child_by_field_name("macro")?, text),
        ("rust", "struct_expression") => callee(node.child_by_field_name("name")?, text),
        // `default` and `union` are keyword tokens inside a macro, not identifiers.
        ("rust", "identifier" | "default" | "union") => {
            token_call(node, parent_kind, text).or_else(|| token_struct(node, parent?, text))
        }
        // `type(self).count = 1` reads as a type alias statement, `type (self).count = 1`: the call
        // is the keyword and the parenthesis after it.
        ("python", "type_alias_statement") => {
            let keyword = node.child(0).filter(|k| k.kind() == "type")?;
            text[keyword.end_byte()..]
                .trim_start_matches([' ', '\t'])
                .starts_with('(')
                .then_some((keyword, Vec::new()))
        }
        // A decorator's own call names the decorator, not a call made in the
        // body; the calls in its arguments are real calls and are kept.
        ("python", "call") if parent_kind != Some("decorator") => {
            let mut function = node.child_by_field_name("function")?;
            // In `print(a, *b.c())` the grammar puts the star on `b.c`, inside the call.
            if function.kind() == "list_splat" {
                function = function.named_child(0)?;
            }
            callee(function, text)
        }
        ("javascript" | "typescript" | "tsx", "call_expression")
            if parent_kind != Some("decorator") =>
        {
            let function = node.child_by_field_name("function")?;
            // The grammar reads `await (await fetch(u)).json()` as a call of a function named
            // `await`; the keyword calls nothing.
            let is_await = |n: Node| {
                n.kind() == "identifier" && &text[n.start_byte()..n.end_byte()] == "await"
            };
            if is_await(function) {
                return None;
            }
            // So `await (0, util.load)()` is read as a call of what `await(0, util.load)` returns:
            // the function called is the last of what stands in those parentheses.
            if function.kind() == "call_expression"
                && function
                    .child_by_field_name("function")
                    .is_some_and(is_await)
            {
                let inside = function.child_by_field_name("arguments")?;
                let mut cursor = inside.walk();
                let last = inside
                    .named_children(&mut cursor)
                    .filter(|n| n.kind() != "comment")
                    .last()?;
                return callee(last, text);
            }
            callee(function, text)
        }
        ("javascript" | "typescript" | "tsx", "new_expression") => {
            callee(node.child_by_field_name("constructor")?, text)
        }
        ("go", "call_expression") => {
            let function = node.child_by_field_name("function")?;
            // `int32(x)` converts, as `[]byte(x)` does; it calls nothing.
            if function.kind() == "identifier"
                && is_builtin_type(&text[function.start_byte()..function.end_byte()])
            {
                return None;
            }
            // `convert[uint64](l, b)` instantiates a generic function; `fns[i]()` indexes a
            // slice of them. A type no variable is named after tells the two apart.
            let instance = function
                .child_by_field_name("index")
                .filter(|index| {
                    function.kind() == "index_expression"
                        && index.kind() == "identifier"
                        && is_builtin_type(&text[index.start_byte()..index.end_byte()])
                })
                .and(function.child_by_field_name("operand"));
            callee(instance.unwrap_or(function), text)
        }
        // `conv[T](x)` names type arguments, which the grammar reads as a conversion to a
        // generic type; a function instantiated by hand is far likelier than a type.
        ("go", "type_conversion_expression") => {
            let generic = node
                .child_by_field_name("type")
                .filter(|t| t.kind() == "generic_type")?;
            callee(generic, text)
        }
        ("go", "composite_literal") => callee(node.child_by_field_name("type")?, text),
        ("java", "method_invocation") => named_call(node, "name", "object", text),
        // `this(...)` runs a constructor of the class it sits in; `super(...)`
        // names a class this file does not say, so it is not a call here.
        ("java", "explicit_constructor_invocation") => {
            let keyword = node.child(0).filter(|k| k.kind() == "this")?;
            Some((keyword, Vec::new()))
        }
        ("csharp", "constructor_initializer") => {
            let keyword = node.child(1).filter(|k| k.kind() == "this")?;
            Some((keyword, Vec::new()))
        }
        // A mem-initializer names a member, a base class or the class itself; the class itself is
        // told here, and a base by `cpp_base_built`.
        ("cpp", "field_initializer") => {
            let (name, qualifier) = callee(node.child(0)?, text)?;
            let path: Vec<&str> = owner?.name.split("::").collect();
            let written: Vec<&str> = qualifier.iter().map(String::as_str).collect();
            let own = *path.last()?;
            let names_own_class = qualifier.is_empty() || path.ends_with(&written);
            (names_own_class && name_text(&name, text) == own).then_some((name, qualifier))
        }
        // `class A : Base(1)` builds the `Base` in it, as `new Base(1)` does. An annotation, which the
        // grammar gives the same node, is no call.
        ("kotlin", "constructor_invocation") if parent_kind == Some("delegation_specifier") => {
            kotlin_type_path(&node.named_child(0)?, text)
        }
        ("scala", "extends_clause") => {
            node.child_by_field_name("arguments")?;
            callee(node.child_by_field_name("type")?, text)
        }
        ("csharp", "primary_constructor_base_type") => {
            callee(node.child_by_field_name("type")?, text)
        }
        ("csharp", "base_list") => {
            let base = node.named_child(0)?;
            let given = base.next_named_sibling()?;
            (given.kind() == "argument_list")
                .then(|| callee(base, text))
                .flatten()
        }
        ("kotlin", "constructor_delegation_call") => {
            let keyword = node.child(0).filter(|k| k.kind() == "this")?;
            Some((keyword, Vec::new()))
        }
        ("java", "object_creation_expression") => callee(node.child_by_field_name("type")?, text),
        ("csharp", "invocation_expression") => callee(node.child_by_field_name("function")?, text),
        ("csharp", "object_creation_expression") => callee(node.child_by_field_name("type")?, text),
        // `Foo x = new(1);` builds the type it declares.
        ("csharp", "variable_declaration") => {
            let mut cursor = node.walk();
            node.named_children(&mut cursor)
                .any(|declared| {
                    let mut cursor = declared.walk();
                    declared.kind() == "variable_declarator"
                        && declared
                            .named_children(&mut cursor)
                            .any(|c| c.kind() == "implicit_object_creation_expression")
                })
                .then(|| csharp_built_type(node, text))
                .flatten()
        }
        ("csharp", "implicit_object_creation_expression")
            if parent_kind == Some("property_declaration") =>
        {
            csharp_built_type(&parent?, text)
        }
        ("cpp", "call_expression") => {
            let function = node.child_by_field_name("function")?;
            if function.kind() == "template_function" && is_cpp_cast(&function, text) {
                return None;
            }
            callee(function, text)
        }
        ("c", "call_expression") => callee(node.child_by_field_name("function")?, text),
        ("cpp", "new_expression" | "compound_literal_expression") => {
            callee(node.child_by_field_name("type")?, text)
        }
        ("cpp", "declaration") => {
            let in_function = parent_kind == Some("compound_statement");
            let built = cpp_built_variable(node, in_function)?;
            let (name, qualifier) = callee(node.child_by_field_name("type")?, text)?;
            // Qt's `emit changed(1)` reads as a variable `changed` of the type `emit`.
            match &text[name.start_byte()..name.end_byte()] {
                "emit" | "Q_EMIT" => callee(built, text),
                _ => Some((name, qualifier)),
            }
        }
        // `Foo a{1};` in a class
        ("cpp", "field_declaration") => {
            let value = node.child_by_field_name("default_value")?;
            let braced = value.kind() == "initializer_list"
                && value
                    .prev_sibling()
                    .is_none_or(|before| before.kind() != "=")
                && is_name(&node.child_by_field_name("declarator")?);
            braced
                .then(|| node.child_by_field_name("type"))
                .flatten()
                .and_then(|ty| callee(ty, text))
        }
        ("ruby", "call") => ruby_call(node, text),
        // A command is a call by the word it runs; a command named by a
        // variable, a quoted string or a substitution names nothing here.
        ("bash", "command") => {
            let name = node.child_by_field_name("name")?;
            // The closing brace of `coproc { go; }`, which the grammar does not know, is no command.
            if &text[name.start_byte()..name.end_byte()] == "}" {
                return None;
            }
            // `A=$B:$C,d` reads `C,d` as a command: a name just after a `$` is part of an expansion.
            if name.start_byte() > 0 && text.as_bytes()[name.start_byte() - 1] == b'$' {
                return None;
            }
            let word = name.named_child(0).filter(|w| w.kind() == "word")?;
            (name.named_child_count() == 1).then_some((word, Vec::new()))
        }
        // The script a shell or `source` runs is called by its file name.
        ("bash", "word") => {
            let command = parent.filter(|p| p.kind() == "command")?;
            // Telling whether this word is the program reads every argument in front of it, so a
            // command of thousands of them, as a generated script has, would be read once an
            // argument. The program a runner starts stands at its front.
            if node.start_byte().saturating_sub(command.start_byte()) > COMMAND_HEAD {
                return None;
            }
            let word = |n: &Node| program_name(&text[n.start_byte()..n.end_byte()]);
            let mut runner = word(&command.child_by_field_name("name")?);
            if !starts_another(runner) {
                return None;
            }
            let mut cursor = command.walk();
            let arguments: Vec<Node> = command
                .children_by_field_name("argument", &mut cursor)
                .take_while(|a| a.start_byte() <= node.start_byte())
                .collect();
            // `sudo timeout 5 go` runs `timeout`, which runs `go`.
            let mut rest = arguments.as_slice();
            while starts_another(runner) {
                let started = started_argument(runner, rest, text)?;
                if started + 1 == rest.len() {
                    return Some((*node, Vec::new()));
                }
                runner = word(&rest[started]);
                rest = &rest[started + 1..];
            }
            None
        }
        // `a max b`: an operator that is a name is a method called on the left.
        ("scala", "infix_expression") => {
            let operator = node.child_by_field_name("operator")?;
            (operator.kind() == "identifier")
                .then(|| (operator, qualifier(node.child_by_field_name("left"), text)))
        }
        ("kotlin", "infix_expression") => {
            let operator = node.named_child(1).filter(|o| o.kind() == "identifier")?;
            Some((operator, qualifier(node.named_child(0), text)))
        }
        ("scala", "call_expression") => callee(node.child_by_field_name("function")?, text),
        ("scala", "instance_expression") => callee(scala_class(node)?, text),
        // The callee is the first child; its arguments and a trailing lambda follow.
        ("kotlin", "call_expression") => callee(node.named_child(0)?, text),
        // `open(file)` at the start of a statement reads as the modifier `open` before a
        // parenthesis, and `make<Int>(2)` in some places as a name and type arguments before
        // one: both are calls of the word.
        ("kotlin", "parenthesized_expression") => {
            // The word ends where the parenthesis starts; most parentheses follow no word, and
            // asking them for a sibling walks the tree from its root.
            let at = node.start_byte();
            let after_word = at > 0
                && matches!(text.as_bytes()[at - 1], b'>' | b'_' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | 0x80..=0xff);
            if !after_word {
                return None;
            }
            let before = node.prev_sibling().filter(|p| {
                p.kind() == "ERROR"
                    && p.end_byte() == node.start_byte()
                    && matches!(p.named_child_count(), 1 | 2)
            })?;
            let word = before.named_child(0)?;
            match before.named_child_count() {
                1 if word.kind().ends_with("_modifier") => Some((word, Vec::new())),
                2 if before.named_child(1)?.kind() == "type_arguments" => callee(word, text),
                _ => None,
            }
        }
        // `arrayOfNulls<String>(1)` with arguments reads as `(arrayOfNulls < String) > (1)`, a
        // comparison of a comparison, which is never valid code: it is a generic call.
        ("kotlin", "binary_expression") => {
            let operator = |n: &Node| n.child(1).map(|c| c.kind().to_string());
            let left = node.child_by_field_name("left")?;
            let right = node.child_by_field_name("right")?;
            let generic = operator(node).as_deref() == Some(">")
                && right.kind() == "parenthesized_expression"
                && left.kind() == "binary_expression"
                && operator(&left).as_deref() == Some("<")
                && left
                    .child_by_field_name("right")
                    .is_some_and(|t| t.kind() == "identifier");
            if !generic {
                return None;
            }
            callee(left.child_by_field_name("left")?, text)
        }
        // ``tag<T>`x` `` reads as `(tag < T) > `x``, a comparison of a comparison with a template,
        // which is never meant: it is a tagged template with type arguments.
        ("typescript" | "tsx", "binary_expression") => {
            let operator = |n: &Node| n.child(1).map(|c| c.kind().to_string());
            let left = node.child_by_field_name("left")?;
            let right = node.child_by_field_name("right")?;
            let generic = operator(node).as_deref() == Some(">")
                && right.kind() == "template_string"
                && left.kind() == "binary_expression"
                && operator(&left).as_deref() == Some("<")
                && left
                    .child_by_field_name("right")
                    .is_some_and(|t| t.kind() == "identifier");
            if !generic {
                return None;
            }
            callee(left.child_by_field_name("left")?, text)
        }
        ("php", "function_call_expression") => callee(node.child_by_field_name("function")?, text),
        ("php", "member_call_expression" | "nullsafe_member_call_expression") => {
            php_method(node, "object", text)
        }
        ("php", "scoped_call_expression") => php_method(node, "scope", text),
        ("php", "object_creation_expression") => {
            let mut cursor = node.walk();
            let class = node
                .named_children(&mut cursor)
                .find(|c| matches!(c.kind(), "name" | "qualified_name"))?;
            callee(class, text)
        }
        _ => None,
    }
}

/// The name of the first variable a C++ declaration builds with arguments, `a` in `Foo a(1);` and
/// `Foo a{1};`, which calls a constructor of its type. In a function `Foo a(b);` does too, where the
/// grammar reads a prototype whose parameter is of the type `b`.
fn cpp_built_variable<'t>(declaration: &Node<'t>, in_function: bool) -> Option<Node<'t>> {
    let mut cursor = declaration.walk();
    let mut declarators = declaration.children_by_field_name("declarator", &mut cursor);
    declarators.find_map(|declarator| {
        let name = declarator
            .child_by_field_name("declarator")
            .filter(|n| matches!(n.kind(), "identifier" | "qualified_identifier"))?;
        let built = match declarator.kind() {
            "init_declarator" => {
                let value = declarator.child_by_field_name("value")?;
                matches!(value.kind(), "argument_list" | "initializer_list")
                    && value
                        .prev_sibling()
                        .is_none_or(|before| before.kind() != "=")
            }
            "function_declarator" if in_function && name.kind() == "identifier" => {
                let parameters = declarator.child_by_field_name("parameters")?;
                let mut cursor = parameters.walk();
                let mut given = parameters.named_children(&mut cursor);
                parameters.named_child_count() > 0
                    && declarator.named_child_count() == 2
                    && given.all(|p| {
                        p.kind() == "parameter_declaration"
                            && p.named_child_count() == 1
                            && p.child_by_field_name("type").is_some_and(|t| {
                                matches!(t.kind(), "type_identifier" | "qualified_identifier")
                            })
                    })
            }
            _ => false,
        };
        built.then_some(name)
    })
}

/// The base class a C++ mem-initializer builds, `Bar` in `D() : Bar(1), size_(2)`. `bases` holds
/// what each class of the file names as its bases. For a class of another file only a name no member
/// can have, `ns::Bar(1)` or `Bar<T>(1)`, is known to be a base.
fn cpp_base_built<'t>(
    initializer: &Node<'t>,
    text: &str,
    class: &Symbol,
    bases: &HashMap<String, Vec<String>>,
) -> Option<(Node<'t>, Vec<String>)> {
    let written = initializer.child(0)?;
    let (name, qualifier) = callee(written, text)?;
    let called = name_text(&name, text);
    let is_base = match bases.get(&class.name) {
        Some(named) => named.contains(&called),
        None => {
            called != class.leaf()
                && matches!(written.kind(), "qualified_identifier" | "template_method")
        }
    };
    is_base.then_some((name, qualifier))
}

/// The names of the base classes of a C++ class, without what qualifies them.
fn cpp_bases(class: &Node, text: &str) -> Vec<String> {
    let mut cursor = class.walk();
    let Some(clause) = class
        .children(&mut cursor)
        .find(|c| c.kind() == "base_class_clause")
    else {
        return Vec::new();
    };
    let mut cursor = clause.walk();
    clause
        .named_children(&mut cursor)
        .filter_map(|base| callee(base, text))
        .map(|(name, _)| name_text(&name, text))
        .collect()
}

/// The name of a Kotlin type and what qualifies it, `Store` and `db` for `db.Store<Int>`.
fn kotlin_type_path<'t>(ty: &Node<'t>, text: &str) -> Option<(Node<'t>, Vec<String>)> {
    if ty.kind() != "user_type" {
        return None;
    }
    let mut cursor = ty.walk();
    let mut names: Vec<Node> = ty
        .named_children(&mut cursor)
        .filter(|n| n.kind() == "identifier")
        .collect();
    let name = names.pop()?;
    Some((name, names.iter().map(|n| name_text(n, text)).collect()))
}

/// The type a Kotlin extension function or property is written on, `db::Store` for
/// `fun db.Store.load() {..}`.
fn kotlin_extended_type(node: &Node, text: &str) -> Option<String> {
    if !matches!(node.kind(), "function_declaration" | "property_declaration") {
        return None;
    }
    let mut cursor = node.walk();
    let extended = node
        .named_children(&mut cursor)
        .take_while(|c| !matches!(c.kind(), "identifier" | "variable_declaration"))
        .find(|c| matches!(c.kind(), "user_type" | "nullable_type"))?;
    let extended = match extended.kind() {
        "nullable_type" => extended.named_child(0)?,
        _ => extended,
    };
    let (name, mut path) = kotlin_type_path(&extended, text)?;
    path.push(name_text(&name, text));
    Some(path.join("::"))
}

/// The base type a call on `super` names, `Base` in Kotlin's `super<Base>.go()` and Scala's
/// `super[Base].go()`.
fn named_base<'t>(node: &Node<'t>, text: &str) -> Option<Node<'t>> {
    match node.kind() {
        "super_expression" => {
            let mut cursor = node.walk();
            node.named_children(&mut cursor)
                .find(|c| c.kind() == "user_type")
        }
        "generic_function" => node
            .child_by_field_name("function")
            .filter(|f| &text[f.byte_range()] == "super")
            .and(node.child_by_field_name("type_arguments")?.named_child(0)),
        _ => None,
    }
}

/// The type a cast reads its value as, `Store` in Java's `(Store) o`, `o as Store`, Go's
/// `o.(*Store)` and C++'s `static_cast<Store *>(o)`, without the pointer to it.
fn cast_type<'t>(node: &Node<'t>, text: &str) -> Option<Node<'t>> {
    let mut ty = match node.kind() {
        "cast_expression" | "type_cast_expression" | "type_assertion_expression" => {
            node.child_by_field_name("type")?
        }
        "as_expression" => node
            .child_by_field_name("right")
            .or_else(|| node.named_child(1))?,
        // TypeScript's `<Store>o`
        "type_assertion" => node.named_child(0)?.named_child(0)?,
        "call_expression" => {
            let function = node
                .child_by_field_name("function")
                .filter(|f| f.kind() == "template_function" && is_cpp_cast(f, text))?;
            function.child_by_field_name("arguments")?.named_child(0)?
        }
        _ => return None,
    };
    while matches!(
        ty.kind(),
        "type_descriptor" | "pointer_type" | "reference_type" | "nullable_type"
    ) {
        ty = ty
            .child_by_field_name("type")
            .or_else(|| ty.named_child(0))?;
    }
    Some(ty)
}

/// Whether a C++ `static_cast<int>` or the like is what is called: it converts, it calls nothing.
fn is_cpp_cast(function: &Node, text: &str) -> bool {
    function.child_by_field_name("name").is_some_and(|n| {
        matches!(
            &text[n.start_byte()..n.end_byte()],
            "static_cast" | "dynamic_cast" | "const_cast" | "reinterpret_cast"
        )
    })
}

/// The type a C# variable or property is declared with, which a `new(1)` it holds builds.
fn csharp_built_type<'t>(declaration: &Node<'t>, text: &str) -> Option<(Node<'t>, Vec<String>)> {
    let ty = declaration.child_by_field_name("type")?;
    let ty = match ty.kind() {
        "nullable_type" => ty.child_by_field_name("type")?,
        _ => ty,
    };
    callee(ty, text)
}

/// A command by its own name, without its path or the backslash that skips an alias.
fn program_name(word: &str) -> &str {
    let name = word.rsplit('/').next().unwrap_or(word);
    name.strip_prefix('\\').unwrap_or(name)
}

/// How far into a shell command the program a runner starts is looked for.
const COMMAND_HEAD: usize = 4096;

/// Whether a command runs another one, or a script, that it is given as an argument.
fn starts_another(runner: &str) -> bool {
    matches!(
        runner,
        "command"
            | "sudo"
            | "doas"
            | "nohup"
            | "setsid"
            | "exec"
            | "nice"
            | "time"
            | "builtin"
            | "env"
            | "trap"
            | "xargs"
            | "timeout"
            | "stdbuf"
            | "coproc"
            | "find"
            | "bash"
            | "sh"
            | "zsh"
            | "dash"
            | "ksh"
            | "source"
            | "."
    )
}

/// Which of the arguments of `runner` it runs. The arguments may stop at the one asked about.
fn started_argument(runner: &str, arguments: &[Node], text: &str) -> Option<usize> {
    let word = |a: &Node| &text[a.start_byte()..a.end_byte()];
    let is_option = |a: &Node| a.kind() == "word" && word(a).starts_with('-');
    // `sudo FOO=1 run` runs `run` with `FOO` set: the assignment is no call.
    let is_assignment = |a: &Node| {
        a.kind() == "word"
            && word(a).split_once('=').is_some_and(|(name, _)| {
                !name.is_empty()
                    && !name.starts_with(|c: char| c.is_ascii_digit())
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            })
    };
    // An option may take the word after it, so no command is read behind one.
    let first_word = |at: usize| (!is_option(arguments.get(at)?)).then_some(at);
    let started = match runner {
        "bash" | "sh" | "zsh" | "dash" | "ksh" | "source" | "." => {
            arguments.iter().position(|a| !is_option(a))
        }
        // `timeout 5 run`
        "timeout" => first_word(0).and_then(|_| first_word(1)),
        // `stdbuf -oL run`: an option with its value in it takes no other word.
        "stdbuf" => {
            let attached = |a: &Node| is_option(a) && word(a).len() > 2;
            first_word(arguments.iter().position(|a| !attached(a))?)
        }
        // `coproc run`, `coproc { run; }` and `coproc NAME { run; }`
        "coproc" => {
            let group = arguments.iter().take(2).position(|a| word(a) == "{");
            let names_group = || {
                let after = arguments.first().map_or("", |a| &text[a.end_byte()..]);
                after.trim_start().starts_with(['{', '('])
            };
            match group {
                Some(at) => Some(at + 1),
                None => (!names_group()).then_some(0),
            }
        }
        // `find . -name x -exec run {} \;`, where each `-exec` starts one
        "find" => arguments
            .iter()
            .rposition(|a| matches!(word(a), "-exec" | "-execdir" | "-ok" | "-okdir"))
            .map(|at| at + 1),
        _ => first_word(arguments.iter().position(|a| !is_assignment(a))?),
    };
    started.filter(|&at| at < arguments.len())
}

/// The class a Scala `new Store(1)` builds.
fn scala_class<'t>(node: &Node<'t>) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    let class = node.named_children(&mut cursor).find(|c| {
        matches!(
            c.kind(),
            "type_identifier" | "generic_type" | "stable_type_identifier" | "compound_type"
        )
    })?;
    // `new Store(1) with T` builds a `Store`: the class is the base of the compound.
    match class.kind() {
        "compound_type" => {
            let base = class.child_by_field_name("base")?;
            match base.kind() {
                "applied_constructor_type" => base.named_child(0),
                _ => Some(base),
            }
        }
        _ => Some(class),
    }
}

/// A PHP method call `$o->name()`, `$o?->name()` or `Class::name()`. A method
/// named by a variable, as in `$o->$name()`, names no method and is no call here.
fn php_method<'t>(node: &Node<'t>, receiver: &str, text: &str) -> Option<(Node<'t>, Vec<String>)> {
    let name = node
        .child_by_field_name("name")
        .filter(|n| n.kind() == "name")?;
    Some((name, qualifier(node.child_by_field_name(receiver), text)))
}

/// The kinds that hold a name with its qualifier as a flat list of names.
fn is_dotted_path(node: &Node) -> bool {
    matches!(
        node.kind(),
        "qualified_name"
            | "scoped_type_identifier"
            | "stable_type_identifier"
            | "stable_identifier"
            | "nested_type_identifier"
    )
}

/// A name written with its namespace or outer types, as PHP's `\App\Store`, C#'s
/// `System.Text.StringBuilder`, Java's `Outer.Inner` and Rust's `a::Config` in a
/// struct expression: the last name is the callee and the names before it are
/// the qualifier. A generic name stands for its own name, not its arguments.
fn qualified_name<'t>(node: &Node<'t>, text: &str) -> Option<(Node<'t>, Vec<String>)> {
    let mut names = Vec::new();
    let mut pending = vec![*node];
    while let Some(at) = pending.pop() {
        let at = unwrap(at);
        if is_name(&at) {
            names.push(at);
            continue;
        }
        // C#'s `global::` only says the name starts at the root namespace.
        if at.kind() == "alias_qualified_name" {
            pending.extend(at.child_by_field_name("name"));
            continue;
        }
        let mut cursor = at.walk();
        pending.extend(at.named_children(&mut cursor));
    }
    names.sort_by_key(Node::start_byte);
    let last = names.pop()?;
    Some((last, names.iter().map(|n| name_text(n, text)).collect()))
}

/// A Bash word as a call names it: `run.sh` in `./x/run.sh` is the callee `sh`
/// with the qualifier `run`, as `callers run.sh` reads it, and the column is the
/// one the file name starts at. A word with an empty part, such as `.`, is
/// kept whole.
fn shell_file_name(node: &Node, text: &str) -> (String, Vec<String>, usize) {
    let raw = &text[node.start_byte()..node.end_byte()];
    // `\grep` skips an alias of `grep`; it is a call of `grep`, and the name starts after the backslash.
    let escaped = raw.len() > 1
        && raw.starts_with('\\')
        && raw[1..].starts_with(|c: char| c.is_alphanumeric() || c == '_');
    let (word, lead) = match escaped {
        true => (&raw[1..], 1),
        false => (raw, 0),
    };
    // A namespaced function, `lib::log`, is a path as `Lib::log` is elsewhere.
    if !word.contains('/') && word.contains("::") {
        let mut parts: Vec<&str> = word.split("::").collect();
        if parts.iter().all(|part| !part.is_empty()) {
            let callee = parts.pop().unwrap_or_default();
            let shift = lead + word.len() - callee.len();
            return (
                callee.to_string(),
                parts.into_iter().map(str::to_string).collect(),
                shift,
            );
        }
    }
    let at = word.rfind('/').map_or(0, |at| at + 1);
    let shift = lead + at;
    let mut parts: Vec<&str> = word[at..].split('.').collect();
    if parts.iter().any(|part| part.is_empty()) {
        return (word[at..].to_string(), Vec::new(), shift);
    }
    let callee = parts.pop().unwrap_or_default().to_string();
    (
        callee,
        parts.into_iter().map(str::to_string).collect(),
        shift,
    )
}

/// A call whose name and receiver are fields of the call node itself, as Java's
/// `object.name(...)`.
fn named_call<'t>(
    node: &Node<'t>,
    name: &str,
    receiver: &str,
    text: &str,
) -> Option<(Node<'t>, Vec<String>)> {
    let name_node = unwrap(node.child_by_field_name(name)?);
    if !is_name(&name_node) {
        return None;
    }
    Some((
        name_node,
        qualifier(node.child_by_field_name(receiver), text),
    ))
}

/// `Widget.new(3)` on a constant builds a `Widget`, as `new Widget()` does in
/// Java and C#, so it is a call of the constant rather than of a method `new`.
fn ruby_call<'t>(node: &Node<'t>, text: &str) -> Option<(Node<'t>, Vec<String>)> {
    let method = node.child_by_field_name("method")?;
    let receiver = node.child_by_field_name("receiver");
    let built = receiver.filter(|_| &text[method.start_byte()..method.end_byte()] == "new");
    match built.map(|r| (r.kind(), r)) {
        Some(("constant", constant)) => Some((constant, Vec::new())),
        Some(("scope_resolution", path)) => {
            let name = path.child_by_field_name("name")?;
            let scope = qualifier(path.child_by_field_name("scope"), text);
            Some((name, scope))
        }
        _ => named_call(node, "method", "receiver", text),
    }
}

/// A Rust call inside a macro's arguments, which the grammar leaves as tokens:
/// an identifier followed by a parenthesised group, as in `assert_eq!(load(x), 1)`.
/// A name after `fn` is a declaration inside the macro, not a call.
fn token_call<'t>(
    node: &Node<'t>,
    parent: Option<&str>,
    text: &str,
) -> Option<(Node<'t>, Vec<String>)> {
    if !matches!(parent, Some("token_tree" | "token_repetition")) {
        return None;
    }
    let mut group = node.next_sibling()?;
    // `name::<T>(` keeps its generic arguments as tokens before the group, and
    // `name!(` is a macro call of any delimiter, as outside a macro.
    if group.kind() == "::" && group.next_sibling().is_some_and(|n| n.kind() == "<") {
        let mut depth = 0i32;
        let mut at = group.next_sibling();
        while let Some(token) = at {
            depth += match token.kind() {
                "<" => 1,
                ">" => -1,
                ">>" => -2,
                _ => 0,
            };
            at = token.next_sibling();
            if depth <= 0 {
                break;
            }
        }
        group = at?;
    }
    let mut opens =
        group.kind() == "token_tree" && text.as_bytes().get(group.start_byte()) == Some(&b'(');
    if group.kind() == "!" {
        opens = group
            .next_sibling()
            .is_some_and(|g| g.kind() == "token_tree");
    }
    if !opens || node.prev_sibling().is_some_and(|p| p.kind() == "fn") {
        return None;
    }
    Some((*node, token_qualifier(node, text)))
}

/// The names written before `node` among the tokens of a macro: `a.b.` or `a::b::`.
fn token_qualifier(node: &Node, text: &str) -> Vec<String> {
    let mut qualifier = Vec::new();
    let mut at = *node;
    while let Some(sep) = at.prev_sibling().filter(|s| matches!(s.kind(), "::" | ".")) {
        let Some(part) = sep.prev_sibling().filter(is_name) else {
            break;
        };
        qualifier.push(name_text(&part, text));
        at = part;
    }
    qualifier.reverse();
    qualifier
}

/// A Rust struct built in the arguments of `vec!` or of an equality assertion, as
/// `vec![Row { id: 1 }]`: a capitalized name and braces that open with a `field:`, which no block
/// does. Other macros are left alone, as theirs can be patterns, those of `matches!` above all.
/// The blocks written in these can hold patterns and declarations of their own.
fn token_struct<'t>(
    node: &Node<'t>,
    parent: Node<'t>,
    text: &str,
) -> Option<(Node<'t>, Vec<String>)> {
    if parent.kind() != "token_tree" || !text[node.byte_range()].starts_with(char::is_uppercase) {
        return None;
    }
    let braces = node.next_sibling().filter(|g| {
        g.kind() == "token_tree"
            && text[g.byte_range()].starts_with('{')
            && g.named_child(0)
                .and_then(|field| field.next_sibling())
                .is_some_and(|colon| colon.kind() == ":")
    })?;
    if node
        .prev_sibling()
        .is_some_and(|kw| matches!(kw.kind(), "struct" | "union"))
    {
        return None;
    }
    // What follows the braces of a pattern, or those around it, follows no value: the `=>` of an
    // arm, its `|` or guard, the `=` of a `let`, the type of a parameter, the `in` of a `for`.
    let mut closed = std::iter::successors(Some(braces), |at| {
        at.parent().filter(|p| p.kind() == "token_tree")
    });
    if closed.any(|at| {
        at.next_sibling().is_some_and(|next| {
            // `in` is an identifier among the tokens of a macro.
            matches!(next.kind(), "=>" | "=" | "|" | "if" | ":") || &text[next.byte_range()] == "in"
        })
    }) {
        return None;
    }
    let mut at = parent;
    while at.kind() == "token_tree" {
        // `matches !` or `assert_matches !` among the tokens: what follows holds a pattern.
        if at.prev_sibling().is_some_and(|bang| {
            bang.kind() == "!"
                && bang
                    .prev_sibling()
                    .is_some_and(|name| text[name.byte_range()].ends_with("matches"))
        }) {
            return None;
        }
        at = at.parent()?;
    }
    let of = at.child_by_field_name("macro")?;
    let listed = matches!(
        &text[of.byte_range()],
        "vec" | "assert_eq" | "assert_ne" | "debug_assert_eq" | "debug_assert_ne"
    );
    listed.then(|| (*node, token_qualifier(node, text)))
}

/// A Go predeclared type, which no index is named after.
fn is_builtin_type(name: &str) -> bool {
    matches!(
        name,
        "bool"
            | "byte"
            | "rune"
            | "string"
            | "error"
            | "any"
            | "comparable"
            | "int"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "uint"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "uintptr"
            | "float32"
            | "float64"
            | "complex64"
            | "complex128"
    )
}

/// The name a callee expression ends in, and the qualifier before it. `None`
/// when the callee is no name: `(f)()`, `handlers[i]()`, a closure in a field.
fn callee<'t>(node: Node<'t>, text: &str) -> Option<(Node<'t>, Vec<String>)> {
    let asserted = node.kind() == "non_null_expression";
    let mut node = unwrap(node);
    // The grammar reads `await db.query<T>(sql)` as an await of `db.query`, applied to the
    // type arguments and the call, and `void api<T>(path)` or `!people.asks!(x)` the same
    // way with their operator, so the callee is the member the operator holds.
    let operand = match node.kind() {
        "await_expression" => text[node.start_byte()..].starts_with("await"),
        "unary_expression" => ["!", "void", "typeof", "delete", "-", "+", "~"]
            .iter()
            .any(|op| text[node.start_byte()..].starts_with(op)),
        _ => false,
    };
    if operand {
        node = unwrap(
            node.child_by_field_name("argument")
                .or_else(|| node.named_child(0))?,
        );
    }
    // TypeScript's grammar puts the `!` of `!on || this.drop!(w)` around the whole `||`; an
    // operator is no callee without parentheses, so the call is of what stands last.
    while asserted && node.kind() == "binary_expression" {
        node = unwrap(node.child_by_field_name("right")?);
    }
    // `(*fp)(2)` and `(self.f)()` call what the parentheses hold, and so does a
    // dereference in them.
    while node.kind() == "parenthesized_expression" {
        let mut cursor = node.walk();
        let mut inner = node.named_children(&mut cursor).next()?;
        // `(0, util.load)(1)`, as a bundler writes a call of an import, calls the last of the list,
        // and `(load as any)(1)` and `(<any>load)(1)` in TypeScript what they cast.
        loop {
            inner = match inner.kind() {
                "sequence_expression" | "type_assertion" => {
                    let mut cursor = inner.walk();
                    inner.named_children(&mut cursor).last()?
                }
                "as_expression" | "satisfies_expression" => inner.named_child(0)?,
                _ => break,
            };
        }
        let deref = matches!(inner.kind(), "unary_expression" | "pointer_expression")
            && text[inner.start_byte()..].starts_with('*');
        let target = match deref {
            true => inner
                .child_by_field_name("operand")
                .or_else(|| inner.child_by_field_name("argument"))
                .or_else(|| inner.named_child(0))?,
            false => inner,
        };
        node = unwrap(target);
    }
    if is_name(&node) {
        return Some((node, Vec::new()));
    }
    if is_dotted_path(&node) {
        return qualified_name(&node, text);
    }
    if let Some(path) = nested_path(&node, text) {
        return Some(path);
    }
    let (receiver, name) = member(&node)?;
    if !is_name(&name) {
        return None;
    }
    Some((name, qualifier(receiver, text)))
}

/// A C++ path of three names or more, `std::chrono::steady_clock::now`, which
/// the grammar nests to the right: the scope is the first name and the name is
/// the rest of the path. The last name is the callee and the names before it,
/// where each can be read, are the qualifier; one that cannot be read, such as
/// a template, ends the qualifier there.
fn nested_path<'t>(node: &Node<'t>, text: &str) -> Option<(Node<'t>, Vec<String>)> {
    let mut at = *node;
    let mut segments = Vec::new();
    let mut nested = false;
    while at.kind() == "qualified_identifier" {
        if let Some(scope) = at.child_by_field_name("scope") {
            match chain(&scope, text) {
                Some(names) => segments.extend(names),
                None => segments.clear(),
            }
        }
        at = unwrap(at.child_by_field_name("name")?);
        nested |= at.kind() == "qualified_identifier";
    }
    (nested && is_name(&at)).then_some((at, segments))
}

/// The segments a receiver names, as in `a::b` or `a.b.c`. Empty when the
/// receiver is anything else, such as a call, so the match cannot narrow on it.
fn qualifier(receiver: Option<Node>, text: &str) -> Vec<String> {
    receiver.and_then(|r| chain(&r, text)).unwrap_or_default()
}

/// How many links of a receiver are read. Each link is one recursive call, so a
/// chain thousands of links long would overflow the stack; a receiver this long
/// is read as having no qualifier.
const MAX_CHAIN: usize = 256;

fn chain(node: &Node, text: &str) -> Option<Vec<String>> {
    chain_within(node, text, 0)
}

fn chain_within(node: &Node, text: &str, depth: usize) -> Option<Vec<String>> {
    if depth > MAX_CHAIN {
        return None;
    }
    if let Some(base) = named_base(node, text) {
        return chain_within(&base, text, depth + 1);
    }
    let mut node = unwrap(*node);
    // In `[*b.c()]` the grammar puts the star on `b`, the receiver.
    if node.kind() == "list_splat" {
        node = node.named_child(0)?;
    }
    // Parentheses do not change the receiver: `(new Store)` is a `Store`.
    while node.kind() == "parenthesized_expression" {
        let mut cursor = node.walk();
        node = unwrap(node.named_children(&mut cursor).next()?);
    }
    // Kotlin's `super@Outer` is the base of an outer class: no name, as `super` is none.
    if node.kind() == "super_expression" {
        return Some(vec!["super".to_string()]);
    }
    if is_name(&node) {
        return Some(vec![name_text(&node, text)]);
    }
    if is_dotted_path(&node) || node.kind() == "alias_qualified_name" {
        let (name, mut segments) = qualified_name(&node, text)?;
        segments.push(name_text(&name, text));
        return Some(segments);
    }
    if let Some((name, mut segments)) = kotlin_type_path(&node, text) {
        segments.push(name_text(&name, text));
        return Some(segments);
    }
    // C++'s `(*this).f()` is `this->f()`.
    if node.kind() == "pointer_expression"
        && let Some(this) = node
            .child_by_field_name("argument")
            .filter(|a| a.kind() == "this" && text[node.start_byte()..].starts_with('*'))
    {
        return Some(vec![name_text(&this, text)]);
    }
    // Python's `type(self)` is `self.__class__`.
    if node.kind() == "call"
        && let Some(called) = node.child_by_field_name("function")
        && &text[called.start_byte()..called.end_byte()] == "type"
        && let Some(given) = node.child_by_field_name("arguments")
        && text[given.start_byte()..given.end_byte()].trim_matches(['(', ')', ' ']) == "self"
    {
        return Some(vec!["self".to_string(), "__class__".to_string()]);
    }
    // `new Store()` builds a `Store`, so a call on it is a call of `Store`'s method.
    let built = match node.kind() {
        "new_expression" => node
            .child_by_field_name("constructor")
            .or_else(|| node.child_by_field_name("type")),
        "instance_expression" => scala_class(&node),
        // Go's `Store{}` and `&Store{}` build a `Store`.
        "composite_literal" => node.child_by_field_name("type"),
        "unary_expression" if text[node.start_byte()..].starts_with('&') => node
            .child_by_field_name("operand")
            .filter(|o| o.kind() == "composite_literal"),
        "object_creation_expression" => node.child_by_field_name("type").or_else(|| {
            let mut cursor = node.walk();
            node.named_children(&mut cursor)
                .find(|c| matches!(c.kind(), "name" | "qualified_name" | "relative_scope"))
        }),
        _ => None,
    };
    // A call on a cast, `((Store) o).load()`, is a call on the type it names.
    if let Some(class) = built.or_else(|| cast_type(&node, text)) {
        return chain_within(&class, text, depth + 1);
    }
    // Ruby's `Widget.new(args)` builds a `Widget`, as `new Widget()` does elsewhere.
    if node.kind() == "call" {
        let method = node.child_by_field_name("method");
        if let (Some(method), Some(class)) = (method, node.child_by_field_name("receiver"))
            && &text[method.start_byte()..method.end_byte()] == "new"
        {
            return chain_within(&class, text, depth + 1);
        }
    }
    // `<Foo as Trait>::go()` and `<Foo>::go()` call `go` of `Foo`.
    if node.kind() == "bracketed_type" {
        let mut cursor = node.walk();
        let inner = node.named_children(&mut cursor).next()?;
        let named = match inner.kind() {
            "qualified_type" => inner.child_by_field_name("type")?,
            _ => inner,
        };
        return chain_within(&named, text, depth + 1);
    }
    // Python and Kotlin write no `new`: a call of a capitalised name, `Store(1)`,
    // builds a `Store`, so a call on it is a call on `Store`.
    let constructor = match node.kind() {
        "call" => node.child_by_field_name("function"),
        "call_expression" if node.child_by_field_name("function").is_none() => node.named_child(0),
        _ => None,
    };
    if let Some(class) = constructor
        && let Some(segments) = chain_within(&class, text, depth + 1)
        && (segments
            .last()
            .and_then(|last| last.chars().next())
            .is_some_and(char::is_uppercase)
            // Python's `super().go()` calls `go` of a base class.
            || segments == ["super"])
        && !matches!(node.kind(), "call" if node.child_by_field_name("method").is_some())
    {
        return Some(segments);
    }
    if let Some((name, mut segments)) = nested_path(&node, text) {
        segments.push(name_text(&name, text));
        return Some(segments);
    }
    let (receiver, name) = member(&node)?;
    if !is_name(&name) {
        return None;
    }
    // Ruby's `::Widget` names the top-level constant: a path with no scope.
    let mut segments = match receiver {
        Some(receiver) => chain_within(&receiver, text, depth + 1)?,
        None if node.kind() == "scope_resolution" => Vec::new(),
        None => return None,
    };
    segments.push(name_text(&name, text));
    Some(segments)
}

/// Wrappers around a callee that name it in a field: `f::<T>` is a generic
/// function, `Vec<T>` a generic type.
fn unwrap(node: Node) -> Node {
    const WRAPPERS: [&str; 7] = [
        "generic_function",
        "template_function",
        "generic_type",
        "generic_name",
        "template_method",
        "dependent_name",
        "template_type",
    ];
    // A loop and not a recursion: thousands of assertions in a row would overflow the stack.
    let mut node = node;
    loop {
        // `a!.b()` in TypeScript and C#, `a?.b()` after a Rust `?` and `a!!.b()` in Kotlin read
        // the value they follow, as parentheses do.
        let asserts = match node.kind() {
            "non_null_expression" | "try_expression" => true,
            "unary_expression" | "postfix_unary_expression" => node
                .child(node.child_count().saturating_sub(1))
                .is_some_and(|c| matches!(c.kind(), "!!" | "!")),
            _ => false,
        };
        let inner = if asserts {
            // `this` is a word and no named node in C#
            node.child(0)
        } else if WRAPPERS.contains(&node.kind()) {
            node.child_by_field_name("function")
                .or_else(|| node.child_by_field_name("name"))
                .or_else(|| node.named_child(0))
        } else {
            None
        };
        match inner {
            Some(inner) => node = inner,
            None => return node,
        }
    }
}

/// A node that names something, as a bare name, `self`, or a type's name.
fn is_name(node: &Node) -> bool {
    let kind = node.kind();
    let scoped = ["scoped", "qualified", "stable", "nested"]
        .iter()
        .any(|prefix| kind.starts_with(prefix));
    let leaf = kind.ends_with("identifier") && !scoped;
    leaf || matches!(
        kind,
        "operator_name"
            | "self"
            | "this"
            | "super"
            | "base"
            | "crate"
            | "name"
            | "constant"
            | "variable_name"
            | "relative_scope"
            | "this_expression"
            | "super_expression"
    )
}

fn name_text(node: &Node, text: &str) -> String {
    text[node.start_byte()..node.end_byte()]
        .trim_start_matches(|c: char| {
            (c == '$' && node.kind() == "variable_name") || (c == '#' && is_private_name(node))
        })
        .to_string()
}

/// A JavaScript private name is written `#secret`, and the `#` is not part of
/// the name: `this.#secret()` calls `secret`.
fn is_private_name(node: &Node) -> bool {
    node.kind() == "private_property_identifier"
}

/// The receiver and the name of a member access, by the grammar's kind and
/// field names. A kind can appear with different fields in different grammars
/// (C's `field_expression` names its receiver `argument`, Rust's `value`).
fn member<'t>(node: &Node<'t>) -> Option<(Option<Node<'t>>, Node<'t>)> {
    const MEMBERS: [(&str, &str, &str); 14] = [
        ("nullsafe_member_access_expression", "object", "name"),
        ("scoped_identifier", "path", "name"),
        ("field_expression", "value", "field"),
        ("field_expression", "argument", "field"),
        ("attribute", "object", "attribute"),
        ("member_expression", "object", "property"),
        ("selector_expression", "operand", "field"),
        ("field_access", "object", "field"),
        ("member_access_expression", "expression", "name"),
        ("member_access_expression", "object", "name"),
        ("qualified_identifier", "scope", "name"),
        ("scope_resolution", "scope", "name"),
        ("qualified_type", "package", "name"),
        ("call", "receiver", "method"),
    ];
    // A Ruby call with arguments is a call made, not a property to read a
    // chain through: in `File.read(path).strip` the receiver names no path.
    if node.kind() == "call" && node.child_by_field_name("arguments").is_some() {
        return None;
    }
    // C#'s `a?.b()` wraps the call's name in a binding that follows the receiver.
    if node.kind() == "conditional_access_expression" {
        let mut cursor = node.walk();
        let binding = node
            .named_children(&mut cursor)
            .find(|c| c.kind() == "member_binding_expression")?;
        return Some((
            node.child_by_field_name("condition"),
            binding.child_by_field_name("name")?,
        ));
    }
    // Kotlin's grammar names no fields: the receiver comes first, the name last.
    if node.kind() == "navigation_expression" {
        let mut cursor = node.walk();
        let mut named = node.named_children(&mut cursor);
        let receiver = named.next()?;
        return Some((Some(receiver), named.last()?));
    }
    let mut bare = None;
    for (kind, receiver, name) in MEMBERS {
        if kind != node.kind() {
            continue;
        }
        let Some(name_node) = node.child_by_field_name(name).map(unwrap) else {
            continue;
        };
        match node.child_by_field_name(receiver) {
            Some(receiver_node) => return Some((Some(receiver_node), name_node)),
            None => {
                bare.get_or_insert((None, name_node));
            }
        }
    }
    bare
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Each call as `qualifier::callee line:column in enclosing`, in source order.
    fn sites(file: &str, src: &str) -> Vec<String> {
        let spec = crate::lang::detect(Path::new(file)).unwrap();
        call_sites(src, &spec)
            .iter()
            .map(|s| {
                let qualified: String = s.qualifier.iter().map(|q| format!("{q}::")).collect();
                let within = s.enclosing.as_ref().map_or("-".to_string(), Symbol::label);
                format!(
                    "{qualified}{} {}:{} in {within}",
                    s.callee, s.line, s.column
                )
            })
            .collect()
    }

    #[test]
    fn rust_patterns_and_declarations_in_those_macros_are_not_calls() {
        for pattern in [
            "match x { Row { id: 1 } => 1, _ => 2 }",
            "match x { Some(Row { id: a }) => a, _ => 2 }",
            "match x { Outer { row: Row { id: b } } => b }",
            "match x { (Row { id: a }, _) => a }",
            "match x { Row { id: 1 } | Row { id: 2 } => 0, _ => 1 }",
            "match x { Row { id: n } if n > 0 => 1, _ => 0 }",
            "{ let Row { id: a } = r; a }",
            "{ let (Row { id: a }, b) = r; a }",
            "if let Row { id: 1 } = r { 2 } else { 3 }",
            "rows.map(|Row { id: n }| n)",
            "{ for Row { id: n } in rows {} }",
            "assert_matches!(x, Row { id: 1 })",
            "debug_assert_matches!(x, Some(Row { id: 1 }))",
            "{ struct Row { id: u8 } 0 }",
        ] {
            let src = format!("fn f() {{\nassert_eq!({pattern}, 0);\n}}\n");
            let found = sites("a.rs", &src);
            assert!(
                !found.iter().any(|s| s.contains("Row ")),
                "{pattern}: {found:?}"
            );
        }
        for built in [
            "match k { 1 => Row { id: 1 }, _ => other }",
            "Row { id: 1 } == other",
            "Row { id: 1 }.clone()",
            "rows.map(|x| Row { id: x })",
            "Some(Row { id: 1 })",
            "if a { Row { id: 1 } } else { b }",
            "Outer { row: Row { id: 1 } }",
        ] {
            let src = format!("fn f() {{\nassert_eq!({built}, x);\n}}\n");
            let found = sites("a.rs", &src);
            assert!(
                found.iter().any(|s| s.starts_with("Row ")),
                "{built}: {found:?}"
            );
        }
    }

    /// A file that the grammar cannot read as it is has the macros of its
    /// prototypes blanked. A statement under `if (x)`, or under a macro written
    /// with no semicolon, is no such macro.
    #[test]
    fn a_c_statement_on_its_own_line_is_not_taken_for_the_macros_of_a_prototype() {
        let c = r"int __must_check g(void);
static void f(int x) {
    if (x)
        __relax();
    else if (!x)
        __stop(x);
    while (x--)
        __writel(x, 0); /* one */
}
";
        assert_eq!(
            sites("a.c", c),
            [
                "__relax 4:9 in fn f",
                "__stop 6:9 in fn f",
                "__writel 8:9 in fn f",
            ]
        );
    }

    #[test]
    fn a_c_call_under_a_macro_with_no_semicolon_is_not_taken_for_an_attribute() {
        let c = r"int __must_check g(void);
static void f(int x) {
    CHECK((x))
    ASSERT_TRUE(!empty());
}
";
        let found = sites("a.c", c);
        for call in ["ASSERT_TRUE 4:5 in fn f", "empty 4:18 in fn f"] {
            assert!(found.iter().any(|s| s == call), "{found:?}");
        }
    }

    /// A C file that does not parse can have an operator where a callee stands.
    #[test]
    fn an_operator_read_as_a_c_callee_is_no_call_of_its_right_side() {
        assert_eq!(sites("a.c", "((a<(b); ()\n"), [""; 0]);
    }

    /// A field chain thousands of links deep used to overflow the stack while its
    /// receiver was read; past the limit the call keeps its name and loses its
    /// qualifier, as any receiver it cannot read does.
    #[test]
    fn a_receiver_chain_deeper_than_the_limit_is_not_read_and_does_not_overflow() {
        let links = 20_000;
        let mut src = String::from("fn f() {\nx\n");
        for _ in 0..links {
            src.push_str(".a\n");
        }
        src.push_str(".b();\n}\n");
        assert_eq!(
            sites("chain.rs", &src),
            [format!("b {}:2 in fn f", links + 3)]
        );
    }

    /// A receiver that ends in thousands of `?`, `!` or `!!` used to overflow the stack
    /// while the assertions were peeled off it.
    #[test]
    fn a_receiver_with_thousands_of_assertions_does_not_overflow() {
        let depth = 20_000;
        for (file, head, mark, tail, line) in [
            ("a.rs", "fn f() {\n", "?", ".b();\n}\n", 2),
            ("a.ts", "function f() {\n", "!", ".b();\n}\n", 2),
            ("a.kt", "fun f() {\n", "!!", ".b()\n}\n", 2),
        ] {
            let src = format!("{head}a{}{tail}", mark.repeat(depth));
            let found = sites(file, &src);
            assert_eq!(found.len(), 1, "{file}: {found:?}");
            assert!(found[0].starts_with("a::b "), "{file}: {}", found[0]);
            assert!(found[0].contains(&format!(" {line}:")), "{file}");
        }
    }

    /// A prototype whose name is wrapped in thousands of parentheses used to
    /// overflow the stack while its name was read for the call sites.
    #[test]
    fn a_prototype_with_a_deeply_wrapped_name_does_not_overflow() {
        let depth = 20_000;
        let mut src = String::from("int \n");
        for _ in 0..depth {
            src.push_str("(\n");
        }
        src.push('f');
        for _ in 0..depth {
            src.push_str(")\n");
        }
        src.push_str("(void);\nvoid g(void) { f(); }\n");
        let line = 2 * depth + 3;
        assert_eq!(sites("wrapped.c", &src), [format!("f {line}:16 in fn g")]);
    }

    #[test]
    fn rust_method_chains_and_qualified_paths() {
        let src = "fn run(a: &Vec<u8>) -> usize {\n    a.iter().count() + helper::pick(3)\n}\n";
        assert_eq!(
            sites("a.rs", src),
            [
                "a::iter 2:7 in fn run",
                "count 2:14 in fn run",
                "helper::pick 2:32 in fn run",
            ]
        );
    }

    #[test]
    fn rust_self_turbofish_and_module_paths_keep_their_qualifier() {
        let src = "impl Index {\n\
                   \x20   fn load(path: &str) -> Index {\n\
                   \x20       let raw = std::fs::read(path);\n\
                   \x20       Self::decode(raw.unwrap_or_default())\n\
                   \x20   }\n\
                   \x20   fn reload(&self) {\n\
                   \x20       self.load(\"x\");\n\
                   \x20       let v = parse::<u8>(b\"1\");\n\
                   \x20       let w = Vec::<u8>::with_capacity(2);\n\
                   \x20       super::shared::touch(&w, v);\n\
                   \x20   }\n\
                   }\n";
        assert_eq!(
            sites("a.rs", src),
            [
                "std::fs::read 3:28 in fn Index::load",
                "Index::decode 4:15 in fn Index::load",
                "raw::unwrap_or_default 4:26 in fn Index::load",
                "self::load 7:14 in fn Index::reload",
                "parse 8:17 in fn Index::reload",
                "Vec::with_capacity 9:28 in fn Index::reload",
                "super::shared::touch 10:24 in fn Index::reload",
            ]
        );
    }

    #[test]
    fn rust_strings_and_comments_hold_no_calls_but_macro_arguments_do() {
        let src = "fn main() {\n\
                   \x20   // open(path) is mentioned here\n\
                   \x20   let msg = \"call load(x) now\";\n\
                   \x20   println!(\"{}\", load(msg));\n\
                   \x20   /* save(x) */ let _ = r#\"fn q() { drop(1) }\"#;\n\
                   }\n";
        assert_eq!(
            sites("a.rs", src),
            ["println 4:5 in fn main", "load 4:20 in fn main"]
        );
    }

    #[test]
    fn rust_turbofish_calls_and_nested_macros_in_macro_arguments_are_calls() {
        let src = "fn main() {\n\
                   \x20   assert_eq!(parse::<u8>(s), 1);\n\
                   \x20   assert!(matches!(load(x), Some(_)));\n\
                   \x20   assert!(db.read::<Vec<u8>>(k).is_some());\n\
                   }\n";
        assert_eq!(
            sites("a.rs", src),
            [
                "assert_eq 2:5 in fn main",
                "parse 2:16 in fn main",
                "assert 3:5 in fn main",
                "matches 3:13 in fn main",
                "load 3:22 in fn main",
                "Some 3:31 in fn main",
                "assert 4:5 in fn main",
                "db::read 4:16 in fn main",
                "is_some 4:35 in fn main",
            ]
        );
    }

    #[test]
    fn rust_structs_built_in_vec_and_equality_assertions_are_calls() {
        let src = "fn f() {\n\
                   let a = vec![Row { id: 1 }, db::Row { id: 2 }];\n\
                   assert_eq!(x, Some(Shape::Square { side: 2 }));\n\
                   assert!(matches!(x, Err { code: 1, .. }));\n\
                   assert_eq!(matches!(x, Pat { a: 1 }), Ready {});\n\
                   other!(Named { id: 1 });\n\
                   let b = vec![if y == Limit { 1 } else { 2 }];\n}\n";
        assert_eq!(
            sites("a.rs", src),
            [
                "vec 2:9 in fn f",
                "Row 2:14 in fn f",
                "db::Row 2:33 in fn f",
                "assert_eq 3:1 in fn f",
                "Some 3:15 in fn f",
                "Shape::Square 3:27 in fn f",
                "assert 4:1 in fn f",
                "matches 4:9 in fn f",
                "assert_eq 5:1 in fn f",
                "matches 5:12 in fn f",
                "other 6:1 in fn f",
                "vec 7:9 in fn f",
            ]
        );
    }

    #[test]
    fn rust_default_and_union_called_in_macro_arguments_are_calls() {
        let src = "fn main() {\n\
                   \x20   assert_eq!(Settings::default().window, None);\n\
                   \x20   assert!(union(1) == default());\n\
                   }\n";
        assert_eq!(
            sites("a.rs", src),
            [
                "assert_eq 2:5 in fn main",
                "Settings::default 2:26 in fn main",
                "assert 3:5 in fn main",
                "union 3:13 in fn main",
                "default 3:25 in fn main",
            ]
        );
    }

    #[test]
    fn rust_calls_in_a_repetition_of_a_macro_rules_body_are_calls() {
        let src = "macro_rules! m {\n\
                   \x20   ($f:ident) => {\n\
                   \x20       $( let v = fields!(@get $f); load($f); )*\n\
                   \x20   };\n\
                   }\n";
        assert_eq!(
            sites("a.rs", src),
            ["fields 3:20 in macro m", "load 3:38 in macro m",]
        );
    }

    #[test]
    fn rust_calls_split_across_lines_and_awaits_keep_their_names() {
        let src = "async fn fetch(client: &Client) -> Result<Body> {\n\
                   \x20   let body = client\n\
                   \x20       .get(url())\n\
                   \x20       .send()\n\
                   \x20       .await?\n\
                   \x20       .text()\n\
                   \x20       .await?;\n\
                   \x20   let pick = client.get;\n\
                   \x20   Ok(body)\n\
                   }\n";
        assert_eq!(
            sites("a.rs", src),
            [
                "client::get 3:10 in fn fetch",
                "url 3:14 in fn fetch",
                "send 4:10 in fn fetch",
                "text 6:10 in fn fetch",
                "Ok 9:5 in fn fetch",
            ]
        );
    }

    #[test]
    fn python_decorators_are_not_calls_but_their_arguments_are() {
        let src = "@register(make_key())\ndef handler():\n    pass\n\nshared = Store()\n";
        assert_eq!(
            sites("a.py", src),
            ["make_key 1:11 in -", "Store 5:10 in -"]
        );
    }

    #[test]
    fn python_a_call_starred_into_print_is_read() {
        let src = "print(a, *b.c())\nprint(a, *f())\nprint(a, *x.y().z(), **d.e())\n";
        assert_eq!(
            sites("a.py", src),
            [
                "print 1:1 in -",
                "b::c 1:13 in -",
                "print 2:1 in -",
                "f 2:11 in -",
                "print 3:1 in -",
                "x::y 3:13 in -",
                "z 3:17 in -",
                "d::e 3:26 in -",
            ]
        );
    }

    /// As the first item of a list, the grammar puts the star on the receiver.
    #[test]
    fn python_a_starred_method_call_keeps_its_receiver() {
        let src = "[*self.rows()]\n[*a.b.c()]\ndef f():\n    return 1, *self.rows()\n";
        assert_eq!(
            sites("a.py", src),
            [
                "self::rows 1:8 in -",
                "a::b::c 2:7 in -",
                "self::rows 4:21 in fn f",
            ]
        );
    }

    #[test]
    fn python_super_module_paths_chains_and_f_strings() {
        let src = "import pkg.mod as m\n\
                   \n\
                   def run(items):\n\
                   \x20   # close(items) is only a comment\n\
                   \x20   label = f\"{render(items)} of {len(items)}\"\n\
                   \x20   return m.build(sorted(items)).finish(text=\"stop()\")\n";
        assert_eq!(
            sites("a.py", src),
            [
                "render 5:16 in fn run",
                "len 5:35 in fn run",
                "m::build 6:14 in fn run",
                "sorted 6:20 in fn run",
                "finish 6:35 in fn run",
            ]
        );
    }

    #[test]
    fn python_methods_in_a_class_and_super_calls() {
        let src = "import functools\n\n\
                   class Store(Base):\n\
                   \x20   \"\"\"Holds rows; mentions save(x).\"\"\"\n\n\
                   \x20   @functools.lru_cache(maxsize=4)\n\
                   \x20   @cache\n\
                   \x20   def get(self, key):\n\
                   \x20       return super().get(key) or Row(key).load(self.db.conn())\n";
        assert_eq!(
            sites("a.py", src),
            [
                "super 9:16 in fn Store::get",
                "super::get 9:24 in fn Store::get",
                "Row 9:36 in fn Store::get",
                "Row::load 9:45 in fn Store::get",
                "self::db::conn 9:58 in fn Store::get",
            ]
        );
    }

    #[test]
    fn javascript_optional_chaining_new_and_template_substitutions() {
        let src = "import { load } from './store';\n\n\
                   export async function sync(db) {\n\
                   \x20 const rows = await db?.fetch?.(url(db));\n\
                   \x20 const obj = new Client(opts).connect();\n\
                   \x20 return `${render(rows)} rows`;\n\
                   }\n";
        assert_eq!(
            sites("a.js", src),
            [
                "db::fetch 4:26 in fn sync",
                "url 4:34 in fn sync",
                "Client 5:19 in fn sync",
                "Client::connect 5:32 in fn sync",
                "render 6:13 in fn sync",
            ]
        );
    }

    #[test]
    fn typescript_calls_after_an_interface_of_generic_call_signatures_are_found() {
        let src = "export interface Handlers<E extends Env, P extends string> {\n\
                   \x20 <I extends Input = {}, R extends HandlerResponse<any> = any, E2 extends Env = E>(\n\
                   \x20   handler1: H<E2, P, I, R>\n\
                   \x20 ): [H<E2, P, I, R>]\n\n\
                   \x20 // handler x2\n\
                   \x20 <\n\
                   \x20   I extends Input = {},\n\
                   \x20   I2 extends Input = I,\n\
                   \x20   R extends HandlerResponse<any> = any,\n\
                   \x20   R2 extends HandlerResponse<any> = any,\n\
                   \x20   E2 extends Env = E,\n\
                   \x20   E3 extends Env = IntersectNonAnyTypes<[E, E2]>,\n\
                   \x20 >(\n\
                   \x20   handler1: H<E2, P, I, R>,\n\
                   \x20   handler2: H<E3, P, I2, R2>\n\
                   \x20 ): [H<E2, P, I, R>, H<E3, P, I2, R2>]\n\
                   }\n\n\
                   class Factory {\n\
                   \x20 make = (o?: X): Hono<E> => {\n\
                   \x20   const app = new Hono<E>(o)\n\
                   \x20   app.go()\n\
                   \x20   return app\n\
                   \x20 }\n\
                   }\n";
        assert_eq!(
            sites("a.ts", src),
            [
                "Hono 22:21 in fn Factory::make",
                "app::go 23:9 in fn Factory::make"
            ]
        );
    }

    #[test]
    fn typescript_class_members_subscripts_and_decorators() {
        let src = "@Component({ selector: 'x' })\n\
                   export class View {\n\
                   \x20 // run() is a comment\n\
                   \x20 handle = (e: Event) => this.emit(e);\n\
                   \x20 go() { const f = this.handle; handlers[key](); return \"go()\"; }\n\
                   }\n";
        assert_eq!(sites("a.ts", src), ["View::emit 4:31 in fn View::handle"]);
    }

    #[test]
    fn go_package_calls_chains_and_method_values() {
        let src = "package main\n\n\
                   import \"strings\"\n\n\
                   func (s *Server) Name() string {\n\
                   \treturn strings.ToUpper(s.name)\n\
                   }\n\n\
                   func main() {\n\
                   \tb := NewBuilder().\n\
                   \t\tAdd(1)\n\
                   \tf := s.Name\n\
                   \tdefer b.Close()\n\
                   \tgo run()\n\
                   \tvar t = []byte(strings.TrimSpace(\" x \"))\n\
                   }\n";
        assert_eq!(
            sites("a.go", src),
            [
                "strings::ToUpper 6:17 in fn Server::Name",
                "NewBuilder 10:7 in fn main",
                "Add 11:3 in fn main",
                "b::Close 13:10 in fn main",
                "run 14:5 in fn main",
                "strings::TrimSpace 15:25 in fn main",
            ]
        );
    }

    #[test]
    fn java_method_calls_and_constructors_keep_their_receivers() {
        let src = "import java.util.List;\n\n\
                   class Store {\n\
                   \x20   // load(x) in a comment\n\
                   \x20   List<String> load(String path) {\n\
                   \x20       String s = Files.readString(path);\n\
                   \x20       return new ArrayList<String>(this.cache.get(path));\n\
                   \x20   }\n\
                   }\n";
        assert_eq!(
            sites("Store.java", src),
            [
                "Files::readString 6:26 in fn Store::load",
                "ArrayList 7:20 in fn Store::load",
                "this::cache::get 7:49 in fn Store::load",
            ]
        );
    }

    #[test]
    fn cpp_delegating_constructor_is_a_call_but_a_member_initializer_is_not() {
        let src = "namespace ledger {\n\
                   class Stack {\n\
                   public:\n\
                   \x20   Stack() : Stack(16) {}\n\
                   \x20   Stack(int cap) : items_(cap) {}\n\
                   \x20   int items_;\n\
                   };\n\
                   }\n";
        assert_eq!(
            sites("ledger.cpp", src),
            ["Stack 4:15 in fn ledger::Stack::Stack"]
        );
    }

    /// A delegation may name its own class with the qualifier the class is
    /// known by, but a qualifier that names another class is not a call of this
    /// one.
    #[test]
    fn cpp_qualified_self_delegation_is_a_call_of_the_class() {
        let src = "namespace ledger {\n\
                   class Stack {\n\
                   public:\n\
                   \x20   Stack(int cap) : Stack::Stack(cap) {}\n\
                   \x20   Stack(int a, int b) : Other::Stack(a) {}\n\
                   };\n\
                   }\n";
        assert_eq!(
            sites("ledger.cpp", src),
            ["Stack::Stack 4:29 in fn ledger::Stack::Stack"]
        );
    }

    /// A C++ struct delegates to its own constructor the way a class does.
    #[test]
    fn cpp_struct_delegating_constructor_is_a_call_of_the_struct() {
        let src = "struct Pair {\n  Pair(int a, int b) : Pair(a) {}\n  Pair(int a) {}\n};\n";
        assert_eq!(sites("pair.cpp", src), ["Pair 2:24 in fn Pair::Pair"]);
    }

    /// Structs without methods, in C, Rust and Go, do not own any call; a call
    /// beside them stays a call of the function it sits in.
    #[test]
    fn structs_without_methods_do_not_change_who_calls_what() {
        let c = "struct P { int x; };\nint f(void) { return g(); }\n";
        assert_eq!(sites("p.c", c), ["g 2:22 in fn f"]);
        let rust = "struct Foo { x: i32 }\nfn f() -> i32 { g() }\n";
        assert_eq!(sites("f.rs", rust), ["g 2:17 in fn f"]);
        let go = "package main\n\ntype Foo struct{ x int }\n\nfunc f() int { return g() }\n";
        assert_eq!(sites("f.go", go), ["g 5:23 in fn f"]);
    }

    #[test]
    fn scala_this_applied_in_a_method_is_not_a_constructor_call() {
        let src =
            "class Store {\n  def get(i: Int): Int = this(i)\n  def apply(i: Int): Int = i\n}\n";
        let got = sites("Store.scala", src);
        assert!(!got.iter().any(|s| s.starts_with("Store ")), "{got:?}");
    }

    #[test]
    fn scala_this_auxiliary_constructor_call_is_a_call_of_the_class() {
        let src = "class Store(val name: String) {\n\
                   \x20 def this() = this(\"default\")\n\
                   }\n";
        assert_eq!(sites("Store.scala", src), ["Store 2:16 in fn Store::Store"]);
    }

    #[test]
    fn kotlin_this_delegation_in_a_secondary_constructor_is_a_call_of_the_class() {
        let src = "class Order(val id: Int) {\n\
                   \x20   constructor(id: Int, count: Int) : this(id) {\n\
                   \x20   }\n\
                   }\n";
        assert_eq!(sites("Order.kt", src), ["Order 2:40 in fn Order::Order"]);
    }

    #[test]
    fn csharp_this_constructor_initializer_is_a_call_of_the_class() {
        let src = "class Account {\n\
                   \x20   public Account() : this(0m) { }\n\
                   \x20   public Account(decimal opening) { }\n\
                   }\n";
        assert_eq!(
            sites("Account.cs", src),
            ["Account 2:24 in fn Account::Account"]
        );
    }

    #[test]
    fn java_this_constructor_call_is_a_call_of_the_class() {
        let src = "class Chain {\n\
                   \x20   Chain() {\n\
                   \x20       this(0);\n\
                   \x20   }\n\
                   \x20   Chain(int size) {\n\
                   \x20   }\n\
                   }\n";
        assert_eq!(sites("Chain.java", src), ["Chain 3:9 in fn Chain::Chain"]);
    }

    #[test]
    fn csharp_member_calls_and_constructors_chain_without_names() {
        let src = "using System.IO;\n\nclass Store\n{\n\
                   \x20   // Load() in a comment\n\
                   \x20   public string Load(string path)\n    {\n\
                   \x20       var text = File.ReadAllText(path);\n\
                   \x20       return new StringBuilder().Append(text).ToString();\n    }\n}\n";
        assert_eq!(
            sites("Store.cs", src),
            [
                "File::ReadAllText 8:25 in fn Store::Load",
                "StringBuilder 9:20 in fn Store::Load",
                "StringBuilder::Append 9:36 in fn Store::Load",
                "ToString 9:49 in fn Store::Load",
            ]
        );
    }

    #[test]
    fn csharp_null_conditional_calls_are_calls_too() {
        let src = "class Run\n{\n    void Go()\n    {\n\
                   \x20       _log?.Info(\"x\");\n\
                   \x20       Cache.Items?.Clear();\n\
                   \x20       a?.b.C(1);\n    }\n}\n";
        assert_eq!(
            sites("Run.cs", src),
            [
                "_log::Info 5:15 in fn Run::Go",
                "Cache::Items::Clear 6:22 in fn Run::Go",
                "a::b::C 7:14 in fn Run::Go",
            ]
        );
    }

    #[test]
    fn cpp_calls_and_constructions_through_a_path_of_three_names_keep_their_qualifier() {
        let src = "void f() {\n\
                   \x20 std::chrono::steady_clock::now();\n\
                   \x20 ns::Store::open();\n\
                   \x20 auto p = new ns::inner::Store(1);\n}\n";
        assert_eq!(
            sites("a.cpp", src),
            [
                "std::chrono::steady_clock::now 2:30 in fn f",
                "ns::Store::open 3:14 in fn f",
                "ns::inner::Store 4:27 in fn f"
            ]
        );
    }

    #[test]
    fn cpp_member_calls_with_template_arguments_keep_their_receiver() {
        let src = "void f() {\n\
                   \x20 reader.read<int>(3);\n\
                   \x20 reader->read<int>(3);\n\
                   \x20 reader.template read<int>(3);\n}\n";
        assert_eq!(
            sites("a.cpp", src),
            [
                "reader::read 2:10 in fn f",
                "reader::read 3:11 in fn f",
                "reader::read 4:19 in fn f"
            ]
        );
    }

    #[test]
    fn a_construction_through_a_qualified_type_name_is_a_call_of_the_type() {
        let java = "class A {\n void f() {\n  new Outer.Inner();\n  new pkg.Outer<T>(1);\n  new Outer.Inner().run();\n }\n}\n";
        assert_eq!(
            sites("A.java", java),
            [
                "Outer::Inner 3:13 in fn A::f",
                "pkg::Outer 4:11 in fn A::f",
                "Outer::Inner 5:13 in fn A::f",
                "Outer::Inner::run 5:21 in fn A::f"
            ]
        );
        let csharp = "class A {\n void F() {\n  new Outer.Inner();\n  new ns.Outer<T>(1);\n }\n}\n";
        assert_eq!(
            sites("a.cs", csharp),
            ["Outer::Inner 3:13 in fn A::F", "ns::Outer 4:10 in fn A::F"]
        );
        let scala = "object A {\n def f() = {\n  new pkg.Outer.Inner(1)\n }\n}\n";
        assert_eq!(
            sites("a.scala", scala),
            ["pkg::Outer::Inner 3:17 in fn A::f"]
        );
        let rust = "fn f() {\n    a::b::Config { x: 1 };\n}\n";
        assert_eq!(sites("a.rs", rust), ["a::b::Config 2:11 in fn f"]);
    }

    #[test]
    fn ruby_calls_on_a_namespaced_constant_keep_the_namespace() {
        let src = "def f\n  Billing::Invoice.send_all\n  A::B::C.run(1)\n  Billing::Invoice.new.pay\nend\n";
        assert_eq!(
            sites("a.rb", src),
            [
                "Billing::Invoice::send_all 2:20 in fn f",
                "A::B::C::run 3:11 in fn f",
                "Billing::Invoice 4:12 in fn f",
                "Billing::Invoice::pay 4:24 in fn f"
            ]
        );
    }

    #[test]
    fn csharp_calls_through_the_global_alias_keep_the_namespace() {
        let src = "class A {\n void F() {\n  global::System.Console.WriteLine(1);\n  global::Util.Run(2);\n  new global::Ns.Box().Open();\n }\n}\n";
        assert_eq!(
            sites("a.cs", src),
            [
                "System::Console::WriteLine 3:26 in fn A::F",
                "Util::Run 4:16 in fn A::F",
                "Ns::Box 5:18 in fn A::F",
                "Ns::Box::Open 5:24 in fn A::F"
            ]
        );
    }

    #[test]
    fn go_composite_literals_of_a_package_type_keep_the_package() {
        let src = "package p\n\nfunc f() {\n\ts := &http.Server{Addr: a}\n\tc := http.Client{}\n\tb := Box[int]{}\n}\n";
        assert_eq!(
            sites("a.go", src),
            [
                "http::Server 4:13 in fn f",
                "http::Client 5:12 in fn f",
                "Box 6:7 in fn f"
            ]
        );
    }

    #[test]
    fn ruby_call_on_a_new_object_is_a_call_of_its_class() {
        let src =
            "def f\n  Widget.new.run\n  Widget.new(1).run\n  Shop::Widget.new(2).run(3)\nend\n";
        assert_eq!(
            sites("a.rb", src),
            [
                "Widget 2:3 in fn f",
                "Widget::run 2:14 in fn f",
                "Widget 3:3 in fn f",
                "Widget::run 3:17 in fn f",
                "Shop::Widget 4:9 in fn f",
                "Shop::Widget::run 4:23 in fn f"
            ]
        );
    }

    #[test]
    fn a_javascript_name_may_start_with_a_dollar_sign() {
        let src = "function f() {\n  $('x');\n  $el.on('a');\n  $scope.$watch(g);\n}\n";
        assert_eq!(
            sites("a.js", src),
            [
                "$ 2:3 in fn f",
                "$el::on 3:7 in fn f",
                "$scope::$watch 4:10 in fn f"
            ]
        );
    }

    #[test]
    fn rust_calls_through_an_angle_bracketed_type_keep_the_type() {
        let src =
            "fn f() {\n    <Foo as Trait>::go();\n    <Foo>::go();\n    <Vec<u8>>::new();\n}\n";
        assert_eq!(
            sites("a.rs", src),
            [
                "Foo::go 2:21 in fn f",
                "Foo::go 3:12 in fn f",
                "Vec::new 4:16 in fn f"
            ]
        );
    }

    #[test]
    fn a_call_on_a_new_object_is_a_call_on_its_class_in_scala_and_cpp() {
        let scala = "object O {\n  def h = new Store(1).load(2)\n  def i = new pkg.Store[Int]().load(1)\n}\n";
        assert_eq!(
            sites("a.scala", scala),
            [
                "Store 2:15 in fn O::h",
                "Store::load 2:24 in fn O::h",
                "pkg::Store 3:19 in fn O::i",
                "pkg::Store::load 3:32 in fn O::i"
            ]
        );
        let cpp = "void f() {\n  (new Store(1))->load(2);\n  (new ns::Store)->load(3);\n}\n";
        assert_eq!(
            sites("a.cpp", cpp),
            [
                "Store 2:8 in fn f",
                "Store::load 2:19 in fn f",
                "ns::Store 3:12 in fn f",
                "ns::Store::load 3:20 in fn f"
            ]
        );
    }

    #[test]
    fn a_call_on_a_capitalised_call_is_a_call_on_that_class_in_python_and_kotlin() {
        let py = "def f():\n    Store(1).load(2)\n    make(1).load(2)\n    mod.Store().load(3)\n";
        assert_eq!(
            sites("a.py", py),
            [
                "Store 2:5 in fn f",
                "Store::load 2:14 in fn f",
                "make 3:5 in fn f",
                "load 3:13 in fn f",
                "mod::Store 4:9 in fn f",
                "mod::Store::load 4:17 in fn f"
            ]
        );
        let kt = "fun f() {\n    Store(1).load(2)\n    make(1).load(2)\n}\n";
        assert_eq!(
            sites("a.kt", kt),
            [
                "Store 2:5 in fn f",
                "Store::load 2:14 in fn f",
                "make 3:5 in fn f",
                "load 3:13 in fn f"
            ]
        );
    }

    #[test]
    fn a_call_after_a_file_scoped_namespace_sits_in_a_declaration_it_names() {
        let cs = "namespace App.Models;\n\nclass Store {\n    void Load() { Read(); }\n}\n";
        assert_eq!(
            sites("a.cs", cs),
            ["Read 4:19 in fn App.Models::Store::Load"]
        );
    }

    #[test]
    fn a_call_after_a_second_file_scoped_namespace_is_not_nested_in_the_first() {
        let php = "<?php\nnamespace A;\nclass X { function m() { one(); } }\nnamespace B;\nclass Y { function n() { two(); } }\n";
        assert_eq!(
            sites("a.php", php),
            ["one 3:26 in fn A::X::m", "two 5:26 in fn B::Y::n"]
        );
    }

    #[test]
    fn c_calls_through_a_pointer_and_c_plus_plus_qualified_templates() {
        let c = "#include <stdio.h>\n\nstatic int add(int a, int b) {\n\
                 \x20   // sum(a) in a comment\n\
                 \x20   int r = sum(a, b) + ops->scale(b);\n\
                 \x20   return r;\n}\n";
        assert_eq!(
            sites("a.c", c),
            ["sum 5:13 in fn add", "ops::scale 5:30 in fn add"]
        );
        let cpp = "#include <memory>\n\nint open(int n) {\n\
                   \x20 auto p = std::make_shared<int>(n);\n\
                   \x20 return Store::build(p->size()).finish(n);\n}\n";
        assert_eq!(
            sites("a.cpp", cpp),
            [
                "std::make_shared 4:17 in fn open",
                "Store::build 5:17 in fn open",
                "p::size 5:26 in fn open",
                "finish 5:34 in fn open",
            ]
        );
    }

    #[test]
    fn ruby_calls_with_and_without_parentheses() {
        let src = "class Store\n  def load(path)\n\
                   \x20   # save(path) in a comment\n\
                   \x20   File.read(path).strip\n  end\n\n\
                   \x20 def open\n    load \"x\"\n  end\nend\n";
        assert_eq!(
            sites("store.rb", src),
            [
                "File::read 4:10 in fn Store::load",
                "strip 4:21 in fn Store::load",
                "load 8:5 in fn Store::open",
            ]
        );
    }

    #[test]
    fn python_cls_in_a_function_nested_in_a_method_is_the_class_and_at_module_level_none() {
        let src = "class Store:\n    @classmethod\n    def load(cls):\n        pass\n\n    @classmethod\n    def run(cls):\n        def inner():\n            cls.load()\n        inner()\n\ndef outer():\n    def helper():\n        cls.load()\n    helper()\n";
        assert_eq!(
            sites("a.py", src),
            [
                "Store::load 9:17 in fn Store::run::inner",
                "inner 10:9 in fn Store::run",
                "cls::load 14:13 in fn outer::helper",
                "helper 15:5 in fn outer",
            ]
        );
    }

    #[test]
    fn php_self_in_a_function_nested_in_a_method_is_the_class() {
        let src = "<?php\nclass Store {\n    public static function load() {}\n    public static function run() {\n        function inner() {\n            self::load();\n        }\n    }\n}\n";
        assert_eq!(
            sites("a.php", src),
            ["Store::load 6:19 in fn Store::run::inner",]
        );
    }

    #[test]
    fn rust_self_in_a_closure_in_a_method_is_the_impl_type() {
        let src = "struct Store;\nimpl Store {\n    fn load() {}\n    fn run() {\n        let f = || Self::load();\n        f();\n    }\n}\n";
        assert_eq!(
            sites("a.rs", src),
            [
                "Store::load 5:26 in fn Store::run",
                "f 6:9 in fn Store::run",
            ]
        );
    }

    #[test]
    fn rust_self_path_inside_an_impl_is_qualified_by_its_type() {
        let src = "struct Store;\nimpl Store {\n    fn load() {}\n    fn run() {\n        Self::load();\n        self::load();\n    }\n}\n";
        assert_eq!(
            sites("a.rs", src),
            [
                "Store::load 5:15 in fn Store::run",
                "self::load 6:15 in fn Store::run",
            ]
        );
    }

    #[test]
    fn php_a_method_called_on_a_new_self_or_static_is_qualified_by_the_class() {
        let src = "<?php\nclass Store {\n    public static function load() {}\n    public function run() {\n        (new self)->load();\n        (new static)->load();\n        (new self())->load();\n    }\n}\n";
        assert_eq!(
            sites("a.php", src),
            [
                "Store 5:14 in fn Store::run",
                "Store::load 5:21 in fn Store::run",
                "Store 6:14 in fn Store::run",
                "Store::load 6:23 in fn Store::run",
                "Store 7:14 in fn Store::run",
                "Store::load 7:23 in fn Store::run",
            ]
        );
    }

    #[test]
    fn php_self_and_static_calls_inside_a_class_are_qualified_by_the_class() {
        let src = "<?php\nclass Store {\n    public static function load() {}\n    public static function run() {\n        self::load();\n        static::load();\n        parent::load();\n    }\n}\n";
        assert_eq!(
            sites("a.php", src),
            [
                "Store::load 5:15 in fn Store::run",
                "Store::load 6:17 in fn Store::run",
                "parent::load 7:17 in fn Store::run",
            ]
        );
    }

    #[test]
    fn php_self_and_static_calls_inside_an_enum_are_qualified_by_the_enum() {
        let src = "<?php\nenum Suit {\n    case Hearts;\n    public static function make() {}\n    public function run() {\n        self::make();\n        static::make();\n    }\n}\n";
        assert_eq!(
            sites("a.php", src),
            [
                "Suit::make 6:15 in fn Suit::run",
                "Suit::make 7:17 in fn Suit::run",
            ]
        );
    }

    #[test]
    fn go_a_method_called_on_a_composite_literal_is_qualified_by_its_type() {
        let src = "package p\nfunc f() {\n\tStore{}.Load()\n\tpkg.Store{A: 1}.Run()\n\t(&Store{}).Close()\n}\n";
        assert_eq!(
            sites("a.go", src),
            [
                "Store 3:2 in fn f",
                "Store::Load 3:10 in fn f",
                "pkg::Store 4:6 in fn f",
                "pkg::Store::Run 4:18 in fn f",
                "Store 5:4 in fn f",
                "Store::Close 5:13 in fn f",
            ]
        );
    }

    #[test]
    fn python_a_method_called_on_super_is_qualified_by_super() {
        let src = "class A(B):\n    def m(self):\n        super().go()\n        super(A, self).stop()\n        self.go()\n";
        assert_eq!(
            sites("a.py", src),
            [
                "super 3:9 in fn A::m",
                "super::go 3:17 in fn A::m",
                "super 4:9 in fn A::m",
                "super::stop 4:24 in fn A::m",
                "A::go 5:14 in fn A::m",
            ]
        );
    }

    #[test]
    fn cpp_a_call_through_a_template_type_is_qualified_by_the_type() {
        let src = "void f() {\n  Foo<int>::bar();\n  ns::Foo<int, 2>::baz();\n  std::vector<int>::iterator::next();\n}\n";
        assert_eq!(
            sites("a.cpp", src),
            [
                "Foo::bar 2:13 in fn f",
                "ns::Foo::baz 3:20 in fn f",
                "std::vector::iterator::next 4:31 in fn f",
            ]
        );
    }

    #[test]
    fn ruby_a_leading_scope_operator_does_not_lose_the_receiver() {
        let src = "def f\n  ::Widget.new.run\n  ::Widget.make\n  ::A::B.go\nend\n";
        assert_eq!(
            sites("a.rb", src),
            [
                "Widget 2:5 in fn f",
                "Widget::run 2:16 in fn f",
                "Widget::make 3:12 in fn f",
                "A::B::go 4:10 in fn f",
            ]
        );
    }

    #[test]
    fn scala_new_with_a_trait_is_a_call_of_the_class() {
        let src = "object O {\n  def f() = {\n    new Store with T\n    new Store(1) with T { def x = 1 }\n    (new Store with T).m()\n    new a.Store with T\n  }\n}\n";
        assert_eq!(
            sites("a.scala", src),
            [
                "Store 3:9 in fn O::f",
                "Store 4:9 in fn O::f",
                "Store 5:10 in fn O::f",
                "Store::m 5:24 in fn O::f",
                "a::Store 6:11 in fn O::f",
            ]
        );
    }

    #[test]
    fn a_call_on_the_receiver_keyword_of_a_method_is_a_call_of_its_type_in_each_language() {
        let cases: [(&str, &str, &str); 7] = [
            (
                "a.py",
                "class Store:\n    def run(self):\n        self.load()\n        self.inner.load()\n",
                "Store::load 3:14 in fn Store::run",
            ),
            (
                "a.js",
                "class Store {\n  run() {\n    this.load();\n  }\n}\n",
                "Store::load 3:10 in fn Store::run",
            ),
            (
                "a.ts",
                "class Store {\n  run(): void {\n    this.load();\n  }\n}\n",
                "Store::load 3:10 in fn Store::run",
            ),
            (
                "A.java",
                "class Store {\n  void run() {\n    this.load();\n  }\n}\n",
                "Store::load 3:10 in fn Store::run",
            ),
            (
                "A.cs",
                "class Store {\n  void Run() {\n    this.Load();\n  }\n}\n",
                "Store::Load 3:10 in fn Store::Run",
            ),
            (
                "a.kt",
                "class Store {\n  fun run() {\n    this.load()\n  }\n}\n",
                "Store::load 3:10 in fn Store::run",
            ),
            (
                "a.scala",
                "class Store {\n  def run(): Unit = {\n    this.load()\n  }\n}\n",
                "Store::load 3:10 in fn Store::run",
            ),
        ];
        for (file, src, want) in cases {
            let found = sites(file, src);
            assert_eq!(
                found.first().map(String::as_str),
                Some(want),
                "{file}: {found:?}"
            );
        }
        // A receiver that is a field of the instance, or a function outside any type, stays as written.
        let field = sites(
            "a.py",
            "class S:\n    def run(self):\n        self.inner.load()\n",
        );
        assert_eq!(field, ["self::inner::load 3:20 in fn S::run"]);
        let free = sites("a.js", "function run() {\n  this.load();\n}\n");
        assert_eq!(free, ["this::load 2:8 in fn run"]);
    }

    #[test]
    fn a_go_call_on_the_receiver_name_of_a_method_is_a_call_of_its_type() {
        let src = "package p\n\nfunc (s *Store) load() {\n\ts.save()\n\ts.inner.save()\n}\n\nfunc free(s int) {\n\ts.save()\n}\n";
        assert_eq!(
            sites("a.go", src),
            [
                "Store::save 4:4 in fn Store::load",
                "s::inner::save 5:10 in fn Store::load",
                "s::save 9:4 in fn free",
            ]
        );
    }
    #[test]
    fn python_cls_and_self_inside_a_method_are_qualified_by_its_class() {
        let src = "class Store:\n    @classmethod\n    def load(cls):\n        pass\n\n    @classmethod\n    def run(cls):\n        cls.load()\n        self.load()\n";
        assert_eq!(
            sites("a.py", src),
            [
                "Store::load 8:13 in fn Store::run",
                "Store::load 9:14 in fn Store::run",
            ]
        );
    }

    #[test]
    fn ruby_new_on_a_constant_is_a_construction_of_the_constant() {
        let src = "class Widget\n  def self.build\n    Widget.new(3)\n  end\nend\n\n\
                   def make\n  Widget.new(1)\n  klass.new(2)\nend\n";
        assert_eq!(
            sites("a.rb", src),
            [
                "Widget 3:5 in fn Widget::build",
                "Widget 8:3 in fn make",
                "klass::new 9:9 in fn make",
            ]
        );
        let namespaced = "def make\n  Admin::Widget.new(1)\nend\n";
        assert_eq!(sites("a.rb", namespaced), ["Admin::Widget 2:10 in fn make"]);
    }

    #[test]
    fn only_javascript_scripts_of_a_page_yield_calls() {
        let page = "<script type=\"text/template\">\n  go(1);\n</script>\n\
                    <script type=\"application/json\">{\"a\": go(2)}</script>\n\
                    <script type=\"text/x-handlebars\">{{go 3}}</script>\n\
                    <script type=\"module\">\n  go(4);\n</script>\n\
                    <script type='text/javascript'>go(5);</script>\n";
        assert_eq!(sites("a.html", page), ["go 7:3 in -", "go 9:32 in -"]);
    }

    #[test]
    fn a_page_script_type_with_parameters_or_other_case_is_still_javascript() {
        let page = "<script type=\"text/javascript; charset=utf-8\">go(1);</script>\n\
                    <script type=\"Application/JavaScript;version=1.8\">go(2);</script>\n";
        assert_eq!(sites("a.html", page), ["go 1:47 in -", "go 2:51 in -"]);
    }

    #[test]
    fn a_page_script_with_a_source_file_has_no_code_of_its_own() {
        let page = "<script src=\"a.js\">go(1);</script>\n<script>go(2);</script>\n";
        assert_eq!(sites("a.html", page), ["go 2:9 in -"]);
    }

    #[test]
    fn calls_in_a_page_script_are_calls_at_their_lines_in_the_page() {
        let page = "<html>\n<body>\n<script>\nfunction run() {\n  startApp(1);\n}\n\
                    function startApp(x) {}\n</script>\n</body>\n</html>\n";
        assert_eq!(sites("a.html", page), ["startApp 5:3 in fn run"]);
        let inline = "<p><script>go()</script></p>\n";
        assert_eq!(sites("a.html", inline), ["go 1:12 in -"]);
    }

    #[test]
    fn a_call_on_a_new_expression_is_qualified_by_the_class_built() {
        let js = "function f() {\n  return new Panel(1).create();\n}\n";
        assert_eq!(
            sites("a.js", js),
            ["Panel 2:14 in fn f", "Panel::create 2:23 in fn f"]
        );
        let java = "class A {\n  void f() {\n    new Store().load();\n  }\n}\n";
        assert_eq!(
            sites("A.java", java),
            ["Store 3:9 in fn A::f", "Store::load 3:17 in fn A::f"]
        );
    }

    #[test]
    fn a_call_of_an_expression_in_parentheses_after_await_is_read() {
        let src = "async function run(x) {\n  await (0, util.load)(x);\n  const a = (await (0, prompts.default)({ x })).a;\n  await (x.save)();\n  await (x || y)();\n}\n";
        for file in ["a.js", "a.ts"] {
            assert_eq!(
                sites(file, src),
                [
                    "util::load 2:18 in fn run",
                    "prompts::default 3:32 in fn run",
                    "x::save 4:12 in fn run"
                ],
                "{file}"
            );
        }
    }

    #[test]
    fn a_javascript_private_method_is_called_by_its_name_without_the_hash() {
        let src = "class Box {\n  #secret() { return 2; }\n  run() { return this.#secret(); }\n}\n";
        assert_eq!(sites("a.js", src), ["Box::secret 3:24 in fn Box::run"]);
    }

    #[test]
    fn csharp_base_calls_keep_base_as_their_qualifier() {
        let src = "class A : B\n{\n    public void Run() { base.Helper(); this.Helper(); }\n}\n";
        assert_eq!(
            sites("a.cs", src),
            [
                "base::Helper 3:30 in fn A::Run",
                "A::Helper 3:45 in fn A::Run"
            ]
        );
    }

    #[test]
    fn go_and_rust_struct_literals_are_constructor_calls() {
        let go = "package main\n\ntype Foo struct{ x int }\n\n\
                  func f() {\n\ta := Foo{x: 1}\n\tb := &Foo{}\n\tc := []Foo{}\n\t_, _ = a, b\n\t_ = c\n}\n";
        assert_eq!(sites("a.go", go), ["Foo 6:7 in fn f", "Foo 7:8 in fn f"]);
        let rust = "struct Foo { x: i32 }\n\nfn f() -> Foo {\n    Foo { x: 1 }\n}\n";
        assert_eq!(sites("a.rs", rust), ["Foo 4:5 in fn f"]);
    }

    #[test]
    fn cpp_new_expressions_and_braced_constructions_are_constructor_calls() {
        let src = "struct Foo { Foo() {} Foo(int x) {} };\n\nvoid f() {\n\
                   \x20   Foo *p = new Foo();\n\
                   \x20   auto r = new Foo(2);\n\
                   \x20   Foo q = Foo{1};\n}\n";
        assert_eq!(
            sites("a.cpp", src),
            ["Foo 4:18 in fn f", "Foo 5:18 in fn f", "Foo 6:13 in fn f",]
        );
    }

    #[test]
    fn php_functions_methods_statics_and_constructors() {
        let src = "<?php\n\
                   namespace App;\n\
                   \n\
                   class Store\n\
                   {\n\
                   \x20   // load($x) in a comment\n\
                   \x20   public function load(string $path): string\n\
                   \x20   {\n\
                   \x20       $text = file_get_contents($path);\n\
                   \x20       $note = \"call save($path)\";\n\
                   \x20       return (new Parser($text))->parse($this->cache->get($path)) . self::wrap(trim($text));\n\
                   \x20   }\n\
                   }\n\
                   \n\
                   function boot()\n\
                   {\n\
                   \x20   $s = new \\App\\Store();\n\
                   \x20   $s?->load('x');\n\
                   \x20   \\App\\Util::run();\n\
                   \x20   $s->$dyn();\n\
                   }\n\
                   \n\
                   function outer()\n\
                   {\n\
                   \x20   function inner()\n\
                   \x20   {\n\
                   \x20       deep();\n\
                   \x20   }\n\
                   \x20   shallow();\n\
                   }\n";
        assert_eq!(
            sites("Store.php", src),
            [
                "file_get_contents 9:17 in fn App::Store::load",
                "Parser 11:21 in fn App::Store::load",
                "Parser::parse 11:37 in fn App::Store::load",
                "this::cache::get 11:57 in fn App::Store::load",
                "App::Store::wrap 11:77 in fn App::Store::load",
                "trim 11:82 in fn App::Store::load",
                "App::Store 17:19 in fn App::boot",
                "s::load 18:10 in fn App::boot",
                "App::Util::run 19:16 in fn App::boot",
                "deep 27:9 in fn App::outer::inner",
                "shallow 29:5 in fn App::outer",
            ]
        );
    }

    #[test]
    fn a_go_generic_function_called_with_its_type_arguments_is_a_call() {
        assert_eq!(
            sites(
                "a.go",
                "package a\n\nfunc f() {\n\tconv[T](x)\n\tpkg.Make[string](1)\n\tMap[int, string](a, b)\n\t_ = []byte(s)\n}\n"
            ),
            [
                "conv 4:2 in fn f",
                "pkg::Make 5:6 in fn f",
                "Map 6:2 in fn f"
            ]
        );
    }

    #[test]
    fn a_call_through_parentheses_or_a_dereference_is_a_call_of_the_name() {
        assert_eq!(
            sites(
                "a.go",
                "package a\n\nfunc f() {\n\t(*fp)(2)\n\t(s.cb)(3)\n}\n"
            ),
            ["fp 4:4 in fn f", "s::cb 5:5 in fn f"]
        );
        assert_eq!(
            sites("a.c", "void h(void) {\n  (*fp)(2);\n  (s->cb)(3);\n}\n"),
            ["fp 2:5 in fn h", "s::cb 3:7 in fn h"]
        );
        assert_eq!(
            sites("a.rs", "fn f() {\n    (self.f)();\n}\n"),
            ["self::f 2:11 in fn f"]
        );
        assert_eq!(
            sites("a.rs", "fn f() {\n    (*fp)(2);\n    (*self.cb)(3);\n}\n"),
            ["fp 2:7 in fn f", "self::cb 3:12 in fn f"]
        );
    }

    #[test]
    fn a_typescript_asserted_method_after_an_operator_is_called() {
        let src =
            "x = !on || this.drop!(w);\ny = a && b.c!(w);\nz = 1 + k!(w);\nv = (p || q)(w);\n";
        for file in ["a.ts", "a.tsx"] {
            assert_eq!(
                sites(file, src),
                ["this::drop 1:17 in -", "b::c 2:12 in -", "k 3:9 in -"],
                "{file}"
            );
        }
    }

    #[test]
    fn a_typescript_tagged_template_with_type_arguments_is_a_call_of_the_tag() {
        let src = "function g() {\n  tag<T>`x ${y}`;\n  a.b<T>`x`;\n  p < q > r;\n}\n";
        for file in ["a.ts", "a.tsx"] {
            assert_eq!(
                sites(file, src),
                ["tag 2:3 in fn g", "a::b 3:5 in fn g"],
                "{file}"
            );
        }
    }

    #[test]
    fn calls_in_a_c_function_with_braces_split_by_preprocessor_branches_are_found() {
        let c = "int fold(int flag)\n{\n#ifdef T\n  if (flag) {\n    one();\n  }\n  else {\n#endif\n    two();\n#ifdef T\n  }\n#endif\n  return 0;\n}\n";
        assert_eq!(
            sites("a.c", c),
            ["one 5:5 in fn fold", "two 9:5 in fn fold"]
        );
    }

    #[test]
    fn c_calls_in_the_body_of_a_define_are_calls_in_the_macro() {
        let c = "#define TWICE(x) helper(x) + helper(x)\n#define MSG \"x (\" AS_TEXT(N) \" y\" /* skip(1) */\n#define LONG(a) \\\n  do { if (a) first(a); \\\n  return second(a, sizeof(a)); } while (0)\n#define PLAIN 1\n#pragma warning(disable : 4996)\n#define FMT __attribute__((format(printf, 1, 2)))\nint f(void) { return real(); }\n";
        assert_eq!(
            sites("a.c", c),
            [
                "helper 1:18 in macro TWICE",
                "helper 1:30 in macro TWICE",
                "AS_TEXT 2:19 in macro MSG",
                "first 4:15 in macro LONG",
                "second 5:10 in macro LONG",
                "real 9:22 in fn f"
            ]
        );
    }

    #[test]
    fn a_macro_call_under_an_if_is_kept_when_the_file_needs_a_blanked_namespace_macro() {
        let cpp = "FOO_NAMESPACE_BEGIN\nnamespace d {\nint g(int x)\n{\n    if (x)\n        LOG_WARN(x);\n    return 0;\n}\n}\nFOO_NAMESPACE_END\n";
        assert_eq!(sites("a.cpp", cpp), ["LOG_WARN 6:9 in fn d::g"]);
    }

    #[test]
    fn c_a_call_of_a_macro_parameter_is_no_call_of_a_function() {
        let c = "#define CALL(f, ...) f(1) + g(f(2))\nint h(void) { return 0; }\n";
        assert_eq!(sites("a.c", c), ["g 1:29 in macro CALL"]);
    }

    #[test]
    fn a_kotlin_open_call_and_a_generic_call_with_arguments_are_calls() {
        let src = "class T {\n    fun a() {\n        open(sideways)\n        val q = 1\n    }\n\n    fun b() {\n        val x = arrayOfNulls<String>(1)\n        val y = obj.make<Int>(2)\n    }\n\n    fun c() {\n        val z = a < b\n        val w = a < b && c > (d)\n    }\n}\n";
        assert_eq!(
            sites("a.kt", src),
            [
                "open 3:9 in fn T::a",
                "arrayOfNulls 8:17 in fn T::b",
                "obj::make 9:21 in fn T::b"
            ]
        );
    }

    #[test]
    fn two_kotlin_open_calls_in_a_row_do_not_hide_the_calls_around_them() {
        let src = "class T {\n    fun a() {\n        open(x)\n        open(y)\n        close(z)\n    }\n\n    fun b() {\n        run(1)\n    }\n}\n";
        assert_eq!(
            sites("a.kt", src),
            [
                "open 3:9 in fn T::a",
                "open 4:9 in fn T::a",
                "close 5:9 in fn T::a",
                "run 9:9 in fn T::b"
            ]
        );
    }

    #[test]
    fn a_go_generic_call_instantiated_with_a_builtin_type_is_a_call() {
        let src = "package a\n\nfunc f() {\n\tconvert[uint64](l, b)\n\tm := pkg.Max[int]()\n\tfns[i]()\n\tfns[i](x, y)\n\ts.hooks[n]()\n}\n";
        assert_eq!(
            sites("a.go", src),
            ["convert 4:2 in fn f", "pkg::Max 5:11 in fn f"]
        );
    }

    #[test]
    fn new_this_in_a_javascript_class_is_a_call_of_the_class() {
        let src = "class Map2 {\n  static make(schema) {\n    return new this(schema);\n  }\n}\n";
        assert_eq!(sites("a.js", src), ["Map2 3:16 in fn Map2::make"]);
    }

    #[test]
    fn await_before_a_parenthesised_expression_is_not_a_call() {
        let src = "async function f() {\n  const a = await (await fetch(u)).json();\n}\n";
        assert_eq!(
            sites("a.js", src),
            ["fetch 2:26 in fn f", "json 2:36 in fn f"]
        );
    }

    #[test]
    fn an_awaited_generic_call_is_a_call_of_the_member() {
        let src = "async function f(db: Db) {\n  const a = await db.query<{ id: string }>(sql);\n  const b = await db.query<Row>(sql);\n  const c = await load<Row>(sql);\n  const d = await db.query(sql);\n  void api<Row>(path).then(g);\n  assert.ok(!people.asks!(x));\n}\n";
        assert_eq!(
            sites("a.ts", src),
            [
                "db::query 2:22 in fn f",
                "db::query 3:22 in fn f",
                "load 4:19 in fn f",
                "db::query 5:22 in fn f",
                "api 6:8 in fn f",
                "then 6:23 in fn f",
                "assert::ok 7:10 in fn f",
                "people::asks 7:21 in fn f"
            ]
        );
    }

    #[test]
    fn python_type_call_in_an_assignment_target_is_a_call() {
        assert_eq!(
            sites(
                "a.py",
                "def f(m, x):\n    type(m).attr = x\n    type X = int\n    y = type(m)\n"
            ),
            ["type 2:5 in fn f", "type 4:9 in fn f"]
        );
    }

    #[test]
    fn a_cpp_cast_is_not_a_call() {
        assert_eq!(
            sites(
                "a.cpp",
                "void f() {\n  auto a = static_cast<int>(x);\n  auto b = dynamic_cast<B*>(p);\n  g<int>(y);\n}\n"
            ),
            ["g 4:3 in fn f"]
        );
    }

    #[test]
    fn a_go_method_call_sits_in_a_method_of_its_receiver_type() {
        assert_eq!(
            sites(
                "a.go",
                "package a\n\nfunc (s *Cache[K, V]) Put(k K) {\n\ts.put(k)\n}\n\nfunc (Store) Get() {\n\tload()\n}\n"
            ),
            [
                "Cache::put 4:4 in fn Cache::Put",
                "load 8:2 in fn Store::Get"
            ]
        );
    }

    #[test]
    fn a_non_null_or_try_operator_after_a_receiver_keeps_the_receiver_as_the_qualifier() {
        assert_eq!(
            sites(
                "a.ts",
                "function f() {\n  a!.b();\n  this.c!.d();\n  e.f!.g!();\n}\n"
            ),
            [
                "a::b 2:6 in fn f",
                "this::c::d 3:11 in fn f",
                "e::f::g 4:8 in fn f"
            ]
        );
        assert_eq!(
            sites("a.rs", "fn f() {\n    a.b?.c();\n    x?.y();\n}\n"),
            ["a::b::c 2:10 in fn f", "x::y 3:8 in fn f"]
        );
        assert_eq!(
            sites("a.kt", "fun f() {\n    a!!.b()\n    c.d!!.e()\n}\n"),
            ["a::b 2:9 in fn f", "c::d::e 3:11 in fn f"]
        );
    }

    #[test]
    fn kotlin_functions_members_safe_calls_and_trailing_lambdas() {
        let src = "package app\n\
                   \n\
                   class Store {\n\
                   \x20   // load(x) in a comment\n\
                   \x20   fun load(path: String): String {\n\
                   \x20       val text = readText(path)\n\
                   \x20       val note = \"call save(path)\"\n\
                   \x20       return Parser(text).parse(this.cache.get(path)) + wrap(trim(text))\n\
                   \x20   }\n\
                   }\n\
                   \n\
                   object Boot {\n\
                   \x20   fun run(s: Store?) {\n\
                   \x20       s?.load(\"x\")\n\
                   \x20       fun inner() { deep() }\n\
                   \x20       listOf(1).map { it.toString() }\n\
                   \x20   }\n\
                   }\n";
        assert_eq!(
            sites("Store.kt", src),
            [
                "readText 6:20 in fn Store::load",
                "Parser 8:16 in fn Store::load",
                "Parser::parse 8:29 in fn Store::load",
                "this::cache::get 8:46 in fn Store::load",
                "wrap 8:59 in fn Store::load",
                "trim 8:64 in fn Store::load",
                "s::load 14:12 in fn Boot::run",
                "deep 15:23 in fn Boot::run::inner",
                "listOf 16:9 in fn Boot::run",
                "map 16:19 in fn Boot::run",
                "it::toString 16:28 in fn Boot::run",
            ]
        );
    }

    #[test]
    fn scala_methods_members_constructors_and_type_arguments() {
        let src = "package app\n\
                   \n\
                   class Store {\n\
                   \x20 // load(x) in a comment\n\
                   \x20 def load(path: String): String = {\n\
                   \x20   val text = readText(path)\n\
                   \x20   val note = \"call save(path)\"\n\
                   \x20   new Parser(text).parse(this.cache.get(path)) + wrap(trim(text))\n\
                   \x20 }\n\
                   }\n\
                   \n\
                   object Boot {\n\
                   \x20 def run(s: Store): Unit = {\n\
                   \x20   def inner(): Unit = deep()\n\
                   \x20   s.load(\"x\")\n\
                   \x20   List(1).map(x => x.toString)\n\
                   \x20   parse[Int](\"1\")\n\
                   \x20 }\n\
                   }\n";
        assert_eq!(
            sites("Store.scala", src),
            [
                "readText 6:16 in fn Store::load",
                "Parser 8:9 in fn Store::load",
                "Parser::parse 8:22 in fn Store::load",
                "this::cache::get 8:39 in fn Store::load",
                "wrap 8:52 in fn Store::load",
                "trim 8:57 in fn Store::load",
                "deep 14:25 in fn Boot::run::inner",
                "s::load 15:7 in fn Boot::run",
                "List 16:5 in fn Boot::run",
                "map 16:13 in fn Boot::run",
                "parse 17:5 in fn Boot::run",
            ]
        );
    }

    #[test]
    fn bash_commands_pipelines_substitutions_and_nested_functions() {
        let src = "#!/usr/bin/env bash\n\
                   # deploy x in a comment\n\
                   \n\
                   build() {\n\
                   \x20 local out=\"$(date +%s)\"\n\
                   \x20 echo \"call save now\"\n\
                   \x20 compile \"$1\" | tee log.txt\n\
                   \x20 nested() { inner_step; }\n\
                   \x20 nested\n\
                   }\n\
                   \n\
                   if check; then\n\
                   \x20 build one\n\
                   \x20 $dyn arg\n\
                   \x20 \"$other\" arg\n\
                   fi\n\
                   cat <<EOF\n\
                   run_hidden now\n\
                   EOF\n";
        assert_eq!(
            sites("deploy.sh", src),
            [
                "date 5:16 in fn build",
                "echo 6:3 in fn build",
                "compile 7:3 in fn build",
                "tee 7:18 in fn build",
                "inner_step 8:14 in fn build::nested",
                "nested 9:3 in fn build",
                "check 12:4 in -",
                "build 13:3 in -",
                "cat 17:1 in -",
            ]
        );
    }

    /// A Scala operator that is a name, as in `a max b`, is a method call; a
    /// symbol such as `+` is not read as one.
    #[test]
    fn scala_infix_calls_by_name_but_not_by_symbol() {
        let src = "object A {\n\
                   \x20 def f(a: Int, b: Int) = {\n\
                   \x20   val m = a max b\n\
                   \x20   val s = a + b\n\
                   \x20   val r = xs.toList map g\n\
                   \x20   1 to 10\n\
                   \x20 }\n\
                   }\n";
        assert_eq!(
            sites("A.scala", src),
            [
                "a::max 3:15 in fn A::f",
                "xs::toList::map 5:23 in fn A::f",
                "to 6:7 in fn A::f",
            ]
        );
    }

    /// A Kotlin infix function, as in `a shl b`, is a call; an operator is not.
    #[test]
    fn kotlin_infix_calls_by_name_but_not_by_symbol() {
        let src = "fun f(a: Int, b: Int) {\n\
                   \x20   val m = a shl b\n\
                   \x20   val s = a + b\n\
                   \x20   val p = 1 to 2\n\
                   \x20   val q = xs.size max 3\n\
                   }\n";
        assert_eq!(
            sites("a.kt", src),
            [
                "a::shl 2:15 in fn f",
                "to 4:15 in fn f",
                "xs::size::max 5:21 in fn f",
            ]
        );
    }

    /// A script run by a path, by a shell or by `source` is called by its file
    /// name, which `callers run.sh` finds, and `run.sh.bak` or a string is not it.
    #[test]
    fn bash_the_command_a_prefix_command_runs_is_a_call() {
        let src = "main() {\n  sudo teardown\n  command setup\n  nohup worker.sh &\n  exec ./run.sh\n  command -v setup\n  sudo -u root fix\n  sudo\n}\n";
        assert_eq!(
            sites("a.sh", src),
            [
                "sudo 2:3 in fn main",
                "teardown 2:8 in fn main",
                "command 3:3 in fn main",
                "setup 3:11 in fn main",
                "nohup 4:3 in fn main",
                "worker::sh 4:9 in fn main",
                "exec 5:3 in fn main",
                "run::sh 5:10 in fn main",
                "command 6:3 in fn main",
                "sudo 7:3 in fn main",
                "sudo 8:3 in fn main",
            ]
        );
    }

    #[test]
    fn bash_the_command_env_starts_is_a_call() {
        let src = "main() {\n  env A=1 B=2 run_it\n  env FOO=bar ./go.sh\n  env\n}\n";
        assert_eq!(
            sites("a.sh", src),
            [
                "env 2:3 in fn main",
                "run_it 2:15 in fn main",
                "env 3:3 in fn main",
                "go::sh 3:17 in fn main",
                "env 4:3 in fn main",
            ]
        );
    }

    #[test]
    fn bash_the_handler_trap_names_and_the_command_xargs_runs_are_calls() {
        let src = "main() {\n  trap cleanup EXIT\n  trap 'on_err' ERR\n  trap - EXIT\n  ls | xargs rm_one\n  xargs -n1 skipped\n}\n";
        assert_eq!(
            sites("a.sh", src),
            [
                "trap 2:3 in fn main",
                "cleanup 2:8 in fn main",
                "trap 3:3 in fn main",
                "trap 4:3 in fn main",
                "ls 5:3 in fn main",
                "xargs 5:8 in fn main",
                "rm_one 5:14 in fn main",
                "xargs 6:3 in fn main",
            ]
        );
    }

    #[test]
    fn bash_a_namespaced_function_is_called_by_its_path() {
        let src = "lib::log() { :; }\nlib::log hello\nother::deep::run\nx=$(lib::log)\n";
        assert_eq!(
            sites("a.sh", src),
            [
                ": 1:14 in fn lib::log",
                "lib::log 2:6 in -",
                "other::deep::run 3:14 in -",
                "lib::log 4:10 in -",
            ]
        );
    }

    #[test]
    fn bash_a_namespaced_function_answers_its_path_and_its_name() {
        let src = "lib::log hello\nx=$(other::log)\nlog\n";
        let spec = crate::lang::detect(Path::new("a.sh")).unwrap();
        let lines_of = |name: &str| -> Vec<usize> {
            let query = crate::callers::Query::parse(name).unwrap();
            call_sites(src, &spec)
                .iter()
                .filter(|site| query.matches(site))
                .map(|site| site.line)
                .collect()
        };
        assert_eq!(lines_of("lib::log"), [1]);
        assert_eq!(lines_of("log"), [1, 2, 3]);
    }

    #[test]
    fn bash_the_command_time_or_builtin_runs_is_a_call() {
        let src = "main() {\n  time build\n  builtin cd /tmp\n  time -p slow\n}\n";
        assert_eq!(
            sites("a.sh", src),
            [
                "time 2:3 in fn main",
                "build 2:8 in fn main",
                "builtin 3:3 in fn main",
                "cd 3:11 in fn main",
                "time 4:3 in fn main",
            ]
        );
    }

    #[test]
    fn bash_a_command_escaped_with_a_backslash_is_a_call_of_its_name() {
        let src = "main() {\n  lines=$(\\grep -n x f)\n  \\pwd\n  \\command build\n}\n";
        assert_eq!(
            sites("a.sh", src),
            [
                "grep 2:12 in fn main",
                "pwd 3:4 in fn main",
                "command 4:4 in fn main",
                "build 4:12 in fn main",
            ]
        );
    }

    #[test]
    fn bash_arithmetic_in_an_unquoted_heredoc_is_not_a_call() {
        let src = "main() {\n  cat <<EOT\n  total $((1 + 2)) and $(( n * 2 )) and $(( $(date) + 1 ))\nEOT\n}\n";
        assert_eq!(
            sites("a.sh", src),
            ["cat 2:3 in fn main", "date 3:47 in fn main"]
        );
    }

    #[test]
    fn bash_a_substitution_in_an_unquoted_heredoc_is_a_call_and_in_a_quoted_one_is_not() {
        let src = "main() {\n  cat <<EOT\n  $(helper one)\nEOT\n  cat <<-EOT\n\t`tabbed`\n\tEOT\n  cat <<'EOT'\n  $(quoted)\nEOT\n  cat <<EOT\n  \\$(escaped) $(after_blank)\nEOT\n}\n";
        assert_eq!(
            sites("a.sh", src),
            [
                "cat 2:3 in fn main",
                "helper 3:5 in fn main",
                "cat 5:3 in fn main",
                "tabbed 6:3 in fn main",
                "cat 8:3 in fn main",
                "cat 11:3 in fn main",
                "after_blank 12:17 in fn main",
            ]
        );
    }

    #[test]
    fn bash_an_assignment_with_a_variable_after_a_colon_is_not_a_call_of_the_rest() {
        let src = "run() {\n  OPTS=$OPTS:$Port,crlf,fork\n  start\n}\n";
        assert_eq!(sites("a.sh", src), ["start 3:3 in fn run"]);
    }

    #[test]
    fn bash_a_closing_parenthesis_in_a_string_in_a_heredoc_substitution_does_not_end_it() {
        let src = "main() {\n  cat <<EOT\n  $(first \")\" ; second ')' ; third \"\\\"\" ; fourth)\nEOT\n}\n";
        assert_eq!(
            sites("a.sh", src),
            [
                "cat 2:3 in fn main",
                "first 3:5 in fn main",
                "second 3:17 in fn main",
                "third 3:30 in fn main",
                "fourth 3:43 in fn main"
            ]
        );
    }

    #[test]
    fn bash_a_heredoc_substitution_inside_arithmetic_with_a_quoted_parenthesis_is_found() {
        let src = "main() {\n  cat <<EOT\n  $(( $(f \"a)\") + 1 )) $(g \"$(( 2 ))\" ; h)\nEOT\n}\n";
        assert_eq!(
            sites("a.sh", src),
            [
                "cat 2:3 in fn main",
                "f 3:9 in fn main",
                "g 3:26 in fn main",
                "h 3:41 in fn main"
            ]
        );
    }

    #[test]
    fn bash_a_bracket_or_semicolon_ending_a_parameter_expansion_loses_no_call() {
        for word in [
            "\"${t%]}\"",
            "\"${t%%\\]*}\"",
            "\"${t/]/}\"",
            "\"${c:+$c;}$d\"",
            "\"${a[0]%]}\"",
        ] {
            let src = format!("f() {{\n  t={word}\n  g x\n}}\ng() {{ :; }}\n");
            assert_eq!(
                sites("a.sh", &src),
                ["g 3:3 in fn f", ": 5:7 in fn g"],
                "{word}"
            );
        }
    }

    #[test]
    fn bash_a_brace_quoted_in_a_pattern_does_not_cost_the_test_its_bracket() {
        for test in ["[ \"${t%%\"{\"*}\" = a ]", "[[ ${t%\"{\"} == a ]]"] {
            let src = format!("f() {{\n  if {test}; then\n    g x\n  fi\n}}\ng() {{ :; }}\n");
            let found = sites("a.sh", &src);
            assert!(
                found.contains(&"g 3:5 in fn f".to_string()),
                "{test}: {found:?}"
            );
        }
    }

    #[test]
    fn bash_a_negated_group_does_not_end_the_function_it_is_in() {
        let src = "main() {\n  if ! { check a && check b; }; then\n    warn\n  fi\n  after\n}\n";
        assert_eq!(
            sites("a.sh", src),
            [
                "check 2:10 in fn main",
                "check 2:21 in fn main",
                "warn 3:5 in fn main",
                "after 5:3 in fn main",
            ]
        );
    }

    #[test]
    fn bash_a_variable_assignment_after_a_prefix_command_is_not_the_call() {
        let src = "main() {\n  sudo FOO=1 BAR=2 run\n  command X=1\n}\n";
        assert_eq!(
            sites("a.sh", src),
            [
                "sudo 2:3 in fn main",
                "run 2:20 in fn main",
                "command 3:3 in fn main",
            ]
        );
    }

    #[test]
    fn bash_scripts_are_called_by_their_file_names() {
        let src = "#!/bin/sh\n\
                   ./run.sh one\n\
                   bash run.sh\n\
                   sh ./x/run.sh two\n\
                   bash -x ./y/run.sh\n\
                   source lib.sh\n\
                   . ./lib.sh\n\
                   ./run.sh.bak\n\
                   echo \"run.sh\" run.sh\n\
                   bash \"run.sh\"\n\
                   /bin/bash run.sh\n";
        assert_eq!(
            sites("deploy.sh", src),
            [
                "run::sh 2:3 in -",
                "bash 3:1 in -",
                "run::sh 3:6 in -",
                "sh 4:1 in -",
                "run::sh 4:8 in -",
                "bash 5:1 in -",
                "run::sh 5:13 in -",
                "source 6:1 in -",
                "lib::sh 6:8 in -",
                ". 7:1 in -",
                "lib::sh 7:5 in -",
                "run::sh::bak 8:3 in -",
                "echo 9:1 in -",
                "bash 10:1 in -",
                "bash 11:6 in -",
                "run::sh 11:11 in -",
            ]
        );
        let spec = crate::lang::detect(Path::new("deploy.sh")).unwrap();
        let query = crate::callers::Query::parse("run.sh").unwrap();
        let lines: Vec<usize> = call_sites(src, &spec)
            .iter()
            .filter(|site| query.matches(site))
            .map(|site| site.line)
            .collect();
        assert_eq!(lines, [2, 3, 4, 5, 11]);

        // A bare word names the commands called that, not the scripts with
        // that extension: the file-name sites answer only a query that names
        // the file.
        let lines_of = |name: &str| -> Vec<usize> {
            let query = crate::callers::Query::parse(name).unwrap();
            call_sites(src, &spec)
                .iter()
                .filter(|site| query.matches(site))
                .map(|site| site.line)
                .collect()
        };
        assert_eq!(lines_of("sh"), [4]);
        assert_eq!(lines_of("bash"), [3, 5, 10, 11]);
        assert_eq!(lines_of("lib.sh"), [6, 7]);
        assert_eq!(lines_of("sh.bak"), [8]);
        assert_eq!(lines_of("bak"), Vec::<usize>::new());
    }

    /// A command or script with a hyphen in its name can be asked for.
    #[test]
    fn bash_names_with_hyphens_are_found() {
        let src = "apt-get install x\n./my-script.sh now\nsudo apt-get -y update\n";
        let spec = crate::lang::detect(Path::new("a.sh")).unwrap();
        let lines_of = |name: &str| -> Vec<usize> {
            let query = crate::callers::Query::parse(name).unwrap();
            call_sites(src, &spec)
                .iter()
                .filter(|site| query.matches(site))
                .map(|site| site.line)
                .collect()
        };
        assert_eq!(lines_of("apt-get"), [1, 3]);
        assert_eq!(lines_of("my-script.sh"), [2]);
        assert_eq!(lines_of("sh"), Vec::<usize>::new());
        // A hyphenated name finds nothing in a language whose names have none.
        let rust = crate::lang::detect(Path::new("a.rs")).unwrap();
        let query = crate::callers::Query::parse("apt-get").unwrap();
        assert!(
            call_sites("fn f() { apt_get(1); aptget(2); }", &rust)
                .iter()
                .all(|site| !query.matches(site))
        );
    }

    /// A file cut off mid-statement, as one is while it is being typed, still
    /// gives the call written whole before the cut, and reading it does not fail.
    #[test]
    fn a_file_cut_off_mid_statement_keeps_the_calls_before_the_cut() {
        let cut = [
            ("a.rs", "fn a() {\n    load(1);\n}\nfn b() {\n    load(\n"),
            ("a.py", "def a():\n    load(1)\n\ndef b():\n    load(\n"),
            (
                "a.js",
                "function a() {\n  load(1);\n}\nfunction b() {\n  load(\n",
            ),
            (
                "a.ts",
                "function a() {\n  load(1);\n}\nfunction b() {\n  load(\n",
            ),
            (
                "a.go",
                "package p\n\nfunc a() {\n\tload(1)\n}\n\nfunc b() {\n\tload(\n",
            ),
            (
                "A.java",
                "class A {\n  void a() {\n    load(1);\n  }\n  void b() {\n    load(\n",
            ),
            (
                "A.cs",
                "class A {\n  void a() {\n    load(1);\n  }\n  void b() {\n    load(\n",
            ),
            ("a.c", "void a() {\n  load(1);\n}\nvoid b() {\n  load(\n"),
            ("a.cpp", "void a() {\n  load(1);\n}\nvoid b() {\n  load(\n"),
            ("a.rb", "def a\n  load(1)\nend\ndef b\n  load(\n"),
            (
                "a.php",
                "<?php\nfunction a() {\n  load(1);\n}\nfunction b() {\n  load(\n",
            ),
            ("a.kt", "fun a() {\n    load(1)\n}\nfun b() {\n    load(\n"),
            (
                "a.scala",
                "object A {\n  def a() = {\n    load(1)\n  }\n  def b() = {\n    load(\n",
            ),
            ("a.sh", "a() {\n  load 1\n}\nb() {\n  load \"\n"),
        ];
        for (file, src) in cut {
            let found = sites(file, src);
            assert!(
                found.first().is_some_and(|site| site.starts_with("load ")),
                "{file}: {found:?}"
            );
        }
    }

    #[test]
    fn a_language_without_call_syntax_here_has_none() {
        assert!(sites("data.json", "{\"f()\": [1]}\n").is_empty());
    }

    /// A call chain a few thousand links long is read in time linear in its
    /// length: asking a node for its parent, or reading a call's receiver as a
    /// path, once made the work grow with the square of the chain.
    #[test]
    fn a_long_call_chain_is_read_in_linear_time() {
        const LINKS: usize = 20_000;
        let chain = |open: &str, link: &str, close: &str, file: &str| {
            let body: String = (0..LINKS).map(|i| format!("\n  {link}m{i}()")).collect();
            let src = format!("{open}a{body}\n  {link}target(){close}\n");
            let found = sites(file, &src);
            assert_eq!(found.len(), LINKS + 1, "{file}");
            assert!(found.last().unwrap().starts_with("target "), "{file}");
        };
        chain("fn f() { let r = ", ".", "; }", "a.rs");
        chain("r = (", ".", ")", "a.py");
        chain("const r = ", ".", ";", "a.js");
        chain("<?php\n$r = $", "->", ";", "a.php");
        chain("val r = ", ".", "", "a.kt");
        chain("object C { val r = ", ".", " }", "a.scala");
    }

    /// Nested parentheses in Kotlin are read in time linear in their depth: asking a node for
    /// its previous sibling walks from the root, so asking it for each of them made the work grow
    /// with the square of the depth.
    #[test]
    fn deeply_nested_kotlin_parentheses_are_read_in_linear_time() {
        let depth = 20_000;
        let src = format!(
            "fun f() {{ val x = {}1{} }}\n",
            "(".repeat(depth),
            ")".repeat(depth)
        );
        let started = std::time::Instant::now();
        assert!(sites("a.kt", &src).is_empty());
        let took = started.elapsed();
        assert!(took.as_secs() < 10, "{took:?}");
    }

    /// A call is no path to narrow a later call by: `$a->b()->c()` names no
    /// receiver for `c`, and `Foo::make()->run()` none for `run`.
    #[test]
    fn php_calls_on_a_call_carry_no_qualifier() {
        let found = sites(
            "a.php",
            "<?php\n$a->b()->c();\nFoo::make()->run();\n$a->p->d();\n",
        );
        assert_eq!(
            found,
            [
                "a::b 2:5 in -",
                "c 2:10 in -",
                "Foo::make 3:6 in -",
                "run 3:14 in -",
                "a::p::d 4:8 in -"
            ]
        );
    }

    #[test]
    fn c_a_keyword_or_a_builtin_in_the_body_of_a_define_is_no_call() {
        let c = "#define PICK(x) _Generic((x), int: 1, default: 2)\n#define CHK(x) static_assert(x, \"m\")\n#define V(...) g(__VA_OPT__(,) __VA_ARGS__)\n#define A(x) alignas(8) foo(x)\n#define S(x) _Static_assert(x, \"m\")\n";
        assert_eq!(
            sites("a.c", c),
            ["g 3:16 in macro V", "foo 4:25 in macro A"]
        );
        let cpp = "#define T(x) decltype(x) kept(1)\n#define N(x) noexcept(x)\n#define H __has_include(<a>) call_it(1)\n#define TT(x) typeid(x) alignof(x) dyn(1)\n";
        assert_eq!(
            sites("a.cpp", cpp),
            [
                "kept 1:26 in macro T",
                "call_it 3:30 in macro H",
                "dyn 4:36 in macro TT"
            ]
        );
    }

    #[test]
    fn c_a_number_or_a_non_ascii_name_in_a_define_body_is_read_whole() {
        let c = "#define H 0x10 (1)\n#define L 1UL (2)\n#define U \u{e9}foo(1) ok(3)\n#define N 1'000 \\\n  foo(1)\n";
        assert_eq!(
            sites("a.c", c),
            [
                "\u{e9}foo 3:11 in macro U",
                "ok 3:20 in macro U",
                "foo 5:3 in macro N"
            ]
        );
    }

    #[test]
    fn bash_a_substitution_after_an_escaped_backslash_in_a_heredoc_is_a_call() {
        let src = "main() {\n  cat <<EOT\n  \\\\$(real) \\$(not) \\\\\\$(nor)\nEOT\n}\n";
        assert_eq!(
            sites("a.sh", src),
            ["cat 2:3 in fn main", "real 3:7 in fn main"]
        );
    }

    #[test]
    fn c_a_define_with_a_blank_after_its_name_and_no_body_does_not_read_the_next_line() {
        let c = "#define E  \n#define F()\n#define G(x) h(x)\n#define K \\\n  k(1)\n#define M /* a\n b */ m(1)\n";
        assert_eq!(
            sites("a.c", c),
            ["h 3:14 in macro G", "k 5:3 in macro K", "m 7:7 in macro M"]
        );
    }

    #[test]
    fn this_in_a_class_with_no_name_is_not_the_class_around_it() {
        let java = "class A {\n  Runnable r = new Runnable() {\n    public void run() { this.go(); }\n  };\n  void f() {\n    use(new B(this.id()) { void m() { this.go(); } });\n    this.go();\n  }\n}\n";
        assert_eq!(
            sites("A.java", java),
            [
                "Runnable 2:20 in class A",
                "this::go 3:30 in fn A::run",
                "use 6:5 in fn A::f",
                "B 6:13 in fn A::f",
                "A::id 6:20 in fn A::f",
                "this::go 6:44 in fn A::f::m",
                "A::go 7:10 in fn A::f",
            ]
        );
        let kotlin = "class A {\n  fun f() {\n    use(object : B(this.id()) {\n      override fun m() { this.go() }\n    })\n    this.go()\n  }\n}\n";
        assert_eq!(
            sites("A.kt", kotlin),
            [
                "use 3:5 in fn A::f",
                "B 3:18 in fn A::f",
                "A::id 3:25 in fn A::f",
                "this::go 4:31 in fn A::f::m",
                "A::go 6:10 in fn A::f",
            ]
        );
        let scala = "class A {\n  def f() = new B(1) { def m() = this.go() }\n}\n";
        assert_eq!(
            sites("A.scala", scala),
            ["B 2:17 in fn A::f", "this::go 2:39 in fn A::f::m"]
        );
        let php = "<?php\nclass A {\n  function f() {\n    return new class { function m() { self::go(); } };\n  }\n}\n";
        assert_eq!(sites("A.php", php), ["self::go 4:45 in fn A::f::m"]);
        let js = "class A {\n  f() {\n    use({ m() { this.go(); }, n: () => this.go() });\n    return class { m() { this.go(); } };\n  }\n}\n\
                  const C = class { m() { this.go(); } };\n";
        assert_eq!(
            sites("a.js", js),
            [
                "use 3:5 in fn A::f",
                "this::go 3:22 in fn A::f::m",
                "A::go 3:45 in fn A::f",
                "this::go 4:31 in fn A::f::m",
                "C::go 7:30 in fn C::m",
            ]
        );
    }

    #[test]
    fn a_php_call_on_this_is_a_call_of_the_class_trait_or_enum_it_sits_in() {
        let src = "<?php\nnamespace App;\nclass A { function f() { $this->g(); $this?->g(); $this->b->g(); $this::h(); } }\n\
                   trait T { function f() { $this->g(); } }\n\
                   enum E { function f() { $this->g(); } }\n\
                   class B { function f() { return new class { function k() { $this->g(); } }; } }\n\
                   $this->g();\n";
        assert_eq!(
            sites("a.php", src),
            [
                "App::A::g 3:33 in fn App::A::f",
                "App::A::g 3:46 in fn App::A::f",
                "this::b::g 3:61 in fn App::A::f",
                "App::A::h 3:73 in fn App::A::f",
                "App::T::g 4:33 in fn App::T::f",
                "App::E::g 5:32 in fn App::E::f",
                "this::g 6:67 in fn App::B::f::k",
                "this::g 7:8 in mod App",
            ]
        );
    }

    #[test]
    fn this_in_a_method_of_an_enum_is_the_enum() {
        let java = "enum Op {\n  ADD(1), SUB { void q() { this.ap(); } };\n  Op() { this(1); }\n  Op(int k) {}\n  void z() { this.ap(); }\n}\n";
        assert_eq!(
            sites("Op.java", java),
            [
                "Op::ap 2:33 in fn Op::SUB::q",
                "Op 3:10 in fn Op::Op",
                "Op::ap 5:19 in fn Op::z",
            ]
        );
        let kotlin = "enum class Op(val v: Int) {\n  ADD(1),\n  SUB(2) {\n    override fun q() { this.ap() }\n  };\n  constructor() : this(3)\n  fun z() { this.ap() }\n}\n";
        assert_eq!(
            sites("Op.kt", kotlin),
            [
                "Op::ap 4:29 in fn Op::SUB::q",
                "Op 6:19 in fn Op::Op",
                "Op::ap 7:18 in fn Op::z",
            ]
        );
        let scala = "enum Color {\n  case Red, Blue\n  def z() = this.ap()\n}\n";
        assert_eq!(
            sites("Color.scala", scala),
            ["Color::ap 3:18 in fn Color::z"]
        );
    }

    #[test]
    fn a_cpp_call_on_this_is_a_call_of_the_class_inside_and_outside_its_body() {
        let src = "struct M { void z() { this->f(); (*this).g(); this->a->h(); } };\n\
                   void Widget::onX() { this->f(); each([this] { this->template q<int>(); }); }\n\
                   namespace ui { template <class T> void Box<T>::onY() { this->f(); } }\n\
                   Widget::operator int() { return this->f(); }\n\
                   void free() { f(); }\n";
        assert_eq!(
            sites("a.cpp", src),
            [
                "M::f 1:29 in fn M::z",
                "M::g 1:42 in fn M::z",
                "this::a::h 1:56 in fn M::z",
                "Widget::f 2:28 in fn Widget::onX",
                "each 2:33 in fn Widget::onX",
                "Widget::q 2:62 in fn Widget::onX",
                "ui::Box::f 3:62 in fn ui::Box::onY",
                "Widget::f 4:39 in fn Widget::operator int",
                "f 5:15 in fn free",
            ]
        );
    }

    #[test]
    fn a_cpp_constructor_defined_outside_its_class_delegates_to_the_class() {
        let src = "Stack::Stack() : Stack(16), items_(1) {}\n";
        assert_eq!(sites("a.cpp", src), ["Stack 1:18 in fn Stack::Stack"]);
    }

    #[test]
    fn a_ruby_call_on_self_is_a_call_of_the_class_or_module_it_sits_in() {
        let src = "module Shop\n  class A\n    def f\n      self.g(1)\n      self.class.h(2)\n      self.b.g(3)\n    end\n    def self.s = self.h(4)\n    class << self\n      def t = self.h(5)\n    end\n  end\n  def self.q\n    self.r(6)\n  end\nend\nself.top(7)\n";
        assert_eq!(
            sites("a.rb", src),
            [
                "Shop::A::g 4:12 in fn Shop::A::f",
                "Shop::A::class 5:12 in fn Shop::A::f",
                "Shop::A::h 5:18 in fn Shop::A::f",
                "Shop::A::b 6:12 in fn Shop::A::f",
                "self::b::g 6:14 in fn Shop::A::f",
                "Shop::A::h 8:23 in fn Shop::A::s",
                "Shop::A::h 10:20 in fn Shop::A::t",
                "Shop::r 14:10 in fn Shop::q",
                "self::top 17:6 in -",
            ]
        );
    }

    #[test]
    fn a_ruby_new_on_the_class_it_sits_in_builds_that_class() {
        let src = "class Order\n  def self.build\n    new(1)\n    self.new(2).save\n    make(3).new(4)\n  end\n  def copy\n    self.class.new(5)\n  end\nend\nmodule Findable\n  def find\n    new(6)\n  end\nend\ndef free\n  new(7)\nend\n";
        assert_eq!(
            sites("a.rb", src),
            [
                "Order 3:5 in fn Order::build",
                "Order 4:10 in fn Order::build",
                "Order::save 4:17 in fn Order::build",
                "make 5:5 in fn Order::build",
                "new 5:13 in fn Order::build",
                "Order::class 8:10 in fn Order::copy",
                "Order 8:16 in fn Order::copy",
                "new 13:5 in fn Findable::find",
                "new 17:3 in fn free",
            ]
        );
    }

    #[test]
    fn a_python_cls_called_in_a_method_builds_its_class() {
        let src = "class Order:\n    class Line:\n        @classmethod\n        def of(cls):\n            return cls(1)\n    @classmethod\n    def of(cls, other):\n        other().cls(2)\n        return cls(3).save()\n    def copy(self):\n        return self.__class__(4)\n\ndef free(cls):\n    return cls(5)\n";
        assert_eq!(
            sites("a.py", src),
            [
                "Order::Line 5:20 in fn Order::Line::of",
                "other 8:9 in fn Order::of",
                "cls 8:17 in fn Order::of",
                "Order 9:16 in fn Order::of",
                "save 9:23 in fn Order::of",
                "Order 11:21 in fn Order::copy",
                "cls 14:12 in fn free",
            ]
        );
    }

    #[test]
    fn a_python_call_on_the_class_of_self_is_a_call_of_the_class() {
        let src = "class A:\n    def m(self):\n        type(self).ap()\n        self.__class__.ap()\n        type(x).ap()\n        type(self).x.ap()\n";
        assert_eq!(
            sites("a.py", src),
            [
                "type 3:9 in fn A::m",
                "A::ap 3:20 in fn A::m",
                "A::ap 4:24 in fn A::m",
                "type 5:9 in fn A::m",
                "ap 5:17 in fn A::m",
                "type 6:9 in fn A::m",
                "self::__class__::x::ap 6:22 in fn A::m",
            ]
        );
    }

    #[test]
    fn a_call_on_the_this_of_an_outer_class_is_a_call_of_that_class() {
        let java = "class A {\n  class B { void f() { A.this.go(); } }\n  void m() { run(new C() { void f() { A.this.go(); } }); }\n}\n";
        assert_eq!(
            sites("A.java", java),
            [
                "A::go 2:31 in fn A::B::f",
                "run 3:14 in fn A::m",
                "C 3:22 in fn A::m",
                "A::go 3:46 in fn A::m::f",
            ]
        );
        let kotlin = "class A {\n  inner class B {\n    fun f() { this@A.go(); x.apply { this@apply.go() } }\n  }\n}\n";
        assert_eq!(
            sites("A.kt", kotlin),
            [
                "A::go 3:22 in fn A::B::f",
                "x::apply 3:30 in fn A::B::f",
                "this@apply::go 3:49 in fn A::B::f",
            ]
        );
        let scala = "class A {\n  class B { def f() = A.this.go() }\n}\n";
        assert_eq!(sites("A.scala", scala), ["A::go 2:30 in fn A::B::f"]);
    }

    #[test]
    fn a_cpp_variable_built_with_arguments_is_a_call_of_its_type() {
        let src = "void f() {\n  Foo a(1);\n  Foo b{1};\n  const ns::Foo c(1), d{2};\n  std::lock_guard<std::mutex> lock(mu_);\n  if (Foo e{g()}; e) {}\n  int n(2);\n  Foo h;\n  Foo i = 3;\n  Foo j[2]{1};\n  Foo k = {1};\n  Foo *l(m);\n  Foo o();\n  Foo p(int);\n  auto q(r);\n}\n\
                   Foo top(1);\nFoo Foo::one(1);\nFoo make(Bar);\n\
                   struct M {\n  Foo a{1};\n  int b{2};\n  Foo c = {3};\n  Foo d;\n};\n";
        assert_eq!(
            sites("a.cpp", src),
            [
                "Foo 2:3 in fn f",
                "Foo 3:3 in fn f",
                "ns::Foo 4:13 in fn f",
                "std::lock_guard 5:8 in fn f",
                "Foo 6:7 in fn f",
                "g 6:13 in fn f",
                "Foo 17:1 in -",
                "Foo 18:1 in -",
                "Foo 21:3 in struct M",
            ]
        );
    }

    #[test]
    fn a_qt_emit_is_a_call_of_the_signal() {
        let src = "void W::f() {\n  emit changed(1);\n  Q_EMIT moved(x);\n}\n";
        assert_eq!(
            sites("a.cpp", src),
            ["changed 2:8 in fn W::f", "moved 3:10 in fn W::f"]
        );
    }

    #[test]
    fn a_cpp_initializer_that_builds_a_base_class_is_a_call_of_it_and_one_of_a_member_is_not() {
        let src = "struct D : public ns::Bar, Baz<int> {\n  D() : Bar(1), Baz<int>{2}, size_(3) {}\n  D(int a);\n  int size_;\n};\n\
                   D::D(int a) : ns::Bar(a), size_(4) {}\n\
                   View::View(QWidget *p) : QWidget(p), ui::Base(p), List<int>(5), size_(6) {}\n";
        assert_eq!(
            sites("a.cpp", src),
            [
                "Bar 2:9 in fn D::D",
                "Baz 2:17 in fn D::D",
                "ns::Bar 6:19 in fn D::D",
                "ui::Base 7:42 in fn View::View",
                "List 7:51 in fn View::View",
            ]
        );
    }

    #[test]
    fn a_base_class_built_in_a_class_header_is_a_call_of_it() {
        let kotlin = "@Ann(1)\nclass A : ui.Base<Int>(2), I, J by k\nobject O : Base(3)\nval x = object : Base(4) {}\nclass B : Base {\n  constructor() : super(5)\n}\n";
        assert_eq!(
            sites("a.kt", kotlin),
            [
                "ui::Base 2:14 in class A",
                "Base 3:12 in object O",
                "Base 4:18 in val x",
            ]
        );
        let scala = "class A extends Base(1) with T\nobject O extends ui.Base[Int](2)\nclass C extends Base\nenum E(n: Int) {\n  case One extends E(1)\n}\n";
        assert_eq!(
            sites("a.scala", scala),
            [
                "Base 1:17 in class A",
                "ui::Base 2:21 in object O",
                "E 5:20 in enum E::One",
            ]
        );
        let csharp = "class B(int x) : Base(x), I { }\nrecord R(int x) : ui.Base<int>(x);\nclass C : Base, I { }\nclass D : Base { D() : base(1) { } }\n";
        assert_eq!(
            sites("a.cs", csharp),
            ["Base 1:18 in class B", "ui::Base 2:22 in record R"]
        );
    }

    #[test]
    fn a_csharp_new_without_a_type_is_a_call_of_the_type_declared() {
        let src = "class C {\n  Foo a = new(1), b = new(2);\n  static readonly Foo c = new() { A = 1 };\n  Foo D { get; } = new(3);\n  void M() {\n    ns.Foo? e = new(G());\n    List<int> h = new();\n    var i = new();\n    Foo[] j = { new(4) };\n    Foo k = null;\n    Foo l = Make();\n  }\n}\n";
        let found = sites("C.cs", src);
        let names: Vec<&str> = found
            .iter()
            .map(|s| &s[..s.find(" in ").unwrap()])
            .collect();
        assert_eq!(
            names,
            [
                "Foo 2:3",
                "Foo 3:19",
                "Foo 4:3",
                "ns::Foo 6:8",
                "G 6:21",
                "List 7:5",
                "Make 11:13",
            ]
        );
    }

    #[test]
    fn a_bash_command_run_through_timeout_find_and_the_like_is_a_call() {
        let src = "timeout 5 go one\ntimeout \"$t\" go\ndoas go\nsetsid go\nstdbuf -oL -e0 go\n\
                   find . -type f -exec go {} \\; -execdir stop {} +\n\
                   coproc go one\ncoproc { go; }\ncoproc W { go; }\n";
        assert_eq!(
            sites("a.sh", src),
            [
                "timeout 1:1 in -",
                "go 1:11 in -",
                "timeout 2:1 in -",
                "go 2:14 in -",
                "doas 3:1 in -",
                "go 3:6 in -",
                "setsid 4:1 in -",
                "go 4:8 in -",
                "stdbuf 5:1 in -",
                "go 5:16 in -",
                "find 6:1 in -",
                "go 6:22 in -",
                "stop 6:40 in -",
                "coproc 7:1 in -",
                "go 7:8 in -",
                "coproc 8:1 in -",
                "go 8:10 in -",
                "coproc 9:1 in -",
                "go 9:12 in -",
            ]
        );
        // The word after an option may be its value.
        let options = "timeout -s KILL 5 go\nstdbuf -o L go\nxargs -n1 go\nsudo -u root go\nfind . -name go\n";
        assert_eq!(
            sites("a.sh", options),
            [
                "timeout 1:1 in -",
                "stdbuf 2:1 in -",
                "xargs 3:1 in -",
                "sudo 4:1 in -",
                "find 5:1 in -",
            ]
        );
    }

    #[test]
    fn a_bash_command_run_through_two_others_is_a_call() {
        let src = "sudo timeout 5 go now\nnohup env A=1 bash ./x/run.sh one\nfind . -exec sudo go {} \\;\nsudo go timeout 5 x\n";
        assert_eq!(
            sites("a.sh", src),
            [
                "sudo 1:1 in -",
                "timeout 1:6 in -",
                "go 1:16 in -",
                "nohup 2:1 in -",
                "env 2:7 in -",
                "bash 2:15 in -",
                "run::sh 2:24 in -",
                "find 3:1 in -",
                "sudo 3:14 in -",
                "go 3:19 in -",
                "sudo 4:1 in -",
                "go 4:6 in -",
            ]
        );
    }

    #[test]
    fn a_construct_the_grammar_cannot_read_hides_no_call_of_the_other_declarations() {
        let go = "package p\n\nfunc a() {\n\tone(1)\n}\n\nfunc {{.Name}}() {\n\ttwo(2)\n}\n\nfunc b() {\n\tif x {\n\t\tthree(3)\n\t}\n\tfour(`\nfunc c() { no(1) }\n`)\n}\n";
        let found = sites("a.go", go);
        for call in ["one 4:2 in fn a", "three 13:3 in fn b", "four 15:2 in fn b"] {
            assert!(found.iter().any(|s| s == call), "{call}: {found:?}");
        }
        assert!(!found.iter().any(|s| s.starts_with("no ")), "{found:?}");
        let kotlin = "class A { fun x() {} fun y() = } }\ninterface I {\n  fun def() { im() }\n}\nfun top() {\n  this.g(1)\n}\n";
        let found = sites("a.kt", kotlin);
        for call in ["im 3:15 in fn I::def", "this::g 6:8 in fn top"] {
            assert!(found.iter().any(|s| s == call), "{call}: {found:?}");
        }
        let php = "<?php\nclass A {\n  function f( { one(1); }\n}\n\nclass B {\n  function g() { $this->h(2); }\n}\n";
        let found = sites("a.php", php);
        assert!(
            found.iter().any(|s| s == "B::h 7:25 in fn B::g"),
            "{found:?}"
        );
    }

    #[test]
    fn what_an_attribute_is_given_is_no_call() {
        let rust = "#![allow(all(x))]\n#[cfg(all(unix, not(test)))]\n#[doc = include_str!(\"a.md\")]\nfn f() {\n    #[cfg(any(unix))]\n    go(1);\n    items! {\n        #[cfg(any(unix))]\n        #![doc(hidden(1))]\n        const A: u8 = go(2);\n        vec![go(3)]\n    }\n}\n";
        assert_eq!(
            sites("a.rs", rust),
            [
                "include_str 3:9 in -",
                "go 6:5 in fn f",
                "items 7:5 in fn f",
                "go 10:23 in fn f",
                "vec 11:9 in fn f",
                "go 11:14 in fn f",
            ]
        );
        let code = "#[case(date!(1), Day::from(two(2)), Some(3), \"4\".parse::<u8>(four(4)).unwrap(), any(5))]\nfn f() {}\nstruct A {\n    #[arg(value_parser = port(6), long(x))]\n    a: u8,\n}\nitems! {\n    #[doc = concat!(\"a\")]\n    #[rstest::case(day::from(7))]\n    struct B;\n}\n";
        let found = sites("a.rs", code);
        let calls: Vec<&str> = found.iter().map(|s| &s[..s.find(' ').unwrap()]).collect();
        assert_eq!(
            calls,
            [
                "date",
                "Day::from",
                "two",
                "Some",
                "parse",
                "four",
                "unwrap",
                "port",
                "items",
                "concat",
                "day::from",
            ]
        );
        let c = "int f(const char *s, ...) __attribute__((format(printf, 1, 2)));\nstruct S { int x; } __attribute__((aligned(16)));\nint g(void) { return f(\"a\"); }\n";
        assert_eq!(sites("a.c", c), ["f 3:22 in fn g"]);
        assert_eq!(sites("a.cpp", c), ["f 3:22 in fn g"]);
    }

    #[test]
    fn a_name_an_attribute_calls_with_no_argument_is_a_call() {
        let rust = "#[case(sample_data())]\n#[cfg(any(unix))]\nfn t() {}\n";
        assert_eq!(sites("a.rs", rust), ["sample_data 1:8 in -"]);
    }

    #[test]
    fn rust_self_built_in_an_impl_is_a_call_of_its_type() {
        let src = "struct P(u8);\nimpl P {\n    fn new() -> Self {\n        Self(1)\n    }\n}\nimpl Tr for S {\n    fn new() -> Self {\n        check!(Self(2));\n        Self { x: 1 }\n    }\n}\n";
        assert_eq!(
            sites("a.rs", src),
            [
                "P 4:9 in fn P::new",
                "check 9:9 in fn S::new",
                "S 9:16 in fn S::new",
                "S 10:9 in fn S::new",
            ]
        );
    }

    #[test]
    fn a_go_conversion_to_a_predeclared_type_is_no_call() {
        let src = "package a\n\nfunc f() {\n\tx := int64(size(1)) + int64(2)\n\ty := string(b)\n\tz := pkg.string(b)\n}\n";
        assert_eq!(
            sites("a.go", src),
            ["size 4:13 in fn f", "pkg::string 6:11 in fn f"]
        );
    }

    #[test]
    fn a_javascript_this_constructor_is_the_class() {
        let src = "class A {\n  copy() {\n    this.constructor.check(1);\n    return new this.constructor(2);\n  }\n}\nnew this.constructor(3);\n";
        assert_eq!(
            sites("a.js", src),
            [
                "A::check 3:22 in fn A::copy",
                "A 4:21 in fn A::copy",
                "this::constructor 7:10 in -",
            ]
        );
    }

    #[test]
    fn an_operator_written_as_a_call_is_none() {
        let cpp = "void f() { auto a = typeid(g(1)).name(); bool b = noexcept(h(2)); }\n";
        assert_eq!(
            sites("a.cpp", cpp),
            ["g 1:28 in fn f", "name 1:34 in fn f", "h 1:60 in fn f"]
        );
        let c = "#if __has_attribute(hot)\nstatic_assert(1, \"a\");\n#endif\nvoid f(void) { __typeof__(g(1)) x; _Static_assert(1, \"b\"); }\n";
        assert_eq!(sites("a.c", c), ["g 4:27 in fn f"]);
        let csharp = "class A { void F() { G(nameof(F)); } }\n";
        assert_eq!(sites("a.cs", csharp), ["G 1:22 in fn A::F"]);
        let php = "<?php\nif (isset($a) && !Empty(f(1))) { g(2); }\n";
        assert_eq!(sites("a.php", php), ["f 2:25 in -", "g 2:34 in -"]);
    }

    #[test]
    fn a_method_named_as_an_operator_is_a_call() {
        let php = "<?php\nclass Collection {\n  public function empty(): bool { return true; }\n  \
                   public function use_them($c) {\n    $c->empty();\n    $c?->isset();\n    \
                   return Collection::empty();\n  }\n}\n";
        assert_eq!(
            sites("a.php", php),
            [
                "c::empty 5:9 in fn Collection::use_them",
                "c::isset 6:10 in fn Collection::use_them",
                "Collection::empty 7:24 in fn Collection::use_them",
            ]
        );
        let csharp = "class A { void F(B o) { o.nameof(); } }\n";
        assert_eq!(sites("a.cs", csharp), ["o::nameof 1:27 in fn A::F"]);
    }

    #[test]
    fn a_call_on_a_cast_is_a_call_of_the_type_it_names() {
        let calls = |file: &str, src: &str| -> Vec<String> {
            let found = sites(file, src);
            let loads = found.iter().filter(|s| s.contains("oad "));
            loads.map(|s| s[..s.find(' ').unwrap()].into()).collect()
        };
        assert_eq!(
            calls(
                "A.java",
                "class A { void f() { ((Store) o).load(1); ((db.Store<T>) o).load(2); ((int) o).load(3); } }\n"
            ),
            ["Store::load", "db::Store::load", "load"]
        );
        assert_eq!(
            calls(
                "a.cs",
                "class A { void F() { ((Store)o).Load(1); (o as db.Store).Load(2); } }\n"
            ),
            ["Store::Load", "db::Store::Load"]
        );
        assert_eq!(
            calls(
                "a.kt",
                "fun f() {\n  (o as Store).load(1)\n  (o as? db.Store<Int>)?.load(2)\n}\n"
            ),
            ["Store::load", "db::Store::load"]
        );
        assert_eq!(
            calls(
                "a.ts",
                "(o as Store).load(1); (<Store>o).load(2); (o as unknown as db.Store<X>)!.load(3); (o as any).load(4);\n"
            ),
            ["Store::load", "Store::load", "db::Store::load", "load"]
        );
        assert_eq!(
            calls(
                "a.cpp",
                "void f() { static_cast<Store *>(p)->load(1); dynamic_cast<const db::Store &>(p).load(2); ((Store *)p)->load(3); }\n"
            ),
            ["Store::load", "db::Store::load", "Store::load"]
        );
        assert_eq!(
            calls(
                "a.go",
                "package p\n\nfunc f() {\n\to.(*Store).Load(1)\n\to.(db.Store).Load(2)\n}\n"
            ),
            ["Store::Load", "db::Store::Load"]
        );
        assert_eq!(
            calls(
                "a.rs",
                "fn f() { (o as Store).load(1); (o as &db::Store).load(2); }\n"
            ),
            ["Store::load", "db::Store::load"]
        );
    }

    #[test]
    fn a_javascript_call_through_a_comma_or_a_cast_is_a_call_of_the_name() {
        let js = "(0, util.load)(1);\n(1, a, b)(2);\n";
        assert_eq!(sites("a.js", js), ["util::load 1:10 in -", "b 2:8 in -"]);
        let ts = "(p as any)(1);\n(<any>q)(2);\n(r.s satisfies T as any)(3);\n";
        assert_eq!(
            sites("a.ts", ts),
            ["p 1:2 in -", "q 2:7 in -", "r::s 3:4 in -"]
        );
    }

    #[test]
    fn a_csharp_call_after_a_null_forgiving_mark_keeps_its_receiver() {
        let src = "class A { void F() { a!.B(1); a!.b!.C(2); this!.D(3); new Store()!.E(4); } }\n";
        assert_eq!(
            sites("a.cs", src),
            [
                "a::B 1:25 in fn A::F",
                "a::b::C 1:37 in fn A::F",
                "A::D 1:49 in fn A::F",
                "Store 1:59 in fn A::F",
                "Store::E 1:68 in fn A::F",
            ]
        );
    }

    #[test]
    fn this_in_a_kotlin_extension_is_the_type_it_extends() {
        let src = "fun Store.a() { this.load(1) }\nfun <T> db.Store<T>?.b() = this.load(2)\nval Store.c: Int get() = this.load(3)\nclass Shop {\n  fun Store.d(): Shop { this.load(4); return this@Shop.make(5) }\n  fun e(): Store = this.make(6)\n}\n";
        let found = sites("a.kt", src);
        let calls: Vec<&str> = found.iter().map(|s| &s[..s.find(' ').unwrap()]).collect();
        assert_eq!(
            calls,
            [
                "Store::load",
                "db::Store::load",
                "Store::load",
                "Store::load",
                "Shop::make",
                "Shop::make",
            ]
        );
    }

    #[test]
    fn a_call_on_the_super_of_a_named_base_is_a_call_of_that_base() {
        let kotlin = "class A : B, C {\n  fun f() {\n    super<B>.go(1)\n    super<db.C>.go(2)\n    super@A.go(3)\n    super.go(4)\n  }\n}\n";
        assert_eq!(
            sites("a.kt", kotlin),
            [
                "B::go 3:14 in fn A::f",
                "db::C::go 4:17 in fn A::f",
                "super::go 5:13 in fn A::f",
                "super::go 6:11 in fn A::f",
            ]
        );
        let scala = "class A extends B with C {\n  def f() = { super[C].go(1); super.go(2) }\n}\n";
        assert_eq!(
            sites("a.scala", scala),
            ["C::go 2:24 in fn A::f", "super::go 2:37 in fn A::f"]
        );
    }
}
