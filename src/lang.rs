use std::path::Path;

#[cfg(feature = "treesitter")]
use tree_sitter::Language;

#[cfg(feature = "treesitter")]
pub struct LangSpec {
    pub name: &'static str,
    pub language: Language,
}

struct Lang {
    name: &'static str,
    aliases: &'static [&'static str],
    exts: &'static [&'static str],
}

const LANGS: &[Lang] = &[
    Lang {
        name: "rust",
        aliases: &["rs"],
        exts: &["rs"],
    },
    Lang {
        name: "python",
        aliases: &["py"],
        exts: &["py", "pyi", "pyw"],
    },
    Lang {
        name: "javascript",
        aliases: &["js"],
        exts: &["js", "jsx", "mjs", "cjs"],
    },
    Lang {
        name: "typescript",
        aliases: &["ts"],
        exts: &["ts", "mts", "cts"],
    },
    Lang {
        name: "tsx",
        aliases: &[],
        exts: &["tsx"],
    },
    Lang {
        name: "go",
        aliases: &[],
        exts: &["go"],
    },
    Lang {
        name: "java",
        aliases: &[],
        exts: &["java"],
    },
    Lang {
        name: "c",
        aliases: &[],
        exts: &["c", "h"],
    },
    Lang {
        name: "cpp",
        aliases: &["c++"],
        exts: &[
            "cc", "cpp", "cxx", "c++", "hpp", "hh", "hxx", "h++", "ipp", "tpp", "inl",
        ],
    },
    Lang {
        name: "ruby",
        aliases: &["rb"],
        exts: &["rb", "rake", "gemspec", "podspec", "ru", "rbw"],
    },
    Lang {
        name: "csharp",
        aliases: &["c#", "cs"],
        exts: &["cs", "csx"],
    },
    Lang {
        name: "php",
        aliases: &[],
        exts: &["php", "phtml"],
    },
    Lang {
        name: "scala",
        aliases: &[],
        exts: &["scala", "sc", "sbt"],
    },
    Lang {
        name: "kotlin",
        aliases: &["kt"],
        exts: &["kt", "kts"],
    },
    Lang {
        name: "bash",
        aliases: &["sh", "shell"],
        exts: &["sh", "bash", "zsh", "ksh"],
    },
    Lang {
        name: "json",
        aliases: &[],
        exts: &["json"],
    },
    Lang {
        name: "css",
        aliases: &[],
        exts: &["css"],
    },
    Lang {
        name: "html",
        aliases: &[],
        exts: &["html", "htm"],
    },
];

/// Languages without a grammar. They name their files for `--lang` only, and
/// their files are chunked by lines, as any text is.
const TEXT_LANGS: &[Lang] = &[
    Lang {
        name: "markdown",
        aliases: &["md"],
        exts: &["md", "markdown", "mdx"],
    },
    Lang {
        name: "yaml",
        aliases: &["yml"],
        exts: &["yaml", "yml"],
    },
];

/// The file extensions a `--lang` value stands for. A language name or alias
/// gives its extensions; a value with a leading dot is that extension alone,
/// and anything else is taken as a bare extension, so `toml` works without
/// being listed. Empty when nothing is named.
pub fn extensions(value: &str) -> Vec<String> {
    let value = value.trim().to_ascii_lowercase();
    if let Some(ext) = value.strip_prefix('.') {
        return match ext {
            "" => Vec::new(),
            ext => vec![ext.to_string()],
        };
    }
    match LANGS
        .iter()
        .chain(TEXT_LANGS)
        .find(|l| l.name == value || l.aliases.contains(&value.as_str()))
    {
        Some(l) => l.exts.iter().map(|e| e.to_string()).collect(),
        None => match value.as_str() {
            "" => Vec::new(),
            ext => vec![ext.to_string()],
        },
    }
}

