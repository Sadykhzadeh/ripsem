use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use tree_sitter::{Node, Parser};

use crate::chunk::{Chunk, chunk_file, is_blank};
use crate::lang::LangSpec;
use crate::symbol::{self, Declaration, Symbol};

pub fn chunk(text: &str, spec: &LangSpec, max_lines: usize, overlap: usize) -> Option<Vec<Chunk>> {
    chunk_parts(text, spec, max_lines, overlap, true)
}

/// A grammar that cannot read one construct can make the whole file an error node, so none of its
/// declarations are found. The file is then cut at its top-level declarations and each part is read
/// on its own, which keeps the damage to the part with the construct.
fn chunk_parts(
    text: &str,
    spec: &LangSpec,
    max_lines: usize,
    overlap: usize,
    may_split: bool,
) -> Option<Vec<Chunk>> {
    let tree = parse(text, spec)?;
    if may_split && has_error_child(tree.root_node()) {
        let mut starts = top_level_starts(text);
        // A line inside a raw string or a block comment starts nothing, whatever it says.
        let inside = rows_inside_literals(tree.root_node());
        starts.retain(|&at| !inside.contains(&at));
        if starts.len() >= 2 {
            let lines: Vec<&str> = text.split_inclusive('\n').collect();
            let mut out = Vec::new();
            for (at, &from) in starts.iter().enumerate() {
                let to = starts.get(at + 1).copied().unwrap_or(lines.len());
                let part: String = lines[from..to].concat();
                if is_blank(&part) {
                    continue;
                }
                let found = chunk_parts(&part, spec, max_lines, overlap, false)
                    .unwrap_or_else(|| chunk_file(&part, max_lines, overlap));
                for mut c in found {
                    c.start_line += from;
                    c.end_line += from;
                    for d in &mut c.declarations {
                        d.start_line += from;
                        d.end_line += from;
                    }
                    out.push(c);
                }
            }
            return Some(out);
        }
    }
    let mut emitter = Emitter {
        text,
        max_lines: max_lines.max(1),
        root: tree.root_node().id(),
        overlap,
        out: Vec::new(),
        last: None,
        prefix: None,
        raw: RefCell::new(HashMap::default()),
        holds: RefCell::new(HashMap::default()),
        deep: too_deep(tree.root_node()),
    };
    emitter.walk(tree.root_node(), None);
    fill_gaps(text, &mut emitter.out, emitter.max_lines, emitter.overlap);
    emitter.documentation(tree.root_node(), None);
    Some(emitter.out)
}

/// The tree of `text`. A C or C++ file that does not parse is parsed again with its `#if`, `#else`,
/// `#endif`, `#line` and `#pragma` lines blanked, as braces opened in one branch and closed after the
/// `#endif`, or a `#line` inside an initializer, leave the grammar lost; the second tree is kept when it
/// has no error. Both read the same offsets. A file with thousands of
/// constructs open at once is not parsed at all, as the grammar would
/// cost time and memory in the square of its length; see
/// [`crate::lang::too_deeply_nested`].
pub fn parse(text: &str, spec: &LangSpec) -> Option<tree_sitter::Tree> {
    if crate::lang::too_deeply_nested(text, spec.name) {
        return None;
    }
    let mut parser = Parser::new();
    parser.set_language(&spec.language).ok()?;
    let negated = (spec.name == "bash")
        .then(|| blank_negated_groups(text))
        .flatten();
    let bash_text = negated.as_deref().unwrap_or(text);
    let defined = matches!(spec.name, "c" | "cpp")
        .then(|| read_macro_definitions(text))
        .flatten();
    let text = defined.as_deref().unwrap_or(text);
    let bash_text = defined.as_deref().unwrap_or(bash_text);
    let ended = (spec.name == "bash")
        .then(|| blank_expansion_ends(bash_text))
        .flatten();
    let bash_text = ended.as_deref().unwrap_or(bash_text);
    let tree = parser.parse(bash_text.as_bytes(), None)?;
    if spec.name == "rust" {
        return Some(open_item_macros(text, tree, &mut parser));
    }
    if tree.root_node().has_error() && matches!(spec.name, "c" | "cpp") {
        let sections = (spec.name == "cpp")
            .then(|| blank_qt_sections(text))
            .flatten();
        if let Some(sections) = &sections
            && let Some(again) = parser.parse(sections.as_bytes(), None)
            && !again.root_node().has_error()
        {
            return Some(again);
        }
        let text = sections.as_deref().unwrap_or(text);
        let blanked = blank_conditionals(text);
        if blanked != text
            && let Some(again) = parser.parse(blanked.as_bytes(), None)
            && !again.root_node().has_error()
        {
            return Some(again);
        }
        if let Some(twin) = blank_twin_openings(text) {
            let twin = blank_conditionals(&twin);
            if let Some(again) = parser.parse(twin.as_bytes(), None)
                && !again.root_node().has_error()
            {
                return Some(again);
            }
        }
        let trailed = blank_trailing_macros(&blanked);
        if trailed != blanked
            && let Some(again) = parser.parse(trailed.as_bytes(), None)
            && !again.root_node().has_error()
        {
            return Some(again);
        }
        let blanked = trailed;
        let bare = blank_bare_macros(&blanked);
        if bare != blanked
            && let Some(again) = parser.parse(bare.as_bytes(), None)
            && !again.root_node().has_error()
        {
            return Some(again);
        }
        let words = blank_word_macros(&bare, false);
        if words != bare
            && let Some(again) = parser.parse(words.as_bytes(), None)
            && !again.root_node().has_error()
        {
            return Some(again);
        }
        // Last, the names a file that still does not parse may hold as attributes of a prototype.
        let attributed = blank_attributes(&blank_word_macros(&bare, true));
        if attributed != words
            && let Some(again) = parser.parse(attributed.as_bytes(), None)
            && !again.root_node().has_error()
        {
            return Some(again);
        }
    }
    if tree.root_node().has_error()
        && spec.name == "kotlin"
        && let Some(renamed) = rename_modifier_calls(text)
        && let Some(again) = parser.parse(renamed.as_bytes(), None)
        && !again.root_node().has_error()
    {
        return Some(again);
    }
    if tree.root_node().has_error()
        && spec.name == "csharp"
        && let Some(first) = keep_first_conditional_branches(text)
        && let Some(again) = parser.parse(first.as_bytes(), None)
        && !again.root_node().has_error()
    {
        return Some(again);
    }
    if tree.root_node().has_error()
        && spec.name == "kotlin"
        && let Some(joined) = join_constructor_lines(text)
        && let Some(again) = parser.parse(joined.as_bytes(), None)
        && !again.root_node().has_error()
    {
        return Some(again);
    }
    if tree.root_node().has_error() && spec.name == "kotlin" {
        // A file can need both: one-line classes, and `open(file)` calls in them.
        let renamed = rename_modifier_calls(text);
        for source in std::iter::once(text).chain(renamed.as_deref()) {
            if let Some(closed) = close_one_line_bodies(source)
                && let Some(again) = parser.parse(closed.as_bytes(), None)
                && !again.root_node().has_error()
            {
                return Some(again);
            }
        }
    }
    if tree.root_node().has_error()
        && spec.name == "bash"
        && let Some(quoted) = double_quote_blank_strings(bash_text)
        && let Some(again) = parser.parse(quoted.as_bytes(), None)
        && !again.root_node().has_error()
    {
        return Some(again);
    }
    if tree.root_node().has_error()
        && matches!(spec.name, "typescript" | "tsx")
        && let Some(renamed) = rename_import_types(text)
        && let Some(again) = parser.parse(renamed.as_bytes(), None)
        && !again.root_node().has_error()
    {
        return Some(again);
    }
    if tree.root_node().has_error()
        && matches!(spec.name, "typescript" | "tsx")
        && let Some(separated) = separate_call_signatures(text)
        && let Some(again) = parser.parse(separated.as_bytes(), None)
        && !again.root_node().has_error()
    {
        return Some(again);
    }
    Some(tree)
}

/// The grammar keeps what a macro is given as tokens, so the functions in
/// `cfg_rt! { pub fn load() {} }` are none. The tree of `text` with each macro call that holds items
/// where an item can stand written as an empty call followed by its items, `cfg_rt!{} pub fn load()
/// {}`, which keeps every byte offset. A macro inside one is opened in the next round.
fn open_item_macros(
    text: &str,
    mut tree: tree_sitter::Tree,
    parser: &mut Parser,
) -> tree_sitter::Tree {
    const NESTED: usize = 4;
    let mut source = std::borrow::Cow::Borrowed(text);
    for _ in 0..NESTED {
        let mut out: Option<Vec<u8>> = None;
        for call in item_macros(tree.root_node()) {
            if let Some((from, opened)) = opened_macro(&source, &call, parser) {
                out.get_or_insert_with(|| source.as_bytes().to_vec())[from..from + opened.len()]
                    .copy_from_slice(opened.as_bytes());
            }
        }
        let Some(next) = out.and_then(|bytes| String::from_utf8(bytes).ok()) else {
            break;
        };
        match parser.parse(next.as_bytes(), None) {
            Some(again) if tree.root_node().has_error() || !again.root_node().has_error() => {
                tree = again;
            }
            _ => break,
        }
        source = next.into();
    }
    tree
}

/// The macro calls of a Rust file that stand where an item can: at its top level and in the body of
/// a module, an `impl`, a trait or an `extern` block.
fn item_macros(root: Node) -> Vec<Node> {
    let mut found = Vec::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        match node.kind() {
            "macro_invocation" => found.push(node),
            "source_file"
            | "mod_item"
            | "impl_item"
            | "trait_item"
            | "foreign_mod_item"
            | "declaration_list"
            | "expression_statement" => {
                let mut cursor = node.walk();
                pending.extend(node.named_children(&mut cursor));
            }
            _ => {}
        }
    }
    found
}

/// The text of a macro call from behind its `!` to its closing bracket, with the call made empty and
/// its brackets gone, when what it holds reads as items. None for any other call, and for one with
/// no blank beside its opening bracket, as there is no room for an empty call then.
fn opened_macro(source: &str, call: &Node, parser: &mut Parser) -> Option<(usize, String)> {
    let mut cursor = call.walk();
    let tokens = call
        .named_children(&mut cursor)
        .find(|c| c.kind() == "token_tree")?;
    let open = tokens.start_byte();
    // The parser puts in a closing bracket that a file still being written has not.
    if tokens
        .child(tokens.child_count().saturating_sub(1))?
        .is_missing()
    {
        return None;
    }
    let from = tokens.prev_sibling()?.end_byte();
    let held = held_items(source, &tokens);
    let is_blank = |b: u8| matches!(b, b' ' | b'\t' | b'\r');
    let skipped = match open > from {
        true if source[from..open].bytes().all(is_blank) => 0,
        false if held.bytes().next().is_some_and(is_blank) => 1,
        _ => return None,
    };
    let body = item_text(&held[skipped..], parser)?;
    let blanks = open + 1 + skipped - from - 2;
    Some((from, format!("{{}}{:blanks$}{body}", "")))
}

/// The text between the brackets of a macro call, byte for byte, with what a few macros write
/// around their items gone.
fn held_items(source: &str, tokens: &Node) -> String {
    let (open, close) = (tokens.start_byte() + 1, tokens.end_byte() - 1);
    let mut held = source.as_bytes()[open..close].to_vec();
    let mut cursor = tokens.walk();
    let children: Vec<Node> = tokens.children(&mut cursor).collect();
    let mut blank = |from: usize, to: usize| {
        for b in &mut held[from - open..to - open] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
    };
    // `cfg_if! { if #[cfg(unix)] { .. } else { .. } }` holds the items of every branch.
    if children.get(1).is_some_and(|c| c.kind() == "if")
        && children.get(2).is_some_and(|c| c.kind() == "#")
    {
        let mut from = open;
        for branch in &children[1..] {
            if source[branch.start_byte()..].starts_with('{') {
                blank(from, branch.start_byte() + 1);
                from = branch.end_byte() - 1;
            }
        }
        blank(from, close);
    }
    let word = |node: &Node| &source[node.start_byte()..node.end_byte()];
    let mut puts: Vec<(usize, &str)> = Vec::new();
    for pair in children.windows(2) {
        // `lazy_static! { static ref TABLE: Map = load(); }`
        if word(&pair[0]) == "static" && word(&pair[1]) == "ref" {
            blank(pair[1].start_byte(), pair[1].end_byte());
        }
    }
    // `bitflags! { struct Flags: u32 { const A = 1; } }` reads as an enum with the constants for
    // its variants; the declaration is still named a struct and its constants, by the source.
    for (at, item) in children.iter().enumerate() {
        if matches!(word(item), "struct" | "impl")
            && children.get(at + 2).is_some_and(|c| c.kind() == ":")
            && let Some(body) = children[at + 2..].iter().find(|c| c.kind() == "token_tree")
        {
            blank(item.start_byte(), item.end_byte());
            blank(children[at + 2].start_byte(), body.start_byte());
            puts.push((item.start_byte(), "enum"));
            let mut cursor = body.walk();
            for token in body.children(&mut cursor) {
                match word(&token) {
                    "const" => blank(token.start_byte(), token.end_byte()),
                    ";" => puts.push((token.start_byte(), ",")),
                    _ => {}
                }
            }
        }
    }
    // `proptest! { fn p(a in 0..9, b in any::<u8>()) {} }`: a strategy becomes the length of an
    // array type, `a:[u;0..9]`, so the calls in it are still read.
    for part in children.windows(3) {
        if word(&part[0]) == "fn" && word(&part[2]).starts_with('(') {
            puts.extend(strategies_as_types(source, &part[2]));
        }
    }
    for (at, put) in puts {
        if let Some(room) = held.get_mut(at - open..at - open + put.len()) {
            room.copy_from_slice(put.as_bytes());
        }
    }
    String::from_utf8(held).unwrap_or_default()
}

/// What to write where so that the parameters of a `proptest!` function, `(a in 0..9, b in any())`,
/// have types. The brackets take the place of the blanks around `in`, of the comma or the closing
/// parenthesis, and of the blank after that.
fn strategies_as_types(source: &str, parameters: &Node) -> Vec<(usize, &'static str)> {
    let bytes = source.as_bytes();
    let mut puts = Vec::new();
    let mut open = false;
    let mut cursor = parameters.walk();
    for token in parameters.children(&mut cursor) {
        let (start, end) = (token.start_byte(), token.end_byte());
        let last = end == parameters.end_byte();
        match &source[start..end] {
            "in" if bytes[start - 1] == b' ' && bytes.get(end) == Some(&b' ') => {
                puts.push((start - 1, ":[u;"));
                open = true;
            }
            "," | ")" if open => {
                open = false;
                puts.push((start, "]"));
                let next = source[end..].find(|c: char| c != '\n').map(|n| end + n);
                match next.filter(|&n| bytes[n] == b' ') {
                    Some(next) if last => puts.push((next, ")")),
                    Some(next) => puts.push((next, ",")),
                    None => {}
                }
            }
            _ => {}
        }
    }
    puts
}

/// What a macro holds and its closing bracket, written as items that parse, or None when they do
/// not. The last item of a `thread_local!` may leave out its semicolon, which the bracket gives way
/// to then.
fn item_text(body: &str, parser: &mut Parser) -> Option<String> {
    const ITEMS: [&str; 10] = [
        "fn ", "struct ", "enum ", "union ", "trait ", "impl", "mod ", "type ", "static ", "const ",
    ];
    if !ITEMS.iter().any(|word| body.contains(word)) {
        return None;
    }
    [' ', ';'].into_iter().find_map(|end| {
        let items = format!("{body}{end}");
        let tree = parser.parse(items.as_bytes(), None)?;
        let root = tree.root_node();
        let mut cursor = root.walk();
        let holds_items = root.named_children(&mut cursor).any(|c| {
            c.kind().ends_with("_item")
                || matches!(c.kind(), "macro_invocation" | "macro_definition")
        });
        (holds_items && !root.has_error()).then_some(items)
    })
}

