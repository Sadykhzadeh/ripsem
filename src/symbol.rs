use bitcode::{Decode, Encode};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Encode, Decode)]
pub struct Symbol {
    pub kind: String,
    pub name: String,
}

impl Symbol {
    pub fn heading(name: String) -> Self {
        Self {
            kind: "heading".into(),
            name,
        }
    }

    /// A section of a document, not a declaration of code.
    pub fn is_heading(&self) -> bool {
        self.kind == "heading"
    }

    /// A block whose members are declarations searched for on their own, as
    /// a class's methods are.
    pub fn is_container(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "impl" | "class" | "struct" | "record" | "object" | "trait" | "interface" | "mod"
        )
    }

    pub fn label(&self) -> String {
        format!("{} {}", self.kind, self.name)
    }

    /// The name without the declarations it sits in: `refresh` for
    /// `Searcher::refresh`.
    pub fn leaf(&self) -> &str {
        self.name.rsplit("::").next().unwrap_or(&self.name)
    }

    /// Whether `name` is the whole name or its last parts, cut between two
    /// declarations: `Session::refresh` and `refresh` both name
    /// `auth::Session::refresh`.
    pub fn is_named(&self, name: &str) -> bool {
        self.name == name
            || self
                .name
                .strip_suffix(name)
                .is_some_and(|rest| rest.ends_with("::"))
    }
}

/// One of the declarations a chunk holds, with the lines it spans. A chunk
/// groups small neighbours, so the one a search asks for is often not the first.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct Declaration {
    pub symbol: Symbol,
    pub start_line: usize,
    pub end_line: usize,
}

impl Declaration {
    /// An `impl` block adds to a type declared elsewhere.
    pub fn is_extension(&self) -> bool {
        self.symbol.kind == "impl"
    }

    /// A block whose members are declarations searched for on their own, as
    /// a class's methods are.
    pub fn is_container(&self) -> bool {
        self.symbol.is_container()
    }
}

/// Grammars name their nodes differently per language, but they agree on two
/// conventions: a declaration's node kind spells out what is being declared, and
/// the identifier sits in a `name`, `type` or `declarator` field. Reading both
/// keeps this generic — there is no per-language table to keep in step with
/// eighteen grammars, and a language that breaks the convention degrades to an
/// unnamed chunk rather than a wrong one.
#[cfg(feature = "treesitter")]
pub fn declaration(
    node: &tree_sitter::Node,
    text: &str,
    enclosing: Option<&Symbol>,
) -> Option<Symbol> {
    let (kind, (start, end)) = raw_declaration(node, text)?;
    Some(named(kind, &text[start..end], enclosing))
}

/// The row a declaration starts on: the first token of its node that is not in
/// an annotation, attribute or decorator. Java, Kotlin, C#, PHP and TypeScript
/// put those inside the declaration's node, Python and Rust keep them outside,
/// so a declaration starts at its own keyword or name line in every grammar.
#[cfg(feature = "treesitter")]
pub fn declaration_row(node: &tree_sitter::Node) -> usize {
    first_row_past_annotations(node).unwrap_or(node.start_position().row)
}

/// A cursor rather than recursion: `a.b.c = function () {}` starts with a token as deep as its
/// target is long.
#[cfg(feature = "treesitter")]
fn first_row_past_annotations(node: &tree_sitter::Node) -> Option<usize> {
    let mut cursor = node.walk();
    loop {
        let kind = cursor.node().kind();
        let annotation = (kind.contains("annotation") && !kind.ends_with("declaration"))
            || kind.contains("attribute_")
            || kind.contains("decorator");
        // A comment after an annotation is no more the declaration than the annotation is.
        if !annotation && !kind.contains("comment") {
            if cursor.goto_first_child() {
                continue;
            }
            return Some(cursor.node().start_position().row);
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return None;
            }
        }
    }
}

/// A namespace that names the rest of its file and has no block: C#'s
/// `namespace App.Models;` and PHP's `namespace App\Models;`.
#[cfg(feature = "treesitter")]
pub fn is_file_scoped_namespace(node: &tree_sitter::Node) -> bool {
    match node.kind() {
        "file_scoped_namespace_declaration" => true,
        "namespace_definition" => node.child_by_field_name("body").is_none(),
        _ => false,
    }
}

/// The kind a node declares and the bytes of its name, before the name of an
/// enclosing declaration is put in front of it. [`named`] completes it.
#[cfg(feature = "treesitter")]
pub fn raw_declaration(
    node: &tree_sitter::Node,
    text: &str,
) -> Option<(&'static str, (usize, usize))> {
    let node_kind = node.kind();
    if is_reference(node, node_kind) {
        return None;
    }
    if is_prototype(node, node_kind) {
        let (start, end) = declared_name(node)?;
        return (!is_macro_member(node, text, &text[start..end])).then_some(("fn", (start, end)));
    }
    // `operator int();` in a class has no function declarator, only what it converts to.
    if node_kind == "operator_cast" && node.parent().is_some_and(|p| p.kind() == "declaration") {
        return Some(("fn", identifier_span(node)?));
    }
    if node_kind == "method_signature" && in_type_annotation(node) {
        return None;
    }
    if let Some(span) = kotlin_property(node, node_kind) {
        return Some(("val", span));
    }
    if let Some(span) = constructor_property(node, node_kind) {
        return Some(("val", span));
    }
    if let Some(span) = typescript_enum_member(node, node_kind, text) {
        return Some(("enum", span));
    }
    if let Some(span) = kotlin_enum_entry(node, node_kind) {
        return Some(("enum", span));
    }
    if node_kind == "function_definition"
        && node.start_position().column == 0
        && let Some(span) = macro_definition(text, node.start_byte())
            .and_then(|made| made.name(text, node.start_byte()))
    {
        return Some(("fn", span));
    }
    if node_kind == "function_definition" && is_macro_block(node, text) {
        return None;
    }
    if let Some((kind, names)) = several_names(node, node_kind, text) {
        return names.first().map(|&name| (kind, name));
    }
    if matches!(node_kind, "const_item" | "static_item")
        && (inside_body(node, &RUST_BODIES)
            || declared_name(node).is_some_and(|(start, end)| &text[start..end] == "_"))
    {
        return None;
    }
    if let Some(span) = module_object_function(node, node_kind) {
        return Some(("fn", span));
    }
    if let Some(span) = kotlin_secondary_constructor(node, node_kind) {
        return Some(("fn", span));
    }
    if let Some(span) = ruby_dsl_method(node, node_kind, text) {
        return Some(("fn", span));
    }
    if matches!(
        node_kind,
        "property_element" | "property_promotion_parameter"
    ) {
        return Some(("property", declared_name(node)?));
    }
    if let Some(span) = php_define(node, node_kind, text) {
        return Some(("const", span));
    }
    if let Some(span) = ruby_alias(node, node_kind) {
        return Some(("fn", span));
    }
    if let Some(found) = ruby_built_class(node, node_kind, text) {
        return Some(found);
    }
    if let Some(found) = csharp_property(node, node_kind) {
        return Some(found);
    }
    if let Some(span) = csharp_operator(node, node_kind) {
        return Some(("fn", span));
    }
    if let Some(span) = csharp_destructor(node, node_kind) {
        return Some(("fn", span));
    }
    if let Some(kind) = rust_flags_kind(node, node_kind, text) {
        let (start, end) = declared_name(node)?;
        return (&text[start..end] != "_").then_some((kind, (start, end)));
    }
    if node_kind == "class" && is_bound_class(node, text) {
        return None;
    }
    match is_binding(node_kind) {
        true => {
            let Some(name) = bound_function_name(node, text) else {
                return bound_constant(node, node_kind, text);
            };
            // `var Writer = class {}` declares a class, as a bundler writes one.
            let bound_class = node
                .child_by_field_name("value")
                .or_else(|| node.child_by_field_name("right"))
                .is_some_and(|value| value.kind() == "class");
            Some((if bound_class { "class" } else { "fn" }, name))
        }
        false => {
            let kind = kotlin_class_kind(node, node_kind).or_else(|| declared_kind(node_kind))?;
            let (start, end) = declared_name(node)?;
            let start = kotlin_receiver(node).unwrap_or(start);
            Some((kind, (start, end)))
        }
    }
}

/// `bitflags! { struct Mode: u32 { const READ = 1; } }` is parsed as an enum with a variant for
/// each constant, and declares what its source says.
#[cfg(feature = "treesitter")]
fn rust_flags_kind(node: &tree_sitter::Node, node_kind: &str, text: &str) -> Option<&'static str> {
    match node_kind {
        "enum_item" => {
            let before = text[..node.child_by_field_name("name")?.start_byte()].trim_end();
            ["struct", "impl"]
                .into_iter()
                .find(|word| before.ends_with(word))
        }
        "enum_variant" => text[..node.start_byte()]
            .trim_end()
            .ends_with("const")
            .then_some("const"),
        _ => None,
    }
}

