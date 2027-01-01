use std::path::Path;

use bitcode::{Decode, Encode};

use crate::config::Config;

use crate::symbol::{Declaration, Symbol};

#[derive(Debug, Clone)]
pub struct Chunk {
    pub start_line: usize,
    pub end_line: usize,
    pub text: String,
    pub symbol: Option<Symbol>,
    pub declarations: Vec<Declaration>,
}

/// Changes whenever the same file and settings would give other chunks or other
/// terms for them, so an index cut by an older ripsem is cut again. A test pins
/// it to the output.
const REVISION: u32 = 172;

/// A line longer than this is cut into pieces of at most this many bytes. The
/// models read about this much of a text, so a minified bundle on one line
/// would otherwise be embedded from its first few hundred characters only.
pub(crate) const MAX_CHUNK_BYTES: usize = 2048;

/// Everything that decides how a file is cut into chunks. An index records the
/// one it was built with, and reuses a file's records only under the same one.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Encode, Decode)]
pub struct Chunking {
    revision: u32,
    parsed: bool,
    lines: usize,
    overlap: usize,
    max_lines: usize,
}

impl Chunking {
    pub fn of(config: &Config) -> Self {
        Self {
            revision: REVISION,
            parsed: cfg!(feature = "treesitter"),
            lines: config.chunk_lines,
            overlap: config.chunk_overlap,
            max_lines: config.max_chunk_lines,
        }
    }
}

pub fn chunk_source(path: &Path, text: &str, config: &Config) -> Vec<Chunk> {
    let chunks = cut(path, text, config);
    let chunks = match chunks.iter().any(has_long_line) {
        true => chunks.into_iter().flat_map(split_long_lines).collect(),
        false => chunks,
    };
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm") => {
            with_script_declarations(chunks, text)
        }
        _ => chunks,
    }
}

/// Gives each chunk the declarations of the JavaScript in the page's `<script>`
/// elements that start within its lines, so a page's functions are outlined and
/// found by name as a script file's are.
#[cfg(feature = "treesitter")]
fn with_script_declarations(mut chunks: Vec<Chunk>, text: &str) -> Vec<Chunk> {
    let found = script_declarations(text);
    for chunk in &mut chunks {
        chunk.declarations.extend(
            found
                .iter()
                .filter(|d| (chunk.start_line..=chunk.end_line).contains(&d.start_line))
                .cloned(),
        );
    }
    chunks
}

#[cfg(not(feature = "treesitter"))]
fn with_script_declarations(chunks: Vec<Chunk>, _text: &str) -> Vec<Chunk> {
    chunks
}

/// The declarations of the JavaScript each `<script>` element holds, with the
/// lines they have in the page. The script is parsed as JavaScript from the
/// line its body starts on.
#[cfg(feature = "treesitter")]
fn script_declarations(text: &str) -> Vec<Declaration> {
    use tree_sitter::{Node, Parser};

    let Some(js) = crate::lang::detect(Path::new("page.js")) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for script in crate::lang::page_scripts(text) {
        let code = &text[script.start..script.end];
        let mut parser = Parser::new();
        if parser.set_language(&js.language).is_err() {
            continue;
        }
        let Some(tree) = parser.parse(code, None) else {
            continue;
        };
        let row = script.row;
        let mut pending: Vec<(Node, Option<Symbol>, usize)> = vec![(tree.root_node(), None, 0)];
        while let Some((node, scope, depth)) = pending.pop() {
            let inner = match crate::symbol::raw_declaration(&node, code) {
                Some((kind, (start, end))) => {
                    let symbol = crate::symbol::named(kind, &code[start..end], scope.as_ref());
                    out.push(Declaration {
                        symbol: symbol.clone(),
                        start_line: row + crate::symbol::declaration_row(&node) + 1,
                        end_line: row + node.end_position().row + 1,
                    });
                    Some(symbol)
                }
                None => scope,
            };
            // A script nested deeper than this is left to the line windows the
            // page is cut into, as a script file's own tree walk leaves it: each
            // level carries the names of every level above it, so the
            // declarations of a deeply nested script grow in the square of its
            // length.
            if depth >= crate::semantic::MAX_DEPTH {
                continue;
            }
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                pending.push((child, inner.clone(), depth + 1));
            }
        }
    }
    out
}

fn cut(path: &Path, text: &str, config: &Config) -> Vec<Chunk> {
    if crate::markdown::is_markdown(path)
        && let Some(chunks) = crate::markdown::chunk(text, config.max_chunk_lines)
        && !chunks.is_empty()
    {
        return chunks;
    }
    if crate::yaml::is_yaml(path)
        && let Some(chunks) = crate::yaml::chunk(
            text,
            config.max_chunk_lines,
            config.chunk_lines,
            config.chunk_overlap,
        )
        && !chunks.is_empty()
    {
        return chunks;
    }
    if crate::yaml::is_css(path)
        && let Some(chunks) = crate::yaml::chunk_css(
            path,
            text,
            config.max_chunk_lines,
            config.chunk_lines,
            config.chunk_overlap,
        )
        && !chunks.is_empty()
    {
        return chunks;
    }
    if crate::yaml::is_toml(path)
        && let Some(chunks) = crate::yaml::chunk_toml(
            text,
            config.max_chunk_lines,
            config.chunk_lines,
            config.chunk_overlap,
        )
        && !chunks.is_empty()
    {
        return chunks;
    }
    #[cfg(feature = "treesitter")]
    if is_html(path)
        && let Some(chunks) = cut_html(text, config)
    {
        return chunks;
    }
    #[cfg(feature = "treesitter")]
    if let Some(spec) = crate::lang::detect_text(path, text)
        && let Some(chunks) =
            crate::semantic::chunk(text, &spec, config.max_chunk_lines, config.chunk_overlap)
        && !chunks.is_empty()
    {
        return chunks;
    }
    chunk_file(text, config.chunk_lines, config.chunk_overlap)
}

#[cfg(feature = "treesitter")]
fn is_html(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"))
}

/// Cuts a page whose `<style>` or `<script>` holds more than `max_chunk_lines` lines: the
/// markup around it is cut in windows, a style as a CSS file is cut and a script as a JavaScript
/// file is, so a chunk of a long inline stylesheet begins at a rule and one of a long inline
/// script at a function. None for a page with no such element.
#[cfg(feature = "treesitter")]
fn cut_html(text: &str, config: &Config) -> Option<Vec<Chunk>> {
    let lines: Vec<&str> = text.lines().collect();
    let max = config.max_chunk_lines;
    let mut regions: Vec<(usize, usize, bool)> = Vec::new();
    for (bodies, css) in [
        (crate::lang::page_scripts(text), false),
        (crate::lang::page_styles(text), true),
    ] {
        for body in bodies {
            let code = &text[body.start..body.end];
            let newlines = code.matches('\n').count();
            let first =
                body.row + usize::from(newlines > 0 && code.split('\n').next()?.trim().is_empty());
            let closes_alone = newlines > 0 && code.rsplit('\n').next()?.trim().is_empty();
            let last = (body.row + newlines + usize::from(!closes_alone)).min(lines.len());
            if last > first && last - first > max {
                regions.push((first, last, css));
            }
        }
    }
    if regions.is_empty() {
        return None;
    }
    regions.sort();
    let js = crate::lang::detect(Path::new("page.js"));
    let windows = |from: usize, to: usize, out: &mut Vec<Chunk>| {
        let body = lines[from..to].join("\n");
        for mut c in chunk_file(&body, config.chunk_lines, config.chunk_overlap) {
            c.start_line += from;
            c.end_line += from;
            out.push(c);
        }
    };
    let mut out = Vec::new();
    let mut at = 0;
    for (first, last, css) in regions {
        if first < at {
            continue;
        }
        windows(at, first, &mut out);
        let body = lines[first..last].join("\n");
        let found = match css {
            true => crate::yaml::chunk_css(
                Path::new("a.css"),
                &body,
                max,
                config.chunk_lines,
                config.chunk_overlap,
            ),
            false => js
                .as_ref()
                .and_then(|spec| crate::semantic::chunk(&body, spec, max, config.chunk_overlap)),
        };
        match found.filter(|c| !c.is_empty()) {
            Some(chunks) => out.extend(chunks.into_iter().map(|mut c| {
                c.start_line += first;
                c.end_line += first;
                // The declarations of a page's scripts are added for the whole page afterwards.
                c.declarations.clear();
                c
            })),
            None => windows(first, last, &mut out),
        }
        at = last;
    }
    windows(at, lines.len(), &mut out);
    out.retain(|c| !is_blank(&c.text));
    Some(out)
}

fn has_long_line(chunk: &Chunk) -> bool {
    chunk.text.len() > MAX_CHUNK_BYTES && chunk.text.split('\n').any(|l| l.len() > MAX_CHUNK_BYTES)
}

/// Lines of a chunk that fit stay together; a longer line becomes pieces of its
/// own, all reporting that line. The symbol is kept on every piece and the
/// declarations on the first.
fn split_long_lines(chunk: Chunk) -> Vec<Chunk> {
    if !has_long_line(&chunk) {
        return vec![chunk];
    }
    let mut out: Vec<Chunk> = Vec::new();
    let mut group: Vec<&str> = Vec::new();
    let mut group_start = chunk.start_line;
    let push = |out: &mut Vec<Chunk>, text: String, start: usize, end: usize| {
        if is_blank(&text) {
            return;
        }
        out.push(Chunk {
            start_line: start,
            end_line: end,
            text,
            symbol: chunk.symbol.clone(),
            declarations: match out.is_empty() {
                true => chunk.declarations.clone(),
                false => Vec::new(),
            },
        });
    };
    for (i, line) in chunk.text.split('\n').enumerate() {
        let number = (chunk.start_line + i).min(chunk.end_line);
        if line.len() <= MAX_CHUNK_BYTES {
            if group.is_empty() {
                group_start = number;
            }
            group.push(line);
            continue;
        }
        if !group.is_empty() {
            push(&mut out, group.join("\n"), group_start, number - 1);
            group.clear();
        }
        let mut rest = line;
        while !rest.is_empty() {
            let (piece, tail) = rest.split_at(cut_at(rest));
            push(&mut out, piece.to_string(), number, number);
            rest = tail;
        }
    }
    if !group.is_empty() {
        push(&mut out, group.join("\n"), group_start, chunk.end_line);
    }
    out
}

/// Where to cut a line for a piece of at most [`MAX_CHUNK_BYTES`]: on a
/// character boundary, after punctuation or a space when one is near, so a
/// word is not split between two pieces.
pub(crate) fn cut_at(line: &str) -> usize {
    if line.len() <= MAX_CHUNK_BYTES {
        return line.len();
    }
    let mut end = MAX_CHUNK_BYTES;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    let near = end.saturating_sub(MAX_CHUNK_BYTES / 8);
    match line.as_bytes()[near..end]
        .iter()
        .rposition(|b| !b.is_ascii_alphanumeric() && *b != b'_' && b.is_ascii())
    {
        Some(i) => near + i + 1,
        None => end,
    }
}

/// Text with nothing but whitespace in it yields no chunk, so a file made only
/// of it is never indexed. Anything asking what the indexer would keep asks
/// here rather than restating the rule.
pub fn is_blank(text: &str) -> bool {
    text.trim().is_empty()
}

pub fn chunk_file(text: &str, chunk_lines: usize, overlap: usize) -> Vec<Chunk> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return Vec::new();
    }
    let window = chunk_lines.max(1);
    let step = window.saturating_sub(overlap).max(1);

    let mut chunks = Vec::new();
    let mut start = 0;
    while start < lines.len() {
        let end = (start + window).min(lines.len());
        let body = lines[start..end].join("\n");
        if !is_blank(&body) {
            chunks.push(Chunk {
                start_line: start + 1,
                end_line: end,
                text: body,
                symbol: None,
                declarations: Vec::new(),
            });
        }
        if end == lines.len() {
            break;
        }
        start += step;
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_yields_no_chunks() {
        assert!(chunk_file("", 10, 2).is_empty());
        assert!(chunk_file("   \n\t\n", 10, 2).is_empty());
    }

    #[test]
    fn single_window_covers_short_file() {
        let chunks = chunk_file("a\nb\nc", 40, 8);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].start_line, 1);
        assert_eq!(chunks[0].end_line, 3);
        assert_eq!(chunks[0].text, "a\nb\nc");
    }

    #[test]
    fn windows_overlap_by_step() {
        let body: String = (1..=10).map(|n| format!("line{n}\n")).collect();
        let chunks = chunk_file(&body, 4, 1);
        assert_eq!(chunks[0].start_line, 1);
        assert_eq!(chunks[0].end_line, 4);
        assert_eq!(chunks[1].start_line, 4);
        assert_eq!(chunks.last().unwrap().end_line, 10);
    }

    /// An index keeps the chunks of an unchanged file only while [`REVISION`]
    /// stays the same, so a change in what these files give has to come with a
    /// new revision and fails here until it does. Update both together.
    #[test]
    fn the_chunks_are_pinned_to_the_revision() {
        let config = Config::default();
        let rust = "/// Adds two numbers.\nfn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n\
                    struct Point {\n    x: i32,\n}\n";
        let python =
            "def load(path):\n    \"\"\"Read a file.\"\"\"\n    return open(path).read()\n";
        let text: String = (1..=90).map(|n| format!("note {n}\n")).collect();
        let docs = "# Setup\n\n## Install\nrun it\nthen this\n\nSetext\n------\n\
                    ```\n# kept\n```\nafter\nthe\nfence\n";
        let mut seen = String::new();
        for (file, src) in [
            ("a.rs", rust),
            ("b.py", python),
            ("c.txt", text.as_str()),
            ("d.md", docs),
        ] {
            for c in chunk_source(Path::new(file), src, &config) {
                let label = c.symbol.as_ref().map(Symbol::label).unwrap_or_default();
                seen.push_str(&format!(
                    "{file}:{}-{} {label}\n{}\n",
                    c.start_line, c.end_line, c.text
                ));
                for d in &c.declarations {
                    seen.push_str(&format!(
                        "  declares {} {}-{}\n",
                        d.symbol.label(),
                        d.start_line,
                        d.end_line
                    ));
                }
            }
        }
        let expected = match cfg!(feature = "treesitter") {
            true => 0x229c_0c8b_1945_d7f1,
            false => 0x6725_02a7_559a_6bae,
        };
        assert_eq!(
            (REVISION, crate::fingerprint::content_hash(seen.as_bytes())),
            (172, expected),
            "{seen}"
        );
    }

    #[test]
    fn overlap_at_least_window_does_not_stall() {
        let body: String = (1..=6).map(|n| format!("line{n}\n")).collect();
        let chunks = chunk_file(&body, 3, 9);
        assert_eq!(chunks.last().unwrap().end_line, 6);
        assert!(chunks.len() <= body.lines().count());
    }

    #[test]
    fn a_single_long_line_is_cut_so_all_of_it_is_searchable() {
        let line: String = (0..30_000).map(|n| format!("w{n};")).collect();
        for file in ["min.js", "data.txt"] {
            let chunks = chunk_source(Path::new(file), &line, &Config::default());
            assert!(chunks.len() > 1, "{file}: {} chunk", chunks.len());
            assert!(chunks.iter().all(|c| c.text.len() <= MAX_CHUNK_BYTES));
            assert!(chunks.iter().all(|c| (c.start_line, c.end_line) == (1, 1)));
            assert_eq!(
                chunks.iter().map(|c| c.text.as_str()).collect::<String>(),
                line
            );
        }
    }

    #[test]
    fn a_long_line_among_short_ones_keeps_its_line_number() {
        let long = "\u{e9}".repeat(3000);
        let text = format!("first\nsecond\n{long}\nlast\n");
        let chunks = chunk_source(Path::new("a.txt"), &text, &Config::default());
        let spans: Vec<(usize, usize)> =
            chunks.iter().map(|c| (c.start_line, c.end_line)).collect();
        assert_eq!(spans, [(1, 2), (3, 3), (3, 3), (3, 3), (4, 4)]);
        assert!(chunks.iter().all(|c| c.text.len() <= MAX_CHUNK_BYTES));
        let pieces: String = chunks[1..4].iter().map(|c| c.text.as_str()).collect();
        assert_eq!(pieces, long);
    }
}

