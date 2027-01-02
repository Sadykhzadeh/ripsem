# Changelog

## Unreleased

- `symbol --code` prints the code of each declaration under its place, and with `--json` gives it as `code`. The MCP `symbol` tool does the same with `code: true`, up to 24,000 bytes in an answer, so an agent reads a definition in one call instead of finding it and then reading the file.
- `symbol`, `similar`, `callees` and their MCP tools find `fn Session.refresh`, a kind before a dotted name, as they find `Session.refresh` and `fn Session::refresh`.
- `--in` (and the MCP `path`) held to a directory that an ignore file leaves out, or to a symbolic link, even one that points nowhere, says that this is why nothing is indexed under it. It said only that nothing was.
- `--since` run from a git hook names the files that changed. A hook is given `GIT_DIR` and `GIT_INDEX_FILE`, under which a project below the top of its repository, or in a linked worktree, had every file taken for changed, or the lookup failed with `git ls-files failed`.
- `callers`, `callees` and the MCP `find_callers` and `find_callees` take a declaration as the answers print it, `fn Session::refresh`, as `symbol` and `similar` do. They refused it as not a function name.
- A shell function holding an expansion such as `"${path%]}"` or `"${list:+$list;}"` is declared, and its calls are read, where `outline`, `symbol`, `callers` and `callees` missed them. The chunking revision moves from 171 to 172, so an index built before this change reads such files again.
- `callers` and `callees` read a JavaScript or TypeScript call of a function in parentheses after `await`, such as `util.load` in `await (0, util.load)()`, which compiled modules are full of. They did not see it.
- A declaration with a comment after its annotation or attribute, such as `@Override // Reporter` on the line above a Java method, starts at its own line in `outline`, `symbol` and `callees`, where it started at the comment's line. The chunking revision moves from 170 to 171, so an index built before this change reads such files again.
- A search, `similar`, `symbol` or `callers` held to a scope, such as `-g 'tests/**'`, checks that some file passes it once per file, not once per chunk of code up to the first one that does. Over 20,000 files in 100,000 chunks, held to a directory that sorts last, `search` took 107 ms and now takes 89, and the MCP `search` tool took 38 ms and now takes 20.
- `callers` and `callees` read a Rust struct built inside `vec!`, `assert_eq!` or `assert_ne!` with its fields written out, such as `Row` in `vec![Row { id: 1 }]`. Outside a macro it was already a call. A pattern or a declaration in a block written there, such as a `match` arm, is not.
- `callers` and `callees` read the receiver of a Python method call starred into the first item of a list, or returned or yielded after other values, such as `self` in `[*self.rows()]`. The call was read without it, so `callers Table.rows` missed it.
- `callers` and `callees` read a TypeScript call with a `!` that follows an operator, such as `this.drop` in `!on || this.drop!(w)`. They did not see it.
- A C or C++ prototype followed by macros the language reserves by their `__`, such as `int f(int) __THROW __nonnull ((1));` or `int f(void) __must_check;`, or with one between the type and the name, `int __must_check f(void);`, is declared, as are two upper-case macros on the line of a prototype. `outline`, `symbol` and `callers` did not see them. An existing index is cut again on the next `index`.
- `callers` and `callees` read a Rust struct built inside `vec!`, `assert_eq!` or `assert_ne!` with its fields written out, such as `Row` in `vec![Row { id: 1 }]`. Outside a macro it was already a call.
- `callers` and `callees` read a Python call unpacked into `print` or `exec` after other arguments, such as `split` in `print(a, *line.split())`. They did not see it.
- The MCP `outline` and `find_similar` tools say that the project's root, given as `.`, is a directory, and `outline` that an empty `path` is empty, as the commands do. They said `names no file`.
- `callees` and `find_callees` look once, not at every call, for a declaration held twice among those of a name, which cost a tree with many calls of a common name most of its time. Over 20,000 files that each declare `new` once and `render` twice, a function with 300 calls of them took 1.5 s and now takes 0.45; over 1,000 such files it took 63 ms and now takes 33.
- The MCP `symbol` and `find_similar` by name no longer slow down with the square of the files written just before the index was, as after a checkout the watch indexes at once. Each such file was searched for through the whole index; a `symbol` call over 5,000 of them took 176 ms and now takes 80, and over 20,000 took 1.3 s and now takes 0.28.
- The MCP server applies an edit of `.ripsem/config.toml` to its tools, as its watch already did. It kept the settings it started with, so after a file was added to `exclude` and `ripsem index` run, the next `symbol`, `outline` or `find_similar` put the file back into the index and answered from it.
- `callers --depth` and the MCP `find_callers` with a depth, for a name nothing calls, say so from the tree they have already read, where they read and parsed every file that holds the name a second time to say it. Over 1,207 files, `callers` of a name declared once and called nowhere took 278 ms with `--depth 2` and now takes 182. The words are the ones a lookup without a depth gives.
- `ripsem similar NAME` reads the index once. It was read whole twice, once to find where the name is declared and once for the page of nearest places: over an index of 32 MB in 39,109 chunks, the command took 152 ms and now takes 86. A file that changed since it was indexed is still read again before the name is settled.
- The MCP `find_similar` of a declaration's name, the `outline` of a Markdown file and `index_status` are answered from the index the server already holds, where each read and decoded the index file again. Against an index of 32 MB in 39,109 chunks, one call took 46 ms, 40 ms and 30 ms, and now takes 13 ms, under 1 ms and 8 ms. All three still notice a file that changed since it was indexed, a Markdown file the index does not hold is still an error, and `index_status` still reports an index another process wrote.
- A page of hits decodes each file it shows lines of once, where every hit decoded its whole file and counted the lines from the top of it again. A `--regex` pattern and `similar` read the files the same way. Over one 907 KB file holding 15,000 declarations, `search -k 3000` took 1.9 s and now takes 0.13.
- A search, a `symbol` lookup or a `callers` run held to `--glob`, `--lang`, `--in` or `--since` tests each file once instead of each of its chunks. The filter is matched against a path and every directory above it, which an index of 39,109 chunks in 1,207 files asked 78,000 times for one search; with four globs such a search took 111 ms and now takes 86.
- `outline` of a file in a language ripsem has no grammar for, such as Lua, says that it reads no declarations there, and so do `symbol`, `callers`, `callees` and the MCP tools under `--lang vue`. They said that the file has none, or to check the spelling.
- `ripsem install` names the directory it cannot create, where it printed a bare `Permission denied`.
- `--since` in a repository git refuses to read gives git's reason, such as an owner it does not trust and the `safe.directory` command that allows it. It said the directory is not in a git repository.
- `ripsem model set` puts right a `config.toml` that names a model the catalogue does not hold, and the error about such a file says so. It refused with that same error, so the file had to be edited by hand.
- `search`, `similar`, `callers` and `callees` print a long line of code to another program as the file has it. A line over 96 characters was broken in two and runs of spaces in it were closed up, which only a terminal needs.
- `callers` and `find_callers` held to a path with no call in it, when there are calls elsewhere, name the path and count them, where they said the name had no calls, only that it was declared.
- `outline`, `similar` and their MCP tools say when a file is not in the index because it is a symbolic link, lies under one, or is left out by `.gitignore`, `.ignore` or `.ripsemignore`. They advised running `ripsem index`, which changes none of these.
- `--since` (and the MCP `since`) takes in the changed files of a submodule and the files of a repository cloned inside the project. Git reports either as one directory, so a search of what a branch changed left out every edit in a submodule, and said `no indexed file matches` when those were the only ones. A `core.fsmonitor` command that a cloned repository configures for itself is not run to list its files.
- The MCP `find_similar` tool words two refusals as `ripsem similar` does, which the guide says it does: an empty `path` said `'' names no file`, and a place such as `src/auth.rs:abc` was reported as a file the index does not hold without saying what a line range looks like.
- `-l -0` that cannot write its paths, such as to a full disk, is an error. `search`, `symbol`, `similar`, `callers` and `callees` exited 0 with the list lost, since no line break flushed it before the program ended.
- The README is a short introduction to what ripsem is for. Everything it said in detail is in the new `GUIDE.md`, which the crate carries too.
- A JavaScript or TypeScript class member named by a string or a number, `'quoted'() {}`, `42() {}` or `'on-click' = () => {}`, is in `outline`, `symbol`, `callers` and `callees` under its text without the quotes, as `Store::quoted`, where it was left out. A computed name such as `[Symbol.iterator]()` is still left out. The chunking revision moves from 167 to 168, so an index built before this change reads such files again.
- A JavaScript or TypeScript function held by a variable in a block that no function is around, a top-level `if (server) { const register = () => {} }` or a `const` a namespace does not export, is declared, so `outline`, `symbol`, `callers` and `callees` name it; one inside a function is still left to the function. The chunking revision moves from 168 to 169, so an index built before this change reads such files again.

## 0.5.0 (2026-12-27)

Declarations and calls: a new `callees` command, and the 362 entries below, most of them about what `outline`, `symbol`, `callers` and search find in each language. The main points:

- **Every index is cut again, once.** The chunking revision goes from 31 to 167, so the first `ripsem index` after the upgrade reads every file, cuts it again and sends it to the model again; `status` says so before it happens.
- **`ripsem callees` is new.** It lists the calls made inside one declaration and leads each to the declaration it names, `--depth` opens them as a tree, and `find_callees` does the same over MCP. A call it cannot settle on one declaration is refused with what would settle it, a call into the standard library or onto a type nothing declares is `external`, and a bare name is looked up in the scopes around it.
- **What counts as a declaration, in each language.** Constants, properties, enum members, type aliases, fields a constructor promotes and the items written inside macros are declared now, in C, C++, Rust, Go, Java, C#, Kotlin, Scala, Python, Ruby, PHP, JavaScript, TypeScript, Bash and Markdown; a declaration is named under the type or namespace it sits in; and names that no code declares, `fn TEST`, `class exports`, `var _`, `const _`, are gone. A file that only a shebang or an uncommon extension identifies is read as the language it is.
- **Which calls `callers` finds.** The calls in the body of a C or C++ `#define`, a call through `self`, `this` or a class keyword, the command a shell runner such as `env` or `sudo` starts, and the many calls the grammars had given to an operator or a keyword instead of to the function.
- **Search and ranking.** A page that comes back short is filled from deeper in the ranking, so a short page means the last page again; both long declarations of a name that a file declares twice are shown; `--regex` is still tried on no more places than its help names.
- **The MCP server.** It keeps the index current in a project that was indexed after it started, says why a background index failed instead of reporting none, and builds the index once when the system gives it no watcher.
- **Broken files, unread files and speed.** One small file with thousands of `List<`, `<div>` or here-documents left open could take over 2 GB and leave a repository with no index; such a file is now cut by lines. `callers`, `callees`, `symbol`, `outline` and `similar` name the files they could not read. `symbol` of a common name and `outline --vimgrep` of a long file are several times faster.
- **The walk.** POSIX character classes in ignore patterns, matching without regard to case on Windows and macOS as git does there, and a `.ripsemignore` whose rules could not be applied is an error instead of silence.