/// A C or C++ function whose head is a macro call: `TEST(Suite, First) {` or
/// `SYSCALL_DEFINE3(read, unsigned int, fd) {`.
#[cfg(feature = "treesitter")]
pub struct MacroDefinition {
    /// The bytes between the parentheses.
    pub arguments: (usize, usize),
    /// Whether the body comes right after them, and not after parameters of its own as in
    /// `BENCHMARK_F(Fixture, Run)(State& s) {`.
    pub direct: bool,
}

/// The macro that heads a function at `at`, the start of a line: a name in upper case, its
/// arguments and a brace. None for any other text.
#[cfg(feature = "treesitter")]
pub fn macro_definition(text: &str, at: usize) -> Option<MacroDefinition> {
    let bytes = text.as_bytes();
    let word = bytes[at..]
        .iter()
        .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || **b == b'_')
        .count();
    let open = at + word;
    if word < 3 || bytes.get(open) != Some(&b'(') || bytes[at..open].iter().all(|b| *b == b'_') {
        return None;
    }
    let past_blanks = |from: usize| {
        let skipped = bytes[from..].iter().take_while(|b| b.is_ascii_whitespace());
        from + skipped.count()
    };
    let close = closing_parenthesis(bytes, open)?;
    let mut next = past_blanks(close + 1);
    let direct = bytes.get(next) != Some(&b'(');
    if !direct {
        next = past_blanks(closing_parenthesis(bytes, next)? + 1);
    }
    (bytes.get(next) == Some(&b'{')).then_some(MacroDefinition {
        arguments: (open + 1, close),
        direct,
    })
}

/// The longest head of a macro-defined function that is read, so that a file of lines that each
/// open a parenthesis and never close it costs its size and not its size squared: every line start
/// is looked at, and without a bound each would read the rest of the file.
#[cfg(feature = "treesitter")]
const MACRO_HEAD: usize = 1024;

/// Where the parenthesis opened at `open` closes, past the ones in string and character constants.
/// None when it takes more than [`MACRO_HEAD`] bytes to get there.
#[cfg(feature = "treesitter")]
fn closing_parenthesis(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote = None;
    let mut at = open;
    let end = bytes.len().min(open.saturating_add(MACRO_HEAD));
    while at < end {
        match (quote, bytes[at]) {
            (Some(_), b'\\') => at += 1,
            (Some(q), b) if b == q => quote = None,
            (Some(_), b'\n') => return None,
            (Some(_), _) => {}
            (None, b @ (b'"' | b'\'')) => quote = Some(b),
            (None, b'(') => depth += 1,
            (None, b')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(at);
                }
            }
            // A statement ends before the call does: this is no macro call.
            (None, b';' | b'{' | b'}') => return None,
            _ => {}
        }
        at += 1;
    }
    None
}

#[cfg(feature = "treesitter")]
impl MacroDefinition {
    /// The bytes of the name the macro, written at `at`, gives its function: the text of a string,
    /// as in `TEST_CASE("adds")`, both names of a test in a suite or a method of a class, `Suite,
    /// First`, which [`named`] joins, and else the first argument. The macro's own word where its
    /// arguments name nothing, `NAPI_MODULE_INIT() {` or `DEFINE_ALLOCATOR(struct inode, cache) {`.
    fn name(&self, text: &str, at: usize) -> Option<(usize, usize)> {
        let (from, to) = self.arguments;
        let span = |part: &str| {
            let start = part.as_ptr() as usize - text.as_ptr() as usize;
            (start, start + part.len())
        };
        let word = Some((at, from - 1));
        let arguments = text[from..to].trim();
        if let Some(string) = arguments.strip_prefix('"') {
            let name = string.find('"').map_or("", |end| &string[..end]);
            return match name.is_empty() {
                true => word,
                false => Some(span(name)),
            };
        }
        let mut parts = arguments.split(',').map(str::trim);
        let Some(first) = parts
            .next()
            .filter(|p| is_plain_name(p) && !is_type_word(p))
        else {
            return word;
        };
        let macro_name = &text[at..from - 1];
        let pairs = macro_name.ends_with("_F")
            || macro_name.ends_with("_P")
            || macro_name.contains("METHOD")
            || (macro_name.contains("TEST") && !macro_name.contains("TEST_CASE"));
        match (parts.next().filter(|p| is_plain_name(p)), parts.next()) {
            (Some(_), None) if pairs => Some(span(arguments)),
            _ => Some(span(first)),
        }
    }

    /// Whether the function the macro heads can be named, so that [`crate::semantic::parse`] may
    /// write over the macro and [`raw_declaration`] read the name back from the source.
    pub fn names(&self, text: &str, at: usize) -> bool {
        self.name(text, at).is_some()
    }
}