/// Whether a path is in one of the languages whose extensions are `exts`, as
/// `--lang` asks. A file is in a language by its extension, or by its whole name
/// when it is one of [`NAMED_FILES`]. A `.h` header may be C or C++ and the path
/// does not say which, so `loose` lets it answer a C++ extension too; a leave-out
/// is not loose, so `--lang '!cpp'` keeps every C header.
pub fn admits(path: &Path, exts: &[String], loose: bool) -> bool {
    let has = |wanted: &str| exts.iter().any(|e| e.eq_ignore_ascii_case(wanted));
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        if has(ext) {
            return true;
        }
        if loose && ext.eq_ignore_ascii_case("h") && has("hpp") {
            return true;
        }
    }
    let named = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_ascii_lowercase)
        .and_then(|n| NAMED_FILES.iter().find(|(file, _)| *file == n));
    named.is_some_and(|(_, lang)| {
        LANGS
            .iter()
            .find(|l| l.name == *lang)
            .is_some_and(|l| l.exts.iter().any(|e| has(e)))
    })
}

/// Whether ripsem has a grammar for the file at `path`, whose text is `text`,
/// so that no declaration in it means there is none.
pub fn has_grammar(path: &Path, text: &str) -> bool {
    #[cfg(feature = "treesitter")]
    return detect_text(path, text).is_some();
    #[cfg(not(feature = "treesitter"))]
    {
        let _ = (path, text);
        false
    }
}

/// Files that name their language by their whole name, as Ruby's build files and
/// an Arch Linux package recipe do.
const NAMED_FILES: &[(&str, &str)] = &[
    ("rakefile", "ruby"),
    ("gemfile", "ruby"),
    ("guardfile", "ruby"),
    ("vagrantfile", "ruby"),
    ("podfile", "ruby"),
    ("dangerfile", "ruby"),
    ("brewfile", "ruby"),
    ("fastfile", "ruby"),
    ("capfile", "ruby"),
    ("pkgbuild", "bash"),
];

#[cfg(feature = "treesitter")]
pub fn detect(path: &Path) -> Option<LangSpec> {
    let named = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_ascii_lowercase)
        .and_then(|n| {
            NAMED_FILES
                .iter()
                .find(|(file, _)| *file == n)
                .map(|&(_, lang)| lang)
        });
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let lang = LANGS
        .iter()
        .find(|l| named == Some(l.name) || l.exts.contains(&ext.as_str()))?;
    let language: Language = match lang.name {
        "rust" => tree_sitter_rust::LANGUAGE.into(),
        "python" => tree_sitter_python::LANGUAGE.into(),
        "javascript" => tree_sitter_javascript::LANGUAGE.into(),
        "typescript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "go" => tree_sitter_go::LANGUAGE.into(),
        "java" => tree_sitter_java::LANGUAGE.into(),
        "c" => tree_sitter_c::LANGUAGE.into(),
        "cpp" => tree_sitter_cpp::LANGUAGE.into(),
        "ruby" => tree_sitter_ruby::LANGUAGE.into(),
        "csharp" => tree_sitter_c_sharp::LANGUAGE.into(),
        "php" => tree_sitter_php::LANGUAGE_PHP.into(),
        "scala" => tree_sitter_scala::LANGUAGE.into(),
        "kotlin" => tree_sitter_kotlin_ng::LANGUAGE.into(),
        "bash" => tree_sitter_bash::LANGUAGE.into(),
        "json" => tree_sitter_json::LANGUAGE.into(),
        "css" => tree_sitter_css::LANGUAGE.into(),
        "html" => tree_sitter_html::LANGUAGE.into(),
        _ => return None,
    };
    Some(LangSpec {
        name: lang.name,
        language,
    })
}