/// How a source is cut into records: a declaration that can stand alone is a
/// record of its own however small, a container is cut into its members, and
/// what is no declaration stays grouped.
#[cfg(all(test, feature = "treesitter"))]
mod cutting {
    use super::*;

    #[test]
    fn member_prototypes_of_a_class_read_as_a_function_stay_declared() {
        let h = "namespace at {\nstruct TORCH_API V {\n  int64_t get(int64_t d) const;\n  void plain(int x);\n};\n}\n";
        let labels = declared_labels("a.h", h);
        assert!(labels.contains(&"fn at::V::get".to_string()), "{labels:?}");
        assert!(
            labels.contains(&"fn at::V::plain".to_string()),
            "{labels:?}"
        );
        let based = "struct TORCH_API N : public c10::T {\n  int64_t size() const;\n  void refresh(int x);\n};\n";
        let labels = declared_labels("b.h", based);
        assert!(labels.iter().any(|l| l.ends_with("::size")), "{labels:?}");
        assert!(
            labels.iter().any(|l| l.ends_with("::refresh")),
            "{labels:?}"
        );
        let lambda = "auto f = [](const char* path) {\n    std::ifstream file(path);\n};\n";
        assert_eq!(declared_labels("c.cpp", lambda), ["var f"]);
        let ops = "struct S {\n  operator int() const { std::ifstream f(path); return 1; }\n};\nS::operator bool() const { std::ifstream k(p); return true; }\n";
        assert_eq!(
            declared_labels("d.cpp", ops),
            ["struct S", "fn S::operator int", "fn S::operator bool"]
        );
    }

    /// First line, last line and label of every record cut from the code,
    /// leaving out the records that hold a declaration's prose.
    fn cut_code(file: &str, src: &str) -> Vec<(usize, usize, String)> {
        let lines: Vec<&str> = src.lines().collect();
        chunk_source(Path::new(file), src, &Config::default())
            .into_iter()
            .filter(|c| {
                lines[c.start_line - 1..c.end_line]
                    .join("\n")
                    .starts_with(c.text.trim_end())
            })
            .map(|c| {
                let label = c.symbol.as_ref().map(Symbol::label).unwrap_or_default();
                (c.start_line, c.end_line, label)
            })
            .collect()
    }

    fn has(cut: &[(usize, usize, String)], start: usize, end: usize, label: &str) -> bool {
        cut.iter()
            .any(|(s, e, l)| (*s, *e) == (start, end) && l == label)
    }

    fn spans(cut: &[(usize, usize, String)], start: usize, end: usize) -> bool {
        cut.iter().any(|(s, e, _)| (*s, *e) == (start, end))
    }

    fn assert_apart(cut: &[(usize, usize, String)]) {
        for (i, (s, e, _)) in cut.iter().enumerate() {
            for (s2, e2, _) in &cut[i + 1..] {
                assert!(e < s2 || e2 < s, "{cut:?}: {s}-{e} overlaps {s2}-{e2}");
            }
        }
    }

    #[test]
    fn rust_functions_are_records_of_their_own_with_their_doc_comment() {
        let src = "use std::fmt;\n\nconst LIMIT: u32 = 3;\n\n/// Adds two numbers.\n#[inline]\n\
                   fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n\
                   fn sub(a: i32, b: i32) -> i32 {\n    a - b\n}\n";
        let cut = cut_code("a.rs", src);
        assert_eq!(cut.len(), 3, "{cut:?}");
        assert!(has(&cut, 5, 9, "fn add"), "{cut:?}");
        assert!(has(&cut, 11, 13, "fn sub"), "{cut:?}");
        assert!(spans(&cut, 1, 3), "{cut:?}");
        assert_apart(&cut);
    }

    #[test]
    fn a_one_line_function_is_a_record_and_a_one_line_constant_is_not() {
        let src = "fn first() -> u8 {\n    1\n}\nfn id(x: u8) -> u8 { x }\n\
                   const A: u8 = 1;\nconst B: u8 = 2;\ntype Pair = (u8, u8);\n\
                   fn last() -> u8 {\n    2\n}\n";
        let cut = cut_code("a.rs", src);
        assert!(has(&cut, 4, 4, "fn id"), "{cut:?}");
        assert!(has(&cut, 8, 10, "fn last"), "{cut:?}");
        assert!(
            spans(&cut, 5, 7),
            "the constants and the alias are one: {cut:?}"
        );
        assert_eq!(cut.len(), 4, "{cut:?}");
    }

    #[test]
    fn rust_methods_are_records_and_a_bare_header_joins_the_first() {
        let src = "struct Counter {\n    n: u32,\n}\n\nimpl Counter {\n    fn new() -> Self {\n\
                   \x20       Counter { n: 0 }\n    }\n\n    fn bump(&mut self) {\n\
                   \x20       self.n += 1;\n    }\n}\n";
        let cut = cut_code("a.rs", src);
        assert!(has(&cut, 1, 3, "struct Counter"), "{cut:?}");
        assert!(has(&cut, 5, 8, "fn Counter::new"), "{cut:?}");
        assert!(has(&cut, 10, 12, "fn Counter::bump"), "{cut:?}");
        assert_eq!(cut.len(), 3, "{cut:?}");
        let chunks = chunk_source(Path::new("a.rs"), src, &Config::default());
        let first = chunks.iter().find(|c| c.start_line == 5).unwrap();
        let held: Vec<(String, usize, usize)> = first
            .declarations
            .iter()
            .map(|d| (d.symbol.label(), d.start_line, d.end_line))
            .collect();
        assert_eq!(
            held,
            [
                ("impl Counter".to_string(), 5, 13),
                ("fn Counter::new".to_string(), 6, 8)
            ]
        );
    }

    #[test]
    fn a_trait_keeps_its_signatures_together_and_cuts_out_a_default_method() {
        let signatures =
            "trait Shape {\n    fn area(&self) -> f64;\n    fn name(&self) -> String;\n}\n";
        assert_eq!(cut_code("a.rs", signatures), [(1, 4, "trait Shape".into())]);
        let src = "trait Shape {\n    fn area(&self) -> f64;\n\n    fn describe(&self) -> String {\n\
                   \x20       format!(\"{}\", self.area())\n    }\n}\n";
        let cut = cut_code("a.rs", src);
        assert!(
            has(&cut, 1, 6, "fn Shape::describe"),
            "a header of two lines opens the first member: {cut:?}"
        );
        let src = "trait Shape {\n    fn area(&self) -> f64;\n    fn name(&self) -> String;\n\
                   \x20   fn id(&self) -> u8;\n\n    fn describe(&self) -> String {\n\
                   \x20       format!(\"{}\", self.area())\n    }\n}\n";
        let cut = cut_code("a.rs", src);
        assert!(has(&cut, 1, 4, "trait Shape"), "{cut:?}");
        assert!(has(&cut, 6, 8, "fn Shape::describe"), "{cut:?}");
    }

    #[test]
    fn python_functions_and_methods_are_records_and_the_docstring_opens_the_class() {
        let src = "import os\n\nLIMIT = 3\n\ndef load(path):\n    return open(path).read()\n\n\
                   class Store:\n    \"\"\"Keeps things.\"\"\"\n\n    def get(self, key):\n\
                   \x20       return self.items[key]\n\n    def put(self, key, value):\n\
                   \x20       self.items[key] = value\n";
        let cut = cut_code("a.py", src);
        assert!(has(&cut, 5, 6, "fn load"), "{cut:?}");
        assert!(has(&cut, 8, 12, "fn Store::get"), "{cut:?}");
        assert!(has(&cut, 14, 15, "fn Store::put"), "{cut:?}");
        assert!(spans(&cut, 1, 3), "{cut:?}");
        assert_apart(&cut);

        let src = "class Store:\n    \"\"\"Keeps things.\n\n    Nothing else.\n    \"\"\"\n\n\
                   \x20   def get(self, key):\n        return self.items[key]\n";
        let cut = cut_code("a.py", src);
        assert!(has(&cut, 1, 5, "class Store"), "{cut:?}");
        assert!(has(&cut, 7, 8, "fn Store::get"), "{cut:?}");
    }

    #[test]
    fn a_decorated_python_function_keeps_its_decorators() {
        let src = "@cache\n@wraps(f)\ndef slow(x):\n    return x\n\ndef fast(x):\n    return x\n";
        let cut = cut_code("a.py", src);
        assert!(has(&cut, 1, 4, "fn slow"), "{cut:?}");
        assert!(has(&cut, 6, 7, "fn fast"), "{cut:?}");
    }

    #[test]
    fn typescript_functions_methods_and_bound_functions_are_records() {
        let src = "import { a } from './a';\n\nexport interface Options {\n  limit: number;\n}\n\n\
                   export function parse(text: string): number {\n  return text.length;\n}\n\n\
                   export class Reader {\n  private a = 0;\n  private b = 1;\n  private c = 2;\n\n  read(): number {\n\
                   \x20   return this.a++;\n  }\n\n  reset(): void {\n    this.a = 0;\n  }\n}\n\n\
                   export const double = (x: number) => x * 2;\n";
        let cut = cut_code("a.ts", src);
        assert!(
            has(&cut, 1, 5, "interface Options"),
            "the import line joins the interface below it: {cut:?}"
        );
        assert!(has(&cut, 7, 9, "fn parse"), "{cut:?}");
        assert!(has(&cut, 11, 14, "class Reader"), "{cut:?}");
        assert!(has(&cut, 16, 18, "fn Reader::read"), "{cut:?}");
        assert!(has(&cut, 20, 22, "fn Reader::reset"), "{cut:?}");
        assert!(has(&cut, 25, 25, "fn double"), "{cut:?}");
        assert_apart(&cut);
    }

    #[test]
    fn go_functions_methods_and_types_are_records() {
        let src = "package main\n\nimport \"fmt\"\n\ntype Server struct {\n\tname string\n}\n\n\
                   func (s *Server) Name() string {\n\treturn s.name\n}\n\n\
                   func run() {\n\tfmt.Println(\"hi\")\n}\n";
        let cut = cut_code("a.go", src);
        assert!(has(&cut, 5, 7, "type Server"), "{cut:?}");
        assert!(has(&cut, 9, 11, "fn Server::Name"), "{cut:?}");
        assert!(has(&cut, 13, 15, "fn run"), "{cut:?}");
        assert_apart(&cut);
    }

    #[test]
    fn a_function_inside_a_function_stays_with_it() {
        let rust = "fn outer() {\n    fn inner() -> u8 {\n        1\n    }\n    inner();\n}\n";
        assert_eq!(cut_code("a.rs", rust), [(1, 6, "fn outer".into())]);
        let js =
            "function outer() {\n  function inner() {\n    return 1;\n  }\n  return inner();\n}\n";
        assert_eq!(cut_code("a.js", js), [(1, 6, "fn outer".into())]);
    }

    #[test]
    fn a_container_on_one_line_is_not_cut() {
        let src = "impl Road { fn preview() {} }\n";
        assert_eq!(cut_code("a.rs", src), [(1, 1, "impl Road".into())]);
    }

    /// A C++ struct with methods is a class in all but its default access, so it
    /// is cut into the same pieces as the class with the same body.
    #[test]
    fn a_cpp_struct_with_methods_is_cut_as_a_class_is() {
        let body = "  void a() {\n    1;\n  }\n\n  void b() {\n    2;\n  }\n";
        let as_struct = format!("struct Box {{\n{body}}};\n");
        let as_class = format!("class Box {{\n{body}}};\n");
        let ranges = |src: &str| -> Vec<(usize, usize)> {
            cut_code("box.cpp", src)
                .into_iter()
                .map(|(s, e, _)| (s, e))
                .collect()
        };
        assert_eq!(ranges(&as_struct), ranges(&as_class));
    }

    #[test]
    fn a_javascript_function_given_to_a_wrapper_is_named_by_the_variable_it_is_bound_to() {
        let js = "const Btn = React.memo(function () { a(); });\nexport const Row = memo(forwardRef((props, ref) => {\n  b();\n}));\nconst save = _.debounce(() => c(), 100);\nclass Form {\n  onKey = throttle(() => {}, 5);\n}\nconst names = list.map((x) => x.name);\nconst timer = setTimeout(() => {}, 5);\n";
        assert_eq!(
            declared_labels("a.js", js),
            [
                "fn Btn",
                "fn Row",
                "fn save",
                "class Form",
                "fn Form::onKey"
            ]
        );
        assert!(has(&cut_code("a.js", js), 2, 4, "fn Row"));
    }

    #[test]
    fn a_file_without_declarations_to_cut_out_is_one_record() {
        let src = "use a::b;\nuse a::c;\nconst X: u8 = 1;\n";
        assert_eq!(cut_code("a.rs", src).len(), 1);
    }

    #[test]
    fn a_long_run_of_comment_lines_is_cut_by_size_not_line_by_line() {
        let mut src: String = (0..120).map(|n| format!("/// line {n}\n")).collect();
        src.push_str("pub struct S(u8);\n\nfn a() {\n    1;\n}\n");
        let cut = cut_code("a.rs", &src);
        assert!(cut.iter().all(|(s, e, _)| e - s + 1 >= 3), "{cut:?}");
        assert!(cut.len() <= 4, "{cut:?}");
    }