- `outline --vimgrep` of a file with many declarations is no longer slower than `outline` itself: the start of each line is noted once instead of being counted from the top of the file for every declaration. A file of 20,000 functions took 2.3 s and now takes 0.08.
- A file saved in the same second as the index is stored with no stat, and the server took that for a changed tree: every `symbol`, `callers` and `callees` then redid, from the index on disk, the update the watcher had already made. That one file's text is now compared with what the index holds, and a file whose text really did change is still seen as a change.
- `symbol` of a name that many files declare is faster, since the files to check are looked up in one pass over the index instead of searching all of it once per file. With `new` declared in 2,000 files of an index of 82,000 chunks, `symbol new` took 0.45 s and now takes 0.16.
- `callers`, `callees`, `symbol`, `outline` and `similar` name the files the update before the answer could not read, as `search` does, so a function called only in a file nobody can read no longer reads as dead code: `callers helper` said "no calls of helper found, but helper is declared 1 time". The warning goes to stderr, the answer is unchanged, and `-q` prints only the answer.
- A file with thousands of type arguments, page elements, page comments or here-documents open at once, such as 100 KB of `List<` with no `>` in it, is cut into line windows instead of being parsed. One such file took time and memory in the square of its length, over 2 GB for 100 KB of text, so `ripsem index` was killed and the whole repository was left with no index at all. A file with up to 1024 of them open is read by its grammar as before; of 29,401 real sources measured, the deepest page had 128 elements open and the deepest other file 64 type arguments.
- The declarations of the `<script>` elements of a page are read no deeper than 512 levels of nesting, the depth a script file's own declarations are read to. Each level carries the names of the levels above it, so 80 KB of page with thousands of nested functions in a script gave a 47 MB index, where the same script in a `.js` file gave 0.2 MB.
- A file with thousands of comment lines in a row is cut much faster: 20,000 lines above one declaration took 6.2 s to index and now take 0.17, since asking the grammar for the node before or after another walks the nodes again from their parent, and that was done once per line. Every edit of such a file paid it again.
- A `--regex` pattern is tried on no more places than its help says, the 200 best-ranked and more for a page that reaches further, now that a short page is filled from deeper in the ranking: each place costs a read of its file, so a page that is short because few of them match stays short.
- The first page of `ripsem callers` reads the files that hold the name in batches, in the same order, and stops once it has one call more than the page shows, which is what says that another page follows; it read and parsed every file that holds the name, which for a common name is most of a repository and takes seconds. A name with no call anywhere still reads every file, because nothing less can tell that there is none.
- `ripsem install` replaces the note an earlier version wrote in an agent's instructions file and `ripsem uninstall` removes it. The note gained two sentences after 0.4.0, so on an upgrade `install` said the file already had a note and left the old one, and `uninstall` called it a note you had changed and refused to take it out. A note you did change is still left alone.
- A `.ripsemignore` whose rules were not applied is an error naming the file, the line and the pattern. A pattern the walk could not read was left on the directory entry and never looked at, and a rules file it could not open at all was passed over without a word, so the files those rules name were indexed; a project writes that file to keep its own files out. A `.gitignore` keeps git's behaviour, which is to skip the line.
- An `mcp` server that cannot get a file watcher, as it cannot when a user's inotify instances are all taken, builds the index once and goes on without keeping it current, naming the limit to look at. It stopped before building any index, and its searches then told you to run `ripsem index` without saying that the server had tried. `ripsem watch` run by hand still fails, with the same hint, and a directory that could not be watched names its error.
- A background index of the `mcp` server that fails says why: the failure is logged as a warning, kept for the project it belongs to, and named both by a search that has no index to answer from and by `index_status`. The thread that builds it reports at `info` while the default filter shows warnings only, so a first index that failed left a search answering "no index yet; run `ripsem index`", `index_status` reporting no index and no reason, and standard error empty.
- An `mcp` server keeps the index current in a project that was indexed after it started: it looks for one to keep current at every message, and keeps at most one watcher per directory. A server started where there was no `.ripsem` yet started no watcher, and opening the index later started none either, so an index built beside it with `ripsem index` was never kept current for as long as the server ran.
- A search page is filled from deeper in the ranking, four times as deep each round until it is full or the ranking is used up, so a short page means the last page again. A long declaration is reported as the whole of itself and covers the records inside it, which are what ranks next, so a search whose best places all lay inside one hit came back with that hit alone and said that nothing followed, while the same search with a larger `-k` listed thirteen.
- A file that declares one name twice shows both places even where the declarations are too long for one chunk: two overloads of `load` in `Loader.java`, or the `Display::fmt` and `Debug::fmt` of one type, were one place at every `-k` and the second never appeared. The pieces of a long declaration all carry its name and the ranking reports the pieces of one name in one file once; they are now told apart by the declaration they belong to.
- A run that recuts every file, as the first run after a release that cuts files differently is, keeps the files it had not reached when it is stopped: its checkpoint carries their records and saves the index under the settings they were cut with. The checkpoint carried nothing over, because the records it holds are kept per file only while the cut is unchanged, and it saved the half-built index under the new settings, so stopping such a run dropped every file it had not reached: searches stopped finding them, and the next run sent all of them to the model again.
- A file is indexed under the hash of the bytes it was cut from, not the hash the walk saw before the read. A file written between the two was indexed under the older hash, so restoring it left the index holding text that is nowhere on disk, with a hash and a stat that made every later run, `status --verify` included, call the file current.
- A variable at the top of a C file with an attribute macro after its name, `static int debug __read_mostly = 1;` or `static const struct of_device_id ids[] __initconst = {..};` as in the Linux kernel, is declared as `var debug` and `var ids`, where it was left out. The chunking revision moves from 166 to 167, so an index built before this change reads such files again.
- A macro called among the members of a C++ class, `DISALLOW_COPY_AND_ASSIGN(Box);` or `Q_PROPERTY(..)`, is no longer declared as the method `fn Box::DISALLOW_COPY_AND_ASSIGN`. Its name has to be in upper case with an underscore and have no return type; a constructor is still declared. The chunking revision moves from 165 to 166, so an index built before this change reads such files again.
- A JavaScript function given to a wrapper after a comment, `const Row = memo(/* cheap */ () => ..)` or with a `//` line above it, is declared as `fn Row`, where the comment was taken for what the wrapper is given. The chunking revision moves from 164 to 165, so an index built before this change reads such files again.
- A positional C# record, `record Point(int X, int Y);`, has the properties `property Point::X` and `property Point::Y` in `outline` and `symbol`, as it does in the language. The parameters of the constructor of a class are not properties and are not listed. The chunking revision moves from 163 to 164, so an index built before this change reads such files again.
- A property that a PHP constructor promotes, `public function __construct(private Mailer $mailer)`, is declared as `property Sender::mailer`, as one written in the class body is. The chunking revision moves from 162 to 163, so an index built before this change reads such files again.
- The fields of a Scala case class, `case class Point(x: Int, y: Int)`, are declared as `val Point::x` and `val Point::y`; a parameter of its second list, or of a class that is no case class and writes no `val`, is none. The chunking revision moves from 161 to 162, so an index built before this change reads such files again.
- A property that a Kotlin or Scala class declares in its constructor, `data class User(val name: String, var age: Int)`, is declared as `val User::name`, as one in the class body is, where a data class had none. A parameter with no `val` or `var` is not. The chunking revision moves from 160 to 161, so an index built before this change reads such files again.
- A JavaScript or TypeScript variable that a module exports, `export const useStore = create(..)`, is declared as `const useStore`, and so is a constant in upper case at the top of a file, `const MAX_SIZE = 5`, and a `static readonly` field of a class; `symbol useStore` found nothing and a call in one was made in no declaration. Other variables are still not listed. The chunking revision moves from 159 to 160, so an index built before this change reads such files again.
- A Python constant, a name in upper case bound at the top of a module or in a class, `MAX_SIZE = 5` or `RED = 1` in an `Enum`, is declared as `const MAX_SIZE` and `const Color::RED`, where `symbol MAX_SIZE` found nothing. Other variables, a type variable of one letter and a name bound in a function are not. The chunking revision moves from 158 to 159, so an index built before this change reads such files again.
- A Ruby constant, `MAX_RETRIES = 5` in a file, a class or a module, is declared as `const Queue::MAX_RETRIES`, as a constant is in PHP, Java, Go and Rust, where `symbol MAX_RETRIES` found nothing. One that holds a lambda is still a function and one built by `Struct.new` a struct. The chunking revision moves from 157 to 158, so an index built before this change reads such files again.
- A Scala `val`, `var` or `lazy val` of a file, an object, a class or a trait is declared as `val Config::limit`, as a Kotlin property is, so `symbol` finds it, a call in it names it, and a project of a `.sbt` build, `lazy val core = project`, is in its outline. One inside a function is local and is not. The chunking revision moves from 156 to 157, so an index built before this change reads such files again.
- An element of a Java annotation, `String value() default "";` in `@interface Path`, is declared as `fn Path::value`, as a method of an interface is, where it was listed as `type Path::value`. The chunking revision moves from 155 to 156, so an index built before this change reads such files again.
- A Rust `const _: () = assert!(..);` is no longer listed as `const _`, which names nothing, and an item inside one, `const _: () = { fn check() {} };`, is `fn check` and not `fn _::check`. The chunking revision moves from 154 to 155, so an index built before this change reads such files again.
- A static data member of a C++ class, `static constexpr int kMax = 8;` or `static Pool pool;`, is declared as `var Buf::kMax`, as a variable of a namespace is, where only its definition outside the class was. Other fields are still not listed. The chunking revision moves from 153 to 154, so an index built before this change reads such files again.
- A C typedef whose name the grammar takes for a primitive type, `typedef unsigned long size_t;`, `typedef unsigned int uint32_t;` or `typedef int bool;`, is declared as any other typedef is, where a header that defines the fixed-width types listed none of them. The chunking revision moves from 152 to 153, so an index built before this change reads such files again.
- A function or a type written inside a variable or a constant is not named under it: in C++ `struct Ops { int run() { return go(); } } ops;` `callers go` says `fn Ops::run`, as `outline` does, where it said `fn ops::Ops::run`, and the method of a Java `static final Runnable JOB = new Runnable() { .. }` in `class K` is `fn K::run`. The chunking revision moves from 151 to 152, so an index built before this change reads such files again.
- A block headed by a macro inside a C++ function, `FOREACH(x, all) { d(); }`, is no longer declared as `fn run::FOREACH`, and `callers d` names `run`. The chunking revision moves from 150 to 151, so an index built before this change reads such files again.
- A C prototype whose return type ends in a macro and whose name starts the next line, `FPDF_EXPORT unsigned long FPDF_CALLCONV` then `FPDF_GetLastError();`, is declared: the macro was read as the name of a variable and the function as a call. The chunking revision moves from 149 to 150, so an index built before this change reads such files again.
- A C++ member defaulted outside its class with a return type, `auto Foo::operator<=>(const Foo& o) const = default;`, is declared, where it was left out. The chunking revision moves from 148 to 149, so an index built before this change reads such files again.
- A C or C++ function headed by a macro is named by what the macro is given: `TEST(Suite, First) {..}` is `fn Suite::First` where every test was `fn TEST`, `TEST_CASE("adds") {..}` is `fn adds`, and `SYSCALL_DEFINE3(read, ..) {..}` is `fn read` where it was not declared and its calls were made in no function. A macro given no name of its own, `NAPI_MODULE_INIT() {..}` or `DEFINE_ALLOCATOR(struct inode, cache) {..}`, names the function. The chunking revision moves from 147 to 148, so an index built before this change reads such files again.
- A Qt class with an export macro before its name, `class API_EXPORT Panel : public QObject { public slots: .. signals: .. };`, is declared as `class Panel` with its methods, where it was `fn QObject` with `fn QObject::onClick`: the section words `slots` and `signals` are read as blank when the file does not parse. The chunking revision moves from 146 to 147, so an index built before this change reads such files again.
- A C++ conversion operator with no body in its class, `operator int();`, is declared as `fn S::operator int`, as one defined there already was. The chunking revision moves from 145 to 146, so an index built before this change reads such files again.
- A C++ specialization of a member, `template <> void Box::put<int>(int v) {}`, is declared as `fn Box::put`, where it was `fn Box::put<int>` and `symbol Box::put` did not find it. The chunking revision moves from 144 to 145, so an index built before this change reads such files again.
- A C++ `concept Num = ..` is declared as `concept Num`, where it was listed as a function. The chunking revision moves from 143 to 144, so an index built before this change reads such files again.
- A `.h` header whose only sign of C++ is a line that opens with `enum class`, `virtual` or `constexpr` is read as C++: `enum class Mode { Read };` was declared as `fn Mode`, and a virtual destructor `~Shape` as `fn Shape::Shape`. The chunking revision moves from 142 to 143, so an index built before this change reads such files again.
- A script with no extension whose first line names `bun`, `deno run`, `tsx`, `ts-node`, `pypy3`, `jruby`, `mksh` or `uv run --script` is read as TypeScript, Python, Ruby or Bash, and one that names `zsh` as Bash, as a `.zsh` file already is, where it was cut as plain text and had no declaration. The chunking revision moves from 141 to 142, so an index built before this change reads such files again.
- `.sbt` is read as Scala, `.podspec` as Ruby, `.ksh` as Bash and `.c++`, `.h++` and `.inl` as C++, and so are `Brewfile`, `Dangerfile`, `Fastfile` and `Capfile` as Ruby and `PKGBUILD` as Bash: each was cut as plain text with no declaration, and `--lang` did not take it. The chunking revision moves from 140 to 141, so an index built before this change reads such files again.
- The properties, indexers, events, `const` and `static readonly` fields of a C# class, struct, record or interface are declared, `property A::Size`, `property A::this[int i]`, `event A::Opened`, `const A::Max`, and `callers go` names the property for `int Size => go();`, where it named the class. The chunking revision moves from 139 to 140, so an index built before this change reads such files again.
- A Ruby `alias size length` or `alias_method :size, :length` declares `fn A::size`, and `define_method("open")` with a string declares `fn A::open`, as one with a symbol already did. The chunking revision moves from 138 to 139, so an index built before this change reads such files again.
- A Ruby class built by a call and named by a constant, `Point = Struct.new(:x) do .. end`, `NotFound = Class.new(StandardError)`, `Data.define` or `Module.new`, is declared, and its methods are named under it, `fn Shop::Point::far`, where they were listed as methods of the class around it. The chunking revision moves from 137 to 138, so an index built before this change reads such files again.
- A Kotlin class with several members on one line, `class C { init { open() } companion object { fun make() = 1 } }`, is declared with its members, where the file failed to parse and the class was lost. The chunking revision moves from 136 to 137, so an index built before this change reads such files again.
- A Kotlin extension property is named with its receiver, `val String.initial`, as an extension function is, where it was listed as `val initial`. The chunking revision moves from 135 to 136, so an index built before this change reads such files again.
- A Scala `package object util { def pad .. }` is declared as `object util` and its members under it, `fn util::pad`, where the object was missing and the method was listed as a bare `pad`. The chunking revision moves from 134 to 135, so an index built before this change reads such files again.
- A Python 3.12 type alias, `type Vec[T] = list[T]`, is declared as `type Vec`. The chunking revision moves from 133 to 134, so an index built before this change reads such files again.
- A PHP property, `public string $name;`, is declared as `property A::name`, and `define('MAX', 1)` outside a function as `const MAX`. The chunking revision moves from 132 to 133, so an index built before this change reads such files again.
- A member of a TypeScript enum is declared whether it has a value or not: `enum Color { Red, Green = 2 }` lists `Color::Red`, where it listed only `Color::Green`. The chunking revision moves from 131 to 132, so an index built before this change reads such files again.
- A class or function assigned to `module.exports` is declared by its own name: `module.exports = class Store { load() {} }` is `class Store` with `fn Store::load`, where it was listed as `class exports` and again as `class exports::Store`, and `module.exports = function createApp() {}` is `fn createApp`. So is one assigned to `exports.default`. One with no name is still `exports`. The chunking revision moves from 130 to 131, so an index built before this change reads such files again.
- A JavaScript or TypeScript function given to `memo`, `forwardRef`, `useCallback`, `observer`, `debounce`, `throttle` or the like is declared under the name it is bound to, `fn Btn` for `const Btn = React.memo(function () {..})`: `callees Btn` said there was no declaration of that name and a call inside was made in no function. The result of any other call, `list.map((x) => ..)`, is still no function. The chunking revision moves from 129 to 130, so an index built before this change reads such files again.
- A variable at the top of a C or C++ file or in a namespace is declared, `var my_fops` for `static const struct file_operations my_fops = {..};`, as a Go package variable is, and a call in its initializer names it. A local variable is still not. The chunking revision moves from 128 to 129, so an index built before this change reads such files again.
- Each name of a C or C++ typedef is declared, `node_p` as well as `node_t` in `typedef struct node { .. } node_t, *node_p;`, where only the first was. The chunking revision moves from 127 to 128, so an index built before this change reads such files again.
- A Java `static final` field of a class, an enum or a record is declared as `const K::MAX`, as the constants of an interface already were, and each name of `int A = 1, B = 2;` is. The chunking revision moves from 126 to 127, so an index built before this change reads such files again.
- Each name of a Go `var a, b = 1, 2` or `const C, D = 1, 2` at the top of a file is declared, where only the first was, and `var _ Reader = (*File)(nil)` is no longer listed as `var _`. The chunking revision moves from 125 to 126, so an index built before this change reads such files again.
- An associated type of a Rust trait, `type Item: Clone;`, is declared as `type Load::Item`, as `type Item = X;` in an `impl` and a constant in the trait already were. The chunking revision moves from 124 to 125, so an index built before this change reads such files again.
- A property test in a Rust `proptest! { #[test] fn p(a in 0..3) { load(a); } }` is declared as `fn p`, and `callers load` names it, where the call was listed in no function. The chunking revision moves from 123 to 124, so an index built before this change reads such files again.
- A struct in a Rust `bitflags! { struct Mode: u32 { const READ = 1; } }` is declared with its flags, `struct Mode` and `const Mode::READ`, and so is `impl Mode: u32 { .. }`. The chunking revision moves from 122 to 123, so an index built before this change reads such files again.
- A static in a Rust `lazy_static! { static ref TABLE: Map = load(); }` is declared as `static TABLE`, as a plain `static` is, and a call in its value names it. The chunking revision moves from 121 to 122, so an index built before this change reads such files again.
- The items in the branches of a Rust `cfg_if! { if #[cfg(unix)] { fn open() {} } else { fn open() {} } }` are declared, each at its own lines, where `outline` and `symbol` found none of them. The chunking revision moves from 120 to 121, so an index built before this change reads such files again.
- The Rust items inside a macro that wraps items, `cfg_rt! { pub fn load() {} }`, `pin_project! { struct P { .. } }` or `thread_local! { static CUR: T = ..; }`, are declared at the top of a file and in a module, an `impl` or a trait, and a call in one names it: `ripsem symbol AsyncReadExt` finds nothing in tokio before this and the trait after. A macro inside a function, and one whose content does not read as items, is left as it is. The chunking revision moves from 119 to 120, so an index built before this change reads such files again.
- A file with one expression nested deeper than 512 levels, such as a string joined from 700 terms in JavaScript or a table in generated Go, keeps the declarations around it in `outline`, `symbol` and search: only that expression is cut by lines, where the whole file was and had no declaration at all. The chunking revision moves from 118 to 119, so an index built before this change reads such files again.
- `callees` and `find_callees` read the declaration that has the code when others of the name have none: `callees top` with `int top(int);` in a header and its definition in `f.c`, a C++ member function declared in its class and defined below it, TypeScript overload signatures, Python `@overload` stubs and a `@property` with its setter were refused as declared 2 or 3 times, and within one file no qualifier or path could settle it.
- `callees` shows a call written with a path of the standard library, `std::fs::read(p)` in Rust or `std::move(x)` in C++, as `external`, and so a call on a type that neither the index nor the file declares, `Box::new(x)` in Rust or `Math.max(a, b)` in Java, Kotlin, Scala and C#, when several declarations share the name: `Box::new` showed `265 declarations`. A type parameter and a name given by `use ... as` or `type X =` are still looked up by the function alone.
- `callees` leads `new Store(1)` in Java, C# and C++ to the constructor of the class when it has one, where the class and the constructor were `2 declarations` and `--depth` opened neither; a class with none is still where the call leads.
- The refusal of a name `callees` finds more than once names a qualifier or a file only when it settles which one is meant, with one of the places as the example, and says so when neither does; `find_callees` no longer answers with the command line `ripsem callees Run src/a.rs`.
- `callees Session` with a Rust `struct Session` and its one `impl Session` lists the calls of the impl block, where it was refused as declared 2 times with the advice to name the file, which holds both; a type with several impl blocks is still refused.
- `callees` tells two declarations on one line apart: with `fn a() { x(); } fn b() { y(); }` the calls of `a` no longer list `y`, and `--depth` opens a function on the line of one it has already opened.
- `callees` looks a call written with a bare name up in the scopes around it: a function nested in the one it is in, then its module, then the functions at the top of a file, so `load()` in Rust, Python, Go, JavaScript, PHP or Bash no longer leads to a method `Store::load` when there is a function `load`, nor does `s.load()` in Rust lead to the function, and in Java, C#, Kotlin, Scala, C++ and Ruby it is the method of the class it sits in when that has one.
- A call on the object itself in `callees`, `self.load()` in Rust and Ruby, `this->load()` in C++ and `$this->load()` in PHP, leads to the `load` of the type it sits in when that has one, where it showed `2 declarations` for two classes in one file; Python, JavaScript, Java and the like already did.
- A call in `callees` through a module, `config::load()` in Rust, `config.load()` in Python or `config.Load()` in Go, leads to the function of that file, or of that package in Go, when no declaration is named under the qualifier; it showed `3 declarations` when three files declare a `load`.
- A call in `callees` written with a longer path than the index names, `crate::index::Index::load(x)`, leads to `Index::load`, where the whole path was looked for, not found, and every `load` counted.
- `callees` leads `Shape::Sq(1)`, also written `Self::Sq(1)`, to the variant `Sq` of the Rust `enum Shape`, where it was `external`; a variant written without its enum, `Ok(1)`, is not looked for, as it is most often the one of the standard library.
- `callees` leads a macro call to its declaration, Rust `mk!(1)` to `macro mk` and C `TWICE(a)` to its `#define`, where both were `external`; in Rust `info!(...)` leads only to a macro and `info()` only to a function.
- In Python too a call in `callees` leads to the code of a function: the stubs written with `@overload`, an `@abstractmethod` of a class the other one extends, and a `.pyi` file give way to it, where two `@overload` stubs and their implementation showed `3 declarations`.
- A call in `callees` leads to the declaration that has the code: a C or C++ prototype gives way to its definition, a TypeScript overload signature to the implementation, and a method of a trait, an interface or an abstract class to those of the types that name it (`impl Tr for P`, `class P implements Tr`). `top(1)` with `int top(int);` in a header showed `2 declarations` and `--depth` did not open it; `t.go()` with one trait and two impls showed 3 and now shows 2. A Go interface names no implementer and is still counted.
- `callees` leads a call only to a declaration written in a language that can call it by name, where a Rust `parse("x")` led to `src/p.py  fn parse` and a Python `build()` to a Rust one: C and C++ are one language here, and so are JavaScript and TypeScript, and Java, Kotlin and Scala, and Go's `C.crc()` leads to C.
- `callers --depth` and the `depth` of `find_callers` look for the calls of a function above the first level only in files whose language can call it by name, so a call in a Rust `fn build` no longer leads up to the calls of a Python `build`: C and C++ are one language here, and so are JavaScript and TypeScript, and Java, Kotlin and Scala. The name asked about is still looked for in every file.
- `callers --depth` parses a file once and looks for all the names of a level in one pass over its text, where every level parsed the files again and searched each for one name after the other: in a repository of 2,672 files `--depth 2` of a common Go method takes 3.4 s where it took 6.2 s and `--depth 4` 4.2 s where it took 15.4 s, with the same calls.
- `callers type`, `callers match` and `callers go` find the Rust calls `r#type()`, `r#match()` and `r#go()`, and `callers 'r#type'` is taken as a name, where such calls were left out and the name was refused as not a function name; `callees` leads `r#go()` to `fn go`.
- `callers` and `callees` take a name written with its empty parentheses, `ripsem callers 'verify_password()'`, where they refused it as not a function name; the parentheses of a C++ `operator()` are still its name.
- `callees --depth` parses a file once however many of its declarations the tree opens, where each one it opened read and parsed the whole file again: the tree of 8 levels under one function of a Rust parser takes 0.4 s where it took 5.4 s, with the same calls.
- A call on the `super` of a named base, `super<Base>.go()` in Kotlin and `super[Base].go()` in Scala, is a call of `Base`, so `callers Base::go` finds it; the qualifier was `super<Base>` in Kotlin and `super` in Scala.
- `this.load()` in a Kotlin extension, `fun Store.reload() { this.load() }`, is a call of the type extended, `Store`; in an extension written inside a class it was taken for a call of that class.
- A C# call after a null-forgiving mark, `store!.Load()`, keeps its receiver `store`, as the same call in TypeScript does.
- A JavaScript call through a comma, `(0, util.load)(1)`, as a bundler and a transpiler write a call of an import, and a TypeScript one through a cast, `(load as any)(1)`, are calls of `load`; both were left out.
- A call on a cast is a call of the type the cast names, as one on `new Store()` is: `((Store) o).load()` in Java, C# and C++, `(o as Store).load()` in Kotlin, TypeScript, C# and Rust, `o.(*Store).Load()` in Go and `static_cast<Store *>(p)->load()` in C++ are found by `callers Store::load`.
- `typeid(x)` and `noexcept(..)` in C++, `static_assert(..)`, `__typeof__(x)` and `__has_attribute(x)` in C and C++, `nameof(x)` in C# and `isset($x)` and `empty($x)` in PHP are operators and no calls, as `sizeof` is; `callees` listed them as external functions.
- `this.constructor.check()` and `new this.constructor(1)` in a JavaScript or TypeScript class are calls of the class, as `this.check()` and `new this(1)` are.
- A Go conversion to a predeclared type, `int32(x)` or `string(b)`, is no call, as `[]byte(x)` was none; `callees` listed each as an external call.
- `Self(1)` and `Self { x: 1 }` in a Rust `impl Store` are calls of `Store`, as `Store { x: 1 }` is: `callers Store` left out what the `impl` itself builds, and `callers Self` listed it for every type.
- A bare word in an attribute is no call: `callers any` listed every `#[cfg(any(unix, windows))]` of a Rust project beside `iter.any(..)`, and `callers format` a C `__attribute__((format(printf, 1, 2)))`. In the 13,387 Rust files of a crate registry about 62,500 sites were such words. What an attribute holds as code is still a call: a name with a path, a receiver, a `!` or a capital, one after `=`, and one given nothing, `#[case(Day::from(1))]`, `#[arg(value_parser = port(1))]` and `#[case(sample_data())]`. A lower-case name that a word of its own is given, `#[case(build(1))]`, is read as a predicate and is no call.
- A construct the grammar cannot read no longer hides the calls of the rest of the file from `callers` and `callees`: when it leaves an error at the top level, the declarations it touches are read one by one, as `outline` reads them. A Go template file of circl gives 88 calls where it gave 12.
- A Bash command or script started through more than one other, `sudo timeout 5 go`, `nohup env A=1 go` or `sudo bash run.sh`, is found, where only the first command after `sudo` was.
- `callers` and `callees` find a Bash command run through `timeout 5 go`, `doas go`, `setsid go`, `stdbuf -oL go`, `coproc go`, `coproc { go; }` and `find . -exec go {} \;`, as they do one after `sudo` or `env`. The word after a separate option, `timeout -s KILL 5 go`, is still not read as a command.
- A C# `new(1)` with no type in a variable, a field or a property that is declared with one, `Foo x = new(1);`, is a call of `Foo`, as `new Foo(1)` is.
- The base class a class header builds, `class A : Base(1)` in Kotlin, `class A extends Base(1)` in Scala and `class B(int x) : Base(x)` in C#, is a call of `Base`, so `callers Base` finds it as it does `new Base(1)`. `super(..)` in Java and Kotlin and `base(..)` in C#, which do not name the class, are still left out.
- A C++ constructor that builds a base class in its initializers, `D() : Bar(1), size_(2)` in `struct D : Bar`, is a call of `Bar`, and `size_` is still none. When the class is declared in another file only a name that no member can have, `ns::Bar(1)` or `Bar<T>(1)`, is read as a base.
- A C++ variable or member built with arguments, `Foo a(1);`, `Foo b{1};` or `std::lock_guard<std::mutex> lock(mu);` in a function, is a call of its type, as `Foo(1)` and `new Foo(1)` are, so `callers Foo` finds where a `Foo` is built; Qt's `emit changed(1);` is a call of the signal.
- A call on the `this` of an outer class, `Outer.this.load()` in Java and Scala and `this@Outer.load()` in Kotlin, is a call of that class.
- A Python call on `type(self)` or `self.__class__` is a call of the class it sits in, as one on `self` and `cls` is.
- `cls(1)` and `self.__class__(1)` in a Python class, and `new(1)`, `self.new(1)` and `self.class.new(1)` in a Ruby class, are calls of the class they sit in, as `new self(1)` is in PHP: `callers Order` left out the factory methods of `Order` itself.
- A Ruby call on `self` or `self.class`, `self.save` or `self.class.find(1)`, is a call of the class or module it sits in, so `callers Order::save` finds `self.save` inside `Order`, where it said nothing calls it.
- A C++ call on `this`, `this->f()` or `(*this).f()`, is a call of the class it sits in, both in the body of the class and in a method defined outside it, so `callers Widget::f` finds `this->f()` in `void Widget::draw() {..}`; a constructor defined outside its class that delegates, `Stack::Stack() : Stack(16)`, is a call of the constructor as one inside the class is.
- `this.load()` in a method of a Java or Kotlin `enum` or a Scala 3 `enum`, and in the body of one of its constants, is a call of the enum, as in a class, and `this(1)` in a constructor of a Java or Kotlin enum is one of its constructor.
- A PHP call on `$this` is a call of the class, trait or enum it sits in, as one on `self` and `static` is: `callers A::g` finds `$this->g()` inside `A`, where it said that nothing calls `A::g`, and `callees` leads it to the `g` of `A` where it said `2 declarations`.
- `this.go()` in a class with no name, Java's `new Runnable() { .. }`, Kotlin's `object : B { .. }`, Scala's `new B(1) { .. }`, `return class { .. }` in JavaScript and `self::go()` in PHP's `new class { .. }`, and in a method of an object literal, is no longer a call of the class around it: `callers A::go` listed calls of a method `A` does not have.
- `symbol` and `similar` and their MCP tools take a declaration as every answer prints it, `fn Session::refresh`, and look for that kind only, where a pasted label was not found.
- A search or a lookup whose index cannot be updated, because the model cannot be loaded for a changed file for example, tries once and warns once that changes since the index was built may be missing, where it tried and warned a second time for the changed file.
- A search, `symbol`, `outline`, `similar`, `callers` or `callees` in a checkout whose `.ripsem` cannot be written to answers from the files as they are now and warns once that the index could not be saved, where it warned twice and answered from the old index, so a function just added was not found.
- `status`, `status --json` and the errors of the MCP tools give the cause of a failure, `reading index .ripsem/index.bin: Permission denied (os error 13)`, where they named only the file.
- `symbol` and `similar` and their MCP tools take `refresh()` for `refresh` and refuse a name with an empty part, `::refresh` or `Session::`, with the reason, where they answered that no such declaration exists.
- `symbol type` finds a Rust `fn r#type`, as do `callees`, `similar` and the MCP tools, and a raw identifier may be any part of a qualified name: `r#type` and `type` are one name, and only the first was found.
- `callers`, `callees` and `similar`, and their MCP tools, name a declaration that differs from the name asked for only in case, as `symbol` does, where they said to check the spelling or that the name is not a file in the index.
- `callers A::g` that finds no call written with `A` says how often `g` is called with another qualifier or none and that `callers g` lists those calls, in the MCP `find_callers` tool too, where it said only how often `g` is declared.
- `symbol session` and the MCP `symbol` tool name a declaration that differs only in case, `no declaration named session in the index, but Session is declared`, where the note did not mention it.
- `similar NAME` and `find_similar` list the first 20 places of a name that is declared more than once and count the rest, where a common name such as `new` printed every one of them.
- The MCP `symbol` tool lists the first 50 declarations of a name and says how many are left out, in its text and as `left_out` in the structured content, where a name with thousands of them was answered with every one, tens of kilobytes on one line.
- A mistyped directory beside a right one, `search --in src --in nope`, `callers load src nope` or an MCP `path` of `["src", "nope"]`, is an error that names it, `nothing is indexed under 'nope'`, where the answer came from the other directory alone and did not say so. A path that exists but holds nothing indexed, such as the empty `__init__.py` a shell glob lists, is still let through beside others.
- `ripsem model set potion-code-16M-v2` picks a static code model (MIT licence, 32 MB): a text is embedded as the mean of one learned vector per token, so a chunk costs a tokenisation and a few hundred additions and the ONNX runtime is not used. The files are fetched at a pinned revision and checked against a pinned size and SHA-256 before they are read, and a file that does not match is removed. The default model is unchanged.
- A C or C++ `#define` with a blank after its name and no body, `#define E ` then `#define F()`, no longer lists the calls of the next line as made in the macro `E`.
- A PHP file with more than one file-scoped namespace, `namespace A;` then functions and classes, then `namespace B;`, declares what comes before the second one under `A`, where a class or function after the first declaration in a chunk was named without it (`class C`, not `class A::C`); an index built before is cut again.
- A `$( )` or backtick substitution in an unquoted Bash heredoc that follows an escaped backslash, `\\$(helper)`, is found as a call of `helper`, where the second backslash was taken to escape the `$`; an odd number of backslashes still escapes it.
- A number in the body of a C or C++ `#define` is no name: `#define H 0x10 (1)` no longer lists a call of `x10` nor `1UL (2)` of `UL`, a `'` between digits, `1'000`, no longer starts a character constant that hides the calls after it, and a name with a non-ASCII letter, `éfoo(1)`, is one name and not a call of `foo`.
- A C or C++ `#define` body no longer lists a call of a keyword or a built-in that takes parentheses: `_Generic`, `static_assert`, `_Static_assert`, `alignas`, `__VA_OPT__`, `__has_include` and the like, `decltype`, `noexcept` and `typeid`, which `callers` and `callees` took for functions called by the macro.
- A Markdown file's `outline` and chunks no longer read a `#` line inside an HTML block (`<div>` to the next blank line, `<pre>`, `<script>`, `<style>` or `<textarea>` to its closing tag) as a heading, and a single `=` under a paragraph is a setext heading underline, as CommonMark reads them; checked against markdown-it on a corpus of 5 files. The chunking revision moves from 117 to 118, so an index built before this change reads such files again.
- An `exclude` pattern in `config.toml` that does not parse (`[a`) or names no path (`""`, `"./"`) is refused when the file is read, so `ripsem status`, `watch` and the MCP server report it at once, where only a command that walked the tree did and `status` showed an index as healthy.
- `callees` and `callers` take a PHP name with its namespace as `outline` prints it, `ripsem callees 'App\Models::Service::run'`, where they refused it as not a function name because of the backslash.
- A comment in the first three lines of a file that only mentions a cookie word, such as `// Video coding: reads the frames.` or `// encoding: the bytes are UTF-8.` in a Rust or Go file, is documentation of the declaration below it again: the encoding cookie and Ruby magic comments are read only in `#` comments, and `@ts-check` and `eslint-disable` only in `//` and `/* */` ones. The chunking revision moves from 115 to 116, so an index built before this change reads such files again.
- A pragma line in the first three lines of a file is no documentation of the declaration below it: a Python encoding cookie (`# -*- coding: utf-8 -*-`, `# coding=latin-1`), a Ruby magic comment (`# frozen_string_literal: true`, `# encoding: utf-8`), `// @ts-check`, `// @ts-nocheck`, an `eslint-disable` comment and a Vim or Emacs modeline each had a record of their own text pointing at the first function. The chunking revision moves from 113 to 114, so an index built before this change reads such files again.
- The words a hit is marked by and its shown line is chosen by are the first 64 of the query, as the ranking reads, where a query of a hundred thousand words was looked for on every line of every hit (0.6 s for 50 lines in a test build).
- A query of hundreds of thousands of words, piped on stdin or sent to the MCP server, is read in one pass where `search` took tens of seconds on it: each of its first 64 words rescanned the whole text to see whether it was written as code. A query of 800 KB took 9 to 50 seconds in a test build; the answers are the same.
- `find_callees` with `declared` or `external` says "No external calls found inside fn x" (or "declared") when the filter leaves no call, as `ripsem callees` does, where it said "No calls found" of a declaration that does call something.
- The `#!` interpreter line at the top of a script is no longer taken for the documentation of its first function: a file such as `#!/bin/bash` then `foo() { ... }` had a second record with the text `bin/bash` that `similar` and `search` listed for `foo` at the function's line. A comment of its own above the function is still its documentation. The chunking revision moves from 112 to 113, so an index built before this change reads such files again.
- A TypeScript interface that lists generic call signatures one after the other with no `;`, `<I extends Input = {}>(a: H<I>): [H<I>]` and on a later line `<I, J>(a: A, b: B): [A, B]`, is read again with a `;` before the second one, where the grammar was lost at it and the declarations and calls in the rest of the file were left out of `outline`, `symbol`, `callers` and `callees` (hono's `helper/factory`, where `new Hono<E>(...)` and `handlers.filter(...)` were not found). On 522 TypeScript files of hono, zod and rxjs three files that failed to parse now parse, and the calls found in them match the TypeScript compiler's, which they did not before. The chunking revision moves from 114 to 115, so an index built before this change reads such files again.
- `symbol NAME -l` and `symbol NAME --vimgrep` say "no declaration named NAME" on stderr when nothing is found, as the plain form does and the README says, where they printed nothing at all; `-l -0` stays silent. The help of `symbol --json` names the three options it cannot be combined with: `-q`, `--vimgrep` and `-l`.
- The MCP server reads a request line of exactly 4 MiB, where it refused it as larger than 4 MiB because the line break was counted; a line one byte longer is still refused.
- The text of `find_callers` and `find_callees` writes out a control character in the line of code it quotes, in a path and in a name, as `search` does (`\u{1b}`), where an escape sequence in the repository reached the client as it was; the structured content is unchanged.
- The help of `--lang` and the `lang` argument of the MCP tools say a file is matched by its name, so a script with no extension and a `#!` line is read as its language by `outline`, `symbol`, `callers` and `callees` but is not taken by `--lang bash`.
- A C or C++ prototype that ends in an attribute macro on the next line, `CURL_EXTERN int curl_mprintf(const char *format, ...)` then `  CURL_PRINTF(1, 2);` or `  WARN_UNUSED_RESULT;`, is declared: the file failed to parse and every such prototype in it was left out of `outline` and `symbol`. The macro line is read as blank on the retry. On curl and libuv (607 C files) 16 declarations are gained in two headers and none lost. The chunking revision moves from 110 to 111, so an index built before this change reads such files again.
- A C or C++ `#define` that calls its own parameter, `#define CALL(f) f(1)`, no longer lists a call of `f` for the macro: the parameter names are no functions.
- A closing parenthesis in a quoted string inside a `$( )` of an unquoted Bash heredoc, `$(first ")" ; second)`, no longer ends the substitution, so the calls after it are found; a substitution nested inside a double-quoted string of that `$( )` is still read as plain text.
- `callers` and `callees` find the calls in the body of a C or C++ `#define`: `#define TWICE(x) helper(x) + helper(x)` is now two calls of `helper` made in the macro `TWICE`, also in a body that runs over several lines with a backslash. A name in a string, a character constant or a comment, a keyword such as `sizeof`, and what follows `__attribute__`, `__declspec` or `asm` are no calls, nor is the text of a `#pragma`.
- A Bash assignment with a variable after a colon, `OPTS=$OPTS:$Port,crlf,fork`, no longer lists `Port,crlf,fork` as a command it runs: the grammar reads the second expansion as a command name, and `callees` showed a call of a name that is a piece of a word.
- A C or C++ statement written as an upper-case macro call under an unbraced `if (x)`, `while (x)` or `else`, such as `LOG_WARN(x);`, is no longer read as a trailing attribute macro and blanked in a file that needs a retry to parse, so `callers` finds it again. The chunking revision moves from 111 to 112, so an index built before this change reads such files again.

- A C or C++ function that opens the same brace in each branch of an `#if`, `for (;!ready;) {` then `#else` then `for (;;) {`, with one `}` for both, is declared again: the file failed to parse and the function, such as `uv__async_io` in libuv, was left out of `outline`, `symbol` and `callers`. The `#else` branch is read as blank on the retry for such a conditional, which has only one `#else` and no other directive inside it. The chunking revision moves from 109 to 110, so an index built before this change reads such files again.

- `outline` lists a container before a member that starts on the same line, `mod m { fn deep() {} }` as `mod m` then `fn m::deep`, and `impl S { fn a() {}` over several lines as `impl S` then `fn S::a`; the shorter range came first.

- `callers` and `callees` find the calls written inside a `$( ... )*` repetition of a `macro_rules!` body, such as `fields!(@get $f)` in goby's voices.rs; the grammar keeps them in a repetition node the call reader skipped.

- A Rust `impl Tr for u8` or `impl Tr for fn(u8) -> u8`, a type with no name in it, is declared as an impl of that type and its methods as `u8::name`, where the impl was left out and its methods were listed bare. The chunking revision moves from 107 to 108, so an index built before this change reads such files again.

- A Rust `impl Trait for &'a Type` is declared as an impl of `Type`, and its methods as `Type::name`, where the lifetime was taken for the type (`impl a`, `fn a::next`); `impl Trait for &'static str` is an impl of `str`. The chunking revision moves from 106 to 107, so an index built before this change reads such files again.

- Indexing source files takes 14% fewer instructions (4.41 G to 3.79 G for 190 files, mostly Rust, the same index byte for byte): the passes that look for declarations skip a subtree in which nothing declares anything, which they walked again for every record. Cold index of a 2,877-file tree: 2.31 s to 1.80 s, best of 7.
- A project directory whose `.ripsem` the process may not enter is an error that says "Permission denied", for `status`, `watch` and the rest, where it was read as a project with no configuration and an index that is missing.
- `ripsem completions` no longer offers `-e`, `--min-score`, `-A`, `-B` and `-C` for `callers` and `callees`, whose help leaves them out.
- `callers default` and `callees` find `Settings::default()` and `union(x)` written inside a macro, `assert_eq!(Settings::default().window, None)`, where the two names are keyword tokens and the calls were left out.

- `callers` and `callees` find a Rust call written with type arguments inside a macro, `assert_eq!(parse::<u8>(s), 1)` or `db.read::<Vec<u8>>(k)`, and a macro invoked inside another macro, `assert!(matches!(x, Some(_)))`; both were left out because the grammar keeps a macro's arguments as tokens.

- The help of `--context`, `-A`, `-B` and `-C` says they are ignored by `--json`, `--jsonl`, `--vimgrep`, `-l` and `-c`, and the help of `-q` says it still prints nothing with `--json`, `-l` or `-c`; the options behave as before.
- A `!` at the start of an `exclude` pattern in `config.toml` is refused when the file is read, so `ripsem status` and every other command report it at once, where only a command that walked the tree did.
- `callers --help` and `callees --help` say that `--sort path` takes a `--depth` tree out of its order, which it does by sorting the page shown.
- `callees` and the `find_callees` tool say when the call tree was cut at its 10000 calls, at the end of the last page (on stderr for the command); the cut used to leave no sign.
- `callers --depth` and the `find_callers` tool say when the tree was cut at its 10000 calls, at the end of the last page (on stderr for the command), where the list used to end with no sign that calls were left out.
- `ripsem callers --help` and `callees --help` no longer list `-e`, `--min-score`, `-A`, `-B` and `-C`, which they refuse or have no snippet lines to apply to; the options still parse and are refused by name as before.
- A Windows-1252 file with only a few accented letters among much ASCII, such as `caf\xE9` once in a few hundred bytes, keeps its accents, where fewer than one stray byte in a hundred made the whole file read as UTF-8 and each accent became a replacement character. A file that holds valid UTF-8 beyond ASCII still reads as UTF-8 with its stray bytes replaced. The chunking revision moves from 108 to 109, so an index built before this change reads such files again.
- `ripsem watch` and the `mcp` watcher reindex after a burst that reports only the removal of files in a directory that is itself gone, as when a whole directory is deleted and its own event is lost or comes later, where the removed files stayed in the index until the next unrelated change.
- A POSIX character class in an ignore pattern, such as `[[:alpha:]]`, `[[:digit:]]*.log` or `[![:upper:]]*`, matches in `.gitignore`, `.ignore`, `.ripsemignore` and the `exclude` setting as it does in git, where the walk ignored the class and indexed files git ignores. The classes alpha, digit, alnum, upper, lower, space, blank and xdigit are read; punct, print, graph and cntrl are not. A negation written with a class cannot bring back a file another line of the same file ignores.
- `--since` takes git's commit-message revision, such as `:/fix login`, which was refused as an unknown revision.
- `callers` and `callees` read `$(( n * 2 ))` in an unquoted Bash heredoc as arithmetic, so `n` is no call, as in the rest of a script, while a `$( )` inside it still is.
- `callers` and `callees` find the calls in the `$( )` and backtick substitutions of an unquoted Bash heredoc, also when the line starts with a blank (`  $(date)`, or a tab after `<<-`), which the grammar left out; a quoted heredoc, `<<'EOT'`, holds no call, and a `\$(` is no substitution (it was listed as a call before).
- A C or C++ file with a macro called alone on a line with no semicolon, `DEFINE_GETTER(a)` (an upper-case name, then parentheses, and no `{` on the next line), no longer loses the declaration right after it: `typedef struct node { ... } node_t;` below it was dropped from `outline` and `symbol`. The macro line is read as blank on the retry for a file the grammar reads as an error. A macro that defines a function with a body, `SYSCALL_DEFINE3(read, ...) {`, is still not declared. The chunking revision moves from 105 to 106, so an index built before this change reads such files again.
- A declaration that closes a file after a file-scoped namespace, `namespace A;` in PHP or C#, is named under the namespace again: a class or interface following a function, such as `interface I { function m(); }` after `function r() {}`, was listed as `I` and `I::m` where `A::I` and `A::I::m` are right, because the last group of the file was named without the namespace. The chunking revision moves from 104 to 105, so an index built before this change reads such files again.
- `callees` and the `find_callees` tool say a name is not declared "in the files the filters keep" when `--lang`, `-g`, `--since`, `--in` or a path were given, as `symbol` does, rather than "in the index", which was untrue of a name a filter left out.
- `--since` in a repository with no commits says "this repository has no commits yet" instead of naming the revision as unknown.
- `install` on a VS Code or OpenCode MCP file with comments and more than 128 levels of nested arrays or objects now says "the file is not valid JSON", where reading it overflowed the stack and aborted the process.
- `install` on a VS Code or OpenCode MCP file that holds only a comment, such as `// servers go here`, now says "the file is not valid JSON" and changes nothing, where a file with only a comment made it panic and a file starting with something other than `{`, such as `x}`, was read as an object.
- A Bash file with a double-quoted string that holds a `$( )` with strings of its own, `x="$(g "$1" "an alias's name")"`, is read in pairs of quotes by the same rule, so a case pattern with a single-quoted blank after it is still found (`nvm_version` in nvm.sh is declared to its end and its calls are no longer lost to a command named `}`). The chunking revision moves from 103 to 104, so an index built before this change reads such files again.
- A Bash file is read for a case pattern with a single-quoted blank, ``--only=*' '*)``, after a double-quoted string or a comment that holds an apostrophe, `echo "an alias's name"`: the quotes were paired from the first apostrophe, so the pattern was missed and the function that holds it was still lost (`nvm_version` in nvm.sh). The chunking revision moves from 102 to 103, so an index built before this change reads such files again.
- A Bash function with a negated group in it, such as `if ! { [ "$a" -eq 1 ] && [ "$b" -ge 11 ]; }; then` in rustup-init.sh, is declared to its closing brace and its calls are in it, and no command named `{` or `}` is listed: the grammar read the `{` as a command and ended the function there, so the lines after the group were outside it in `outline` and `callers`. The chunking revision moves from 101 to 102, so an index built before this change reads such files again.
- `callers grep` and `callees` find a Bash command written with a backslash to skip an alias, `\grep -n x f`, `\pwd` or `\command build`: the call is read as `grep`, `pwd` and `command` (and `build` after it), at the column of the name; before, its name was `\grep` and no query found it.
- A script with no extension and a `#!` line, such as `bin/kubectx` starting `#!/usr/bin/env bash`, is read as the language of its interpreter (Bash for `sh`, `bash`, `dash`, `ash` and `ksh`, and Ruby, PHP, Python and JavaScript for `ruby`, `php`, `python` and `node`) by `outline`, `symbol`, `callers`, `callees` and the chunking; before, it was cut as plain text with no declarations or calls. A file with an extension is read by its extension alone. The chunking revision moves from 100 to 101, so an index built before this change reads such files again.
- A Bash function that holds a case pattern of a glob followed by a single-quoted blank, such as ``--only=*' '*)``, is declared again, with its calls: the grammar reads such a pattern as an error and the whole function was lost (11 functions of nvm.sh were missing from `outline`). The chunking revision moves from 99 to 100, so an index built before this change reads such files again.
- A C++ function or prototype that ends its parameters with a macro that takes arguments, such as `int e() LOCKS_EXCLUDED(mu_) { ... }`, `void i() GUARDED_BY(mu_);` or `void Foo::j() NO_THREAD_SAFETY { ... }`, is declared under its own name again, where the macro was taken for the name or the declaration was lost; a macro written alone before a block, such as `MY_TRY {`, is skipped too. The chunking revision moves from 97 to 98, so an index built before this change reads such files again.
- Declare a C# `delegate`, such as `public delegate void Handler(int x);`, as a type, so `outline` lists it and `symbol Handler` finds it; it was left out. The chunking revision moves from 96 to 97, so an index built before this change reads C# files again.
- A Kotlin class that has a nested class whose primary constructor starts on the line after its name, as `public class Options` then `  private constructor(`, which is how Moshi and other Square libraries write them, is declared again with its members, where the grammar made the whole outer class an error and `outline` and `symbol` found none of it. The chunking revision moves from 95 to 96, so an index built before this change reads such files again.
- A C++ header written with library macros, such as `class SPDLOG_API backtracer {`, a constructor ending in `SPDLOG_NOEXCEPT;`, `struct _LIBCPP_TEMPLATE_VIS add_const {` or `_LIBCPP_HIDE_FROM_ABI` before a function, is declared again with its classes and functions, where the grammar made the macro words part of the declarations and the file lost or misnamed them; upper-case macro lines such as `_LIBCPP_BEGIN_NAMESPACE_STD` are skipped with a leading underscore too. The chunking revision moves from 94 to 95, so an index built before this change reads such files again.
- A file the grammar reads as an error and that is cut into parts no longer starts a part at a line inside a raw string, a template or a block comment that holds a blank line and then a line in the first column, such as code quoted in a Kotlin `"""` string; its functions were declared as if the file had them.