/// The Bash grammar reads the `{` of `! { cmd; }`, a negated group, as a command of its own and
/// ends the function it is in at the group. `text` with each `!` that stands before a `{` written
/// as a space, which keeps every byte offset and leaves the group a group, or `None` when it has
/// none. The negation changes no call.
fn blank_negated_groups(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out: Option<Vec<u8>> = None;
    for at in text.match_indices('!').map(|(at, _)| at) {
        let after = text[at + 1..].trim_start_matches([' ', '\t']);
        let opens = after.starts_with('{')
            && after[1..].starts_with([' ', '\t', '\n'])
            && text.len() - after.len() > at + 1;
        let word_start = at == 0
            || matches!(
                bytes[at - 1],
                b' ' | b'\t' | b'\n' | b';' | b'(' | b'&' | b'|'
            );
        if opens && word_start {
            out.get_or_insert_with(|| bytes.to_vec())[at] = b' ';
        }
    }
    out.and_then(|bytes| String::from_utf8(bytes).ok())
}

/// The Bash grammar loses the function around a `]` that ends a pattern, as `"${path%]}"`, and
/// around a `;` that ends an alternative value, as `${list:+$list;}`. `text` with each of those
/// written as `_`, which keeps every byte offset and changes no call, or `None` when it has none.
fn blank_expansion_ends(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out: Option<Vec<u8>> = None;
    for (start, _) in text.match_indices("${") {
        let mut at = start + 2;
        let byte = |at: usize| bytes.get(at).copied().unwrap_or(b'\n');
        if matches!(byte(at), b'#' | b'!') {
            at += 1;
        }
        let name = at;
        while byte(at).is_ascii_alphanumeric() || byte(at) == b'_' {
            at += 1;
        }
        if at == name && matches!(byte(at), b'@' | b'*') {
            at += 1;
        }
        if byte(at) == b'[' {
            while !matches!(byte(at), b']' | b'\n') {
                at += 1;
            }
            at += 1;
        }
        let pattern = matches!(byte(at), b'%' | b'/');
        let alternative = byte(at) == b'+' || (byte(at) == b':' && byte(at + 1) == b'+');
        if !pattern && !alternative {
            continue;
        }
        let (mut braces, mut brackets) = (0usize, 0usize);
        // The word is read to the `}` that closes the expansion, on the same line.
        loop {
            at += 1;
            match byte(at) {
                b'\n' => break,
                b'\\' if byte(at + 1) != b']' => at += 1,
                b'\'' => {
                    while !matches!(byte(at + 1), b'\'' | b'\n') {
                        at += 1;
                    }
                    at += 1;
                }
                // A brace in quotes closes nothing, as in `${t%%"{"*}`.
                b'"' => {
                    while !matches!(byte(at + 1), b'"' | b'\n') {
                        at += 1 + usize::from(byte(at + 1) == b'\\');
                    }
                    at += 1;
                }
                b'{' => braces += 1,
                b'}' if braces > 0 => braces -= 1,
                b'}' => {
                    if alternative && byte(at - 1) == b';' && byte(at - 2) != b'\\' {
                        out.get_or_insert_with(|| bytes.to_vec())[at - 1] = b'_';
                    }
                    break;
                }
                b'[' => brackets += 1,
                b']' if brackets > 0 => brackets -= 1,
                b']' if pattern => out.get_or_insert_with(|| bytes.to_vec())[at] = b'_',
                _ => {}
            }
        }
    }
    out.and_then(|bytes| String::from_utf8(bytes).ok())
}

/// The Bash grammar loses a whole function to a case pattern of a glob followed by a single-quoted
/// blank, as `--only=*' '*)` in nvm, though the same blank in double quotes reads. `text` with each
/// single-quoted run of spaces and tabs written in double quotes, which keeps every byte offset, or
/// `None` when it has none.
fn double_quote_blank_strings(text: &str) -> Option<String> {
    let mut out = text.as_bytes().to_vec();
    let mut changed = false;
    scan_quotes(text.as_bytes(), 0, 0, &mut out, &mut changed);
    changed.then(|| String::from_utf8(out).ok()).flatten()
}

/// Reads shell text from `at` to the end, or in a `$( )` to its closing parenthesis, and writes
/// each single-quoted blank as double-quoted in `out`. The quotes are read in pairs from the start,
/// skipping double-quoted strings and comments, so an apostrophe in `"an alias's name"` or in a
/// comment is not taken for the start of a string. Returns where it stopped.
fn scan_quotes(
    bytes: &[u8],
    mut at: usize,
    level: usize,
    out: &mut [u8],
    changed: &mut bool,
) -> usize {
    // A file nested deeper than this is left as it is, so the recursion stays shallow.
    if level > 64 {
        return bytes.len();
    }
    let in_command = level > 0;
    let mut depth = 0usize;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'"' => at = skip_double_quoted(bytes, at + 1, level, out, changed),
            b'#' if at == 0 || matches!(bytes[at - 1], b' ' | b'\t' | b'\n' | b';') => {
                while at < bytes.len() && bytes[at] != b'\n' {
                    at += 1;
                }
            }
            b'\'' => {
                let Some(len) = bytes[at + 1..].iter().position(|&b| b == b'\'') else {
                    return bytes.len();
                };
                let close = at + 1 + len;
                if len > 0
                    && bytes[at + 1..close]
                        .iter()
                        .all(|&b| b == b' ' || b == b'\t')
                {
                    out[at] = b'"';
                    out[close] = b'"';
                    *changed = true;
                }
                at = close + 1;
            }
            b'(' if in_command => {
                depth += 1;
                at += 1;
            }
            b')' if in_command => {
                if depth == 0 {
                    return at + 1;
                }
                depth -= 1;
                at += 1;
            }
            _ => at += 1,
        }
    }
    at
}

/// The end of a double-quoted string that starts at `at`, past its opening quote. A `$( )` in it
/// holds commands with strings of their own.
fn skip_double_quoted(
    bytes: &[u8],
    mut at: usize,
    level: usize,
    out: &mut [u8],
    changed: &mut bool,
) -> usize {
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'"' => return at + 1,
            b'$' if bytes.get(at + 1) == Some(&b'(') => {
                at = scan_quotes(bytes, at + 2, level + 1, out, changed);
            }
            _ => at += 1,
        }
    }
    at
}

/// The grammar loses a whole declaration file to an `import("x").T` type in some nested shapes, such
/// as `{ a: { b: { c: (import("s").L & import("t").C)[] }; d: string } }`. `text` with each
/// `import("...")` that a dot follows written as one identifier of the same length, which keeps every
/// byte offset, or `None` when it has none.
fn rename_import_types(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut changed = false;
    while let Some(at) = rest.find("import(") {
        let (head, tail) = rest.split_at(at);
        out.push_str(head);
        let named = !head.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.'));
        // The name holds no line break or parenthesis, so the first of those after `import(`
        // has to be the `)`; looking further on would read the rest of the file for each one.
        let call = tail[7..]
            .find([')', '(', '\n'])
            .map(|c| c + 7)
            .filter(|&c| {
                tail[c..].starts_with(')')
                    && tail[7..c].starts_with(['"', '\''])
                    && tail[c + 1..].starts_with('.')
            });
        match call.filter(|_| named) {
            Some(c) => {
                out.push('I');
                out.extend(std::iter::repeat_n('_', c));
                rest = &tail[c + 1..];
                changed = true;
            }
            None => {
                out.push_str("import(");
                rest = &tail[7..];
            }
        }
    }
    out.push_str(rest);
    changed.then_some(out)
}

/// An interface that lists generic call signatures one after the other with no `;`, `<I>(a: A): [A]`
/// and on a later line `<I, J>(a: A, b: B): [A, B]`, leaves the grammar lost: it reads the `<` as
/// type arguments of the type before it, and the rest of the file is an error. `text` with the first
/// blank of each indented line that starts with `<` written as `;` when the code before it ends a
/// type or an expression, which keeps every byte offset, or `None` when no line has that shape.
fn separate_call_signatures(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut last_code = None;
    let mut changed = false;
    for line in text.split_inclusive('\n') {
        let code = line.trim();
        let indented = line.starts_with([' ', '\t']);
        let ends_type = last_code.is_some_and(|c: char| {
            c.is_alphanumeric() || matches!(c, '_' | '$' | ']' | '>' | ')' | '}')
        });
        if indented && ends_type && code.starts_with('<') {
            out.push(';');
            out.push_str(&line[1..]);
            changed = true;
        } else {
            out.push_str(line);
        }
        if !code.is_empty()
            && !code.starts_with("//")
            && !code.starts_with("/*")
            && !code.starts_with('*')
        {
            last_code = code.chars().next_back();
        }
    }
    changed.then_some(out)
}

/// A method written with a signature for each branch of an `#if`, `public int F(Span<int> a)` and
/// then `public int F(int[] a)` before one body, leaves the whole class an error. `text` with the
/// `#if`, `#elif`, `#else` and `#endif` lines and everything in an `#elif` or `#else` branch
/// replaced by spaces, so each `#if` keeps its first branch, which keeps every byte offset, or
/// `None` when it has no such line.
fn keep_first_conditional_branches(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut later: Vec<bool> = Vec::new();
    let mut changed = false;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let word = body.trim_start().strip_prefix('#').map(|r| {
            r.trim_start()
                .split(|c: char| !c.is_ascii_alphabetic())
                .next()
        });
        let directive = word
            .flatten()
            .filter(|w| matches!(*w, "if" | "elif" | "else" | "endif"));
        match directive {
            Some("if") => later.push(false),
            Some("elif" | "else") => {
                if let Some(top) = later.last_mut() {
                    *top = true;
                }
            }
            Some(_) => {
                later.pop();
            }
            None => {}
        }
        if directive.is_some() || later.contains(&true) {
            out.extend(body.chars().map(|c| " ".repeat(c.len_utf8())));
            out.push_str(&line[body.len()..]);
            changed |= !body.is_empty();
        } else {
            out.push_str(line);
        }
    }
    changed.then_some(out)
}

/// A Kotlin class whose primary constructor starts on the line after its name, as
/// `public class Options` then `  private constructor(`, is an error inside another class. `text`
/// with that line joined to the class line, by a space for the line break and a line break for the
/// first indent of the line after it so the rows stay as they were, which keeps every byte offset,
/// or `None` when no line starts like that.
fn join_constructor_lines(text: &str) -> Option<String> {
    let mut bytes = text.as_bytes().to_vec();
    let mut changed = false;
    let mut start = 0;
    let mut breaks: Vec<(usize, usize)> = Vec::new();
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    for (at, line) in lines.iter().enumerate() {
        let body = line.trim();
        let opens = body.ends_with("constructor(")
            && body.split_whitespace().rev().skip(1).all(|w| {
                w.starts_with('@') || matches!(w, "public" | "private" | "protected" | "internal")
            });
        let prev = at.checked_sub(1).map(|p| lines[p].trim_end());
        if opens
            && prev.is_some_and(|p| p.contains("class ") && !p.ends_with(['{', '}', ';']))
            && lines
                .get(at + 1)
                .is_some_and(|next| next.starts_with([' ', '\t']))
        {
            let prev_start = start - lines[at - 1].len();
            breaks.push((prev_start + prev.map_or(0, str::len), start + line.len()));
        }
        start += line.len();
    }
    for (join, next) in breaks {
        let newline = text[join..].find('\n').map(|n| join + n)?;
        bytes[newline] = b' ';
        bytes[next] = b'\n';
        changed = true;
    }
    changed.then(|| String::from_utf8(bytes).ok()).flatten()
}

/// The grammar loses the class around two nested classes written on a line each, such as
/// `class B { fun build() = Repo(1) }`, because it wants a separator before the closing brace of a
/// member it cannot end by a line break, and one between two members on a line, as in
/// `class C { init { open() } companion object {} }`. `text` with the space before each such brace,
/// and the one between a brace and a member, written as a `;`, which keeps every byte offset, or
/// `None` when no line has one.
fn close_one_line_bodies(text: &str) -> Option<String> {
    const MEMBERS: [&str; 7] = [
        "companion ",
        "fun ",
        "val ",
        "var ",
        "init ",
        "override ",
        "private ",
    ];
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    for line in text.split_inclusive('\n') {
        let mut bytes = line.as_bytes().to_vec();
        for at in line.match_indices(" }").map(|(at, _)| at) {
            if !line[..at].trim().is_empty() {
                bytes[at] = b';';
                changed = true;
            }
        }
        for at in line.match_indices("} ").map(|(at, _)| at + 1) {
            if MEMBERS.iter().any(|word| line[at + 1..].starts_with(word)) {
                bytes[at] = b';';
                changed = true;
            }
        }
        out.push_str(&String::from_utf8(bytes).ok()?);
    }
    changed.then_some(out)
}

/// Kotlin reads `open(file)` at the start of a statement as the modifier `open`, and two of them
/// in a row, or one before a declaration, can leave the whole file an error. `text` with the
/// first letter of such a word changed, which keeps every byte offset, or `None` when no line
/// starts with one.
fn rename_modifier_calls(text: &str) -> Option<String> {
    const WORDS: [&str; 14] = [
        "open", "final", "abstract", "override", "data", "inner", "value", "enum", "sealed",
        "inline", "suspend", "operator", "external", "const",
    ];
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    for line in text.split_inclusive('\n') {
        let body = line.trim_start();
        let word = WORDS.iter().find(|w| {
            body.strip_prefix(**w)
                .is_some_and(|rest| rest.starts_with('('))
        });
        // After a property, `get("/path") { ... }` reads as its getter; a getter has no arguments.
        let accessor = body
            .strip_prefix("get(")
            .is_some_and(|rest| !rest.starts_with(')'))
            || body.strip_prefix("set(").is_some_and(|rest| {
                rest.split(')')
                    .next()
                    .is_some_and(|a| a.contains([',', '"']))
            });
        if word.is_some() || accessor {
            let at = line.len() - body.len();
            out.push_str(&line[..at]);
            out.push('X');
            out.push_str(&body[1..]);
            changed = true;
        } else {
            out.push_str(line);
        }
    }
    changed.then_some(out)
}

/// `text` with each line that holds nothing but an upper-case name, such as `SPDLOG_NAMESPACE_BEGIN`
/// or `FMT_END_NAMESPACE`, replaced by spaces: a macro that opens or closes a namespace is written
/// with no semicolon, and the grammar reads the next declaration as part of it.
fn blank_bare_macros(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = "";
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    for (at, line) in lines.iter().copied().enumerate() {
        let body = line.trim_end_matches(['\n', '\r']);
        let name = body.trim();
        let macro_name = name.len() > 2
            && name.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
            && name.chars().any(|c| c.is_ascii_uppercase())
            && name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        // After a comma the name is the last member of an enum, not a macro.
        let macro_name = macro_name && !last.ends_with(',');
        // A macro called alone on a line, `DEFINE_GETTER(a)`, with no semicolon and no body after it.
        let call = body.find('(').is_some_and(|open| {
            let head = &body[..open];
            head.len() > 2
                && head.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
                && head.chars().any(|c| c.is_ascii_uppercase())
                && head
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                && body.ends_with(')')
                && body.matches('(').count() == body.matches(')').count()
                && !last.ends_with([',', '(', '\\'])
                && !lines[at + 1..]
                    .iter()
                    .find(|l| !l.trim().is_empty())
                    .is_some_and(|l| l.trim_start().starts_with('{'))
        });
        let macro_name = macro_name || call;
        // The comment after `PA_DOUBLE, /* double */` hides the comma the next name follows.
        let code = name.split("/*").next().unwrap_or(name);
        let code = code.split("//").next().unwrap_or(code).trim_end();
        if !code.is_empty() && !code.starts_with('*') {
            last = code;
        }
        if macro_name {
            out.extend(body.chars().map(|c| " ".repeat(c.len_utf8())));
            out.push_str(&line[body.len()..]);
        } else {
            out.push_str(line);
        }
    }
    out
}

/// `text` with the section words Qt adds to a class replaced by spaces, `slots` in `public slots:`
/// and the whole of `signals:`, which leave the class an error, or `None` when it has none.
fn blank_qt_sections(text: &str) -> Option<String> {
    let mut out = text.as_bytes().to_vec();
    let mut changed = false;
    for word in ["slots", "Q_SLOTS", "signals", "Q_SIGNALS"] {
        for (at, _) in text.match_indices(word) {
            let end = at + word.len();
            let before = text[..at].trim_end();
            let after = &text[end..];
            if !after.starts_with(':') || after.starts_with("::") {
                continue;
            }
            let opens = match word {
                "slots" | "Q_SLOTS" => ["public", "protected", "private"]
                    .iter()
                    .any(|access| before.ends_with(access) && before.len() < at),
                _ => before.ends_with(['{', ';', '}', ':', ')']),
            };
            if opens {
                // The colon of `public slots:` stays, that of `signals:` goes with the word.
                let colon = usize::from(!word.ends_with("slots") && !word.ends_with("SLOTS"));
                out[at..end + colon].fill(b' ');
                changed = true;
            }
        }
    }
    changed.then(|| String::from_utf8(out).ok()).flatten()
}