    #[test]
    fn a_few_lines_before_a_block_too_long_for_one_record_open_its_first_piece() {
        let mut src = String::from("describe('suite', () => {\n");
        for n in 0..60 {
            src.push_str(&format!(
                "  it('case {n}', () => {{\n    run({n});\n  }});\n"
            ));
        }
        src.push_str("});\n");
        let chunks = chunk_source(Path::new("a.test.js"), &src, &Config::default());
        assert!(
            chunks.iter().all(|c| c.end_line - c.start_line >= 2),
            "{chunks:?}"
        );
        assert!(chunks[0].text.starts_with("describe('suite'"));
    }

    #[test]
    fn a_function_too_long_for_one_record_has_no_fragment_among_its_pieces() {
        let mut src = String::from("fn long(a: u8) -> u8 {\n");
        for n in 0..105 {
            src.push_str(&format!("    let v{n} = a + {n};\n"));
        }
        src.push_str("    a\n}\n");
        let cut = cut_code("a.rs", &src);
        assert!(cut.iter().all(|(s, e, _)| e - s + 1 >= 3), "{cut:?}");
        assert!(cut.iter().all(|(_, _, l)| l == "fn long"), "{cut:?}");
    }

    #[test]
    fn a_comment_cut_off_by_a_blank_line_stays_with_the_function_above() {
        let src = "fn first() {\n    1;\n}\n// about the file\n\nfn second() {\n    2;\n}\n";
        let cut = cut_code("a.rs", src);
        assert!(has(&cut, 1, 4, "fn first"), "{cut:?}");
        assert!(has(&cut, 6, 8, "fn second"), "{cut:?}");
    }

    #[test]
    fn a_small_declaration_that_is_not_a_function_has_no_prose_record() {
        let src = "/// Where it starts.\nconst START: u8 = 1;\n\n\
                   /// Doubles a byte.\nfn double(x: u8) -> u8 { x * 2 }\n";
        let prose: Vec<String> = chunk_source(Path::new("a.rs"), src, &Config::default())
            .into_iter()
            .map(|c| c.text)
            .filter(|t| t.ends_with("byte.") || t.ends_with("starts."))
            .collect();
        assert_eq!(prose, ["Doubles a byte."]);
    }

    #[test]
    fn a_c_function_is_named_by_its_declarator_not_its_return_type() {
        let make = "Point make(int x) {\n  return Point{x};\n}\n";
        assert!(has(&cut_code("a.cpp", make), 1, 3, "fn make"));
        let twice = "template <typename T>\nT twice(T x) {\n  return x + x;\n}\n";
        let cut = cut_code("a.cpp", twice);
        assert!(has(&cut, 1, 4, "fn twice"), "{cut:?}");
    }

    /// Every declaration a file's chunks hold, as labels, in order.
    fn declared_labels(file: &str, src: &str) -> Vec<String> {
        chunk_source(Path::new(file), src, &Config::default())
            .iter()
            .flat_map(|c| c.declarations.iter().map(|d| d.symbol.label()))
            .collect()
    }

    #[test]
    fn a_cpp_conversion_operator_keeps_its_pointer_and_reference() {
        let prototypes =
            "struct S {\n    operator int();\n    explicit operator bool() const;\n    S();\n};\n";
        assert_eq!(
            declared_labels("a.cpp", prototypes),
            [
                "struct S",
                "fn S::operator int",
                "fn S::operator bool",
                "fn S::S"
            ]
        );
        let cpp = "struct S {\n    operator const char*() const { return p; }\n    operator std::vector<int>&() { return v; }\n    operator int() const { return 1; }\n    operator Foo<int>**() { return 0; }\n};\n";
        assert_eq!(
            declared_labels("a.cpp", cpp),
            [
                "struct S",
                "fn S::operator const char*",
                "fn S::operator std::vector<int>&",
                "fn S::operator int",
                "fn S::operator Foo<int>**"
            ]
        );
    }

    #[test]
    fn two_kotlin_open_calls_in_a_row_leave_the_class_declared() {
        let kt = "class T {\n    fun a() {\n        open(x)\n        open(y)\n    }\n\n    fun b() {\n        run(1)\n    }\n}\n";
        assert_eq!(
            declared_labels("a.kt", kt),
            ["class T", "fn T::a", "fn T::b"]
        );
    }

    #[test]
    fn a_kotlin_file_with_open_calls_and_one_line_classes_has_both_read() {
        let kt = "class A { fun f() = g(1) }\nclass B { fun m() {\n open(x)\n open(y) } }\nfun top() = 1\n";
        assert_eq!(
            declared_labels("a.kt", kt),
            ["class A", "fn A::f", "class B", "fn B::m", "fn top"]
        );
    }

    #[test]
    fn a_macro_line_with_a_no_break_space_after_it_does_not_shift_the_names_below() {
        let cpp = "SPDLOG_NAMESPACE_BEGIN\u{a0}\nnamespace details {\nint first_fn(void) { return 1; }\n}\nSPDLOG_NAMESPACE_END\n";
        assert_eq!(
            declared_labels("a.cpp", cpp),
            ["mod details", "fn details::first_fn"]
        );
    }

    #[test]
    fn a_line_inside_a_raw_string_is_no_start_of_a_part_when_the_file_is_cut_in_parts() {
        let go = "package a\n\nfunc real() { x() }\n)\nvar s = `\ntext\n\nfunc fake() { y() }\n`\n\nfunc after() { z() }\n";
        assert_eq!(
            declared_labels("a.go", go),
            ["fn real", "var s", "fn after"]
        );
        let kt = "fun real() = 1\n)\nval s = \"\"\"\ntext\n\nfun fake() = 2\n\"\"\"\n\nfun after() = 4\n";
        assert_eq!(
            declared_labels("a.kt", kt),
            ["fn real", "val s", "fn after"]
        );
        let c = "int real(void) { return 1; }\n)\n/*\n\nint fake(void) { return 2; }\n*/\n\nint after(void) { return 3; }\n";
        assert_eq!(declared_labels("a.c", c), ["fn real", "fn after"]);
    }

    #[test]
    fn kotlin_classes_written_on_one_line_each_are_all_declared() {
        let kt = "class A { fun f() = g(1) }\nclass B { fun h() = i(2) }\nfun top() { j(3) }\n";
        assert_eq!(
            declared_labels("a.kt", kt),
            ["class A", "fn A::f", "class B", "fn B::h", "fn top"]
        );
    }

    #[test]
    fn kotlin_nested_classes_written_on_one_line_each_are_all_declared() {
        let kt = "class Repo {\n    interface Listener { fun onChange(item: Item) }\n    class Builder { fun build() = Repo(1) }\n    fun a() = b(2)\n}\n";
        assert_eq!(
            declared_labels("a.kt", kt),
            [
                "class Repo",
                "interface Repo::Listener",
                "fn Repo::Listener::onChange",
                "class Repo::Builder",
                "fn Repo::Builder::build",
                "fn Repo::a"
            ]
        );
    }

    #[test]
    fn a_kotlin_class_with_several_members_on_one_line_is_declared() {
        let kt = "class C { init { ini() } companion object { fun make() = 1 } }\n";
        assert_eq!(declared_labels("a.kt", kt), ["class C", "fn C::make"]);
    }

    #[test]
    fn kotlin_get_and_set_calls_with_arguments_leave_the_function_declared() {
        let kt = "fun Application.main() {\n    routing {\n        val s = all()\n        get(\"/all\") {\n            call.respondText(all())\n        }\n        get(\"/one\") {\n            call.respondText(one())\n        }\n        set(\"k\", 1)\n    }\n}\n\nclass C {\n    val v: Int\n        get() = 1\n}\n\nfun other() = 1\n";
        assert_eq!(
            declared_labels("a.kt", kt),
            ["fn Application.main", "class C", "val C::v", "fn other"]
        );
    }

    #[test]
    fn a_csharp_method_with_a_signature_for_each_branch_of_an_if_is_declared() {
        let cs = "public class C {\n#if FAST\n    public int F(ReadOnlySpan<object?> a)\n#else\n    public int F(object?[] a)\n#endif\n    {\n        return G(1);\n    }\n\n    public int H() { return 2; }\n}\n";
        assert_eq!(
            declared_labels("a.cs", cs),
            ["class C", "fn C::F", "fn C::H"]
        );
    }

    #[test]
    fn a_cpp_namespace_opened_by_a_macro_on_a_line_of_its_own_is_declared() {
        let cpp = "#include <atomic>\n\nFOO_NAMESPACE_BEGIN\nnamespace details {\nstruct M {\n    void lock() const {}\n};\n}  // namespace details\nFOO_NAMESPACE_END\n";
        assert_eq!(
            declared_labels("a.h", cpp),
            ["mod details", "struct details::M", "fn details::M::lock"]
        );
    }

    #[test]
    fn a_last_enum_member_alone_on_a_line_is_not_taken_for_a_macro() {
        let cpp = "FOO_NAMESPACE_BEGIN\nnamespace d {\nenum E {\n    A,\n\n    B_LAST\n};\n}\nFOO_NAMESPACE_END\n";
        assert_eq!(
            declared_labels("a.hpp", cpp),
            ["mod d", "enum d::E", "enum d::E::A", "enum d::E::B_LAST"]
        );
    }

    #[test]
    fn a_cpp_header_with_export_and_attribute_macros_is_declared() {
        let spdlog = "#include <mutex>\nFOO_NAMESPACE_BEGIN\nnamespace details {\nclass FOO_API tracer {\npublic:\n    tracer() = default;\n    tracer(tracer &&o) FOO_NOEXCEPT;\n    void run() const FOO_NOEXCEPT { go(1); }\n};\n}\nFOO_NAMESPACE_END\n";
        assert_eq!(
            declared_labels("a.hpp", spdlog),
            [
                "mod details",
                "class details::tracer",
                "fn details::tracer::tracer",
                "fn details::tracer::tracer",
                "fn details::tracer::run"
            ]
        );
        let libcxx = "_LIB_BEGIN_NAMESPACE\n\ntemplate <class T>\nstruct _LIB_VIS add_const {\n  typedef _LIB_NODEBUG const T type;\n};\n\ntemplate <class I, class F>\n_LIB_HIDE_FROM_ABI _LIB_CONSTEXPR F\nfor_each(I a, I b, F f) {\n  return step(f);\n}\n\n_LIB_END_NAMESPACE\n";
        assert_eq!(
            declared_labels("b.hpp", libcxx),
            ["struct add_const", "type add_const::type", "fn for_each"]
        );
    }

    #[test]
    fn a_kotlin_nested_class_with_its_constructor_on_the_next_line_is_declared() {
        let kt = "abstract class R {\n  public class Options\n  private constructor(\n    internal val s: String,\n  ) {\n    fun a() = b(1)\n  }\n\n  fun z() = 1\n}\n";
        assert_eq!(
            declared_labels("a.kt", kt),
            [
                "class R",
                "class R::Options",
                "val R::Options::s",
                "fn R::Options::a",
                "fn R::z"
            ]
        );
    }

    #[test]
    fn the_properties_events_and_constants_of_a_csharp_class_are_declared() {
        let cs = "class A {\n    public int Size => go();\n    public string Name { get; set; } = \"x\";\n    public event EventHandler Opened, Closed;\n    public event EventHandler Both { add { } remove { } }\n    public int this[int i] => at(i);\n    const int Max = 1, Min = 0;\n    static readonly Regex Word = new Regex(\"w\");\n    private int count;\n    void Run() {\n        const int local = 1;\n        int other = 2;\n    }\n}\ninterface I {\n    int Id { get; }\n}\n";
        assert_eq!(
            declared_labels("a.cs", cs),
            [
                "class A",
                "property A::Size",
                "property A::Name",
                "event A::Opened",
                "event A::Closed",
                "event A::Both",
                "property A::this[int i]",
                "const A::Max",
                "const A::Min",
                "static A::Word",
                "fn A::Run",
                "interface I",
                "property I::Id",
            ]
        );
        let spec = crate::lang::detect(Path::new("a.cs")).unwrap();
        let within: Vec<String> = crate::calls::call_sites(cs, &spec)
            .into_iter()
            .map(|c| format!("{} in {}", c.callee, c.enclosing.unwrap().label()))
            .collect();
        assert_eq!(
            within,
            [
                "go in property A::Size",
                "at in property A::this[int i]",
                "Regex in static A::Word",
            ]
        );
    }

    #[test]
    fn a_csharp_delegate_is_declared_as_a_type() {
        let cs = "namespace N;\n\npublic delegate void Handler(int x);\n\npublic class C {\n    public delegate T Pick<T>(T a, T b);\n    void F() {}\n}\n";
        assert_eq!(
            declared_labels("a.cs", cs),
            [
                "mod N",
                "type N::Handler",
                "class N::C",
                "type N::C::Pick",
                "fn N::C::F"
            ]
        );
    }

    #[test]
    fn a_qt_class_with_an_export_macro_and_slots_and_signals_is_declared() {
        let cpp = "class API_EXPORT Panel : public QObject {\n    Q_OBJECT\npublic slots:\n    void onClick();\nsignals:\n    void changed();\nprivate:\n    int size;\n};\nvoid Panel::onClick() {}\n";
        assert_eq!(
            declared_labels("panel.cpp", cpp),
            [
                "class Panel",
                "fn Panel::onClick",
                "fn Panel::changed",
                "fn Panel::onClick",
            ]
        );
    }

    #[test]
    fn a_cpp_function_with_a_macro_that_takes_arguments_after_its_parameters_is_declared() {
        let cpp = "class Foo {\n public:\n  int b() const noexcept(COND) { return c(); }\n  int e() LOCKS_EXCLUDED(mu_) { return h(); }\n  void i() GUARDED_BY(mu_);\n  void a() ATTR_NOINLINE;\n  int z() { return 1; }\n};\nvoid Foo::j() NO_THREAD_SAFETY { k(); }\nint f() {\n  MY_TRY {\n    return g();\n  }\n  return 0;\n}\n";
        assert_eq!(
            declared_labels("a.cpp", cpp),
            [
                "class Foo",
                "fn Foo::b",
                "fn Foo::e",
                "fn Foo::i",
                "fn Foo::a",
                "fn Foo::z",
                "fn Foo::j",
                "fn f"
            ]
        );
    }

    #[test]
    fn a_javascript_class_expression_bound_to_a_name_is_declared_as_a_class() {
        let js = "var Writer = class {\n  write(x) {\n    return x;\n  }\n};\n\nexport const Plain = class extends Base {\n  run() {}\n};\n";
        assert_eq!(
            declared_labels("a.js", js),
            [
                "class Writer",
                "fn Writer::write",
                "class Plain",
                "fn Plain::run"
            ]
        );
    }

    #[test]
    fn a_javascript_private_field_holding_a_function_is_declared() {
        let js = "class A {\n  #helper = () => {};\n  open = () => {};\n  #size = 3;\n  #mark(x) {}\n}\n";
        assert_eq!(
            declared_labels("a.js", js),
            ["class A", "fn A::helper", "fn A::open", "fn A::mark"]
        );
    }