- A TypeScript file with hundreds of thousands of unfinished `import(` calls is read in time linear in its size, where each one searched the rest of the file for its `)` (50 seconds for 400,000 in a debug build); the text it reads is unchanged.

- A Kotlin file that needs both its one-line classes closed and its `open(file)` calls renamed to parse, such as `class B { fun m() {` followed by `open(x)` lines, has both read, where only one of the two was tried and the file stayed without the class.

- A C or C++ file with a macro written alone on a line and a no-break space or another multi-byte space beside it no longer has the names of its declarations read from the wrong place (`mod  detail`, `fn  detail:: first_f` for `namespace details` and `first_fn`).

- A Markdown heading made of tens of thousands of `[`, `![` or unfinished links is read in time linear in its length, where it grew with the square of it and a 100,000-link heading ran for minutes; its name is unchanged.
- A C or C++ header whose namespace is opened and closed by macros written on a line of their own with no semicolon, such as `SPDLOG_NAMESPACE_BEGIN` before `namespace details {` and `SPDLOG_NAMESPACE_END` after it, is declared again with its structs and methods under `details`, where the grammar read the macro and `namespace` as one declaration named `namespace`. The chunking revision moves from 93 to 94, so an index built before this change reads such files again.
- A C# class whose method has a signature for each branch of an `#if`, such as `public int F(ReadOnlySpan<object?> a)` under `#if FEATURE_SPAN` and `public int F(object?[] a)` under `#else` before one body, is declared again with its methods, where the grammar made the whole class an error; the first branch of each `#if` is read. The chunking revision moves from 92 to 93, so an index built before this change reads such files again.
- A Kotlin function that has a `get("/path") { ... }` or `set("k", v)` call right after a `val` or `var` line, as a Ktor `routing { }` block has, is declared again with its calls, where the grammar read the call as the property's getter and made the whole function an error. The chunking revision moves from 91 to 92, so an index built before this change reads such files again.
- A Kotlin class that has two nested classes or interfaces written on a line each, such as `interface Listener { fun onChange(item: Item) }` followed by `class Builder { fun build() = Repo(1) }`, is declared again with its members and calls, where the grammar made the whole class an error and `outline`, `symbol` and `callers` found none of it past that point. The chunking revision moves from 90 to 91, so an index built before this change reads such files again.
- A file the grammar reads as an error is cut into the parts it is read in again also after a declaration written on one line, so a Kotlin file of lines such as `class A { fun f() = g(1) }` and `class B { fun h() = i(2) }`, which gave `outline` and `callers` one function and no class, now lists both classes and their methods. The chunking revision moves from 89 to 90, so an index built before this change reads such files again.
- A C# call written through the `global::` alias, such as `global::System.Console.WriteLine(x)` or `new global::Ns.Box().Open()`, keeps its namespace as `System::Console::WriteLine` and `Ns::Box::Open`, so `callers Console::WriteLine` finds it; the alias used to drop the whole qualifier of a call and was kept as a part of the name of a `new`.
- Reading the calls of a Kotlin file with thousands of nested parentheses takes time in proportion to their depth, where it grew with its square (38 seconds for 20,000 levels in a debug build, a fraction of a second now).