/// [`detect`] for a file whose text is at hand: a `.h` header that is written in
/// C++ is read with the C++ grammar, as the C one gives a class or a namespace
/// no meaning, and a file with no extension is read by the interpreter on its first line.
#[cfg(feature = "treesitter")]
pub fn detect_text(path: &Path, text: &str) -> Option<LangSpec> {
    let is_header = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("h"));
    if is_header && looks_like_cpp(text) {
        return detect(Path::new("x.hpp"));
    }
    if let Some(spec) = detect(path) {
        return Some(spec);
    }
    match path.extension() {
        None => shebang_extension(text).and_then(|ext| detect(Path::new(&format!("x.{ext}")))),
        Some(_) => None,
    }
}

/// The extension of the language whose interpreter a script names on its first line, `#!/bin/bash`
/// or `#!/usr/bin/env ruby`, for a file that has no extension of its own. Only the interpreters of
/// a language ripsem reads count; a version after the name, `python3.11`, is left out.
#[cfg(feature = "treesitter")]
fn shebang_extension(text: &str) -> Option<&'static str> {
    let line = text.lines().next()?.strip_prefix("#!")?;
    let mut words = line.split_whitespace().peekable();
    let base = |word: &str| word.rsplit('/').next().unwrap_or(word).to_string();
    let mut program = base(words.next()?);
    if program == "env" {
        let named = words.find(|w| !w.starts_with('-') && !w.contains('='))?;
        program = base(named);
        // `env -S uv run --script` and `env -S deno run` start a script through a command.
        if program == "uv" {
            return (words.peek() == Some(&"run")).then_some("py");
        }
    }
    let name = program.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    match name {
        "bash" | "sh" | "dash" | "ash" | "ksh" | "mksh" | "zsh" => Some("sh"),
        "ruby" | "jruby" => Some("rb"),
        "php" => Some("php"),
        "python" | "pypy" => Some("py"),
        "node" | "nodejs" => Some("js"),
        // These run JavaScript too, which the grammar of TypeScript reads.
        "bun" | "deno" | "tsx" | "ts-node" => Some("ts"),
        _ => None,
    }
}

/// A file that has more constructs than this open at once is read by line
/// windows rather than by its grammar. Real sources stay far below it: of the
/// 29,401 sources this limit was measured on, the deepest page had 128 elements
/// open and the deepest other file 64 type arguments, while the files whose
/// parse runs away open ten thousand and more.
#[cfg(feature = "treesitter")]
pub const MAX_NESTING: usize = 1024;

/// Whether `text` has so many constructs open at once that its grammar would
/// cost time and memory in the square of its length. See [`nesting_depth`].
#[cfg(feature = "treesitter")]
pub fn too_deeply_nested(text: &str, name: &str) -> bool {
    nesting_depth(text, name) > MAX_NESTING
}

/// How many constructs `text` has open where it has most open, read from the
/// bytes alone: type arguments in a language that has them, elements and
/// comments in a page, and here-documents in a shell script. A grammar holds one
/// stack entry per open construct of these kinds and copies that stack as it
/// recovers, so the parse of a file that opens thousands of them costs time and
/// memory in the square of its length; this counts them before the parse, in one
/// pass, and the same way on every machine. Brackets are not among them: a file
/// nested thousands of brackets deep parses in milliseconds, and the tree walk
/// already leaves such a subtree to line windows.
///
/// A file taken for a runaway loses its declarations, so where the bytes leave a
/// doubt the count is the lower one.
#[cfg(feature = "treesitter")]
pub fn nesting_depth(text: &str, name: &str) -> usize {
    match name {
        "html" => open_elements(text),
        "bash" => open_here_documents(text),
        "java" | "typescript" | "tsx" | "cpp" | "csharp" | "rust" | "php" | "scala" | "kotlin" => {
            open_type_arguments(text)
        }
        _ => 0,
    }
}