    #[test]
    fn a_cpp_using_alias_is_declared_as_a_type() {
        let cpp = "using Callback = std::function<void(int)>;\n\ntemplate <typename T>\nusing Vec = std::vector<T>;\n\ntypedef unsigned long ulong;\nusing std::string;\nusing namespace std;\n";
        assert_eq!(
            declared_labels("a.cpp", cpp),
            ["type Callback", "type Vec", "type ulong"]
        );
    }

    #[test]
    fn a_cpp_variable_built_with_arguments_in_a_function_is_not_a_prototype() {
        let cpp = "int twice(int x);\n\nvoid run(const char* path) {\n    std::ifstream file(path);\n    std::mt19937 gen(rd());\n}\n";
        assert_eq!(declared_labels("a.cpp", cpp), ["fn twice", "fn run"]);
    }

    #[test]
    fn a_grammar_error_in_one_top_level_declaration_leaves_the_others_declared() {
        let kt = "package x\n\nfun top(where: Int) {\n    val a = 1\n    when {\n        where < a -> one()\n        where > a - 1 -> two()\n        else -> three()\n    }\n}\n\n/** Docs. */\n@Composable\nfun other() { four() }\n\nclass K {\n    fun m() { five() }\n}\n";
        let chunks = chunk_source(Path::new("a.kt"), kt, &Config::default());
        let found: Vec<(String, usize, usize)> = chunks
            .iter()
            .flat_map(|c| c.declarations.iter())
            .map(|d| (d.symbol.label(), d.start_line, d.end_line))
            .collect();
        assert!(
            found.contains(&("fn other".to_string(), 14, 14)),
            "{found:?}"
        );
        assert!(
            found.contains(&("fn K::m".to_string(), 17, 17)),
            "{found:?}"
        );
        // Every line of the file is still in a chunk.
        let code = |l: &&str| !l.trim().is_empty() && l.trim() != "}";
        for (at, _) in kt.lines().enumerate().filter(|(_, l)| code(l)) {
            let line = at + 1;
            assert!(
                chunks
                    .iter()
                    .any(|c| c.start_line <= line && line <= c.end_line),
                "line {line}"
            );
        }
    }

    #[test]
    fn a_typescript_function_whose_nested_return_type_names_import_types_is_still_declared() {
        // Two `import("x").T` types joined by `&` in an object type three levels down, followed by
        // another property, leave the whole file an error for the grammar.
        let dts = "export declare function f(): {\n    a: {\n        b: {\n            c: (import(\"s\").L & import(\"t\").C)[];\n        };\n        d: string;\n    };\n};\nexport declare function g(): void;\n";
        for file in ["a.d.ts", "a.ts"] {
            assert_eq!(declared_labels(file, dts), ["fn f", "fn g"], "{file}");
        }
    }

    #[test]
    fn a_c_function_with_braces_split_by_preprocessor_branches_is_still_declared() {
        let c = "int fold(int flag)\n{\n  int r = 0;\n#ifdef TURKISH\n  if (flag) {\n    r = 1;\n  }\n  else {\n#endif\n    r = 2;\n#ifdef TURKISH\n  }\n#endif\n  return r;\n}\n\nint after(void) { return 0; }\n";
        assert_eq!(declared_labels("a.c", c), ["fn fold", "fn after"]);
        let mut gperf = String::from(
            "struct P *\nlookup(const char *s)\n{\n  static struct P words[] =\n    {\n      {\"\"}, {\"\"}, {\"\"}, {\"\"},\n",
        );
        for n in 0..12 {
            gperf.push_str(&format!(
                "#line {n} \"x.gperf\"\n      {{\"w{n}\", {n}}},\n      {{\"\"}}, {{\"\"}}, {{\"\"}}, {{\"\"}},\n"
            ));
        }
        gperf.push_str("      {\"z\", 1}\n    };\n  return 0;\n}\n");
        assert_eq!(declared_labels("b.c", &gperf), ["fn lookup"]);
    }

    #[test]
    fn a_two_line_python_class_before_a_function_over_the_limit_is_still_declared() {
        let mut py = String::from(
            "def first():\n    return 1\n\n\nclass Gone(Exception):\n    pass\n\n\ndef long():\n",
        );
        for n in 0..200 {
            py.push_str(&format!("    x{n} = {n}\n"));
        }
        let labels = declared_labels("a.py", &py);
        assert_eq!(labels, ["fn first", "class Gone", "fn long"]);
    }

    #[test]
    fn a_typescript_method_signature_in_a_type_annotation_is_not_a_declaration() {
        let ts = "export async function start(c: Ctx): Promise<{ port: number; stop(): Promise<void> }> {\n  return run(c);\n}\ninterface I { m(): void }\ntype O = { n(): void };\n";
        assert_eq!(
            declared_labels("a.ts", ts),
            ["fn start", "interface I", "fn I::m", "type O", "fn O::n"]
        );
    }

    #[test]
    fn a_python_lambda_bound_in_a_class_body_is_declared_as_a_method() {
        let py = "class A:\n    x = lambda self: 1\n\n    def m(self):\n        y = lambda: 2\n        return y\n";
        assert_eq!(
            declared_labels("a.py", py),
            ["class A", "fn A::x", "fn A::m"]
        );
    }

    #[test]
    fn a_rust_impl_for_an_array_or_tuple_is_named_by_the_whole_type() {
        let rs = "impl<T> Tr for [T; 3] {\n    fn c(&self) {}\n}\nimpl Tr for (A, B) {\n    fn d(&self) {}\n}\n";
        assert_eq!(
            declared_labels("a.rs", rs),
            ["impl [T; 3]", "fn [T; 3]::c", "impl (A, B)", "fn (A, B)::d"]
        );
    }

    #[test]
    fn a_rust_impl_for_a_reference_with_a_lifetime_is_named_by_the_type_it_refers_to() {
        let rs = "impl<'a, T> Tr for &'a Sq<T> {\n    fn c(&self) {}\n}\nimpl<'a> Tr for &'a mut Sq {\n    fn d(&self) {}\n}\nimpl Tr for &'static str {\n    fn e(&self) {}\n}\n";
        assert_eq!(
            declared_labels("a.rs", rs),
            [
                "impl Sq",
                "fn Sq::c",
                "impl Sq",
                "fn Sq::d",
                "impl str",
                "fn str::e"
            ]
        );
    }

    #[test]
    fn a_rust_impl_for_a_primitive_or_a_function_type_is_named_by_that_type() {
        let rs = "impl Tr for u8 {\n    fn h(&self) {}\n}\nimpl Tr for fn(u8) -> u8 {\n    fn d(&self) {}\n}\n";
        assert_eq!(
            declared_labels("a.rs", rs),
            [
                "impl u8",
                "fn u8::h",
                "impl fn(u8) -> u8",
                "fn fn(u8) -> u8::d"
            ]
        );
    }

    #[test]
    fn a_cpp_call_with_template_arguments_is_not_a_declaration() {
        let cpp = "void run(Out& outs) {\n    auto* p = outs[0].GetData<float>();\n    auto n = j[\"a\"].get<int>();\n}\n";
        assert_eq!(declared_labels("a.cpp", cpp), ["fn run"]);
    }

    #[test]
    fn a_kotlin_class_is_cut_into_its_functions_as_a_java_class_is() {
        let kt = "package x\n\nclass K {\n    fun m() {\n        one()\n    }\n\n    fun n() {\n        two()\n    }\n}\n";
        let labels: Vec<String> = chunk_source(Path::new("K.kt"), kt, &Config::default())
            .iter()
            .map(|c| c.symbol.as_ref().map(Symbol::label).unwrap_or_default())
            .collect();
        assert_eq!(labels, ["", "fn K::m", "fn K::n"]);
    }

    #[test]
    fn a_cpp_conversion_operator_is_declared_by_its_type() {
        let cpp = "struct S {\n  explicit operator bool() const { return ok(); }\n  operator std::string() const { return str(); }\n};\nS::operator bool() const { return ok2(); }\n";
        assert_eq!(
            declared_labels("a.cpp", cpp),
            [
                "struct S",
                "fn S::operator bool",
                "fn S::operator std::string",
                "fn S::operator bool"
            ]
        );
    }

    #[test]
    fn a_ruby_operator_method_is_declared_by_its_symbol() {
        let rb = "class V\n  def ==(o)\n    same(o)\n  end\n\n  def [](i)\n    at(i)\n  end\n\n  def -@\n    neg\n  end\n\n  def call(x) = go(x)\nend\n";
        assert_eq!(
            declared_labels("a.rb", rb),
            ["class V", "fn V::==", "fn V::[]", "fn V::-@", "fn V::call"]
        );
    }

    #[test]
    fn a_ruby_attr_and_define_method_call_declares_the_methods_it_makes() {
        let rb = "class V\n  attr_reader :id, :name\n  attr_accessor :total\n  define_method(:dyn) { |a| a + 1 }\n  define_method :other do\n    1\n  end\n  other.attr_reader :not_mine\n  helper :nope\nend\n";
        assert_eq!(
            declared_labels("a.rb", rb),
            [
                "class V",
                "fn V::id",
                "fn V::name",
                "fn V::total",
                "fn V::dyn",
                "fn V::other"
            ]
        );
    }

    #[test]
    fn a_ruby_class_built_by_a_call_is_declared_with_its_methods() {
        let rb = "class Shop\n  Point = Struct.new(:x) do\n    def far; end\n  end\n  NotFound = Class.new(StandardError)\n  Pair = Data.define(:a, :b)\n  LIMIT = Point.new(3)\nend\n";
        assert_eq!(
            declared_labels("a.rb", rb),
            [
                "class Shop",
                "struct Shop::Point",
                "fn Shop::Point::far",
                "class Shop::NotFound",
                "class Shop::Pair",
                "const Shop::LIMIT",
            ]
        );
    }

    #[test]
    fn a_ruby_method_alias_and_a_method_defined_by_a_string_are_declared() {
        let rb = "class A\n  alias size length\n  alias :== :eql?\n  alias $new $old\n  alias_method :empty?, :blank?\n  alias_method \"full\", \"any?\"\n  define_method(\"open\") { 1 }\n  define_method(\"#{x}_at\") { 1 }\n  puts \"plain\"\nend\n";
        assert_eq!(
            declared_labels("a.rb", rb),
            [
                "class A",
                "fn A::size",
                "fn A::==",
                "fn A::empty?",
                "fn A::full",
                "fn A::open",
            ]
        );
    }

    #[test]
    fn a_ruby_setter_method_is_declared_with_its_equals_sign() {
        let rb = "class V\n  def size=(n)\n    @n = check(n)\n  end\n\n  def self.mode=(m)\n    @m = m\n  end\n\n  def size\n    @n\n  end\nend\n";
        assert_eq!(
            declared_labels("a.rb", rb),
            ["class V", "fn V::size=", "fn V::mode=", "fn V::size"]
        );
    }

    #[test]
    fn a_javascript_computed_method_name_is_not_declared_as_its_first_identifier() {
        let js = "class Box {\n  [Symbol.iterator]() { return 1; }\n  [key]() { return 2; }\n  open() { return 3; }\n}\n";
        assert_eq!(declared_labels("a.js", js), ["class Box", "fn Box::open"]);
    }

    #[test]
    fn a_javascript_private_method_is_declared_without_the_hash() {
        let js = "class Box {\n  #secret() { return 2; }\n}\n";
        assert_eq!(declared_labels("a.js", js), ["class Box", "fn Box::secret"]);
    }

    #[test]
    fn a_struct_inside_a_typedef_is_not_named_by_the_alias() {
        let c = "typedef struct Point { int x; } Point2;\n\ntypedef struct { int q; } Anon;\n";
        assert_eq!(
            declared_labels("a.c", c),
            ["type Point2", "struct Point", "type Anon"]
        );
    }

    #[test]
    fn every_name_of_a_c_typedef_is_declared() {
        let c = "typedef struct node { int v; } node_t, *node_p;\ntypedef unsigned long ulong_t, *ulong_p;\ntypedef int (*cmp_t)(int, int);\n";
        assert_eq!(
            declared_labels("a.c", c),
            [
                "type node_t",
                "type node_p",
                "struct node",
                "type ulong_t",
                "type ulong_p",
                "type cmp_t",
            ]
        );
    }

    #[test]
    fn a_scala_auxiliary_constructor_is_named_by_its_class() {
        let scala = "class Store(val name: String) {\n  def this() = this(\"default\")\n}\n";
        assert_eq!(
            declared_labels("Store.scala", scala),
            ["class Store", "val Store::name", "fn Store::Store"]
        );
    }

    #[test]
    fn a_c_function_returning_a_function_pointer_is_still_a_function() {
        let c = "int (*make(int x))(int);\n\nint (*pick(int x))(int) {\n    return 0;\n}\n";
        assert_eq!(declared_labels("a.c", c), ["fn make", "fn pick"]);
    }

    #[test]
    fn a_c_or_cpp_prototype_returning_a_pointer_or_reference_is_a_function() {
        let c = "int plain(int a);\nchar *dupstr(const char *s);\nstruct node **roots(void);\n";
        assert_eq!(
            declared_labels("a.h", c),
            ["fn plain", "fn dupstr", "fn roots"]
        );
        let cpp =
            "class K {\n public:\n  K& self();\n  const int* ptr() const;\n  int plain();\n};\n";
        assert_eq!(
            declared_labels("a.hpp", cpp),
            ["class K", "fn K::self", "fn K::ptr", "fn K::plain"]
        );
    }

    #[test]
    fn a_ruby_class_named_by_a_scope_keeps_the_whole_name() {
        let src = "class Billing::Invoice\n  def pay\n  end\nend\n\nmodule Billing::Util\nend\n";
        assert_eq!(
            declared_labels("a.rb", src),
            [
                "class Billing::Invoice",
                "fn Billing::Invoice::pay",
                "mod Billing::Util"
            ]
        );
    }

    #[test]
    fn a_cpp_header_named_dot_h_is_read_as_cpp_and_a_c_one_as_c() {
        let cpp = "#pragma once\nnamespace ui {\nclass Widget {\n public:\n  void draw();\n};\n}\n";
        let labels = |file: &str, src: &str| -> Vec<String> {
            let config = Config::default();
            chunk_source(Path::new(file), src, &config)
                .iter()
                .flat_map(|c| c.declarations.iter().map(|d| d.symbol.label()))
                .collect()
        };
        assert!(labels("w.h", cpp).contains(&"fn ui::Widget::draw".to_string()));
        let c = "#include <stdio.h>\n// class Foo { ... } is C++\nint add(int a, int b);\nstruct node *make(void);\n";
        let mut found = labels("a.h", c);
        found.sort();
        found.dedup();
        assert_eq!(found, ["fn add", "fn make"]);
    }