/// The grammar reads `SYSCALL_DEFINE3(read, unsigned int, fd) {..}` and `TEST_CASE("adds") {..}` as
/// a call and a block. `text` with the second letter of such a macro and its arguments written as
/// spaces, `S SCALL_DEFINE3( ) {..}`, a function with a return type, which keeps every byte offset;
/// [`symbol::raw_declaration`] names the function by the source. `None` when it has none.
fn read_macro_definitions(text: &str) -> Option<String> {
    let mut out: Option<Vec<u8>> = None;
    let starts = std::iter::once(0).chain(text.match_indices('\n').map(|(at, _)| at + 1));
    for at in starts {
        // Only where the name can be read back, so no function is left under the written-over one.
        if let Some(made) =
            symbol::macro_definition(text, at).filter(|m| m.direct && m.names(text, at))
        {
            let bytes = out.get_or_insert_with(|| text.as_bytes().to_vec());
            bytes[at + 1] = b' ';
            for b in &mut bytes[made.arguments.0..made.arguments.1] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
        }
    }
    out.and_then(|bytes| String::from_utf8(bytes).ok())
}

/// Whether `word` reads as a macro: upper case with an underscore, such as `SPDLOG_API` or
/// `_LIBCPP_HIDE_FROM_ABI`.
fn is_macro_word(word: &str) -> bool {
    word.len() >= 3
        && word.contains('_')
        && word.chars().any(|c| c.is_ascii_uppercase())
        && word
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// `text` with the macro words that sit where a declaration has no word, replaced by spaces: one
/// between `class` or `struct` and the name (`class SPDLOG_API backtracer {`), one after the
/// parameters (`backtracer(backtracer &&o) SPDLOG_NOEXCEPT;`), those in front of a declaration at
/// the start of a line (`_LIBCPP_HIDE_FROM_ABI int f()`), and one between the type and the name of a
/// function (`int FPDF_CALLCONV FPDF_Close()`), which may start the next line. Preprocessor lines
/// are left alone. With `reserved`, a name the language reserves by its `__` counts too between the
/// type and the name of a function, as in `int __must_check f(void)`.
fn blank_word_macros(text: &str, reserved: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut lines = text.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        // The line after `API unsigned long CALLCONV` starts with the function's name.
        let name_below = lines.peek().is_some_and(|below| {
            let name = below.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
            name.len() < below.len() && name.starts_with('(')
        });
        if line.trim_start().starts_with('#') || !line.is_ascii() {
            out.push_str(line);
            continue;
        }
        let bytes = line.as_bytes();
        let mut words: Vec<(usize, usize)> = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            if bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_' {
                let from = at;
                while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_') {
                    at += 1;
                }
                words.push((from, at));
            } else {
                at += 1;
            }
        }
        let mut blank = vec![false; words.len()];
        let mut extra: Vec<(usize, usize)> = Vec::new();
        for (i, &(from, to)) in words.iter().enumerate() {
            // Elsewhere a name with `__` can be a type.
            let dunder = reserved && line[from..to].starts_with("__");
            let macro_word = is_macro_word(&line[from..to]);
            if !macro_word && !dunder {
                continue;
            }
            let before = line[..from].trim_end();
            let after = line[to..].trim_start();
            let after_word = words.get(i + 1).filter(|w| line[to..w.0].trim().is_empty());
            let leading = before.is_empty()
                || (i > 0 && blank[i - 1] && line[words[i - 1].1..from].trim().is_empty());
            let after_keyword = i > 0
                && matches!(
                    &line[words[i - 1].0..words[i - 1].1],
                    "class" | "struct" | "union"
                )
                && line[words[i - 1].1..from].trim().is_empty();
            let named = after_word.is_some_and(|&(_, name_end)| {
                let rest = line[name_end..].trim_start();
                rest.is_empty() || rest.starts_with(['{', ':', '<']) || rest.starts_with("final")
            });
            let ends_params = before.ends_with(')')
                || (before.ends_with("const")
                    && before[..before.len() - 5].trim_end().ends_with(')'));
            let closes = after.is_empty() || after.starts_with([';', '{', ':', '=']);
            let after_specifier = i > 0
                && matches!(
                    &line[words[i - 1].0..words[i - 1].1],
                    "typedef" | "static" | "inline" | "extern" | "virtual" | "friend"
                )
                && line[words[i - 1].1..from].trim().is_empty();
            if macro_word && ends_params && after.starts_with('(') {
                let open = line.len() - after.len();
                let mut depth = 0usize;
                let close = line[open..].bytes().position(|b| {
                    depth += usize::from(b == b'(');
                    depth -= usize::from(b == b')');
                    depth == 0
                });
                if let Some(close) = close.map(|c| open + c + 1)
                    && {
                        let rest = line[close..].trim_start();
                        rest.is_empty() || rest.starts_with([';', '{', ':', '='])
                    }
                {
                    extra.push((from, close));
                }
            }
            let names_function =
                |&(_, name_end): &(usize, usize)| line[name_end..].starts_with('(');
            let ends_type = i > 0
                && line[words[i - 1].1..from]
                    .trim_matches([' ', '*'])
                    .is_empty()
                && ((name_below && after.is_empty()) || after_word.is_some_and(names_function));
            if !macro_word && !ends_type {
                continue;
            }
            if (after_keyword && named)
                || ends_type
                || (ends_params && closes)
                || ((leading || after_specifier) && after_word.is_some())
                || (leading && after.starts_with('{'))
            {
                blank[i] = true;
                // `API BOOL CALLCONV Close()` keeps `BOOL`, its type.
                if ends_type {
                    blank[i - 1] = false;
                }
            }
        }
        let mut bytes = bytes.to_vec();
        for (i, &(from, to)) in words.iter().enumerate() {
            if blank[i] {
                bytes[from..to].fill(b' ');
            }
        }
        for (from, to) in extra {
            bytes[from..to].fill(b' ');
        }
        out.push_str(&String::from_utf8(bytes).unwrap_or_default());
    }
    out
}

/// `text` with those preprocessor lines replaced by spaces, byte for byte.
fn blank_conditionals(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut continued = false;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let word = body.trim_start().strip_prefix('#').map(|r| {
            let r = r.trim_start();
            r.split(|c: char| !c.is_ascii_alphabetic())
                .next()
                .unwrap_or("")
        });
        let conditional = continued
            || word.is_some_and(|w| {
                matches!(
                    w,
                    "if" | "ifdef" | "ifndef" | "elif" | "else" | "endif" | "line" | "pragma"
                )
            });
        continued = conditional && body.ends_with('\\');
        if conditional {
            out.extend(body.chars().map(|c| " ".repeat(c.len_utf8())));
            out.push_str(&line[body.len()..]);
        } else {
            out.push_str(line);
        }
    }
    out
}

/// `text` with a trailing macro line replaced by spaces up to its `;`: a line of upper-case names,
/// each with arguments or not, that follows a line ending in `)` and ends in `;`, as in
/// `int f(int a)` then `  WARN_UNUSED_RESULT CURL_PRINTF(1, 2);`.
fn blank_trailing_macros(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous = "";
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let trimmed = body.trim();
        let mut macro_line = false;
        // The line under `if (x)`, `while (x)` and the like is a statement, not an attribute.
        let head = previous.trim_start_matches('}').trim_start();
        let control = ["if", "for", "while", "switch", "else", "catch"]
            .iter()
            .any(|word| {
                head.strip_prefix(word)
                    .is_some_and(|r| r.starts_with([' ', '(']))
            });
        if previous.ends_with(')')
            && !control
            && body.starts_with([' ', '\t'])
            && let Some(list) = trimmed.strip_suffix(';')
        {
            let mut rest = list.trim();
            macro_line = !rest.is_empty();
            while macro_line && !rest.is_empty() {
                let word = rest
                    .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
                    .unwrap_or(rest.len());
                macro_line = word >= 3 && rest[..word].chars().any(|c| c.is_ascii_uppercase());
                rest = rest[word..].trim_start();
                if macro_line && rest.starts_with('(') {
                    match rest.find(')') {
                        Some(close) => rest = rest[close + 1..].trim_start(),
                        None => macro_line = false,
                    }
                }
            }
        }
        if macro_line {
            let keep = body.rfind(';').unwrap_or(body.len());
            out.extend(body[..keep].chars().map(|c| " ".repeat(c.len_utf8())));
            out.push_str(&line[keep..]);
        } else {
            out.push_str(line);
        }
        if !trimmed.is_empty() {
            previous = trimmed;
        }
    }
    out
}

/// Whether `list` is one macro or several written after a declaration: names in upper case, or ones
/// the language reserves by their `__`, each with arguments or not, as in
/// `__THROW __nonnull ((1))` or `WARN_UNUSED_RESULT CURL_PRINTF(1, 2)`.
fn is_macro_list(list: &str) -> bool {
    let mut rest = list.trim();
    let mut any = false;
    while !rest.is_empty() {
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        let word = &rest[..end];
        if !(word.len() >= 3 && word.starts_with("__") || is_macro_word(word)) {
            return false;
        }
        any = true;
        rest = rest[end..].trim_start();
        if rest.starts_with('(') {
            let mut depth = 0usize;
            let Some(close) = rest.bytes().position(|b| {
                depth += usize::from(b == b'(');
                depth -= usize::from(b == b')');
                depth == 0
            }) else {
                return false;
            };
            rest = rest[close + 1..].trim_start();
        }
    }
    any
}

/// Whether `statement`, a line with those above it that nothing has ended, reads as the head of a
/// declaration: two words or more before its first `(`, as in `int f(`. A call, `CHECK(x)`, and a
/// control statement, `if (x)` or `else if (x)`, do not.
fn declares(statement: &str) -> bool {
    let from = statement.rfind([';', '{', '}']).map_or(0, |at| at + 1);
    let Some((head, _)) = statement[from..].split_once('(') else {
        return false;
    };
    let mut words = head
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|word| !word.is_empty());
    let control = [
        "if", "for", "while", "switch", "else", "catch", "do", "case", "return",
    ];
    !head.contains('=')
        && words.next().is_some_and(|word| !control.contains(&word))
        && words.next().is_some()
}

/// `line` without its comments. `open` says whether a `/*` is still to be closed.
fn without_comments(line: &str, open: &mut bool) -> String {
    let mut code = String::new();
    let mut rest = line;
    loop {
        if *open {
            let Some(end) = rest.find("*/") else {
                return code;
            };
            rest = &rest[end + 2..];
            *open = false;
        }
        let block = rest.find("/*");
        match rest.find("//") {
            Some(at) if block.is_none_or(|block| at < block) => return code + &rest[..at],
            _ => {}
        }
        let Some(at) = block else {
            return code + rest;
        };
        code.push_str(&rest[..at]);
        code.push(' ');
        rest = &rest[at + 2..];
        *open = true;
    }
}