/// The deepest run of type arguments: `List<List<`, and not `a < b`, `a << b` or
/// `#include <stdio.h>`, as an opening has a name on either side and no space.
/// `i<n` has that too, so a `;`, `{` or `}` starts the count again: type
/// arguments seldom hold one, and without it every such loop of a long file
/// would add to the count.
#[cfg(feature = "treesitter")]
fn open_type_arguments(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut deepest = 0usize;
    for (at, &byte) in bytes.iter().enumerate() {
        match byte {
            b'<' => {
                let before = at.checked_sub(1).map_or(b' ', |i| bytes[i]);
                let after = bytes.get(at + 1).copied().unwrap_or(b' ');
                if (before.is_ascii_alphanumeric() || before == b'_')
                    && (after.is_ascii_alphabetic() || after == b'_' || after == b'?')
                {
                    depth += 1;
                    deepest = deepest.max(depth);
                }
            }
            b'>' => depth = depth.saturating_sub(1),
            b';' | b'{' | b'}' => depth = 0,
            _ => {}
        }
    }
    deepest
}

/// The most here-documents a shell script has open at once: `cat <<EOF`,
/// `cat <<-'EOF'` and `cat << EOF` up to the line that holds the word alone, and
/// not `<<<`, nor the shift in a line with `((`.
#[cfg(feature = "treesitter")]
fn open_here_documents(text: &str) -> usize {
    let mut words: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut open = 0usize;
    let mut deepest = 0usize;
    for line in text.lines() {
        if let Some(count) = words.get_mut(line.trim_start_matches('\t'))
            && *count > 0
        {
            *count -= 1;
            open -= 1;
            continue;
        }
        if line.contains("((") {
            continue;
        }
        let mut rest = line;
        while let Some(at) = rest.find("<<") {
            rest = &rest[at + 2..];
            if rest.starts_with('<') {
                rest = rest.trim_start_matches('<');
                continue;
            }
            let word = rest.strip_prefix('-').unwrap_or(rest).trim_start();
            let word = word.trim_start_matches(['\'', '"', '\\']);
            let end = word
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-' || c == '.'))
                .unwrap_or(word.len());
            if end > 0 {
                *words.entry(&word[..end]).or_default() += 1;
                open += 1;
                deepest = deepest.max(open);
            }
        }
    }
    deepest
}

/// The deepest run of elements a page has open, or the number of comments it
/// opens and never closes, whichever is larger. A void element, a tag that closes
/// itself and a doctype open nothing, and neither does an element whose end tag
/// may be left out, as a long page of `<p>` or `<li>` is an ordinary one. What a
/// script or a style holds is not markup.
#[cfg(feature = "treesitter")]
fn open_elements(text: &str) -> usize {
    const NOT_COUNTED: [&str; 31] = [
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
        "source", "track", "wbr", "p", "li", "dt", "dd", "tr", "td", "th", "thead", "tbody",
        "tfoot", "option", "optgroup", "colgroup", "caption", "rt", "rp", "body",
    ];
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut deepest = 0usize;
    let mut comments = 0usize;
    let mut at = 0usize;
    while let Some(found) = bytes[at..].iter().position(|&b| b == b'<') {
        at += found + 1;
        let closing = bytes.get(at) == Some(&b'/');
        let start = at + usize::from(closing);
        if bytes[at..].starts_with(b"!--") {
            comments += 1;
            continue;
        }
        if !bytes.get(start).is_some_and(u8::is_ascii_alphabetic) {
            continue;
        }
        let Some(end) = bytes[start..].iter().position(|&b| b == b'>') else {
            break;
        };
        let tag = &text[start..start + end];
        at = start + end + 1;
        let name = tag
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        if NOT_COUNTED.iter().any(|v| name.eq_ignore_ascii_case(v)) {
            continue;
        }
        if closing {
            depth = depth.saturating_sub(1);
        } else if !tag.ends_with('/') {
            depth += 1;
            deepest = deepest.max(depth);
            if name.eq_ignore_ascii_case("script") || name.eq_ignore_ascii_case("style") {
                // Up to the end tag, which the next round reads.
                let mut from = at;
                at = loop {
                    let Some(close) = text[from..].find("</") else {
                        break bytes.len();
                    };
                    from += close + 2;
                    if bytes[from..].len() >= name.len()
                        && bytes[from..from + name.len()].eq_ignore_ascii_case(name.as_bytes())
                    {
                        break from - 2;
                    }
                };
            }
        }
    }
    deepest.max(comments.saturating_sub(text.matches("-->").count()))
}