#[cfg(feature = "treesitter")]
fn is_plain_name(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether a word is a type of C or C++ and so names no function: `MODULE_INIT(void) {` is named
/// after the macro and not after what it takes.
#[cfg(feature = "treesitter")]
fn is_type_word(word: &str) -> bool {
    matches!(
        word,
        "void"
            | "bool"
            | "char"
            | "short"
            | "int"
            | "long"
            | "float"
            | "double"
            | "signed"
            | "unsigned"
            | "auto"
    )
}

/// Whether a C++ function definition is a block that a macro heads inside a function, as in
/// `FOREACH(item, all) { .. }`: C++ has no function in a function, and this one no return type.
#[cfg(feature = "treesitter")]
fn is_macro_block(node: &tree_sitter::Node, text: &str) -> bool {
    node.child_by_field_name("type").is_none()
        && declared_name(node).is_some_and(|(start, end)| {
            text[start..end].len() > 2
                && text[start..end]
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        })
        && node
            .parent()
            .is_some_and(|p| p.kind() == "compound_statement")
}

/// Whether a prototype in a C++ class is a macro call, `DISALLOW_COPY_AND_ASSIGN(Box);`: only a
/// constructor has no return type, and it is named as its class is.
#[cfg(feature = "treesitter")]
fn is_macro_member(node: &tree_sitter::Node, text: &str, name: &str) -> bool {
    is_constant_name(name)
        && name.contains('_')
        && !names_its_class(node, text, name)
        && node.parent().is_some_and(|declaration| {
            matches!(declaration.kind(), "declaration" | "field_declaration")
                && declaration.child_by_field_name("type").is_none()
        })
}

/// Whether a prototype is named as the class or struct it sits in, so it is that constructor and no
/// macro call however the class is spelled: `class MY_WIDGET { MY_WIDGET(int size); };`.
#[cfg(feature = "treesitter")]
fn names_its_class(node: &tree_sitter::Node, text: &str, name: &str) -> bool {
    let mut above = node.parent();
    while let Some(one) = above {
        if matches!(
            one.kind(),
            "class_specifier" | "struct_specifier" | "union_specifier"
        ) {
            return one
                .child_by_field_name("name")
                .is_some_and(|of| &text[of.start_byte()..of.end_byte()] == name);
        }
        above = one.parent();
    }
    false
}

/// The names a node declares after the one [`raw_declaration`] gives, which are of the same kind:
/// `b` in Go's `var a, b = 1, 2`.
#[cfg(feature = "treesitter")]
pub fn further_names(node: &tree_sitter::Node, text: &str) -> Vec<(usize, usize)> {
    several_names(node, node.kind(), text)
        .map(|(_, names)| names.into_iter().skip(1).collect())
        .unwrap_or_default()
}

/// What a node that can declare several names at once declares, or None for any other node. The
/// names are empty where it declares none, as in a function body.
#[cfg(feature = "treesitter")]
fn several_names(
    node: &tree_sitter::Node,
    node_kind: &str,
    text: &str,
) -> Option<(&'static str, Vec<(usize, usize)>)> {
    match node_kind {
        "var_spec" => Some(("var", go_names(node, text))),
        "const_spec" => Some(("const", go_names(node, text))),
        "declaration" => Some(("var", c_file_variables(node, text))),
        // Scala's `type Id = Int` is one too, and names itself in its `name` field.
        "type_definition" if node.child_by_field_name("declarator").is_some() => {
            Some(("type", declarator_names(node)))
        }
        "variable_declaration" => csharp_field(node, text),
        "constant_declaration" => Some(("const", declarator_names(node))),
        "field_declaration" if is_java_constant(node) => Some(("const", declarator_names(node))),
        "field_declaration" => Some(("var", cpp_static_members(node, text))),
        "val_definition" | "var_definition" | "val_declaration" | "var_declaration" => {
            Some(("val", scala_values(node)))
        }
        _ => None,
    }
}

/// What a C# field or event declares: a `const`, a `static readonly` field, which is a constant of
/// any type, and an event. The names sit in the `variable_declaration` below it. None for any other
/// field and for a local variable.
#[cfg(feature = "treesitter")]
fn csharp_field(
    node: &tree_sitter::Node,
    text: &str,
) -> Option<(&'static str, Vec<(usize, usize)>)> {
    // The node of a JavaScript `var` has the same name and no type.
    node.child_by_field_name("type")?;
    let field = node.parent()?;
    let mut cursor = field.walk();
    let words: Vec<&str> = field
        .children(&mut cursor)
        .filter(|c| c.kind() == "modifier")
        .map(|c| &text[c.start_byte()..c.end_byte()])
        .collect();
    let kind = match field.kind() {
        "event_field_declaration" => "event",
        "field_declaration" if words.contains(&"const") => "const",
        "field_declaration" if words.contains(&"static") && words.contains(&"readonly") => "static",
        _ => return None,
    };
    let mut cursor = node.walk();
    let names = node
        .named_children(&mut cursor)
        .filter(|c| c.kind() == "variable_declarator")
        .filter_map(|c| c.child_by_field_name("name"))
        .map(|name| (name.start_byte(), name.end_byte()))
        .collect();
    Some((kind, names))
}

/// The name in each declarator of a node: `A` and `B` in `A = 1, B = 2`. The `size_t` of `typedef
/// unsigned long size_t;` is a primitive type to the grammar, as every C program has it.
#[cfg(feature = "treesitter")]
fn declarator_names(node: &tree_sitter::Node) -> Vec<(usize, usize)> {
    let mut cursor = node.walk();
    node.children_by_field_name("declarator", &mut cursor)
        .filter_map(|declarator| match declarator.kind() {
            "primitive_type" => Some((declarator.start_byte(), declarator.end_byte())),
            _ => identifier_span(&declarator),
        })
        .collect()
}

/// The variables a C or C++ declaration at the top of a file or in a namespace makes, `names` in
/// `const char *names[] = {..};`. One inside a function is local, and a prototype is a function.
#[cfg(feature = "treesitter")]
fn c_file_variables(node: &tree_sitter::Node, text: &str) -> Vec<(usize, usize)> {
    let mut cursor = node.walk();
    // `API unsigned long CALL` with no semicolon is no variable `CALL`, but the start of a prototype
    // whose macros the grammar cannot read.
    let names: Vec<(usize, usize)> = match node.has_error() {
        true => attributed_variable(node, text).into_iter().collect(),
        false => node
            .children_by_field_name("declarator", &mut cursor)
            .filter_map(|declarator| c_variable(declarator))
            .collect(),
    };
    if names.is_empty() {
        return Vec::new();
    }
    let mut above = node.parent();
    while let Some(at) = above {
        match at.kind() {
            "translation_unit" => return names,
            "namespace_definition"
            | "declaration_list"
            | "linkage_specification"
            | "template_declaration" => {}
            kind if kind.starts_with("preproc_") => {}
            _ => break,
        }
        above = at.parent();
    }
    Vec::new()
}

/// The name of the variable in `static int debug __read_mostly = 1;`, where the grammar takes the
/// attribute for the name and has the name for an error before it.
#[cfg(feature = "treesitter")]
fn attributed_variable(node: &tree_sitter::Node, text: &str) -> Option<(usize, usize)> {
    let declarator = node.child_by_field_name("declarator")?;
    let error = declarator.prev_sibling().filter(|n| n.is_error())?;
    let (start, _) = c_variable(declarator)?;
    match text[start..].starts_with("__") {
        true => c_variable(error.named_child(0)?),
        false => None,
    }
}

/// The data members a C++ class shares, `kMax` in `static constexpr int kMax = 8;`. None for a field
/// of each object and for a method.
#[cfg(feature = "treesitter")]
fn cpp_static_members(node: &tree_sitter::Node, text: &str) -> Vec<(usize, usize)> {
    let mut cursor = node.walk();
    let shared = node.children(&mut cursor).any(|c| {
        c.kind() == "storage_class_specifier" && &text[c.start_byte()..c.end_byte()] == "static"
    });
    if !shared {
        return Vec::new();
    }
    node.children_by_field_name("declarator", &mut cursor)
        .filter_map(c_variable)
        .collect()
}

/// The name of the variable a C declarator declares, or None for a function or a name in
/// parentheses, as `EXPORT(name);` can read as one.
#[cfg(feature = "treesitter")]
fn c_variable(declarator: tree_sitter::Node) -> Option<(usize, usize)> {
    let mut at = declarator;
    loop {
        match at.kind() {
            "init_declarator" => at = at.child_by_field_name("declarator")?,
            "pointer_declarator" | "array_declarator" | "reference_declarator" => {
                at = at
                    .child_by_field_name("declarator")
                    .or_else(|| at.named_child(0))?;
            }
            "function_declarator" if !is_function_pointer_variable(&at) => return None,
            "function_declarator" | "identifier" | "field_identifier" | "qualified_identifier" => {
                return identifier_span(&at);
            }
            _ => return None,
        }
    }
}

/// The names of a Scala `val` or `var` that belongs to a file, an object, a class or a trait: `a` and
/// `b` in `val a, b = 1`. One in a block is local, and `val (x, y) = pair()` takes a value apart.
#[cfg(feature = "treesitter")]
fn scala_values(node: &tree_sitter::Node) -> Vec<(usize, usize)> {
    let member = node.parent().is_some_and(|p| {
        matches!(
            p.kind(),
            "compilation_unit" | "template_body" | "with_template_body" | "enum_body"
        )
    });
    if !member {
        return Vec::new();
    }
    let mut cursor = node.walk();
    let mut names: Vec<tree_sitter::Node> =
        node.children_by_field_name("name", &mut cursor).collect();
    if let Some(pattern) = node.child_by_field_name("pattern") {
        match pattern.kind() {
            "identifiers" => names.extend(pattern.named_children(&mut cursor)),
            _ => names.push(pattern),
        }
    }
    names
        .iter()
        .filter(|name| is_name_leaf(name.kind()))
        .map(|name| (name.start_byte(), name.end_byte()))
        .collect()
}

/// A Java field that is `static final` is a constant, as every field of an interface is.
#[cfg(feature = "treesitter")]
fn is_java_constant(node: &tree_sitter::Node) -> bool {
    let Some(modifiers) = node.child(0).filter(|c| c.kind() == "modifiers") else {
        return false;
    };
    let mut cursor = modifiers.walk();
    let words: Vec<&str> = modifiers.children(&mut cursor).map(|c| c.kind()).collect();
    words.contains(&"static") && words.contains(&"final")
}

/// The names of a Go variable or constant at the top of a file. One inside a function is not
/// declared, as a Rust `let` is not, and neither is `_`, as in `var _ Reader = (*File)(nil)`.
#[cfg(feature = "treesitter")]
fn go_names(node: &tree_sitter::Node, text: &str) -> Vec<(usize, usize)> {
    if inside_body(node, &GO_BODIES) {
        return Vec::new();
    }
    let mut cursor = node.walk();
    node.children_by_field_name("name", &mut cursor)
        .filter(|name| name.is_named())
        .map(|name| (name.start_byte(), name.end_byte()))
        .filter(|&(start, end)| &text[start..end] != "_")
        .collect()
}

/// The name a Ruby `alias size length` gives a method. An alias of a global variable, `$a`, is none.
#[cfg(feature = "treesitter")]
fn ruby_alias(node: &tree_sitter::Node, node_kind: &str) -> Option<(usize, usize)> {
    if node_kind != "alias" {
        return None;
    }
    let name = node.child_by_field_name("name")?;
    match name.kind() {
        "simple_symbol" => Some((name.start_byte() + 1, name.end_byte())),
        "identifier" | "constant" | "setter" | "operator" => {
            Some((name.start_byte(), name.end_byte()))
        }
        _ => None,
    }
}

/// A Ruby method that a class declares by a call, with no receiver: each symbol of
/// `attr_reader :a, :b`, `attr_writer` and `attr_accessor`, and the first argument of
/// `define_method :x` and `alias_method :x, :y`, a symbol or a string. The name is the symbol
/// without its colon or the string without its quotes.
#[cfg(feature = "treesitter")]
fn ruby_dsl_method(
    node: &tree_sitter::Node,
    node_kind: &str,
    text: &str,
) -> Option<(usize, usize)> {
    let name = match node_kind {
        "simple_symbol" => (node.start_byte() + 1, node.end_byte()),
        // A file has many strings, and finding a parent is a walk from the root.
        "string"
            if ["define_method", "alias_method"].iter().any(|method| {
                text[..node.start_byte()]
                    .trim_end_matches([' ', '('])
                    .ends_with(method)
            }) =>
        {
            only_content(node)?
        }
        _ => return None,
    };
    let arguments = node.parent().filter(|p| p.kind() == "argument_list")?;
    let call = arguments.parent().filter(|p| p.kind() == "call")?;
    let method = call.child_by_field_name("method")?;
    if call.child_by_field_name("receiver").is_some() || method.kind() != "identifier" {
        return None;
    }
    match &text[method.start_byte()..method.end_byte()] {
        "attr_reader" | "attr_writer" | "attr_accessor" => {}
        // Only the first argument of these names the method they make.
        "define_method" | "alias_method"
            if arguments
                .named_child(0)
                .is_some_and(|f| f.id() == node.id()) => {}
        _ => return None,
    }
    Some(name)
}

/// The constant that a PHP `define('MAX', 1)` outside a function makes.
#[cfg(feature = "treesitter")]
fn php_define(node: &tree_sitter::Node, node_kind: &str, text: &str) -> Option<(usize, usize)> {
    if node_kind != "function_call_expression" {
        return None;
    }
    let function = node.child_by_field_name("function")?;
    let called = &text[function.start_byte()..function.end_byte()];
    if called.trim_start_matches('\\') != "define" {
        return None;
    }
    let first = node.child_by_field_name("arguments")?.named_child(0)?;
    let name = only_content(&first.named_child(0)?)?;
    (!inside_body(node, &PHP_BODIES)).then_some(name)
}

/// The text of a string literal that holds nothing but text, without its quotes.
#[cfg(feature = "treesitter")]
fn only_content(string: &tree_sitter::Node) -> Option<(usize, usize)> {
    let content = string.named_child(0)?;
    (string.kind().ends_with("string")
        && string.named_child_count() == 1
        && content.kind() == "string_content")
        .then(|| (content.start_byte(), content.end_byte()))
}

/// A Ruby class built by a call and named by the constant it is assigned to, as in
/// `Point = Struct.new(:x) do .. end`, `NotFound = Class.new(StandardError)` and `Pair =
/// Data.define(:a, :b)`.
#[cfg(feature = "treesitter")]
fn ruby_built_class(
    node: &tree_sitter::Node,
    node_kind: &str,
    text: &str,
) -> Option<(&'static str, (usize, usize))> {
    if node_kind != "assignment" {
        return None;
    }
    let name = node.child_by_field_name("left")?;
    let call = node.child_by_field_name("right")?;
    if name.kind() != "constant" || call.kind() != "call" {
        return None;
    }
    let word = |field| {
        let part = call.child_by_field_name(field)?;
        Some(&text[part.start_byte()..part.end_byte()])
    };
    let kind = match (word("receiver")?.trim_start_matches("::"), word("method")?) {
        ("Struct", "new") => "struct",
        ("Class", "new") | ("Data", "define") => "class",
        ("Module", "new") => "mod",
        _ => return None,
    };
    Some((kind, (name.start_byte(), name.end_byte())))
}

/// A C# property, an event with accessors, and an indexer, which is named by `this` and its
/// parameters, `this[int index]`.
#[cfg(feature = "treesitter")]
fn csharp_property(
    node: &tree_sitter::Node,
    node_kind: &str,
) -> Option<(&'static str, (usize, usize))> {
    let named = |kind| {
        let name = node.child_by_field_name("name")?;
        Some((kind, (name.start_byte(), name.end_byte())))
    };
    match node_kind {
        "property_declaration" => named("property"),
        "event_declaration" => named("event"),
        "indexer_declaration" => {
            let parameters = node.child_by_field_name("parameters")?;
            let this = parameters.prev_sibling()?;
            Some(("property", (this.start_byte(), parameters.end_byte())))
        }
        // `record Point(int X)` makes a property of each parameter.
        "parameter" if node.child_by_field_name("name").is_some() => {
            let record = node.parent()?.parent()?.kind() == "record_declaration";
            record.then(|| named("property"))?
        }
        _ => None,
    }
}

/// A C# operator has no name field: its name is the `operator` keyword and the
/// symbol after it, as in `operator +`. A conversion is named by its
/// `implicit` or `explicit` keyword and its type, as in `implicit operator int`.
/// Both spans are contiguous in the source.
#[cfg(feature = "treesitter")]
fn csharp_operator(node: &tree_sitter::Node, node_kind: &str) -> Option<(usize, usize)> {
    let operator = match node_kind {
        "operator_declaration" => true,
        "conversion_operator_declaration" => false,
        _ => return None,
    };
    let mut cursor = node.walk();
    let children: Vec<tree_sitter::Node> = node.children(&mut cursor).collect();
    match operator {
        true => {
            let at = children.iter().position(|c| c.kind() == "operator")?;
            let symbol = children.get(at + 1)?;
            Some((children[at].start_byte(), symbol.end_byte()))
        }
        false => {
            let keyword = children
                .iter()
                .find(|c| matches!(c.kind(), "implicit" | "explicit"))?;
            let target = node.child_by_field_name("type")?;
            Some((keyword.start_byte(), target.end_byte()))
        }
    }
}

/// A Kotlin secondary constructor has no name of its own: it is named by the
/// class it constructs, as a Java constructor is.
#[cfg(feature = "treesitter")]
fn kotlin_secondary_constructor(
    node: &tree_sitter::Node,
    node_kind: &str,
) -> Option<(usize, usize)> {
    if node_kind != "secondary_constructor" {
        return None;
    }
    let class = node.parent()?.parent()?;
    if class.kind() != "class_declaration" {
        return None;
    }
    let name = class.child_by_field_name("name")?;
    Some((name.start_byte(), name.end_byte()))
}

/// A function held by a property of an object literal at the top of a module,
/// as `parse` in `module.exports = { parse: function () {} }`, is named by its
/// key. One inside a function body is not, as a variable there is not.
#[cfg(feature = "treesitter")]
fn module_object_function(node: &tree_sitter::Node, node_kind: &str) -> Option<(usize, usize)> {
    if node_kind != "pair" {
        return None;
    }
    let value = node.child_by_field_name("value")?;
    if !value.kind().contains("function") {
        return None;
    }
    let key = node.child_by_field_name("key")?;
    if !is_name_leaf(key.kind()) {
        return None;
    }
    let mut above = node.parent();
    while let Some(at) = above {
        match at.kind() {
            "program" => return Some((key.start_byte(), key.end_byte())),
            "statement_block"
            | "class_body"
            | "function_declaration"
            | "function_expression"
            | "generator_function_declaration"
            | "generator_function"
            | "arrow_function"
            | "method_definition" => return None,
            _ => above = at.parent(),
        }
    }
    None
}

/// The function bodies a constant or static declared inside of is local to them.
#[cfg(feature = "treesitter")]
const GO_BODIES: [&str; 3] = ["function_declaration", "method_declaration", "func_literal"];

#[cfg(feature = "treesitter")]
const RUST_BODIES: [&str; 1] = ["function_item"];

#[cfg(feature = "treesitter")]
const PYTHON_BODIES: [&str; 1] = ["function_definition"];

#[cfg(feature = "treesitter")]
const PHP_BODIES: [&str; 4] = [
    "function_definition",
    "method_declaration",
    "anonymous_function",
    "arrow_function",
];

/// Whether a node sits inside one of the function bodies `bodies` before the
/// file's top level. A constant or static there is local, and is not declared,
/// as a local variable is not.
#[cfg(feature = "treesitter")]
fn inside_body(node: &tree_sitter::Node, bodies: &[&str]) -> bool {
    let mut above = node.parent();
    while let Some(at) = above {
        if bodies.contains(&at.kind()) {
            return true;
        }
        if matches!(at.kind(), "source_file" | "program") {
            return false;
        }
        above = at.parent();
    }
    false
}

/// Kotlin declares an `interface`, a `fun interface` and an `enum class` as a
/// `class_declaration`, told apart by the keyword: an `interface` token, or
/// an `enum` among the modifiers.
#[cfg(feature = "treesitter")]
fn kotlin_class_kind(node: &tree_sitter::Node, node_kind: &str) -> Option<&'static str> {
    if node_kind != "class_declaration" {
        return None;
    }
    let mut cursor = node.walk();
    let children: Vec<tree_sitter::Node> = node.children(&mut cursor).collect();
    if children.iter().any(|c| c.kind() == "interface") {
        return Some("interface");
    }
    let is_enum = children
        .iter()
        .filter(|c| c.kind() == "modifiers")
        .flat_map(|modifiers| {
            let mut cursor = modifiers.walk();
            modifiers.children(&mut cursor).collect::<Vec<_>>()
        })
        .filter(|m| m.kind() == "class_modifier")
        .any(|m| {
            let mut cursor = m.walk();
            m.children(&mut cursor).any(|c| c.kind() == "enum")
        });
    is_enum.then_some("enum")
}