/// Where the macros start that follow the parameters of a prototype on its line, as in
/// `int f(int) __THROW;`. The `)` they follow closes a list that has a name before it, so a cast,
/// `(int) __pa(x);`, is none.
fn macros_after_parameters(line: &str, statement: &str) -> Option<usize> {
    let mut open = Vec::new();
    for (at, b) in line.bytes().enumerate() {
        match b {
            b'(' => open.push(at),
            b')' => {
                let before = line[..open.pop()?].trim_end();
                let name = before
                    .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .next()
                    .unwrap_or("");
                let named = before.ends_with(')')
                    || !matches!(name, "" | "return" | "if" | "while" | "for" | "switch");
                let after = &line[at + 1..];
                if named
                    && after.starts_with([' ', '\t'])
                    && is_macro_list(after)
                    && declares(&format!("{statement}{}", &line[..=at]))
                {
                    return Some(at + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// `text` with the macros that trail a prototype replaced by spaces up to its `;`: those after the
/// parameters on the same line, and a line of them under one that ends in `)`. Either only where
/// the statement they end [`declares`] something: the calls of a function body are left alone.
fn blank_attributes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous = "";
    let mut statement = String::new();
    let mut comment = false;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let trimmed = body.trim();
        let blank = trimmed
            .ends_with(';')
            .then(|| body.rfind(';'))
            .flatten()
            .filter(|_| !trimmed.starts_with('#'))
            .and_then(|end| {
                let list = &body[..end];
                let below = previous.ends_with(')')
                    && body.starts_with([' ', '\t'])
                    && is_macro_list(list)
                    && declares(&statement);
                let from = match below {
                    true => Some(0),
                    false => macros_after_parameters(list, &statement),
                };
                from.map(|from| (from, end))
            });
        match blank {
            Some((from, to)) => {
                out.push_str(&line[..from]);
                out.extend(line[from..to].chars().map(|c| " ".repeat(c.len_utf8())));
                out.push_str(&line[to..]);
            }
            None => out.push_str(line),
        }
        if !trimmed.is_empty() {
            previous = trimmed;
        }
        let code = without_comments(body, &mut comment);
        let code = code.trim_end();
        if trimmed.is_empty() || trimmed.starts_with('#') || code.ends_with([';', '{', '}', ':']) {
            statement.clear();
        } else if !code.is_empty() {
            statement.push_str(code);
            statement.push(' ');
        }
    }
    out
}

/// `text` with the `#else` branch of an `#if` replaced by spaces when both branches open the same
/// number of braces and close none, as in `#if A`, `for (;a;) {`, `#else`, `for (;;) {`, `#endif`,
/// where one `}` closes whichever branch is read. Only a conditional with one `#else` and no other
/// directive inside it is read. `None` when no branch is changed. Keeps every byte offset.
fn blank_twin_openings(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let word = |line: &str| -> Option<String> {
        let rest = line.trim_start().strip_prefix('#')?.trim_start();
        let w: String = rest.chars().take_while(char::is_ascii_alphabetic).collect();
        Some(w)
    };
    let net = |lines: &[&str]| -> i64 {
        lines
            .iter()
            .map(|l| l.matches('{').count() as i64 - l.matches('}').count() as i64)
            .sum()
    };
    let mut blank = vec![false; lines.len()];
    let mut at = 0;
    while at < lines.len() {
        if matches!(word(lines[at]).as_deref(), Some("if" | "ifdef" | "ifndef")) {
            let mut other = None;
            let mut end = None;
            for (i, line) in lines.iter().enumerate().skip(at + 1) {
                match word(line).as_deref() {
                    Some("else") if other.is_none() => other = Some(i),
                    Some("endif") => {
                        end = Some(i);
                        break;
                    }
                    Some("if" | "ifdef" | "ifndef" | "elif" | "else") => break,
                    _ => {}
                }
            }
            if let (Some(other), Some(end)) = (other, end) {
                let first = net(&lines[at + 1..other]);
                if first > 0 && first == net(&lines[other + 1..end]) {
                    blank[other + 1..end].fill(true);
                }
                at = end;
            }
        }
        at += 1;
    }
    blank.iter().any(|b| *b).then(|| {
        let mut out = String::with_capacity(text.len());
        for (line, blanked) in lines.iter().zip(&blank) {
            let body = line.trim_end_matches(['\n', '\r']);
            match blanked {
                true => {
                    out.extend(body.chars().map(|c| " ".repeat(c.len_utf8())));
                    out.push_str(&line[body.len()..]);
                }
                false => out.push_str(line),
            }
        }
        out
    })
}

/// Whether the file's root holds an error node of its own, as opposed to an error inside a
/// declaration, which the walk reads around.
fn has_error_child(root: Node) -> bool {
    root.is_error() || {
        let mut cursor = root.walk();
        root.children(&mut cursor).any(|c| c.is_error())
    }
}

/// The rows, counted from 0, that begin inside a string, a template or a comment that runs over
/// more than one line.
fn rows_inside_literals(root: Node) -> std::collections::HashSet<usize> {
    let mut rows = std::collections::HashSet::new();
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        let kind = node.kind();
        if kind.contains("string")
            || kind.contains("comment")
            || kind.contains("heredoc")
            || kind.contains("template")
        {
            let (from, to) = (node.start_position(), node.end_position());
            // A node that ends at the start of a row does not reach into it.
            let last = if to.column == 0 {
                to.row.saturating_sub(1)
            } else {
                to.row
            };
            rows.extend(from.row + 1..=last);
        }
        // What the grammar made of the text around an error is no telling what is a literal.
        if !node.is_error() && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return rows;
            }
        }
    }
}

/// The first line of each top-level part of a file: a line that starts in the first column, is not
/// a closing line or a comment, and follows a blank line or a closing line. A comment or an
/// annotation directly above such a line goes with it. The first part starts at line 0.
fn top_level_starts(text: &str) -> Vec<usize> {
    let lines: Vec<&str> = text.lines().collect();
    let is_lead = |l: &str| {
        let t = l.trim_start();
        t.starts_with("//")
            || t.starts_with("/*")
            || t.starts_with('*')
            || t.starts_with('@')
            || t.starts_with('#')
    };
    let mut starts = vec![0];
    let mut open_lead: Option<usize> = None;
    for (at, line) in lines.iter().enumerate() {
        let first = line.chars().next();
        if first.is_none_or(|c| c.is_whitespace()) {
            if first.is_none() {
                open_lead = None;
            }
            continue;
        }
        if line.starts_with(['}', ')', ']']) {
            open_lead = None;
            continue;
        }
        if is_lead(line) {
            open_lead.get_or_insert(at);
            continue;
        }
        let from = open_lead.take().unwrap_or(at);
        let before = from.checked_sub(1).map(|b| lines[b]);
        // A declaration written on one line, `class A { fun f() = g(1) }`, closes there.
        let after_close = before.is_none_or(|b| {
            b.trim().is_empty() || b.starts_with(['}', ')', ']']) || b.trim_end().ends_with('}')
        });
        if after_close && from > *starts.last().unwrap_or(&0) {
            starts.push(from);
        }
    }
    starts
}

/// The lines no record covers, such as the closing braces of blocks whose last
/// member is a record of its own, are cut into windows of their own, so every
/// line of the file is in a chunk. A window takes the declaration of the nearest
/// record that has one, before it or else after it.
fn fill_gaps(text: &str, out: &mut Vec<Chunk>, max_lines: usize, overlap: usize) {
    let lines: Vec<&str> = text.lines().collect();
    let mut covered = vec![false; lines.len()];
    for chunk in out.iter() {
        for line in chunk.start_line..=chunk.end_line.min(lines.len()) {
            covered[line - 1] = true;
        }
    }
    let mut at = 0;
    while at < lines.len() {
        if covered[at] {
            at += 1;
            continue;
        }
        let start = at;
        while at < lines.len() && !covered[at] {
            at += 1;
        }
        let body = lines[start..at].join("\n");
        if is_blank(&body) {
            continue;
        }
        let closing_only = lines[start..at]
            .iter()
            .all(|l| l.trim().is_empty() || is_closing(l));
        if at - start <= FRAGMENT_LINES && closing_only {
            continue;
        }
        let fits = |c: &Chunk| c.end_line - c.start_line + 1 + (at - start) <= max_lines;
        if let Some(chunk) = out.iter_mut().find(|c| c.end_line == start && fits(c)) {
            chunk.text = format!("{}\n{body}", chunk.text);
            chunk.end_line = at;
            continue;
        }
        if let Some(chunk) = out.iter_mut().find(|c| c.start_line == at + 1 && fits(c)) {
            chunk.text = format!("{body}\n{}", chunk.text);
            chunk.start_line = start + 1;
            continue;
        }
        let before = out
            .iter()
            .rfind(|c| c.start_line <= start + 1 && c.symbol.is_some());
        let after = out.iter().find(|c| c.start_line > at && c.symbol.is_some());
        let symbol = before.or(after).and_then(|c| c.symbol.clone());
        for window in chunk_file(&body, max_lines, overlap) {
            out.push(Chunk {
                start_line: start + window.start_line,
                end_line: start + window.end_line,
                text: window.text,
                symbol: symbol.clone(),
                declarations: Vec::new(),
            });
        }
    }
}

/// A line that only closes a block: `}`, `};`, `end` and the like. A few of
/// them are left out of the records, as the closing brace of a container is.
fn is_closing(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed == "end" || (!trimmed.is_empty() && trimmed.chars().all(|c| "})];,".contains(c)))
}

/// The walk below recurses once per level of the tree, and a few thousand
/// levels overflow the stack. Only generated text nests that deep (a chain of
/// thousands of `+`, a JSON document nested as deep), and line windows serve
/// it as well as anything.
pub(crate) const MAX_DEPTH: usize = 512;

/// The nodes on the way down to one nested deeper than [`MAX_DEPTH`], by id,
/// and whether it is the last one the walk may go into.
fn too_deep(root: Node) -> HashMap<usize, bool, BuildHasherDefault<NodeIds>> {
    let mut found = HashMap::default();
    let mut cursor = root.walk();
    let mut above = Vec::new();
    loop {
        let id = cursor.node().id();
        if cursor.goto_first_child() {
            if above.len() < MAX_DEPTH {
                above.push(id);
                continue;
            }
            found.extend(above.iter().map(|&id| (id, false)));
            found.insert(id, true);
            cursor.goto_parent();
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return found;
            }
            above.pop();
        }
    }
}

/// A node starts after its indentation, so a chunk cut at the node would lose
/// the first line's indent and keep every other line's.
fn line_start(text: &str, byte: usize) -> usize {
    let start = text[..byte].rfind('\n').map_or(0, |i| i + 1);
    match text[start..byte].trim().is_empty() {
        true => start,
        false => byte,
    }
}

fn node_lines(node: &Node, text: &str) -> usize {
    last_row(node, text) - node.start_position().row + 1
}

/// The row of a node's last line. A node that takes in the newline after its
/// last line, as a whole file does, ends at the start of the row below it.
fn last_row(node: &Node, text: &str) -> usize {
    let body = &text[node.start_byte()..node.end_byte()];
    let newlines = body[body.trim_end().len()..].matches('\n').count();
    node.end_position()
        .row
        .saturating_sub(newlines)
        .max(node.start_position().row)
}

struct Emitter<'a> {
    text: &'a str,
    max_lines: usize,
    /// The id of the tree's root node, which is the one node with no parent.
    root: usize,
    overlap: usize,
    out: Vec<Chunk>,
    /// Where the text of the last record cut from nodes starts, and the row
    /// it ends on.
    last: Option<(usize, usize)>,
    /// The start of a few lines that open the next record.
    prefix: Option<(usize, usize)>,
    /// What each node declares, by node id, for the passes that ask about the same
    /// nodes again.
    raw: RefCell<HashMap<usize, RawName, BuildHasherDefault<NodeIds>>>,
    /// Whether a node, or a named node below it, declares anything, by node id.
    /// The passes that look for declarations skip a subtree where it is false.
    holds: RefCell<HashMap<usize, bool, BuildHasherDefault<NodeIds>>>,
    /// The nodes that lead to a subtree nested too deep to walk, as
    /// [`too_deep`] gives them.
    deep: HashMap<usize, bool, BuildHasherDefault<NodeIds>>,
}

/// What a node declares: its kind and the bytes of its name, or nothing.
type RawName = Option<(&'static str, (usize, usize))>;

/// Hashes the id of a node, an address, by one multiplication. The map is
/// asked about every node several times, and SipHash costs more than the
/// lookup. Nothing here is keyed by anything an attacker picks.
#[derive(Default)]
struct NodeIds(u64);

impl Hasher for NodeIds {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
        }
    }

    fn write_usize(&mut self, id: usize) {
        self.0 = (id as u64)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15)
            .rotate_left(26);
    }
}

/// A declaration that can be a record of its own, with the node that declares
/// it. The node a chunk is cut at can be a wrapper around it: `export` around a
/// TypeScript function, a decorator list around a Python class.
struct Unit<'t> {
    node: Node<'t>,
    symbol: Symbol,
}

/// A container whose members are cut out one by one. The lines from its start
/// to its first member are the record that opens it.
struct Opening<'t> {
    /// Where the record starts: the comments and attributes above the
    /// container, or the container itself.
    start: Node<'t>,
    unit: Unit<'t>,
}

/// Declarations other than functions are cut out as records of their own only
/// from this many lines on. Below it, a constant or an alias says too little to
/// be a place worth finding, and it stays with its neighbours.
const STANDALONE_FLOOR: usize = 3;

/// A header of at most this many lines (`impl Road {`) is no record of its own:
/// it opens the record of the first member.
const FRAGMENT_LINES: usize = 2;

/// The node holding a container's members: its body, or the container itself
/// for a grammar that names no body.
fn members_parent<'t>(node: &Node<'t>) -> Node<'t> {
    node.child_by_field_name("body")
        .or_else(|| unnamed_body(node, &["class_body", "enum_class_body"]))
        .unwrap_or(*node)
}

/// Kotlin's grammar names no fields, so a body is the child of its kind.
fn unnamed_body<'t>(node: &Node<'t>, kinds: &[&str]) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| kinds.contains(&child.kind()))
}

/// A function with a body is code to read; a signature in a trait, an interface
/// or an overload list only names one.
fn has_body(node: &Node, text: &str) -> bool {
    node.child_by_field_name("body").is_some()
        || unnamed_body(node, &["function_body"]).is_some()
        || node
            .child_by_field_name("value")
            .and_then(|value| symbol::held_function(value, text))
            .is_some_and(|function| function.child_by_field_name("body").is_some())
}

/// What the declarations inside a node are named under. A C or C++ typedef
/// declares the name it aliases, but the struct or enum it wraps is named by its
/// own tag, so `typedef struct Point {..} Point2;` holds `Point`, not `Point2::Point`,
/// and so does the declaration of a variable, `struct Point {..} origin;`.
fn scope_below<'a>(
    node: &Node,
    declared: Option<&'a Symbol>,
    enclosing: Option<&'a Symbol>,
) -> Option<&'a Symbol> {
    if matches!(node.kind(), "type_definition" | "declaration") {
        enclosing
    } else {
        declared.or(enclosing)
    }
}

/// Comments, attributes and decorators belong to the declaration below them.
fn is_lead(node: &Node) -> bool {
    let kind = node.kind();
    ["comment", "attribute", "decorator"]
        .iter()
        .any(|k| kind.contains(k))
}