    #[test]
    fn a_header_with_an_enum_class_or_a_virtual_method_is_read_as_cpp() {
        for (h, expected) in [
            (
                "#pragma once\nenum class Mode { Read };\n",
                vec!["enum Mode", "enum Mode::Read"],
            ),
            (
                "struct Shape {\n    virtual ~Shape();\n};\n",
                vec!["struct Shape", "fn Shape::~Shape"],
            ),
        ] {
            assert_eq!(declared_labels("a.h", h), expected, "{h}");
        }
    }

    #[test]
    fn a_file_scoped_namespace_names_what_follows_it() {
        let cs = "using System;\n\nnamespace App.Models;\n\npublic class Store\n{\n    public void Load() {}\n}\n";
        assert_eq!(
            declared_labels("a.cs", cs),
            [
                "mod App.Models",
                "class App.Models::Store",
                "fn App.Models::Store::Load"
            ]
        );
        let php = "<?php\nnamespace App\\Models;\n\nclass User {\n    public function save() {}\n}\n\nfunction helper() {}\n";
        assert_eq!(
            declared_labels("a.php", php),
            [
                "mod App\\Models",
                "class App\\Models::User",
                "fn App\\Models::User::save",
                "fn App\\Models::helper"
            ]
        );
    }

    #[test]
    fn a_small_file_with_a_file_scoped_namespace_names_every_declaration_under_it() {
        let php = "<?php\nnamespace App;\n\nenum Suit { case H; }\n";
        assert_eq!(
            declared_labels("a.php", php),
            ["mod App", "enum App::Suit", "enum App::Suit::H"]
        );
        let cs = "namespace App;\n\npublic interface IStore { void Load(); }\n";
        assert_eq!(
            declared_labels("a.cs", cs),
            ["mod App", "interface App::IStore", "fn App::IStore::Load"]
        );
    }

    #[test]
    fn a_second_file_scoped_namespace_does_not_nest_in_the_first() {
        let php = "<?php\nnamespace A;\n\nclass X {\n    public function m() {}\n}\n\nnamespace B;\n\nclass Y {\n    public function n() {}\n}\n\nfunction f() {}\n";
        assert_eq!(
            declared_labels("a.php", php),
            [
                "mod A",
                "class A::X",
                "fn A::X::m",
                "mod B",
                "class B::Y",
                "fn B::Y::n",
                "fn B::f"
            ]
        );
        let small = "<?php\nnamespace A;\nenum E { case P; }\nnamespace B;\nenum F { case Q; }\n";
        assert_eq!(
            declared_labels("b.php", small),
            [
                "mod A",
                "enum A::E",
                "enum A::E::P",
                "mod B",
                "enum B::F",
                "enum B::F::Q"
            ]
        );
    }

    #[test]
    fn a_css_file_is_cut_between_rules_not_inside_them() {
        let mut css = String::from("/* theme */\n:root { --c: red; }\n");
        for i in 0..40 {
            css.push_str(&format!(
                "\n/* rule {i} }} */\n.a{i},\n.b{i} {{\n  content: \"}}\";\n  color: red;\n  margin: 0;\n}}\n"
            ));
        }
        css.push_str("\n@media (max-width: 3px) {\n");
        for i in 0..80 {
            css.push_str(&format!("  .m{i} {{\n    top: 0;\n  }}\n"));
        }
        css.push_str("}\n");
        let chunks = chunk_source(Path::new("a.css"), &css, &Config::default());
        assert!(chunks.len() > 3);
        for c in &chunks {
            let first = c.text.lines().next().unwrap();
            assert!(
                first.starts_with("/*")
                    || first.starts_with('.')
                    || first.starts_with(':')
                    || first.starts_with("@media")
                    || first.starts_with("  .m"),
                "{first}"
            );
            assert!(!c.text.starts_with(".b"), "{}", c.text);
        }
        // every line is kept once
        for (at, line) in css.lines().enumerate() {
            let covered = chunks
                .iter()
                .any(|c| c.start_line <= at + 1 && at < c.end_line);
            assert!(covered || line.trim().is_empty(), "line {}", at + 1);
        }
    }

    #[test]
    fn a_scss_file_is_cut_between_rules_with_its_line_comments_left_out_of_the_braces() {
        let mut scss = String::from("@use \"x\";\n$c: red;\n");
        for i in 0..30 {
            scss.push_str(&format!(
                "\n// opens {{ and closes }}\n.card{i} {{\n  background: url(http://a.b/c.png); // {{ trailing\n  &:hover {{ color: $c; }}\n  .inner {{\n    margin: #{{$i}}px;\n  }}\n}}\n"
            ));
        }
        for name in ["a.scss", "a.less"] {
            let chunks = chunk_source(Path::new(name), &scss, &Config::default());
            assert!(chunks.len() > 2, "{name}");
            for c in &chunks[1..] {
                let first = c.text.lines().next().unwrap();
                assert!(first.starts_with("// opens"), "{name}: {first}");
            }
        }
        // in plain CSS `//` is no comment, so the same text is not cut that way
        let css = chunk_source(Path::new("a.css"), &scss, &Config::default());
        assert!(css.iter().any(|c| !c.text.starts_with("// opens")) || css.len() == 1);
    }

    #[test]
    fn a_long_inline_style_and_script_are_cut_as_css_and_javascript_are() {
        let mut page = String::from("<html>\n<head>\n<style>\n");
        for i in 0..40 {
            page.push_str(&format!(".r{i} {{\n  color: red;\n  margin: 0;\n}}\n"));
        }
        page.push_str("</style>\n</head>\n<body>\n<script>\n");
        for i in 0..40 {
            page.push_str(&format!("function f{i}() {{\n  return g{i}();\n}}\n"));
        }
        page.push_str("</script>\n<p>end</p>\n</body>\n</html>\n");
        let chunks = chunk_source(Path::new("a.html"), &page, &Config::default());
        let style = chunks
            .iter()
            .filter(|c| c.text.contains("color: red"))
            .collect::<Vec<_>>();
        assert!(style.len() > 1);
        for c in &style {
            assert!(c.text.starts_with(".r"), "{}", c.text);
        }
        // a function is declared once, in a chunk that starts at it
        let found: Vec<_> = chunks
            .iter()
            .flat_map(|c| c.declarations.iter())
            .filter(|d| d.symbol.label() == "fn f7")
            .collect();
        assert_eq!(found.len(), 1);
        assert!(
            chunks
                .iter()
                .any(|c| c.text.starts_with("function f7()") && c.start_line == found[0].start_line)
        );
        // a short style stays with its page
        let small = "<style>\n.a { color: red; }\n</style>\n<p>x</p>\n";
        let one = chunk_source(Path::new("a.html"), small, &Config::default());
        assert_eq!(one.len(), 1);
    }

    #[test]
    fn a_php_constant_is_declared_in_its_class_enum_or_interface() {
        let php = "<?php\nconst TOP = 1;\n\nclass K {\n    public const A = 1, B = 2;\n    private const string C = 'c';\n    public function m() { return self::A; }\n}\n\nenum E: int {\n    case X = 1;\n    const D = self::X;\n    public function n() { return 1; }\n}\n\ninterface I { const V = 1; public function o(); }\n";
        assert_eq!(
            declared_labels("a.php", php),
            [
                "const TOP",
                "class K",
                "const K::A",
                "const K::B",
                "const K::C",
                "fn K::m",
                "enum E",
                "enum E::X",
                "const E::D",
                "fn E::n",
                "interface I",
                "const I::V",
                "fn I::o"
            ]
        );
    }

    #[test]
    fn a_php_property_and_a_defined_constant_are_declared() {
        let php = "<?php\nnamespace App;\ndefine('MAX', 1);\nif (!defined('MIN')) {\n    \\define(\"MIN\", 0);\n}\nclass A {\n    public string $name;\n    private static ?int $a = null, $b;\n    function m() {\n        $local = 1;\n        define('INNER', 2);\n    }\n}\n";
        assert_eq!(
            declared_labels("a.php", php),
            [
                "mod App",
                "const MAX",
                "const MIN",
                "class App::A",
                "property App::A::name",
                "property App::A::a",
                "property App::A::b",
                "fn App::A::m",
            ]
        );
    }

    #[test]
    fn a_python_type_alias_is_declared() {
        let py = "type Vec[T] = list[T]\ntype Id = int\ntype(x)\ntype(x).cache = 1\n";
        assert_eq!(declared_labels("a.py", py), ["type Vec", "type Id"]);
    }

    #[test]
    fn a_scala_package_object_holds_its_members() {
        let scala = "package object util {\n  def pad(n: Int): String = \" \" * n\n}\n";
        assert_eq!(
            declared_labels("a.scala", scala),
            ["object util", "fn util::pad"]
        );
    }

    #[test]
    fn an_anonymous_scala_given_is_named_as_the_compiler_names_it() {
        let scala = "given Show[Int] with\n  def show(t: Int): String = t.toString\n\ngiven [T](using o: Ord[T]): Show[List[T]] with\n  def show(xs: List[T]): String = xs.toString\n\ngiven Ordering[Foo] = Ordering.by(_.k)\n\ngiven intOrd: Ordering[Int] with\n  def compare(a: Int, b: Int): Int = a - b\n";
        assert_eq!(
            declared_labels("a.scala", scala),
            [
                "fn given_Show_Int",
                "fn given_Show_Int::show",
                "fn given_Show_List",
                "fn given_Show_List::show",
                "fn given_Ordering_Foo",
                "fn intOrd",
                "fn intOrd::compare"
            ]
        );
    }

    #[test]
    fn a_toml_file_is_cut_before_a_table_header() {
        let mut toml = String::new();
        for i in 0..12 {
            toml.push_str(&format!("[[package]]\nname = \"p{i}\"\n"));
            for j in 0..8 {
                toml.push_str(&format!("k{j} = {j}\n"));
            }
            toml.push('\n');
        }
        let chunks = chunk_source(Path::new("Cargo.toml"), &toml, &Config::default());
        assert!(chunks.len() > 1);
        for c in &chunks {
            assert!(c.text.starts_with("[[package]]"), "{}", c.text);
        }
    }

    #[test]
    fn a_ruby_class_named_from_the_top_level_leaves_out_the_leading_colons() {
        let src = "module ::Top\n  def helper\n  end\nend\n\nclass ::Billing::Invoice\nend\n";
        assert_eq!(
            declared_labels("a.rb", src),
            ["mod Top", "fn Top::helper", "class Billing::Invoice"]
        );
    }

    #[test]
    fn a_c_function_pointer_field_is_a_field_not_a_function() {
        let c = "struct buffer {\n    size_t len;\n    void (*on_full)(struct buffer *);\n};\n\nint compute(int x);\n";
        assert_eq!(declared_labels("a.c", c), ["struct buffer", "fn compute"]);
    }

    #[test]
    fn a_c_declarator_is_not_a_second_declaration_of_its_function() {
        let c = "int apply(int (*f)(int), int x) {\n    return f(x);\n}\n";
        assert_eq!(declared_labels("a.c", c), ["fn apply"]);
        let cpp = "int geo::helper(int a) {\n    return a;\n}\n";
        assert_eq!(declared_labels("a.cpp", cpp), ["fn geo::helper"]);
        let call = "class Box {\n  int as() const { return static_cast<int>(v); }\n};\n";
        assert_eq!(declared_labels("a.cpp", call), ["class Box", "fn Box::as"]);
    }

    #[test]
    fn a_cpp_concept_is_declared_as_a_concept() {
        let cpp = "template <class T>\nconcept Num = requires(T t) { t + 1; };\n";
        assert_eq!(declared_labels("a.cpp", cpp), ["concept Num"]);
    }

    #[test]
    fn a_cpp_member_specialization_is_named_as_its_template_is() {
        let cpp = "template <>\nvoid Box::put<int>(int v) {}\n";
        assert_eq!(declared_labels("a.cpp", cpp), ["fn Box::put"]);
    }

    #[test]
    fn a_cpp_member_defaulted_outside_its_class_is_declared() {
        let cpp =
            "auto Foo::operator<=>(const Foo& o) const = default;\nbool (*check)(int) = nullptr;\n";
        assert_eq!(
            declared_labels("a.cpp", cpp),
            ["fn Foo::operator<=>", "var check"]
        );
    }

    #[test]
    fn a_template_member_defined_outside_its_class_is_named_as_inside_it() {
        let src = "template <typename T>\nclass Box {\n  T get() const { return v_; }\n};\n\n\
                   template <typename T>\nvoid Box<T>::put(T v) { v_ = v; }\n\n\
                   void Box<int>::clear() {}\n\
                   bool Box<int>::operator<(const Box &o) const { return true; }\n";
        assert_eq!(
            declared_labels("a.cpp", src),
            [
                "class Box",
                "fn Box::get",
                "fn Box::put",
                "fn Box::clear",
                "fn Box::operator<"
            ]
        );
    }

    #[test]
    fn a_type_parameter_is_not_a_declaration() {
        let go = "type Set[T comparable] struct {\n\titems map[T]struct{}\n}\n\n\
                  func Map[T, U any](xs []T) []U {\n\treturn nil\n}\n";
        assert_eq!(declared_labels("a.go", go), ["type Set", "fn Map"]);
        let cpp = "class Box {\n  template <typename U>\n  U as() const { return U(v); }\n};\n";
        assert_eq!(declared_labels("a.cpp", cpp), ["class Box", "fn Box::as"]);
        let scala = "sealed trait Tree[+A]\n\ntype Pair[A] = (A, A)\n";
        assert_eq!(
            declared_labels("a.scala", scala),
            ["trait Tree", "type Pair"]
        );
    }

    #[test]
    fn a_record_is_a_declaration_with_its_members() {
        let java = "public record Point(int x, int y) {\n    public int sum() {\n        return x + y;\n    }\n}\n";
        assert_eq!(
            declared_labels("Point.java", java),
            ["record Point", "fn Point::sum"]
        );
        let cs =
            "public record Item(string Name, int Qty)\n{\n    public int Total() => Qty * 2;\n}\n";
        assert_eq!(
            declared_labels("a.cs", cs),
            [
                "record Item",
                "property Item::Name",
                "property Item::Qty",
                "fn Item::Total"
            ]
        );
    }

    #[test]
    fn a_struct_named_in_a_variable_or_a_parameter_is_not_declared() {
        let c = "struct point {\n    int x;\n};\n\nstatic struct point origin = {0};\n\n\
                 int dist(struct point *a)\n{\n    struct point c = *a;\n    enum mode m = A;\n    return c.x;\n}\n";
        assert_eq!(
            declared_labels("a.c", c),
            ["struct point", "var origin", "fn dist"]
        );
        let cpp = "class Shape {\n};\n\nint total(class Shape *s)\n{\n    return 1;\n}\n";
        assert_eq!(declared_labels("a.cpp", cpp), ["class Shape", "fn total"]);
    }

