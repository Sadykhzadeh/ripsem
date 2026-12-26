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
            readme.contains(&format!("in {grammars} languages, so a definition")),
            "README should say the chunker covers {grammars} languages"
        );
    }

    #[test]
    fn the_readme_lists_each_name_and_alias_once() {
        let readme = include_str!("../README.md");
        let start = readme
            .find("The names are ")
            .expect("README lists the --lang names");
        let body = &readme[start..];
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