impl Emitter<'_> {
    fn raw_of(&self, node: &Node) -> RawName {
        *self
            .raw
            .borrow_mut()
            .entry(node.id())
            .or_insert_with(|| symbol::raw_declaration(node, self.text))
    }

    /// Whether what is below `node` is nested too deep to look at.
    fn is_bottom(&self, node: &Node) -> bool {
        self.deep.get(&node.id()) == Some(&true)
    }

    /// Whether `node` or a named node below it declares something. What a node
    /// declares does not depend on where it sits, so a subtree where this is
    /// false has nothing for a walk to find.
    fn holds_declaration(&self, node: &Node) -> bool {
        if let Some(&known) = self.holds.borrow().get(&node.id()) {
            return known;
        }
        let found = self.raw_of(node).is_some()
            || !self.is_bottom(node) && {
                let mut cursor = node.walk();
                node.named_children(&mut cursor)
                    .any(|child| self.holds_declaration(&child))
            };
        self.holds.borrow_mut().insert(node.id(), found);
        found
    }

    fn declared(&self, node: &Node, enclosing: Option<&Symbol>) -> Option<Symbol> {
        let (kind, (start, end)) = self.raw_of(node)?;
        // PHP's `define('MAX', 1)` makes a global constant in any namespace.
        let enclosing = enclosing.filter(|_| node.kind() != "function_call_expression");
        // A property that a PHP constructor promotes is one of the class around it.
        let class = enclosing
            .filter(|_| node.kind() == "property_promotion_parameter")
            .and_then(|constructor| constructor.name.rsplit_once("::"))
            .map(|(class, _)| class.to_string());
        let owner = symbol::receiver_type(node, self.text)
            .or(class)
            .map(|name| Symbol {
                kind: "type".into(),
                name,
            });
        Some(symbol::named(
            kind,
            &self.text[start..end],
            owner.as_ref().or(enclosing),
        ))
    }

    /// The declarations of a node that declares `first` and other names with it, as Go's
    /// `var a, b = 1, 2` does. Each has the lines of the node.
    fn declarations_of(
        &self,
        node: &Node,
        first: &Symbol,
        enclosing: Option<&Symbol>,
    ) -> Vec<Declaration> {
        let further = symbol::further_names(node, self.text)
            .into_iter()
            .map(|(start, end)| symbol::named(&first.kind, &self.text[start..end], enclosing));
        std::iter::once(first.clone())
            .chain(further)
            .map(|symbol| Declaration {
                symbol,
                start_line: symbol::declaration_row(node) + 1,
                end_line: last_row(node, self.text) + 1,
            })
            .collect()
    }

    /// `enclosing` is the declaration being walked, so every piece of a function
    /// too large for one chunk keeps its name. The piece holding its first line
    /// also declares it, which is where a search for the name should land.
    fn walk(&mut self, node: Node, enclosing: Option<&Symbol>) {
        let root = node.id() == self.root;
        if node_lines(&node, self.text) <= self.max_lines && !(root && self.has_units(&node)) {
            self.push(&node, &node, enclosing, None, None);
            return;
        }
        // An expression that nests too deep is cut by lines, not at each level.
        if self.is_bottom(&node)
            || (self.deep.contains_key(&node.id()) && !self.holds_declaration(&node))
        {
            self.push_windows(&node, enclosing);
            return;
        }

        let declared = self.declared(&node, enclosing);
        let scope = scope_below(&node, declared.as_ref(), enclosing);
        let first = self.out.len();
        self.walk_children(node, scope, None);
        if let Some(symbol) = declared {
            let made = self.declarations_of(&node, &symbol, enclosing);
            if let Some(head) = self.out.get_mut(first) {
                head.declarations.splice(0..0, made);
            }
        }
    }

    /// The declaration a child of a file or a container stands for, looking
    /// through wrappers that hold nothing else: `export`, a decorator list, the
    /// statement around a bound function.
    fn unit<'t>(&self, child: Node<'t>, scope: Option<&Symbol>) -> Option<Unit<'t>> {
        let mut node = child;
        for _ in 0..4 {
            if self.is_bottom(&node) {
                return None;
            }
            if let Some(symbol) = self.declared(&node, scope) {
                return Some(Unit { node, symbol });
            }
            let mut cursor = node.walk();
            let mut inside = node.named_children(&mut cursor).filter(|n| !is_lead(n));
            let only = inside.next()?;
            if inside.next().is_some() || child.end_byte() > only.end_byte() + 1 {
                return None;
            }
            node = only;
        }
        None
    }

    /// Whether a declaration is a record of its own however few lines it has: a
    /// function with a body is what a question is about. A signature, a
    /// constant or an alias is one only from a few lines on.
    fn stands_alone(&self, unit: &Unit) -> bool {
        match unit.symbol.kind.as_str() {
            "fn" if has_body(&unit.node, self.text) => true,
            _ => node_lines(&unit.node, self.text) >= STANDALONE_FLOOR,
        }
    }

    /// Whether a file has declarations to cut out of it.
    fn has_units(&self, node: &Node) -> bool {
        let mut cursor = node.walk();
        let children: Vec<Node> = node.named_children(&mut cursor).collect();
        children
            .into_iter()
            .filter_map(|child| self.unit(child, None))
            .any(|unit| self.carves(&unit) || self.stands_alone(&unit))
    }

    /// A container is cut up when one of its members is a function with a body,
    /// or a container that is itself cut up, and that member starts on a line
    /// below the container's first.
    fn carves(&self, unit: &Unit) -> bool {
        if !unit.symbol.is_container() || self.is_bottom(&members_parent(&unit.node)) {
            return false;
        }
        let mut cursor = members_parent(&unit.node).walk();
        let members: Vec<Node> = members_parent(&unit.node)
            .named_children(&mut cursor)
            .collect();
        members
            .into_iter()
            .filter_map(|member| self.unit(member, Some(&unit.symbol)))
            .find(|u| match u.symbol.is_container() {
                true => self.carves(u),
                false => u.symbol.kind == "fn" && has_body(&u.node, self.text),
            })
            .is_some_and(|u| u.node.start_position().row > unit.node.start_position().row)
    }

    fn walk_children(&mut self, node: Node, scope: Option<&Symbol>, mut opening: Option<Opening>) {
        let mut cursor = node.walk();
        let children: Vec<Node> = node.named_children(&mut cursor).collect();
        if children.is_empty() || node.is_error() {
            self.push_windows(&node, scope);
            return;
        }

        let splits = scope.is_none_or(Symbol::is_container);
        let mut group: Vec<Node> = Vec::new();
        let mut lines = 0usize;
        // A file-scoped namespace, `namespace App.Models;`, names what follows it.
        let mut running: Option<Symbol> = None;
        for (at, child) in children.iter().copied().enumerate() {
            let outer = scope;
            let scope = running.as_ref().or(scope);
            // A later file-scoped namespace replaces the one before it.
            if symbol::is_file_scoped_namespace(&child)
                && let Some(namespace) = self.declared(&child, outer)
            {
                // What came before it is still under the namespace it replaces.
                if running.is_some() {
                    self.flush(&mut group, &mut opening, scope, Some(&child));
                }
                group.push(child);
                self.flush(&mut group, &mut opening, outer, children.get(at + 1));
                lines = 0;
                running = Some(namespace);
                continue;
            }
            let child_lines = node_lines(&child, self.text);
            if splits && let Some(unit) = self.unit(child, scope) {
                let carves = self.carves(&unit);
                let lead = self.lead_in(&children[0], &children[..at], &child);
                let begin = lead.unwrap_or(child);
                let size = last_row(&child, self.text) - begin.start_position().row + 1;
                if carves || (size <= self.max_lines && self.stands_alone(&unit)) {
                    while group
                        .last()
                        .is_some_and(|n| n.start_byte() >= begin.start_byte())
                    {
                        group.pop();
                    }
                    let begin_row = begin.start_position().row;
                    let joins = !carves
                        && match (group.first().zip(group.last()), opening.as_ref()) {
                            (Some((first, last)), open) => {
                                let from = open.map_or(first, |o| &o.start).start_position().row;
                                let end = last_row(last, self.text);
                                end - from < FRAGMENT_LINES && begin_row - end <= FRAGMENT_LINES
                            }
                            (None, Some(open)) => {
                                begin_row - open.start.start_position().row <= FRAGMENT_LINES
                            }
                            (None, None) => false,
                        };
                    let detached = joins
                        && opening.is_none()
                        && group.iter().all(is_lead)
                        && group
                            .last()
                            .is_some_and(|l| begin_row - last_row(l, self.text) > 1)
                        && self.extend_last(&group, scope);
                    if detached {
                        group.clear();
                    }
                    let (start, joined) = match joins && !detached {
                        true => {
                            let start = group.first().copied().unwrap_or(begin);
                            group.clear();
                            (start, opening.take())
                        }
                        false => {
                            self.flush(&mut group, &mut opening, scope, Some(&begin));
                            (begin, None)
                        }
                    };
                    lines = 0;
                    if carves {
                        let inner = unit.symbol.clone();
                        let parent = members_parent(&unit.node);
                        let open = Opening { start: begin, unit };
                        self.walk_children(parent, Some(&inner), Some(open));
                    } else {
                        let symbol = Some(unit.symbol.clone());
                        let open = joined.as_ref().map(|o| (o, true));
                        self.push(&start, &child, scope, open, symbol);
                    }
                    continue;
                }
            }
            if child_lines > self.max_lines {
                // A fragment that declares something is a record of its own: as a prefix its
                // declaration would be lost when the prefix is not taken up.
                let prefix =
                    self.is_fragment(&group) && opening.is_none() && !self.declares(&group, scope);
                match prefix {
                    true => {
                        self.prefix = self.prefix.or(group
                            .first()
                            .map(|n| (n.start_byte(), n.start_position().row)));
                        group.clear();
                    }
                    false => self.flush(&mut group, &mut opening, scope, Some(&child)),
                }
                lines = 0;
                self.walk(child, scope);
            } else if lines + child_lines > self.max_lines {
                let lead = group
                    .first()
                    .and_then(|s| self.lead_in(s, &children[..at], &child));
                let keep = match lead {
                    Some(first) => group
                        .iter()
                        .position(|n| n.start_byte() >= first.start_byte())
                        .unwrap_or(group.len()),
                    None => group.len(),
                };
                let rest = group.split_off(keep);
                self.flush(
                    &mut group,
                    &mut opening,
                    scope,
                    rest.first().or(Some(&child)),
                );
                group = rest;
                group.push(child);
                lines = last_row(&child, self.text) - group[0].start_position().row + 1;
            } else {
                group.push(child);
                lines += child_lines;
            }
        }
        let scope = running.as_ref().or(scope);
        self.flush(&mut group, &mut opening, scope, None);
    }

    /// Whether any of the nodes declares something.
    fn declares(&self, group: &[Node], scope: Option<&Symbol>) -> bool {
        let mut found = Vec::new();
        for node in group {
            self.declarations_within(*node, scope, &mut found);
        }
        !found.is_empty()
    }

    /// Whether the nodes grouped so far are too few lines to be a record.
    fn is_fragment(&self, group: &[Node]) -> bool {
        group
            .first()
            .zip(group.last())
            .is_some_and(|(first, last)| {
                last_row(last, self.text) - first.start_position().row < FRAGMENT_LINES
            })
    }

    /// The nodes grouped so far become one record, and so does the opening of a
    /// container when nothing was grouped after it, up to `next`. A few lines
    /// left over at the end of a block join the record before them.
    fn flush(
        &mut self,
        group: &mut Vec<Node>,
        opening: &mut Option<Opening>,
        scope: Option<&Symbol>,
        next: Option<&Node>,
    ) {
        let open = opening.take();
        if next.is_none()
            && open.is_none()
            && self.is_fragment(group)
            && self.extend_last(group, scope)
        {
            group.clear();
            return;
        }
        match (group.first().zip(group.last()), open) {
            (Some((first, last)), open) => {
                self.push(first, last, scope, open.as_ref().map(|o| (o, false)), None);
            }
            (None, Some(open)) => {
                let Some(next) = next else { return };
                let from = line_start(self.text, open.start.start_byte());
                let to = line_start(self.text, next.start_byte());
                let body = self.text[from..to.max(from)].trim_end();
                if body.trim().is_empty() {
                    return;
                }
                let start_row = open.start.start_position().row;
                self.out.push(Chunk {
                    start_line: start_row + 1,
                    end_line: start_row + body.lines().count(),
                    text: body.to_string(),
                    declarations: self.opened(&open.unit),
                    symbol: Some(open.unit.symbol),
                });
            }
            (None, None) => {}
        }
        group.clear();
    }

    /// Adds `group` to the record cut just before it, when that ends within a
    /// line or two of it.
    fn extend_last(&mut self, group: &[Node], scope: Option<&Symbol>) -> bool {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            return false;
        };
        let Some((from, row)) = self.last else {
            return false;
        };
        if first.start_byte() < from || first.start_position().row > row + FRAGMENT_LINES + 1 {
            return false;
        }
        let mut declarations = Vec::new();
        for node in group {
            self.declarations_within(*node, scope, &mut declarations);
        }
        let text = self.text[from..last.end_byte()].to_string();
        let end_line = last_row(last, self.text) + 1;
        let Some(chunk) = self.out.last_mut() else {
            return false;
        };
        chunk.text = text;
        chunk.end_line = end_line;
        chunk.declarations.append(&mut declarations);
        self.last = Some((from, end_line - 1));
        true
    }

    /// A container that is cut up and what its head declares before its members, as in Kotlin's
    /// `class Job(val id: Int) {`.
    fn opened(&self, unit: &Unit) -> Vec<Declaration> {
        let mut declarations = vec![self.whole(unit)];
        let members = members_parent(&unit.node);
        if members.id() != unit.node.id() {
            let mut cursor = unit.node.walk();
            for child in unit.node.named_children(&mut cursor) {
                if child.id() != members.id() {
                    self.declarations_within(child, Some(&unit.symbol), &mut declarations);
                }
            }
        }
        declarations
    }

    fn whole(&self, unit: &Unit) -> Declaration {
        Declaration {
            symbol: unit.symbol.clone(),
            start_line: crate::symbol::declaration_row(&unit.node) + 1,
            end_line: last_row(&unit.node, self.text) + 1,
        }
    }

    /// The comments and attributes right above `next`, back to `start` at most,
    /// that open a chunk with it within the size limit: the first of them.
    /// `before` holds the named siblings above `next`, in order. A
    /// doc comment or a `#[test]` belongs with the declaration below it, not at
    /// the end of the chunk before. One after code on the same line, or with a
    /// blank line below it, is about something else.
    fn lead_in<'t>(
        &self,
        start: &Node<'t>,
        before: &[Node<'t>],
        next: &Node<'t>,
    ) -> Option<Node<'t>> {
        if is_lead(next) {
            return None;
        }
        let end = last_row(next, self.text);
        let mut first = None;
        let mut below = *next;
        for (at, &node) in before.iter().enumerate().rev() {
            let trailing = || {
                at.checked_sub(1)
                    .is_some_and(|i| last_row(&before[i], self.text) == node.start_position().row)
            };
            if !is_lead(&node)
                || trailing()
                || node.start_byte() < start.start_byte()
                || last_row(&node, self.text) + 1 < below.start_position().row
                || end - node.start_position().row + 1 > self.max_lines
            {
                break;
            }
            first = Some(node);
            below = node;
        }
        first
    }

    /// A chunk grouping several small declarations is named after the first of
    /// them, not the enclosing block (which would label every test `mod tests`).
    /// A record that opens a container starts where the container does and
    /// lists it first among its declarations. It is named after the container,
    /// unless it joins the first member's record (`true`), which keeps the
    /// member's name. A declaration's own record is given its symbol, so a
    /// constant joined to it does not name it.
    fn push(
        &mut self,
        start: &Node,
        end: &Node,
        enclosing: Option<&Symbol>,
        opening: Option<(&Opening, bool)>,
        named: Option<Symbol>,
    ) {
        let from = opening.map_or(*start, |(o, _)| o.start);
        // A header of at most FRAGMENT_LINES lines may take a record a little past
        // the window, but not a header left over from far above, which would make a
        // record much longer than a window. Its lines are then covered by `fill_gaps`.
        let (from_byte, from_row) = match self.prefix.take() {
            Some((byte, row))
                if opening.is_none()
                    && last_row(end, self.text) + 1 - row <= self.max_lines + FRAGMENT_LINES =>
            {
                (byte, row)
            }
            _ => (from.start_byte(), from.start_position().row),
        };
        let body = &self.text[line_start(self.text, from_byte)..end.end_byte()];
        if body.trim().is_empty() {
            return;
        }
        self.last = Some((line_start(self.text, from_byte), last_row(end, self.text)));
        let mut declarations = Vec::new();
        if let Some((open, _)) = opening {
            declarations = self.opened(&open.unit);
        }
        for current in siblings_through(start, end.start_byte()) {
            self.declarations_within(current, enclosing, &mut declarations);
        }
        let named = match opening {
            Some((open, false)) => Some(open.unit.symbol.clone()),
            _ => named.or_else(|| self.first_declaration(start, end, enclosing)),
        };
        self.out.push(Chunk {
            start_line: from_row + 1,
            end_line: last_row(end, self.text) + 1,
            text: body.to_string(),
            symbol: named.or_else(|| enclosing.cloned()),
            declarations,
        });
    }

    fn declarations_within(
        &self,
        node: Node,
        enclosing: Option<&Symbol>,
        out: &mut Vec<Declaration>,
    ) {
        if !self.holds_declaration(&node) {
            return;
        }
        let declared = self.declared(&node, enclosing);
        if let Some(symbol) = &declared {
            out.extend(self.declarations_of(&node, symbol, enclosing));
        }
        let scope = scope_below(&node, declared.as_ref(), enclosing);
        if node.child_count() == 0 || self.is_bottom(&node) {
            return;
        }
        // A file-scoped namespace, `namespace App;`, names what follows it.
        let mut running: Option<Symbol> = None;
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            let namespace_node = symbol::is_file_scoped_namespace(&child);
            let inside = match namespace_node {
                true => scope,
                false => running.as_ref().or(scope),
            };
            self.declarations_within(child, inside, out);
            if namespace_node && let Some(namespace) = self.declared(&child, inside) {
                running = Some(namespace);
            }
        }
    }

    /// Attributes, decorators, export wrappers and imports can sit before the
    /// declaration a chunk is about, so this scans forward and downward rather
    /// than asking only the first node.
    fn first_declaration(
        &self,
        start: &Node,
        end: &Node,
        enclosing: Option<&Symbol>,
    ) -> Option<Symbol> {
        self.declaration_within(start, enclosing).or_else(|| {
            siblings_through(start, end.end_byte())
                .iter()
                .skip(1)
                .find_map(|current| self.declaration_within(current, enclosing))
        })
    }

    fn declaration_within(&self, node: &Node, enclosing: Option<&Symbol>) -> Option<Symbol> {
        if !self.holds_declaration(node) {
            return None;
        }
        if let Some(found) = self.declared(node, enclosing) {
            return Some(found);
        }
        if node.child_count() == 0 || self.is_bottom(node) {
            return None;
        }
        let mut cursor = node.walk();
        node.named_children(&mut cursor)
            .find_map(|child| self.declaration_within(&child, enclosing))
    }

    /// Indexes a declaration's documentation as a record of its own. It spans the
    /// declaration, not the comment, so a hit still points at code. A function
    /// body rarely uses the words its author would use to explain it.
    fn documentation(&mut self, node: Node, enclosing: Option<&Symbol>) {
        if !self.holds_declaration(&node) {
            return;
        }
        let declared = self.declared(&node, enclosing);
        if let Some(symbol) = &declared
            && (symbol.kind == "fn" || node_lines(&node, self.text) >= STANDALONE_FLOOR)
            && let Some(prose) = self.prose_for(&node)
        {
            let start_line = node.start_position().row + 1;
            let end_line = last_row(&node, self.text) + 1;
            self.out.push(Chunk {
                start_line,
                end_line,
                text: prose,
                symbol: Some(symbol.clone()),
                declarations: vec![Declaration {
                    symbol: symbol.clone(),
                    start_line: crate::symbol::declaration_row(&node) + 1,
                    end_line,
                }],
            });
        }
        let scope = scope_below(&node, declared.as_ref(), enclosing);
        if node.child_count() == 0 || self.is_bottom(&node) {
            return;
        }
        // A file-scoped namespace, `namespace App;`, names what follows it.
        let mut running: Option<Symbol> = None;
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            let namespace_node = symbol::is_file_scoped_namespace(&child);
            let inside = match namespace_node {
                true => scope.cloned(),
                false => running.clone().or_else(|| scope.cloned()),
            };
            self.documentation(child, inside.as_ref());
            if namespace_node && let Some(namespace) = self.declared(&child, inside.as_ref()) {
                running = Some(namespace);
            }
        }
    }

    fn prose_for(&self, node: &Node) -> Option<String> {
        let raw = comment_above(node, self.text).or_else(|| leading_string(node, self.text))?;
        let prose = as_prose(&raw);
        (!prose.is_empty()).then_some(prose)
    }

    fn push_windows(&mut self, node: &Node, enclosing: Option<&Symbol>) {
        let (from, base) = self
            .prefix
            .take()
            .unwrap_or((node.start_byte(), node.start_position().row));
        let slice = &self.text[line_start(self.text, from)..node.end_byte()];
        for c in chunk_file(slice, self.max_lines, self.overlap) {
            self.out.push(Chunk {
                start_line: base + c.start_line,
                end_line: base + c.end_line,
                text: c.text,
                symbol: enclosing.cloned(),
                declarations: Vec::new(),
            });
        }
    }
}

/// `start` and the named siblings after it that begin at or before `last_byte`,
/// read with one cursor. Asking a node for the one after it looks for the node
/// from its parent down again, so stepping from sibling to sibling can cost the
/// square of their number, and a file can hold twenty thousand comment lines
/// side by side.
fn siblings_through<'t>(start: &Node<'t>, last_byte: usize) -> Vec<Node<'t>> {
    let mut out = vec![*start];
    if start.start_byte() >= last_byte {
        return out;
    }
    let Some(parent) = start.parent() else {
        return out;
    };
    let mut cursor = parent.walk();
    // Straight to `start`: a record in the middle of a long file does not pay
    // for the nodes before it.
    let mut found = cursor
        .goto_first_child_for_byte(start.start_byte())
        .is_some();
    while found && cursor.node().start_byte() <= last_byte {
        let node = cursor.node();
        if node.is_named() && node.start_byte() > start.start_byte() {
            out.push(node);
        }
        found = cursor.goto_next_sibling();
    }
    out
}

