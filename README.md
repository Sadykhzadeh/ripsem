<h1 align="center">ripsem</h1>

<p align="center"><i>Where is the code that does this?</i></p>

<p align="center">
  <a href="https://github.com/Sadykhzadeh/ripsem/actions/workflows/ci.yml"><img alt="ci" src="https://github.com/Sadykhzadeh/ripsem/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/Sadykhzadeh/ripsem/releases/latest"><img alt="latest release" src="https://img.shields.io/github/v/release/Sadykhzadeh/ripsem?label=release&color=57606a"></a>
  <a href="LICENSE"><img alt="Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-57606a"></a>
</p>

<p align="center">
  <a href="#get-started">Get started</a> ·
  <a href="#usage">Usage</a> ·
  <a href="#use-with-coding-agents">Coding agents</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#troubleshooting">Troubleshooting</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="https://github.com/Sadykhzadeh/ripsem/raw/HEAD/docs/demo/search-light.gif">
    <img alt="ripsem answering a description, an error message and a misremembered name" src="docs/demo/search.gif" width="880">
  </picture>
</p>

ripsem is local, offline code search for people and for coding agents. Ask with
an identifier, an error message or a plain description of the behaviour, and get
back the functions and types that answer it, ranked, with their names and line
ranges.

- **Every shape of question in one query.** BM25 over code-aware tokens and
  vector similarity from a local embedding model, merged into one ranking. A
  chunk holding every term of an identifier or an error message comes first.
- **Answers are declarations.** A hit is a whole function or type, named after
  it, in 18 languages, so a definition reads apart from a call site. A search
  for a name lands on its declaration, with its own lines and label.
- **Made for coding agents.** `ripsem install claude-code`, `cursor`, `vscode`,
  `gemini`, `roo`, `opencode` or `codex` adds an MCP server that keeps its index
  current while the agent edits, and tells the agent when to use it.
- **Offline.** No account, no API key, no service. The model downloads once and
  runs on your CPU, and the index is one file inside your repository.

## Get started

1. Install ripsem:

    **npm (macOS on Apple silicon, Linux x64, Windows x64):**
    ```bash
    npm install -g ripsem
    ```

    **Cargo:**
    ```bash
    cargo install --locked ripsem
    ```

    **macOS and Linux, without npm or Rust:**
    ```bash
    curl -fsSL https://raw.githubusercontent.com/Sadykhzadeh/ripsem/master/install.sh | sh
    ```

    **Windows, without npm or Rust:**
    ```powershell
    irm https://raw.githubusercontent.com/Sadykhzadeh/ripsem/master/install.ps1 | iex
    ```

2. In your repository, ask it something:

    ```bash
    ripsem search "strip the auth header when redirecting to another host"
    ```