/// Whether a header uses what only C++ has: a `class`, `enum class`, `namespace`,
/// `template`, `virtual` or `constexpr` opening a line, an access label, or a `::` path, outside comments and
/// preprocessor lines.
#[cfg(feature = "treesitter")]
fn looks_like_cpp(text: &str) -> bool {
    let mut in_block = false;
    text.lines().any(|line| {
        let line = line.trim_start();
        if in_block {
            in_block = !line.contains("*/");
            return false;
        }
        if line.starts_with("/*") {
            in_block = !line.contains("*/");
            return false;
        }
        if line.starts_with("//") || line.starts_with('#') || line.starts_with('*') {
            return false;
        }
        const OPENERS: [&str; 13] = [
            "class ",
            "enum class ",
            "enum struct ",
            "virtual ",
            "constexpr ",
            "namespace ",
            "template<",
            "template <",
            "using namespace ",
            "public:",
            "private:",
            "protected:",
            "extern \"C++\"",
        ];
        OPENERS.iter().any(|o| line.starts_with(o)) || line.contains("::")
    })
}

/// The body of a `<script>` element in an HTML page: its byte range in the
/// page and the row and column where it starts.
#[cfg(feature = "treesitter")]
pub struct Script {
    pub start: usize,
    pub end: usize,
    pub row: usize,
    pub column: usize,
}

/// The value of a `<script>` element's `type` attribute, unquoted, when it has one.
#[cfg(feature = "treesitter")]
fn script_type(element: &tree_sitter::Node, text: &str) -> Option<String> {
    let mut cursor = element.walk();
    let start_tag = element
        .named_children(&mut cursor)
        .find(|c| c.kind() == "start_tag")?;
    let mut cursor = start_tag.walk();
    for attribute in start_tag.named_children(&mut cursor) {
        if attribute.kind() != "attribute" {
            continue;
        }
        let mut inner = attribute.walk();
        let parts: Vec<tree_sitter::Node> = attribute.named_children(&mut inner).collect();
        let named = parts.first().is_some_and(|name| {
            text[name.start_byte()..name.end_byte()].eq_ignore_ascii_case("type")
        });
        if !named {
            continue;
        }
        let value = parts.get(1)?;
        let raw = &text[value.start_byte()..value.end_byte()];
        return Some(
            raw.trim_matches(|c| c == '"' || c == '\'')
                .trim()
                .to_ascii_lowercase(),
        );
    }
    None
}

/// Whether a `<script>` element has an attribute of this name, in any case.
#[cfg(feature = "treesitter")]
fn has_attribute(element: &tree_sitter::Node, text: &str, name: &str) -> bool {
    let mut cursor = element.walk();
    let Some(start_tag) = element
        .named_children(&mut cursor)
        .find(|c| c.kind() == "start_tag")
    else {
        return false;
    };
    let mut cursor = start_tag.walk();
    start_tag
        .named_children(&mut cursor)
        .filter(|a| a.kind() == "attribute")
        .any(|attribute| {
            let mut inner = attribute.walk();
            attribute
                .named_children(&mut inner)
                .next()
                .is_some_and(|n| text[n.start_byte()..n.end_byte()].eq_ignore_ascii_case(name))
        })
}