/// How many nodes above a declaration are read one by one before its comment is
/// taken for a long run and gathered in one pass.
const NEAR_COMMENTS: usize = 32;

/// Gathers the doc comment in front of a node by walking backwards. A comment
/// separated by a blank line (licence header, section divider) is not one.
fn comment_above(node: &Node, text: &str) -> Option<String> {
    let mut lines: Vec<&str> = Vec::new();
    let first = past_prefixes(node, text);
    let mut below = first;
    let mut read = 0;
    while let Some(previous) = below.prev_named_sibling() {
        if read == NEAR_COMMENTS {
            return long_comment_above(&first, text);
        }
        read += 1;
        if previous.end_position().row + 1 < below.start_position().row {
            break;
        }
        if is_prefix(previous.kind()) {
            below = previous;
            continue;
        }
        let Some(comment) = doc_comment(&previous, text) else {
            break;
        };
        lines.push(comment);
        below = previous;
    }
    (!lines.is_empty()).then(|| {
        lines.reverse();
        lines.join("\n")
    })
}

/// [`comment_above`] for a run of any length. The nodes above are read forwards,
/// once, as asking a node for the one before it can walk all of those before it,
/// which over a run of thousands of comment lines costs the square of their
/// number.
fn long_comment_above(below: &Node, text: &str) -> Option<String> {
    let parent = below.parent()?;
    let mut lines: Vec<&str> = Vec::new();
    let mut last_row = None;
    let mut cursor = parent.walk();
    for sibling in parent.named_children(&mut cursor) {
        if sibling.id() == below.id() || sibling.start_byte() >= below.end_byte() {
            break;
        }
        // A gap of a blank line or more starts the run again.
        if last_row.is_some_and(|row: usize| row + 1 < sibling.start_position().row) {
            lines.clear();
        }
        last_row = Some(sibling.end_position().row);
        if is_prefix(sibling.kind()) {
            continue;
        }
        match doc_comment(&sibling, text) {
            Some(comment) => lines.push(comment),
            None => lines.clear(),
        }
    }
    // Only a run that reaches the node itself is its documentation.
    if last_row.is_some_and(|row| row + 1 < below.start_position().row) {
        lines.clear();
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Whether a node of this kind may stand between a declaration and its comment.
fn is_prefix(kind: &str) -> bool {
    kind.contains("attribute") || kind.contains("decorator") || kind.contains("modifier")
}

/// The text of a comment that can document what follows it.
fn doc_comment<'t>(node: &Node, text: &'t str) -> Option<&'t str> {
    let comment = &text[node.start_byte()..node.end_byte()];
    (node.kind().contains("comment") && !is_file_pragma(comment, node.start_position().row))
        .then_some(comment)
}

/// A line at the top of a file that tells a tool how to read it, and says
/// nothing about the declaration below: an interpreter line, an encoding
/// cookie, a Ruby magic comment, `@ts-check`, an `eslint-disable` or an editor
/// modeline.
fn is_file_pragma(comment: &str, row: usize) -> bool {
    if row > 2 {
        return false;
    }
    let line = comment.lines().next().unwrap_or("");
    let body = line
        .trim()
        .trim_start_matches(['/', '*', '#', ' ', '\t'])
        .trim_end_matches(['*', '/', ' ']);
    let hash = line.trim_start().starts_with('#');
    let slash = line.trim_start().starts_with('/');
    let is_coding = body.split_once("coding").is_some_and(|(before, rest)| {
        rest.starts_with([':', '=']) && !before.ends_with(|c: char| c.is_alphanumeric())
    });
    let starts = |markers: &[&str]| markers.iter().any(|m| body.starts_with(m));
    (row == 0 && line.starts_with("#!"))
        || (hash
            && (is_coding
                || starts(&[
                    "frozen_string_literal:",
                    "encoding:",
                    "warn_indent:",
                    "shareable_constant_value:",
                ])))
        || (slash && starts(&["@ts-check", "@ts-nocheck", "eslint-disable"]))
        || body.contains("-*-")
        || starts(&["vim:", "vi:", "ex:"])
}

/// `export`, `public` and similar wrap a declaration on the same line, so the
/// comment sits beside the wrapper. Climbs only through wrappers that start on
/// that line, which keeps it from reaching the file node. A wrapper may end in
/// a semicolon, as `const load = () => {};` wraps the declarator `load`, but
/// in `let a = f, b = g;` the comment is not about `b`, so a node that follows
/// another of its kind stays where it is.
fn past_prefixes<'tree>(node: &Node<'tree>, text: &str) -> Node<'tree> {
    let mut current = *node;
    while let Some(parent) = current.parent() {
        let tail = &text[current.end_byte()..parent.end_byte()];
        let same_row = parent.start_position().row == current.start_position().row;
        if !same_row
            || !matches!(tail, "" | ";")
            || current
                .prev_named_sibling()
                .is_some_and(|previous| previous.kind() == current.kind())
        {
            break;
        }
        current = parent;
    }
    current
}

/// Python and similar languages put the docstring first in the body, where the
/// comment search does not look. Only a string that is a statement of its own
/// is one: a Ruby or PHP method that starts by returning a string is not.
fn leading_string(node: &Node, text: &str) -> Option<String> {
    let body = node.child_by_field_name("body")?;
    let mut cursor = body.walk();
    let first = body.named_children(&mut cursor).next()?;
    if first.kind() != "expression_statement" {
        return None;
    }
    let mut inner = first.walk();
    let string = first
        .named_children(&mut inner)
        .next()
        .filter(|n| n.kind().contains("string"))?;
    Some(text[string.start_byte()..string.end_byte()].to_string())
}