    #[test]
    fn a_bound_or_a_turbofish_in_rust_is_not_a_declaration() {
        let rust = "struct Wrap<T> {\n    b: T,\n}\n\nfn run<F>(f: F) -> usize\nwhere\n    F: for<'a> FnOnce(&'a str) -> usize,\n{\n    \
                    let w = Wrap::<u8> { b: 1 };\n    f(\"a\") + usize::from(w.b)\n}\n";
        assert_eq!(declared_labels("a.rs", rust), ["struct Wrap", "fn run"]);
    }

    #[test]
    fn a_type_that_a_case_or_a_signature_only_names_is_not_declared() {
        let go = "type Foo struct{}\n\nfunc describe(v interface{}) string {\n\tswitch v.(type) {\n\tcase Foo:\n\t\treturn \"foo\"\n\t}\n\treturn \"\"\n}\n";
        assert_eq!(declared_labels("a.go", go), ["type Foo", "fn describe"]);
        let scala = "object Util {\n  def run(cb: (Int, String) => Unit): Unit = {\n    cb(1, \"a\")\n  }\n}\n";
        assert_eq!(
            declared_labels("a.scala", scala),
            ["object Util", "fn Util::run"]
        );
        let ts = "interface Ctor {\n  new (x: number): Foo;\n  get(y: string): Bar;\n}\n";
        assert_eq!(
            declared_labels("a.ts", ts),
            ["interface Ctor", "fn Ctor::get"]
        );
    }

    #[test]
    fn an_include_guard_is_not_a_declaration() {
        let header = "#ifndef POINT_H\n#define POINT_H\n\nint dist(int a, int b);\n\n\
                      static inline int twice(int a)\n{\n    return a + a;\n}\n\n#endif\n";
        assert_eq!(
            declared_labels("point.h", header),
            ["macro POINT_H", "fn dist", "fn twice"]
        );
        let c = "int f(int a)\n{\n#ifdef DEBUG\n    a += 1;\n#endif\n    return a;\n}\n";
        assert_eq!(declared_labels("a.c", c), ["fn f"]);
    }

    #[test]
    fn a_type_in_a_cast_is_not_declared() {
        let c = "typedef struct node { int v; } node_t;\n\nint f(void *p)\n{\n    node_t *n = (node_t *)p;\n    \
                 return n->v + (int)sizeof(node_t);\n}\n";
        assert_eq!(
            declared_labels("a.c", c),
            ["type node_t", "struct node", "fn f"]
        );
        let cpp = "class Box {};\n\nint g(void *p)\n{\n    Box *b = static_cast<Box *>(p);\n    \
                   return sizeof(Box) + (b != nullptr);\n}\n";
        assert_eq!(declared_labels("a.cpp", cpp), ["class Box", "fn g"]);
    }

    #[test]
    fn a_scala_value_is_declared_under_its_name_and_not_that_of_its_type() {
        let scala = "object Config {\n  val limit: Int = 5\n  var name: String = \"x\"\n  \
                     lazy val cache: Map[String, Int] = Map()\n  def area(r: Double): Double = r\n}\n";
        assert_eq!(
            declared_labels("a.scala", scala),
            [
                "object Config",
                "val Config::limit",
                "val Config::name",
                "val Config::cache",
                "fn Config::area",
            ]
        );
    }

    #[test]
    fn a_typescript_enum_is_not_declared_again_under_its_first_member() {
        let ts = "export enum Color {\n  Red,\n  Green,\n  Blue,\n}\n";
        assert_eq!(
            declared_labels("a.ts", ts),
            [
                "enum Color",
                "enum Color::Red",
                "enum Color::Green",
                "enum Color::Blue",
            ]
        );
        let assigned = "enum Level {\n  Low = 1,\n  High = 2,\n}\n";
        assert_eq!(
            declared_labels("a.ts", assigned),
            ["enum Level", "enum Level::Low", "enum Level::High"]
        );
    }

    #[test]
    fn a_typescript_enum_member_is_declared_with_or_without_a_value() {
        let ts = "enum Color {\n  Red,\n  Green = 2,\n  Blue // last\n}\nconst c = { a: x.b, d: x.e };\n";
        assert_eq!(
            declared_labels("a.ts", ts),
            [
                "enum Color",
                "enum Color::Red",
                "enum Color::Green",
                "enum Color::Blue",
            ]
        );
    }

    #[test]
    fn a_java_enum_constant_is_declared_as_an_enum_member_like_a_rust_variant() {
        let java = "enum Color {\n    RED,\n    GREEN\n}\n";
        assert_eq!(
            declared_labels("Color.java", java),
            ["enum Color", "enum Color::RED", "enum Color::GREEN"]
        );
    }

    #[test]
    fn a_java_static_final_field_is_a_constant_like_one_of_an_interface() {
        let java = "class K {\n    static final int MAX = 1;\n    public static final String A = \"a\", B = \"b\";\n    private final int size = 2;\n    static int count;\n}\ninterface J {\n    int C = 1, D = 2;\n}\n";
        assert_eq!(
            declared_labels("K.java", java),
            [
                "class K",
                "const K::MAX",
                "const K::A",
                "const K::B",
                "interface J",
                "const J::C",
                "const J::D",
            ]
        );
    }

    #[test]
    fn a_kotlin_enum_entry_is_declared_as_an_enum_member_like_a_java_constant() {
        let kotlin = "enum class Color {\n    RED,\n    GREEN(\"g\")\n}\n";
        assert_eq!(
            declared_labels("Color.kt", kotlin),
            ["enum Color", "enum Color::RED", "enum Color::GREEN"]
        );
    }

    #[test]
    fn a_dotted_namespace_is_named_whole() {
        let cs = "namespace Acme.Billing\n{\n    public class Invoice\n    {\n        public int Total()\n        {\n            return 1;\n        }\n    }\n}\n";
        assert_eq!(
            declared_labels("a.cs", cs),
            [
                "mod Acme.Billing",
                "class Acme.Billing::Invoice",
                "fn Acme.Billing::Invoice::Total"
            ]
        );
        let cpp = "namespace net::http {\nclass Client {\n public:\n  int get() {\n    return 1;\n  }\n};\n}\n";
        assert_eq!(
            declared_labels("a.cpp", cpp),
            [
                "mod net::http",
                "class net::http::Client",
                "fn net::http::Client::get"
            ]
        );
        let php = "<?php\nnamespace App\\Http;\n\nclass Controller {\n    public function index() {\n        return 1;\n    }\n}\n";
        assert!(
            declared_labels("a.php", php).contains(&"mod App\\Http".to_string()),
            "{:?}",
            declared_labels("a.php", php)
        );
    }

    #[test]
    fn a_go_method_is_named_by_its_receiver_type() {
        let go = "package store\n\ntype Set struct{}\n\nfunc (s *Set) Add(v int) {\n\t_ = v\n}\n\n\
                  func (Set) Len() int {\n\treturn 0\n}\n";
        assert_eq!(
            declared_labels("a.go", go),
            ["type Set", "fn Set::Add", "fn Set::Len"]
        );
    }

    #[test]
    fn a_rust_associated_type_is_declared_in_its_trait_as_in_an_impl() {
        let rs = "trait Load {\n    type Out;\n    type Item: Clone;\n    fn load(x: &Self::Out) -> Self::Item;\n}\nimpl Load for S {\n    type Out = u8;\n}\n";
        assert_eq!(
            declared_labels("a.rs", rs),
            [
                "trait Load",
                "type Load::Out",
                "type Load::Item",
                "fn Load::load",
                "impl S",
                "type S::Out",
            ]
        );
    }

    #[test]
    fn a_rust_local_constant_or_static_is_not_declared() {
        let rs = "const TOP: u8 = 1;\n\nfn load() {\n    const LIMIT: u8 = 3;\n    static HOLD: u8 = 1;\n    let local = 2;\n    LIMIT + HOLD + local\n}\n\n\
                  impl Store {\n    const CAP: usize = 4;\n}\n";
        assert_eq!(
            declared_labels("a.rs", rs),
            ["const TOP", "fn load", "impl Store", "const Store::CAP"]
        );
    }

    #[test]
    fn a_go_local_constant_is_not_declared_as_a_package_constant_is() {
        let go = "package store\n\nconst Top = 1\n\nfunc load() {\n\tconst Limit = 3\n\t_ = Limit\n}\n\n\
                  func (s *Set) Add() {\n\tconst (\n\t\tInner = 2\n\t)\n}\n";
        assert_eq!(
            declared_labels("a.go", go),
            ["const Top", "fn load", "fn Set::Add"]
        );
    }

    #[test]
    fn a_go_package_variable_is_declared_like_a_constant_and_a_local_is_not() {
        let go = "package store\n\nvar Version = \"1\"\n\nvar (\n\tDefault = 2\n\tmax int\n)\n\n\
                  const Limit = 3\n\nfunc load() {\n\tvar local int\n\t_ = local\n}\n";
        assert_eq!(
            declared_labels("a.go", go),
            [
                "var Version",
                "var Default",
                "var max",
                "const Limit",
                "fn load",
            ]
        );
    }

    #[test]
    fn every_name_of_a_go_package_variable_or_constant_is_declared() {
        let go = "package main\n\nvar a, b = 1, 2\n\nconst (\n\tC, D = iota, iota\n\tE, _\n)\n\nvar ErrX, ErrY error\n\nvar _ Reader = (*File)(nil)\n\nfunc run() {\n\tvar x, y int\n}\n";
        assert_eq!(
            declared_labels("a.go", go),
            [
                "var a", "var b", "const C", "const D", "const E", "var ErrX", "var ErrY",
                "fn run",
            ]
        );
    }

    #[test]
    fn a_kotlin_secondary_constructor_is_named_by_its_class_like_a_java_one() {
        let kt = "class Box(val item: Int) {\n    constructor(x: Int, y: Int) : this(x) {\n        println(y)\n    }\n}\n";
        assert_eq!(
            declared_labels("a.kt", kt),
            ["class Box", "val Box::item", "fn Box::Box"]
        );
    }

    #[test]
    fn a_function_in_a_module_level_object_is_named_by_its_key() {
        let js = "module.exports = {\n  parse: function (text) {\n    return text;\n  },\n  \
                  run: () => 1,\n  name: 'x',\n};\n\
                  function load() {\n  return { go: function () {} };\n}\n";
        assert_eq!(
            declared_labels("a.js", js),
            ["fn parse", "fn run", "fn load"]
        );
    }

    #[test]
    fn a_function_assigned_to_a_property_or_a_name_is_named_by_it() {
        let js = "module.exports.parse = function (text) {\n  return text.trim();\n};\n";
        assert_eq!(declared_labels("a.js", js), ["fn parse"]);
        let py = "double = lambda x: x * 2\n\ndef run():\n    helper = lambda x: x\n    return helper(1)\n";
        assert_eq!(declared_labels("a.py", py), ["fn double", "fn run"]);
    }

    #[test]
    fn a_class_or_function_that_is_the_whole_module_is_declared_once_by_its_own_name() {
        for (js, expected) in [
            (
                "module.exports = class Store {\n  load() {}\n};\n",
                vec!["class Store", "fn Store::load"],
            ),
            (
                "exports = module.exports = function createApp() {\n};\n",
                vec!["fn createApp"],
            ),
            ("module.exports = function () {};\n", vec!["fn exports"]),
            (
                "const Final = exports.default = class NodePath {\n  get() {}\n};\n",
                vec!["class NodePath", "fn NodePath::get"],
            ),
            (
                "const A = class B {\n  load() {}\n};\n",
                vec!["class A", "fn A::load"],
            ),
        ] {
            assert_eq!(declared_labels("a.js", js), expected, "{js}");
        }
    }

    #[test]
    fn a_ruby_module_and_class_are_named_by_their_constant() {
        let ruby = "module Greeting\n  def hello(name)\n    name\n  end\nend\n\n\
                    class Account\n  def deposit(amount)\n    amount\n  end\nend\n";
        assert_eq!(
            declared_labels("a.rb", ruby),
            [
                "mod Greeting",
                "fn Greeting::hello",
                "class Account",
                "fn Account::deposit"
            ]
        );
    }

    #[test]
    fn a_string_that_starts_a_method_body_is_not_its_documentation() {
        let ruby = "def hello(name)\n  \"hi #{name}\"\nend\n";
        let chunks = chunk_source(Path::new("a.rb"), ruby, &Config::default());
        assert!(chunks.iter().all(|c| c.text != "hi #{name}"), "{chunks:?}");
    }

    #[test]
    fn a_destructor_is_a_function_named_with_its_tilde() {
        let cpp = "class Res {\npublic:\n    Res() {}\n    ~Res() {}\n};\n";
        assert_eq!(
            declared_labels("a.cpp", cpp),
            ["class Res", "fn Res::Res", "fn Res::~Res"]
        );
        let cs = "public class Box\n{\n    ~Box()\n    {\n    }\n}\n";
        assert_eq!(declared_labels("a.cs", cs), ["class Box", "fn Box::~Box"]);
    }

    #[test]
    fn a_c_plus_plus_operator_is_named_by_its_operator() {
        let free = "bool operator==(const Box& a, const Box& b) {\n    return true;\n}\n";
        assert_eq!(declared_labels("a.cpp", free), ["fn operator=="]);
        let member =
            "class Point {\n    Point operator-() const {\n        return *this;\n    }\n};\n";
        assert_eq!(
            declared_labels("a.cpp", member),
            ["class Point", "fn Point::operator-"]
        );
    }

    #[test]
    fn a_macro_that_defines_a_function_is_a_macro() {
        let c = "#define MAKE_GETTER(name, field) \\\n    int get_##name(Node *n) { \\\n        return n->field; }\n";
        assert_eq!(declared_labels("a.c", c), ["macro MAKE_GETTER"]);
    }

    #[test]
    fn an_object_holds_its_members() {
        let scala = "object Geometry {\n  def area(r: Double): Double = r\n  val Pi = 3.14\n}\n";
        assert_eq!(
            declared_labels("a.scala", scala),
            ["object Geometry", "fn Geometry::area", "val Geometry::Pi"]
        );
    }

    #[test]
    fn a_page_declares_only_the_functions_of_its_javascript_scripts() {
        let html = "<script type=\"text/template\">\nfunction tmpl() {}\n</script>\n\
                    <script type=\"application/json\">\nfunction json() {}\n</script>\n\
                    <script type=\"text/x-handlebars\">\nfunction hbs() {}\n</script>\n\
                    <script type=\"text/javascript\">\nfunction real() {}\n</script>\n";
        assert_eq!(declared_labels("page.html", html), ["fn real"]);
    }