3. Hand the same search to your coding agent with `ripsem install claude-code`,
   `ripsem install cursor`, `ripsem install vscode`, `ripsem install gemini`,
   `ripsem install roo`, `ripsem install opencode` or `ripsem install codex` (see
   [below](#use-with-coding-agents)).

The first `search`, `similar`, `outline`, `symbol`, `callers` or `callees` from the top directory of a
git repository, or from a directory where `ripsem init` has run, builds the
index: it downloads the model (~133 MB) once and embeds the repository. Every
search after that first embeds whatever changed since, so results never point
at code that has moved. On Windows the
first index runs on the GPU through DirectML when there is one.

To try it without the download, switch to the hashing backend before the first
index. It matches the words of a query rather than its meaning:

```bash
ripsem model backend hash && ripsem index
```

### Why not grep?

grep answers "where does this string occur". That is the right question when you
know the string. ripsem is for when you know what the code does but not what it
is called: a description finds the function, and an identifier or an error
message still finds its exact match, because the lexical arm sees it
literally. Each hit is a whole function or type with its name, not a matching
line, so a reader or an agent can tell a definition from a call site without
opening the file.

## Install

npm installs the prebuilt binary from the latest
[release](https://github.com/Sadykhzadeh/ripsem/releases) as a global command.
The install scripts download the binary and check it against the release's
`SHA256SUMS` before they put it anywhere. `install.sh` puts it in `~/.local/bin`
and says how to add that to your `PATH` if it is not there yet. `install.ps1`
puts it in `%LOCALAPPDATA%\Programs\ripsem` and adds that to your user `PATH`.
`RIPSEM_INSTALL_DIR` overrides either directory. The release archives can also
be unpacked by hand; on Windows, keep `DirectML.dll` next to `ripsem.exe`.

| platform | runs on |
| --- | --- |
| `x86_64-unknown-linux-gnu` | glibc 2.35, libstdc++ 12 and OpenSSL 3 or newer: Ubuntu 22.04, Debian 12 and later |
| `aarch64-unknown-linux-gnu` | glibc 2.39, libstdc++ 14 and OpenSSL 3 or newer on 64-bit Arm: Ubuntu 24.04, Debian 13 and later, such as on AWS Graviton; from the install script or the archive, not npm yet |
| `aarch64-apple-darwin` | macOS 13.4 or newer on Apple silicon |
| `x86_64-pc-windows-msvc` | Windows 10 or newer with the [Microsoft Visual C++ Redistributable](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist) |

The embedding runtime in the x86-64 builds needs a CPU with AVX2 (Intel
Haswell, AMD Excavator or newer). The binaries are built with the embedding
runtime and tree-sitter; the model itself downloads on first use.

`cargo install` builds from source, with Rust 1.92 or newer. The build
downloads a prebuilt ONNX Runtime, and needs a C and C++ compiler, plus
pkg-config and the OpenSSL headers on Linux (`build-essential pkg-config
libssl-dev` on Debian and Ubuntu).

Tagged releases are the stable versions, and npm, Cargo and the install scripts
all install the latest one. `master` carries the changes for the next release,
listed under Unreleased in [CHANGELOG.md](CHANGELOG.md).

To build the latest release from a checkout:

```
git clone https://github.com/Sadykhzadeh/ripsem
cd ripsem
git checkout "$(git describe --tags --abbrev=0)"
cargo install --locked --path .
```

Leaving out the `git checkout` builds `master`.

The `fastembed` feature, on by default, pulls in the local embedding runtime.
Built with `--no-default-features`, ripsem runs on a lightweight hashing backend
that matches words instead of meaning, which is what the test suite uses. It
ranks by the words of the query alone, as the lexical arm does.

The `treesitter` feature, also on by default, chunks code on function and type
boundaries instead of fixed line windows, and names each chunk after the
declaration it belongs to. A function or method is a chunk of its own however
small; a class or `impl` is cut into its members; other small declarations and
the lines between declarations are grouped, and a fragment of a line or two
joins its neighbour. Results look like
`src/auth/session.rs:40-72 fn Session::refresh`, so a caller can tell a
definition from a call site without opening the file. A function too large for
one chunk passes its name to every piece. It covers Rust, Python, JavaScript,
TypeScript, TSX, Go, Java, C, C++, C#, Ruby, PHP, Scala, Kotlin, Bash, HTML, CSS and
JSON. A page's `<style>` or `<script>` longer than `max_chunk_lines` is cut as CSS or JavaScript is. CSS, SCSS and Less are cut between their rules, and a rule or an `@media` block longer than `max_chunk_lines` between the rules or declarations inside it. TOML is cut before its table headers, a table longer than `max_chunk_lines` between its keys. YAML is cut at its top-level keys and list items, each document of a multi-document file apart from the others unless the one before it is short, and an entry longer than `max_chunk_lines` at its own next level of indentation, so a chunk begins at an entry and not in the middle of one; other files are cut into line windows.

The `hnsw` feature adds an approximate-nearest-neighbour graph for indexes above
500 000 chunks. It changes only how the vector arm gathers candidates; the
lexical arm and the merge work the same at any size.

### Shell completions

```
mkdir -p ~/.local/share/bash-completion/completions ~/.zfunc ~/.config/fish/completions
ripsem completions bash > ~/.local/share/bash-completion/completions/ripsem
ripsem completions zsh > ~/.zfunc/_ripsem
ripsem completions fish > ~/.config/fish/completions/ripsem.fish
ripsem completions powershell >> $PROFILE
```

## Usage

```
ripsem init                       # write .ripsem/config.toml
ripsem index                      # build the index (incremental on re-runs)
ripsem search "where is auth set up?"   # updates the index first
ripsem similar src/auth.rs:40-72  # the code nearest to a location, no model run
ripsem outline src/auth.rs        # the declarations the index holds for a file
ripsem symbol refresh             # where a declaration named refresh is defined
ripsem callers load               # where load is called, from the syntax tree
ripsem callees load               # what load calls, and where each call leads
ripsem status                     # index size, counts, model, drift from the tree
ripsem status --json              # the same as JSON (schema ripsem/status/v1)
ripsem status --verify            # also read every indexed file and list the ones that changed
ripsem watch                      # keep the index in sync as files change
```

Like git, every command except `init` works from any subdirectory: it uses the
nearest parent that holds a `.ripsem` directory. `--path <dir>` overrides that.
`init` in a subdirectory of an indexed project creates a second index there,
which hides the parent's index from every command run in that subdirectory.
It warns when that happens; delete the subdirectory's `.ripsem` to go back.

The index stays out of git: `.ripsem/.gitignore` lists it, so `git status`
shows only `config.toml` (which can be committed) and that `.gitignore`. ripsem
writes the file when it is missing and never changes an existing one.
`.ripsem` itself must be a directory. A link in its place is refused, so the
index and the configuration are never written to a directory outside the
project. `ripsem model set` and `ripsem model backend` change only their own
setting in `config.toml`, and the comments and layout a user wrote are kept.
A `config.toml` saved as UTF-16, as Windows PowerShell's `>` saves it, is read
too; such a setting rewrites the file as UTF-8.

`status` also reports how far the index has drifted from the files. Hits carry
the line range their file had when it was indexed, so `tree: out of date: 3
changed, 1 new, 1 gone` tells you when a result may no longer point at the right lines.
Drift is measured the way the incremental index finds changes, so it counts
exactly what a rebuild would touch. The JSON carries it as `index.drift`
(`added`/`modified`/`removed`). `built:` says when the index file was last
written, and the JSON carries the same time as `index.written_unix`.

Results print as `path:start-end` with the declaration's name and a snippet, in
merged-ranking order. The first three hits carry their code, up to 40 lines,
so the answer can be read without opening the file. Records that cover the same lines (a declaration and the
documentation above it, or adjacent windows) are returned once, so `-k 5` means
five distinct places. The number shown runs from 0 to 1: how far the hit's
meaning rises above unrelated text in this repository, or the share of the
query's terms found literally, whichever is higher. It never rises down the
list, so a threshold keeps the top of the ranking. Each index measures its own
noise floor by matching queries about anything but code against it, so the
scale follows the repository and the model.

The words of a query need no quotes: `ripsem search where is auth set up`
asks the same as `ripsem search "where is auth set up"`. A query can also come
from stdin, with `ripsem search -`, or with no words when stdin is not a
terminal; one trailing line break is not part of it:

```
$ echo verify_password | ripsem search - -k 2 --context 0
src/login.rs:1-3  fn login  (1.000)

src/table.rs:1-3  fn render_table  (0.002)

more results below this; pass --offset 2 to see them
```

- `-k <N>`, or `--limit <N>`, sets the number of results (default 10).
- `--offset <N>` skips the first N results, counted in the ranking after every
  filter and `--min-score`, to read the next page. When more results follow,
  the output ends with `more results below this; pass --offset 10 to see
  them`. An offset past the last result prints `no further matches`. The
  ranking is made again for each page, so a page reads the same as the
  matching stretch of one larger `-k` except where a deeper search finds a
  chunk that holds every term of the query. `-l` and `--count-by-file` print
  no such line; their output is a list of files, and the page is the one
  `--offset` names.
- `--json` prints the hits as a JSON array. Each has `path`, `start_line`,
  `end_line`, `score`, `kind` and `symbol` (such as `fn` and
  `Session::refresh`, both `null` for a hit outside any declaration),
  and `snippet`. With `--offset` the array holds that page; a page shorter
  than `-k` is the last one. With `--count-by-file` each entry is a `path`
  and its `count`.
- `--in <subdir>` limits results to a subdirectory. A relative path starts
  from the current directory, as in the shell: in `src`, `--in auth` means
  `src/auth` and `--in .` means `src`. An absolute path into the repository
  works too. Repeat the flag for several directories: a hit counts under any of
  them, and `--in .` among them means the whole repository.
- `-t, --lang <LANG>` (also `--type`) keeps only hits in files of that language,
  by name or by extension: `--lang rust`, `-t py`, `--lang toml`. Repeat the flag
  or separate values with commas for several: `--lang rust,toml`. A leading `!`
  leaves a language out: `--lang '!json'`. The names are `rust` (`rs`),
  `python` (`py`), `javascript` (`js`), `typescript` (`ts`), `tsx`, `go`,
  `java`, `c`, `cpp` (`c++`), `ruby` (`rb`), `csharp` (`cs`, `c#`), `php`,
  `scala`, `kotlin` (`kt`), `bash` (`sh`, `shell`), `json`, `css`, `html`,
  `markdown` (`md`) and `yaml` (`yml`). Any other value is an extension:
  `--lang toml` finds `.toml` files. A `.h` header is read as C++ when it has a
  `class`, `enum class`, `namespace`, `template`, `virtual` or `constexpr` line, an access label or a `::` path, and as C
  otherwise; the path does not say which, so `--lang cpp` and `--lang c` both take a `.h` file, and `--lang '!cpp'` keeps it. `--lang ruby` takes `Rakefile`, `Gemfile` and the other Ruby files named by their whole name. A file with no extension that starts `#!/bin/bash`, `#!/usr/bin/env ruby` or the like is read as that language by `outline`, `symbol`, `callers` and `callees`, but `--lang` does not take it.
- `-g, --glob <GLOB>` keeps only hits whose path matches, as ripgrep's `-g`
  does, and a leading `!` leaves matching paths out: `-g '*.rs' -g
  '!*_test.rs'`. A directory counts for the files inside it, so
  `-g '!vendor/'` skips all of `vendor`. Repeat for several.
- `-e, --regex <PATTERN>` keeps only hits whose code matches the regular
  expression, for "the place that does X and mentions `foo`":
  `ripsem search retry on failure -e 'backoff|jitter'`. The pattern uses the
  Rust regex syntax and is matched against each hit's whole chunk, not just
  the snippet shown; `(?i)` ignores case. It applies before the ranking is cut
  and goes with `--lang`, `--glob`, `--in`, `--min-score` and `--offset`, but
  it is tried on the 200 best-ranked places only (more when `-k` and
  `--offset` reach further), because chunk text is read from the files rather
  than held in the index. It narrows an answer; for every occurrence of a
  string use grep. A pattern that does not parse, or compiles to more than 1
  MiB, is an error.
- `--context <N>` sets how many snippet lines print per hit (3 in a terminal,
  the whole snippet when the output goes to another program; `0` prints just
  the locations).
- `-B, --before-context <N>`, `-A, --after-context <N>` and `-C <N>` print the
  snippet lines before and after the line that names most of the query's
  words, as grep prints lines around a match; `-C` sets both sides and `-B` or
  `-A` overrides its side. They cannot be combined with `--context`. None of the four applies to `--json`, `--jsonl`, `--vimgrep`, `-l` or `-c`, which print no snippet lines.
- `--color <auto|always|never>` colours the path and the line numbers of each
  hit, and the query's words where they appear in a snippet. `auto`, the
  default, colours a terminal and leaves output piped to another program
  plain; a `NO_COLOR` set to anything but an empty string turns it off.
- `--min-score <SCORE>` keeps only strong matches, in both human and JSON output.
- `-c, --count-by-file` prints hit counts per file instead of the hits.
- `-q, --quiet` prints nothing and sets the exit status: 0 when a hit is left
  after the filters and `--min-score`, 1 when none is, so a script can branch
  on a match. Without it a search with no hits still exits 0. With `--json`, `-l` or `-c` it still prints nothing.
- `-l, --files-with-matches` lists each file with a hit once, in the order of
  its best hit, instead of the hits. It cannot be combined with
  `--count-by-file`. With `--json` it prints a JSON array of the paths as
  strings, not of hits.
- `-0, --null` ends each path listed by `-l` with a NUL byte instead of a line
  break, so `ripsem search --files-with-matches -0 'retry' | xargs -0 wc -l`
  reads paths with spaces or newlines whole. It needs `-l` and cannot be
  combined with `--json`.
- `--jsonl` prints each hit as the JSON object `--json` gives it, one to a line,
  for `jq -c` and line readers; no hit prints nothing. It cannot be combined with
  `--json`, `-l`, `-q`, `--vimgrep` or `--count-by-file`, and it is taken by
  `similar`, `callers` and `callees` too.
- `--vimgrep` prints one `path:line:column:text` line per hit, the format
  quickfix lists and grep tools read. Column is 1 and text is the hit's first
  non-blank line. It cannot be combined with `--json`, `-l`, `-q` or
  `--count-by-file`. In Vim or Neovim:

  ```vim
  " load the hits into the quickfix list
  :cexpr system('ripsem search --vimgrep -k 50 retry on failure')
  :copen
  ```
- `--since <REV>` keeps only hits in files that differ from a git revision,
  as the working tree has them: committed, staged and unstaged changes, and
  untracked files. `ripsem search --since main 'retry on failure'` reviews a
  branch. It needs a git repository and reads git with its own arguments.
- `--sort path` shows the hits of the page ordered by file and then by line,
  instead of by score. `--offset` still reads the ranking by score, so the
  page is the same set of hits either way. With `-l` it lists the files in
  path order. It cannot be combined with `--count-by-file`, which already lists
  files by count.

`ripsem similar <path>[:LINE[-LINE]]` finds the code nearest to a place
already in the index: `ripsem similar src/auth.rs:40-72`, one line
`src/auth.rs:40` (or `src/auth.rs:40:5`, as a compiler prints a place, the column being ignored), or a bare path for the whole file. A name that is not a path,
such as `refresh` or `Session::refresh`, is looked up as `symbol` looks it up:
one declaration gives its span, and several are listed with their places for
you to pick one as `similar path:line`. It reads the vectors the
index stores, so it runs no model and works offline. Its time is mostly loading
the index, not the search: 1.15 s at the fastest of five runs on 978 794 chunks
with the hashing backend. The lines asked about are left out of the answer. A whole file, or a range covering several chunks, is
looked for by the average of its chunks, so the query reads as what that code
is about rather than as its single best chunk. It takes the options of
`search` and refreshes the index first, as `search` does; an unknown path, a
line past the end of the file and a range that holds no indexed code are
errors.

`ripsem outline <path>` lists the declarations the index holds for one file, in
the order they start: `40-72  fn Session::refresh`, one line each, with the
JSON form under [JSON output](#json-output). It is the file's outline as the
index holds it. A file changed since the index was built is read again first,
as `search` does, and no model runs unless that file has to be embedded again.
A Markdown file's outline is its headings, each over the lines of its section
down to the next heading of its level or higher, as `1-30  heading Install`;
they are read from the file as it is on disk. `--vimgrep` prints
`path:line:column:text` for an editor's quickfix list, as `symbol --vimgrep`
does, and `-q` prints nothing and exits 0 when the file has a declaration and 1
when it has none.

`ripsem symbol <name>` finds where a declaration is defined. A bare name matches
every declaration whose last part is that name, so `ripsem symbol refresh` lists
`fn Session::refresh` and `fn Cache::refresh` alike, and a qualified name matches
only the declarations whose name ends in it: `ripsem symbol Session::refresh`
finds `fn Session::refresh` and `fn auth::Session::refresh`, not
`fn Cache::refresh`. A `.` may stand for the `::` between the parts, so
`Session.refresh` finds the same declarations. Each line is `path:start-end`
and the declaration, as a search prints a hit's header. The tree is read again
first, as `search` does, and no model runs unless a changed file has to be
embedded again. `--json` prints
the array described under [JSON output](#json-output). A name that no file
declares prints nothing and exits 0, with a line on stderr saying so (also with `-l` and `--vimgrep`, but not with `-l -0`, as `search -l -0` prints nothing); with `-q`
nothing is printed at all and the exit status is 0 when a declaration is found
and 1 when none is. `--vimgrep` prints `path:line:column:text` for an editor's
quickfix list, as `search --vimgrep` does, with the column of the declared name
when it is on the declaration's first line (1 when it is not) and the kind and
name as the text. `-l` lists each file that declares the name once, and with
`-0` ends each path with a NUL byte for `xargs -0`, as `search -l -0` does. `--in`,
`-t`/`--lang`, `-g`/`--glob` and `--since` keep only the declarations in files
that `search` would keep with the same filters, so `ripsem symbol refresh --in
src --lang rust` names the Rust definitions under `src`.

`ripsem callers <NAME> [PATH...]` lists where a function or method is called:
each call as `path:line:column`, the function it sits in, and its line. The
calls come from the syntax tree of each file, so a name in a string or a comment
is not one. It walks the files the index holds, after updating the index as
`search` does, and parses only the files that hold the name as a word, in parallel.
`PATH` limits the files as `--in` does. The output options are `search`'s
(`--json`, `--vimgrep`, `-l`, `-0`, `--count-by-file`, `-q`, `-k` and
`--offset`), and so are `--lang`, `-g` and `--in`. `--min-score` and `-e` are
refused, since no call is ranked. Rust, Python, JavaScript, TypeScript, Go,
Java, C#, C, C++, Ruby, PHP, Kotlin, Scala and Bash are read, and so is the
JavaScript in an HTML page's `<script>` elements, at its lines in the page. In Bash a call is
a command run by its name, so `callers deploy` finds `deploy` as a function
call and as a program, also after `command`, `sudo`, `nohup`, `exec`, `nice`, `time`, `builtin`, `env`, `trap` or `xargs` (`sudo deploy`, `env A=1 deploy`, `trap cleanup EXIT`), and a namespaced function `lib::log` is found as `lib::log` and as `log`; a command named by a variable is not found. A script run
by a path, by a shell or by `source` is found by its file name: `bash run.sh`,
`sh ./x/run.sh`, `./run.sh`, `source lib.sh` and `. lib.sh` are all calls of
`run.sh` or `lib.sh`, while `run.sh.bak` and a quoted `"run.sh"` are not. Such a
script is found only by a query that names the file: `callers sh` lists the
commands called `sh`, not every script that ends in `.sh`, as `callers run.sh`
lists the scripts called `run.sh`.

A Ruby method that ends in `?` or `!` is asked for with it, quoted for the shell: `ripsem callers 'valid?'`.
A C++ operator function is asked for by its symbol, `ripsem callers 'V::operator+'`, and is found where it is called by that name, `V::operator+(a, b)`; an operator used as `a + b` is not a call here.

A lookup that finds no call says why. A name the index declares but nothing
calls points to `ripsem symbol` for its declarations; a name with no
declaration either is usually misspelt. `-q` exits 1 in both cases and `--json`
prints `[]`.

The match is by name, not by type: `open` on two types gives the calls of
both. A qualifier narrows it. `Index::load` and `module.load` keep the calls
whose path or receiver ends in `Index` or `module`, so `crate::index::Index::load`
matches. A call through the type it sits in is read as a call of that type, so
`Self::load()` in Rust, `cls.load()` and `self.load()` in Python, `this.load()` in JavaScript, TypeScript, Java, C#, Kotlin and Scala, `s.load()` in a Go method with receiver `s`, and `self::load()` or `static::load()` in PHP
match `Index::load` inside `Index`, a Python `super().load()` is `super::load`, and a Go call on a composite literal, `Index{}.load()`, is a call of `Index`. Other names are not resolved, so a Rust `self.load()`
does not match it, and a receiver that is a call, as in `a.b().load()`, is
not narrowed to any type, and neither is a receiver chain of more than 256 links. Find those by the name alone, or with grep.
A call that the grammar reads as a plain name is not found: Ruby `save` written with no
receiver, arguments or parentheses, and Scala `save` or `a.size` without parentheses.

`--depth N` (1 to 8, default 1) goes up the call tree: after the calls of the
name, the calls of each function those calls sit in are listed too, indented two
spaces for each level, and so on up to N levels. Above the first level a
function is asked for by its bare name, as its receiver's type is not known, so
a common name such as `new` or `load` brings in the calls of every function of
that name, and each name is asked for once, so a cycle ends where a name comes
back. Each level reads the files once, however many functions it asks for, and
the list stops at 10000 calls and says so, on stderr, at the end of its last page. `-k` and `--offset` page the whole list, and
the JSON of each call carries its `depth` and, from the second level, `from`,
the place of the call at the level below whose enclosing function this call is
of. A lookup with no call at all is told as without `--depth`.

`ripsem callees <NAME> [PATH...]` is the reverse of `callers`: it lists the calls
inside one function or method, each as `path:line:column`, the callee as it was
written in the source (`s.load`, `Self::validate`, `std::fs::read`) and its line,
followed by where it leads. The declaration is found as
`symbol` finds it, so `Index::load`, `Index.load` and `load` all work, and the
calls are read from its syntax tree as `callers` reads them, so a name in a
string or a comment is not one. A call in a function nested inside it is listed
too. Each call is then looked up among the functions, methods, classes and
structs the index declares: the one declaration of its name is shown as
`path:line` and its kind and name, `3 declarations` says that several answer
it, and `external` means the index has none, as for a library function. The
lookup is by name, as `callers` is: a qualifier narrows it (`Store::validate`
leads to `Store::validate`, also when written as `Self::validate` inside
`impl Store`), and of several declarations the ones in the file of the call are
kept when it holds any. A call on `self` in Python, on `this` in JavaScript, TypeScript,
Java, C# and Kotlin, and on `Self` in Rust is a call of the type it sits in, as in `callers`. Another
receiver's type is not known, so `s.load()` leads to
the declaration of `load` when there is one, whatever `s` is.

```
$ ripsem callees Store::load
src/store.rs:5:29  std::fs::read_to_string  ->  external
    let text = std::fs::read_to_string(path).unwrap_or_default();

src/store.rs:6:22  parse  ->  src/store.rs:16  fn parse
    let parsed = parse(&text);

src/store.rs:7:15  Self::validate  ->  src/store.rs:11  fn Store::validate
    Self::validate(&parsed);
```

A name that the index declares more than once is refused, with each place
listed, as `similar` refuses it: qualify it (`Index::load`) or give the file as
`PATH`, which limits where the declaration is looked for as `--in` does and not
where the calls lead. A function is taken over the type or `impl` block of the
same name. The output options, `-k`, `--offset`, `--lang`, `-g` and `--since`
are those of `callers`, and so are the refusals of `--min-score` and `-e`; `-l`
lists the file of the declaration, and `--count-by-file` counts its calls. A
name the index does not declare says so, or names the filters when they left it out as `symbol` does, a declaration with no call says where
it is, and `-q` exits 1 for both. The lines of the declaration come from the
index, which is brought up to date first.

`--depth N` (1 to 8, default 1) goes further down: after each call that leads to
one declaration, the calls inside that declaration are listed too, indented two
spaces for each level, and the JSON of each call carries its `depth`. A
declaration is opened the first time a call leads to it, so a function that
calls itself, or two that call each other, end where the tree returns to one it
has shown, and a tree stops at 10000 calls and says so, on stderr, at the end of its last page. `-k` and `--offset` page the whole
tree in the order it is printed, and `-l` lists every file it reaches. The
lines of the declarations below the first come from the index as it stood
when the command started.

`--declared` keeps only the calls that lead to a declaration in the index, and
`--external` only the rest; they cannot be given together. With `--depth` the
tree still opens through every call that leads to a declaration, so
`--depth 4 --declared` is the tree of the repository's own code, and
`--external` lists every library call in it. In the JSON, `from` of a call
inside a declaration opened below the first level is the place of the call
that opened it, `path:line:column`, and `null` at the first level, so a client
can rebuild the tree.

The MCP server offers the same search as the `find_callers` tool, with a `name`,
an optional `path` (one directory or a list, like the command's `PATH...`), and the `lang`, `glob`, `limit`, `offset` and `since` arguments
of `search`. Its `depth` argument, 1 to 8, is the command's `--depth`: the calls of each level come in the same list, each with its `depth` and `from`. Its results come back as structured `calls`.

The `find_callees` tool is `ripsem callees` for MCP clients, and takes the same
arguments as `find_callers`, with `path` naming the files the declaration is
looked for in. It returns the declaration it read and its calls as text and as
`declaration` and `calls` in the structured content, each call with `path`,
`line`, `column`, `callee`, `qualifier`, `snippet`, `candidates` and the
`declaration` it leads to, and `next_offset` for the next page. A name declared
more than once is a tool error that lists the places. Use it to see what a
function depends on before reading its body, and `find_callers` for the other
direction. Its `depth` argument, 1 to 8, is the command's `--depth`, and `declared` and `external` are `--declared` and `--external`: the calls of each level come in the same list, each with its `depth` and `from`.

## Exit codes

- `0`: the command ran. A search with no hits also exits 0, unless `-q` is
  given.
- `1`: the command failed while running, such as a missing index, a regex or
  glob that does not parse, or a path outside the repository. A `--in`,
  `--lang`, `--glob` or `--since` filter that no indexed file passes is an
  error too, so a mistyped scope is not taken for no hits. A `-q` search or
  similar with no hit left, and a `-q` outline, symbol, callers or callees lookup that finds nothing, also exit 1.
- `2`: the command line was not accepted, such as an unknown flag or a value
  out of range. The usage message goes to stderr.

## JSON output

`search`, `similar`, `outline`, `symbol`, `callers`, `callees` and `status` print one JSON
document with `--json`. The tables below list every field with its type and meaning. A test
runs each command on a small repository and fails when the fields in a table
and the keys the command prints differ, so the tables stay true.

### `search`

The hits as an array, in the order `--sort` gives. Each element:

| Field | Type | Meaning |
| --- | --- | --- |
| `path` | string | The file, relative to the root, with forward slashes. |
| `start_line` | number | The first line of the hit, 1-based. |
| `end_line` | number | The last line of the hit, 1-based and inclusive. |
| `score` | number | From 0 to 1, as `--min-score` reads it. |
| `kind` | string or null | The declaration kind, such as `fn`; `null` outside any declaration. |
| `symbol` | string or null | The declaration's name, such as `Session::refresh`; `null` outside any declaration. |
| `snippet` | string | The code of the hit, the whole snippet. |

### `search --count-by-file`

An array with one element per file, sorted by count:

| Field | Type | Meaning |
| --- | --- | --- |
| `path` | string | The file, relative to the root. |
| `count` | number | The hits in that file among the top `-k` places. |

### `similar`

The hits nearest the place asked about, as an array in the order `--sort`
gives. Each element has the fields of `search`:

| Field | Type | Meaning |
| --- | --- | --- |
| `path` | string | The file, relative to the root, with forward slashes. |
| `start_line` | number | The first line of the hit, 1-based. |
| `end_line` | number | The last line of the hit, 1-based and inclusive. |
| `score` | number | How near the hit is to the place asked about, from 0 to 1. |
| `kind` | string or null | The declaration kind, such as `fn`; `null` outside any declaration. |
| `symbol` | string or null | The declaration's name, such as `Session::refresh`; `null` outside any declaration. |
| `snippet` | string | The code of the hit, the whole snippet. |

### `outline`

An array of the declarations of the file, in the order they start:

| Field | Type | Meaning |
| --- | --- | --- |
| `kind` | string | The declaration kind, such as `fn`, `struct` or `impl`. |
| `symbol` | string | The declaration's name, such as `Session::refresh`. |
| `start_line` | number | The line the declaration starts on, past any annotation, attribute or decorator above it, 1-based. |
| `end_line` | number | The last line of the declaration, 1-based and inclusive. |

### `symbol`

An array of the declarations with the name, in path and line order:

| Field | Type | Meaning |
| --- | --- | --- |
| `path` | string | The file, relative to the root. |
| `kind` | string | The declaration kind, such as `fn`, `struct` or `impl`. |
| `symbol` | string | The declaration's qualified name, such as `Session::refresh`. |
| `start_line` | number | The line the declaration starts on, past any annotation, attribute or decorator above it, 1-based. |
| `end_line` | number | The last line of the declaration, 1-based and inclusive. |

### `callers`

An array of the calls, in path and line order, or with `--count-by-file` the
table of `search --count-by-file`, or with `-l` an array of paths:

| Field | Type | Meaning |
| --- | --- | --- |
| `path` | string | The file, relative to the root. |
| `line` | number | The line of the called name, 1-based. |
| `column` | number | The column of the called name, 1-based, counted in bytes: a two-byte character such as `é` before it counts as two. |
| `callee` | string | The name called. |
| `qualifier` | array of strings | The receiver or path the call was written with, outermost first; empty for a bare call. |
| `kind` | string or null | The kind of the declaration the call sits in; `null` outside any. |
| `symbol` | string or null | The name of that declaration, such as `Session::refresh`; `null` outside any. |
| `snippet` | string | The line of the call, trimmed. |

### `callers --depth`

With `--depth` above 1, `callers` prints an array in the order of the levels,
the calls of the name first, then those of each function they sit in. Each
element has the fields of `callers`, and two more:

| Field | Type | Meaning |
| --- | --- | --- |
| `path` | string | The file, relative to the root. |
| `line` | number | The line of the called name, 1-based. |
| `column` | number | The column of the called name, 1-based, counted in bytes. |
| `callee` | string | The name called. |
| `qualifier` | array of strings | The receiver or path the call was written with, outermost first; empty for a bare call. |
| `kind` | string or null | The kind of the declaration the call sits in; `null` outside any. |
| `symbol` | string or null | The name of that declaration; `null` outside any. |
| `snippet` | string | The line of the call, trimmed. |
| `depth` | number | 1 for a call of the name asked about, 2 for a call of the function that one sits in, and so on. |
| `from` | string or null | The place `path:line:column` of the call at the level below, whose enclosing function this call is of; `null` at depth 1. |

### `callees`

An array of the calls inside the declaration, in source order, or with
`--count-by-file` the table of `search --count-by-file`, or with `-l` an array
of paths. The first six fields are those of `callers`:

| Field | Type | Meaning |
| --- | --- | --- |
| `path` | string | The file of the call, which is the file of the declaration. |
| `line` | number | The line of the called name, 1-based. |
| `column` | number | The column of the called name, 1-based, counted in bytes. |
| `callee` | string | The name called. |
| `qualifier` | array of strings | The receiver or path the call was written with, outermost first; empty for a bare call. |
| `snippet` | string | The line of the call, trimmed. |
| `candidates` | number | How many declarations in the index answer the call: 0 when it is external, 1 when `declaration` is set. |
| `depth` | number | 1 for a call inside the declaration asked about; with `--depth`, 2 for a call inside a declaration that one leads to, and so on. |
| `from` | string or null | With `--depth`, the place `path:line:column` of the call that opened the declaration this call is in; `null` for a call at depth 1. |
| `declaration` | object or null | The one declaration the call leads to; `null` when there is none or more than one. |
| `declaration.path` | string | The file of that declaration. |
| `declaration.kind` | string | Its kind, such as `fn`. |
| `declaration.symbol` | string | Its qualified name, such as `Store::validate`. |
| `declaration.start_line` | number | The line it starts on, 1-based. |
| `declaration.end_line` | number | The last line of it, 1-based and inclusive. |

### `status`

One object. `warning` is `null` unless the hashing backend is in use. The fields
under `index` describe the index file. While the file does not exist or cannot
be read, `index` holds only `present`, which is `false`, and `error`: the reason
the file cannot be read, or `null` when it is missing.

| Field | Type | Meaning |
| --- | --- | --- |
| `schema` | string | The schema of this document, `ripsem/status/v1`. |
| `backend` | string | The embedding backend, `hash` or `fastembed`. |
| `model` | string | The embedding model the configuration names. |
| `dims` | number | The width of the vectors, in dimensions. |
| `warning` | string or null | Why hashing results match words, not meaning; `null` with the fastembed backend. |
| `index` | object | The index file and what it holds. |
| `index.path` | string | Where the index file is. |
| `index.present` | boolean | Whether the index file exists. |
| `index.size_bytes` | number | The size of the index file. |
| `index.written_unix` | number or null | When the index file was last written, in seconds since the Unix epoch; `null` when the file's time cannot be read. |
| `index.files` | number | The files the index holds. |
| `index.chunks` | number | The chunks the index holds. |
| `index.named` | number | The chunks that carry a declaration's name. |
| `index.ann` | boolean | Whether the index has a nearest-neighbour graph. |
| `index.backend` | string | The backend the index was built with. |
| `index.model` | string | The model the index was built with. |
| `index.stale` | boolean | Whether the index was built with another backend or model than the configuration names, so `ripsem index` rebuilds it. The files are described by `index.drift`. |
| `index.drift` | object or null | How far the files are from the index; `null` when the tree cannot be walked. |
| `index.rechunk` | boolean | Whether the index was cut with other chunk settings or by an older chunker, so `ripsem index` cuts every file again. |
| `index.drift.added` | number | Files on disk that the index does not hold. |
| `index.drift.modified` | number | Files both hold, with different content. |
| `index.drift.removed` | number | Files the index holds that are no longer on disk. |

### `status --verify`

`--verify` reads every indexed file and adds one more field, under `index`:

| Field | Type | Meaning |
| --- | --- | --- |
| `index.changed_on_disk` | array of strings | The indexed files whose content no longer matches the index, relative to the root. |

## Environment variables

ripsem reads these variables and no other `RIPSEM_` variable. A test fails when
this table and the variables the source reads differ.

| Variable | Default | Effect |
| --- | --- | --- |
| `RIPSEM_HASH_ALL` | unset | Set to `1` to read and hash every file on a run, instead of trusting the file times the index stored. Other values leave it off. |
| `RIPSEM_MODEL_DIR` | the platform cache directory, under `ripsem/models` | Where the embedding model files are kept, so they can live on another disk or in a CI cache. |
| `RIPSEM_NO_GPU` | unset | Set to any value to keep embedding on the CPU. Without it, a run that embeds 256 chunks or more asks for the GPU where the platform has one, DirectML on Windows. |

## Models

```
ripsem model list                 # show available models
ripsem model set bge-base-en-v1.5
ripsem index                      # rebuilds the index for the new model
```

| Model | Dims | Disk | Merged MRR@10, automatic / hand-written | Notes |
| --- | --- | --- | --- | --- |
| bge-small-en-v1.5 | 384 | ~133 MB | 0.425 / 0.397 | default |
| all-MiniLM-L6-v2 | 384 | ~90 MB | not measured | smallest and fastest to embed |
| bge-base-en-v1.5 | 768 | ~436 MB | not measured | larger English model |
| multilingual-e5-small | 384 | ~470 MB | not measured | queries and comments in other languages |
| nomic-embed-text-v1.5 | 768 | ~550 MB | not measured | larger English model, the most memory to index |
| jina-embeddings-v2-base-code | 768 | ~644 MB | 0.464 / 0.493 | trained on code in 30 languages; the best results measured, at the largest download and more time and memory to index |
| potion-code-16M-v2 | 256 | ~32 MB | not measured | static code model (MIT): one vector per token, averaged, so it indexes in seconds and runs without the ONNX runtime; the download is checked against a pinned size and SHA-256 |

The numbers are region-level MRR@10 of the merged ranking on the benchmark in
[`eval/`](eval/README.md): four projects (axum, scrapy, nest, caddy), 1,043
queries made from doc comments and 100 written by hand, averaged over the four
projects. The code model gains +0.043 (95% interval +0.032 to +0.054) on the
automatic queries and +0.096 (+0.040 to +0.158) on the hand-written ones over
the default, and its dense retriever alone goes from 0.478 to 0.649 and from
0.297 to 0.493. It costs more: a 644 MB download against 133 MB, an index
that takes about twice as long on a GPU (1.3 to 3 times in two runs here, axum
37 s against 18 s in the latest), 940 MB of memory while indexing on a GPU
against 460 MB, and 890 MB against 240 MB for each search, which takes about
0.75 s at the median against 0.4 s. The
default stays small; set the code model when the repository is large enough
for results to matter more than the first index.

The model downloads once on first use, then everything is offline.

## Use with coding agents

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="https://github.com/Sadykhzadeh/ripsem/raw/HEAD/docs/demo/setup-light.gif">
    <img alt="adding ripsem to Claude Code, indexing a repository and searching it" src="docs/demo/setup.gif" width="880">
  </picture>
</p>

```
ripsem install claude-code        # .mcp.json and a note in CLAUDE.md
ripsem install cursor             # .cursor/mcp.json and a rule in .cursor/rules
ripsem install vscode             # .vscode/mcp.json and .github/copilot-instructions.md
ripsem install gemini             # .gemini/settings.json and a note in GEMINI.md
ripsem install roo                # .roo/mcp.json and a rule in .roo/rules
ripsem install opencode           # opencode.json and a note in AGENTS.md
ripsem install codex              # .codex/config.toml and a note in AGENTS.md
```

`install` registers the server, writes `.ripsem/config.toml`, and adds a short
note that tells the agent to reach for `search` before grepping. Restart the
agent in the directory and it can call `search` directly.

Running `install` again changes nothing. An agent config that is not plain JSON
(or TOML for Codex) is left as it is, comments and trailing commas included, and
the command names the file to fix before it is run again. The exception is the
VS Code and OpenCode configs, which those editors read with comments and
trailing commas: `install` adds its entry to such a file as text, keeping them.

`ripsem install --dry-run <agent>` says which files it would write and writes none.

`ripsem uninstall <agent>` takes out what `install` added to that agent's files: the
server entry and the note, leaving the rest of each file as it was, comments
included, and deleting a file that held nothing else. A note that was edited
after it was added is left for you to remove. `.ripsem` stays. `--dry-run` works
there too.

The server sends the same note as its MCP instructions. Claude Code loads the
descriptions of MCP tools only when the model looks a tool up, so the model
learns that `search` exists, and when to use it, from the instructions and the
note in `CLAUDE.md`.

`ripsem mcp` speaks MCP over stdio and exposes a `search` tool: a `query`, and
optionally a `path` to stay inside (one directory or a list), a `lang` and a `glob` (each one string or a
list, as `--lang` and `--glob`), a `regex` (only hits whose code matches it, as
`--regex`; an invalid pattern is a tool error), a `limit` (default 5, at most
50), an `offset` (default 0) to skip results and read the next page, and a
`min_score`, and a `since` git revision (as `--since`: only files that differ
from it, untracked files included). When more results follow, the text ends with
the line `More results below this; pass offset=5 to see them.` A client on MCP
revision 2025-06-18 or later also gets the hits as `structuredContent` (`hits`
with `path`, `start_line`, `end_line`, `score`, `symbol` (the kind and the name
the text shows, such as `fn Session::refresh`), `snippet`, and `next_offset`,
`null` on the last page), described by the tool's `outputSchema`.
An `offset` past the last result is an answer, not an error: `No further results` from `search` and `find_similar`, `No further matches` from `find_callers`. An argument outside the schema comes back as a tool error that names
what is expected, so the agent can correct the call.

The `find_similar` tool is `ripsem similar` for the agent: a `path`, and
either `line` and `end_line` or a place written as a suffix on `path`, as the
command line takes it (`src/auth.rs:40-72`); with neither, the whole file is
meant. `path` may also be the name of a declaration, such as `refresh` or
`Session::refresh`, looked up as the `symbol` tool does: one declaration gives
its span, and several are an error that lists them with their places. It returns
the code nearest to that place, with `limit`, `offset`, `min_score`, `lang`,
`glob`, `regex` and `since` as `search` takes them, and `within`, a directory
or a list of them to keep the results under, as `ripsem similar --in` does. Its errors are the CLI's
messages, such as a file that is not in the index or a line past its end.

The `outline` tool is `ripsem outline` for MCP clients: a `path` to one file
returns its declarations in the order they start, each with its kind, name and
line range, so the client can read a long file's layout and then only the lines
that matter. The declarations are also in the structured content as
`declarations`, each with `kind`, `symbol`, `start_line` and `end_line`, for
revision 2025-06-18 and later.

The `symbol` tool is `ripsem symbol` for MCP clients: a `name`, whole or its
last part, returns the file and line range of each declaration with that name,
as text and as `declarations` in the structured content, where each row also has
its `path`. It takes `path` (one directory or a list), `lang`, `glob` and `since` as `search` does, to
narrow the answer.

The `index_status` tool, which takes no arguments, returns what `ripsem status --json` prints (as structured content too, for revision 2025-06-18 and later)
plus `updating`, whether the server is indexing right now, so an agent that
finds nothing it expects can see whether the index exists and how many files
have changed since it was built. All the tools carry the standard MCP
annotations (`readOnlyHint` and `idempotentHint` true, `destructiveHint` and
`openWorldHint` false) and a title, so a client can run them without asking each
time. `search`, `find_similar`, `outline` and `symbol` refresh ripsem's own
index under `.ripsem/` before they answer, and touch nothing else. In a
directory with a `.ripsem` directory the server keeps the index current by
itself: it builds the index on its first start and re-embeds the code the agent
changes. Running `ripsem index` once beforehand has the index ready before the
first search.

Any other MCP client takes the same entry in its own config:

```json
{
  "mcpServers": {
    "ripsem": { "command": "ripsem", "args": ["mcp"] }
  }
}
```

Without ripsem installed, the client can start it through npm with
`"command": "npx", "args": ["-y", "ripsem", "mcp"]`.

The server finds the index from the directory it starts in. To point it at a
repository elsewhere, add `"--path", "/path/to/repo"` to `args`; `install
cursor` and `install vscode` write `"--path", "${workspaceFolder}"`, which the
editor expands to the project. VS Code lists its servers under `servers`
rather than `mcpServers`. A client that shares its workspace roots, such as one that starts the
server from the home directory, points it at the project itself, and `--path`
overrides them.

## Configuration

`.ripsem/config.toml`:

```toml
backend = "fastembed"
model = "bge-small-en-v1.5"
chunk_lines = 40
chunk_overlap = 8
max_chunk_lines = 50
max_file_kb = 1024
skip_generated = true
exclude = []
```

`chunk_lines` and `chunk_overlap` size the line windows used for plain-text
files and languages without a parser. `max_chunk_lines` caps a single semantic
chunk; larger functions are split. A `chunk_overlap` set in the file must be
below both windows, or the config is refused; one left at its default is cut
to half of a smaller window, so `max_chunk_lines = 5` on its own works. After changing any of the three, the next
`ripsem index` cuts every file again and embeds only the chunks whose text
changed (on axum, `chunk_lines` from 40 to 30 embedded 50 of 4,213 chunks).
Files larger than `max_file_kb` are skipped. `exclude` takes gitignore-style
globs, on top of `.gitignore`, an optional `.ignore` (the file ripgrep reads, in the same syntax, which
git does not know) and an optional `.ripsemignore`. A glob without a
slash matches at any depth, as in `.gitignore`: `vendor` excludes every
directory named `vendor`. `/vendor` and `./vendor` mean the same and exclude
only the one at the project root, and `src/sub/` with a trailing slash excludes
that directory. On Windows a backslash is a separator too, so
`vendor\third_party` is `vendor/third_party`. A glob cannot start with `!`;
put negations in `.ripsemignore`. A glob that starts with `!`, one that does not parse, such as `[a`, and one that names no path, such as an empty string, are refused as soon as the file is read, by `status` too.
`backend = "hash"` matches words instead of meaning; builds without the
`fastembed` feature start with it.

The file may start with a UTF-8 byte order mark and may use CRLF line endings.
A file that is not UTF-8 is read as Windows-1252, and UTF-16 without a byte
order mark is read as text. A file that is mostly UTF-8 keeps its characters
around a stray byte, which becomes U+FFFD.
An unknown key, a value of the wrong type, a size of 0 and a `model` that is
not in `ripsem model list` are all errors, and the message names the file and
the key. No environment variable sets a key in the file; `--path` picks the
project. The variables that change a run are `RIPSEM_HASH_ALL`,
`RIPSEM_NO_GPU` and `RIPSEM_MODEL_DIR`, each described where it applies.

`skip_generated` leaves out files that are committed but written by a machine:
lock files, `go.sum`, `*.min.js`, `*.min.css`, source maps and protocol buffer
output (`*.pb.go`, `*.pb.gw.go`, `*_pb2.py`, `*_pb2_grpc.py`, `*.pb.h`,
`*.pb.cc`). `.gitignore`
does not cover them because they are committed on purpose, and a single lock
file can outweigh everything written by hand. Set it to `false` to index them
anyway.

## How it works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="https://github.com/Sadykhzadeh/ripsem/raw/HEAD/docs/how-it-works-light.svg">
    <img alt="ripsem index cuts files into chunks and stores embedding vectors and code-aware terms; a search runs vector similarity and BM25 over them and merges both rankings into ranked places" src="docs/how-it-works.svg" width="880">
  </picture>
</p>

1. **Walk.** The tree is read the way git sees it: `.gitignore`, the global
   gitignore, `.git/info/exclude`, `.ignore` and `.ripsemignore` apply, and binary files, blank files, files
   above `max_file_kb` and machine-written files are left out. A symbolic link
   is not followed, so a file is indexed once, under its own path.
2. **Chunk.** tree-sitter cuts each file at function and type boundaries and
   names every chunk after its declaration. A function or method is a chunk
   of its own however few lines it has, a class or `impl` is cut into one
   chunk per member, and what is no declaration is grouped up to
   `max_chunk_lines`. A doc comment or docstring becomes a second record for
   the same declaration, because an author describes code in words the code
   itself rarely uses. Markdown is cut at its headings, so a hit starts at
   the heading that says what the text is about and a code block in it stays
   whole.
3. **Embed and tokenise.** Each chunk gets a vector from the local model, read
   under its file's path and its declaration's qualified name (`src/io.ts: fn
   IoAdapter::mapPayload`), so a method cut out of its class still says what it
   belongs to. The vector is stored as int8, next to a set of terms in which
   identifiers are kept whole and also split at `snake_case` and `camelCase`
   boundaries. Text in a script written without spaces between words, such as
   Han, Hiragana or Katakana, is kept as pairs of neighbouring characters.
   Every chunk also lists the declarations it holds, with their lines.
4. **Search.** The query runs through both arms and their rankings are merged
   by reciprocal rank fusion. With the hashing backend the vectors do not
   vote, since they only record which words occur: the lexical arm ranks, and
   the vectors place whatever no word matched. A chunk holding every informative term of the
   query comes first, which is what makes identifiers and error messages
   reliable. A query that names a declaration, typed as code or spelled out in
   words, puts the chunk declaring it above the chunks that only use it, and
   reports that declaration. Below that, code ranks above tests, unless the
   query asks for tests, and above prose that describes it.
5. **Keep up.** The index is one file, `.ripsem/index.bin`. A re-run reads only
   files whose content changed and embeds only the chunks whose text changed;
   a new model or new chunk settings rebuild it.
   `ripsem watch` keeps it current as files change, and the MCP server picks up
   a rebuilt index without a restart.

## Troubleshooting

**A file never shows up in results.** `ripsem index --dry-run` lists every file
the index takes in, and says how many of the files it reaches it left out and why.
Files that `.gitignore`, `.ignore` and `.ripsemignore` hide are never reached, so they are not
counted. A file is left out when `.gitignore`, `.ignore`, `.ripsemignore` or
`exclude` matches it, when it is binary, blank or empty, a minified bundle (at
least 8 KiB with lines averaging 4 KiB or more), or larger than `max_file_kb`,
or when `skip_generated` treats it as machine-written. A symbolic link is not
followed, so the file it points to is indexed under its own path only.

**A run says it skipped something.** `warning: skipped ...` names the first
three paths the walk could not read, with a count for each kind: files that
could not be opened, directories that could not be listed (shown with a trailing
`/`), and files whose names are not valid UTF-8, which the index cannot store.
The rest of the tree is indexed and the exit status is unchanged.

**A result points at the wrong lines.** The file changed after it was indexed.
`ripsem search` updates the index before it searches, and `ripsem watch` or a
running MCP server keeps it current; `ripsem status` shows how far it has
drifted.

**An edited file is not picked up.** A file whose size and modification time
are what they were when it was indexed is not read again, by `index`, `search`,
`watch`, the MCP server or `status`, so a file rewritten with different
contents, the same size and the same modification time is not seen as changed.
`search` does not print the old text of such a file: before it prints a hit, it
checks the file's hash against the index, and when they differ it reads that
file again and searches once more. The MCP server leaves such hits out without
reading the file, until a `ripsem search` or `ripsem index --force` run reads
it. Set `RIPSEM_HASH_ALL=1` for a run (`RIPSEM_HASH_ALL=1 ripsem status` shows
what is out of date) or run `ripsem index --force` to read every file.
`ripsem status --verify` reads the indexed files and lists the ones whose
content differs from the index, the same-size rewrites included; a file that is
gone is listed too. The check before a hit applies to `search`, and `symbol` and
the declared count of `callers` check the files that declare the name they were
asked for, so they do not name a declaration the file no longer has. A
declaration that a same-size rewrite adds is not found until `ripsem index
--force` runs, because no file is read for a name the index does not hold.

**Search says the index was built with another model.** The config names a
different model or backend than the index. `ripsem index` rebuilds it for the
config.

**The agent does not call `search`.** The server starts with the agent, so
restart the agent in the repository after `install`. In Claude Code, `/mcp`
lists the servers it has connected to.

**The first index takes a while.** It downloads the model once and embeds every
file, showing the chunks embedded so far and an estimate of the time left. It
saves its progress about once a minute, so an interrupt such as Ctrl-C keeps
the files saved before it and the next run embeds only the rest. Every later run
embeds only the code that changed. On Windows a job of 256
chunks or more runs on the GPU through DirectML, about three times faster than
on the CPU (indexing axum took 17 s against 61 s, on a mid-range GPU against a
6-core CPU); `RIPSEM_NO_GPU=1` keeps it on the CPU, for example when a graphics
driver misbehaves. The model is cached in `~/.cache/ripsem/models` on Linux (or
`$XDG_CACHE_HOME/ripsem/models` when that is set),
`~/Library/Caches/ripsem/models` on macOS and
`%LOCALAPPDATA%\ripsem\cache\models` on Windows; `RIPSEM_MODEL_DIR` names
another directory for it.

**`ripsem.exe` fails to start on Windows.** A missing `VCRUNTIME140.dll` or
`MSVCP140.dll` means the Microsoft Visual C++ Redistributable is not installed:
`winget install Microsoft.VCRedist.2015+.x64` adds it. A missing `DirectML.dll`
means it was not kept next to `ripsem.exe` when the archive was unpacked.

## How well it finds things

The benchmark in [`eval/`](eval/README.md) runs the real `ripsem search`
against four pinned projects (axum, scrapy, nest and caddy), with 1,043
questions made from the first sentence of a function's doc comment (the comment
is cut out of the indexed copy) and 100 written by hand, without naming the
answer. A result counts when it is in the file of the answer (file) or covers
the answer's lines (place). The table is MRR@10, which is 1.0 when the answer
is always first and 0.5 when it is second on average, and in brackets the share
of questions with the answer in the first ten results, averaged over the four
projects.

| | Hand-written, place | Hand-written, file | Automatic, place | Automatic, file |
| --- | --- | --- | --- | --- |
| Default model | 0.397 (68%) | 0.587 (86%) | 0.425 (74%) | 0.703 (91%) |
| Code model (`jina-embeddings-v2-base-code`) | 0.493 (77%) | 0.673 (87%) | 0.464 (80%) | 0.715 (93%) |
| Hash backend (words only) | 0.326 (47%) | 0.478 (70%) | 0.349 (59%) | 0.652 (87%) |
| ripgrep on the question's words | 0.103 (29%) | 0.103 (29%) | 0.168 (41%) | 0.169 (42%) |

In plain words: with the default model the right file is among the first ten
results for about nine automatic questions in ten and about eight and a half
hand-written ones in ten, and the right lines for about three in four and two
in three. The right file is usually, not always, the first or second one. The
code model finds clearly more of the hand-written questions, the ones that read
like a person asking, and a little more of the automatic ones. The hash backend
matches words only and is behind on both; ripgrep with the same words, which is
what a keyword search does with a question, is far behind. Searching takes
about 0.4 s with the default model, and building an index takes 18 s for axum
(487 files) and 78 s for nest (2,798 files) on a GPU.

What it does not show: four projects in four languages, 100 hand-written
questions (their 95% interval is about 0.08 wide on either side, so a gap of
0.05 between two rows is not a difference), and questions written by one person
or taken from comments, not from the questions your team asks. Counting a hit
by the lines it covers favours large chunks, so the file columns are the ones
to compare across versions of ripsem. To run it yourself, see
[`eval/README.md`](eval/README.md).

## Quality

Ranking is held to a benchmark of labelled questions over four real projects in
four languages (Rust, Python, Go and TypeScript), each pinned at a release tag.
The questions come in the four shapes people actually search with: a
description in their own words, an identifier, a message seen in output, and a
name remembered wrong. The merged ranking has to beat either retriever alone,
put the answer's file in the top five for at least 86% of its 73 questions,
and cost less to read up to the answer than the file the answer is in. Those
are file-level questions over a small set; the section above measures more. A second test searches
for every name declared once in those projects: the first hit has to be that
declaration, under its own name, for at least 95% of them, and no hit on a
declaration's lines may carry another name.

```
cargo test --release --test retrieval_quality -- --ignored --nocapture \
  fusion_beats_either_retriever_alone a_declared_name_leads_to_its_declaration
```

The first run clones the four projects into `target/corpora` and downloads the
model. [CONTRIBUTING.md](CONTRIBUTING.md) describes how a change to ranking is
measured.

## License

Apache-2.0