/// A C# destructor is named with its tilde, as `~Box`: its identifier alone is
/// the class's name, and would read as a second constructor of the class.
#[cfg(feature = "treesitter")]
fn csharp_destructor(node: &tree_sitter::Node, node_kind: &str) -> Option<(usize, usize)> {
    if node_kind != "destructor_declaration" {
        return None;
    }
    let name = node.child_by_field_name("name")?;
    let mut cursor = node.walk();
    let tilde = node.children(&mut cursor).find(|c| c.kind() == "~")?;
    Some((tilde.start_byte(), name.end_byte()))
}

/// A Kotlin property names what it declares in a `variable_declaration` child,
/// and only a property of a file or a class is a declaration. A local `val`
/// inside a function is not, as a Rust `let` is not.
#[cfg(feature = "treesitter")]
fn kotlin_property(node: &tree_sitter::Node, node_kind: &str) -> Option<(usize, usize)> {
    if node_kind != "property_declaration" {
        return None;
    }
    let parent = node.parent()?;
    if !matches!(parent.kind(), "source_file" | "class_body") {
        return None;
    }
    let mut cursor = node.walk();
    let variable = node
        .named_children(&mut cursor)
        .find(|child| child.kind() == "variable_declaration")?;
    let (start, end) = identifier_span(&variable)?;
    Some((kotlin_receiver_before(node, start).unwrap_or(start), end))
}