    /// Each level of a nested function carries the names of every level above
    /// it, so a page whose script nests thousands of them deep stored names, and
    /// an index, that grew in the square of its length: 80 KB of page gave 47 MB
    /// of index against 0.2 MB for the same script in a `.js` file. The walk now
    /// stops at the same depth a script file's does. The page is read here
    /// through this one function, since cutting a page nested even a few hundred
    /// levels deep overflows the stack of a test thread.
    #[cfg(feature = "treesitter")]
    #[test]
    fn a_page_declares_no_more_levels_of_its_script_than_a_script_file_does() {
        let deep = 4 * crate::semantic::MAX_DEPTH;
        let body = format!(
            "<script>\n{}\n{}\n</script>\n",
            "function a() {\n".repeat(deep),
            "}\n".repeat(deep)
        );
        let found = script_declarations(&body);
        let widest = found.iter().map(|d| d.symbol.label().len()).max().unwrap();
        assert!(
            widest <= 2 * crate::semantic::MAX_DEPTH,
            "{widest} characters in the widest name"
        );
        assert!(
            found.len() <= crate::semantic::MAX_DEPTH,
            "{} declarations",
            found.len()
        );
        // The script's own functions are still declared.
        assert!(found.iter().any(|d| d.symbol.label() == "fn a"));
    }

    #[test]
    fn a_page_with_an_upper_case_extension_declares_its_script_functions_too() {
        let html = "<script>\nfunction startApp() {}\n</script>\n";
        let found: Vec<String> = chunk_source(Path::new("PAGE.HTML"), html, &Config::default())
            .iter()
            .flat_map(|c| c.declarations.iter())
            .map(|d| d.symbol.label())
            .collect();
        assert_eq!(found, ["fn startApp"]);
    }

    #[test]
    fn a_page_declares_the_functions_of_its_script_at_their_lines_in_the_page() {
        let html = "<!DOCTYPE html>\n<html>\n<head>\n<script>\nfunction startApp() {\n  return 1;\n}\n\
                    const stopApp = () => 2;\n</script>\n</head>\n<body><p>hi</p></body>\n</html>\n";
        let mut spans: Vec<(String, usize, usize)> =
            chunk_source(Path::new("page.html"), html, &Config::default())
                .iter()
                .flat_map(|c| c.declarations.iter())
                .map(|d| (d.symbol.label(), d.start_line, d.end_line))
                .collect();
        spans.sort();
        spans.dedup();
        assert_eq!(
            spans,
            [
                ("fn startApp".to_string(), 5, 7),
                ("fn stopApp".to_string(), 8, 8),
            ]
        );
    }

    #[test]
    fn a_kotlin_interface_and_enum_class_are_named_by_their_keyword() {
        let kt = "interface Named {\n    fun name(): String\n}\n\n\
                  enum class Color { RED }\n\nfun interface Runner {\n    fun run()\n}\n\n\
                  class Box\n";
        assert_eq!(
            declared_labels("a.kt", kt),
            [
                "interface Named",
                "fn Named::name",
                "enum Color",
                "enum Color::RED",
                "interface Runner",
                "fn Runner::run",
                "class Box",
            ]
        );
    }

    #[test]
    fn a_kotlin_property_and_an_extension_function_are_declarations() {
        let kt = "package demo\n\nfun String.shout(): String = uppercase()\n\n\
                  val answer: Int = 42\n\nclass Box(val item: Int) {\n    val size: Int\n        get() = 1\n}\n";
        assert_eq!(
            declared_labels("a.kt", kt),
            [
                "fn String.shout",
                "val answer",
                "class Box",
                "val Box::item",
                "val Box::size"
            ]
        );
        let annotated =
            "@file:JvmName(\"Utils\")\n\npackage demo\n\nfun main() {\n    println(1)\n}\n";
        assert_eq!(declared_labels("Utils.kt", annotated), ["fn main"]);
    }

    #[test]
    fn a_kotlin_extension_property_is_named_with_its_receiver_as_a_function_is() {
        let kt = "val String.initial: Char get() = this[0]\nfun String.shout() = uppercase()\nval plain: String = \"\"\n";
        assert_eq!(
            declared_labels("a.kt", kt),
            ["val String.initial", "fn String.shout", "val plain"]
        );
    }

    #[test]
    fn a_php_abstract_method_is_named_by_its_class_like_a_concrete_one() {
        let php = "<?php\n\nabstract class Model {\n    protected static function boot(): void {\n        $n = 1;\n    }\n\n    abstract public function table(): string;\n}\n";
        assert_eq!(
            declared_labels("a.php", php),
            ["class Model", "fn Model::boot", "fn Model::table"]
        );
    }

    #[test]
    fn a_c_sharp_operator_and_conversion_are_named_by_their_symbol() {
        let cs = "public class Money\n{\n    public static Money operator +(Money a, Money b) => a;\n\
                  \x20   public static implicit operator int(Money m)\n    {\n        return 1;\n    }\n}\n";
        assert_eq!(
            declared_labels("a.cs", cs),
            [
                "class Money",
                "fn Money::operator +",
                "fn Money::implicit operator int"
            ]
        );
    }

    #[test]
    fn a_deeply_nested_block_loses_no_line_and_no_chunk_is_too_long() {
        let mut src = String::from("fn nest() {\n");
        for n in 1..=60 {
            src.push_str(&format!("    let f{n} = |x: u8| {{\n"));
        }
        src.push_str("        x\n");
        for _ in 1..=60 {
            src.push_str("    };\n");
        }
        src.push_str("}\n");
        let total = src.lines().count();
        let chunks = chunk_source(Path::new("a.rs"), &src, &Config::default());
        let mut covered = vec![false; total + 1];
        for c in &chunks {
            for seen in &mut covered[c.start_line..=c.end_line] {
                *seen = true;
            }
        }
        let missing: Vec<usize> = (1..=total).filter(|&l| !covered[l]).collect();
        assert!(missing.is_empty(), "lines {missing:?} are in no chunk");
        let long: Vec<(usize, usize)> = chunks
            .iter()
            .filter(|c| c.end_line - c.start_line + 1 > 50)
            .map(|c| (c.start_line, c.end_line))
            .collect();
        assert!(long.is_empty(), "chunks over 50 lines: {long:?}");
    }

    #[test]
    fn files_with_the_extensions_of_a_language_are_cut_as_that_language() {
        let ruby = "def build(x)\n  x + 1\nend\n";
        assert!(has(&cut_code("Tasks.rake", ruby), 1, 3, "fn build"));
        assert!(has(&cut_code("ripsem.gemspec", ruby), 1, 3, "fn build"));
        let python = "def load(path):\n    return path\n";
        assert!(has(&cut_code("setup.pyw", python), 1, 2, "fn load"));
        let cpp = "template <typename T>\nT twice(T x) {\n  return x + x;\n}\n";
        assert!(has(&cut_code("util.ipp", cpp), 1, 4, "fn twice"));
        assert!(has(&cut_code("util.tpp", cpp), 1, 4, "fn twice"));
    }

    #[test]
    fn a_bash_case_pattern_of_a_glob_and_a_quoted_space_does_not_lose_the_function() {
        let sh = "f() {\n  case \"$1\" in\n    --only=*' '*)\n      x=1\n    ;;\n  esac\n}\n\n\
                  g() {\n  :\n}\n";
        assert_eq!(declared_labels("a.sh", sh), ["fn f", "fn g"]);
    }

    #[test]
    fn a_bash_case_pattern_with_a_quoted_space_is_found_after_an_apostrophe_in_a_string() {
        let sh = "f() {\n  echo \"an alias's name\"\n  case \"$1\" in\n    --only=*' '*)\n      x=1\n    ;;\n  esac\n}\n\n\
                  g() {\n  :\n}\n";
        assert_eq!(declared_labels("a.sh", sh), ["fn f", "fn g"]);
    }

    #[test]
    fn a_bash_case_pattern_with_a_quoted_space_is_found_after_a_string_in_a_substitution() {
        let sh = "f() {\n  x=\"$(g \"$1\" \"an alias's name\")\"\n  case \"$1\" in\n    --only=*' '*)\n      x=1\n    ;;\n  esac\n}\n\n\
                  h() {\n  :\n}\n";
        assert_eq!(declared_labels("a.sh", sh), ["fn f", "fn h"]);
    }

    #[test]
    fn a_php_declaration_after_a_function_stays_under_the_file_namespace() {
        let php =
            "<?php\nnamespace A;\n\nfunction r() { return 1; }\ninterface I { function m(); }\n";
        assert_eq!(
            declared_labels("a.php", php),
            ["mod A", "fn A::r", "interface A::I", "fn A::I::m"]
        );
        let class =
            "<?php\nnamespace A;\n\nfunction r() { return 1; }\nclass C { function m() {} }\n";
        assert_eq!(
            declared_labels("a.php", class),
            ["mod A", "fn A::r", "class A::C", "fn A::C::m"]
        );
    }

    #[test]
    fn a_c_variable_at_the_top_of_a_file_is_declared_and_a_local_is_not() {
        let c = "int count;\nconst char *names[] = {\"a\"};\nstruct pt { int x; } origin;\nstatic const struct ops my_ops = {\n    .open = my_open,\n};\nint x1, *x2, x3 = 4;\nvoid (*handler)(int);\nint load(int);\n#ifdef FAST\nstatic int fast = 1;\n#endif\nint main(void) {\n    int local;\n    static int kept;\n    return 0;\n}\n";
        assert_eq!(
            declared_labels("a.c", c),
            [
                "var count",
                "var names",
                "var origin",
                "struct pt",
                "var my_ops",
                "var x1",
                "var x2",
                "var x3",
                "var handler",
                "fn load",
                "var fast",
                "fn main",
            ]
        );
        let cpp = "namespace app {\nstatic std::vector<int> all = make();\nclass W {\n    int size = 1;\n};\n}\nint app::W::total = 3;\ntemplate <class T> constexpr T pi = T(3);\n";
        assert_eq!(
            declared_labels("a.cpp", cpp),
            [
                "mod app",
                "var app::all",
                "class app::W",
                "var app::W::total",
                "var pi",
            ]
        );
    }

    #[test]
    fn a_c_function_headed_by_a_macro_is_named_by_what_the_macro_is_given() {
        let c = "SYSCALL_DEFINE3(read, unsigned int, fd, char __user *, buf,\n\t\tsize_t, count)\n{\n\treturn g(fd);\n}\nMODULE_LICENSE(\"GPL\");\nLIST_HEAD(all);\n";
        assert_eq!(declared_labels("a.c", c), ["fn read"]);
        let read = &chunk_source(Path::new("a.c"), c, &Config::default())[0].declarations[0];
        assert_eq!((read.start_line, read.end_line), (1, 5));
        let spec = crate::lang::detect(Path::new("a.c")).unwrap();
        let call = &crate::calls::call_sites(c, &spec)[0];
        assert_eq!(
            (
                call.callee.as_str(),
                call.enclosing.as_ref().map(Symbol::label)
            ),
            ("g", Some("fn read".to_string()))
        );
        let cpp = "TEST(Suite, First) {\n  a();\n}\nTEST_F(Fix, Second) {\n  b();\n}\nTEST_CASE(\"adds (two)\", \"[math]\") {\n  c();\n}\nBENCHMARK_F(Fix, Run)(State& s) {\n}\nBOOST_AUTO_TEST_CASE(boosted) {\n}\nstruct RGB {\n  RGB(Color) {}\n};\nvoid run() {\n  TEST(A, b);\n}\n";
        assert_eq!(
            declared_labels("a.cpp", cpp),
            [
                "fn Suite::First",
                "fn Fix::Second",
                "fn adds (two)",
                "fn Fix::Run",
                "fn boosted",
                "struct RGB",
                "fn RGB::RGB",
                "fn run",
            ]
        );
    }

    #[test]
    fn a_c_function_headed_by_a_macro_that_gives_no_name_is_named_after_the_macro() {
        let init = "NAPI_MODULE_INIT() {\n  return setup(env, exports);\n}\n";
        assert_eq!(declared_labels("a.c", init), ["fn NAPI_MODULE_INIT"]);
        let void = "MODULE_INIT(void) {\n  return register_all();\n}\n";
        assert_eq!(declared_labels("a.c", void), ["fn MODULE_INIT"]);
        let typed = "DEFINE_ALLOCATOR(struct inode, inode_cache) {\n  return make(1);\n}\n";
        assert_eq!(declared_labels("a.c", typed), ["fn DEFINE_ALLOCATOR"]);
        let unnamed = "TEST_CASE(\"\") {\n  a();\n}\n";
        assert_eq!(declared_labels("a.cpp", unnamed), ["fn TEST_CASE"]);
    }

    #[test]
    fn a_c_prototype_whose_name_starts_the_line_after_its_macros_is_declared() {
        let h = "FPDF_EXPORT unsigned long FPDF_CALLCONV\nFPDF_GetLastError();\nFPDF_EXPORT int FPDF_CALLCONV\nFPDF_Count(int a,\n           int b);\nFPDF_EXPORT void FPDF_CALLCONV FPDF_Init(void);\nFPDF_EXPORT FPDF_BOOL FPDF_CALLCONV\nFPDF_Close(DOC* doc);\nFPDF_EXPORT FPDF_BOOL FPDF_CALLCONV FPDF_Save(DOC* doc);\n";
        assert_eq!(
            declared_labels("view.h", h),
            [
                "fn FPDF_GetLastError",
                "fn FPDF_Count",
                "fn FPDF_Init",
                "fn FPDF_Close",
                "fn FPDF_Save",
            ]
        );
    }

    #[test]
    fn a_block_headed_by_a_macro_in_a_cpp_function_is_no_function() {
        let cpp = "void run() {\n    FOREACH(x, all) {\n        d();\n    }\n}\n";
        assert_eq!(declared_labels("a.cpp", cpp), ["fn run"]);
        let spec = crate::lang::detect(Path::new("a.cpp")).unwrap();
        let calls = crate::calls::call_sites(cpp, &spec);
        let within = calls.iter().find(|c| c.callee == "d").unwrap();
        assert_eq!(within.enclosing.as_ref().unwrap().label(), "fn run");
    }

    #[test]
    fn what_a_variable_or_a_constant_holds_is_not_named_under_it() {
        let within = |file: &str, src: &str| {
            let spec = crate::lang::detect(Path::new(file)).unwrap();
            let calls = crate::calls::call_sites(src, &spec);
            let call = calls.into_iter().find(|c| c.callee == "go").unwrap();
            call.enclosing.unwrap().label()
        };
        let cpp = "namespace n {\nstruct Ops {\n    int run() { return go(); }\n} ops;\n}\n";
        assert_eq!(
            declared_labels("a.cpp", cpp),
            ["mod n", "var n::ops", "struct n::Ops", "fn n::Ops::run"]
        );
        assert_eq!(within("a.cpp", cpp), "fn n::Ops::run");
        let java = "class K {\n    static final Runnable JOB = new Runnable() {\n        public void run() {\n            go();\n        }\n    };\n}\n";
        assert_eq!(
            declared_labels("K.java", java),
            ["class K", "const K::JOB", "fn K::run"]
        );
        assert_eq!(within("K.java", java), "fn K::run");
    }