- `callers` no longer overflows the stack, and so no longer crashes the indexer, on a receiver that ends in thousands of Rust `?`, TypeScript `!` or Kotlin `!!` marks; it is read as the receiver it follows, as before.
- New `ripsem callers --depth N` lists who calls the callers: the calls of each function the calls of the name sit
  in, up to N levels (1 to 8), each name asked once so a cycle ends where it returns, with `depth` and `from` in
  the JSON. Each level reads the files once. The MCP tool `find_callers` takes the same `depth` (1 to 8) and returns the same `depth` and `from` with each call.

- The server instructions, and the note `ripsem install` writes for a new project, now name `find_callers` and
  `find_callees` for the questions of who calls a function and what it calls; a note already written is left as it is.

- `callers Index::load` now also finds `self.load()` inside a Python class, `s.load()` inside a Go method whose receiver is `s`, and `this.load()` inside a class in
  JavaScript, TypeScript, Java, C#, Kotlin and Scala, as it finds `Self::load()` in Rust, since the receiver
  is the type the call sits in; before, they were listed only under the bare name `load`, and the qualifier
  of the call was `self` or `this`.

- `callees` writes each call as the source wrote it (`s.load`, `Self::validate`, `std::fs::read`), and with `--depth`
  also checks the files of the declarations it opens below the first level for changes, as it does the first.
  `--declared` keeps only the calls that lead to a declaration in the index and `--external` only the rest, which
  with `--depth` give a tree of the repository's own code or its library calls; the MCP tool takes `declared` and
  `external` too. The JSON of a call has `from`, the place of the call that opened its level, to rebuild the tree.

- New `ripsem callees <NAME> [PATH...]`, the reverse of `callers`: it lists the calls inside one function or
  method, each with its line and where it leads, the one declaration of its name in the index with its place,
  how many declarations answer it, or `external` when the index has none. The name is read as `symbol` reads it,
  `Index::load` included, and a name declared more than once is refused with the places listed. It takes the
  output options, filters, paging and exit codes of `callers`, and prints an array with `--json`.
  `--depth N` lists the calls inside the declarations those calls lead to as well, down to N levels, each
  declaration once. The MCP server offers it as the `find_callees` tool, with a `depth` argument.

- A TypeScript file that the grammar reads as an error because of `import("x").T` types in a nested object type, such as `{ a: { b: { c: (import("s").L & import("t").C)[] }; d: string } }` as the return type of a declaration file's function, is read again with those types written as plain names, so its declarations are listed in `outline`, `symbol` and `callers` instead of none; on 20,000 `.ts` and `.d.ts` files of installed packages 227 fewer files were read as errors and no file lost a declaration (`grammy`'s `core/api.d.ts` went from 24 declarations to 401). The chunking revision moves from 88 to 89, so an index built before this change reads such files again.

- A TypeScript tagged template with type arguments, `` sql<Row>`select 1` `` or `` a.b<T>`x` ``, is a call of the tag; the grammar reads it as a comparison chain and no call site was listed. A plain comparison `p < q > r` is still no call.

- A Rust call through a dereference, `(*fp)(2)` or `(*self.cb)(3)`, is a call of the name it holds (`fp`, `self::cb`), as the same call in C and Go is; before, only the parenthesised `(self.f)()` was read and the dereferenced form gave no call site.

- The member prototypes of a C++ class declared with an export macro and a base class, such as
  `struct TORCH_API N : public c10::T { int64_t size() const; };`, are listed again in `outline`, `symbol` and
  `callers`; the grammar reads such a class as a function and they were dropped as block-scope prototypes. The
  chunking revision moves from 87 to 88, so an index built before this change reads such files again.

- A TOML file is no longer cut at a `---` line, which in TOML is a line of a multi-line string and no document
  marker, and a `---` indented in a YAML block scalar was already text. The chunking revision moves from 82
  to 83, so an index built before this change cuts such TOML files again.
- A Scala 3 given with no name is declared under the name the compiler gives it, `given Show[Int] with` as
  `given_Show_Int` and `given [T](using Ord[T]): Show[List[T]]` as `given_Show_List`, and what it holds is
  named under it (`given_Show_Int::show`); before, the given was not declared and its methods carried no
  owner. The chunking revision moves from 81 to 82, so an index built before this change reads Scala files
  again.
- A PHP constant is declared as `const`, as a Rust or Go one is: `const A = 1, B = 2;` in a class, enum or
  interface lists `const K::A` and `const K::B`, and a top-level `const TOP = 1;` lists `const TOP`, so
  `outline` and `symbol` find them. The chunking revision moves from 80 to 81, so an index built before this
  change reads PHP files again.
- A page whose `<style>` or `<script>` is longer than `max_chunk_lines` is cut with that element read as CSS
  or JavaScript: a chunk of a long inline stylesheet begins at a rule and one of a long inline script at a
  function, instead of both being line windows. The chunking revision moves from 79 to 80, so an index built
  before this change cuts such pages again.
- A JavaScript or TypeScript `new this(schema)` in a class is a call of the class it sits in, as Java's `this(...)` is;
  it was reported as a call of `this`, so `callers` for the class missed it.
- A JavaScript or TypeScript private field holding a function, `#isStale = () => false`, is declared as `isStale`,
  as a private method is, instead of `#isStale`, so `symbol isStale` finds it.
- A JavaScript or TypeScript class expression bound to a name, `var Writer = class {}` or
  `export const Plain = class extends Base {}`, is declared as a class and its methods are named under it, as
  `symbol Writer` finds one; a bundler writes every class this way.
- A Go call of a generic function instantiated with a predeclared type, `convert[uint64](l, b)` or
  `reflect.Max[int]()`, is a call of the function; only a one-argument call was found before, as a conversion.
- A Kotlin file with two `open(file)` statements in a row, or another modifier word such as `data(` or `inline(`
  starting a call statement, is no longer lost to a grammar error: it is read again with that word renamed, so its
  declarations and calls are found (one test file lost every call after its first `open(...)`).
- `.scss` and `.less` files are cut between their rules as a `.css` file is, and their `//` line comments
  are left out of the brace count. The chunking revision moves from 78 to 79, so an index built before this
  change cuts such files again.
- A Kotlin `open(file)` at the start of a statement, and a generic call with arguments such as
  `arrayOfNulls<String>(1)` or `list.make<Int>(2)`, are calls; the grammar reads the first as a modifier and the
  second as two comparisons, so `callers open` missed them.
- A YAML file with several documents is cut at each `---`: two documents of more than a few lines are no longer
  joined in one chunk, so a chunk of a Kubernetes manifest holds one resource, or the small ones before it.
  The chunking revision moves from 75 to 76, so an index built before this change cuts such files again.
- A CSS file is cut between its rules, with the comment above a rule, and a rule or an `@media` block longer
  than `max_chunk_lines` between the rules or declarations inside it, so a chunk begins at a selector and not
  in the middle of a rule. Braces in comments and strings are not counted. The chunking revision moves from
  74 to 75, so an index built before this change cuts `.css` files again.
- A Ruby `attr_reader`, `attr_writer` or `attr_accessor` call declares each symbol it names as a method of the
  class (`attr_accessor :total` lists `Invoice::total`), and `define_method(:x)` declares `x`, so `outline` and
  `symbol` find them. A call inside a `define_method` block still belongs to the class. The chunking revision
  moves from 73 to 74, so an index built before this change reads Ruby files again.
- In a shell script, the handler that `trap` names and the command that `xargs` runs are calls too, as after
  `sudo`: `trap cleanup EXIT` is a call of `cleanup` and `ls | xargs rm_one` of `rm_one`. A quoted handler
  and an option first, as in `xargs -n1 cmd`, name no call.
- The member prototypes of a C++ class declared with an export macro, such as `struct TORCH_API V { int get() const; };`,
  are listed again as `V::get` in `outline`, `symbol` and `callers`. They were dropped as block-scope prototypes
  because the grammar reads such a class as a function. The chunking revision moves from 73 to 74, so an index
  built before this change reads such files again.

- A TOML file is cut before its table headers (`[package]`, `[[bin]]`), and a table longer than
  `max_chunk_lines` between its keys, as a YAML file is cut at its top-level keys, so a chunk of `Cargo.toml`
  begins at a table and not in the middle of one. The chunking revision moves from 72 to 73, so an index
  built before this change cuts such files again.