/// Whether a `<script>` of this type holds JavaScript: no type, an empty one,
/// or a JavaScript MIME type. A template, JSON or any other type is not code.
#[cfg(feature = "treesitter")]
fn is_javascript_type(kind: Option<&str>) -> bool {
    match kind {
        None => true,
        Some(kind) => matches!(
            kind.split(';').next().unwrap_or("").trim(),
            "" | "module"
                | "text/javascript"
                | "application/javascript"
                | "application/x-javascript"
                | "text/x-javascript"
                | "text/ecmascript"
                | "application/ecmascript"
                | "application/x-ecmascript"
                | "text/jscript"
                | "text/livescript"
        ),
    }
}

/// The bodies of the `<script>` elements of an HTML page, which hold JavaScript.
#[cfg(feature = "treesitter")]
pub fn page_scripts(text: &str) -> Vec<Script> {
    page_bodies(text, "script_element")
}

/// The bodies of the `<style>` elements of an HTML page, which hold CSS.
#[cfg(feature = "treesitter")]
pub fn page_styles(text: &str) -> Vec<Script> {
    page_bodies(text, "style_element")
}

#[cfg(feature = "treesitter")]
fn page_bodies(text: &str, element: &str) -> Vec<Script> {
    if too_deeply_nested(text, "html") {
        return Vec::new();
    }
    let Some(html) = detect(Path::new("page.html")) else {
        return Vec::new();
    };
    let mut parser = tree_sitter::Parser::new();
    if parser.set_language(&html.language).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(text, None) else {
        return Vec::new();
    };
    let mut scripts = Vec::new();
    let mut pending = vec![tree.root_node()];
    while let Some(node) = pending.pop() {
        if node.kind() == element {
            let mut cursor = node.walk();
            let kind = script_type(&node, text);
            let code = match element {
                "script_element" => is_javascript_type(kind.as_deref()),
                _ => kind.as_deref().is_none_or(|k| {
                    k.trim().is_empty() || k.trim().eq_ignore_ascii_case("text/css")
                }),
            };
            let external = has_attribute(&node, text, "src");
            if let Some(body) = node
                .named_children(&mut cursor)
                .find(|c| c.kind() == "raw_text")
                .filter(|_| code && !external)
            {
                scripts.push(Script {
                    start: body.start_byte(),
                    end: body.end_byte(),
                    row: body.start_position().row,
                    column: body.start_position().column,
                });
            }
            continue;
        }
        let mut cursor = node.walk();
        pending.extend(node.children(&mut cursor));
    }
    scripts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_or_alias_gives_the_languages_extensions() {
        assert_eq!(extensions("rust"), ["rs"]);
        assert_eq!(extensions("rs"), ["rs"]);
        assert_eq!(extensions("python"), ["py", "pyi", "pyw"]);
        assert_eq!(extensions("ts"), ["ts", "mts", "cts"]);
        assert_eq!(extensions("tsx"), ["tsx"]);
        assert_eq!(extensions("c++"), extensions("cpp"));
        assert_eq!(extensions("c#"), ["cs", "csx"]);
        assert_eq!(extensions("shell"), ["sh", "bash", "zsh", "ksh"]);
        assert_eq!(extensions("kt"), ["kt", "kts"]);
        assert_eq!(extensions("md"), ["md", "markdown", "mdx"]);
        assert_eq!(extensions("markdown"), extensions("md"));
        assert_eq!(extensions("yml"), ["yaml", "yml"]);
    }

    #[test]
    fn a_name_is_read_without_regard_to_case() {
        assert_eq!(extensions("Rust"), ["rs"]);
        assert_eq!(extensions(" CSharp "), ["cs", "csx"]);
        assert_eq!(extensions("TOML"), ["toml"]);
    }

    #[test]
    fn anything_else_is_a_bare_extension() {
        assert_eq!(extensions("toml"), ["toml"]);
        assert_eq!(extensions(".md"), ["md"]);
        assert_eq!(extensions(".py"), ["py"]);
        assert_eq!(extensions(".sh"), ["sh"]);
        assert_eq!(extensions("h"), ["h"]);
        assert!(extensions("").is_empty());
        assert!(extensions(" . ").is_empty());
    }

    #[test]
    fn the_readme_counts_the_languages_with_a_grammar() {
        let readme = include_str!("../README.md");
        let grammars = LANGS.len();
        assert!(
            readme.contains(&format!("in {grammars} languages")),
            "README should say the chunker covers {grammars} languages"
        );
    }

    #[test]
    fn the_guide_lists_each_name_and_alias_once() {
        let guide = include_str!("../GUIDE.md");
        let start = guide
            .find("The names are ")
            .expect("guide lists the --lang names");
        let body = &guide[start..];
        let body = &body[..body.find("Any other value").unwrap()];
        let mut listed: Vec<&str> = body.split('`').skip(1).step_by(2).collect();
        let mut named: Vec<&str> = LANGS
            .iter()
            .chain(TEXT_LANGS)
            .flat_map(|l| std::iter::once(l.name).chain(l.aliases.iter().copied()))
            .collect();
        listed.sort_unstable();
        named.sort_unstable();
        assert_eq!(listed, named);
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn ruby_build_files_and_a_few_more_extensions_name_their_language() {
        for (file, lang) in [
            ("Rakefile", "ruby"),
            ("sub/Gemfile", "ruby"),
            ("config.ru", "ruby"),
            ("view.phtml", "php"),
            ("script.csx", "csharp"),
            ("Brewfile", "ruby"),
            ("ios/fastlane/Fastfile", "ruby"),
            ("Kit.podspec", "ruby"),
            ("pkg/PKGBUILD", "bash"),
            ("tool.ksh", "bash"),
            ("build.sbt", "scala"),
            ("main.c++", "cpp"),
            ("vec.inl", "cpp"),
        ] {
            assert_eq!(
                detect(Path::new(file)).map(|s| s.name),
                Some(lang),
                "{file}"
            );
        }
        assert!(detect(Path::new("Makefile")).is_none());
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_file_with_no_extension_is_read_by_the_interpreter_on_its_first_line() {
        for (first, lang) in [
            ("#!/bin/bash", Some("bash")),
            ("#!/bin/sh -e", Some("bash")),
            ("#!/usr/bin/env bash", Some("bash")),
            ("#!/usr/bin/env -S bash -eu", Some("bash")),
            ("#! /usr/bin/env FOO=1 ruby", Some("ruby")),
            ("#!/usr/bin/ruby2.7", Some("ruby")),
            ("#!/usr/bin/env python3", Some("python")),
            ("#!/usr/bin/python", Some("python")),
            ("#!/usr/bin/env php", Some("php")),
            ("#!/usr/bin/env node", Some("javascript")),
            ("#!/usr/bin/env perl", None),
            ("#!/bin/zsh", Some("bash")),
            ("#!/usr/bin/env -S uv run --script", Some("python")),
            ("#!/usr/bin/env -S uv tool", None),
            ("#!/usr/bin/env pypy3", Some("python")),
            ("#!/usr/bin/env bun", Some("typescript")),
            ("#!/usr/bin/env -S deno run --allow-net", Some("typescript")),
            ("#!/usr/bin/env tsx", Some("typescript")),
            ("# not a shebang", None),
        ] {
            let text = format!("{first}\nx\n");
            let got = detect_text(Path::new("bin/tool"), &text).map(|s| s.name);
            assert_eq!(got, lang, "{first}");
        }
        let text = "#!/bin/bash\nx\n";
        assert!(detect_text(Path::new("notes.txt"), text).is_none());
        assert_eq!(
            detect_text(Path::new("run.py"), text).map(|s| s.name),
            Some("python")
        );
    }

    /// The shapes whose parse runs away are counted, and ordinary code is not.
    /// The depths of the real sources in the comment on [`MAX_NESTING`] were
    /// measured with this function.
    #[cfg(feature = "treesitter")]
    #[test]
    fn nesting_is_counted_where_a_parse_runs_away() {
        let times = |unit: &str, n: usize| unit.repeat(n);
        assert_eq!(nesting_depth("List<List<List<Integer", "java"), 3);
        assert_eq!(nesting_depth(&times("List<", 5_000), "java"), 4_999);
        assert_eq!(nesting_depth(&times("Array<", 5_000), "typescript"), 4_999);
        assert_eq!(nesting_depth(&times("<div>", 5_000), "html"), 5_000);
        assert_eq!(nesting_depth(&times("<!--", 5_000), "html"), 5_000);
        assert_eq!(nesting_depth(&times("cat <<A\n", 5_000), "bash"), 5_000);
        // A line break after the `<` is a comparison cut in two, not an opening,
        // and a file of those parses in milliseconds.
        assert_eq!(nesting_depth(&times("List<\n", 5_000), "java"), 0);
        // Ordinary code of each kind, including the spellings a count of `<` and
        // `>` alone would take for an opening.
        let java = "class A {\n  Map<String, List<Integer>> m;\n  boolean go(int a, int b) { return a < b && b > a; }\n}\n";
        assert_eq!(nesting_depth(java, "java"), 2);
        assert_eq!(
            nesting_depth(
                "std::cout << a << b;\nfor (int i = 0; i < n; i++) {}\n",
                "cpp"
            ),
            0
        );
        assert_eq!(nesting_depth("#include <stdio.h>\n", "cpp"), 0);
        assert_eq!(
            nesting_depth("x=$(( 1 << 3 ))\ncat <<EOF\nhi\nEOF\n", "bash"),
            1
        );
        let page = "<html><body><p>hi</p><br><img src=\"a.png\"><!-- a note --></body></html>\n";
        assert_eq!(nesting_depth(page, "html"), 1);
        // What a long ordinary file repeats adds nothing: loops written without
        // spaces, here-documents that end, elements whose end tag is left out,
        // and the comparisons of a page's script.
        let loops = times("for (int i=0;i<n;i++) { a+=i<m ? 1 : 0; }\n", 5_000);
        for name in ["java", "cpp", "typescript", "csharp", "php"] {
            assert_eq!(nesting_depth(&loops, name), 1, "{name}");
        }
        let script = "cat <<EOF\nhi\nEOF\ncat <<-'END' | sh\n\thi\n\tEND\nread a <<<\"$b\"\n";
        assert_eq!(nesting_depth(&times(script, 5_000), "bash"), 1);
        assert_eq!(nesting_depth(&times("x=$((1<<n))\n", 5_000), "bash"), 0);
        assert_eq!(nesting_depth(&times("cat << A\n", 5_000), "bash"), 5_000);
        let list = format!("<html><ul>{}</ul>", times("<li>one<p>two\n", 5_000));
        assert_eq!(nesting_depth(&list, "html"), 2);
        let compact = format!(
            "<SCRIPT>{}</SCRIPT><div></div>",
            times("if(a<b)c();\n", 5_000)
        );
        assert_eq!(nesting_depth(&compact, "html"), 1);
        // A language whose parse does not run away on nesting is not counted at
        // all, however deep its brackets go.
        assert_eq!(nesting_depth(&times("[", 5_000), "json"), 0);
        assert_eq!(nesting_depth(&times("f(", 5_000), "c"), 0);
        assert!(too_deeply_nested(&times("List<", MAX_NESTING + 2), "java"));
        assert!(!too_deeply_nested(&times("List<", MAX_NESTING + 1), "java"));
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn detect_reads_the_same_table() {
        for lang in LANGS {
            for ext in lang.exts {
                assert!(detect(Path::new(&format!("x.{ext}"))).is_some(), "{ext}");
            }
        }
        assert!(detect(Path::new("x.toml")).is_none());
    }
}