    #[test]
    fn a_c_typedef_of_a_standard_name_is_declared() {
        let c = "typedef unsigned long size_t;\ntypedef unsigned int uint32_t, *uint32_p;\ntypedef unsigned _Addr uintptr_t;\n";
        assert_eq!(
            declared_labels("a.c", c),
            [
                "type size_t",
                "type uint32_t",
                "type uint32_p",
                "type uintptr_t"
            ]
        );
    }

    #[test]
    fn a_static_data_member_of_a_cpp_class_is_declared() {
        let cpp = "class Buf {\n    static constexpr int kMax = 8;\n    inline static int a = 1, *b;\n    static Pool pool;\n    static void* make(int n);\n    int size;\n    const int cap = 2;\n};\n";
        assert_eq!(
            declared_labels("a.cpp", cpp),
            [
                "class Buf",
                "var Buf::kMax",
                "var Buf::a",
                "var Buf::b",
                "var Buf::pool",
                "fn Buf::make",
            ]
        );
    }

    #[test]
    fn a_rust_constant_with_no_name_is_not_declared() {
        let rs = "const _: () = assert!(N > 1);\nconst _: () = {\n    impl Show for S {\n        fn show(&self) {}\n    }\n    fn check() {}\n};\nconst N: u8 = 2;\n";
        assert_eq!(
            declared_labels("a.rs", rs),
            ["impl S", "fn S::show", "fn check", "const N"]
        );
    }

    #[test]
    fn an_element_of_a_java_annotation_is_a_function() {
        let java = "@interface Path {\n    String value() default \"\";\n    int[] codes();\n}\n";
        assert_eq!(
            declared_labels("Path.java", java),
            ["type Path", "fn Path::value", "fn Path::codes"]
        );
    }

    #[test]
    fn a_scala_value_of_a_file_or_an_object_is_declared_and_a_local_one_is_not() {
        let sbt = "lazy val core = project.settings(shared)\nval a, b = 1\nval (x, y) = pair()\n";
        assert_eq!(
            declared_labels("build.sbt", sbt),
            ["val core", "val a", "val b"]
        );
        let scala = "trait Store {\n  val size: Int\n  def load() = {\n    val local = 1\n    local\n  }\n  private var hits = count { val inner = 2; inner }\n}\nobject Rows:\n  val all = read()\n  def one =\n    val local = 1\n    local\n";
        assert_eq!(
            declared_labels("a.scala", scala),
            [
                "trait Store",
                "val Store::size",
                "fn Store::load",
                "val Store::hits",
                "object Rows",
                "val Rows::all",
                "fn Rows::one",
            ]
        );
        let spec = crate::lang::detect(Path::new("a.scala")).unwrap();
        let calls = crate::calls::call_sites(scala, &spec);
        let within = calls.iter().find(|c| c.callee == "read").unwrap();
        assert_eq!(within.enclosing.as_ref().unwrap().label(), "val Rows::all");
    }

    #[test]
    fn a_ruby_constant_is_declared() {
        let rb = "LIMIT = 5\nclass Queue\n  NAMES = %w[a b].freeze\n  CALL = ->(x) { x }\n  Row = Struct.new(:id)\n  @count = 1\n  VERSION ||= \"1\"\n  def run; size = 1; end\nend\nQueue::STEP = 2\n";
        assert_eq!(
            declared_labels("a.rb", rb),
            [
                "const LIMIT",
                "class Queue",
                "const Queue::NAMES",
                "fn Queue::CALL",
                "struct Queue::Row",
                "const Queue::VERSION",
                "fn Queue::run",
                "const Queue::STEP",
            ]
        );
    }

    #[test]
    fn a_python_constant_is_declared_and_other_variables_are_not() {
        let py = "MAX_SIZE = 5\nTABLE: dict[str, int] = {}\nHOST = LOCAL_HOST = \"::1\"\nT = TypeVar(\"T\")\nlogger = get()\nif DEBUG:\n    LEVEL = 1\n\n\nclass Color(Enum):\n    RED = 1\n    size = 2\n\n    def f(self):\n        LOCAL = 3\n        self.LIMIT = 4\n        MAX_SIZE == 5\n";
        assert_eq!(
            declared_labels("a.py", py),
            [
                "const MAX_SIZE",
                "const TABLE",
                "const HOST",
                "const LOCAL_HOST",
                "const LEVEL",
                "class Color",
                "const Color::RED",
                "fn Color::f",
            ]
        );
    }

    #[test]
    fn what_a_javascript_module_exports_and_its_constants_are_declared() {
        let ts = "import x from \"x\";\nconst MAX_SIZE = 5, other = 1;\nexport const useStore = create((set) => ({ a: 1 })), second = 2;\nexport let current: T | undefined;\nexport const { a, b } = pair();\nconst app = express();\nexport declare const VERSION: string;\nfunction f() {\n  const LOCAL_MAX = 1;\n}\nclass K {\n  static readonly limit = 1;\n  static MAX = 2;\n  static cache = new Map();\n  readonly SIZE = 3;\n}\nnamespace N {\n  export const inner = 1;\n}\n";
        assert_eq!(
            declared_labels("a.ts", ts),
            [
                "const MAX_SIZE",
                "const useStore",
                "const second",
                "var current",
                "const VERSION",
                "fn f",
                "class K",
                "const K::limit",
                "const K::MAX",
                "mod N",
                "const N::inner",
            ]
        );
        let spec = crate::lang::detect(Path::new("a.ts")).unwrap();
        let calls = crate::calls::call_sites(ts, &spec);
        let within = |name: &str| {
            let call = calls.iter().find(|c| c.callee == name).unwrap();
            call.enclosing.as_ref().map(Symbol::label)
        };
        assert_eq!(within("create").as_deref(), Some("const useStore"));
        assert_eq!(within("express"), None);
        let js = "const TABLE = {};\nclass K {\n  static LIMIT = 1;\n}\n";
        assert_eq!(
            declared_labels("a.js", js),
            ["const TABLE", "class K", "const K::LIMIT"]
        );
    }

    #[test]
    fn a_kotlin_property_in_a_constructor_is_declared() {
        let kt = "data class User(val name: String, private var age: Int = 1, plain: Int) {\n    val size = 1\n}\nclass Job(\n    val id: Int,\n    val run: () -> Unit,\n) {\n    fun start() {\n        run()\n    }\n}\n";
        assert_eq!(
            declared_labels("a.kt", kt),
            [
                "class User",
                "val User::name",
                "val User::age",
                "val User::size",
                "class Job",
                "val Job::id",
                "val Job::run",
                "fn Job::start",
            ]
        );
    }

    #[test]
    fn a_field_of_a_scala_case_class_is_declared() {
        let scala = "case class Point(x: Int, y: Int = 1)(implicit o: Ord)\nclass Box(val item: Int, size: Int, private var hits: Int)\n";
        assert_eq!(
            declared_labels("a.scala", scala),
            [
                "class Point",
                "val Point::x",
                "val Point::y",
                "class Box",
                "val Box::item",
                "val Box::hits",
            ]
        );
    }

    #[test]
    fn a_property_a_php_constructor_promotes_is_declared_in_the_class() {
        let php = "<?php\nclass Sender {\n    public function __construct(private readonly Mailer $mailer, protected int $tries = 3, int $plain = 1) {\n        go();\n    }\n    public function send() {}\n}\n";
        assert_eq!(
            declared_labels("a.php", php),
            [
                "class Sender",
                "fn Sender::__construct",
                "property Sender::mailer",
                "property Sender::tries",
                "fn Sender::send",
            ]
        );
    }

    #[test]
    fn a_property_of_a_positional_csharp_record_is_declared() {
        let cs = "public record Point(int X, int Y = 1) {\n    public int Sum(int z) => X;\n}\nclass Box(int size) { }\n";
        assert_eq!(
            declared_labels("a.cs", cs),
            [
                "record Point",
                "property Point::X",
                "property Point::Y",
                "fn Point::Sum",
                "class Box",
            ]
        );
    }

    #[test]
    fn a_comment_before_the_function_a_wrapper_is_given_is_passed_over() {
        let js = "const Row = memo(/* cheap */ (props) => {});\nconst Cell = React.memo(\n  // why\n  function () {},\n);\nconst none = memo(/* nothing */);\n";
        assert_eq!(declared_labels("a.js", js), ["fn Row", "fn Cell"]);
    }

    #[test]
    fn a_macro_called_in_a_cpp_class_is_no_method() {
        let cpp = "class Box {\n public:\n    Box();\n    int MAX_SIZE();\n private:\n    DISALLOW_COPY_AND_ASSIGN(Box);\n    int n;\n};\nclass URI {\n    URI(int a);\n};\n";
        assert_eq!(
            declared_labels("a.cpp", cpp),
            [
                "class Box",
                "fn Box::Box",
                "fn Box::MAX_SIZE",
                "class URI",
                "fn URI::URI"
            ]
        );
    }

    #[test]
    fn the_constructor_of_a_cpp_class_named_in_upper_case_is_declared() {
        let cpp = "class MY_WIDGET {\n public:\n    MY_WIDGET(int size);\n    int width() const;\n private:\n    DISALLOW_COPY_AND_ASSIGN(MY_WIDGET);\n};\n";
        assert_eq!(
            declared_labels("a.cpp", cpp),
            [
                "class MY_WIDGET",
                "fn MY_WIDGET::MY_WIDGET",
                "fn MY_WIDGET::width"
            ]
        );
    }

    #[test]
    fn a_c_variable_with_an_attribute_after_its_name_is_declared() {
        let c = "static const struct of_device_id ids[] __initconst = {\n    { .compatible = \"x\" },\n};\nstatic int debug __read_mostly = 1;\nint count __percpu;\nint after(void) { return 1; }\n";
        assert_eq!(
            declared_labels("a.c", c),
            ["var ids", "var debug", "var count", "fn after"]
        );
        let macros = "API unsigned long CALL\nint n;\n";
        assert_eq!(declared_labels("b.c", macros), ["var n"]);
    }

    #[test]
    fn a_c_macro_call_on_a_line_of_its_own_does_not_hide_the_typedef_after_it() {
        let c = "DEFINE_GETTER(a)\ntypedef struct node { int v; } node_t;\nstatic int g(void) { return 2; }\n";
        let labels = declared_labels("a.c", c);
        assert!(labels.contains(&"type node_t".to_string()), "{labels:?}");
        assert!(labels.contains(&"fn g".to_string()), "{labels:?}");
        assert!(
            !labels.contains(&"fn DEFINE_GETTER".to_string()),
            "{labels:?}"
        );
    }

    #[test]
    fn a_c_function_with_two_openings_for_each_branch_of_an_if_is_declared() {
        let c = "void io(int fd) {\n  int r;\n#if HAVE_USER\n  for (;!ready;) {\n#else\n  for (;;) {\n#endif\n    r = read(fd);\n    if (r == 1)\n      break;\n  }\n}\n\nstatic int after(void) { return 1; }\n";
        assert_eq!(declared_labels("a.c", c), ["fn io", "fn after"]);
    }

    #[test]
    fn c_prototypes_ending_in_an_attribute_macro_on_the_next_line_are_declared() {
        let c = "CURL_EXTERN int curl_mprintf(const char *format, ...)\n  CURL_TEMP_PRINTF(1, 2);\nCURLcode dyn_add(struct dynbuf *s, const char *str)\n  WARN_UNUSED_RESULT;\nCURLcode dyn_addf(struct dynbuf *s, const char *fmt, ...)\n  WARN_UNUSED_RESULT CURL_PRINTF(2, 3);\n\nstatic int after(void) { return 1; }\n";
        assert_eq!(
            declared_labels("a.h", c),
            ["fn curl_mprintf", "fn dyn_add", "fn dyn_addf", "fn after"]
        );
    }

    #[test]
    fn c_prototypes_followed_or_split_by_reserved_and_project_macros_are_declared() {
        let c = "extern int one (int __c) __THROW __nonnull ((1));\n\
                 extern int two (void) __THROW __attribute_pure__;\n\
                 extern char *three (char *__s)\n     __THROW __nonnull ((1)) __wur;\n\
                 int four(void) __must_check;\n\
                 int __must_check five(void);\n\
                 int six(void) __acquires(&dev->lock);\n\
                 int seven(void) MY_NOEXCEPT MY_PURE;\n\n\
                 static int eight(void) { return (int) __pa(8); }\n";
        assert_eq!(
            declared_labels("a.h", c),
            [
                "fn one", "fn two", "fn three", "fn four", "fn five", "fn six", "fn seven",
                "fn eight"
            ]
        );
    }

    #[test]
    fn the_last_member_of_a_c_enum_after_a_commented_one_is_declared_beside_a_macro_line() {
        let c = "BEGIN_DECLS\n\nenum kind\n{\n  PA_INT,\t/* int */\n  PA_LAST\n};\n\nEND_DECLS\n";
        assert_eq!(
            declared_labels("a.h", c),
            ["enum kind", "enum kind::PA_INT", "enum kind::PA_LAST"]
        );
    }

    #[test]
    fn a_script_with_no_extension_is_cut_as_the_language_of_its_interpreter_line() {
        let bash = "#!/usr/bin/env bash\n\nusage() {\n  echo hi\n}\n";
        assert_eq!(declared_labels("bin/kubectx", bash), ["fn usage"]);
        let ruby = "#!/usr/bin/env ruby\n\ndef build(x)\n  x + 1\nend\n";
        assert_eq!(declared_labels("script/build", ruby), ["fn build"]);
        assert!(declared_labels("script/notes", "usage() {\n  echo hi\n}\n").is_empty());
    }

    #[test]
    fn a_bash_function_with_a_negated_group_is_declared_to_its_closing_brace() {
        let sh = "main() {\n  if ! { check a; }; then\n    warn\n  fi\n  after\n}\n";
        assert!(has(&cut_code("a.sh", sh), 1, 6, "fn main"));
    }

    #[test]
    fn a_php_declaration_before_a_second_file_namespace_stays_under_the_first() {
        let php = "<?php\nnamespace A;\nfunction r() { return 1; }\nclass C { function m() {} }\nnamespace B;\nclass D { function n() {} }\nfunction s() {}\n";
        assert_eq!(
            declared_labels("a.php", php),
            [
                "mod A",
                "fn A::r",
                "class A::C",
                "fn A::C::m",
                "mod B",
                "class B::D",
                "fn B::D::n",
                "fn B::s"
            ]
        );
    }
}