/// A parameter of a Kotlin or Scala constructor that is also a property of the class: `val name:
/// String`, and every parameter in the first list of a Scala `case class`.
#[cfg(feature = "treesitter")]
fn constructor_property(node: &tree_sitter::Node, node_kind: &str) -> Option<(usize, usize)> {
    if node_kind != "class_parameter" {
        return None;
    }
    let mut cursor = node.walk();
    let children: Vec<tree_sitter::Node> = node.children(&mut cursor).collect();
    let Some(word) = children
        .iter()
        .position(|c| matches!(c.kind(), "val" | "var"))
    else {
        let list = node.parent()?;
        let class = list.parent()?;
        let name = node.child_by_field_name("name")?;
        let case = class.child(0)?.kind() == "case"
            && class.child_by_field_name("class_parameters")? == list;
        return case.then(|| (name.start_byte(), name.end_byte()));
    };
    let name = children[word..].iter().find(|c| c.is_named())?;
    Some((name.start_byte(), name.end_byte()))
}

/// A member of a TypeScript enum with no value, `Red` in `enum Color { Red, Green = 2 }`, is only a
/// name in the enum's body. Any property a file reads is a node of that kind, and finding a parent
/// is a walk from the root, so only a name that a comma, a brace or a comment follows asks for it.
#[cfg(feature = "treesitter")]
fn typescript_enum_member(
    node: &tree_sitter::Node,
    node_kind: &str,
    text: &str,
) -> Option<(usize, usize)> {
    let (start, end) = (node.start_byte(), node.end_byte());
    if node_kind != "property_identifier"
        || !text[end..].trim_start().starts_with([',', '}', '/'])
        || text[..start].ends_with('.')
    {
        return None;
    }
    (node.parent()?.kind() == "enum_body").then_some((start, end))
}

/// A Kotlin enum entry names itself in an `identifier` child, with no
/// `name` field, so the generic lookup finds no name for it.
#[cfg(feature = "treesitter")]
fn kotlin_enum_entry(node: &tree_sitter::Node, node_kind: &str) -> Option<(usize, usize)> {
    if node_kind != "enum_entry" {
        return None;
    }
    let mut cursor = node.walk();
    let name = node
        .named_children(&mut cursor)
        .find(|child| child.kind() == "identifier")?;
    Some((name.start_byte(), name.end_byte()))
}

/// A Kotlin extension function is named with its receiver type, as in
/// `fun String.shout()`, so the name runs from the receiver to the function's
/// own name. The receiver is the type that comes before the name; a return type
/// comes after it.
#[cfg(feature = "treesitter")]
fn kotlin_receiver(node: &tree_sitter::Node) -> Option<usize> {
    if node.kind() != "function_declaration" {
        return None;
    }
    kotlin_receiver_before(node, node.child_by_field_name("name")?.start_byte())
}

/// Where the receiver type of a Kotlin function or property whose name starts at `name` does, if it
/// has one: `String` in `val String.initial: Char`.
#[cfg(feature = "treesitter")]
fn kotlin_receiver_before(node: &tree_sitter::Node, name: usize) -> Option<usize> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .take_while(|child| child.start_byte() < name)
        .find(|child| matches!(child.kind(), "user_type" | "nullable_type"))
        .map(|receiver| receiver.start_byte())
}

#[cfg(feature = "treesitter")]
pub fn named(kind: &str, name: &str, enclosing: Option<&Symbol>) -> Symbol {
    let name = match anonymous_given_name(name) {
        Some(given) => std::borrow::Cow::Owned(given),
        None => without_template_arguments(name),
    };
    // `TEST(Suite, First)` makes the test `First` of `Suite`.
    let name = match name.split_once(',') {
        Some((suite, test)) if is_plain_name(suite.trim()) && is_plain_name(test.trim()) => {
            format!("{}::{}", suite.trim(), test.trim()).into()
        }
        _ => name,
    };
    // Scala's auxiliary constructor is declared as `def this(...)`; it is the
    // constructor of the class it sits in, named as Java's and Kotlin's are.
    let name = match (name.as_ref(), enclosing) {
        ("this", Some(outer)) => outer
            .name
            .rsplit("::")
            .next()
            .unwrap_or_default()
            .to_string(),
        _ => name.into_owned(),
    };
    // A variable or a constant holds what is written in its value or its type without lending it
    // its name.
    let outer = enclosing.and_then(|outer| match outer.kind.as_str() {
        "var" | "const" => outer.name.rsplit_once("::").map(|(around, _)| around),
        _ => Some(outer.name.as_str()),
    });
    Symbol {
        kind: kind.to_string(),
        name: match outer {
            Some(outer) => format!("{outer}::{name}"),
            None => name,
        },
    }
}

/// The name the Scala 3 compiler gives a given with none, from its source up to the end of its
/// type: `given Show[Int]` is `given_Show_Int`. The type parameters of the given, in
/// `given [T](using Ord[T]): Show[List[T]]`, are left out, as the compiler leaves them out.
#[cfg(feature = "treesitter")]
fn anonymous_given_name(source: &str) -> Option<String> {
    let rest = source.strip_prefix("given")?;
    if !rest.starts_with(|c: char| c.is_whitespace() || c == '[' || c == '(') {
        return None;
    }
    let mut rest = rest.trim_start();
    let mut params: Vec<&str> = Vec::new();
    // Skips the type parameters and the using clauses before the type.
    while rest.starts_with(['[', '(']) {
        let (open, close) = match rest.starts_with('[') {
            true => ('[', ']'),
            false => ('(', ')'),
        };
        let mut depth = 0usize;
        let mut end = None;
        for (at, c) in rest.char_indices() {
            if c == open {
                depth += 1;
            } else if c == close {
                depth -= 1;
                if depth == 0 {
                    end = Some(at);
                    break;
                }
            }
        }
        let end = end?;
        if open == '[' {
            params.extend(
                rest[1..end]
                    .split(',')
                    .filter_map(|p| p.split(['<', '>', ':']).next())
                    .map(str::trim),
            );
        }
        rest = rest[end + 1..].trim_start();
    }
    let ty = rest.strip_prefix(':').unwrap_or(rest);
    let mut name = String::from("given");
    for word in ty.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
        if !word.is_empty() && !params.contains(&word) {
            name.push('_');
            name.push_str(word);
        }
    }
    (name != "given").then_some(name)
}

/// A C++ qualifier with template arguments, as in `Box<T>::put` where a member
/// is defined outside its class, names the class as its declaration does:
/// `Box`. So does the last part of a specialization, `Box::put<int>`, and an operator keeps its
/// name, `operator<`.
#[cfg(feature = "treesitter")]
fn without_template_arguments(name: &str) -> std::borrow::Cow<'_, str> {
    if !name.contains('<') {
        return std::borrow::Cow::Borrowed(name);
    }
    let bytes = name.as_bytes();
    let mut depth = 0usize;
    let mut last_scope = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'<' => depth += 1,
            b'>' => depth = depth.saturating_sub(1),
            b':' if depth == 0 && bytes.get(i + 1) == Some(&b':') => {
                last_scope = Some(i);
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    let Some(end) = last_scope else {
        return std::borrow::Cow::Borrowed(name);
    };
    let last = match name[end..].split_once('<') {
        Some((member, _)) if name.ends_with('>') && !member.contains("operator") => member,
        _ => &name[end..],
    };
    let mut prefix = String::with_capacity(end);
    let mut depth = 0usize;
    for c in name[..end].chars() {
        match c {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => prefix.push(c),
            _ => {}
        }
    }
    prefix.push_str(last);
    std::borrow::Cow::Owned(prefix)
}

/// `struct point *p` in C and C++ names a type in a variable or a parameter,
/// where its specifier has no body, and defines nothing.
#[cfg(feature = "treesitter")]
fn is_reference(node: &tree_sitter::Node, node_kind: &str) -> bool {
    node_kind.ends_with("_specifier") && node.child_by_field_name("body").is_none()
}

/// A C or C++ prototype is a declaration of a function that has no body, and
/// its declarator is the only place its name sits. A declarator inside a
/// definition or a parameter names the same function, or nothing, and is left
/// out by [`is_use`].
#[cfg(feature = "treesitter")]
fn is_prototype(node: &tree_sitter::Node, node_kind: &str) -> bool {
    if node_kind != "function_declarator" {
        return false;
    }
    // `char *dup(const char *s);` wraps the function's declarator in the
    // pointer of its return type, `K& self();` in a reference, and `= default` in an initializer.
    let mut parent = node.parent();
    while let Some(wrapper) = parent.filter(|p| {
        matches!(
            p.kind(),
            "pointer_declarator" | "reference_declarator" | "init_declarator"
        )
    }) {
        parent = wrapper.parent();
    }
    parent.is_some_and(|p| matches!(p.kind(), "declaration" | "field_declaration"))
        && !is_function_pointer_variable(node)
        && !is_local_variable(node)
}