/// Strips comment and string markers and joins the lines into one run of prose.
fn as_prose(raw: &str) -> String {
    let mut out = String::new();
    for line in raw.lines() {
        let cleaned = line
            .trim()
            .trim_start_matches(['/', '*', '#', '!', '"', '\'', '-'])
            .trim_end_matches(['/', '*', '"', '\''])
            .trim();
        if cleaned.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(cleaned);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Thousands of `import(` with no `)` after them are read in time linear in the text: each
    /// one used to look for a `)` to the end of the file.
    #[test]
    fn unfinished_import_calls_are_renamed_in_linear_time() {
        let started = std::time::Instant::now();
        assert_eq!(rename_import_types(&"import(".repeat(400_000)), None);
        assert_eq!(rename_import_types(&"import(\n".repeat(400_000)), None);
        assert!(started.elapsed().as_secs() < 3, "{:?}", started.elapsed());
        assert_eq!(
            rename_import_types("a: import(\"x\").T; import(f(1)).g; b: import('y').U").as_deref(),
            Some("a: I__________.T; import(f(1)).g; b: I__________.U")
        );
    }
    use std::path::Path;

    fn chunk_source(file: &str, src: &str, max: usize) -> Vec<Chunk> {
        let spec = crate::lang::detect(Path::new(file)).unwrap();
        chunk(src, &spec, max, 4).unwrap()
    }

    fn chunk_rust(src: &str, max: usize) -> Vec<Chunk> {
        chunk_source("x.rs", src, max)
    }

    fn labels(chunks: &[Chunk]) -> Vec<String> {
        chunks
            .iter()
            .filter_map(|c| c.symbol.as_ref().map(Symbol::label))
            .collect()
    }

    #[test]
    fn small_file_without_declarations_to_cut_out_is_a_single_chunk() {
        let src = "const A: u8 = 1;\nconst B: u8 = 2;\n";
        let chunks = chunk_rust(src, 40);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].start_line, 1);
    }

    fn make_fn(name: &str, body_lines: usize, value: u32) -> String {
        let mut s = format!("fn {name}() {{\n");
        for _ in 0..body_lines {
            s.push_str(&format!("    let _ = {value};\n"));
        }
        s.push_str("}\n");
        s
    }

    #[test]
    fn splits_on_function_boundaries_when_over_budget() {
        let mut src = make_fn("first", 12, 1);
        src.push('\n');
        src.push_str(&make_fn("second", 12, 2));

        let chunks = chunk_rust(&src, 20);
        assert!(chunks.len() >= 2);
        assert!(chunks.iter().any(|c| c.text.contains("fn first")));
        assert!(chunks.iter().any(|c| c.text.contains("fn second")));
    }

    #[test]
    fn a_doc_comment_and_attribute_stay_with_the_function_below() {
        let mut src = String::new();
        for (name, value) in [("first", 1), ("second", 2), ("third", 3)] {
            src.push_str(&format!("/// Opens the {name} door.\n#[inline]\n"));
            src.push_str(&make_fn(name, 12, value));
        }
        let chunks = chunk_rust(&src, 20);
        for chunk in chunks.iter().filter(|c| c.text.contains("let _")) {
            let first = chunk.text.lines().next().unwrap();
            assert!(first.starts_with("/// Opens"), "{}", chunk.text);
            let last = chunk.text.trim_end().lines().last().unwrap();
            assert_eq!(last, "}", "{}", chunk.text);
        }
        let starts: Vec<usize> = chunks
            .iter()
            .filter(|c| c.text.contains("let _"))
            .map(|c| c.start_line)
            .collect();
        assert_eq!(starts, [1, 17, 33]);
    }

    #[test]
    fn a_comment_after_code_or_a_blank_line_stays_where_it_is() {
        let mut src = make_fn("first", 12, 1);
        src.push_str("const LIMIT: u32 = 3; // about LIMIT\n");
        src.push_str(&make_fn("second", 12, 2));
        src.push_str("// about the file\n\n");
        src.push_str(&make_fn("third", 12, 3));
        let chunks = chunk_rust(&src, 20);
        let holding = |needle: &str| chunks.iter().find(|c| c.text.contains(needle)).unwrap();
        assert!(holding("about LIMIT").text.contains("const LIMIT"));
        assert!(!holding("about the file").text.contains("fn third"));
        assert!(holding("fn third").text.starts_with("fn third"));
    }

    #[test]
    fn each_function_chunk_names_its_declaration() {
        let mut src = make_fn("first", 12, 1);
        src.push_str(&make_fn("second", 12, 2));
        let chunks = chunk_rust(&src, 20);
        assert!(labels(&chunks).contains(&"fn first".to_string()));
        assert!(labels(&chunks).contains(&"fn second".to_string()));
    }

    #[test]
    fn methods_are_qualified_by_their_type() {
        let mut src = String::from("struct Searcher;\nimpl Searcher {\n");
        src.push_str(&make_fn("query_scoped", 12, 1));
        src.push_str(&make_fn("refresh", 12, 2));
        src.push_str("}\n");

        let chunks = chunk_rust(&src, 20);
        let found = labels(&chunks);
        assert!(
            found.contains(&"fn Searcher::query_scoped".to_string()),
            "got {found:?}"
        );
        assert!(found.contains(&"fn Searcher::refresh".to_string()));
    }

    /// A function larger than the budget is cut into pieces, and each piece
    /// keeps the function's name.
    #[test]
    fn oversized_function_passes_its_name_to_every_fragment() {
        let src = make_fn("enormous", 200, 7);
        let chunks = chunk_rust(&src, 20);
        assert!(chunks.len() > 2);
        for c in &chunks {
            assert_eq!(
                c.symbol.as_ref().map(Symbol::label),
                Some("fn enormous".to_string()),
                "fragment at {}-{} lost its symbol",
                c.start_line,
                c.end_line
            );
        }
    }

    #[test]
    fn names_declarations_across_languages() {
        let cases = [
            ("m.py", "def first():\n    return 1\n", "fn first"),
            ("c.py", "class Thing:\n    pass\n", "class Thing"),
            (
                "g.go",
                "package main\nfunc first() int { return 1 }\n",
                "fn first",
            ),
            (
                "t.ts",
                "export class Store {\n  load() { return 1 }\n}\n",
                "class Store",
            ),
            (
                "j.java",
                "class Box { int size() { return 1; } }\n",
                "class Box",
            ),
            ("r.rb", "def compute\n  1\nend\n", "fn compute"),
            ("s.sh", "foo() {\n  echo hi\n}\n", "fn foo"),
            ("n.c", "int add(int a, int b) { return a + b; }\n", "fn add"),
            (
                "p.php",
                "<?php\nfunction render($x) { return $x; }\n",
                "fn render",
            ),
            (
                "h.cpp",
                "class Buffer { public: int size() { return 1; } };\n",
                "class Buffer",
            ),
            (
                "d.cs",
                "class Bag { int Count() { return 1; } }\n",
                "class Bag",
            ),
            (
                "k.kt",
                "class Holder {\n    fun load(): Int = 1\n}\n",
                "class Holder",
            ),
            (
                "a.scala",
                "class Repo {\n  def load(): Int = 1\n}\n",
                "class Repo",
            ),
        ];
        for (file, src, expected) in cases {
            let chunks = chunk_source(file, src, 40);
            let declared: Vec<String> = chunks
                .iter()
                .flat_map(|c| c.declarations.iter().map(|d| d.symbol.label()))
                .chain(labels(&chunks))
                .collect();
            assert!(
                declared.iter().any(|l| l == expected),
                "{file}: expected {expected:?}, got {declared:?}"
            );
        }
    }

    #[test]
    fn names_functions_bound_to_a_name() {
        let cases = [
            (
                "a.js",
                "const load = (path) => {\n  return path;\n};\n",
                "fn load",
            ),
            ("b.js", "export const run = async () => {}\n", "fn run"),
            ("c.js", "const parse = function (text) {}\n", "fn parse"),
            ("d.mjs", "const ids = function* () {}\n", "fn ids"),
            (
                "e.js",
                "class Store {\n  handle = () => {}\n}\n",
                "fn Store::handle",
            ),
            (
                "f.ts",
                "export const render = (rows: Row[]): string => rows.join()\n",
                "fn render",
            ),
            (
                "g.ts",
                "class Store {\n  private handle = (): void => {}\n}\n",
                "fn Store::handle",
            ),
            ("h.tsx", "export const App = () => <div />;\n", "fn App"),
            (
                "i.js",
                "class Store {\n  'quoted'() {}\n}\n",
                "fn Store::quoted",
            ),
            ("j.js", "class Store {\n  42() {}\n}\n", "fn Store::42"),
            (
                "k.js",
                "class Store {\n  'on-click' = () => {}\n}\n",
                "fn Store::on-click",
            ),
            (
                "l.ts",
                "class Store {\n  static 'make'(): void {}\n}\n",
                "fn Store::make",
            ),
        ];
        for (file, src, expected) in cases {
            let chunks = chunk_source(file, src, 1);
            assert!(
                labels(&chunks).iter().any(|l| l == expected),
                "{file}: expected {expected:?}, got {:?}",
                labels(&chunks)
            );
        }
    }

    #[test]
    fn a_variable_or_field_holding_a_value_is_not_a_declaration() {
        let cases = [
            ("a.js", "const limit = 5;\nlet { a, b } = () => {};\n"),
            ("b.js", "const rows = items.map((item) => item.id);\n"),
            ("c.ts", "class Store {\n  count: number = 0\n}\n"),
            ("d.js", "class Store {\n  count = 0\n}\n"),
            (
                "e.js",
                "class Store {\n  load() {\n    const done = () => {};\n  }\n}\n",
            ),
        ];
        for (file, src) in cases {
            let found = labels(&chunk_source(file, src, 1));
            assert!(
                found
                    .iter()
                    .all(|l| l == "class Store" || l == "fn Store::load"),
                "{file}: got {found:?}"
            );
        }
    }

    /// Every declaration of a file's chunks as its label and lines, once each.
    fn declared_lines(file: &str, src: &str) -> Vec<(String, usize, usize)> {
        let mut found: Vec<(String, usize, usize)> = chunk_source(file, src, 200)
            .iter()
            .flat_map(|c| {
                c.declarations
                    .iter()
                    .map(|d| (d.symbol.label(), d.start_line, d.end_line))
            })
            .collect();
        found.sort();
        found.dedup();
        found
    }

    #[test]
    fn a_function_bound_in_a_namespace_or_a_top_level_block_is_declared() {
        let ts = "export namespace Text {\n  export const parse = (s: string) => s;\n  const trim = () => {};\n}\nif (server) {\n  const register = () => {};\n}\nfunction f() {\n  if (a) {\n    const inner = () => {};\n  }\n}\n";
        assert_eq!(
            declared_lines("a.ts", ts),
            [
                ("fn Text::parse".to_string(), 2, 2),
                ("fn Text::trim".to_string(), 3, 3),
                ("fn f".to_string(), 8, 12),
                ("fn register".to_string(), 6, 6),
                ("mod Text".to_string(), 1, 4),
            ]
        );
    }

    #[test]
    fn an_ambient_module_named_by_a_string_does_not_qualify_what_it_holds() {
        let ts = "declare module \"express\" {\n  interface Request {}\n}\n";
        assert_eq!(
            declared_lines("a.ts", ts),
            [("interface Request".to_string(), 2, 2)]
        );
    }

    #[test]
    fn a_java_annotation_type_starts_at_its_keyword_past_its_annotations() {
        let java = "@Deprecated\npublic @interface Marker {\n    int value();\n}\n\n@Retention\n@interface Other {}\n";
        assert_eq!(
            declared_lines("Ann.java", java),
            [
                ("fn Marker::value".to_string(), 3, 3),
                ("type Marker".to_string(), 2, 4),
                ("type Other".to_string(), 7, 7),
            ]
        );
    }

    #[test]
    fn a_documented_declaration_after_a_file_scoped_namespace_is_named_under_it() {
        let cs = "namespace X;\n\npublic class C\n{\n    /// <summary>n</summary>\n    void N() { One(); }\n}\n";
        assert_eq!(
            declared_lines("C.cs", cs),
            [
                ("class X::C".to_string(), 3, 7),
                ("fn X::C::N".to_string(), 6, 6),
                ("mod X".to_string(), 1, 1),
            ]
        );
        let php =
            "<?php\nnamespace App;\n\nclass P {\n    /** n */\n    function n() { one(); }\n}\n";
        assert_eq!(
            declared_lines("P.php", php),
            [
                ("class App::P".to_string(), 4, 7),
                ("fn App::P::n".to_string(), 6, 6),
                ("mod App".to_string(), 2, 2),
            ]
        );
        let two = "<?php\nnamespace A;\nclass P {}\nnamespace B;\nclass Q {\n    /** n */\n    function n() { one(); }\n}\n";
        let found = declared_lines("Q.php", two);
        assert!(
            found.contains(&("class B::Q".to_string(), 5, 8)),
            "{found:?}"
        );
    }

    #[test]
    fn a_documented_declaration_starts_at_its_own_line_past_its_annotations() {
        let java = "/** Doc. */\n@Service\npublic class Store {\n    /** Loads. */\n    @Override\n    public void load() {}\n}\n";
        assert_eq!(
            declared_lines("Store.java", java),
            [
                ("class Store".to_string(), 3, 7),
                ("fn Store::load".to_string(), 6, 6),
            ]
        );
    }

    #[test]
    fn a_comment_after_an_annotation_does_not_become_the_first_line_of_a_declaration() {
        let java = "@SuppressWarnings(\"serial\") // same version only\npublic class Store {\n    @Override // Reporter\n    /* kept */\n    public void load() {}\n}\n";
        assert_eq!(
            declared_lines("Store.java", java),
            [
                ("class Store".to_string(), 2, 6),
                ("fn Store::load".to_string(), 5, 5),
            ]
        );
        let csharp = "[Serializable] // old\npublic class Store\n{\n}\n";
        assert_eq!(
            declared_lines("Store.cs", csharp),
            [("class Store".to_string(), 2, 4)]
        );
    }

    #[test]
    fn a_declaration_starts_at_its_own_line_past_its_annotations_in_every_grammar() {
        let java = "@Service\n@Deprecated\npublic class Store {\n    @Override\n    public void load() {}\n}\n";
        assert_eq!(
            declared_lines("Store.java", java),
            [
                ("class Store".to_string(), 3, 6),
                ("fn Store::load".to_string(), 5, 5),
            ]
        );
        let kotlin = "@Service\nclass Store {\n    @Override\n    fun load() {}\n}\n";
        assert_eq!(
            declared_lines("Store.kt", kotlin),
            [
                ("class Store".to_string(), 2, 5),
                ("fn Store::load".to_string(), 4, 4),
            ]
        );
        let csharp =
            "[Serializable]\npublic class Store\n{\n    [Obsolete]\n    public void Load() {}\n}\n";
        assert_eq!(
            declared_lines("Store.cs", csharp),
            [
                ("class Store".to_string(), 2, 6),
                ("fn Store::Load".to_string(), 5, 5),
            ]
        );
        let php = "<?php\n#[Attr]\nclass Store {\n    #[Route]\n    public function load() {}\n}\n";
        assert_eq!(
            declared_lines("Store.php", php),
            [
                ("class Store".to_string(), 3, 6),
                ("fn Store::load".to_string(), 5, 5),
            ]
        );
        let ts = "@Component({})\nclass Store {\n  @Input()\n  load(): void {}\n}\n";
        assert_eq!(
            declared_lines("Store.ts", ts),
            [
                ("class Store".to_string(), 2, 5),
                ("fn Store::load".to_string(), 4, 4),
            ]
        );
        let rust = "#[derive(Debug)]\nstruct Store;\n\n#[test]\nfn load() {}\n";
        assert_eq!(
            declared_lines("a.rs", rust),
            [
                ("fn load".to_string(), 5, 5),
                ("struct Store".to_string(), 2, 2),
            ]
        );
    }

    #[test]
    fn a_chunk_lists_every_declaration_it_holds() {
        let src = "impl Road {\n    fn preview() {}\n\n    pub fn quote_cost() -> u32 {\n        3\n    }\n}\n";
        let chunks = chunk_rust(src, 40);
        let held = |chunk: &Chunk| -> Vec<(String, usize, usize)> {
            chunk
                .declarations
                .iter()
                .map(|d| (d.symbol.label(), d.start_line, d.end_line))
                .collect()
        };
        assert_eq!(chunks.len(), 2);
        assert_eq!(
            held(&chunks[0]),
            [
                ("impl Road".to_string(), 1, 7),
                ("fn Road::preview".to_string(), 2, 2),
            ]
        );
        assert_eq!(
            held(&chunks[1]),
            [("fn Road::quote_cost".to_string(), 4, 6)]
        );
    }

    #[test]
    fn a_chunk_keeps_the_indentation_of_its_first_line() {
        let mut src = String::from("class Store:\n");
        for name in ["load", "save"] {
            src.push_str(&format!("    def {name}(self):\n"));
            for _ in 0..12 {
                src.push_str("        pass\n");
            }
        }
        let chunks = chunk_source("s.py", &src, 20);
        let save = chunks.iter().find(|c| c.text.contains("def save")).unwrap();
        assert!(save.text.starts_with("    def save"), "{:?}", save.text);
    }

    #[test]
    fn nesting_too_deep_to_walk_is_left_to_line_windows() {
        let terms: Vec<String> = (0..5_000).map(|i| format!("a{i}")).collect();
        let chain = format!("const x = {};\n", terms.join(" +\n"));
        let nested = format!("{}{}\n", "[".repeat(5_000), "]".repeat(5_000));
        for (file, src) in [("a.js", chain.as_str()), ("b.json", nested.as_str())] {
            let windows = |chunks: Vec<Chunk>| -> Vec<(usize, usize)> {
                chunks.iter().map(|c| (c.start_line, c.end_line)).collect()
            };
            let spec = crate::lang::detect(Path::new(file)).unwrap();
            assert_eq!(
                windows(chunk(src, &spec, 50, 4).unwrap()),
                windows(crate::chunk::chunk_file(src, 50, 4)),
                "{file}"
            );
        }
        let shallow = format!("const x = {}1{};\n", "[".repeat(100), "]".repeat(100));
        assert!(!chunk_source("c.js", &shallow, 50).is_empty());
    }

    /// A file that opens thousands of type arguments, elements, comments or
    /// here-documents and closes none of them takes quadratic time and memory to
    /// parse, enough that one 100 KB file leaves a repository with no index at
    /// all. Such a file is not parsed; its lines are cut into windows, as a file
    /// in a language with no grammar is.
    #[test]
    fn a_file_that_opens_thousands_of_constructs_is_not_parsed() {
        let deep = crate::lang::MAX_NESTING + 2;
        for (file, src) in [
            (
                "A.java",
                format!("class A {{\n{}\n}}\n", "List<".repeat(deep)),
            ),
            ("a.ts", format!("let x: {}\n", "Array<".repeat(deep))),
            ("a.html", format!("<html>\n{}\n", "<div>".repeat(deep))),
            ("a.html", format!("<html>\n{}\n", "<!--".repeat(deep))),
            ("a.sh", format!("#!/bin/sh\n{}", "cat <<A\n".repeat(deep))),
        ] {
            let spec = crate::lang::detect(Path::new(file)).unwrap();
            assert!(parse(&src, &spec).is_none(), "{file}");
            assert!(chunk(&src, &spec, 50, 4).is_none(), "{file}");
        }
        // The same constructs, within the limit, are read as ever.
        for (file, src) in [
            (
                "A.java",
                format!(
                    "class A {{\n  {}Integer{} m;\n  void go() {{}}\n}}\n",
                    "List<".repeat(100),
                    ">".repeat(100)
                ),
            ),
            (
                "a.html",
                format!("{}<p>hi</p>{}\n", "<div>".repeat(100), "</div>".repeat(100)),
            ),
            ("a.sh", format!("{}\n", "cat <<A\nhi\nA\n".repeat(100))),
        ] {
            let spec = crate::lang::detect(Path::new(file)).unwrap();
            assert!(parse(&src, &spec).is_some(), "{file}");
        }
        let spec = crate::lang::detect(Path::new("A.java")).unwrap();
        let src = format!(
            "class A {{\n  {}Integer{} m;\n  void go() {{}}\n}}\n",
            "List<".repeat(100),
            ">".repeat(100)
        );
        let named: Vec<String> = chunk(&src, &spec, 50, 4)
            .unwrap()
            .iter()
            .flat_map(|c| c.declarations.iter().map(|d| d.symbol.name.clone()))
            .collect();
        assert!(named.iter().any(|name| name == "A::go"), "{named:?}");
    }

    #[test]
    fn an_expression_nested_too_deep_leaves_the_rest_of_the_file_declared() {
        let deep = vec!["q()"; 5_000];
        let js = format!(
            "function before() {{}}\nconst s = {};\nclass K {{\n  a() {{}}\n  m() {{\n    return {};\n  }}\n  b() {{}}\n}}\nfunction after() {{}}\n",
            deep.join(" + "),
            deep.join(" +\n")
        );
        let names: Vec<(String, usize)> = declared_lines("a.js", &js)
            .into_iter()
            .map(|(label, start, _)| (label, start))
            .collect();
        assert_eq!(
            names,
            [
                ("class K".to_string(), 3),
                ("fn K::a".to_string(), 4),
                ("fn K::b".to_string(), 5_007),
                ("fn K::m".to_string(), 5),
                ("fn after".to_string(), 5_009),
                ("fn before".to_string(), 1),
            ]
        );
        let chained = format!(
            "x{} = function () {{}};\nfunction f() {{}}\n",
            ".y".repeat(5_000)
        );
        assert_eq!(
            declared_lines("b.js", &chained),
            [("fn f".to_string(), 2, 2), ("fn y".to_string(), 1, 1)]
        );
    }

    #[test]
    fn the_items_inside_a_rust_macro_that_wraps_items_are_declared() {
        let rs = "cfg_rt! {\n    /// Loads.\n    pub fn load() {\n        go();\n    }\n\n    cfg_net! { struct Net; }\n}\n\nimpl S {\n    cfg_io! {\n        fn m(&self) {}\n    }\n}\n\nthread_local! { static CUR: u8 = make() }\n";
        assert_eq!(
            declared_lines("a.rs", rs),
            [
                ("fn S::m".to_string(), 12, 12),
                ("fn load".to_string(), 3, 5),
                ("impl S".to_string(), 10, 14),
                ("static CUR".to_string(), 16, 16),
                ("struct Net".to_string(), 7, 7),
            ]
        );
        let spec = crate::lang::detect(Path::new("a.rs")).unwrap();
        let calls: Vec<String> = crate::calls::call_sites(rs, &spec)
            .into_iter()
            .map(|c| {
                let within = c.enclosing.map(|s| s.label()).unwrap_or_default();
                format!("{} {}:{} {within}", c.callee, c.line, c.column)
            })
            .collect();
        assert_eq!(
            calls,
            [
                "cfg_rt 1:1 ",
                "go 4:9 fn load",
                "cfg_net 7:5 ",
                "cfg_io 11:5 impl S",
                "thread_local 16:1 ",
                "make 16:34 static CUR",
            ]
        );
    }

    #[test]
    fn the_items_in_every_branch_of_a_rust_cfg_if_are_declared() {
        let rs = "cfg_if::cfg_if! {\n    if #[cfg(unix)] {\n        fn open() { a(); }\n    } else if #[cfg(windows)] {\n        fn open() { b(); }\n    } else {\n        mod other { fn open() {} }\n    }\n}\n";
        assert_eq!(
            declared_lines("a.rs", rs),
            [
                ("fn open".to_string(), 3, 3),
                ("fn open".to_string(), 5, 5),
                ("fn other::open".to_string(), 7, 7),
                ("mod other".to_string(), 7, 7),
            ]
        );
    }

    #[test]
    fn a_rust_lazy_static_is_declared_as_a_static_is() {
        let rs = "lazy_static! {\n    /// Every route.\n    pub static ref ROUTES: Map = load();\n    static ref OTHER: u8 = 1;\n}\n";
        assert_eq!(
            declared_lines("a.rs", rs),
            [
                ("static OTHER".to_string(), 4, 4),
                ("static ROUTES".to_string(), 3, 3),
            ]
        );
    }

    #[test]
    fn a_rust_bitflags_struct_is_declared_with_its_flags() {
        let rs = "bitflags! {\n    /// Modes.\n    #[derive(Clone)]\n    pub struct Mode: u32 {\n        const READ = 1;\n        #[cfg(unix)]\n        const WRITE = bit(1);\n        const _ = !0;\n    }\n    impl Other: u8 { const X = 1; }\n}\nenum Plain { A = 1 }\n";
        assert_eq!(
            declared_lines("a.rs", rs),
            [
                ("const Mode::READ".to_string(), 5, 5),
                ("const Mode::WRITE".to_string(), 7, 7),
                ("const Other::X".to_string(), 10, 10),
                ("enum Plain".to_string(), 12, 12),
                ("enum Plain::A".to_string(), 12, 12),
                ("impl Other".to_string(), 10, 10),
                ("struct Mode".to_string(), 4, 9),
            ]
        );
    }

    #[test]
    fn a_rust_proptest_function_is_declared_with_the_calls_of_its_strategies() {
        let rs = "proptest! {\n    #![proptest_config(Config::with_cases(9))]\n    #[test]\n    fn one(a in 0..9, mut b in any::<u8>()) {\n        load(a);\n    }\n\n    #[test]\n    fn two(\n        (x, y) in pair(1, 2),\n        z in 0..3,\n    ) {\n        load(x);\n    }\n}\n";
        assert_eq!(
            declared_lines("a.rs", rs),
            [("fn one".to_string(), 4, 6), ("fn two".to_string(), 9, 14)]
        );
        let spec = crate::lang::detect(Path::new("a.rs")).unwrap();
        let calls: Vec<String> = crate::calls::call_sites(rs, &spec)
            .into_iter()
            .filter(|c| c.enclosing.is_some())
            .map(|c| format!("{} {} {}", c.callee, c.line, c.enclosing.unwrap().label()))
            .collect();
        assert_eq!(
            calls,
            [
                "any 4 fn one",
                "load 5 fn one",
                "pair 10 fn two",
                "load 13 fn two",
            ]
        );
    }

    #[test]
    fn a_rust_macro_that_holds_no_items_declares_nothing() {
        for rs in [
            "fn f() { select! { fn no() {} } }\n",
            "table! { users { fn no() {} } }\n",
            "assert_impl! { fn(u8) -> u8 }\n",
            "rules! { a => { fn no() {} } }\n",
            "cfg_rt! {",
            "cfg_rt! { fn no() {}",
        ] {
            let found = declared_lines("a.rs", rs);
            assert!(found.iter().all(|(l, _, _)| l == "fn f"), "{rs}: {found:?}");
        }
    }

    #[test]
    fn a_name_that_is_only_used_is_not_a_declaration() {
        let cases = [
            (
                "a.rs",
                "fn run() {\n    let Some(x) = y else { return };\n    let v: Vec<u8> = Vec::new();\n    let c = Config { x };\n    let r: &Path = p as &Path;\n}\n",
            ),
            (
                "b.py",
                "def run(\n    timeout=0.5,\n    stream: bool = False,\n    rows: Any,\n):\n    pass\n",
            ),
            (
                "c.go",
                "package main\nfunc run() {\n    b := []byte(\"a\")\n    r := sr.(*Router)\n    var t testing.B\n}\n",
            ),
            (
                "d.ts",
                "function run(\n  m: Map<string, T>,\n  e: NodeJS.ErrnoException,\n): m is Request {\n  return true\n}\n",
            ),
        ];
        for (file, src) in cases {
            let found = labels(&chunk_source(file, src, 1));
            assert!(found.iter().all(|l| l == "fn run"), "{file}: got {found:?}");
        }
    }

    #[test]
    fn chunks_a_range_of_languages() {
        let cases = [
            (
                "m.py",
                "def first():\n    return 1\n\ndef second():\n    return 2\n",
            ),
            ("s.sh", "foo() {\n  echo hi\n}\nbar() {\n  echo bye\n}\n"),
            (
                "p.php",
                "<?php\nfunction first() { return 1; }\nfunction second() { return 2; }\n",
            ),
            (
                "g.go",
                "package main\nfunc first() int { return 1 }\nfunc second() int { return 2 }\n",
            ),
        ];
        for (file, src) in cases {
            assert!(
                !chunk_source(file, src, 40).is_empty(),
                "no chunks for {file}"
            );
        }
    }

    fn holds_prose(chunks: &[Chunk], expected: &str) -> bool {
        chunks.iter().any(|c| c.text == expected)
    }

    #[test]
    fn a_doc_comment_becomes_a_record_pointing_at_its_declaration() {
        let src = "/// Decides whether a file is text rather than binary.\nfn is_indexable() {}\n";
        let chunks = chunk_rust(src, 1);
        let doc = chunks
            .iter()
            .find(|c| c.text.starts_with("Decides"))
            .expect("no documentation chunk");
        assert_eq!(
            doc.text,
            "Decides whether a file is text rather than binary."
        );
        assert_eq!(
            doc.symbol.as_ref().map(Symbol::label),
            Some("fn is_indexable".to_string())
        );
        assert_eq!(doc.start_line, 2, "the range must point at the declaration");
    }

    #[test]
    fn an_interpreter_line_is_no_documentation_of_the_first_function() {
        let sh = "#!/bin/bash\nfoo() { bar; }\n";
        assert!(!holds_prose(&chunk_source("x.sh", sh, 1), "bin/bash"));
        let commented = "#!/bin/bash\n# Runs bar.\nfoo() { bar; }\n";
        let chunks = chunk_source("x.sh", commented, 1);
        assert!(holds_prose(&chunks, "Runs bar."));
        assert!(!holds_prose(&chunks, "bin/bash"));
    }

    #[test]
    fn a_pragma_line_at_the_top_of_a_file_is_no_documentation() {
        let cases = [
            (
                "x.py",
                "# -*- coding: utf-8 -*-\ndef f():\n    return 1\n",
                "-*- coding: utf-8 -*-",
            ),
            (
                "x.py",
                "# coding=latin-1\ndef f():\n    return 1\n",
                "coding=latin-1",
            ),
            (
                "x.rb",
                "# frozen_string_literal: true\ndef f\n  1\nend\n",
                "frozen_string_literal: true",
            ),
            (
                "x.rb",
                "# encoding: utf-8\ndef f\n  1\nend\n",
                "encoding: utf-8",
            ),
            ("x.ts", "// @ts-check\nfunction f() {}\n", "@ts-check"),
            ("x.js", "// @ts-nocheck\nfunction f() {}\n", "@ts-nocheck"),
            (
                "x.js",
                "/* eslint-disable no-console */\nfunction f() {}\n",
                "eslint-disable no-console",
            ),
            (
                "x.js",
                "// eslint-disable\nfunction f() {}\n",
                "eslint-disable",
            ),
            (
                "x.py",
                "# vim: set ts=4 sw=4:\ndef f():\n    return 1\n",
                "vim: set ts=4 sw=4:",
            ),
        ];
        for (file, src, prose) in cases {
            assert!(
                !holds_prose(&chunk_source(file, src, 1), prose),
                "{file}: {src}"
            );
        }
        let later =
            "def g():\n    return 2\n\n\n# Reads the cookie of the file.\ndef f():\n    return 1\n";
        assert!(holds_prose(
            &chunk_source("x.py", later, 1),
            "Reads the cookie of the file."
        ));
        let eslint_below = "// eslint-disable-next-line no-console\nfunction f() {}\n";
        assert!(holds_prose(
            &chunk_source("x.js", &format!("x();\n\ny();\n\nz();\n{eslint_below}"), 1),
            "eslint-disable-next-line no-console"
        ));
    }

    #[test]
    fn a_doc_comment_that_only_mentions_a_cookie_word_is_documentation() {
        let cases = [
            (
                "x.rs",
                "// Video coding: reads the frames.\nfn f() {}\n",
                "Video coding: reads the frames.",
            ),
            (
                "x.go",
                "// encoding: the bytes are UTF-8.\nfunc f() {}\n",
                "encoding: the bytes are UTF-8.",
            ),
        ];
        for (file, src, prose) in cases {
            assert!(
                holds_prose(&chunk_source(file, src, 1), prose),
                "{file}: {src}"
            );
        }
    }

    #[test]
    fn several_comment_lines_join_into_one_run_of_prose() {
        let src = "// First sentence.\n// Second sentence.\nfn thing() {}\n";
        assert!(holds_prose(
            &chunk_rust(src, 1),
            "First sentence. Second sentence."
        ));
    }

    #[test]
    fn a_comment_separated_by_a_blank_line_belongs_to_nobody() {
        let src = "// Copyright somebody.\n\nfn thing() {}\n";
        assert!(!holds_prose(&chunk_rust(src, 1), "Copyright somebody."));
    }

    /// Only the run of comment lines that reaches the declaration is its
    /// documentation, however many lines and declarations lie above it. Asking a
    /// node for the one before it walks its parent's children from the start, so
    /// the run used to be gathered in the square of its length: 20,000 lines took
    /// 6.4 s.
    #[test]
    fn the_run_of_comments_that_reaches_a_declaration_is_its_documentation() {
        let src = format!(
            "// Above another thing.\nfn other() {{}}\n\n// Licence, far above.\n\n{}// Last line of the run.\nfn thing() {{}}\n",
            "// Line of the run.\n".repeat(2_000)
        );
        let chunks = chunk_rust(&src, 1);
        assert!(holds_prose(&chunks, "Above another thing."));
        assert!(!holds_prose(&chunks, "Licence, far above."));
        let run = chunks
            .iter()
            .find(|c| c.text.starts_with("Line of the run."))
            .unwrap_or_else(|| {
                panic!(
                    "got {:?}",
                    chunks.iter().map(|c| &c.text).collect::<Vec<_>>()
                )
            });
        assert!(run.text.ends_with("Last line of the run."), "{}", run.text);
        assert_eq!(run.text.matches("Line of the run.").count(), 2_000);
    }

    /// A run is gathered one of two ways by its length, and which one must not
    /// show: the same file gives the same comment either way.
    #[test]
    fn a_comment_is_the_same_read_backwards_or_in_one_pass() {
        let src = "#!/usr/bin/env run\n// Top.\nstruct A; // beside\n// one\n#[inline]\n// two\nfn b() {}\n\n// apart\n\nfn c() {}\n// d\n// d again\n\n// e\nfn e() {}\nfn f() {}\n";
        let spec = crate::lang::detect(Path::new("a.rs")).unwrap();
        let tree = parse(src, &spec).unwrap();
        let root = tree.root_node();
        let mut cursor = root.walk();
        let mut some = 0;
        for node in root.named_children(&mut cursor) {
            let below = past_prefixes(&node, src);
            let near = comment_above(&node, src);
            some += usize::from(near.is_some());
            assert_eq!(near, long_comment_above(&below, src), "{node:?}");
        }
        assert!(some >= 3, "{some} comments");
    }

    #[test]
    fn a_python_docstring_is_found_inside_the_declaration() {
        let src = "def load(path):\n    \"\"\"Read the settings from disk.\"\"\"\n    return 1\n";
        let chunks = chunk_source("m.py", src, 1);
        assert!(
            chunks
                .iter()
                .any(|c| c.text == "Read the settings from disk."),
            "got {:?}",
            chunks.iter().map(|c| &c.text).collect::<Vec<_>>()
        );
    }

    #[test]
    fn documentation_is_found_across_comment_styles() {
        let cases = [
            (
                "t.ts",
                "/** Joins a base url and a path. */\nexport function combineURLs() {}\n",
                "Joins a base url and a path.",
            ),
            (
                "g.go",
                "// Match reports whether the request matches.\nfunc Match() bool { return true }\n",
                "Match reports whether the request matches.",
            ),
            (
                "r.rb",
                "# Computes the total.\ndef compute\n  1\nend\n",
                "Computes the total.",
            ),
            (
                "a.js",
                "/** Loads the settings. */\nexport const load = () => {};\n",
                "Loads the settings.",
            ),
            (
                "p.tsx",
                "// Renders the page.\nconst Page = () => <main />;\n",
                "Renders the page.",
            ),
            (
                "m.h",
                "// Adds two numbers.\nint add(int a, int b);\n",
                "Adds two numbers.",
            ),
        ];
        for (file, src, expected) in cases {
            let chunks = chunk_source(file, src, 1);
            assert!(
                chunks.iter().any(|c| c.text == expected),
                "{file}: expected {expected:?}, got {:?}",
                chunks.iter().map(|c| &c.text).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn a_comment_above_several_declarators_is_not_about_the_last() {
        for src in [
            "// Both handlers.\nlet open = () => {}, close = () => {};\n",
            "// Both handlers.\nlet open = () => {}, close = () => {}\n",
        ] {
            let chunks = chunk_source("a.js", src, 1);
            let close = Some("fn close".to_string());
            assert!(
                !chunks
                    .iter()
                    .any(|c| c.text == "Both handlers."
                        && c.symbol.as_ref().map(Symbol::label) == close),
                "{src:?}"
            );
        }
    }

    #[test]
    fn line_ranges_are_within_the_file() {
        let src = "fn a() {}\nfn b() {}\nfn c() {}\n";
        let chunks = chunk_rust(src, 1);
        let total = src.lines().count();
        for c in &chunks {
            assert!(c.start_line >= 1);
            assert!(c.end_line <= total);
            assert!(c.start_line <= c.end_line);
        }
    }

    /// A file ends with the newline after its last line, which its node takes
    /// in, so the end of a whole-file chunk is not the row that newline opens.
    #[test]
    fn a_whole_file_chunk_ends_on_the_last_line() {
        for (file, src) in [
            ("x.rs", "fn main() {\n    run();\n}\n"),
            ("x.py", "def main():\n    run()\n\n\n"),
            ("x.go", "package main\n\nfunc main() {}\n"),
            ("x.json", "{\n  \"k\": 1\n}\n"),
            ("x.rs", "fn main() {\n    run();\n}"),
        ] {
            let chunks = chunk_source(file, src, 40);
            let last = src.trim_end().lines().count();
            assert_eq!(
                (chunks[0].start_line, chunks.last().unwrap().end_line),
                (1, last),
                "{file}: {src:?}"
            );
        }
    }

    #[test]
    fn every_line_lands_in_a_chunk() {
        let many = |f: &dyn Fn(usize) -> String| (0..30).map(f).collect::<String>();
        let cases: Vec<(&str, String)> = vec![
            (
                "a.rs",
                many(&|n| format!("use a::b{n};\nconst X{n}: u8 = 1;\nstatic Y{n}: u8 = 2;\n")),
            ),
            (
                "a.rs",
                many(&|n| format!("fn f{n}() {{\n    let x = 1;\n}}\n;\n")),
            ),
            (
                "a.py",
                many(&|n| format!("import m{n}\nx{n} = 1\nprint(x{n})\n")),
            ),
            (
                "a.js",
                many(&|n| format!("var a{n} = 1;\nconsole.log(a{n});\nif (a{n}) {{ run(); }}\n")),
            ),
            (
                "a.ts",
                many(&|n| format!("type T{n} = number;\nlet a{n}: T{n} = 1;\nrun(a{n});\n")),
            ),
            (
                "a.go",
                format!(
                    "package main\nimport \"fmt\"\n{}",
                    many(&|n| format!("var a{n} = 1\nfunc f{n}() {{\n fmt.Println(a{n})\n}}\n"))
                ),
            ),
            (
                "a.sh",
                many(&|n| format!("A{n}=1\necho $A{n}\nif [ -z $A{n} ]; then\n  exit 1\nfi\n")),
            ),
            (
                "a.c",
                many(&|n| format!("#include <a{n}.h>\n#define X{n} 1\nint v{n} = X{n};\n")),
            ),
            (
                "a.css",
                many(&|n| format!("@import 'a{n}.css';\n.a{n} {{\n  color: red;\n}}\n")),
            ),
            (
                "a.html",
                many(&|n| format!("<!-- c{n} -->\n<div>\n  <p>t{n}</p>\n</div>\n")),
            ),
            (
                "a.json",
                format!("[\n{}0\n]\n", many(&|n| format!("  {{\"a\": {n}}},\n"))),
            ),
            (
                "a.rb",
                many(&|n| format!("require 'a{n}'\nx{n} = 1\nputs x{n}\n")),
            ),
            (
                "a.php",
                format!("<?php\n{}", many(&|n| format!("$a{n} = 1;\necho $a{n};\n"))),
            ),
            (
                "a.kt",
                format!(
                    "{}{}",
                    many(&|n| format!("import a.b{n}\n")),
                    many(&|n| format!("val x{n} = 1\nfun f{n}() = x{n}\n"))
                ),
            ),
            (
                "a.scala",
                many(&|n| format!("import a.b{n}\nval x{n} = 1\nprintln(x{n})\n")),
            ),
            (
                "build.gradle.kts",
                many(&|n| {
                    format!("println({n})\ndependencies {{\n    implementation(\"x{n}\")\n}}\n")
                }),
            ),
            (
                "a.java",
                format!("package p;\n{}", many(&|n| format!("import a.B{n};\n"))),
            ),
            ("a.cs", many(&|n| format!("using A{n};\n"))),
            (
                "a.cpp",
                many(&|n| format!("#include <a{n}>\nusing namespace n{n};\nint v{n} = 1;\n")),
            ),
        ];
        for (file, src) in cases {
            let chunks = chunk_source(file, &src, 8);
            let kept: std::collections::HashSet<&str> = chunks
                .iter()
                .flat_map(|c| c.text.lines())
                .map(|l| l.trim().trim_end_matches([',', ';']))
                .collect();
            let lost: Vec<&str> = src
                .lines()
                .map(str::trim)
                .map(|l| l.trim_end_matches([',', ';']))
                .filter(|l| l.contains(char::is_alphanumeric) && !kept.contains(l))
                .take(5)
                .collect();
            assert!(
                lost.is_empty(),
                "{file}: lost {lost:?} of {:?}",
                chunks
                    .iter()
                    .map(|c| (c.start_line, c.end_line, c.text.lines().count()))
                    .collect::<Vec<_>>()
            );
        }
    }

    /// Text the parser could not place sits in an error node, whose few named
    /// children are not all of it.
    #[test]
    fn a_stretch_the_parser_gave_up_on_is_still_cut() {
        let src: String = (0..30)
            .map(|n| format!("import a.b{n}\nval x{n} = 1\nprintln(x{n})\n"))
            .collect();
        let chunks = chunk_source("a.kt", &src, 8);
        let text: String = chunks.iter().map(|c| c.text.as_str()).collect();
        assert!(text.contains("println(x29)"));
    }
}