- A second file-scoped namespace in one file (`namespace A; ... namespace B;` in PHP or C#) replaces the first
  instead of nesting in it: what follows `namespace B;` is named `B::Y`, not `A::B::Y`, in `outline`,
  `symbol` and `callers`. The chunking revision moves from 71 to 72, so an index built before this change
  reads such files again.
- A Ruby setter method, `def size=(n)` or `def self.mode=(m)`, is declared as `size=` and `mode=`, with its
  equals sign, so it is no longer listed under the name of the reader `size` beside it. The chunking
  revision moves from 70 to 71, so an index built before this change reads such files again.
- In a shell script, the command that `env` starts is a call too, as after `sudo`: `env A=1 deploy` is a
  call of `deploy`, and the assignments before it are skipped.
- In a short file with a file-scoped namespace (`namespace App;` in PHP or C#) an enum, interface or trait
  is listed under the namespace, as a class in a longer file already was: `enum Suit` is now
  `enum App::Suit`. The chunking revision moves from 69 to 70, so an index built before this change reads
  such files again.
- A C++ conversion operator to a pointer or a reference keeps its sign in its name: `operator const char*` and
  `operator std::vector<int>&` were declared as `operator const char` and `operator std::vector<int>`.
- A JavaScript or TypeScript `await (await fetch(u)).json()` no longer reports a call of a function named
  `await`; the grammar reads the keyword before a parenthesis as one.
- A TypeScript call with type arguments after an operator, `await db.query<Row>(sql)`, `void api<T>(path)` or
  `!ok<T>(x)`, is a call of the member it names; the grammar reads the operator as the callee, so `callers query`
  missed all of them (385 of the calls in a 1,000 file TypeScript sweep).
- A C++ `using Callback = std::function<void(int)>;`, also under a `template`, is declared as a type like a
  `typedef`; `symbol Callback` found nothing.
- A Python `type(self).count = 1` is a call of `type`; the grammar reads it as a type alias statement, and
  `callers type` missed it.
- `.hg` and `.svn` directories are left out of the index as `.git` is, so a Mercurial or Subversion checkout no longer
  indexes its repository metadata.
- A declaration of one or two lines right before a function longer than `max_chunk_lines`, such as
  `class Gone(Exception): pass`, is a record of its own and is listed by `outline` and `symbol`; before, it
  was held back to open the long function's record and its declaration was lost. In Python's `inspect.py`
  this found `ClassFoundException`. The chunking revision moves from 68 to 69, so an index built before this
  change reads such files again.
- A C or C++ file that does not parse is read again with its `#if`, `#ifdef`, `#else`, `#endif`, `#line` and
  `#pragma` lines blanked, and that reading is used when it has no error: a function whose braces are opened
  in one `#ifdef` branch and closed in another, or a gperf table with `#line` lines in its initializer, is
  declared again, and its calls are found. On the Oniguruma sources, 3 of the 4 functions `outline` missed
  are found now. The chunking revision moves from 67 to 68, so an index built before this change reads such
  files again.
- A TypeScript method signature in the type of a value, as in a return type `Promise<{ stop(): void }>`, is no
  longer a declaration named under the function (`startServer::stop`); one in an interface or a type alias is
  still. The chunking revision moves from 66 to 67, so an index built before this change reads such files
  again.
- A file whose grammar cannot read one construct, such as a Kotlin variable named `where`, no longer loses
  every declaration: when the parse leaves an error node at the top of the file, the file is cut at its
  top-level declarations and each part is read on its own, so only the part with the construct falls back to
  line windows. The chunking revision moves from 65 to 66, so an index built before this change reads such
  files again.
- A Python lambda bound in a class body, `x = lambda self: 1`, is declared as a method of the class, as one
  bound at module level is declared as a function; before, a class body was read as a function body. The
  chunking revision moves from 64 to 65, so an index built before this change reads such files again.
- A Rust `impl Trait for [T; 3]` or `impl Trait for (A, B)` is named by its whole type, `[T; 3]` or `(A, B)`,
  and its methods under it; before, the first identifier named it, `T` or `A`, so it looked like an impl of
  another type. The chunking revision moves from 63 to 64, so an index built before this change reads such
  files again.
- A call written through parentheses, `(*fp)(2)` in Go or C, `(s->cb)(3)` or Rust's `(self.f)()`, is a call
  of the name inside them, with its receiver as qualifier; before, it was not found by `callers`.
- A C++ `static_cast<T>(x)`, `dynamic_cast`, `const_cast` or `reinterpret_cast` is no longer a call, so
  `callers static_cast` finds nothing and a cast does not show as a call of the function it sits in.
- A C or C++ variable built with arguments inside a function, `std::ifstream file(path);` or
  `std::mt19937 gen(rd());`, is no longer listed as a function declared in it, so `outline` and `symbol` stop
  naming `run::file` and `run::gen`; a prototype outside a function body is listed as before. The chunking
  revision moves from 62 to 63, so an index built before this change reads such files again.
- A C++ call with template arguments on an object, `out.GetData<float>()` or `json.get<std::string>()`, is no
  longer listed as a function declaration inside the function that makes it, so `symbol get` finds only the
  declarations of `get`. The chunking revision moves from 61 to 62, so an index built before this change
  reads C++ files again.
- A documented C# or PHP declaration below a file-scoped namespace, `namespace App;`, is named under it, as
  `App::Store::load`, in the record made of its documentation too; before, `symbol load` listed it a second
  time as `Store::load`, with no namespace. The chunking revision moves from 60 to 61, so an index built
  before this change reads such files again.
- A Java, C#, PHP or Kotlin declaration that has both a doc comment and an annotation or attribute above it is
  listed once by `outline` and `symbol`, at its own line; before, it was listed twice, once at the line of its
  annotation. The chunking revision moves from 59 to 60, so an index built before this change reads such files
  again.
- A Kotlin class is cut into its functions, each a record of its own named `K::m`, as a Java class is; its
  grammar names no body field, so a class with a few small functions was one record named after the class.
  The chunking revision moves from 58 to 59, so an index built before this change cuts Kotlin files again.
- A C++ conversion operator, `operator bool()` or `operator std::string()`, in a class or written out of it as
  `S::operator bool()`, is a declaration named `S::operator bool`; `explicit operator bool()` was skipped, and
  the others were named `S::std::string` and `S::operator bool() const`. The chunking revision moves from 57
  to 58, so an index built before this change reads such files again.
- A Go call that names one type argument, `conv[T](x)` or `pkg.Make[string](1)`, is a call of `conv` or
  `Make`; the grammar reads it as a conversion to a generic type, and `callers` found nothing.
- A call inside a Go method is listed by `callers` under the method of its receiver's type, `fn Cache::Put`, as
  `outline` and `symbol` name it; before, it was listed as `fn Put`, with no type.
- A call on a receiver followed by TypeScript's `!`, Rust's `?` or Kotlin's `!!`, as in `this.store!.load()`,
  `a.b?.c()` and `a!!.b()`, keeps the receiver as its qualifier, so `callers store.load` finds it; before, the
  call had no qualifier. A TypeScript call written `a.b!()` was not read as a call at all and is now.
- A Ruby operator method, `def ==(other)`, `def [](i)`, `def -@` or `def <=>(other)`, is a declaration named
  by its symbol (`Vec::==`), so `outline` and `symbol` list it and a call inside it belongs to it instead of
  to its class; before, it was skipped. The chunking revision moves from 56 to 57, so an index built before
  this change reads such files again.
- The README says that a `.ignore` file hides files from the index as `.gitignore` does, which the walk already
  did (git itself does not read it), and that `.git/info/exclude` applies.
- In a shell script, `sudo FOO=1 run` is a call of `run` and no longer of `FOO=1`: a variable
  assignment after `command`, `sudo`, `nohup`, `exec`, `nice`, `time` or `builtin` is skipped.
- The chunking revision moves from 55 to 56, so Ruby classes and modules written from the top level
  (`class ::A::B`) are named without their leading colons in an index built before this change.
- A Scala `new Store with T`, `new Store(1) with T { ... }` and `new a.Store with T` is a call of `Store`, as
  `new Store(1)` is, and a method called on it is narrowed to `Store`; before, a compound type hid the
  class and the construction was no call.

- A Ruby call on a constant written with a leading `::`, `::Widget.make` or `::Widget.new.run`, is
  narrowed to the constant as `Widget.make` is; before, the receiver was lost and the call had no
  qualifier.

- A C++ call through a template type, `Foo<int>::bar()` or `std::vector<int>::iterator::next()`, has the
  type in its qualifier, `Foo` or `std::vector::iterator`, so `callers Foo::bar` finds it; before, the
  qualifier was dropped at the template.

- The chunking revision moves from 54 to 55, so the next `ripsem index` cuts every YAML file again,
  as the entry above describes, in an index built before this change.
- A YAML file is cut at its top-level keys and list items, and an entry longer than `max_chunk_lines`
  at its next level of indentation, as a workflow is cut at its jobs, instead of in fixed line windows
  that began in the middle of a mapping. A comment or a `---` above an entry goes with it, and the
  short pieces a long entry leaves are joined while two fit in one chunk. On eleven files, the chunks
  of the CI workflows came out the same in number or fewer (138 lines: 5 to 4), `values.yaml` of
  5,018 lines 157 to 130, a 9,178-line CRD 287 to 239 and a 6,076-line dashboard 190 to 162, none
  over 50 lines and no line left out. The cutting is linear: 1,000 to 9,000 lines of the CRD take
  3.7 ms to 44 ms in a debug build.
- In a shell script, the command that `time` or `builtin` starts is a call too, as after `sudo`:
  `time build` is a call of `build`.
- In a shell script, a command named with `::`, the namespaced function `lib::log` that many scripts
  declare, is a call of `log` with the qualifier `lib`, so `ripsem callers lib::log` and `callers log`
  find it; before, its whole name was the callee and neither query matched.

- In a shell script, the command that `command`, `sudo`, `nohup`, `exec` or `nice` starts is a call as
  well: `sudo teardown` is a call of `teardown`, and `exec ./run.sh` of `run.sh`. It is the first
  argument only, and not an option, so `command -v setup` and `sudo -u root fix` name no call of theirs.

- A Python method called on `super()`, `super().go()` or `super(A, self).go()`, has the qualifier `super`
  in `ripsem callers`, as `super.go()` has in TypeScript; before, the call had no qualifier.
- The chunking revision moves from 53 to 54, so the next `ripsem index` cuts every file again and
  a JavaScript or TypeScript method with a computed name is read as the entry above describes,
  in an index built before this change.
- A JavaScript or TypeScript method with a computed name, `[Symbol.iterator]() {}`, is no longer
  declared under the first identifier of the expression, `Box::Symbol`; it has no name to find it by.
- A Go method called on a composite literal, `Store{}.Load()`, `pkg.Store{}.Load()` or `(&Store{}).Load()`, is
  a call of `Store::Load` in `ripsem callers`, as `new Store().load()` is elsewhere; before, the type was dropped.
- `self::` and `static::` in a PHP enum name the enum in `ripsem callers`, as they name the class in a
  class, a trait or an interface; before, they stayed `self` and `static`, so `Suit::make` did not find them.
- `find_callers` answers an `offset` past its last call with `No further matches`, as the command
  line does, instead of the ranked tools' "past the last hit this search ranks", which it does not do.
- `--lang ruby` takes the Ruby files named by their whole name, `Rakefile` and `Gemfile`, and
  `--lang cpp` takes a `.h` header, which may be C or C++ and whose path does not say which, as
  `--lang c` does; before, `--lang` looked at the extension alone. `--lang '!cpp'` still keeps
  every `.h` file.
- The chunking revision moves from 52 to 53, so the next `ripsem index` cuts every file
  again and a C++ `.h` header, a file with a file-scoped namespace, and a `.ru`, `.rbw`,
  `.phtml`, `.csx`, `Rakefile` or `Gemfile` file are read as the entries above describe,
  in an index built before this change.
- `outline`, `symbol` and `callers` name what follows a file-scoped namespace, C#
  `namespace App.Models;` and PHP `namespace App\Models;`, under it, as they name what sits in a
  namespace block: `class App.Models::Store`; before, those declarations had no namespace.
- `ripsem callers` reads a Python or Kotlin call on a capitalised call, `Store(1).load(2)`
  or `mod.Store().load()`, as a call on `Store`, as `new Store().load()` is read in Java,
  so `callers Store::load` finds it; a lower-case call, `make(1).load()`, is still not
  narrowed to any type.
- `ripsem callers` and `find_callers` take a C++ operator function by its symbol, such as
  `operator+` or `V::operator==`, and find it where it is called by that name; before, they
  refused it as not a function name, though `symbol` lists such functions.
- `outline` no longer lists an empty Markdown heading, a lone `#`, as a line with a blank
  name; it still ends the section above it.
- `.ru`, `.rbw`, `.phtml` and `.csx` files are read as Ruby, PHP and C#, and so are the
  Ruby build files `Rakefile`, `Gemfile`, `Guardfile`, `Vagrantfile` and `Podfile`, which
  have no extension; before, they were chunked as plain text with no declarations or
  calls.
- A `.h` header written in C++ (a `class`, `namespace` or `template` line, an access label
  or a `::` path outside comments) is read with the C++ grammar by `outline`, `symbol`,
  `callers` and the chunking; before, every `.h` was read as C, so a class was listed as a
  function and its methods were missing.
- The chunking revision moves from 51 to 52, so the next `ripsem index` cuts every
  file again and a C or C++ prototype that returns a pointer or reference, a Ruby
  class named by a scope, and a Markdown file with an HTML comment or `+++` front
  matter are read as the entries above describe, in an index built before this change.
- `ripsem callers` reads a Scala call on a new object, `new Store(1).load(2)`, and a C++
  call on a parenthesised `new`, `(new Store(1))->load(2)`, as a call on `Store`, as
  `new Store().load()` is read in Java, so `callers Store::load` finds it; before, the
  call had no qualifier.
- Markdown front matter between `+++` lines, as Hugo writes it in TOML, is read as front
  matter as the `---` form is, so a `# comment` in it is no longer a heading; before,
  it was listed by `outline` and split the chunking there.
- A line that starts with `#` inside a Markdown HTML comment, `<!-- ... -->` over several
  lines, is no longer read as a heading by `outline`, `symbol` or the chunking; before,
  commented-out text split the section it sat in.
- `ripsem callers` reads a Rust call through an angle-bracketed type, `<Foo as Trait>::go()`
  or `<Vec<u8>>::new()`, as a call on the type, so `callers Foo::go` finds it; before,
  the call had no qualifier and only the bare name found it.
- `ripsem callers` reads a JavaScript name that starts with a dollar sign as it is
  written: `$('x')` is a call of `$`, `$scope.$watch(f)` of `$watch` on `$scope`, and
  `callers '$watch'` is accepted; before, the sign was dropped, so `$(...)` was a call
  of nothing and `$watch` was found as `watch`, and the query was refused.
- `ripsem callers` and the `find_callers` tool take a Ruby method name that ends in
  `?` or `!`, such as `valid?` or `save!`; before, they refused it as not a function name,
  though `symbol` listed such a method.
- `ripsem callers` reads a Ruby call on a new object, `Widget.new(1).run`, as a call
  on `Widget`, as `new Widget().run` is read in Java, so `callers Widget::run` finds
  it; before, the call had no qualifier when `new` took arguments and the qualifier
  `Widget::new` when it did not.
- `outline` and `symbol` name a Ruby class or module written with a scope, such as
  `class Billing::Invoice`, by its whole name, so its methods are `Billing::Invoice::pay`;
  before, the class was listed as `Billing` and its methods as `Billing::pay`.
  A class written from the top level, `class ::Top` or `class ::A::B`, is named `Top` or `A::B`,
  without the leading colons.
- `outline` and `symbol` list a C or C++ prototype whose return type is a pointer
  or a reference, such as `char *dupstr(const char *s);` in a header or `K& self();`
  in a class, as they list `int plain(int a);`; before, only a prototype with a plain
  return type was listed.
- `ripsem callers` reads a Go composite literal of a type from another package,
  `&http.Server{...}`, as a construction of `Server` qualified by `http`, so
  `callers Server` finds it; before, such a literal was not found at all.
- `ripsem callers` keeps the namespace of a Ruby call on a namespaced constant:
  `Billing::Invoice.send_all` is found by `callers Invoice::send_all`; before, the
  call had no qualifier, so a qualified query missed it.

- `ripsem callers` reads a construction through a qualified type name as a call of
  the type: Java `new Outer.Inner()` and `new pkg.Outer<T>()`, C# `new ns.Outer()`,
  Scala `new pkg.Outer.Inner()` and Rust `a::b::Config { .. }`, with the names
  before the last as its qualifier; before, such a construction was not found at
  all, not even by its bare name.
- `ripsem callers` finds a C++ member call that names template arguments, such as
  `reader.read<int>(3)`, `reader->read<int>(3)` and `reader.template read<int>(3)`,
  with its receiver; before, the call was not found at all.
- `ripsem callers` reads a C++ call or construction through a path of three names
  or more, such as `std::chrono::steady_clock::now()` or `new ns::inner::Store(1)`,
  with the path as its qualifier; before, such a call was not found at all, not
  even by its bare name.
- The chunking revision moves from 50 to 51, so the next `ripsem index` cuts a
  C++ `struct` with methods as it cuts a class, in an index built before this
  change.
- The chunking revision moves from 49 to 50, so the next `ripsem index` cuts every
  file again and the outline of a C function-pointer field or a Scala auxiliary
  constructor is corrected in an index built before this change.
- `outline` and `symbol` name a Scala auxiliary constructor `def this(...)` after
  its class, as `Store::Store`, the way Java and Kotlin constructors are named; before,
  it was listed as `Store::this`.
- A C struct field that holds a function pointer, such as `void (*on_full)(int)`,
  is no longer listed by `outline` as a function `fn on_full`; it is a field, and
  fields are not listed.
- `ripsem callers` reads a C# constructor initializer `: this(...)` as a call of
  the constructor of the class it sits in, so `callers Account` finds it; before,
  the initializer was not a call at all. `: base(...)` is still not a call, as
  the base class it names is not known from its file.
- `ripsem callers` reads a Kotlin secondary constructor's `: this(...)` as a call
  of the class, so `callers Order` finds it; before, the delegation was not a call
  at all. `: super(...)` is still not a call, for the same reason as above.
- `ripsem callers` reads a Scala auxiliary constructor's `this(...)` as a call of
  the class, so `callers Store` finds it; before, the call was recorded under the
  name `this`. A `this(...)` written in a method is not a constructor call and is
  still recorded under the name `this`.
- `ripsem callers` reads a C++ constructor that delegates, `Stack() : Stack(16)`,
  as a call of the class, so `callers Stack` finds it. A member or base named in
  the initializer list is still not a call.
- `ripsem callers` reads a Java `this(...)` as a call of the constructor of the
  class it sits in, so `callers Chain` finds the delegation in `Chain()`; before,
  the delegation was not a call at all. A Java `super(...)` is still not a call,
  as the superclass it names is not known from its file.
- `ripsem callers` reads a PHP `(new self)->load()`, `(new static)->load()` and
  `new self()` as a construction of the enclosing class, so `callers Store::load`
  finds the `load` call on it; before, `self` and `static` were left as they were.
  The same holds for a method called on any parenthesised `new` expression.
- `similar` and `find_similar` refuse a place that ends in a colon with no line,
  such as `src/auth.rs:`, as malformed; before, they said the file `src/auth.rs:`
  was not in the index.
- The `find_similar` tool refuses a directory in `path` with the message `ripsem
  similar` gives for one; before, it said the directory was not in the index.
- A carriage return that no line feed follows ends a line, as in classic Mac OS
  text, so `outline`, `symbol`, `callers` and search give each declaration its
  own line; before, a whole such file was line 1.
- A search hit that is a doc comment and not one of the first few shows its
  declaration's code, not the comment text, when the query words are not in
  the code; before, it showed the comment alone.
- `similar` takes a place written with a column, `path:LINE:COLUMN` as compilers
  and grep print it, and reads it as `path:LINE`; before, it said the file
  `path:LINE` was not in the index.
- On Windows and macOS, `outline` and `similar` find a file whose name is typed
  in another case, as `--in` and the path scope already do; before, they said it
  was not in the index.
- A repository on a network share is named as `\\server\share\...` in messages,
  where it was named `UNC\server\share\...`.
- `ripsem callers` reads a Ruby `Widget.new(...)` on a constant as a construction
  of `Widget`, as it reads `new Widget()` in Java and C#; before it was a call
  of `new` on `Widget`, so `callers Widget` missed it.
- `ripsem outline`, `symbol` and `callers` read the JavaScript in an HTML page's
  `<script>` elements: its functions are declared, and its calls are found at
  their lines in the page. An HTML file had none of these before. Scripts of
  another type, such as a template or JSON, are not read.
- `ripsem callers` qualifies a method called on a new object by its class, so
  `new Client(opts).connect()` is a call of `Client::connect`, as `callers
  Client.connect` needs; before the qualifier was empty.
- `ripsem callers` reads a namespaced Ruby `Admin::Widget.new(...)` the same way,
  as a construction of `Widget` qualified by `Admin`.
- A Kotlin secondary constructor is outlined as `fn Box::Box`, named by its class
  as a Java constructor is; before it was not listed.
- A function held by a property of an object literal at the top of a module,
  such as `parse` in `module.exports = { parse: function () {} }`, is outlined
  and found by `symbol` under its key.
- A Go constant declared inside a function is not outlined or found by `symbol`,
  as a local variable is not; before it was listed under the function.
- `symbol` reads a dot as the `::` of a qualified name, so `Session.refresh`
  finds `Session::refresh` in the CLI and over MCP.
- A Rust `const` or `static` declared inside a function is not outlined or found
  by `symbol`, as a `let` is not; before it was listed under the function.
- `callers` reads a call through the type it sits in as a call of that type: `Self::load()`
  in Rust, `self::load()` and `static::load()` in PHP, and `cls.load()` in Python
  are found by `callers Store::load`; before they were found only by the bare name.
- `similar` and the `find_similar` tool take a declaration's name, such as
  `refresh` or `Session::refresh`, as `symbol` finds it: one declaration gives
  its span, and several are refused with their places listed to pick from; a
  name that is not declared gets the usual not-in-the-index message.
- The `find_similar` tool takes the place as a suffix on `path`, `src/auth.rs:40-72`
  or `src/auth.rs:40:5`, as `ripsem similar` does, as well as `line` and `end_line`;
  giving both is an error.
- `similar path:line` on a line that only closes a declaration, such as the `}`
  of an impl, reads it as that declaration and finds its nearest places; before
  it said there was no indexed code at that line.
- A declaration's start line is its own keyword or name line in every language:
  an annotation, attribute or decorator above it is no longer its first line in
  Java, Kotlin, C#, PHP and TypeScript classes, as it already was in Python and
  Rust. The annotation stays in the chunk text and in search results.
- A Java enum constant and a Kotlin enum entry are outlined and found by `symbol`
  as enum members, as a Rust variant is; a Java constant was listed as a `const`
  and a Kotlin entry was not listed at all.
- A Go variable at the top of a file is outlined and found by `symbol` as a
  constant is, where it was not listed at all.
- A C# destructor is named `~Box` in outline and symbol, where it was named like
  the constructor `Box`, so the two read as one declaration.
- A Kotlin `interface` and `enum class` are outlined as an interface and an enum,
  where they were outlined as classes.
- `ripsem outline` on a Markdown file lists its headings, each over the lines of
  its section, where it listed nothing before.
- Inside a git repository, a nested repository or submodule is walked with its
  own ignore rules only, as git does: a parent's `.gitignore` no longer hides
  its files from the index.
- A JavaScript private method such as `#secret()` is named `secret` in outline
  and symbol, and `this.#secret()` is a call of `secret` for `callers`; before,
  the `#` was part of the name, so `symbol secret` and `callers secret` found nothing.
- `ripsem callers` keeps `base` as the qualifier of a C# call such as
  `base.Helper()`, as it keeps `super` in Java and `this` in C#.
- `ripsem callers` finds the Go and Rust struct literals `Foo{x: 1}` and
  `Foo { x: 1 }` as constructions of `Foo`, which it missed before.
- `ripsem callers` finds the C++ constructions `new Foo()` and `Foo{1}`, which it
  missed before, as it finds `new Foo()` in Java and C#.
- In C, the struct or enum inside `typedef struct Point { ... } Point2;` is named
  `Point`, where outline and symbol named it `Point2::Point`.
- `search`, `similar` and `callers` take grep's `-B`, `-A` and `-C` (also
  `--before-context` and `--after-context`) to print the snippet lines before
  and after the line that names most of the query's words. They cannot be
  combined with `--context`, which works as before.
- `ripsem install --dry-run` and `ripsem uninstall --dry-run` print the file each
  agent's config would hold afterwards, where they named only the files they
  would change.
- `-0` with `--jsonl` is refused with exit 2, as `-0` without `-l` is; it was
  silently ignored.
- `search -l` with no hit says "no matches" on stderr, where it was printed as a
  line of stdout, so a pipe of paths gets no line that is not a path. Exit codes
  are unchanged.
- `ripsem callers` finds the calls made with C#'s null-conditional operator,
  such as `_log?.Info(x)` and `cache.Items?.Clear()`, which it missed before.
- A snippet shown by `search`, `similar`, `callers` and the MCP tools that is cut
  short now ends at the last whole word before the limit, with `…`, where it
  could end in the middle of a word. The index is unchanged.
- A C++ member defined outside its template class, as in `void Box<T>::put()`, is
  named `Box::put` as it is inside the class, so `symbol Box::put` finds it.
- On Windows and macOS, `.gitignore`, `.git/info/exclude` and `.ripsemignore` patterns match names without regard to case, as git does there, so `BUILD/` excludes `build/`.
- The MCP `search` and `find_similar` tools say that no place matched a `regex`
  among the best-ranked places, where they said only "No matches.".
- The MCP `symbol` tool says that the filters left a name out, where it said it
  was not in the index. The MCP `find_callers` tool says a name is declared in
  the index when the filters leave its calls out, where it said no such name
  existed.
- `ripsem callers` says a name is declared in the index when `--in`, `--lang`,
  `-g` or `--since` leave its file out of the search, where it said no
  declaration of that name existed.
- `ripsem symbol` with `--in`, `--lang`, `-g` or `--since` says no declaration
  is found "in the files the filters keep" rather than "in the index", which
  it still was.
- `ripsem uninstall` tells you to restart the agent only when it removed
  something, where it said so even when nothing of ripsem was there.
- The `callers` line in `ripsem --help` is its one-sentence summary, as the
  other commands' lines are; its explanation moved to `ripsem callers --help`.
- `--since` with a revision missing from a shallow clone says that it is a
  shallow clone and names `git fetch --unshallow`, where it said only that the
  revision is unknown. The note is given for a relative revision such as
  `HEAD~1` or a hexadecimal name, not for a plain unknown name.
- `symbol`, and the declared count `callers` gives when it finds no call, check
  the files that declare the name and read those that changed, so a declaration
  that a same-size rewrite removed is no longer named; before, they answered from
  the index as it was.
- `ripsem watch` and the MCP server's background watch end with a line saying so
  when their project's `.ripsem` directory is removed, instead of writing a new
  index with default settings into the directory; before, a removed `.ripsem`, or
  a removed project root, was recreated by the next change.
- `ripsem callers` reads a C++ delegating constructor that names its own class
  with a qualifier, `Stack(int a, int b) : Stack::Stack(a) {}`, as a call of the
  class, as it already did for the unqualified `: Stack(a)`; a qualifier naming
  another class is still not a call.
- A C++ `struct` is read as a container, as a `class` already was: a method
  body in it is cut into its own pieces, and a call in its body, such as a
  delegating constructor, is a call of the struct. Structs in C, Rust and Go
  have no methods in their body, so they are unchanged.
- `callers` no longer aborts with a stack overflow on a call whose receiver is a
  field chain thousands of links long, such as `x.a.a` repeated 20,000 times
  before `.b()`; a receiver past 256 links is read as having no qualifier.
- `callers` no longer aborts with a stack overflow on a C prototype whose name is
  wrapped in thousands of parentheses, such as `int (((f)))(void);` nested 20,000
  deep.
- `symbol -0` is refused with `--json`, `--vimgrep` or `-q`, as `search -0` is; it was accepted
  and ignored there, so `ripsem symbol name -0 --json` printed JSON where the flag asked for NUL-ended paths.
- `callers --count-by-file --sort path` is refused, as it is for `search` and `similar`; it ran and the
  sort changed nothing.
- `ripsem similar src/a.rs:1:2:3` says a place is `PATH:LINE:COLUMN` at most, with nothing after the column;
  it only said `src/a.rs:1` is not in the index.
- `callers` (and the `find_callers` tool) with a path and a `--lang`, `--glob` or `--since` filter that leave no
  file says `no indexed file matches path 'src' and lang py`, as `search` does; it said `nothing is indexed
  under 'src'` although `src` is indexed.

## 0.4.0 (2026-12-14)

- An MCP `offset` too large for a 64-bit integer, such as `1e20`, is a tool error
  like any other offset outside the schema, where it was read as the largest
  integer and answered "No further results."
- `ripsem callers` parses only the files that hold the name as a word, not those
  where it sits inside longer identifiers: for `get` about 17% less time on 3,300
  Rust files and 31% on 3,600 files in several languages, with the same output.
- Indexing spends about 8% fewer instructions cutting a file into chunks, by
  reading a node's kind once and hashing the per-node cache by its id. The index
  it writes is unchanged.
- `ripsem status` says an index was cut by "other chunk settings or an older
  ripsem" when it will be cut again, where it named only the settings.
- `search`, `similar` and `callers` take `--jsonl`, which prints each hit as the
  object `--json` gives it, one to a line.
- Indexing takes another 7% less work in cutting a file into chunks: the
  comments above a declaration are read from the siblings already in hand, not
  looked up again from the root of the tree. The index it writes is unchanged.
- Indexing cuts a file into chunks about 14% faster: a node's name is looked up
  only once its kind says it can be a declaration. The index it writes is
  byte for byte the same.
- `ripsem callers` reads a long call chain in time linear in its length. A
  20,000-link method chain took 100 seconds and 11 GB in PHP, and several seconds
  in every other language. In PHP a call on the result of another call
  (`$a->b()->c()`, `Foo::make()->run()`) no longer takes the first call's name
  as its qualifier, as in the other languages.
- `ripsem callers` and `find_callers` with no call now say whether the name is
  declared in the index (and point to `symbol`) or not there at all, in place of
  `no matches` and `No calls found.`. Exit codes, `-q` and the JSON output are
  unchanged.
- A directory the walk cannot open is now named in the `warning: skipped ...`
  line, counted apart from unreadable files, where it was skipped silently. A
  file whose name is not valid UTF-8 is reported as that, not as an unreadable
  file. Exit codes are unchanged.
- In Bash, `callers sh` lists only the commands called `sh`. The scripts found by
  their file name (`./run.sh`, `bash run.sh`) answer a query that names the
  file, such as `run.sh`, and not the bare extension. A bare word is for
  commands, the way a bare name elsewhere is for functions of that name.
- `ripsem callers` takes a hyphen inside a name, so `callers apt-get` and
  `callers my-script.sh` can be asked. A name still cannot start or end with one.
- `ripsem outline --vimgrep` prints each declaration as `path:line:column:text`,
  and `outline -q` exits 0 when the file has a declaration and 1 when it has
  none, as `symbol` does.
- `ripsem symbol --vimgrep` gives the column of the declared name when it is on
  the declaration's first line, instead of always 1. The index keeps lines, not
  columns, so the column is read from the file's line.
- `ripsem callers` finds infix calls by name in Scala and Kotlin: `a max b` and
  `a shl b` are calls of `max` and `shl`. An operator written as a symbol, such
  as `+`, is not read as a call.
- In Bash, `ripsem callers run.sh` finds the scripts run as `./run.sh`,
  `bash run.sh`, `sh ./x/run.sh`, `source run.sh` and `. run.sh`: the file name of
  the word is the callee. `run.sh.bak` and a quoted `"run.sh"` are not matches.
- `--in` can be given more than once in `search`, `similar` and `symbol`: a hit
  counts when it lies under any of the directories. The MCP `path` of `search`
  and `symbol` and the `within` of `find_similar` take a list as well as a
  string, as `find_callers` `path` does. One directory behaves as before.
- `ripsem symbol -l` lists each file that declares a name once, and `-0` ends
  each path with a NUL byte for `xargs -0`, as `search -l -0` does.
- `ripsem symbol --vimgrep` prints each declaration as `path:line:column:text`,
  as `search --vimgrep` does for a hit, so an editor can load the definitions of
  a name into its quickfix list.
- `ripsem symbol -q` prints nothing and exits 0 when a declaration is found and
  1 when none is, as `search -q` does for a hit.
- The MCP `find_similar` tool takes `within`, a directory to keep the results
  under, as `ripsem similar --in` does. It is not called `path`, which names
  the place to look from.
- The MCP `find_callers` tool takes `path` as a list of directories as well as
  one string, as `ripsem callers` takes several paths. A list that holds the
  whole repository (`.`) restricts nothing, as on the command line.
- `ripsem callers` and `find_callers` read Bash: a command run by its name is a
  call, in a pipeline, in a `$(...)` substitution and inside a function. A name
  in a string, a comment or a heredoc is no call, and neither is a command
  named by a variable.
- `ripsem callers` and `find_callers` read Scala: `f(x)`, `a.b(x)`, calls with
  type arguments and `new Class(...)`. A method used without arguments, as in
  `xs.size`, has no call syntax and is not found.
- `ripsem callers` and `find_callers` read Kotlin: function calls, member and
  safe calls (`a.b()`, `a?.b()`), constructors and calls with a trailing lambda.
  A name in a string or a comment is no call.
- `ripsem callers` and `find_callers` read PHP: function calls, `$o->name()`,
  `$o?->name()`, `Class::name()` and `new Class(...)`, with the namespace
  written before a class kept as its qualifier. A name in a string or a comment
  is no call, and neither is a method named by a variable.
- The MCP `find_callers` tool takes `since`, as `search`, `find_similar` and
  `symbol` do and as `ripsem callers --since` already did: only the calls in
  files that differ from a git revision.
- `ripsem uninstall <agent>` removes the server entry and the note that `install`
  added, and nothing else: other servers, comments and the layout of the file
  stay as they were, and a file or directory that `install` created and that
  holds nothing else is deleted. It takes `--dry-run`, like `install`.
- `ripsem install --dry-run` says which files it would add the server entry and
  the note to, and writes nothing, not even `.ripsem/config.toml`.
- `multilingual-e5-small` embeds code as `passage: …` and `nomic-embed-text-v1.5`
  embeds queries as `search_query: …` and code as `search_document: …`, the
  markers both models were trained with. Before, e5 saw its marker on the query
  side only and nomic on neither, so both compared a question with code as if
  it were another question. An index built by an older ripsem is embedded again
  on the next `index` or `search`, whatever its model, because the chunk
  revision changed. On the bench's 1,043 generated queries over four repos,
  dense-only MRR@10 goes from 0.403 to 0.464 for e5 and from 0.389 to 0.462
  for nomic, and full search from 0.420 to 0.425 and from 0.416 to 0.425. On
  the 100 hand-written queries, e5 full search goes from 0.414 to 0.428, and
  nomic from 0.390 to 0.364, inside that set's 95% interval (0.31–0.47). The
  default `bge-small-en-v1.5` is unchanged: every number is the same.

- `install vscode` and `install opencode` add the server to a config that holds
  comments or trailing commas, as those editors allow, and keep the rest of the
  file as it was. Before, such a file was refused as not valid JSON.
- The MCP `outline` and `symbol` tools answer from the index the session holds,
  as `search` does, instead of reading and decoding the index on every call. A
  file or tree that changed on disk is still read again before the answer.
  Before, an `outline` call took about 170 ms and a `symbol` call about 190 ms
  on an index of 96,000 chunks; now they take under 1 ms and about 30 ms.
- `ripsem symbol`, `ripsem outline` and the MCP `symbol` and `outline` tools
  free the index they read for each answer. Before, the index was left to the
  process exit, so a running MCP server grew by a whole index in memory with
  every name an agent looked up.
- `install.ps1` says so when the release's `SHA256SUMS` has no line for the
  archive, as `install.sh` does. Before, it reported that the checksum did not
  match.
- `ripsem install` adds its note to a CRLF file, such as `CLAUDE.md`, and its
  table to a Codex `config.toml` with CRLF line breaks, as the JSON files
  already get. Before, the added lines ended in LF, so the file had mixed line
  endings.
- `ripsem symbol` takes the filters of `search`: `--in` for a directory,
  `-t`/`--lang`, `-g`/`--glob` and `--since`. A name declared in many places
  can be narrowed to one of them. Before, every definition in the index was
  listed, and a filter had to be applied by reading the output.
- The MCP `symbol` tool takes the same `path`, `lang`, `glob` and `since`
  arguments as `search`, so a client can narrow a name to one directory or
  language. Before, an argument other than `name` was refused as unknown.
- The MCP tools write a control character in a file, its name or a declaration
  as an escape, as the command line does, so a repository holding terminal
  control sequences cannot reach an agent's terminal through a tool result.
  Before, the text was returned as the file held it.
- `ripsem outline`, `ripsem symbol`, `ripsem index --dry-run` and
  `ripsem status --verify` write a control character in a file name or a
  declaration as an escape, as `search` already does. Before, a file named
  with a control character was printed as the terminal would act on it.
- The MCP `outline` tool, given a `path:line` or `path:start-end` such as a
  search hit's header, says that it takes a file and names the file to send.
  Before, the same string was reported as a path that is not in the index.
- `ripsem install roo` sets up Roo Code: it adds the server to `.roo/mcp.json`
  and writes a note on when to search into `.roo/rules/ripsem.md`, as the other
  install targets get theirs. Before, Roo Code had to be configured by hand.
- `ripsem symbol <name>` lists where a declaration with that name is defined,
  in every file of the index, with its line range, and `--json` prints the same
  as an array. A bare name matches the last part of a qualified name, so
  `refresh` finds `Session::refresh`. Before, finding a definition meant a
  search, which ranks the places that use a name along with its declaration.
- The MCP server has a `symbol` tool, which answers `ripsem symbol` for MCP
  clients: the files and line ranges of the declarations with a name. Before, a
  client that knew a name had to search for it and read the hits.
- The MCP server has an `outline` tool, which lists the declarations of one
  file with their kinds, names and line ranges, as `ripsem outline` does. A
  client can see a file's layout before it reads any of its lines. Before, the
  outline was only on the command line.
- A file that ripsem replaces, such as `CLAUDE.md` or `.ripsem/config.toml`,
  takes the temporary files that a killed write left beside it with it on
  the next write, once they are an hour old. Only names of that form are
  removed. Before, each killed write left a copy of the file behind for good.
- `ripsem index --dry-run` counts an empty file among the blank files it
  leaves out, so the files seen add up to the files in the tree. Before,
  empty files were not counted anywhere.
- An index that cannot be read is built again from the files, and the run
  says why: `ripsem index`, `watch` and the refresh that a search makes
  print `rebuilt the index, which could not be read` with the reason. Before,
  a corrupt index was discarded without a word, and a refresh that rebuilt it
  said it had updated the index.
- An index build saves what it has embedded at most once a minute, and on a
  large index less often: each save is followed by a wait of thirty times its
  own length. An interrupt such as Ctrl-C keeps the files already done and the
  next run embeds only the rest. Before, the index was written only at the end,
  and an interrupted first build lost all of its embedding work.
- The next index save removes the temporary files that an interrupted save left
  in `.ripsem`, once they are an hour old. Before, each killed save left a copy
  of the index behind for good.
- `install.ps1` gives up on a download that stops answering, with the same
  limits as `install.sh`. Before, a stalled download hung the install with no
  output.
- `ripsem init` that cannot write its config no longer leaves an empty
  `.ripsem/.gitignore` behind. Before, the empty file stayed, so the index was
  not ignored by git from then on.
- A file that ripsem writes, such as `CLAUDE.md`, `AGENTS.md`, `.mcp.json` or
  `.ripsem/config.toml`, is replaced through a new temporary file beside it that
  is then renamed over it, so a write that fails part way, on a full disk or
  after an interrupt, leaves the file as it was. Before, the file was truncated
  first, and a full disk left a `CLAUDE.md` holding only the part that was
  written. A link is still written through, and a read-only file is still
  refused.
- A model cache directory that cannot be created is named in the error. Before,
  the failure was reported as a download that needs the network.
- `install.sh` gives up on a download that stops answering: a connection that
  does not open within 30 seconds, or a transfer that moves less than a byte a
  second for a minute, fails with curl's message. Before, a stalled download
  hung the install with no output.
- The npm `ripsem` command ends with the signal that ended the binary, so a
  search killed by a signal is not reported as status 1, which `search -q`
  means as no match.
- A `--glob` or MCP `glob` that does not parse is reported once, as
  `invalid glob 'src/[a': unclosed character class; missing ']'`. Before, the
  pattern was quoted twice in the message.
- `install.sh` says so when the release's `SHA256SUMS` has no line for the
  archive, and installs nothing. Before, it exited with status 1 and no message.
- A `--lang` value with an entry that names no language, such as `rs,,py`, is
  refused with that entry named. Before, the error quoted the whole value,
  which made `rs,,py` look like a language that does not exist.
- `search --offset` given a value that is not a whole number says that it must
  be a whole number, 0 or more, as `-k` does. Before, `--offset 1e3` was
  answered with the parser's own text, `invalid digit found in string`.
- `ripsem model list` lines up its columns under the longest model id. The
  `jina-embeddings-v2-base-code` id is four characters longer than the width
  the columns were set for, so its dimensions and size sat four columns out of
  line.
- `ripsem outline` given a line range, as `src/auth.rs:40-72` appears in
  search output, says that it takes a file and names the command to run.
  Before, it reported the whole argument as a path that was not in the index.
- A plural acronym such as `URLs`, `IDs` or `APIs` is one word to the lexical
  search. Before, `getURLs` was split into `get`, `UR` and `Ls`, so a query for
  `urls` did not find it. An index built before is cut again on the next
  `ripsem index`.
- A blank entry in `exclude`, or `./` alone, is an error that names it. Before,
  `exclude = [""]` and `exclude = ["./"]` matched every path, so the index came
  out empty with no message.
- `--lang md` and `--lang markdown` find `.md`, `.markdown` and `.mdx` files
  alike, and `--lang yml` finds `.yml` and `.yaml` files. Before, a name that
  was not a listed language matched only the one extension it spelled, so
  `--lang markdown` skipped `README.md`. A value with a leading dot, such as
  `--lang .md`, still matches only that extension.
- `--lang` takes a leading `!` to leave a language out, as `--glob` takes one
  for paths, so `--lang '!json'` skips JSON files. The MCP `lang` argument
  takes it too.
- Protocol buffer output (`*.pb.go`, `*.pb.gw.go`, `*_pb2.py`, `*_pb2_grpc.py`,
  `*.pb.h` and `*.pb.cc`) is left out with `skip_generated`, which is on by
  default, as the lock files and minified bundles already are. These files are
  long and machine-written, and their names filled results. An index built
  before drops them on the next `ripsem index`.
- `ripsem outline <path>` lists the declarations the index holds for a file,
  in the order they start, as `start-end  kind name` lines or as a JSON array
  with `--json`. It reads the index; a file changed since the index was built
  is read again first, and no model runs unless that file has to be embedded.
- A `.ripsem` that is a symbolic link, or anything other than a directory, is
  refused with an error. Before, a repository that shipped `.ripsem` as a link
  had its index and configuration written to the directory the link named.
- `ripsem model set` and `ripsem model backend` change one setting and leave
  the rest of `.ripsem/config.toml` as it was, comments included. Before, they
  rewrote the whole file from the settings they read, and dropped every comment
  a user had written in it.
- A glob that starts with `./`, in `exclude` or in `search --glob`, is taken
  from the project root, as a glob that starts with `/` is. Before, the `./`
  was dropped, so `./vendor` excluded every directory named `vendor`, nested
  ones included. A `vendor` excluded in the same way is unchanged.
- A query written in Japanese or Chinese finds the code and comments that use
  the same characters. Scripts written without spaces, such as Han, Hiragana
  and Katakana, were one word to the lexical side, so `日本語` matched only a
  run that was exactly that word. Such a run is now indexed as pairs of
  neighbouring characters, so a query of two or more characters finds it inside
  a longer run. A single character is found only where it stands alone. The chunking revision moves from 19 to 20, so the
  first `ripsem index` after upgrading reads every file once.
- `.ripsem/config.toml` that is a symbolic link, or anything other than a file,
  is refused with an error instead of being followed. Before, a link to a file
  outside the project was read, and a TOML error quoted one of its lines, and
  `ripsem model set` wrote the new settings into that file.
- Control characters in a file, or in a file name, are printed as escapes such
  as `\u{1b}` in the text output of `search`, `similar`, `index` and `watch`, so
  a file cannot clear the screen, set the title or write the clipboard of the
  terminal that shows a hit. A tab is printed as it is. `--json` and `-l -0`
  print the text as before.
- A file whose name is not UTF-8 is left out of the index and named with the
  unreadable files in the warning from `ripsem index`. Before, it was indexed
  under a name with replacement characters that no search could open, so its
  hits were dropped from every result.
- `ripsem watch` and `ripsem mcp` keep the index current when a directory in
  the tree cannot be read. The directories that can be read are still watched,
  and a line on stderr names the first one left out. Before, one unreadable
  directory ended the watch, and an MCP server went on answering from an index
  that no longer followed the files. The watcher no longer follows a symbolic
  link, so a tree a link points to outside the repository is not watched.
- `ripsem search --color <auto|always|never>` colours the path and the line
  numbers of each hit in a terminal, and the query's words in its snippet.
  `auto`, the default, leaves piped output plain, and a `NO_COLOR` set to
  anything but an empty string turns colour off.
- The MCP `search` and `find_similar` tools take a `since` git revision, as
  `--since` does, so an agent can ask for hits in the files a branch changed.
- `ripsem init` in a subdirectory of a project that already has an index warns
  on stderr that the new `.ripsem` hides the parent's index from commands run
  there. The index is still created.
- `ripsem search` names the unreadable files its index refresh skipped, the
  same warning `ripsem index` prints, once per run, also when the search reads
  a changed file again. `-q` keeps it quiet, and the MCP server does not print it.
- `ripsem callers <NAME> [PATH...]` lists the calls to a function or method in
  the indexed files, as `path:line:column` with the function that holds each
  call. The calls are read from the syntax tree, so a name in a string or a
  comment is not one. It takes the output options of `search`. Rust, Python,
  JavaScript, TypeScript, Go, Java, C#, C, C++ and Ruby are read. The MCP
  server offers the same search as the `find_callers` tool.
- `ripsem similar <path>[:LINE[-LINE]]` finds the code nearest to a file, or to
  a line range of it, from the vectors the index already stores, so no model
  runs. The chunks the location covers are left out of the answer. The MCP
  server offers the same search as the `find_similar` tool.
- `ripsem search` takes more options. `-q` prints nothing and sets the exit
  status to 0 when a hit is left and 1 when none is. `-l` lists each file that
  has a hit once. `--sort path` orders a page by file and then by line, and
  `--since <rev>` keeps only the hits in files that differ from a revision, as
  the working tree has them.
- `ripsem search ... -l -0` ends each listed path with a NUL byte instead of a
  line break, for `xargs -0` and paths with spaces or newlines.
- `ripsem search --vimgrep` and `ripsem similar --vimgrep` print one
  `path:line:column:text` line per hit, for Vim's quickfix list and grep tools.
- `ripsem search` takes ripgrep's short names for two options: `-c` for
  `--count-by-file` and `-t` for `--lang`, which also accepts `--type`.
- `ripsem index` names the files it could not read: a warning on stderr says
  `skipped 2 unreadable files: a.rs, b.rs, and 3 more` (the first three), and the
  exit status is unchanged. The files are still left out of the index.
- `ripsem similar src/a.rs:abc` says what a line range looks like, `PATH:LINE`
  or `PATH:LINE-LINE`, when the path is not in the index, since the colon was
  read as part of a path.
- `ripsem similar src` says that `src` is a directory and `similar` takes a
  file, instead of saying it is not in the index.
- `ripsem search -l --json` prints a JSON array of the file paths, as strings.
  `--help` now says so, and a test pins the output.
- The README has an environment variables table: `RIPSEM_HASH_ALL`,
  `RIPSEM_MODEL_DIR` and `RIPSEM_NO_GPU`, with defaults and effects. A test fails
  when the table and the variables the source reads differ.
- The README has a JSON output section with a table of every field that
  `search`, `search --count-by-file`, `similar` and `status` print with
  `--json`, and a test fails when a table and the output differ.
- `-h` prints the short summary of each command and `--help` adds an examples
  section, for every top-level command. The one-line summary of
  `ripsem similar` in the top-level help is short enough to read.
- The exit codes are written down in the README: 0 for a run, 1 for a failure
  while running (and for a `-q` search with no hit), 2 for a command line that
  is not accepted. The codes did not change.
- `ripsem search --since <rev>` outside a git repository says only that the
  directory is not in one. It used to repeat git's own `fatal:` line after it.
- `ripsem install opencode` is accepted as the README names it; `open-code`,
  the name the subcommand had, still works.
- The query is read from stdin with `ripsem search -`, or when `search` gets no
  words and stdin is not a terminal. One trailing line break is not part of it.
- A file that is not UTF-8 is read as Windows-1252, so `café` in a file saved in
  a Western code page is searchable by its word. A file that is mostly UTF-8
  with one stray byte keeps its characters, and only that byte becomes U+FFFD.
- UTF-16 without a byte order mark, as some Windows tools write `.ps1`, `.reg`
  and `.rc` files, is read as text instead of being skipped as binary.
- A C or C++ function is named by its declarator. A function that returns a
  named type was labelled after that type, as in `fn Point` for
  `Point make(int)`.
- `.rake`, `.gemspec`, `.pyw`, `.zsh`, `.ipp` and `.tpp` files are cut into
  declarations like the other languages they belong to, instead of into line
  windows.
- A minified or generated bundle, a file of at least 8 KiB whose lines average
  4 KiB or more, is left out of the index, as a binary file is.
- An `exclude` or `-g` glob that starts with `./` is anchored at the root, as
  a glob without it already was. Before this, `./vendor` matched nothing.
- A `model` in `config.toml` that the catalogue does not hold is refused when the
  config is read, and the message names the file and the key. Before, it was
  indexed under its own name at a width of 384.
- `ripsem status` says when the index was built, in a `built:` line.
- `ripsem index --dry-run` says why each file it reaches was left out. Under
  the list of files that would be indexed it prints a line such as `5 files
  seen, left out: 1 binary, 1 minified, 1 over max_file_kb, 1 excluded by
  pattern`, so a file missing from the list has a reason. A normal run and
  `status` are unchanged.
- In a build with the `hnsw` feature, an index of more than 500 000 chunks has
  its nearest-neighbour graph decoded by the first query that needs vectors,
  not by every search. On the hashing backend a query the words answer alone
  does not decode it. Measured on 766 767 chunks, a cold search went from a
  minimum of 2559 and 2332 ms to 1758 and 1775 ms.
- The chunking revision moves from 12 to 19. The first `ripsem index` after
  upgrading reads every file once, and reuses the stored vectors for chunks
  whose text did not change, so only the chunks that changed are embedded
  again.
- The MCP `search`, `find_similar` and `index_status` tools return their results
  as `structuredContent` and advertise an `outputSchema` to clients of MCP
  revision 2025-06-18 and later. Older revisions get the same text as before
  and no new fields.
- A piece of a line too long for one chunk is read only from a file inside the
  repository, and only when the file still matches its hash, as the other
  snippets are. An index that named a path outside the root could make a search
  show a stretch of that file.
- A `chunk_overlap` written in the config that is not below `chunk_lines` and
  `max_chunk_lines` is refused when the config is read. The walk stepped back
  one line at a time and joined a window for every line, so a config file in a
  repository could make indexing that file quadratic. An overlap left at its
  default is instead scaled down to half of a small window, so a window such as
  `max_chunk_lines = 5` still works.
- The MCP server refuses a message whose `jsonrpc` member is missing, not only
  one that names another version. JSON-RPC 2.0 requires it, and the server
  answered such a request as if it were valid.
- A `backend = "fastembed"` in `config.toml` in a build without the model
  runtime is reported with the config file's path, as the other config errors
  are, instead of the bare backend message.
- A nearest-neighbour graph in the index that a search cannot use is reported
  once, with the `ripsem index --force` fix, and no panic message is printed.
  Later queries in the same run go straight to the exact scan instead of
  trying the graph again.
- `ripsem search` no longer prints the old text of a file rewritten with the
  same size and modification time. Each hit's file is checked against the hash
  the index holds before the hit is shown. A file that differs is read again,
  and the search is answered once more from the index as it now stands. The MCP
  server leaves such hits out until a CLI search or `ripsem index --force` reads
  the file.
- `ripsem status --verify` reads every indexed file and lists the ones whose
  content no longer matches the index, so a rewrite that kept its size and
  modification time shows up. Plain `status` still judges the tree by stat, and
  the exit status is unchanged. With `--json` the list is `changed_on_disk` under
  `index`, and only when `--verify` is given.

## 0.3.0 (2026-11-15)

- A `ripsem index` that finds nothing to do, the update every `ripsem search`
  starts with, and `ripsem status` (which the MCP `index_status` tool shares)
  no longer read and hash every file. `index.bin` keeps each file's size and
  modification time, and a file that still has both is taken at the hash
  stored for it, the way git trusts its index. A binary or blank file is
  remembered too, until the chunk settings change. A no-op `index` takes
  about 359 ms instead of 465 ms, a `search` 368 ms instead of 483 ms and
  `status` 437 ms instead of 589 ms, on 19k files (86 MB, 141k chunks) with
  the hashing backend (medians of 12 interleaved runs), and the 86 MB the
  check read are no longer read. Results and scores are unchanged. The
  trade-off: a file rewritten with different contents, the same size and the
  same modification time is not seen as changed, by `search` or by `status`.
  Set `RIPSEM_HASH_ALL=1` for a run, or run `ripsem index --force`, to read
  every file. A file written in the last two seconds before a run, or dated in
  the future, is read again on the next one. An index without these stats
  reads every file once to store them.
- The hashing backend ranks by the words of the query alone. Its vectors only
  record which words occur, so they ranked almost at random and still got half
  the vote, which put the merged ranking below its own lexical arm. The
  lexical arm now decides, and the vectors only place records no word of the
  query matched, below all that one did. Scores keep their meaning, and
  nothing in an existing index changes. In the benchmark in `eval/` the region
  MRR@10 of `backend = "hash"`, averaged over the four projects, goes from
  0.152 to 0.322 on the hand-written queries (the lexical arm alone: 0.269)
  and from 0.271 to 0.369 on the automatic ones (lexical alone: 0.337); those
  numbers are for this change alone, on the chunking before the changes
  below, which bring the hashing backend to 0.326 and 0.349. The model
  backend is not affected.
- `jina-embeddings-v2-base-code` (Apache-2.0, 768 dimensions) is a model to
  choose with `ripsem model set`: the one model offered that was trained on
  code, 30 languages of it. It takes queries and code with no prefix. On the
  benchmark in `eval/` it beats the default on both query sets: region MRR@10
  of the merged ranking 0.464 against 0.425 on the 1,043 automatic queries and
  0.493 against 0.397 on the 100 hand-written ones (means over four projects,
  with the chunking and the embedded line of this release; pooled differences
  +0.043, 95% bootstrap interval +0.032 to +0.054, and +0.096, +0.040 to
  +0.158), and of the dense retriever alone 0.649 against 0.478 and 0.493
  against 0.297. It costs a 644 MB download against 128 MB, an index that takes
  about twice as long on a GPU (1.3 to 3 times over two runs on this machine,
  which was not equally quiet in both), 940 MB of memory while indexing on a
  GPU (default 460 MB) and 890 MB for a search (default 240 MB), which takes
  about 0.75 s at the median against 0.4 s. The default model does not change. Switching
  models embeds the whole index again, as for any model.
- A chunk is embedded with its path on a line above its code, so a question
  that names the module (`routing`, `session`) finds the vector of code that
  never says so itself. Only the embedding input changes: the snippet, the
  stored text and the keyword terms are what they were. On the benchmark in
  `eval/` (default model, four corpora) the dense retriever alone goes from
  0.261 to 0.305 region MRR@10 on the automatic queries and from 0.269 to
  0.300 on the hand-written ones, and the merged ranking from 0.369 to 0.391
  and from 0.383 to 0.414 (for this change alone, on the chunking before the
  changes below). Pooled over all queries the merged gain is +0.023
  (95% bootstrap interval +0.013 to +0.034) on the automatic set and +0.031
  (-0.004 to +0.073) on the hand-written one, whose 100 queries are too few to
  call it. Indexing takes a few percent longer (median of three cold builds per
  project on a GPU: 21.4 s against 20.7 s on axum, 101.7 s against 89.9 s on
  nest; 75 s against 69 s on a CPU, axum). After the upgrade `ripsem status` reports that the chunk settings
  differ from the index's, and the first search or `ripsem index` embeds every
  chunk again, as it does for a new chunking revision: about as long as a
  first index of that repository.
- Fewer records of one or two lines that are not answers. On the four projects
  of the benchmark in `eval/` the previous change left 912 of the 11,430
  top-ten places of the doc-comment and hand-written queries (8.0%, default
  model) to records of one or two lines, 29 of them the right place. By kind,
  of 10,231 such records: 5,234 were the doc-comment record of a declaration
  (an enum variant, a field, a constant), 2,551 were a single comment line,
  because a long comment above a declaration was cut line by line, 1,025 the
  few lines that open a block too long for one chunk (`describe('suite', () =>
  {`, a signature) or close one, 481 a constant, alias or type on one line, 359
  the tail of a split function, and 90 an import or `mod` line. A comment line
  is no longer taken for the lead of the comment below it, so a long comment is
  cut by size; the opening lines of a block too long for one chunk go into its
  first piece, and the closing lines into its last; a fragment of two lines or
  fewer between two declarations joins the one that follows it, or the one
  before it when only a comment cut off by a blank line is left; and a
  declaration of under three lines that is not a function no longer gets a
  record for its doc comment. A function of one or two lines keeps its record.
  Together with the previous change the projects hold 40,853 records instead of
  35,382 (+15%; the previous change alone gave 50,527), and their indexes are
  46.6 MB against 39.9 (51.7 without this change). Records of one or two lines
  fill 673 top-ten places (5.9%), 28 of them the right place. Region-level
  MRR@10 with the default model, with the path alone on the embedded line, is
  0.423 and 0.374 (0.423 and 0.388 before;
  the second difference is -0.015, 95% interval -0.040 to +0.007 over 100
  queries), and on the hashing backend 0.349 and 0.326 (0.352 and 0.320), so
  this is no gain in ranking, and the saving is the reason for it. Ranking
  the records that remain below all longer ones was tried and not kept: it
  changes the hand-written queries by +0.001 and costs the automatic ones
  0.008 (-0.013 to -0.003) with the default model. The chunk revision goes to
  11.
- The benchmark in `eval/` reports a tight level next to the region and file
  ones: a region hit that is at most three times as long as the answer, plus
  ten lines. Region level credits any chunk that holds the answer, which
  favours coarse cutting.
- The README states what was measured: a "How well it finds things" section
  with the benchmark's numbers for both models, the hashing backend and
  ripgrep, and what it does not show; the 86% of the retrieval-quality suite
  is said to be 73 file-level questions; the GPU is about three times faster
  than the CPU (axum: 17 s against 61 s, a mid-range GPU against a 6-core
  CPU), not four; and changing `chunk_lines`, `chunk_overlap` or
  `max_chunk_lines` cuts every file again but embeds only the chunks whose
  text changed (axum, `chunk_lines` 40 to 30: 50 of 4,213).
- A function or method is now a record of its own however small it is, where
  its neighbours used to share one chunk of up to 50 lines. A class, `impl`,
  trait or module is cut into its members: one record per member, and the lines
  from the container's first line to its first member, when there are more than
  two of them, as a record that opens it (two lines or fewer, such as
  `impl Road {`, open the first member's record instead). Declarations that are
  not functions (a constant, an alias, a signature without a body) stay grouped
  with their neighbours unless they take three lines or more, and a function
  inside a function stays inside it. A doc comment or decorator above a
  declaration is still the first lines of its record. The cause was dilution:
  in a sample of 40 misses, 25 on the doc-comment queries and 5 of 35 on the
  hand-written ones were a small function inside a much larger chunk. On the
  benchmark in `eval/` with the default model, region-level MRR@10 goes from
  0.391 to 0.423 on the doc-comment queries (recall@10 0.649 to 0.722; pooled
  difference +0.025, 95% interval +0.008 to +0.042) and from 0.414 to 0.388 on
  the hand-written ones (recall@10 0.690 to 0.650; -0.026, -0.076 to +0.025:
  100 queries cannot tell). File-level MRR@10 goes from 0.689 to 0.703 and from
  0.616 to 0.585. On the hashing backend region MRR@10 goes from 0.369 to 0.352
  (-0.024, -0.039 to -0.009) and from 0.322 to 0.320, and the file level stays
  at 0.654 on the first set. Region level counts any chunk that holds the
  answer, so it also credited the large chunk around a small answer; counting
  only hits at most three times as long as the answer plus ten lines (the
  tight level), the default model goes from 0.309 to 0.418 and from 0.396 to
  0.388, and the hashing backend from 0.282 to 0.344 and from 0.305 to 0.320.
  The `nest` project, whose answers are often accessors of two or three lines,
  loses at region level on the doc-comment queries (hashing backend 0.231 to
  0.168, default model 0.254 to 0.227), is level at file level (0.477 to 0.476,
  0.513 to 0.504) and gains at tight level (0.144 to 0.157 and 0.189 to
  0.227). The four projects hold 50,527 records instead of 35,382 (+43%), and
  their indexes are 30% larger. The chunk revision goes to 10. The numbers of this
  and of the next two changes are each measured with the path alone on the
  embedded line. All three together, against the cutting before them and with
  the default model: clearly better on the doc-comment queries (region MRR@10
  0.391 to 0.425, +0.025, 95% interval +0.008 to +0.042), level within noise on
  the hand-written ones (0.414 to 0.397, -0.018, -0.064 to +0.031), and hits
  much closer to the size of the answer (tight level 0.309 to 0.420 and 0.396
  to 0.395); the hashing backend is slightly lower at region level on the
  doc-comment queries (0.369 to 0.349, -0.027, -0.042 to -0.011) and the same at
  file level (0.654 to 0.652), because a large chunk counted as a hit for every
  function in it and the smaller records no longer do (tight level 0.282 to
  0.341).
- The line above a chunk that the model reads now also names the declaration
  the chunk is cut from, `src/io.ts: fn IoAdapter::mapPayload`, where it was
  the path alone (a chunk that declares nothing keeps the path alone). A method
  cut out of its class says little of the class, and a description of it names
  the class. Only the embedding input changes: the snippet, the stored text and
  the keyword terms are what they were, and the hashing backend, which ranks by
  words, does not change. On the benchmark in `eval/` with the default model
  and the chunking above, region-level MRR@10 goes from 0.374 to 0.397 on the
  hand-written queries (+0.023, 95% interval -0.018 to +0.062) and from 0.423 to
  0.425 on the doc-comment ones (+0.001, -0.006 to +0.007); file-level from
  0.567 to 0.587 and from 0.703 to 0.703. Neither interval excludes zero; the
  line costs a few tokens per chunk and it is kept for what it restores, a
  method's class, and not for what the numbers can tell. The chunk revision goes to 11, so
  existing indexes are embedded again.
- `ripsem search` takes `-e`/`--regex` and the MCP `search` tool a `regex`
  argument, to keep only the hits whose code matches a regular expression:
  the place that does one thing and also mentions a name. The pattern is
  matched against the whole chunk, `(?i)` ignores case, and it goes with the
  language, glob and path filters, `min_score` and paging. Chunk text is read
  from the files, not held in the index, so the pattern is tried on the 200
  best-ranked places, or eight times the page's end when that is more. A
  pattern that does not parse, or compiles to more than 1 MiB, is an error:
  an `isError` result over MCP, a one-line message and a non-zero exit on the
  command line. `regex` is now a direct dependency; it was already in the
  tree through tree-sitter and tokenizers.
- `ripsem search` takes `--offset` and the MCP `search` tool an `offset`, to
  read the next page of a ranking instead of raising the limit and reading
  everything again. The offset counts after the language, glob and path
  filters and `min_score`. When more results follow, a text result ends with
  `more results below this; pass --offset 5 to see them` (`offset=5` over
  MCP); `--json` prints the page as the same array of hits as before. An
  offset past the last result answers `no further matches` and is not an
  error. A search without an offset prints what it did before, plus that line.
- The MCP `search` and `index_status` tools carry a title and the standard
  annotations: read-only, not destructive, idempotent, not open-world. A
  client that asks the user before every call to a tool it knows nothing
  about can now run them without asking. The fields are hints that a client
  of any protocol revision may ignore.
- On Windows, a glob written with backslashes in `-g`/`--glob` or the MCP
  `glob` argument, such as `-g '!vendor\'`, matches as it does with slashes.
  The backslash was read as an escape, so `vendor\` was refused as an invalid
  glob and `src\*.rs` matched nothing.
- The MCP `search` tool states its default `limit` (5) in the input schema as
  `default`, where a client that fills in a form from the schema reads it,
  as well as in the description.
- An MCP `search` whose hits were all dropped by `min_score` now says so and
  how many there were, instead of answering "No matches.", which an agent
  reads as the code not existing.
- An MCP server started in a directory `ripsem init` has set up, with no index
  yet, answers a search that comes in before the first index is built with
  "the index is being built in the background" instead of telling the agent
  to run `ripsem index`, which the server is already doing.
- The MCP server has an `index_status` tool, which takes no arguments and
  returns what `ripsem status --json` prints, plus `updating` for whether the
  server is indexing right now. An agent that finds nothing it expects can see
  whether the index exists, how many files it holds and how many have changed
  since it was built.
- The index is read faster and takes less memory. A record no longer owns five
  allocations of its own: `index.bin` stores one column per field, and loading
  hands every record a range of a few shared buffers. Reading the index takes
  about 210 ms instead of 310 ms, a `ripsem index` that finds nothing to do
  about 620 ms instead of 770 ms and a `ripsem search` about 690 ms instead of
  790 ms, and a search peaks at 617 MB instead of 776 MB, on 17k files
  (169 MB, 260k chunks) with the hashing backend. The file is 3 % smaller.
  Results and scores are unchanged. An index from the previous version is
  read as it is and rewritten in the new layout by the next save, so nothing
  is embedded again.
- A `ripsem index` that finds nothing to do, and the update every `ripsem
  search` starts with, return the index as it was read instead of taking it
  apart by file and putting it back together: about 860 ms instead of
  1 020 ms for `index` and 935 ms instead of 1 060 ms for `search` on 17k
  files (169 MB, 250k chunks) with the hashing backend.
- `ripsem search` takes `--lang` to keep only hits in files of a language,
  by name or extension (`--lang rust`, `--lang toml`), and `-g`/`--glob` to
  keep only hits whose path matches a glob, where a leading `!` leaves paths
  out (`-g '!vendor/'`). The MCP `search` tool takes the same as `lang` and
  `glob`. Both are applied before the ranking is cut, so `-k 10 --lang rust`
  returns ten Rust hits when the index has them.
- Markdown is cut at its headings instead of in 40-line windows. A section runs
  from its heading to the next one, so a hit starts at the heading that says
  what the text is about, a fenced code block is not cut in half, and a section
  too long for one chunk is cut at blank lines. Each chunk is named after its
  heading, as `heading Install`. Files with no heading are cut in windows as
  before. An index built by an earlier version is cut again on the next
  `ripsem index`.
- A `ripsem index` that finds nothing to do, and the update every `ripsem
  search` starts with, take about 600 ms instead of 1 050 ms on 13.8k files
  (169 MB, 211k chunks) with the hashing backend. The size of a file comes
  from the directory listing, each file is read once to check that it is text
  and to hash it, the old index is decoded while the tree is walked, the
  index is left to the exit instead of being freed, and the terms of a chunk
  are lowered and split without allocating for plain ASCII. Indexes are
  unchanged.
- `ripsem mcp` keeps watching for changes when the first index it builds
  fails, such as when a virus scanner holds the index file open. It stopped
  for the rest of the session, which went on answering from an index that was
  missing or out of date. `ripsem watch` still exits on that error.
- A file saved as UTF-32 with a byte order mark is read as text. It was
  taken for UTF-16, so every character was followed by a NUL and nothing in
  it could be found. Run `ripsem index --force` to read such a file again.
- `ripsem install codex` adds the server to `.codex/config.toml` for Codex CLI,
  keeping the rest of that file, and the note on when to use it to
  `AGENTS.md`. Codex reads a project's config only when the project is
  trusted.
- `ripsem install opencode` adds the server to `opencode.json` for OpenCode,
  keeping the other settings there, and the note on when to use it to
  `AGENTS.md`.
- `ripsem install gemini` adds the server to `.gemini/settings.json` for
  Gemini CLI, keeping the other settings there, and the note on when to use
  it to `GEMINI.md`.
- `ripsem install vscode` adds the server to `.vscode/mcp.json` for GitHub
  Copilot in VS Code and the note on when to use it to
  `.github/copilot-instructions.md`.
- A hit printed in a terminal shows the lines that name the query's words
  when they come after its first three lines. It always showed the first
  three, often a signature or a doc comment above the code that matched.
- A hit below the first three, whose snippet is 400 bytes of its code, starts
  that snippet where the query's words are when they come later in the
  chunk. A long function matched near its end showed only its start.
- A hit in a piece of a line too long for one chunk, such as a minified
  bundle, shows about 400 bytes around the query's words instead of the first
  400 bytes of the piece.

## 0.2.0 (2026-11-01)

- A doc comment or attribute stays in the chunk of the declaration below it.
  Where a chunk filled up between the two, the comment went to the end of the
  chunk before, so a hit on `measure_noise_floor` ended with the doc comment of
  the next method and the method's own chunk started without it. An index
  built by an earlier version is cut again on the next `ripsem index`.
- The model runtime is fastembed 7.5 on ONNX Runtime 1.31 (ort 2.0.0-rc.15).
  Building from source needs Rust 1.92 or newer, up from 1.90.
- An `exclude` pattern written with backslashes on Windows, such as
  `vendor\third_party`, matches that directory. The backslash was read as an
  escape, so the pattern matched nothing.
- A hit inside a line longer than 2 KB shows the piece that matched. It showed
  the start of the line, which is not where the match is.
- A line longer than 2 KB, as in a minified bundle or a one-line JSON file, is
  cut into pieces that each get their own chunk and embedding. Only the
  first 2 KB of such a file could be matched by meaning, and a hit showed
  the start of the line rather than the match.
- A UTF-8 byte order mark at the start of a file, as Windows editors write it,
  is no longer part of the first line of the indexed text, and a file of
  nothing but the mark is skipped as blank.
- A stretch of a source file the parser could not make sense of is cut into
  chunks like any other text. Lines after an error were left out of the index
  and could not be found.
- A `chunk_lines`, `max_chunk_lines` or `max_file_kb` of 0 in `config.toml` is
  an error. `max_file_kb = 0` indexed nothing and said nothing.
- An `exclude` pattern that starts with `!` is an error that points to
  `.ripsemignore`, where a negation works. It used to have no effect.
- The MCP server answers a request whose `id` is not a string or an integer,
  or whose `jsonrpc` is not `"2.0"`, with an invalid-request error.
- A failed write of the index removes its temporary file.
- `install.sh` with a relative `RIPSEM_INSTALL_DIR`, such as `bin`, installs
  there instead of into its temporary directory, which it then deleted while
  reporting `installed ripsem v0.1.2 to bin/ripsem`.
- The first `ripsem search` after `ripsem init` builds the index, as it does
  in a git repository, instead of answering "no index yet".
- `ripsem watch` and the MCP server reindex when `.ripsem/config.toml`
  changes. A new `exclude`, `max_file_kb` or `skip_generated` took effect
  only once some other file changed.
- `ripsem search` takes a query of several words without quotes:
  `ripsem search where is auth set up` was refused with "unexpected
  argument 'is' found".
- `search --in` reads a relative path from the current directory, as the
  shell does. Run from `src`, `--in auth` was read from the repository root
  and answered "nothing is indexed under 'auth'", and `--in .` searched the
  whole repository; they now mean `src/auth` and `src`.
- `ripsem index --dry-run` leaves out files with nothing but whitespace in
  them, which the index never takes in, and the file counts of `ripsem index`
  and `ripsem watch` agree with `ripsem status`: a repository with one blank
  file read `26 files: 0 changed, 25 unchanged` while the index held 25.
- The model that answers a search skips packing its weights for repeated runs,
  which one short query never earns back: a search took about 37 ms less
  (586 ms to 549 ms median over 25 searches, with the machine busy). The
  ranking is the same and scores differ by less than 1e-6.
- `RIPSEM_MODEL_DIR` sets where the embedding model is kept, on every system.
  When the model cannot be loaded, the error names it, the directory it was
  looked for in and `ripsem model backend hash` as the way to search without it.
- On Windows, `ripsem watch` and the MCP server reindex once for a change instead
  of twice: the late notice that the parent directory was modified no longer
  counts as a change.
- `ripsem install` adds its entry to `.mcp.json` or `.cursor/mcp.json` as text,
  so the other servers keep their order, indentation and line endings instead
  of being rewritten with sorted keys.
- On Windows, `--in` and the MCP `path` argument ignore the case of ASCII letters,
  as the filesystem does: `--in SRC` finds what is under `src`.
- `--path` naming a file is an error instead of treating the file as the
  project directory.
- `ripsem search` refuses `-k 0` and a `--min-score` outside 0 to 1 with an error,
  as the MCP tool already does, instead of answering "no matches".
- Output piped into a program that stops reading, such as `ripsem search | head`,
  ends quietly instead of panicking with "failed printing to stdout".
- Releases include a Linux build for 64-bit Arm (`aarch64-unknown-linux-gnu`),
  and `install.sh` installs it.
- A search no longer reads a file outside the repository when the index on
  disk names one. A repository can ship its own `.ripsem` index, and a record
  pointing at `../` or an absolute path was re-read for its snippet.
- `ripsem index` cuts files into chunks on every core instead of one. A first
  index of 10 300 files (137 MB, 147 000 chunks) took 12.5 s instead of 52 s on
  the hashing backend, and the index file is byte for byte the same.
- The walk over the tree runs on several threads, and files are indexed in path
  order. On 10 300 files it took 0.4 s instead of 1.2 s, which every `ripsem
  search` and `ripsem index` pays before anything else.
- `ripsem search` searches the index its update ends with instead of reading
  and decoding the file once more, about 1 ms per MB of index saved.
- The build leaves out fastembed's image models, which ripsem never used:
  71 crates fewer to compile, among them the image, AVIF and EXR codecs.
- `ripsem search` updates the index before searching, so an edit made since
  the last `ripsem index` is found where it is now. When nothing changed this
  costs a walk of the tree, about 15 ms on a repository of 700 files.
- The first `ripsem search` in a git repository builds the index instead of
  asking for `ripsem index` first.
- On Windows, indexing 256 chunks or more runs on the GPU through DirectML:
  a first index of 5 000 chunks took 45 s instead of 173 s, and used 29 s of
  CPU instead of 1 060 s. Queries and small updates stay on the CPU, where the
  model starts faster. `RIPSEM_NO_GPU=1` keeps everything on the CPU.
- `ripsem search` no longer crashes on its way out after an error, such as a
  scope with nothing indexed under it, while the model was still loading.
- `install.sh` and `install.ps1` install the latest release with one command,
  after checking it against the release's checksums.
- A search for a name lands on its declaration: typed as code or spelled out in
  words, the name puts the chunk that declares it above the chunks that only
  use it, and the hit reports that declaration with its own lines, label and
  snippet, even when it shares a chunk with its neighbours.
- Tests rank below the code they test, unless the query asks for tests.
- A score is measured from the index's noise floor, how closely text about
  anything but code matches it, so text unrelated to the repository scores
  near 0. Scores fall with rank, and `--min-score` and `min_score` keep the
  top of the ranking.
- The first three hits carry their code, up to 40 lines, and `search` prints
  whole snippets when its output goes to another program, so an agent reads
  the answer without opening the file.
- An edit embeds only the chunks whose text changed, not its whole file, in
  `ripsem index`, `ripsem watch` and the MCP server.
- `ripsem index` shows the chunks embedded so far and the time left. Output
  that is not a terminal gets a progress line every ten seconds.
- The MCP server sends instructions that tell the agent when to search, which
  reach the model in clients that load tool descriptions on demand, such as
  Claude Code.
- A server started outside a project, as a shared backend or a desktop client
  starts it, follows the client's workspace roots to the project.
- The MCP `search` tool answers arguments outside its schema with a tool error
  that names what is expected: `limit` runs from 1 to 50 and `min_score` from
  0 to 1.
- Releases list the server in the MCP Registry as
  `io.github.Sadykhzadeh/ripsem`.
- The index format changed. The first `ripsem index` after upgrading, or the
  MCP server on its first start, rebuilds it. A later change to how files are
  cut keeps the vector of every chunk whose text stays the same.

## 0.1.2 (2026-10-17)

- ripsem is on npm: `npm install -g ripsem` or `npx ripsem` runs the prebuilt
  binary for Linux x64, macOS on Apple silicon and Windows x64.

## 0.1.1 (2026-10-17)

- `cargo install ripsem` builds with the embedding runtime and tree-sitter,
  which are default features now. `--no-default-features` gives the
  lightweight build on the hashing backend.

## 0.1.0 (2026-10-17)

First public release.

- Hybrid search: BM25 over code-aware tokens merged with vector similarity
  from a local embedding model, so an identifier and a plain description of
  behaviour both find the right place. A chunk holding every term of the
  query ranks first even in a file with no declarations, such as a CI
  workflow or a config file.
- With the `treesitter` feature, chunks follow function and type boundaries in
  17 languages and carry the declaration's name, including JavaScript and
  TypeScript functions bound to a variable or class field. Doc comments become
  records of their own.
- `ripsem mcp` serves a single `search` tool over stdio and keeps the index
  current while it runs, also across a rebuild for another model. `ripsem install
  claude-code` and `ripsem install cursor` register it and add a note that tells
  the agent when to use it.
- `ripsem status` reports index size, model, backend and drift from the tree,
  as text or JSON (`ripsem/status/v1`).
- `ripsem watch` keeps the index in sync as files change, under the config as
  it is at each change.
- `ripsem completions <shell>` prints completion scripts for bash, zsh, fish,
  PowerShell and elvish.
- The index lives in `.ripsem/index.bin`, versioned and stored with bitcode. An
  index from another version, built by another backend or chunked with other
  settings is rebuilt by `ripsem index` instead of being misread or reused.
  `.ripsem/.gitignore` keeps it out of git.
- Release binaries for Linux x86_64 (glibc 2.35 or newer), macOS arm64 and
  Windows x86_64.