/// A method signature in the type of a value, as in `Promise<{ stop(): void }>` or `x: { run(): void }`,
/// describes a shape and declares nothing; one in an interface or a type alias is a declaration.
#[cfg(feature = "treesitter")]
fn in_type_annotation(node: &tree_sitter::Node) -> bool {
    let mut above = node.parent();
    while let Some(at) = above {
        match at.kind() {
            "type_annotation" => return true,
            "interface_declaration" | "type_alias_declaration" | "class_body" => return false,
            _ => above = at.parent(),
        }
    }
    false
}

/// `std::ifstream file(path);` in a function body reads as a prototype, and a block-scope
/// prototype is so much rarer than a variable built with arguments that it is not one. A
/// prototype in the body of a class defined inside a function still is.
#[cfg(feature = "treesitter")]
fn is_local_variable(node: &tree_sitter::Node) -> bool {
    let mut above = node.parent();
    while let Some(at) = above {
        match at.kind() {
            // `struct EXPORT_MACRO Name {` and `struct EXPORT_MACRO Name : public Base {` read as a
            // function whose declarator is no function declarator, and its body is a class body.
            "compound_statement" => {
                return !at.parent().is_some_and(|f| {
                    f.kind() == "function_definition"
                        && f.child_by_field_name("declarator")
                            .is_none_or(|d| !is_function_declarator_chain(&d))
                });
            }
            "field_declaration_list" => return false,
            _ => above = at.parent(),
        }
    }
    false
}

/// Whether a declarator is a function declarator, perhaps inside the pointer or reference of its return type.
#[cfg(feature = "treesitter")]
fn is_function_declarator_chain(node: &tree_sitter::Node) -> bool {
    let mut at = *node;
    loop {
        match at.kind() {
            "function_declarator" | "operator_cast" => return true,
            "qualified_identifier" => {
                return at
                    .child_by_field_name("name")
                    .is_some_and(|n| n.kind() == "operator_cast");
            }
            "pointer_declarator"
            | "reference_declarator"
            | "parenthesized_declarator"
            | "attributed_declarator" => {
                let mut cursor = at.walk();
                let next = at
                    .named_children(&mut cursor)
                    .find(|c| c.kind().ends_with("_declarator"));
                match next {
                    Some(n) => at = n,
                    None => return false,
                }
            }
            _ => return false,
        }
    }
}

/// `void (*on_full)(int)` declares a pointer to a function: a parenthesised
/// pointer to a bare name. `int (*make(int x))(int)` declares a function that
/// returns a pointer, and its pointer wraps the function's own declarator.
#[cfg(feature = "treesitter")]
fn is_function_pointer_variable(node: &tree_sitter::Node) -> bool {
    node.child_by_field_name("declarator")
        .filter(|d| d.kind() == "parenthesized_declarator")
        .and_then(|d| d.named_child(0))
        .filter(|p| p.kind() == "pointer_declarator")
        .and_then(|p| p.child_by_field_name("declarator"))
        .is_some_and(|inner| inner.kind() != "function_declarator")
}

/// Longer needles come first so `module` is not read as `mod`. A kind match
/// alone proves nothing — Java's `modifiers` node matches `mod` — which is why
/// a declaration also has to yield a name.
#[cfg(feature = "treesitter")]
fn declared_kind(node_kind: &str) -> Option<&'static str> {
    if is_use(node_kind) {
        return None;
    }
    // A grammar has a few hundred node kinds and a file has thousands of nodes,
    // so each kind is matched against the needles once per thread.
    KIND_CACHE.with(|cache| {
        if let Some(&found) = cache.borrow().get(node_kind) {
            return found;
        }
        let found = KINDS
            .iter()
            .find(|(needle, _)| kind_contains(node_kind, needle))
            .map(|&(_, kind)| kind);
        cache.borrow_mut().insert(node_kind.to_string(), found);
        found
    })
}

#[cfg(feature = "treesitter")]
thread_local! {
    static KIND_CACHE: std::cell::RefCell<std::collections::HashMap<String, Option<&'static str>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

#[cfg(feature = "treesitter")]
const KINDS: &[(&str, &str)] = &[
    ("concept_definition", "concept"),
    ("annotation_type_element", "fn"),
    ("preproc_function_def", "macro"),
    ("preproc_def", "macro"),
    ("object_definition", "object"),
    ("package_object", "object"),
    ("object_declaration", "object"),
    ("interface", "interface"),
    ("namespace", "mod"),
    ("constructor", "fn"),
    ("destructor", "fn"),
    ("function", "fn"),
    ("method", "fn"),
    ("module", "mod"),
    ("struct", "struct"),
    ("record", "record"),
    ("class", "class"),
    ("macro", "macro"),
    ("union", "union"),
    ("enum_constant", "enum"),
    ("const", "const"),
    ("static", "static"),
    ("trait", "trait"),
    ("enum", "enum"),
    ("impl", "impl"),
    ("type", "type"),
    ("alias_declaration", "type"),
    ("delegate_declaration", "type"),
    ("mod", "mod"),
    ("def", "fn"),
];

/// `str::contains` for a needle of a few bytes. Every std call first builds its
/// search tables, and this runs for each node of a file, so the scan is cheaper.
#[cfg(feature = "treesitter")]
fn kind_contains(node_kind: &str, needle: &str) -> bool {
    let (kind, needle) = (node_kind.as_bytes(), needle.as_bytes());
    kind.windows(needle.len())
        .any(|window| window.iter().zip(needle).all(|(a, b)| a == b))
}

/// Types, expressions, patterns and parameters name something without declaring
/// it, yet their kinds carry the same needles: Rust's `Some(x)` is a
/// `tuple_struct_pattern`, Go's `testing.B` a `qualified_type` and Python's
/// `timeout=0.5` a `default_parameter`. A C declarator (`function_declarator`)
/// repeats the name of the function or the variable its declaration starts,
/// and a C++ `static_cast<U>(x)` is a call, so both are left out as well. The
/// body of a TypeScript enum holds its members under the field `name`, so it
/// would be declared under the name of its first one. A C
/// or C++ `type_descriptor`, the type in a cast or a `sizeof`, is a use of its
/// type. A C or C++ `#ifdef` or `#ifndef` carries the needle `def` and the name
/// of its macro, so an include guard would declare a function that holds the
/// whole header. In Rust a bound written `for<'a> FnOnce(&'a str)` is a
/// `higher_ranked_trait_bound` and `Vec::<u8>::new()` holds a
/// `generic_type_with_turbofish`: both name a trait or a type they do not
/// declare. A Go `case Foo:` in a type switch is a `type_case`, the types in a
/// Scala function type `(Int, String) => Unit` are `parameter_types`, and a
/// TypeScript `new (x: number): Foo` is a `construct_signature`: each holds a
/// type it only names.
#[cfg(feature = "treesitter")]
fn is_use(node_kind: &str) -> bool {
    const USES: &[&str] = &[
        "_type",
        "_expression",
        "_pattern",
        "_parameter",
        "_identifier",
        "_clause",
        "_predicate",
        "_binding",
        "_invocation",
        "_declarator",
        "_parameter_declaration",
        "_parameters",
        "template_function",
        "template_method",
        "enum_body",
        "type_descriptor",
        "preproc_ifdef",
        "preproc_elifdef",
        "higher_ranked_trait_bound",
        "generic_type_with_turbofish",
        "type_case",
        "parameter_types",
        "construct_signature",
    ];
    // `type Out;` in a Rust trait declares a name, unlike the types that end the same way.
    node_kind != "associated_type" && USES.iter().any(|suffix| node_kind.ends_with(suffix))
}

/// JavaScript and TypeScript mostly declare a function by binding one to a
/// name, `const load = async () => {}` or a class field `handle = () => {}`.
/// Such a variable or field is named like the function it holds. One holding
/// anything else is declared only where [`bound_constant`] says so, even where
/// its node kind, such as TypeScript's `public_field_definition`, contains a
/// needle like `def`.
#[cfg(feature = "treesitter")]
fn is_binding(node_kind: &str) -> bool {
    matches!(
        node_kind,
        "variable_declarator" | "assignment_expression" | "assignment" | "operator_assignment"
    ) || node_kind.ends_with("field_definition")
}

/// The type a Go method is declared on: `Set` for `func (s *Set[T]) Add`. Its
/// methods are named as a class's are, `Set::Add`.
#[cfg(feature = "treesitter")]
pub fn receiver_type(node: &tree_sitter::Node, text: &str) -> Option<String> {
    if node.kind() != "method_declaration" {
        return None;
    }
    let receiver = node.child_by_field_name("receiver")?;
    let mut cursor = receiver.walk();
    let parameter = receiver.named_children(&mut cursor).next()?;
    let (start, end) = identifier_span(&parameter.child_by_field_name("type")?)?;
    Some(text[start..end].to_string())
}

/// The name a Go method gives its receiver: `s` in `func (s *Store) load()`.
/// None for a receiver with no name, `func (*Store) load()`, and for a `_`.
#[cfg(feature = "treesitter")]
pub fn receiver_name(node: &tree_sitter::Node, text: &str) -> Option<String> {
    if node.kind() != "method_declaration" {
        return None;
    }
    let receiver = node.child_by_field_name("receiver")?;
    let mut cursor = receiver.walk();
    let parameter = receiver.named_children(&mut cursor).next()?;
    let name = parameter.child_by_field_name("name")?;
    let name = &text[name.start_byte()..name.end_byte()];
    (name != "_").then(|| name.to_string())
}

/// Whether a class expression is declared by what it is bound to, `const A = class B {}`, so its own
/// name declares nothing more.
#[cfg(feature = "treesitter")]
fn is_bound_class(node: &tree_sitter::Node, text: &str) -> bool {
    node.child_by_field_name("name").is_some()
        && node
            .parent()
            .is_some_and(|p| is_binding(p.kind()) && bound_function_name(&p, text).is_some())
}

/// The function or class a value is, or the function a wrapper is given first, as in
/// `memo(forwardRef((props, ref) => ..))` and `debounce(() => .., 100)`: the name bound to the
/// call is the one the function is called by. Other calls give a result, as `list.map((x) => ..)`
/// does, so the wrappers are listed: those of React and MobX, of lodash, and of Express handlers.
#[cfg(feature = "treesitter")]
pub fn held_function<'t>(
    value: tree_sitter::Node<'t>,
    text: &str,
) -> Option<tree_sitter::Node<'t>> {
    const WRAPPERS: [&str; 12] = [
        "memo",
        "forwardRef",
        "useCallback",
        "useEffectEvent",
        "observer",
        "cache",
        "debounce",
        "throttle",
        "once",
        "memoize",
        "curry",
        "asyncHandler",
    ];
    let mut value = value;
    while value.kind() == "call_expression" {
        let callee = value.child_by_field_name("function")?;
        let name = callee.child_by_field_name("property").unwrap_or(callee);
        if !WRAPPERS.contains(&&text[name.start_byte()..name.end_byte()]) {
            return None;
        }
        let arguments = value.child_by_field_name("arguments")?;
        let mut cursor = arguments.walk();
        value = arguments
            .named_children(&mut cursor)
            .find(|a| a.kind() != "comment")?;
    }
    (value.kind().contains("function") || matches!(value.kind(), "lambda" | "class"))
        .then_some(value)
}

/// Whether a name is written as a constant is by convention, `MAX_SIZE`: in upper case, with more
/// than the one letter of a type variable.
#[cfg(feature = "treesitter")]
fn is_constant_name(name: &str) -> bool {
    name.bytes().filter(u8::is_ascii_uppercase).count() > 1
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// The variable that a JavaScript or TypeScript declarator binds, when the module exports it or it
/// is a constant at the top of the file.
#[cfg(feature = "treesitter")]
fn module_variable(node: &tree_sitter::Node, text: &str) -> Option<(&'static str, (usize, usize))> {
    let name = node
        .child_by_field_name("name")
        .filter(|name| name.kind() == "identifier")?;
    let (start, end) = (name.start_byte(), name.end_byte());
    let constant = is_constant_name(&text[start..end]);
    // A file has many local variables, and finding a parent is a walk from the root, so only a name
    // that can be listed asks for it: `export const a = 1, b = 2`.
    let before = text[..start].trim_end();
    let exported = ["const", "let", "var"]
        .iter()
        .find_map(|word| before.strip_suffix(word))
        .map_or(before.ends_with(','), |rest| {
            let rest = rest.trim_end();
            rest.ends_with("export") || rest.ends_with("declare")
        });
    if !constant && !exported {
        return None;
    }
    // A field of Java and C# holds such a declarator too, and has a type.
    let declaration = node.parent().filter(|p| {
        matches!(p.kind(), "lexical_declaration" | "variable_declaration")
            && p.child_by_field_name("type").is_none()
    })?;
    let mut holder = declaration.parent()?;
    if holder.kind() == "ambient_declaration" {
        holder = holder.parent()?;
    }
    let listed = match holder.kind() {
        "export_statement" => true,
        "program" => constant,
        _ => false,
    };
    let kind = match declaration.child(0)?.kind() {
        "const" => "const",
        _ => "var",
    };
    listed.then_some((kind, (start, end)))
}

/// A field of a JavaScript or TypeScript class that every object shares and none changes: `static
/// readonly limit = 1`, and `static LIMIT = 1` by its name.
#[cfg(feature = "treesitter")]
fn class_constant(node: &tree_sitter::Node, text: &str) -> Option<(&'static str, (usize, usize))> {
    let mut cursor = node.walk();
    let words: Vec<&str> = node.children(&mut cursor).map(|c| c.kind()).collect();
    let name = node
        .child_by_field_name("name")
        .or_else(|| node.child_by_field_name("property"))
        .filter(|name| name.kind() == "property_identifier")?;
    let (start, end) = (name.start_byte(), name.end_byte());
    let constant = words.contains(&"static")
        && (words.contains(&"readonly") || is_constant_name(&text[start..end]));
    constant.then_some(("const", (start, end)))
}

/// The constant a binding that holds no function makes: Ruby's `MAX = 5` and `Queue::STEP ||= 2`,
/// Python's `MAX = 5` outside a function, and what [`module_variable`] and [`class_constant`] name.
#[cfg(feature = "treesitter")]
fn bound_constant(
    node: &tree_sitter::Node,
    node_kind: &str,
    text: &str,
) -> Option<(&'static str, (usize, usize))> {
    match node_kind {
        "assignment" | "operator_assignment" => {}
        "variable_declarator" => return module_variable(node, text),
        "assignment_expression" => return None,
        _ => return class_constant(node, text),
    }
    let left = node.child_by_field_name("left")?;
    let (start, end) = (left.start_byte(), left.end_byte());
    if left.kind() == "identifier" && is_constant_name(&text[start..end]) {
        let python = node_kind == "assignment" && !inside_body(node, &PYTHON_BODIES);
        return python.then_some(("const", (start, end)));
    }
    let name = match left.kind() {
        "scope_resolution" => left.child_by_field_name("name")?,
        _ => left,
    };
    (name.kind() == "constant").then(|| identifier_span(&left).map(|span| ("const", span)))?
}

/// Whether a JavaScript or TypeScript block is, or is inside, the body of a function.
#[cfg(feature = "treesitter")]
fn in_function(block: tree_sitter::Node) -> bool {
    std::iter::successors(Some(block), tree_sitter::Node::parent).any(|at| {
        matches!(
            at.kind(),
            "function_declaration"
                | "function_expression"
                | "generator_function_declaration"
                | "generator_function"
                | "arrow_function"
                | "method_definition"
                | "class_static_block"
        )
    })
}

/// The name has to be a plain identifier: a destructuring pattern, a string or
/// a computed key does not name one function. A variable inside a function
/// body holds a closure, which belongs to the function around it as a Rust
/// closure or a Python lambda does.
#[cfg(feature = "treesitter")]
fn bound_function_name(node: &tree_sitter::Node, text: &str) -> Option<(usize, usize)> {
    let value = node
        .child_by_field_name("value")
        .or_else(|| node.child_by_field_name("right"))?;
    let held = held_function(value, text)?;
    let statement = node.parent()?;
    // A Python class body is a `block` too, and a lambda bound there is a method.
    // A JavaScript block with no function around it, a namespace or a top-level `if`, is not one.
    if statement.parent().is_some_and(|block| match block.kind() {
        "statement_block" => in_function(block),
        "block" => !block
            .parent()
            .is_some_and(|owner| owner.kind() == "class_definition"),
        _ => false,
    }) {
        return None;
    }
    // `module.exports = class Store {}` is the class `Store`, not one named `exports`.
    if let Some(target) = node.child_by_field_name("left")
        && matches!(
            &text[target.start_byte()..target.end_byte()],
            "module.exports" | "exports.default"
        )
        && let Some(name) = held.child_by_field_name("name")
    {
        return Some((name.start_byte(), name.end_byte()));
    }
    // `module.exports.parse = ...` is named by its last property, `parse`.
    let names: Vec<tree_sitter::Node> = match node.child_by_field_name("left") {
        Some(target) => ["property", "attribute"]
            .into_iter()
            .filter_map(|field| target.child_by_field_name(field))
            .chain(std::iter::once(target))
            .collect(),
        None => ["name", "property"]
            .into_iter()
            .filter_map(|field| node.child_by_field_name(field))
            .collect(),
    };
    names.into_iter().find_map(|name| {
        if let Some(span) = literal_name(&name) {
            return Some(span);
        }
        is_name_leaf(name.kind()).then(|| {
            // The `#` of a private field is not part of its name, as it is not of a method's.
            let hash = usize::from(name.kind() == "private_property_identifier");
            (name.start_byte() + hash, name.end_byte())
        })
    })
}

/// A JavaScript or TypeScript member named by a string or a number, `'quoted'() {}` or
/// `42() {}`, is named by the text of the literal without its quotes.
#[cfg(feature = "treesitter")]
fn literal_name(node: &tree_sitter::Node) -> Option<(usize, usize)> {
    match node.kind() {
        "number" => Some((node.start_byte(), node.end_byte())),
        "string" if node.end_byte() - node.start_byte() > 2 => {
            Some((node.start_byte() + 1, node.end_byte() - 1))
        }
        _ => None,
    }
}

#[cfg(feature = "treesitter")]
fn declared_name(node: &tree_sitter::Node) -> Option<(usize, usize)> {
    // `declare module "express"` names a module that is augmented, not a part of the names inside.
    if node.kind() != "module"
        && let Some(span) = node
            .child_by_field_name("name")
            .and_then(|name| literal_name(&name))
    {
        return Some(span);
    }
    // A C or C++ function's `type` is its return type, so its declarator comes
    // first, and a typedef's `type` is what it aliases.
    let named = ["name", "declarator", "type"]
        .into_iter()
        .filter_map(|field| node.child_by_field_name(field))
        .find_map(|child| identifier_span(&child));
    // A PHP constant, `const A = 1, B = 2;`, names each of its elements by its first child.
    named.or_else(|| match node.kind() {
        "const_element" => node.named_child(0).and_then(|n| identifier_span(&n)),
        // `impl Tr for u8` and `impl Tr for fn(u8) -> u8` have no identifier in the type, so the
        // whole type names the impl.
        "impl_item" => {
            let ty = node.child_by_field_name("type")?;
            Some((ty.start_byte(), ty.end_byte()))
        }
        // Python's `type Vec[T] = list[T]` is named by its left side. The grammar reads the
        // assignment `type(self).cache = {}` as one too.
        "type_alias_statement" => node
            .child_by_field_name("left")
            .filter(|left| left.start_byte() > node.start_byte() + "type".len())
            .and_then(|left| identifier_span(&left)),
        // An anonymous Scala given has no name: `given Show[Int] with` is named from its type
        // by `named`, so its name is the source from `given` to the end of the type.
        "given_definition" => Some((
            node.start_byte(),
            node.child_by_field_name("return_type")?.end_byte(),
        )),
        _ => None,
    })
}

/// C-like grammars wrap the identifier in nested declarators, so the field node
/// is a starting point rather than the answer. A dotted or scoped name is the
/// answer whole, as its first part alone would name another declaration.
#[cfg(feature = "treesitter")]
fn identifier_span(node: &tree_sitter::Node) -> Option<(usize, usize)> {
    // An explicit stack in source order, not recursion: a declarator can be
    // wrapped in thousands of parentheses, deeper than the thread's stack.
    let mut pending = vec![*node];
    while let Some(node) = pending.pop() {
        // `[Symbol.iterator]` is an expression, not a name: its first identifier
        // would declare a method that the class does not have.
        if node.kind() == "computed_property_name" {
            continue;
        }
        // The `'a` of `impl Tr for &'a Sq` is a lifetime, not the type the impl is for, and
        // `&'static str` is for `str`, which has no identifier in it.
        if node.kind() == "lifetime" {
            continue;
        }
        if node.kind() == "reference_type"
            && let Some(inner) = node.child_by_field_name("type")
            && inner.kind() == "primitive_type"
        {
            return Some((inner.start_byte(), inner.end_byte()));
        }
        // `impl Tr for [T; 3]` and `impl Tr for (A, B)` are named by the whole type, as its first
        // identifier would name `T` or `A`.
        if matches!(node.kind(), "array_type" | "tuple_type") {
            return Some((node.start_byte(), node.end_byte()));
        }
        // `operator bool` and `S::operator std::string` have no name leaf: the keyword and
        // the type it converts to are the name.
        if let Some(end) = conversion_operator_end(&node) {
            return Some((node.start_byte(), end));
        }
        // Ruby's `def size=(n)` is named `size=`, with its equals sign.
        if node.kind() == "setter" {
            return Some((node.start_byte(), node.end_byte()));
        }
        // Ruby's `class ::Top` is the scope resolution of nothing and `Top`, and names `Top`, as
        // `class ::A::B` names `A::B`.
        if node.kind() == "scope_resolution" {
            let mut first = node;
            while let Some(scope) = first.child_by_field_name("scope") {
                first = scope;
            }
            if first.kind() == "scope_resolution"
                && let Some(name) = first.child_by_field_name("name")
            {
                return Some((name.start_byte(), node.end_byte()));
            }
        }
        if is_name_leaf(node.kind()) || is_qualified_name(node.kind()) {
            // The `#` of a JavaScript private name is not part of the name.
            let hash = usize::from(node.kind() == "private_property_identifier");
            return Some((node.start_byte() + hash, node.end_byte()));
        }
        let mut cursor = node.walk();
        let children: Vec<tree_sitter::Node> = node.named_children(&mut cursor).collect();
        pending.extend(children.into_iter().rev());
    }
    None
}

/// Where the name of a C++ conversion operator ends: the end of the type it converts to. The
/// operator may be written with a scope, as in `S::operator bool`.
#[cfg(feature = "treesitter")]
fn conversion_operator_end(node: &tree_sitter::Node) -> Option<usize> {
    let mut at = *node;
    while at.kind() == "qualified_identifier" {
        at = at.child_by_field_name("name")?;
    }
    match at.kind() {
        "operator_cast" => {
            // `operator const char*` and `operator std::vector<int>&` keep the `*` and `&` that
            // the grammar nests around the function declarator.
            let mut end = at.child_by_field_name("type")?.end_byte();
            let mut declarator = at.child_by_field_name("declarator");
            while let Some(d) = declarator
                && matches!(
                    d.kind(),
                    "abstract_pointer_declarator" | "abstract_reference_declarator"
                )
            {
                let inner = d.child_by_field_name("declarator");
                let mut cursor = d.walk();
                for child in d.children(&mut cursor) {
                    if inner.is_some_and(|i| i.id() == child.id())
                        || child.kind() == "abstract_function_declarator"
                    {
                        break;
                    }
                    end = child.end_byte();
                }
                declarator = inner.or_else(|| d.named_child(0));
                if declarator.is_some_and(|i| i.id() == d.id()) {
                    break;
                }
            }
            Some(end)
        }
        _ => None,
    }
}

/// Most grammars call the leaf holding a declared name some flavour of
/// `identifier`; bash calls it `word`, PHP calls it `name`, Ruby names a
/// module or a class by its `constant`, a Ruby operator method such as `==` is named by its
/// `operator` and C++ writes a destructor `~Res`.
#[cfg(feature = "treesitter")]
fn is_name_leaf(kind: &str) -> bool {
    kind.ends_with("identifier")
        || matches!(
            kind,
            "word" | "name" | "constant" | "operator" | "operator_name" | "destructor_name"
        )
}

/// What C# and PHP call `Foo.Bar` and `App\Http`, C++ `net::http` and Ruby `A::B`, in a
/// namespace.
#[cfg(feature = "treesitter")]
fn is_qualified_name(kind: &str) -> bool {
    matches!(
        kind,
        "qualified_name" | "namespace_name" | "nested_namespace_specifier" | "scope_resolution"
    )
}

#[cfg(all(test, feature = "treesitter"))]
mod tests {
    use super::{KINDS, declared_kind, kind_contains};

    /// A kind answered from the cache gives the answer a fresh scan gives.
    #[test]
    fn a_cached_kind_answers_as_a_fresh_scan_does() {
        let kinds = [
            "function_item",
            "modifiers",
            "impl_item",
            "identifier",
            "module",
            "class_declaration",
            "identifier",
        ];
        for kind in kinds.iter().chain(kinds.iter()) {
            let fresh = KINDS
                .iter()
                .find(|(needle, _)| kind_contains(kind, needle))
                .map(|&(_, k)| k);
            let expected = if super::is_use(kind) { None } else { fresh };
            assert_eq!(declared_kind(kind), expected, "{kind}");
        }
    }

    #[test]
    fn kind_contains_agrees_with_str_contains() {
        let extra = [
            "",
            "fn",
            "function_item",
            "modifiers",
            "impl_item",
            "type_identifier",
        ];
        for (needle, _) in KINDS {
            let wrapped = format!("x_{needle}_y");
            let mut kinds = vec![needle.to_string(), wrapped];
            kinds.extend(extra.iter().map(|k| k.to_string()));
            for kind in &kinds {
                assert_eq!(
                    kind_contains(kind, needle),
                    kind.contains(needle),
                    "{kind} {needle}"
                );
            }
        }
    }
}
