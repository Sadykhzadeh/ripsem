use std::io::{BufRead, Write};
use std::path::{Component, Path, PathBuf, Prefix};

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use crate::config::Config;
use crate::pipeline;
use crate::scope::Scope;

/// Protocol revisions this server speaks, newest first. Between them they
/// change transports, authorization and client features, and add optional
/// tool fields (structured output, titles, annotations, icons). Icons stay out.
/// Structured output goes to the revisions that define it, see
/// [`STRUCTURED_OUTPUT`].
/// A title and annotations are sent, because a client that is told nothing
/// about a tool asks the user before every call. They sit in fields a client
/// of the 2024-11-05 revision does not know and ignores, and nothing in the
/// tool depends on a client reading them. The one difference that reaches a
/// stdio server is that 2025-03-26 lets the client send JSON-RPC batches,
/// which [`reply`] accepts under any revision.
///
/// 2026-07-28 drops `initialize` for per-request metadata. A client of that
/// revision probes with `server/discover` first, and the method-not-found
/// answer tells it to fall back to `initialize`.
const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// The first revision with `outputSchema` and `structuredContent`. Older
/// revisions never see either.
const STRUCTURED_OUTPUT: &str = "2025-06-18";

/// What an agent is told about the `search` tool, so it reaches for it before
/// guessing names with grep. Sent as the server instructions, which reach the
/// model even from a client that loads tool descriptions only on demand, and
/// written by `ripsem install` to CLAUDE.md or a Cursor rule.
pub(crate) const INSTRUCTIONS: &str =
    "This repository is indexed by ripsem. To find where something is
implemented, call the `search` tool of the `ripsem` MCP server first, with an
identifier, an error message or a plain description of the behaviour. Each hit
names a file and a line range; read those lines rather than the whole file. Use
grep when every occurrence of a string is needed. To see who calls a function, or
what a function calls, use the `find_callers` and `find_callees` tools rather than
grepping for its name; `depth` on `find_callers` goes up to the callers of the callers.";

/// The note as earlier versions wrote it, so an upgrade replaces one it wrote
/// rather than leaving words that no longer describe the server. Every release
/// up to 0.4.0 wrote the same text, so one entry covers them all.
pub(crate) const OLDER_INSTRUCTIONS: [&str; 1] = [
    "This repository is indexed by ripsem. To find where something is
implemented, call the `search` tool of the `ripsem` MCP server first, with an
identifier, an error message or a plain description of the behaviour. Each hit
names a file and a line range; read those lines rather than the whole file. Use
grep when every occurrence of a string is needed.",
];

/// A directory with a `.ripsem` data directory has opted in, through `ripsem
/// init`, `index` or `install`, and its index is kept current while the server
/// runs. Anywhere else, such as a home directory a client happened to start
/// in, nothing is indexed behind the user's back.
///
/// A server given no `--path` and started outside an index follows the
/// client's workspace roots instead. It moves to the project the first root is
/// in, and again whenever the roots change, until it reaches a project with a
/// `.ripsem` directory, where it stays and keeps the index current.
pub fn serve(config: Config, explicit: bool) -> Result<()> {
    serve_on(
        config,
        explicit,
        crate::watch::spawn,
        std::io::stdin().lock(),
        std::io::stdout().lock(),
    )
}

fn serve_on(
    mut config: Config,
    explicit: bool,
    watch: impl Fn(Config),
    mut reader: impl BufRead,
    mut writer: impl Write,
) -> Result<()> {
    let mut watched = None;
    let watching = keep_current(&config, &mut watched, &watch);
    let mut roots = Roots {
        follow: !explicit && !watching,
        ..Default::default()
    };
    let mut session = None;
    let mut tried = None;
    let mut revision = PROTOCOL_VERSIONS[0];

    let mut line = Vec::new();
    while let Some(cut) = read_request(&mut reader, &mut line, MAX_REQUEST_BYTES)? {
        if cut {
            let message = format!(
                "request is larger than {} MiB",
                MAX_REQUEST_BYTES / (1024 * 1024)
            );
            let refused = error(Value::Null, -32600, &message);
            writeln!(writer, "{}", serde_json::to_string(&refused)?)?;
            writer.flush()?;
            continue;
        }
        // Bytes that are not UTF-8 make a line that does not parse, not a
        // reason to stop serving.
        let text = String::from_utf8_lossy(&line);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut ask = None;
        let mut response = match serde_json::from_str::<Value>(trimmed) {
            Ok(request) => {
                let messages = match &request {
                    Value::Array(batch) => batch.iter().collect(),
                    message => vec![message],
                };
                for message in messages {
                    ask = roots.ask(message).or(ask);
                    let Some(dir) = roots.project(message) else {
                        continue;
                    };
                    if dir != config.root
                        && let Ok(fresh) = Config::load_again(&dir, &config)
                    {
                        config = fresh;
                        session = None;
                        tried = None;
                    }
                }
                // `ripsem index` or `ripsem init` may have been run beside the
                // server since the last message, here or in a root the client
                // has just named.
                if keep_current(&config, &mut watched, &watch) {
                    roots.follow = false;
                }
                hold_the_index(&mut session, &mut tried, &mut config);
                reply(&config, session.as_ref(), &request)
            }
            Err(_) => Some(error(Value::Null, -32700, "parse error")),
        };
        if let Some(agreed) = response
            .as_ref()
            .and_then(|r| r.pointer("/result/protocolVersion"))
            .and_then(Value::as_str)
        {
            revision = negotiate(Some(agreed));
        }
        if let Some(message) = response.as_mut() {
            fit_revision(revision, message);
        }
        for message in response.into_iter().chain(ask) {
            writeln!(writer, "{}", serde_json::to_string(&message)?)?;
            writer.flush()?;
        }
    }
    Ok(())
}

/// The largest request line the server reads. A search is a short question, so
/// anything longer is a mistake or a flood, and holding it whole would let one
/// line take as much memory as the client cares to send.
const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;

/// Reads one line into `line`, keeping at most `limit` bytes of it. The rest of
/// a longer line is read and dropped, so the line after it still starts where
/// it should. `None` is the end of the input; otherwise the flag says whether
/// the line was cut short.
fn read_request(
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<Option<bool>> {
    line.clear();
    let mut cut = false;
    let mut any = false;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok(any.then_some(cut));
        }
        any = true;
        let (taken, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (i + 1, true),
            None => (buf.len(), false),
        };
        // The line break is not part of what the limit counts.
        let content = if done { taken - 1 } else { taken };
        let room = limit - line.len();
        if content > room {
            line.extend_from_slice(&buf[..room]);
            cut = true;
        } else {
            line.extend_from_slice(&buf[..taken]);
        }
        reader.consume(taken);
        if done {
            return Ok(Some(cut));
        }
    }
}

/// The client's workspace roots, for a server that follows them. A client
/// that offers them in `initialize` is asked once it is initialized and again
/// on each change, and only the answer to the latest question counts.
#[derive(Default)]
struct Roots {
    follow: bool,
    offered: bool,
    asked: u64,
}

impl Roots {
    /// The `roots/list` request this message calls for.
    fn ask(&mut self, message: &Value) -> Option<Value> {
        match message.get("method").and_then(Value::as_str)? {
            "initialize" => {
                self.offered = message
                    .get("params")
                    .and_then(|p| p.get("capabilities"))
                    .and_then(|c| c.get("roots"))
                    .is_some_and(|r| !r.is_null());
                None
            }
            "notifications/initialized" | "notifications/roots/list_changed"
                if self.follow && self.offered =>
            {
                self.asked += 1;
                Some(json!({ "jsonrpc": "2.0", "id": self.asked, "method": "roots/list" }))
            }
            _ => None,
        }
    }

    /// The project the first local root is in, from the answer to the latest
    /// `roots/list`: the nearest directory at or above it with a `.ripsem`
    /// directory, or the root itself.
    fn project(&self, message: &Value) -> Option<PathBuf> {
        let ours = self.follow && self.asked > 0 && message.get("method").is_none();
        if !ours || *message.get("id")? != self.asked {
            return None;
        }
        let dir = message
            .get("result")?
            .get("roots")?
            .as_array()?
            .iter()
            .filter_map(|root| file_uri_path(root.get("uri")?.as_str()?))
            .find_map(|path| {
                path.canonicalize()
                    .ok()
                    .filter(|p| p.is_dir() && !is_network(p))
            })?;
        Some(Config::find_root(&dir))
    }
}

/// The local path a `file://` URI names, percent-decoded, with the slash in
/// front of a Windows drive dropped. A URI with a host other than `localhost`
/// names a network share and is not followed.
fn file_uri_path(uri: &str) -> Option<PathBuf> {
    let rest = uri
        .get(..7)
        .filter(|scheme| scheme.eq_ignore_ascii_case("file://"))
        .map(|_| &uri[7..])?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    let mut bytes = Vec::with_capacity(rest.len());
    let mut raw = rest.bytes();
    while let Some(b) = raw.next() {
        if b == b'%' {
            let hex = [raw.next()?, raw.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(b);
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    let drive = matches!(path.as_bytes(), [b'/', letter, b':', ..] if letter.is_ascii_alphabetic());
    let path = PathBuf::from(if cfg!(windows) && drive {
        &path[1..]
    } else {
        &path
    });
    (!is_network(&path)).then_some(path)
}

/// Starts keeping the index of `config`'s project current, and says whether it
/// did. `watched` is the project this server already keeps current, so no
/// directory gets a second watcher. A directory without a `.ripsem` data
/// directory has not opted in and is left alone; the check is made again at
/// every message, because the project may be indexed while the server runs.
fn keep_current(config: &Config, watched: &mut Option<PathBuf>, watch: &impl Fn(Config)) -> bool {
    if watched.as_deref() == Some(config.root.as_path()) || !config.data_dir().is_dir() {
        return false;
    }
    *watched = Some(config.root.clone());
    watch(config.clone());
    true
}

/// Keeps one searcher open across requests, taking it as soon as an index
/// exists. The server often starts before the first `ripsem index` finishes;
/// once it has the index it only re-reads the file when it changes.
///
/// `tried` holds the mtimes of the index and the config at the last attempt.
/// Opening decodes the whole file and can fail for a lasting reason (another
/// model, an older format), so a retry waits for either to change.
///
/// The watch reads the config again before each update, so an edit of it applies
/// to the tools too: one that kept an old `exclude` would put a file back into
/// the index. The model and backend stay those of the held index.
///
/// `ripsem model` followed by `ripsem index` rebuilds the index for
/// another model while the server runs. The held index cannot take it, so the
/// configuration is read again, and when it names another model or backend the
/// server opens the new index under it.
fn hold_the_index(
    session: &mut Option<pipeline::Searcher>,
    tried: &mut Option<[Option<std::time::SystemTime>; 2]>,
    config: &mut Config,
) {
    let mtime = |path: PathBuf| std::fs::metadata(path).and_then(|m| m.modified()).ok();
    if let Some(searcher) = session {
        let edited = mtime(config.config_path());
        if let Some(stamps) = tried
            && stamps[1] != edited
            && let Ok(fresh) = Config::load_again(&config.root, config)
        {
            stamps[1] = edited;
            *config = Config {
                backend: config.backend,
                model: std::mem::take(&mut config.model),
                ..fresh
            };
        }
        if searcher.refresh().is_ok() {
            return;
        }
        match Config::load_again(&config.root, config) {
            Ok(fresh) if fresh.backend != config.backend || fresh.model != config.model => {
                *config = fresh;
                *session = None;
                *tried = None;
            }
            _ => return,
        }
    }
    let stamps = [mtime(config.index_path()), mtime(config.config_path())];
    if stamps[0].is_none() || Some(stamps) == *tried {
        return;
    }
    *tried = Some(stamps);
    if let Ok(fresh) = Config::load_again(&config.root, config) {
        *config = fresh;
    }
    *session = pipeline::open(config).ok();
    // The agent usually pauses between the handshake and its first search.
    if let Some(searcher) = session {
        searcher.warm();
    }
}

/// Answers one line: a request, a notification, or a batch of them. A batch is
/// answered with an array of the responses its requests produce, and with
/// nothing when it held only notifications.
fn reply(config: &Config, session: Option<&pipeline::Searcher>, message: &Value) -> Option<Value> {
    match message {
        Value::Array(batch) if batch.is_empty() => Some(error(Value::Null, -32600, "empty batch")),
        Value::Array(batch) => {
            let responses: Vec<Value> = batch
                .iter()
                .filter_map(|request| handle(config, session, request))
                .collect();
            (!responses.is_empty()).then_some(Value::Array(responses))
        }
        request => handle(config, session, request),
    }
}

/// Takes out what the negotiated revision predates: `outputSchema` on a tool
/// and `structuredContent` on a result, both added in 2025-06-18.
fn fit_revision(revision: &str, message: &mut Value) {
    if revision >= STRUCTURED_OUTPUT {
        return;
    }
    if let Value::Array(batch) = message {
        for item in batch {
            fit_revision(revision, item);
        }
        return;
    }
    if let Some(tools) = message
        .pointer_mut("/result/tools")
        .and_then(Value::as_array_mut)
    {
        for tool in tools {
            if let Some(tool) = tool.as_object_mut() {
                tool.remove("outputSchema");
            }
        }
    }
    if let Some(result) = message.get_mut("result").and_then(Value::as_object_mut) {
        result.remove("structuredContent");
    }
}

/// The client's revision when this server speaks it. Otherwise the newest one,
/// which the client either accepts or disconnects on.
fn negotiate(requested: Option<&str>) -> &'static str {
    PROTOCOL_VERSIONS
        .into_iter()
        .find(|&version| Some(version) == requested)
        .unwrap_or(PROTOCOL_VERSIONS[0])
}

/// A message without a method is a response, which [`Roots`] takes, or
/// malformed. A malformed one is answered as an invalid request rather than
/// left for the client to wait on.
fn handle(config: &Config, session: Option<&pipeline::Searcher>, request: &Value) -> Option<Value> {
    let id = request.get("id").cloned();
    let Some(method) = request.get("method").and_then(Value::as_str) else {
        let response = request.get("result").is_some() || request.get("error").is_some();
        return (!response).then(|| error(id.unwrap_or(Value::Null), -32600, "invalid request"));
    };
    if !id
        .as_ref()
        .is_none_or(|id| id.is_string() || id.is_i64() || id.is_u64())
    {
        return Some(error(Value::Null, -32600, "invalid request"));
    }
    if request.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(error(id.unwrap_or(Value::Null), -32600, "invalid request"));
    }

    match method {
        "initialize" => Some(ok(
            id?,
            json!({
                "protocolVersion": negotiate(
                    request
                        .get("params")
                        .and_then(|p| p.get("protocolVersion"))
                        .and_then(Value::as_str)
                ),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "ripsem", "version": env!("CARGO_PKG_VERSION") },
                "instructions": INSTRUCTIONS.replace('\n', " ")
            }),
        )),
        "tools/list" => Some(ok(
            id?,
            json!({ "tools": [tool_schema(), similar_schema(), outline_schema(), symbol_schema(), status_schema(), callers_schema(), callees_schema()] }),
        )),
        "tools/call" => Some(handle_call(config, session, id?, request)),
        "ping" => Some(ok(id?, json!({}))),
        _ if id.is_some() => Some(error(id.unwrap(), -32601, "method not found")),
        _ => None,
    }
}

/// Hints for a client that a tool changes nothing the user owns. `search`
/// refreshes ripsem's own index cache under `.ripsem/` before it answers,
/// which is the tool's cache and not the user's files.
fn read_only(title: &str) -> Value {
    json!({
        "title": title,
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    })
}

fn tool_schema() -> Value {
    json!({
        "name": "search",
        "title": "Search the code",
        "annotations": read_only("Search the code"),
        "outputSchema": hits_schema(),
        "description": "Find code in this repository. Handles both exact terms (identifiers, error strings, constants) and plain-language descriptions of behaviour in the same call, and returns ranked snippets with file paths and line ranges. Prefer this over grepping and reading whole files: it costs one call instead of guessing at the author's wording. To find the other places that do what one hit does, call `find_similar` on that hit instead.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "What you are looking for: an identifier, an error message, or a description of the behaviour." },
                "path": { "type": ["string", "array"], "items": { "type": "string" }, "description": "Optional subdirectory (relative to the repo) to limit results to, e.g. 'src/embed'; a list keeps results under any of them." },
                "lang": { "type": ["string", "array"], "items": { "type": "string" }, "description": "Only files of these languages or extensions, e.g. 'rust' or ['py', 'ts']; a '!' before a name leaves it out, e.g. '!json'. A file is matched by its name, so a script with no extension is not taken by 'bash'." },
                "glob": { "type": ["string", "array"], "items": { "type": "string" }, "description": "Only paths matching these globs; a leading ! excludes, e.g. ['*.rs', '!*_test.rs']." },
                "regex": { "type": "string", "description": format!("Only hits whose code matches this regular expression (Rust regex syntax, matched against the whole chunk, so `(?i)` makes it case-insensitive), for \"the place that does X and mentions foo\". Looked for among the {} best-ranked places (more for a page that reaches further), so it narrows the answer rather than searching for the pattern; use grep when every occurrence is needed.", pipeline::TEXT_DEPTH) },
                "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "default": DEFAULT_LIMIT, "description": format!("Maximum number of results (default {DEFAULT_LIMIT}, at most {MAX_LIMIT}).") },
                "offset": { "type": "integer", "minimum": 0, "default": 0, "description": "Results to skip, taken from the ranking after every filter, to read the next page: when more follow, the result ends with the offset to pass. Default 0." },
                "min_score": { "type": "number", "minimum": 0, "maximum": 1, "description": "Drop hits scoring below this (0–1). 0 is no closer than unrelated text in this repository, 1 is every query term found literally; scores fall with rank, so this keeps the top results. Default: no filter." },
                "since": { "type": "string", "description": "Only hits in files that differ from this git revision, as the working tree has them: committed, staged and unstaged changes and untracked files. Use 'main' to review a branch. Needs a git repository." }
            },
            "required": ["query"],
            "additionalProperties": false
        }
    })
}

/// The shape of the hits a search or a similarity query returns as structured
/// content.
fn hits_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "hits": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "start_line": { "type": "integer", "minimum": 1 },
                        "end_line": { "type": "integer", "minimum": 1 },
                        "score": { "type": "number" },
                        "symbol": {
                            "type": ["string", "null"],
                            "description": "The declaration's kind and name as the text shows them, such as `fn Session::refresh`; null outside any declaration."
                        },
                        "snippet": { "type": "string" }
                    },
                    "required": ["path", "start_line", "end_line", "score", "symbol", "snippet"]
                }
            },
            "next_offset": { "type": ["integer", "null"], "minimum": 0 }
        },
        "required": ["hits", "next_offset"]
    })
}

fn similar_schema() -> Value {
    let search = tool_schema();
    let mut properties = json!({
        "path": {
            "type": "string",
            "description": "The file to look from, relative to the repository, e.g. 'src/auth.rs'. A place can follow it as a suffix, as on the command line: ':LINE' or ':LINE:COLUMN' for one line, ':START-END' for a range, e.g. 'src/auth.rs:40-72'. Give the place either this way or with 'line' and 'end_line', not both. Or give the name of a declaration instead of a file, such as 'refresh' or 'Session::refresh': it is looked up as the 'symbol' tool looks it up, and must name exactly one declaration, else the answer lists the places to pick from."
        },
        "line": {
            "type": "integer",
            "minimum": 1,
            "description": "First line of the place to look from, 1-based, when 'path' has no suffix. Absent, the whole file."
        },
        "end_line": {
            "type": "integer",
            "minimum": 1,
            "description": "Last line of that place, inclusive, with `line`. Default: the same as `line`."
        },
        "within": {
            "type": ["string", "array"],
            "items": { "type": "string" },
            "description": "Optional subdirectory (relative to the repo) to limit the results to, e.g. 'src/embed'; a list keeps results under any of them."
        }
    });
    for key in [
        "lang",
        "glob",
        "regex",
        "limit",
        "offset",
        "min_score",
        "since",
    ] {
        properties[key] = search["inputSchema"]["properties"][key].clone();
    }
    json!({
        "name": "find_similar",
        "title": "Find similar code",
        "annotations": read_only("Find similar code"),
        "outputSchema": hits_schema(),
        "description": "Find the code in this repository that does what a given place does: give a file, and optionally a line range, and get the nearest places back as ranked snippets. Reach for it after `search` (or a read) has found one relevant place, to find the other places that do the same thing, such as a second handler or a copied check. For a question with no place in hand yet, use `search`.",
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": ["path"],
            "additionalProperties": false
        }
    })
}

fn outline_schema() -> Value {
    let declaration = json!({
        "type": "object",
        "properties": {
            "kind": { "type": "string" },
            "symbol": { "type": "string" },
            "start_line": { "type": "integer", "minimum": 1 },
            "end_line": { "type": "integer", "minimum": 1 }
        },
        "required": ["kind", "symbol", "start_line", "end_line"]
    });
    json!({
        "name": "outline",
        "title": "Outline a file",
        "annotations": read_only("Outline a file"),
        "outputSchema": {
            "type": "object",
            "properties": {
                "declarations": { "type": "array", "items": declaration }
            },
            "required": ["declarations"]
        },
        "description": "List the declarations of one file in this repository, in the order they start: each one's kind, name and line range, such as `fn Session::refresh` at 40-72. Call it before reading a long file, to see its layout and then read only the lines that matter. It lists what the index holds, so a file the index leaves out, such as a binary or minified one, is a tool error.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "The file, relative to the repository, e.g. 'src/auth.rs'." }
            },
            "required": ["path"],
            "additionalProperties": false
        }
    })
}

fn symbol_schema() -> Value {
    let definition = json!({
        "type": "object",
        "properties": {
            "path": { "type": "string" },
            "kind": { "type": "string" },
            "symbol": { "type": "string" },
            "start_line": { "type": "integer", "minimum": 1 },
            "end_line": { "type": "integer", "minimum": 1 },
            "code": { "type": ["string", "null"], "description": "The declaration's lines, when `code` asked for them." }
        },
        "required": ["path", "kind", "symbol", "start_line", "end_line"]
    });
    json!({
        "name": "symbol",
        "title": "Find a declaration",
        "annotations": read_only("Find a declaration"),
        "outputSchema": {
            "type": "object",
            "properties": {
                "declarations": { "type": "array", "items": definition },
                "left_out": { "type": "integer", "minimum": 0, "description": "How many more declarations of the name there are than the ones listed." }
            },
            "required": ["declarations"]
        },
        "description": format!("Find where a function, type or other declaration with this name is defined in this repository, with the file and line range of each one. Use it when you know a name and want its definition rather than the places that use it: `refresh` finds `fn Session::refresh`, and `Session::refresh` finds only that one. `path`, `lang`, `glob` and `since` narrow the answer as they do for `search`; of a name with more than {MAX_LIMIT} declarations, the first {MAX_LIMIT} are listed with how many are left out. Set `code` to read the definitions in the same call instead of opening the files. For a question with no name in hand, use `search`."),
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "The declaration's name, whole (`Session::refresh`) or its last part (`refresh`), with or without the kind other results print before it (`fn Session::refresh`)." },
                "path": { "type": ["string", "array"], "items": { "type": "string" }, "description": "Optional subdirectory (relative to the repo) to limit the declarations to, e.g. 'src/embed'; a list keeps those under any of them." },
                "lang": { "type": ["string", "array"], "items": { "type": "string" }, "description": "Only files of these languages or extensions, e.g. 'rust' or ['py', 'ts']; a '!' before a name leaves it out, e.g. '!json'. A file is matched by its name, so a script with no extension is not taken by 'bash'." },
                "glob": { "type": ["string", "array"], "items": { "type": "string" }, "description": "Only paths matching these globs; a leading ! excludes, e.g. ['*.rs', '!*_test.rs']." },
                "since": { "type": "string", "description": "Only files that differ from this git revision, as the working tree has them: committed, staged and unstaged changes and untracked files. Use 'main' to review a branch. Needs a git repository." },
                "code": { "type": "boolean", "default": false, "description": format!("Also return the code of each declaration listed, up to {CODE_BYTES} bytes in all; where it is cut, the answer says which lines are left to read. Default false.") }
            },
            "required": ["name"],
            "additionalProperties": false
        }
    })
}

fn status_schema() -> Value {
    json!({
        "name": "index_status",
        "title": "Index status",
        "annotations": read_only("Index status"),
        "outputSchema": {
            "type": "object",
            "properties": {
                "schema": { "type": "string" },
                "updating": { "type": "boolean" }
            },
            "required": ["schema", "updating"]
        },
        "description": "Report whether this repository's search index exists, how many files and chunks it holds, how many files were added, changed or removed since it was built, and whether it is being updated right now. Call it when `search` says there is no index or finds nothing you expect.",
        "inputSchema": {
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }
    })
}

fn handle_call(
    config: &Config,
    session: Option<&pipeline::Searcher>,
    id: Value,
    request: &Value,
) -> Value {
    let name = match request.get("params").and_then(|p| p.get("name")) {
        None | Some(Value::Null) => return error(id, -32602, "missing tool name"),
        Some(Value::String(name)) => name.as_str(),
        Some(other) => {
            let message = format!("'name' must be a string, not {other}");
            return error(id, -32602, &message);
        }
    };
    match name {
        "search" => {}
        "find_similar" => {
            return find_similar(config, session, id, &call_arguments(request));
        }
        "outline" => return outline(config, session, id, &call_arguments(request)),
        "symbol" => return symbol(config, session, id, &call_arguments(request)),
        "index_status" => return index_status(config, session, id, &call_arguments(request)),
        "find_callees" => {
            return find_callees(config, session, id, &call_arguments(request));
        }
        "find_callers" => {
            return find_callers(config, session, id, &call_arguments(request));
        }
        other => {
            let message = format!(
                "unknown tool '{other}'; the tools are 'search', 'find_similar', 'outline', 'symbol', 'index_status', 'find_callers' and 'find_callees'"
            );
            return error(id, -32602, &message);
        }
    }

    let args = call_arguments(request);
    let Call {
        query,
        limit,
        offset,
        min_score,
        scope,
        text,
    } = match parse_call(&args, &config.root) {
        Ok(call) => call,
        Err(e) => return failed(id, &e),
    };

    let result = match session {
        Some(s) => pipeline::search_answer(
            config,
            s,
            query,
            limit,
            offset,
            scope.as_ref(),
            text.as_ref(),
        ),
        None if crate::watch::indexing() => Err(anyhow!(
            "the index is being built in the background; search again shortly"
        )),
        None => pipeline::open(config).and_then(|s| {
            pipeline::search_answer(
                config,
                &s,
                query,
                limit,
                offset,
                scope.as_ref(),
                text.as_ref(),
            )
        }),
    };

    match result {
        Ok(page) => ok(id, search_result(page, min_score, offset, text.is_some())),
        Err(e) => failed(id, &e),
    }
}

/// What one page of places answers: its text, where the next page starts, and
/// the same hits as data for a revision that has structured output. `narrowed`
/// says a `regex` was given, which is tried only on the best-ranked places.
fn search_result(
    page: pipeline::Page,
    min_score: Option<f32>,
    offset: usize,
    narrowed: bool,
) -> Value {
    let more = page.more(min_score);
    let found = page.hits.len();
    let hits = apply_min_score(page.hits, min_score);
    let mut result = match min_score {
        Some(min) if hits.is_empty() && found > 0 => below_threshold(min, found),
        _ if hits.is_empty() && offset > 0 => nothing_further(offset),
        _ if hits.is_empty() && narrowed => no_regex_match(),
        _ => tool_result(&hits),
    };
    let next_offset = more.then_some(offset + hits.len());
    if let Some(next) = next_offset {
        say_more(&mut result, next);
    }
    if let Some(object) = result.as_object_mut() {
        object.insert("structuredContent".into(), structured(&hits, next_offset));
    }
    result
}

/// `find_similar`: the places nearest to a place already in the index. The
/// searcher answers it through the same function the CLI's `similar` uses.
/// The place of a declaration's name as `symbol` finds it: its span when there
/// is one declaration, an error listing the places when there are several, and
/// a target that is not in the index when there is none, which `similar`
/// answers with its usual message.
fn named_target(
    config: &Config,
    session: Option<&pipeline::Searcher>,
    name: &str,
) -> Result<pipeline::Target> {
    let held =
        session.and_then(|searcher| pipeline::held_definitions(config, searcher, name, None));
    let found = match held {
        Some(found) => found?,
        None => pipeline::definitions(config, name, None)?,
    };
    Ok(
        pipeline::symbol_target(name, &found)?.unwrap_or(pipeline::Target {
            path: name.to_string(),
            lines: None,
        }),
    )
}

fn find_similar(
    config: &Config,
    session: Option<&pipeline::Searcher>,
    id: Value,
    args: &Value,
) -> Value {
    let similar = match parse_similar(args, &config.root) {
        Ok(similar) => similar,
        Err(e) => return tool_error(id, &e),
    };
    let target = match similar.place {
        Place::File(target) => Ok(target),
        Place::Name(name) => named_target(config, session, &name),
    };
    let target = match target {
        Ok(target) => target,
        Err(e) => return tool_error(id, &e),
    };
    let given = args.get("path").and_then(Value::as_str).unwrap_or_default();
    let Similar {
        place: _,
        filters:
            Filters {
                limit,
                offset,
                min_score,
                text,
                ..
            },
        scope,
    } = similar;
    let found = match session {
        Some(s) => pipeline::similar_answer(
            config,
            s,
            &target,
            limit,
            offset,
            scope.as_ref(),
            text.as_ref(),
        ),
        None if crate::watch::indexing() => Err(anyhow!(
            "the index is being built in the background; search again shortly"
        )),
        None => pipeline::open(config).and_then(|s| {
            pipeline::similar_answer(
                config,
                &s,
                &target,
                limit,
                offset,
                scope.as_ref(),
                text.as_ref(),
            )
        }),
    };
    match found {
        Ok(page) => ok(id, search_result(page, min_score, offset, text.is_some())),
        Err(e) => tool_error(id, &crate::cli::similar_line_hint(given, e)),
    }
}

fn callers_schema() -> Value {
    let search = tool_schema();
    let mut properties = json!({
        "name": {
            "type": "string",
            "description": "The function or method to find the calls of, such as 'load'. A qualifier narrows it: 'Index::load' or 'module.load'. Matched by name, not by type."
        },
        "path": {
            "type": ["string", "array"],
            "items": { "type": "string" },
            "description": "Optional subdirectories (relative to the repo) to limit the search to, e.g. 'src/embed' or ['src/embed', 'src/index']."
        }
    });
    for key in ["lang", "glob", "limit", "offset", "since"] {
        properties[key] = search["inputSchema"]["properties"][key].clone();
    }
    properties["depth"] = json!({
        "type": "integer",
        "minimum": 1,
        "maximum": 8,
        "default": 1,
        "description": "How many levels of callers to list: 2 adds the calls of each function a call sits in, 3 those of theirs. Calls past the first level carry their depth and the place they come from; a function is asked once, so a cycle ends where it returns."
    });
    json!({
        "name": "find_callers",
        "title": "Find callers",
        "annotations": read_only("Find callers"),
        "outputSchema": {
            "type": "object",
            "properties": {
                "calls": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "line": { "type": "integer", "minimum": 1 },
                            "column": { "type": "integer", "minimum": 1 },
                            "callee": { "type": "string" },
                            "qualifier": { "type": "array", "items": { "type": "string" } },
                            "symbol": { "type": ["string", "null"] },
                            "kind": { "type": ["string", "null"] },
                            "snippet": { "type": "string" },
                            "depth": { "type": "integer", "minimum": 1 },
                            "from": { "type": ["string", "null"] }
                        },
                        "required": ["path", "line", "column", "callee", "qualifier", "symbol", "kind", "snippet"]
                    }
                },
                "next_offset": { "type": ["integer", "null"], "minimum": 0 }
            },
            "required": ["calls", "next_offset"]
        },
        "description": "Find where a function or method is called in this repository: each call with its file, line, column and the function it sits in. Matching is by name, not by type, so a method name shared by two types gives both. Use it to see who depends on a function before changing it, rather than grepping for the name.",
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": ["name"],
            "additionalProperties": false
        }
    })
}

/// The arguments `find_callers` takes. Scores and text patterns do not apply
/// to a call site, so they are unknown arguments here.
#[cfg(feature = "treesitter")]
const CALLERS_ARGUMENTS: [&str; 8] = [
    "name", "path", "lang", "glob", "limit", "offset", "since", "depth",
];

/// The arguments `find_callees` takes: those of `find_callers`, and how deep to go
/// and which calls to keep.
#[cfg(feature = "treesitter")]
const CALLEES_ARGUMENTS: [&str; 10] = [
    "name", "path", "lang", "glob", "limit", "offset", "since", "depth", "declared", "external",
];

/// `find_callers`: the call sites of a name in the indexed files, answered by
/// the function the CLI's `callers` uses.
#[cfg(feature = "treesitter")]
fn find_callers(
    config: &Config,
    session: Option<&pipeline::Searcher>,
    id: Value,
    args: &Value,
) -> Value {
    let (depth, args) = match callers_depth(args) {
        Ok(split) => split,
        Err(e) => return tool_error(id, &e),
    };
    let (query, filters, prefixes, scope) = match parse_callers(&args, &config.root) {
        Ok(parsed) => parsed,
        Err(e) => return tool_error(id, &e),
    };
    let (limit, offset) = (filters.limit, filters.offset);
    if depth > 1 {
        let up = match session {
            Some(s) => s.callers_up_page(
                &query,
                depth,
                limit,
                offset,
                scope.as_ref(),
                &prefixes,
                true,
            ),
            None if crate::watch::indexing() => Err(anyhow!(
                "the index is being built in the background; search again shortly"
            )),
            None => pipeline::open(config).and_then(|s| {
                s.callers_up_page(
                    &query,
                    depth,
                    limit,
                    offset,
                    scope.as_ref(),
                    &prefixes,
                    true,
                )
            }),
        };
        // A tree with no call is told the way a lookup with no call is, from
        // what the tree itself found.
        match up {
            Err(e) => return tool_error(id, &e),
            Ok(page) => match page.no_calls {
                None => return ok(id, callers_up_result(page, offset)),
                Some(page) => {
                    let unread = scope.as_ref().and_then(Scope::without_grammar);
                    return ok(id, callers_result(page, offset, &query, unread));
                }
            },
        }
    }
    let found = match session {
        Some(s) => s.callers_page(&query, limit, offset, scope.as_ref(), &prefixes, true),
        None if crate::watch::indexing() => Err(anyhow!(
            "the index is being built in the background; search again shortly"
        )),
        None => pipeline::open(config)
            .and_then(|s| s.callers_page(&query, limit, offset, scope.as_ref(), &prefixes, true)),
    };
    match found {
        Ok(page) => {
            let unread = scope.as_ref().and_then(Scope::without_grammar);
            ok(id, callers_result(page, offset, &query, unread))
        }
        Err(e) => tool_error(id, &e),
    }
}

#[cfg(not(feature = "treesitter"))]
fn find_callers(_: &Config, _: Option<&pipeline::Searcher>, id: Value, _: &Value) -> Value {
    tool_error(
        id,
        &anyhow!(
            "this build has no call-site grammars, so find_callers is unavailable; build with the default features"
        ),
    )
}

#[cfg(feature = "treesitter")]
fn parse_callers(
    args: &Value,
    root: &Path,
) -> Result<(crate::callers::Query, Filters, Vec<String>, Option<Scope>)> {
    let args = args
        .as_object()
        .ok_or_else(|| anyhow!("the arguments must be an object with a 'name'"))?;
    if let Some(name) = args
        .keys()
        .find(|k| !CALLERS_ARGUMENTS.contains(&k.as_str()))
    {
        bail!(
            "unknown argument '{name}'; the arguments are name, path, lang, glob, limit, offset and since"
        );
    }
    let given = |name: &str| args.get(name).filter(|v| !v.is_null());
    let raw = match given("name") {
        None => bail!("missing 'name'"),
        Some(Value::String(n)) => n.as_str(),
        Some(other) => bail!("'name' must be a string, not {other}"),
    };
    let query = crate::callers::Query::parse(raw)?;
    let prefixes = scope_prefixes(&strings("path", given("path"))?, root)?;
    let filters = filters(&given)?;
    let scope = scope_of(
        root,
        &[],
        &filters.langs,
        &filters.globs,
        filters.since.as_deref(),
    )?;
    Ok((query, filters, prefixes, scope))
}

/// The text of a `find_callers` answer with no call: a name that is declared
/// but never called is told from one the index does not hold, and both from one
/// that is called, but not with the qualifier asked for.
#[cfg(feature = "treesitter")]
fn no_calls_text(query: &crate::callers::Query, page: &pipeline::CallPage) -> String {
    let (name, callee) = (
        crate::cli::printable(&query.raw),
        crate::cli::printable(&query.callee),
    );
    if let Some((paths, n)) = &page.elsewhere {
        return format!(
            "No calls of {name} found under {}, but it is called {} elsewhere; ask without a path to list them.",
            crate::cli::printable(paths),
            crate::cli::plural(*n, "time")
        );
    }
    if page.otherwise_qualified > 0 {
        return format!(
            "No calls of {name} found, but {callee} is called {} with another qualifier or none; ask for {callee} to list them.",
            crate::cli::plural(page.otherwise_qualified, "time")
        );
    }
    match page.declared {
        0 => format!(
            "No calls of {name} found, and no declaration named {callee} in the index{}.",
            crate::cli::other_case_note(&page.other_case)
        ),
        n => format!(
            "No calls of {name} found, but {callee} is declared {} in the index; the symbol tool shows where.",
            crate::cli::plural(n, "time")
        ),
    }
}

/// Where a lookup looked, for the answers that name nothing: the whole index,
/// or only the files the filters keep.
fn where_it_looked(filtered: bool) -> &'static str {
    match filtered {
        true => "in the files the filters keep",
        false => "in the index",
    }
}

/// What one page of call sites answers: a line per call, where the next page
/// starts, and the calls as data.
#[cfg(feature = "treesitter")]
fn callers_result(
    page: pipeline::CallPage,
    offset: usize,
    query: &crate::callers::Query,
    unread: Option<String>,
) -> Value {
    let next_offset = page.more.then_some(offset + page.hits.len());
    let none = || match &unread {
        Some(why) => format!(
            "No calls of {} found: {why}.",
            crate::cli::printable(&query.raw)
        ),
        None => no_calls_text(query, &page),
    };
    let mut result = match page.hits.is_empty() {
        true if offset > 0 => no_further_matches(offset),
        true => json!({
            "content": [{ "type": "text", "text": none() }],
            "isError": false
        }),
        false => {
            let lines: Vec<String> = page
                .hits
                .iter()
                .map(|h| {
                    let within = h
                        .site
                        .enclosing
                        .as_ref()
                        .map_or("-".to_string(), |s| s.label());
                    format!(
                        "{}:{}:{}  {}\n    {}",
                        crate::cli::printable(&h.path),
                        h.site.line,
                        h.site.column,
                        crate::cli::printable(&within),
                        crate::cli::printable(&h.text)
                    )
                })
                .collect();
            json!({
                "content": [{ "type": "text", "text": lines.join("\n") }],
                "isError": false
            })
        }
    };
    if let Some(next) = next_offset {
        say_more(&mut result, next);
    }
    let calls: Vec<Value> = page.hits.iter().map(call_row).collect();
    if let Some(object) = result.as_object_mut() {
        object.insert(
            "structuredContent".into(),
            json!({ "calls": calls, "next_offset": next_offset }),
        );
    }
    result
}

/// One call site as the structured results give it.
#[cfg(feature = "treesitter")]
fn call_row(h: &crate::callers::Found) -> Value {
    json!({
        "path": h.path,
        "line": h.site.line,
        "column": h.site.column,
        "callee": h.site.callee,
        "qualifier": h.site.qualifier,
        "symbol": h.site.enclosing.as_ref().map(|s| &s.name),
        "kind": h.site.enclosing.as_ref().map(|s| &s.kind),
        "snippet": h.text,
    })
}

/// What one page of an upward call tree answers: a line per call, indented by
/// its level, where the next page starts, and the calls as data with their
/// `depth` and `from`.
#[cfg(feature = "treesitter")]
fn callers_up_result(page: pipeline::UpPage, offset: usize) -> Value {
    let next_offset = page.more.then_some(offset + page.hits.len());
    let mut result = if page.hits.is_empty() {
        no_further_matches(offset)
    } else {
        let lines: Vec<String> = page
            .hits
            .iter()
            .map(|h| {
                let within = h
                    .found
                    .site
                    .enclosing
                    .as_ref()
                    .map_or("-".to_string(), |s| s.label());
                format!(
                    "{}{}:{}:{}  {}\n    {}",
                    "  ".repeat(h.depth - 1),
                    crate::cli::printable(&h.found.path),
                    h.found.site.line,
                    h.found.site.column,
                    crate::cli::printable(&within),
                    crate::cli::printable(&h.found.text)
                )
            })
            .collect();
        json!({
            "content": [{ "type": "text", "text": lines.join("\n") }],
            "isError": false
        })
    };
    if let Some(next) = next_offset {
        say_more(&mut result, next);
    }
    if page.capped
        && next_offset.is_none()
        && let Some(Value::String(text)) = result.pointer_mut("/content/0/text")
    {
        text.push_str(&format!("\n\nNote: {}.", crate::callers::UP_CAP_NOTE));
    }
    let calls: Vec<Value> = page
        .hits
        .iter()
        .map(|h| {
            let mut row = call_row(&h.found);
            row["depth"] = json!(h.depth);
            row["from"] = json!(h.from);
            row
        })
        .collect();
    if let Some(object) = result.as_object_mut() {
        object.insert(
            "structuredContent".into(),
            json!({ "calls": calls, "next_offset": next_offset }),
        );
    }
    result
}

fn callees_schema() -> Value {
    let search = tool_schema();
    let mut properties = json!({
        "name": {
            "type": "string",
            "description": "The function or method to list the calls of, such as 'load'. Qualify it as the symbol tool does: 'Index::load' or 'Index.load'. A name declared more than once is refused with the places listed."
        },
        "path": {
            "type": ["string", "array"],
            "items": { "type": "string" },
            "description": "Optional subdirectories or files (relative to the repo) the declaration is looked for in, e.g. 'src/embed' or ['src/embed', 'src/index']. They pick one of several declarations of a name; they do not limit where the calls lead."
        }
    });
    for key in ["lang", "glob", "limit", "offset", "since"] {
        properties[key] = search["inputSchema"]["properties"][key].clone();
    }
    properties["depth"] = json!({
        "type": "integer",
        "minimum": 1,
        "maximum": 8,
        "default": 1,
        "description": "How many levels of calls to list: 2 adds the calls inside each declaration a call leads to, 3 those inside theirs. Each call has its depth; a declaration is opened once, so a cycle ends where it returns."
    });
    properties["declared"] = json!({
        "type": "boolean",
        "description": "Only the calls that lead to a declaration in the index: with depth, a tree of the repository's own code. Not with external."
    });
    properties["external"] = json!({
        "type": "boolean",
        "description": "Only the calls that lead to no declaration in the index, such as library calls. Not with declared."
    });
    let declaration = json!({
        "type": ["object", "null"],
        "properties": {
            "path": { "type": "string" },
            "kind": { "type": "string" },
            "symbol": { "type": "string" },
            "start_line": { "type": "integer", "minimum": 1 },
            "end_line": { "type": "integer", "minimum": 1 }
        },
        "required": ["path", "kind", "symbol", "start_line", "end_line"]
    });
    json!({
        "name": "find_callees",
        "title": "Find callees",
        "annotations": read_only("Find callees"),
        "outputSchema": {
            "type": "object",
            "properties": {
                "declaration": declaration.clone(),
                "calls": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "line": { "type": "integer", "minimum": 1 },
                            "column": { "type": "integer", "minimum": 1 },
                            "callee": { "type": "string" },
                            "qualifier": { "type": "array", "items": { "type": "string" } },
                            "snippet": { "type": "string" },
                            "candidates": { "type": "integer", "minimum": 0 },
                            "depth": { "type": "integer", "minimum": 1 },
                            "from": { "type": ["string", "null"] },
                            "declaration": declaration
                        },
                        "required": ["path", "line", "column", "callee", "qualifier", "snippet", "candidates", "depth", "from", "declaration"]
                    }
                },
                "next_offset": { "type": ["integer", "null"], "minimum": 0 }
            },
            "required": ["declaration", "calls", "next_offset"]
        },
        "description": "List what a function or method calls: each call inside its body with its file, line and column, and where it leads in this repository (the one declaration of that name with its place, how many declarations answer it, or none for a library). The reverse of find_callers. Use it to learn what a function depends on and where to read next, rather than reading its whole body and grepping each name. Matching is by name, not by type.",
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": ["name"],
            "additionalProperties": false
        }
    })
}

/// `find_callees`: the calls inside the declaration a name asks about,
/// answered by the function the CLI's `callees` uses.
#[cfg(feature = "treesitter")]
fn find_callees(
    config: &Config,
    session: Option<&pipeline::Searcher>,
    id: Value,
    args: &Value,
) -> Value {
    let (walk, args) = match callees_options(args) {
        Ok(split) => split,
        Err(e) => return tool_error(id, &e),
    };
    let (name, filters, prefixes, scope) = match parse_callers(&args, &config.root) {
        Ok(parsed) => parsed,
        Err(e) => return tool_error(id, &e),
    };
    let (limit, offset) = (filters.limit, filters.offset);
    let (filtered, only) = (scope.is_some() || !prefixes.is_empty(), walk.only);
    let found = match session {
        Some(s) => s.callees_page(&name.raw, walk, limit, offset, scope.as_ref(), &prefixes),
        None if crate::watch::indexing() => Err(anyhow!(
            "the index is being built in the background; search again shortly"
        )),
        None => pipeline::open(config).and_then(|s| {
            s.callees_page(&name.raw, walk, limit, offset, scope.as_ref(), &prefixes)
        }),
    };
    match found {
        Ok(page) => match page.stale.first() {
            Some(path) => tool_error(
                id,
                &anyhow!("{path} changed since it was indexed; ask again shortly"),
            ),
            None => {
                let unread = scope.as_ref().and_then(Scope::without_grammar);
                ok(
                    id,
                    callees_result(page, offset, &name, filtered, only, unread),
                )
            }
        },
        Err(e) => tool_error(id, &e),
    }
}

#[cfg(not(feature = "treesitter"))]
fn find_callees(_: &Config, _: Option<&pipeline::Searcher>, id: Value, _: &Value) -> Value {
    tool_error(
        id,
        &anyhow!(
            "this build has no call-site grammars, so find_callees is unavailable; build with the default features"
        ),
    )
}

/// Takes the `depth` argument out of `args`: 1 to 8, and 1 when it is not given.
#[cfg(feature = "treesitter")]
fn take_depth(args: &mut serde_json::Map<String, Value>) -> Result<usize> {
    match args.remove("depth").filter(|v| !v.is_null()) {
        None => Ok(1),
        Some(value) => value
            .as_u64()
            .filter(|n| (1..=8).contains(n))
            .map(|n| n as usize)
            .ok_or_else(|| anyhow!("'depth' must be an integer from 1 to 8, not {value}")),
    }
}

/// The `depth` of a `find_callers` call and the rest of its arguments.
#[cfg(feature = "treesitter")]
fn callers_depth(args: &Value) -> Result<(usize, Value)> {
    let Some(object) = args.as_object() else {
        return Ok((1, args.clone()));
    };
    if let Some(name) = object
        .keys()
        .find(|k| !CALLERS_ARGUMENTS.contains(&k.as_str()))
    {
        bail!(
            "unknown argument '{name}'; the arguments are name, path, lang, glob, limit, offset, since and depth"
        );
    }
    let mut rest = object.clone();
    let depth = take_depth(&mut rest)?;
    Ok((depth, Value::Object(rest)))
}

/// The `depth`, `declared` and `external` of a `find_callees` call and the rest
/// of its arguments, which are those of `find_callers`.
#[cfg(feature = "treesitter")]
fn callees_options(args: &Value) -> Result<(crate::callees::Walk, Value)> {
    let Some(object) = args.as_object() else {
        let plain = crate::callees::Walk {
            depth: 1,
            only: crate::callees::Only::All,
        };
        return Ok((plain, args.clone()));
    };
    if let Some(name) = object
        .keys()
        .find(|k| !CALLEES_ARGUMENTS.contains(&k.as_str()))
    {
        bail!(
            "unknown argument '{name}'; the arguments are name, path, lang, glob, limit, offset, since, depth, declared and external"
        );
    }
    let mut rest = object.clone();
    let depth = take_depth(&mut rest)?;
    let mut flag = |name: &str| -> Result<bool> {
        match rest.remove(name).filter(|v| !v.is_null()) {
            None => Ok(false),
            Some(Value::Bool(set)) => Ok(set),
            Some(other) => bail!("'{name}' must be true or false, not {other}"),
        }
    };
    let (declared, external) = (flag("declared")?, flag("external")?);
    let only = match (declared, external) {
        (true, true) => bail!("'declared' and 'external' cannot both be true"),
        (true, false) => crate::callees::Only::Declared,
        (false, true) => crate::callees::Only::External,
        (false, false) => crate::callees::Only::All,
    };
    Ok((crate::callees::Walk { depth, only }, Value::Object(rest)))
}

/// What a `find_callees` answer with no call says: no declaration of the name,
/// or a declaration with nothing called inside it.
#[cfg(feature = "treesitter")]
fn no_callees_text(
    query: &crate::callers::Query,
    page: &pipeline::CalleePage,
    filtered: bool,
    only: crate::callees::Only,
) -> String {
    let name = crate::cli::printable(&query.raw);
    match &page.declaration {
        None => format!(
            "No declaration named {name} {}{}.",
            where_it_looked(filtered),
            crate::cli::other_case_note(&page.other_case)
        ),
        Some((path, d)) => format!(
            "No{} calls found inside {} at {}:{}-{}.",
            match only {
                crate::callees::Only::All => "",
                crate::callees::Only::Declared => " declared",
                crate::callees::Only::External => " external",
            },
            crate::cli::printable(&d.symbol.label()),
            crate::cli::printable(path),
            d.start_line,
            d.end_line
        ),
    }
}

/// The JSON of a declaration as the structured results give it.
#[cfg(feature = "treesitter")]
fn declaration_json(path: &str, d: &crate::symbol::Declaration) -> Value {
    json!({
        "path": path,
        "kind": d.symbol.kind,
        "symbol": d.symbol.name,
        "start_line": d.start_line,
        "end_line": d.end_line,
    })
}

/// What one page of callees answers: the declaration and a line per call, where
/// the next page starts, and the calls as data.
#[cfg(feature = "treesitter")]
fn callees_result(
    page: pipeline::CalleePage,
    offset: usize,
    query: &crate::callers::Query,
    filtered: bool,
    only: crate::callees::Only,
    unread: Option<String>,
) -> Value {
    let none = || match &unread {
        Some(why) => format!(
            "No declaration named {}: {why}.",
            crate::cli::printable(&query.raw)
        ),
        None => no_callees_text(query, &page, filtered, only),
    };
    let next_offset = page.more.then_some(offset + page.hits.len());
    let mut result = match page.hits.is_empty() {
        true if offset > 0 => no_further_matches(offset),
        true => json!({
            "content": [{ "type": "text", "text": none() }],
            "isError": false
        }),
        false => {
            let mut lines: Vec<String> = Vec::new();
            if let Some((path, d)) = &page.declaration {
                lines.push(format!(
                    "Calls inside {} at {}:{}-{}:",
                    crate::cli::printable(&d.symbol.label()),
                    crate::cli::printable(path),
                    d.start_line,
                    d.end_line
                ));
            }
            for h in &page.hits {
                let leads = match &h.resolved {
                    crate::callees::Resolved::External => "external".to_string(),
                    crate::callees::Resolved::One((path, d)) => {
                        format!(
                            "{}:{}  {}",
                            crate::cli::printable(path),
                            d.start_line,
                            crate::cli::printable(&d.symbol.label())
                        )
                    }
                    crate::callees::Resolved::Many(n) => format!("{n} declarations"),
                };
                lines.push(format!(
                    "{}{}:{}:{}  {}  ->  {leads}\n    {}",
                    "  ".repeat(h.depth - 1),
                    crate::cli::printable(&h.found.path),
                    h.found.site.line,
                    h.found.site.column,
                    crate::cli::printable(&h.written),
                    crate::cli::printable(&h.found.text)
                ));
            }
            json!({
                "content": [{ "type": "text", "text": lines.join("\n") }],
                "isError": false
            })
        }
    };
    if let Some(next) = next_offset {
        say_more(&mut result, next);
    }
    if page.capped
        && next_offset.is_none()
        && let Some(Value::String(text)) = result.pointer_mut("/content/0/text")
    {
        text.push_str(&format!("\n\nNote: {}.", crate::callees::TREE_CAP_NOTE));
    }
    let calls: Vec<Value> = page
        .hits
        .iter()
        .map(|h| {
            let declaration = match &h.resolved {
                crate::callees::Resolved::One((path, d)) => Some(declaration_json(path, d)),
                _ => None,
            };
            json!({
                "path": h.found.path,
                "line": h.found.site.line,
                "column": h.found.site.column,
                "callee": h.found.site.callee,
                "qualifier": h.found.site.qualifier,
                "snippet": h.found.text,
                "candidates": h.resolved.candidates(),
                "depth": h.depth,
                "from": h.from,
                "declaration": declaration,
            })
        })
        .collect();
    let declaration = page
        .declaration
        .as_ref()
        .map(|(path, d)| declaration_json(path, d));
    if let Some(object) = result.as_object_mut() {
        object.insert(
            "structuredContent".into(),
            json!({ "declaration": declaration, "calls": calls, "next_offset": next_offset }),
        );
    }
    result
}

/// A failure the model should read as its own words, as the CLI prints them.
fn tool_error(id: Value, e: &anyhow::Error) -> Value {
    ok(
        id,
        json!({
            "content": [{ "type": "text", "text": format!("{e:#}") }],
            "isError": true
        }),
    )
}

/// The arguments of `find_similar`: the place to look from, and the filters
/// `search` takes. `scope` holds the language and glob filters.
struct Similar {
    place: Place,
    filters: Filters,
    scope: Option<Scope>,
}

/// Where `find_similar` looks from: a file and its lines, or a declaration's
/// name, which is looked up as `symbol` looks it up.
enum Place {
    File(pipeline::Target),
    Name(String),
}

const SIMILAR_ARGUMENTS: [&str; 11] = [
    "path",
    "line",
    "end_line",
    "within",
    "lang",
    "glob",
    "regex",
    "limit",
    "offset",
    "min_score",
    "since",
];

fn parse_similar(args: &Value, root: &Path) -> Result<Similar> {
    let args = args
        .as_object()
        .ok_or_else(|| anyhow!("the arguments must be an object with a 'path'"))?;
    if let Some(name) = args
        .keys()
        .find(|k| !SIMILAR_ARGUMENTS.contains(&k.as_str()))
    {
        bail!(
            "unknown argument '{name}'; the arguments are path, line, end_line, within, lang, glob, regex, limit, offset, min_score and since"
        );
    }
    let given = |name: &str| args.get(name).filter(|v| !v.is_null());

    let raw = match given("path") {
        None => bail!("missing 'path'"),
        Some(Value::String(p)) => p.as_str(),
        Some(other) => bail!("'path' must be a string, not {other}"),
    };
    if raw.trim().is_empty() {
        bail!("{}", crate::cli::EMPTY_TARGET);
    }
    let (file, suffix) = crate::cli::parse_target(raw)?;
    let line = |name: &str| -> Result<Option<usize>> {
        match given(name) {
            None => Ok(None),
            Some(v) => v
                .as_u64()
                .filter(|n| *n >= 1)
                .and_then(|n| usize::try_from(n).ok())
                .map(Some)
                .ok_or_else(|| anyhow!("'{name}' must be a whole number from 1, not {v}")),
        }
    };
    let given_lines = match (line("line")?, line("end_line")?) {
        (None, None) => None,
        (None, Some(_)) => bail!("'end_line' needs 'line'"),
        (Some(first), last) => {
            let last = last.unwrap_or(first);
            let raw = format!("{raw}:{first}-{last}");
            Some(crate::cli::line_range(&raw, first, last)?)
        }
    };
    let lines = match (suffix, given_lines) {
        (Some(_), Some(_)) => bail!(
            "give the place once: as a suffix on 'path' ('{raw}') or as 'line' and 'end_line', not both"
        ),
        (Some(lines), None) => Some(lines),
        (None, lines) => lines,
    };
    let within = scope_prefixes(&strings("within", given("within"))?, root)?;
    let filters = filters(&given)?;
    let scope = scope_of(
        root,
        &within,
        &filters.langs,
        &filters.globs,
        filters.since.as_deref(),
    )?;
    let place = match lines {
        None if crate::cli::is_symbol_name(file, root) => {
            Place::Name(crate::cli::declared_name(file)?.to_string())
        }
        _ => {
            // No prefix is left of a path that names the root itself.
            let Some(path) = scope_prefix(file, root)?.filter(|p| !root.join(p).is_dir()) else {
                bail!(
                    "{file} is a directory; `similar` takes a file, or a line range in one such as src/auth.rs:40-72"
                );
            };
            Place::File(pipeline::Target { path, lines })
        }
    };
    Ok(Similar {
        place,
        filters,
        scope,
    })
}

/// An offset past the last hit the search ranks is an answer, not a mistake:
/// an agent that pages until it runs out should be told that it has.
fn nothing_further(offset: usize) -> Value {
    json!({
        "content": [{
            "type": "text",
            "text": format!("No further results: offset {offset} is past the last hit this search ranks.")
        }],
        "isError": false
    })
}

/// The same answer for a tool that lists what it finds without ranking it, as the
/// command line does.
#[cfg(feature = "treesitter")]
fn no_further_matches(offset: usize) -> Value {
    json!({
        "content": [{
            "type": "text",
            "text": format!("No further matches: offset {offset} is past the last match.")
        }],
        "isError": false
    })
}

/// Ends the text of a result with where the next page starts.
fn say_more(result: &mut Value, next_offset: usize) {
    if let Some(Value::String(text)) = result.pointer_mut("/content/0/text") {
        text.push_str(&format!(
            "\n\nMore results below this; pass offset={next_offset} to see them."
        ));
    }
}

/// The `arguments` of a `tools/call`; a missing or `null` one is no arguments.
fn call_arguments(request: &Value) -> Value {
    request
        .get("params")
        .and_then(|p| p.get("arguments"))
        .filter(|a| !a.is_null())
        .cloned()
        .unwrap_or_else(|| json!({}))
}

/// `outline`: the declarations of one file the index holds, as `ripsem outline`
/// lists them.
fn outline(
    config: &Config,
    session: Option<&pipeline::Searcher>,
    id: Value,
    args: &Value,
) -> Value {
    let path = match parse_outline(args, &config.root) {
        Ok(path) => path,
        Err(e) => return tool_error(id, &e),
    };
    let held = session.and_then(|searcher| pipeline::held_outline(searcher, &path));
    let found = match held {
        Some(found) => found,
        None if crate::watch::indexing() => Err(anyhow!(
            "the index is being built in the background; search again shortly"
        )),
        None => pipeline::outline(config, &path),
    };
    match found {
        Ok(declarations) => {
            let text = if declarations.is_empty() {
                crate::cli::no_declarations_message(&config.root, &path)
            } else {
                declarations
                    .iter()
                    .map(|d| {
                        format!(
                            "{}-{}  {}",
                            d.start_line,
                            d.end_line,
                            crate::cli::printable(&d.symbol.label())
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let rows: Vec<Value> = declarations
                .iter()
                .map(crate::cli::declaration_row)
                .collect();
            declarations_result(id, text, rows)
        }
        Err(e) => tool_error(id, &e),
    }
}

/// `symbol`: where the declarations with a name are defined, as `ripsem symbol`
/// lists them.
fn symbol(config: &Config, session: Option<&pipeline::Searcher>, id: Value, args: &Value) -> Value {
    let call = match parse_symbol(args, &config.root) {
        Ok(call) => call,
        Err(e) => return tool_error(id, &e),
    };
    let name = call.name;
    let filtered = call.scope.is_some();
    let held = session.and_then(|searcher| {
        pipeline::held_definitions(config, searcher, &name, call.scope.as_ref())
    });
    let found = match held {
        Some(found) => found,
        None if crate::watch::indexing() => Err(anyhow!(
            "the index is being built in the background; search again shortly"
        )),
        None => pipeline::definitions(config, &name, call.scope.as_ref()),
    };
    match found {
        Ok(pipeline::Definitions {
            mut found,
            other_case,
            ..
        }) => {
            // A name such as `new` can have thousands of declarations, which
            // would fill the context of the agent that asked.
            let left_out = found.len().saturating_sub(MAX_LIMIT);
            found.truncate(MAX_LIMIT);
            let code = match call.code {
                true => bounded_code(&config.root, &found),
                false => Vec::new(),
            };
            let unread = call.scope.as_ref().and_then(Scope::without_grammar);
            let mut text = if let (true, Some(why)) = (found.is_empty(), unread) {
                format!(
                    "no declaration named {}: {why}",
                    crate::cli::printable(&name)
                )
            } else if found.is_empty() {
                format!(
                    "no declaration named {} {}{}",
                    crate::cli::printable(&name),
                    where_it_looked(filtered),
                    crate::cli::other_case_note(&other_case)
                )
            } else {
                found
                    .iter()
                    .enumerate()
                    .map(|(i, (path, d))| {
                        let mut entry = format!(
                            "{}:{}-{}  {}",
                            crate::cli::printable(path),
                            d.start_line,
                            d.end_line,
                            crate::cli::printable(&d.symbol.label())
                        );
                        if let Some(Some(code)) = code.get(i) {
                            for line in code.lines() {
                                entry.push('\n');
                                entry.push_str(&crate::cli::printable(line));
                            }
                            entry.push('\n');
                        }
                        entry
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            if left_out > 0 {
                text.push_str(&format!(
                    "\n\n{} not shown; qualify the name, or narrow it with path, lang or glob.",
                    crate::cli::plural(left_out, "more declaration")
                ));
            }
            let mut rows: Vec<Value> = found
                .iter()
                .map(|(path, d)| crate::cli::definition_row(path, d))
                .collect();
            for (row, code) in rows.iter_mut().zip(code) {
                row["code"] = json!(code);
            }
            let mut result = declarations_result(id, text, rows);
            result["result"]["structuredContent"]["left_out"] = json!(left_out);
            result
        }
        Err(e) => tool_error(id, &e),
    }
}

/// How much code one `symbol` answer holds, over all its declarations: a class
/// can run to thousands of lines, and they would fill the context of the agent
/// that asked.
const CODE_BYTES: usize = 24_000;

/// The code of each declaration, whole lines of it while [`CODE_BYTES`] lasts.
/// What is cut ends in a line saying which lines are left to read.
fn bounded_code(
    root: &Path,
    found: &[(String, crate::symbol::Declaration)],
) -> Vec<Option<String>> {
    let mut left = CODE_BYTES;
    crate::cli::declared_code(root, found)
        .into_iter()
        .zip(found)
        .map(|(code, (path, d))| {
            let code = code?;
            let mut shown = String::new();
            for (i, line) in code.split('\n').enumerate() {
                if line.len() + 1 > left {
                    let next = d.start_line + i;
                    shown.push_str(&format!("... cut here; read {path}:{next}-{}", d.end_line));
                    // Nothing shorter further on fills the gap this line left.
                    left = 0;
                    return Some(shown);
                }
                left -= line.len() + 1;
                shown.push_str(line);
                shown.push('\n');
            }
            shown.pop();
            Some(shown)
        })
        .collect()
}

/// The answer of a tool that lists declarations: the text the model reads and
/// the same rows as structured content.
fn declarations_result(id: Value, text: String, rows: Vec<Value>) -> Value {
    ok(
        id,
        json!({
            "content": [{ "type": "text", "text": text }],
            "isError": false,
            "structuredContent": { "declarations": rows }
        }),
    )
}

/// The arguments of `symbol`: the name, trimmed, and the scope the filters
/// make, which limits the declarations to the files `search` would keep.
struct SymbolCall {
    name: String,
    scope: Option<Scope>,
    code: bool,
}

const SYMBOL_ARGUMENTS: [&str; 6] = ["name", "path", "lang", "glob", "since", "code"];

fn parse_symbol(args: &Value, root: &Path) -> Result<SymbolCall> {
    let args = args
        .as_object()
        .ok_or_else(|| anyhow!("the arguments must be an object with a 'name'"))?;
    if let Some(name) = args
        .keys()
        .find(|k| !SYMBOL_ARGUMENTS.contains(&k.as_str()))
    {
        bail!(
            "unknown argument '{name}'; the arguments are name, path, lang, glob, since and code"
        );
    }
    let given = |name: &str| args.get(name).filter(|v| !v.is_null());
    let name = match given("name") {
        None => bail!("missing 'name'"),
        Some(Value::String(name)) if name.trim().is_empty() => {
            bail!("'name' is empty; say which declaration to find")
        }
        Some(Value::String(name)) => crate::cli::declared_name(name)?.to_string(),
        Some(other) => bail!("'name' must be a string, not {other}"),
    };
    let prefixes = scope_prefixes(&strings("path", given("path"))?, root)?;
    let since = match given("since") {
        None => None,
        Some(Value::String(rev)) => Some(rev.as_str()),
        Some(other) => bail!("'since' must be a string, not {other}"),
    };
    let scope = scope_of(
        root,
        &prefixes,
        &strings("lang", given("lang"))?,
        &strings("glob", given("glob"))?,
        since,
    )?;
    let code = match given("code") {
        None => false,
        Some(Value::Bool(code)) => *code,
        Some(other) => bail!("'code' must be true or false, not {other}"),
    };
    Ok(SymbolCall { name, scope, code })
}

/// The file named by the arguments of `outline`, as an index path.
fn parse_outline(args: &Value, root: &Path) -> Result<String> {
    let args = args
        .as_object()
        .ok_or_else(|| anyhow!("the arguments must be an object with a 'path'"))?;
    if let Some(name) = args.keys().find(|k| k.as_str() != "path") {
        bail!("unknown argument '{name}'; the only argument is path");
    }
    let raw = match args.get("path").filter(|v| !v.is_null()) {
        None => bail!("missing 'path'"),
        Some(Value::String(p)) => p.as_str(),
        Some(other) => bail!("'path' must be a string, not {other}"),
    };
    if raw.trim().is_empty() {
        bail!("the file name is empty; say which file to outline");
    }
    let (file, lines) = crate::cli::parse_target(raw)?;
    if lines.is_some() {
        bail!("{raw} names lines, but `outline` takes a file; send {file} instead");
    }
    let Some(path) = scope_prefix(raw, root)?.filter(|p| !root.join(p).is_dir()) else {
        bail!("{raw} is a directory; `outline` takes a file");
    };
    Ok(path)
}

/// What `ripsem status --json` prints, plus whether the server is indexing
/// right now. It answers an agent that was told there is no index, or that
/// finds nothing it expects: whether the index exists, how much it holds and
/// how many files have changed since.
fn index_status(
    config: &Config,
    session: Option<&pipeline::Searcher>,
    id: Value,
    args: &Value,
) -> Value {
    let text_result = |text: String, is_error: bool| {
        ok(
            id.clone(),
            json!({ "content": [{ "type": "text", "text": text }], "isError": is_error }),
        )
    };
    let Some(args) = args.as_object() else {
        return text_result("the arguments must be an object".into(), true);
    };
    if let Some(name) = args.keys().next() {
        let message = format!("unknown argument '{name}'; this tool takes none");
        return text_result(message, true);
    }
    let mut report = crate::cli::status_report(config, session.and_then(pipeline::held_index));
    report["updating"] = json!(crate::watch::indexing());
    // Why there is no index, when this server tried to build one and could
    // not. `ripsem status` reads a file and has no such reason to give.
    if report["index"]["present"] == json!(false)
        && report["index"]["error"].is_null()
        && let Some(why) = crate::watch::last_failure(&config.root)
    {
        report["index"]["error"] = json!(why);
    }
    let text = serde_json::to_string_pretty(&report).unwrap_or_default();
    ok(
        id,
        json!({
            "content": [{ "type": "text", "text": text }],
            "isError": false,
            "structuredContent": report
        }),
    )
}

const ARGUMENTS: [&str; 9] = [
    "query",
    "path",
    "lang",
    "glob",
    "regex",
    "limit",
    "offset",
    "min_score",
    "since",
];
const DEFAULT_LIMIT: usize = 5;
const MAX_LIMIT: usize = 50;

struct Call<'a> {
    query: &'a str,
    limit: usize,
    offset: usize,
    min_score: Option<f32>,
    scope: Option<Scope>,
    text: Option<regex::Regex>,
}

/// Arguments that do not fit the input schema are a tool error, which the
/// model sees and can correct, rather than a protocol error. A `null`
/// argument is one left out.
fn parse_call<'a>(args: &'a Value, root: &Path) -> Result<Call<'a>> {
    let args = args
        .as_object()
        .ok_or_else(|| anyhow!("the arguments must be an object with a 'query'"))?;
    if let Some(name) = args.keys().find(|k| !ARGUMENTS.contains(&k.as_str())) {
        bail!(
            "unknown argument '{name}'; the arguments are query, path, lang, glob, regex, limit, offset, min_score and since"
        );
    }
    let given = |name: &str| args.get(name).filter(|v| !v.is_null());

    let query = match given("query") {
        None => bail!("missing 'query'"),
        Some(Value::String(q)) if q.trim().is_empty() => bail!("'query' is empty"),
        Some(Value::String(q)) => q.as_str(),
        Some(other) => bail!("'query' must be a string, not {other}"),
    };
    let Filters {
        limit,
        offset,
        min_score,
        langs,
        globs,
        text,
        since,
    } = filters(&given)?;
    let prefixes = scope_prefixes(&strings("path", given("path"))?, root)?;
    Ok(Call {
        query,
        limit,
        offset,
        min_score,
        scope: scope_of(root, &prefixes, &langs, &globs, since.as_deref())?,
        text,
    })
}

/// The arguments every search-shaped tool takes besides its own: how many
/// places, where to start, which score to keep, and the filters.
struct Filters {
    limit: usize,
    offset: usize,
    min_score: Option<f32>,
    langs: Vec<String>,
    globs: Vec<String>,
    text: Option<regex::Regex>,
    since: Option<String>,
}

/// The scope a call's path, language and glob arguments make, limited further
/// to the files changed since `since` when one is given.
fn scope_of(
    root: &Path,
    prefixes: &[String],
    langs: &[String],
    globs: &[String],
    since: Option<&str>,
) -> Result<Option<Scope>> {
    let scope = Scope::within(prefixes, langs, globs)?;
    match since {
        Some(rev) => Scope::since_rev(scope, root, rev),
        None => Ok(scope),
    }
}

fn filters<'a>(given: &dyn Fn(&str) -> Option<&'a Value>) -> Result<Filters> {
    let limit = match given("limit") {
        None => DEFAULT_LIMIT,
        Some(v) => v
            .as_u64()
            .or_else(|| v.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as u64))
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| (1..=MAX_LIMIT).contains(n))
            .ok_or_else(|| {
                anyhow!("'limit' must be a whole number from 1 to {MAX_LIMIT}, not {v}")
            })?,
    };
    let offset = match given("offset") {
        None => 0,
        Some(v) => v
            .as_u64()
            .or_else(|| {
                v.as_f64()
                    .filter(|f| f.fract() == 0.0 && (0.0..18_446_744_073_709_551_616.0).contains(f))
                    .map(|f| f as u64)
            })
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| anyhow!("'offset' must be a whole number, 0 or more, not {v}"))?,
    };
    let min_score = match given("min_score") {
        None => None,
        Some(v) => Some(
            v.as_f64()
                .filter(|s| (0.0..=1.0).contains(s))
                .ok_or_else(|| anyhow!("'min_score' must be a number from 0 to 1, not {v}"))?
                as f32,
        ),
    };
    let text = match given("regex") {
        None => None,
        Some(Value::String(pattern)) => Some(crate::scope::text_pattern(pattern)?),
        Some(other) => bail!("'regex' must be a string, not {other}"),
    };
    let since = match given("since") {
        None => None,
        Some(Value::String(rev)) => Some(rev.clone()),
        Some(other) => bail!("'since' must be a string, not {other}"),
    };
    Ok(Filters {
        limit,
        offset,
        min_score,
        langs: strings("lang", given("lang"))?,
        globs: strings("glob", given("glob"))?,
        text,
        since,
    })
}

/// A value the schema allows to be one string or a list of them.
fn strings(name: &str, value: Option<&Value>) -> Result<Vec<String>> {
    match value {
        None => Ok(Vec::new()),
        Some(Value::String(one)) => Ok(vec![one.clone()]),
        Some(Value::Array(many)) => many
            .iter()
            .map(|v| match v {
                Value::String(s) => Ok(s.clone()),
                other => bail!("'{name}' must hold strings, not {other}"),
            })
            .collect(),
        Some(other) => bail!("'{name}' must be a string or an array of strings, not {other}"),
    }
}

fn failed(id: Value, e: &anyhow::Error) -> Value {
    ok(
        id,
        json!({
            "content": [{ "type": "text", "text": format!("search failed: {e:#}") }],
            "isError": true
        }),
    )
}

/// The prefixes of several directory arguments, each as `scope_prefix` reads it.
pub(crate) fn scope_prefixes<S: AsRef<str>>(raws: &[S], root: &Path) -> Result<Vec<String>> {
    let prefixes: Vec<Option<String>> = raws
        .iter()
        .map(|raw| scope_prefix(raw.as_ref(), root))
        .collect::<Result<_>>()?;
    // A path that is the whole repository (`.`) is no restriction at all.
    Ok(match prefixes.iter().all(Option::is_some) {
        true => prefixes.into_iter().flatten().collect(),
        false => Vec::new(),
    })
}

/// Turns a subdirectory argument into a repo-relative, forward-slash prefix.
/// `.`, empty and whitespace mean no scope. Used by the MCP `search` tool and
/// `search --in`.
///
/// Index paths look like `src/embed/x.rs`, so `./src`, `src/../src` and
/// absolute paths into the repository are reduced to that form. A path outside
/// the root is an error rather than a silent whole-index search.
pub(crate) fn scope_prefix(raw: &str, root: &Path) -> Result<Option<String>> {
    let raw = raw.trim();
    let outside = || {
        anyhow!(
            "'{raw}' is outside the indexed directory {}",
            crate::cli::show_path(root)
        )
    };
    let relative: PathBuf = if Path::new(raw).is_absolute() {
        let candidate = Path::new(raw);
        match candidate.strip_prefix(root) {
            Ok(rel) => rel.to_path_buf(),
            // Resolving a network path connects to its host, and the path
            // comes from an agent that reads untrusted text.
            Err(_) if is_network(candidate) => return Err(outside()),
            // The root is canonical (`\\?\` prefix on Windows), a typed path
            // usually is not.
            Err(_) => candidate
                .canonicalize()
                .ok()
                .and_then(|c| c.strip_prefix(root).ok().map(Path::to_path_buf))
                .ok_or_else(outside)?,
        }
    } else {
        PathBuf::from(raw.replace('\\', "/"))
    };

    let mut parts: Vec<String> = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::ParentDir => {
                parts.pop().ok_or_else(outside)?;
            }
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
    Ok((!parts.is_empty()).then(|| parts.join("/")))
}

fn is_network(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(
            prefix.kind(),
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) | Prefix::DeviceNS(_)
        )
    )
}

/// Drop hits whose score is below `min`. `None` keeps all.
fn apply_min_score(hits: Vec<pipeline::SearchHit>, min: Option<f32>) -> Vec<pipeline::SearchHit> {
    match min {
        Some(min) => hits.into_iter().filter(|h| h.score >= min).collect(),
        None => hits,
    }
}

/// Every hit scored under `min_score`. Saying only "No matches." would read as
/// the code not being there.
fn below_threshold(min: f32, found: usize) -> Value {
    let text = format!(
        "No matches scoring {min} or higher; {} scored lower and {} left out. Lower or leave out `min_score` to see {}.",
        crate::cli::plural(found, "hit"),
        if found == 1 { "was" } else { "were" },
        if found == 1 { "it" } else { "them" }
    );
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    })
}

/// No place among those a `regex` was tried on matches it. A bare "No matches."
/// would read as the code not being there, when the pattern only looked at the
/// best-ranked places.
fn no_regex_match() -> Value {
    json!({
        "content": [{
            "type": "text",
            "text": "No matches: none of the best-ranked places for this query matches the regex. The regex narrows the answer rather than searching the whole repository; use grep when every occurrence is needed."
        }],
        "isError": false
    })
}

/// The hits as data, for a revision with structured output: the fields the text
/// shows, and where the next page starts, `null` when there is none.
fn structured(hits: &[pipeline::SearchHit], next_offset: Option<usize>) -> Value {
    let hits: Vec<Value> = hits
        .iter()
        .map(|h| {
            json!({
                "path": h.path,
                "start_line": h.start_line,
                "end_line": h.end_line,
                "score": h.score,
                "symbol": h.symbol.as_ref().map(|s| s.label()),
                "snippet": h.snippet,
            })
        })
        .collect();
    json!({ "hits": hits, "next_offset": next_offset })
}

fn tool_result(hits: &[pipeline::SearchHit]) -> Value {
    if hits.is_empty() {
        return json!({
            "content": [{ "type": "text", "text": "No matches." }],
            "isError": false
        });
    }
    let mut text = String::new();
    for h in hits {
        text.push_str(&format!(
            "{}:{}-{}",
            crate::cli::printable(&h.path),
            h.start_line,
            h.end_line
        ));
        if let Some(symbol) = &h.symbol {
            text.push_str(&format!(" {}", crate::cli::printable(&symbol.label())));
        }
        let snippet: Vec<_> = h.snippet.lines().map(crate::cli::printable).collect();
        text.push_str(&format!("\n{}\n", snippet.join("\n")));
    }
    json!({
        "content": [{ "type": "text", "text": text.trim_end() }],
        "isError": false
    })
}

fn ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(method: &str, params: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })
    }

    #[test]
    fn an_id_that_is_not_a_string_or_integer_is_an_invalid_request() {
        let cfg = Config::default();
        for id in [json!(null), json!(1.5), json!([1]), json!({}), json!(true)] {
            let request = json!({ "jsonrpc": "2.0", "id": id, "method": "ping" });
            let resp = handle(&cfg, None, &request).unwrap();
            assert_eq!(resp["error"]["code"], -32600, "{id}");
            assert_eq!(resp["id"], Value::Null);
        }
        for id in [json!(7), json!("a")] {
            let request = json!({ "jsonrpc": "2.0", "id": id, "method": "ping" });
            assert_eq!(handle(&cfg, None, &request).unwrap()["id"], id);
        }
    }

    #[test]
    fn another_jsonrpc_version_is_an_invalid_request() {
        let cfg = Config::default();
        let request = json!({ "jsonrpc": "1.0", "id": 3, "method": "ping" });
        let resp = handle(&cfg, None, &request).unwrap();
        assert_eq!(resp["error"]["code"], -32600);
        assert_eq!(resp["id"], 3);
    }

    /// The JSON-RPC 2.0 spec requires the version member; a message without it
    /// is not the protocol and is refused like one with another version.
    #[test]
    fn a_request_without_the_jsonrpc_version_is_an_invalid_request() {
        let cfg = Config::default();
        let request = json!({ "id": 4, "method": "ping" });
        let resp = handle(&cfg, None, &request).unwrap();
        assert_eq!(resp["error"]["code"], -32600);
        assert_eq!(resp["id"], 4);
    }

    #[test]
    fn initialize_reports_server_info() {
        let cfg = Config::default();
        let resp = handle(&cfg, None, &req("initialize", json!({}))).unwrap();
        assert_eq!(resp["result"]["serverInfo"]["name"], "ripsem");
        assert_eq!(resp["result"]["capabilities"]["tools"], json!({}));
    }

    /// Claude Code defers tool descriptions behind its tool search, so the
    /// instructions are what tells the model the tool is there.
    #[test]
    fn initialize_tells_the_agent_when_to_search() {
        let cfg = Config::default();
        let resp = handle(&cfg, None, &req("initialize", json!({}))).unwrap();
        let text = resp["result"]["instructions"].as_str().unwrap();
        assert!(text.contains("call the `search` tool"), "got: {text}");
        assert!(
            text.contains("`find_callers` and `find_callees`"),
            "got: {text}"
        );
        assert!(!text.contains('\n'), "got: {text}");
    }

    fn negotiated(params: Value) -> Value {
        let cfg = Config::default();
        handle(&cfg, None, &req("initialize", params)).unwrap()["result"]["protocolVersion"].clone()
    }

    #[test]
    fn initialize_answers_with_the_version_the_client_asked_for() {
        for version in PROTOCOL_VERSIONS {
            assert_eq!(negotiated(json!({ "protocolVersion": version })), version);
        }
    }

    #[test]
    fn initialize_offers_the_newest_version_for_one_it_does_not_speak() {
        assert_eq!(
            negotiated(json!({ "protocolVersion": "2099-01-01" })),
            "2025-11-25"
        );
        assert_eq!(
            negotiated(json!({ "protocolVersion": 20241105 })),
            "2025-11-25"
        );
        assert_eq!(negotiated(json!({})), "2025-11-25");
    }

    /// A 2026-07-28 client probes with `server/discover` and falls back to
    /// `initialize` on any error that is not one of that revision's own.
    #[test]
    fn a_probe_for_the_stateless_revision_is_method_not_found() {
        let cfg = Config::default();
        let resp = handle(&cfg, None, &req("server/discover", json!({}))).unwrap();
        assert_eq!(resp["error"]["code"], -32601);
    }

    #[test]
    fn a_batch_is_answered_with_the_responses_of_its_requests() {
        let cfg = Config::default();
        let batch = json!([
            { "jsonrpc": "2.0", "id": 1, "method": "ping" },
            { "jsonrpc": "2.0", "method": "notifications/initialized" },
            { "jsonrpc": "2.0", "id": "two", "method": "tools/list" }
        ]);
        let resp = reply(&cfg, None, &batch).unwrap();
        let responses = resp.as_array().unwrap();
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0]["id"], 1);
        assert_eq!(responses[1]["id"], "two");
        assert_eq!(responses[1]["result"]["tools"][0]["name"], "search");

        let notes = json!([{ "jsonrpc": "2.0", "method": "notifications/initialized" }]);
        assert!(reply(&cfg, None, &notes).is_none());
        assert_eq!(
            reply(&cfg, None, &json!([])).unwrap()["error"]["code"],
            -32600
        );
    }

    #[test]
    fn tools_list_exposes_search_and_index_status() {
        let cfg = Config::default();
        let resp = handle(&cfg, None, &req("tools/list", json!({}))).unwrap();
        let tools = resp["result"]["tools"].as_array().unwrap();
        let names: Vec<&Value> = tools.iter().map(|t| &t["name"]).collect();
        assert_eq!(
            names,
            [
                "search",
                "find_similar",
                "outline",
                "symbol",
                "index_status",
                "find_callers",
                "find_callees"
            ]
        );
        let status = &tools[4]["inputSchema"];
        assert_eq!(status["type"], "object");
        assert_eq!(status["additionalProperties"], false);
        assert!(status.get("required").is_none());
    }

    /// An agent that has one hit in hand must be told which tool finds its
    /// copies, and an agent that has a question must be told it is not the
    /// other one's job.
    #[test]
    fn the_two_search_tools_say_when_to_reach_for_each_other() {
        let cfg = Config::default();
        let resp = handle(&cfg, None, &req("tools/list", json!({}))).unwrap();
        let tools = resp["result"]["tools"].as_array().unwrap();
        let description = |name: &str| -> &str {
            tools.iter().find(|t| t["name"] == name).unwrap()["description"]
                .as_str()
                .unwrap()
        };
        assert!(
            description("search").contains("`find_similar`"),
            "{}",
            description("search")
        );
        assert!(
            description("find_similar").contains("`search`"),
            "{}",
            description("find_similar")
        );
    }

    /// Both tools only read, so a client need not ask before each call. The
    /// annotations are hints in fields a 2024-11-05 client does not know and
    /// ignores: what that revision requires of a tool is untouched.
    #[test]
    fn both_tools_are_marked_as_changing_nothing_the_user_owns() {
        let cfg = Config::default();
        let resp = handle(&cfg, None, &req("tools/list", json!({}))).unwrap();
        for tool in resp["result"]["tools"].as_array().unwrap() {
            let name = tool["name"].as_str().unwrap();
            let hints = &tool["annotations"];
            assert_eq!(hints["readOnlyHint"], true, "{name}");
            assert_eq!(hints["destructiveHint"], false, "{name}");
            assert_eq!(hints["idempotentHint"], true, "{name}");
            assert_eq!(hints["openWorldHint"], false, "{name}");
            let title = tool["title"].as_str().unwrap();
            assert!(!title.is_empty() && title != name, "{name}");
            assert_eq!(hints["title"], tool["title"], "{name}");
            let mut fields: Vec<&str> = tool
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            fields.sort_unstable();
            let mut expected = vec![
                "annotations",
                "description",
                "inputSchema",
                "name",
                "outputSchema",
                "title",
            ];
            expected.sort_unstable();
            assert_eq!(fields, expected, "{name}");
        }
    }

    fn call_tool(config: &Config, name: &str, arguments: Value) -> Value {
        let request = req(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        handle(config, None, &request).unwrap()
    }

    /// An agent that is told there is no index, or finds nothing it expects,
    /// can ask what the index holds and whether it is behind the tree.
    #[test]
    fn index_status_reports_what_the_index_holds_and_how_far_behind_it_is() {
        let dir = crate::testutil::TempDir::new();
        dir.write("auth.rs", "fn authenticate(user) { verify password }");
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();

        let report = |config: &Config| -> Value {
            let resp = call_tool(config, "index_status", json!({}));
            assert_eq!(resp["result"]["isError"], false, "{resp}");
            let text = resp["result"]["content"][0]["text"].as_str().unwrap();
            serde_json::from_str(text).unwrap()
        };
        let before = report(&config);
        assert_eq!(before["schema"], "ripsem/status/v1");
        assert_eq!(before["index"]["present"], false);

        pipeline::index_repo(&config, false).unwrap();
        let built = report(&config);
        assert_eq!(built["index"]["present"], true);
        assert_eq!(built["index"]["files"], 1);
        assert_eq!(built["index"]["drift"]["added"], 0);

        dir.write("new.rs", "fn added() {}");
        let behind = report(&config);
        assert_eq!(behind["index"]["drift"]["added"], 1);
        assert!(behind["updating"].is_boolean(), "{behind}");
    }

    /// A client that has picked a file lists its declarations before reading
    /// any of its lines, and the same declarations come back as text and as
    /// structured content.
    #[cfg(feature = "treesitter")]
    #[test]
    fn outline_lists_the_declarations_of_a_file_in_order() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "auth.rs",
            "pub struct Session {\n    token: String,\n}\n\nimpl Session {\n    pub fn refresh(&mut self) {}\n}\n",
        );
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let resp = call_tool(&config, "outline", json!({ "path": "auth.rs" }));
        assert_eq!(resp["result"]["isError"], false, "{resp}");
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("1-3  struct Session"), "{text}");
        assert!(text.contains("fn Session::refresh"), "{text}");
        let rows = &resp["result"]["structuredContent"]["declarations"];
        assert_eq!(rows[0]["kind"], "struct");
        assert_eq!(rows[0]["symbol"], "Session");
        assert_eq!(rows[0]["start_line"], 1);
        assert_eq!(rows[0]["end_line"], 3);
        assert_eq!(rows.as_array().unwrap().len(), 3, "{rows}");
    }

    /// A `path:line` copied from a search hit is answered with the file to send
    /// instead, as the CLI answers it.
    #[test]
    fn outline_refuses_a_line_range_and_names_the_file() {
        let dir = crate::testutil::TempDir::new();
        dir.write("auth.rs", "fn authenticate(user) {}");
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let resp = call_tool(&config, "outline", json!({ "path": "auth.rs:1-1" }));
        assert_eq!(resp["result"]["isError"], true, "{resp}");
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("names lines") && text.contains("send auth.rs"),
            "{text}"
        );
    }

    /// A directory, a path the index leaves out and an unknown argument are
    /// tool errors the client can correct, not protocol errors.
    #[test]
    fn outline_refuses_a_directory_a_missing_file_and_unknown_arguments() {
        let dir = crate::testutil::TempDir::new();
        dir.write("src/auth.rs", "fn authenticate(user) {}");
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let failure = |arguments: Value| -> String {
            let resp = call_tool(&config, "outline", arguments);
            assert_eq!(resp["result"]["isError"], true, "{resp}");
            resp["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert!(
            failure(json!({ "path": "src" })).contains("is a directory"),
            "directory"
        );
        assert!(
            failure(json!({ "path": "src/nope.rs" })).contains("not in the index"),
            "missing"
        );
        assert!(
            failure(json!({ "path": "src/auth.rs", "line": 1 }))
                .contains("unknown argument 'line'"),
            "unknown"
        );
        assert!(failure(json!({})).contains("missing 'path'"), "absent");
    }

    /// A client that knows a name asks where it is declared, and gets each
    /// file and line range back, and only a line of text when no file declares
    /// it.
    #[cfg(feature = "treesitter")]
    #[test]
    fn symbol_lists_the_files_that_declare_a_name() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "auth.rs",
            "pub struct Session {\n    token: String,\n}\n\nimpl Session {\n    pub fn refresh(&mut self) {}\n}\n",
        );
        dir.write("cache.rs", "fn refresh() {}\n");
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let resp = call_tool(&config, "symbol", json!({ "name": "refresh" }));
        assert_eq!(resp["result"]["isError"], false, "{resp}");
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(
            text,
            "auth.rs:6-6  fn Session::refresh\ncache.rs:1-1  fn refresh"
        );
        let rows = &resp["result"]["structuredContent"]["declarations"];
        assert_eq!(rows.as_array().unwrap().len(), 2, "{rows}");
        assert_eq!(rows[0]["path"], "auth.rs");
        assert_eq!(rows[0]["symbol"], "Session::refresh");

        let none = call_tool(&config, "symbol", json!({ "name": "absent" }));
        assert_eq!(none["result"]["isError"], false, "{none}");
        assert_eq!(
            none["result"]["content"][0]["text"],
            "no declaration named absent in the index"
        );
        assert!(
            none["result"]["structuredContent"]["declarations"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }

    /// A dot between the parts of a name finds the same declarations as `::`.
    #[cfg(feature = "treesitter")]
    #[test]
    fn symbol_reads_a_dot_as_the_separator_of_a_qualified_name() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "auth.rs",
            "pub struct Session {\n    token: String,\n}\n\nimpl Session {\n    pub fn refresh(&mut self) {}\n}\n",
        );
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let resp = call_tool(&config, "symbol", json!({ "name": "Session.refresh" }));
        assert_eq!(resp["result"]["isError"], false, "{resp}");
        assert_eq!(
            resp["result"]["content"][0]["text"],
            "auth.rs:6-6  fn Session::refresh"
        );
    }

    /// `find_similar` reads a `line` that only closes a declaration as that
    /// declaration, as `similar path:line` does, and leaves its own places out.
    #[cfg(feature = "treesitter")]
    #[test]
    fn find_similar_of_a_closing_line_is_its_innermost_declaration() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "src/auth.rs",
            "pub struct Session {\n    token: String,\n}\n\nimpl Session {\n    pub fn refresh(&mut self, token: &str) -> bool {\n        self.token = token.to_string();\n        token.len() > 8\n    }\n\n    pub fn expired(&self) -> bool {\n        self.token.is_empty()\n    }\n}\n",
        );
        dir.write(
            "src/cache.rs",
            "pub struct Cache {\n    items: Vec<String>,\n}\n\nimpl Cache {\n    pub fn renew(&mut self, token: &str) -> bool {\n        self.items.push(token.to_string());\n        token.len() > 8\n    }\n}\n",
        );
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let resp = call_tool(
            &config,
            "find_similar",
            json!({ "path": "src/auth.rs", "line": 14 }),
        );
        assert_eq!(resp["result"]["isError"], false, "{resp}");
        let hits = resp["result"]["structuredContent"]["hits"]
            .as_array()
            .unwrap();
        assert!(hits.iter().any(|h| h["path"] == "src/cache.rs"), "{hits:?}");
        for hit in hits.iter().filter(|h| h["path"] == "src/auth.rs") {
            let (start, end) = (
                hit["start_line"].as_u64().unwrap(),
                hit["end_line"].as_u64().unwrap(),
            );
            assert!(end < 5 || start > 14, "a place of the impl itself: {hit}");
        }
    }

    /// A `path` that is a declaration's name, not a file, finds the places of
    /// that declaration as `symbol` finds it: one gives its span, several are
    /// listed for the agent to pick from.
    #[cfg(feature = "treesitter")]
    #[test]
    fn find_similar_takes_a_symbol_name_in_its_path_as_symbol_finds_it() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "src/auth.rs",
            "pub struct Session {\n    token: String,\n}\n\nimpl Session {\n    pub fn refresh(&mut self, token: &str) -> bool {\n        self.token = token.to_string();\n        token.len() > 8\n    }\n\n    pub fn expired(&self) -> bool {\n        self.token.is_empty()\n    }\n}\n",
        );
        dir.write(
            "src/cache.rs",
            "pub struct Cache {\n    items: Vec<String>,\n}\n\nimpl Cache {\n    pub fn refresh(&mut self, token: &str) -> bool {\n        self.items.push(token.to_string());\n        token.len() > 8\n    }\n}\n",
        );
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let hits_of = |args: Value| -> Value {
            let resp = call_tool(&config, "find_similar", args.clone());
            assert_eq!(resp["result"]["isError"], false, "{args}: {resp}");
            resp["result"]["structuredContent"]["hits"].clone()
        };
        let by_span = hits_of(json!({ "path": "src/auth.rs", "line": 6, "end_line": 9 }));
        assert!(!by_span.as_array().unwrap().is_empty());
        assert_eq!(hits_of(json!({ "path": "Session::refresh" })), by_span);

        let several = call_tool(&config, "find_similar", json!({ "path": "refresh" }));
        assert_eq!(several["result"]["isError"], true, "{several}");
        let text = several["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("declared 2 times"), "{text}");
        assert!(text.contains("src/cache.rs:6"), "{text}");
    }

    /// A place written as a suffix on `path`, as on the command line, finds the
    /// same places as the `line` and `end_line` arguments; giving both is an error.
    #[cfg(feature = "treesitter")]
    #[test]
    fn find_similar_takes_a_line_suffix_on_the_path_as_the_command_line_does() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "src/auth.rs",
            "pub struct Session {\n    token: String,\n}\n\nimpl Session {\n    pub fn refresh(&mut self, token: &str) -> bool {\n        self.token = token.to_string();\n        token.len() > 8\n    }\n\n    pub fn expired(&self) -> bool {\n        self.token.is_empty()\n    }\n}\n",
        );
        dir.write(
            "src/cache.rs",
            "pub struct Cache {\n    items: Vec<String>,\n}\n\nimpl Cache {\n    pub fn renew(&mut self, token: &str) -> bool {\n        self.items.push(token.to_string());\n        token.len() > 8\n    }\n}\n",
        );
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let hits_of = |args: Value| -> Value {
            let resp = call_tool(&config, "find_similar", args.clone());
            assert_eq!(resp["result"]["isError"], false, "{args}: {resp}");
            let hits = resp["result"]["structuredContent"]["hits"].clone();
            assert!(!hits.as_array().unwrap().is_empty(), "{args}: {resp}");
            hits
        };
        assert_eq!(
            hits_of(json!({ "path": "src/auth.rs:7" })),
            hits_of(json!({ "path": "src/auth.rs", "line": 7 })),
        );
        assert_eq!(
            hits_of(json!({ "path": "src/auth.rs:7:9" })),
            hits_of(json!({ "path": "src/auth.rs", "line": 7 })),
        );
        assert_eq!(
            hits_of(json!({ "path": "src/auth.rs:5-9" })),
            hits_of(json!({ "path": "src/auth.rs", "line": 5, "end_line": 9 })),
        );
        for args in [
            json!({ "path": "src/auth.rs:7", "line": 7 }),
            json!({ "path": "src/auth.rs:5-9", "line": 5, "end_line": 9 }),
        ] {
            let resp = call_tool(&config, "find_similar", args.clone());
            assert_eq!(resp["result"]["isError"], true, "{args}: {resp}");
            let text = resp["result"]["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("not both"), "{args}: {text}");
        }
    }

    /// A place with a colon and no line is malformed, as on the command line,
    /// and is not looked up as a file whose name ends in a colon.
    #[cfg(feature = "treesitter")]
    #[test]
    fn find_similar_refuses_a_trailing_colon_as_the_command_line_does() {
        let dir = crate::testutil::TempDir::new();
        dir.write("src/x.rs", "fn one() {}\n");
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let resp = call_tool(&config, "find_similar", json!({ "path": "src/x.rs:" }));
        assert_eq!(resp["result"]["isError"], true, "{resp}");
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("malformed place"), "{text}");
    }

    /// A directory is refused by `find_similar` as the command line refuses it,
    /// rather than reported as a file the index does not hold.
    #[cfg(feature = "treesitter")]
    #[test]
    fn find_similar_refuses_a_directory_as_the_command_line_does() {
        let dir = crate::testutil::TempDir::new();
        dir.write("src/auth.rs", "fn verify() {}\n");
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let resp = call_tool(&config, "find_similar", json!({ "path": "src" }));
        assert_eq!(resp["result"]["isError"], true, "{resp}");
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("src is a directory"), "{text}");

        // The root is a directory too, and both tools say so as the command
        // line does.
        for tool in ["find_similar", "outline"] {
            for root in [".", "./"] {
                let resp = call_tool(&config, tool, json!({ "path": root }));
                let text = resp["result"]["content"][0]["text"].as_str().unwrap();
                assert!(text.contains(&format!("{root} is a directory")), "{text}");
            }
        }
        let resp = call_tool(&config, "outline", json!({ "path": " " }));
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("the file name is empty"), "{text}");
    }

    /// The name an agent sent is echoed back in the answer, so a control
    /// character in it is escaped as the other tools escape their text.
    #[cfg(feature = "treesitter")]
    #[test]
    fn symbol_escapes_a_control_character_in_the_name_it_echoes() {
        let dir = crate::testutil::TempDir::new();
        dir.write("auth.rs", "fn refresh() {}\n");
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let none = call_tool(&config, "symbol", json!({ "name": "absent\nFAKE" }));
        assert_eq!(
            none["result"]["content"][0]["text"],
            "no declaration named absent\\u{a}FAKE in the index"
        );
    }

    /// The filters narrow the declarations to the files a search with them
    /// would keep, and a filter that keeps no indexed file is a tool error.
    #[cfg(feature = "treesitter")]
    #[test]
    fn symbol_narrows_its_answer_by_the_search_filters() {
        let dir = crate::testutil::TempDir::new();
        dir.write("src/auth.rs", "pub fn refresh() {}\n");
        dir.write("tools/sync.py", "def refresh():\n    pass\n");
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let paths = |arguments: Value| -> Vec<String> {
            let resp = call_tool(&config, "symbol", arguments);
            assert_eq!(resp["result"]["isError"], false, "{resp}");
            resp["result"]["structuredContent"]["declarations"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["path"].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(
            paths(json!({ "name": "refresh", "path": "src" })),
            ["src/auth.rs"]
        );
        assert_eq!(
            paths(json!({ "name": "refresh", "lang": "py" })),
            ["tools/sync.py"]
        );
        assert_eq!(
            paths(json!({ "name": "refresh", "glob": ["!*.py"] })),
            ["src/auth.rs"]
        );

        let nowhere = call_tool(
            &config,
            "symbol",
            json!({ "name": "refresh", "path": "nowhere" }),
        );
        assert_eq!(nowhere["result"]["isError"], true, "{nowhere}");
        assert!(
            nowhere["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("nothing is indexed under 'nowhere'")
        );
    }

    /// A call without a usable name, or with an argument the schema does not
    /// have, is a tool error the client can correct.
    #[test]
    fn symbol_refuses_a_missing_or_blank_name_and_unknown_arguments() {
        let config = Config::default();
        let failure = |arguments: Value| -> String {
            let resp = call_tool(&config, "symbol", arguments);
            assert_eq!(resp["result"]["isError"], true, "{resp}");
            resp["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert!(failure(json!({})).contains("missing 'name'"));
        assert!(failure(json!({ "name": "  " })).contains("is empty"));
        assert!(failure(json!({ "name": 7 })).contains("must be a string"));
        assert!(failure(json!({ "name": "x", "line": 3 })).contains("unknown argument 'line'"));
        assert!(failure(json!({ "name": "x", "since": 3 })).contains("'since' must be a string"));
    }

    #[test]
    fn symbol_looks_up_its_name_without_the_space_around_it() {
        let call = parse_symbol(&json!({ "name": "  refresh\t" }), Path::new("/repo")).unwrap();
        assert_eq!(call.name, "refresh");
    }

    /// The drift an agent is told is what a search would update: a file whose
    /// size and time are what the index stored is not read, unless the server
    /// was started to hash every file.
    #[test]
    fn index_status_trusts_a_stat_as_a_search_does() {
        let dir = crate::testutil::TempDir::new();
        dir.write("auth.rs", "alpha bravo charlie");
        let path = dir.path().join("auth.rs");
        let set_modified = |time| {
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(time)
                .unwrap();
        };
        let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
        set_modified(aged);
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        dir.write("auth.rs", "omega bravo charlie");
        set_modified(aged);
        let modified = |config: &Config| -> u64 {
            let resp = call_tool(config, "index_status", json!({}));
            let text = resp["result"]["content"][0]["text"].as_str().unwrap();
            let report: Value = serde_json::from_str(text).unwrap();
            report["index"]["drift"]["modified"].as_u64().unwrap()
        };
        assert_eq!(modified(&config), 0);
        let hashing = Config {
            hash_all: true,
            ..config
        };
        assert_eq!(modified(&hashing), 1);
    }

    /// An index cut by an older chunker still answers, and `index_status` says
    /// its chunks are due a recut until an index run makes them current.
    #[test]
    fn an_index_cut_by_an_older_chunker_answers_and_says_it_is_due_a_recut() {
        let dir = crate::testutil::TempDir::new();
        dir.write("auth.rs", "fn authenticate(user) { verify password }");
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();
        let mut older = crate::index::Index::load(&config.index_path()).unwrap();
        older.chunking = crate::chunk::Chunking::default();
        older.save(&config.index_path()).unwrap();

        let searched = call_tool(&config, "search", json!({ "query": "authenticate" }));
        assert_eq!(searched["result"]["isError"], false, "{searched}");
        let text = searched["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("auth.rs:1-1"), "got: {text}");

        let status = |config: &Config| -> Value {
            let resp = call_tool(config, "index_status", json!({}));
            assert_eq!(resp["result"]["isError"], false, "{resp}");
            resp["result"]["structuredContent"]["index"]["rechunk"].clone()
        };
        assert_eq!(status(&config), true);

        pipeline::index_repo(&config, false).unwrap();
        assert_eq!(status(&config), false);
    }

    #[test]
    fn index_status_takes_no_arguments() {
        let cfg = Config::default();
        let resp = call_tool(&cfg, "index_status", json!({ "verbose": true }));
        assert_eq!(resp["result"]["isError"], true);
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("unknown argument 'verbose'"), "got: {text}");
        let resp = call_tool(&cfg, "index_status", Value::Null);
        assert_eq!(resp["result"]["isError"], false, "{resp}");
    }

    #[test]
    fn unknown_method_is_an_error() {
        let cfg = Config::default();
        let resp = handle(&cfg, None, &req("nope", json!({}))).unwrap();
        assert_eq!(resp["error"]["code"], -32601);
    }

    #[test]
    fn notification_without_id_is_ignored() {
        let cfg = Config::default();
        let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        assert!(handle(&cfg, None, &note).is_none());
    }

    /// A missing argument goes back to the model as a tool error it can act on.
    #[test]
    fn call_without_query_is_a_tool_error() {
        let cfg = Config::default();
        let resp = handle(
            &cfg,
            None,
            &req("tools/call", json!({ "name": "search", "arguments": {} })),
        )
        .unwrap();
        assert_eq!(resp["result"]["isError"], true);
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("missing 'query'"), "got: {text}");
    }

    #[test]
    fn call_with_an_empty_query_is_a_tool_error() {
        let cfg = Config::default();
        let resp = handle(
            &cfg,
            None,
            &req(
                "tools/call",
                json!({ "name": "search", "arguments": { "query": " " } }),
            ),
        )
        .unwrap();
        assert_eq!(resp["result"]["isError"], true);
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("'query' is empty"), "got: {text}");
    }

    fn tool_error(arguments: Value) -> String {
        let cfg = Config::default();
        let resp = handle(
            &cfg,
            None,
            &req(
                "tools/call",
                json!({ "name": "search", "arguments": arguments }),
            ),
        )
        .unwrap();
        assert_eq!(resp["result"]["isError"], true, "{arguments}: {resp}");
        resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn a_limit_outside_the_schema_is_a_tool_error() {
        for limit in [
            json!(-1),
            json!(0),
            json!(51),
            json!(1e12),
            json!(2.5),
            json!("10"),
        ] {
            let text = tool_error(json!({ "query": "x", "limit": limit }));
            assert!(
                text.contains("'limit' must be a whole number from 1 to 50"),
                "{limit}: {text}"
            );
        }
    }

    #[test]
    fn a_limit_inside_the_schema_is_taken() {
        let root = Path::new("/repo");
        let limit = |args: Value| parse_call(&args, root).unwrap().limit;
        assert_eq!(limit(json!({ "query": "x" })), 5);
        assert_eq!(limit(json!({ "query": "x", "limit": null })), 5);
        assert_eq!(limit(json!({ "query": "x", "limit": 1 })), 1);
        assert_eq!(limit(json!({ "query": "x", "limit": 50 })), 50);
        assert_eq!(limit(json!({ "query": "x", "limit": 8.0 })), 8);
    }

    #[test]
    fn a_min_score_outside_the_schema_is_a_tool_error() {
        for min_score in [json!("high"), json!(true), json!(-0.1), json!(1.5)] {
            let text = tool_error(json!({ "query": "x", "min_score": min_score }));
            assert!(
                text.contains("'min_score' must be a number from 0 to 1"),
                "{min_score}: {text}"
            );
        }
    }

    #[test]
    fn arguments_of_the_wrong_type_are_a_tool_error() {
        let text = tool_error(json!({ "query": 7 }));
        assert!(text.contains("'query' must be a string"), "got: {text}");
        let text = tool_error(json!({ "query": "x", "path": 7 }));
        assert!(
            text.contains("'path' must be a string or an array of strings"),
            "got: {text}"
        );
        let text = tool_error(json!("find the parser"));
        assert!(text.contains("must be an object"), "got: {text}");
    }

    #[test]
    fn lang_and_glob_take_a_string_or_an_array() {
        let root = Path::new("/repo");
        let scope = |args: Value| parse_call(&args, root).unwrap().scope.unwrap();

        let one = scope(json!({ "query": "x", "lang": "rust" }));
        assert!(one.admits("src/a.rs") && !one.admits("src/a.py"));
        let many = scope(json!({ "query": "x", "lang": ["py", "toml"] }));
        assert!(many.admits("a.py") && many.admits("Cargo.toml") && !many.admits("a.rs"));

        let one = scope(json!({ "query": "x", "glob": "*.rs" }));
        assert!(one.admits("src/a.rs") && !one.admits("src/a.md"));
        let many = scope(json!({ "query": "x", "glob": ["*.rs", "!*_test.rs"] }));
        assert!(many.admits("a.rs") && !many.admits("a_test.rs"));

        let all = scope(json!({ "query": "x", "path": "src", "lang": "rs", "glob": "!gen/" }));
        assert!(all.admits("src/a.rs") && !all.admits("src/gen/a.rs") && !all.admits("lib/a.rs"));
        let args = json!({ "query": "x", "lang": null, "glob": [] });
        assert!(parse_call(&args, root).unwrap().scope.is_none());
    }

    #[test]
    fn a_lang_or_glob_of_the_wrong_shape_is_a_tool_error() {
        for name in ["lang", "glob"] {
            for bad in [json!(7), json!(true), json!({ "a": 1 }), json!(["rust", 1])] {
                let text = tool_error(json!({ "query": "x", name: bad }));
                assert!(text.contains(&format!("'{name}' must")), "{bad}: {text}");
            }
        }
        let text = tool_error(json!({ "query": "x", "lang": "" }));
        assert!(text.contains("names no language"), "{text}");
        let text = tool_error(json!({ "query": "x", "glob": ["*.rs", "src/[a"] }));
        assert!(text.contains("invalid glob 'src/[a'"), "{text}");
    }

    /// An argument the schema does not name would otherwise be dropped, and
    /// the model would take the default for what it asked.
    #[test]
    fn an_unknown_argument_is_a_tool_error() {
        let text = tool_error(json!({ "query": "x", "top_k": 20 }));
        assert!(text.contains("unknown argument 'top_k'"), "got: {text}");
    }

    #[test]
    fn the_schema_states_the_bounds_it_enforces() {
        let schema = &tool_schema()["inputSchema"];
        assert_eq!(schema["properties"]["limit"]["minimum"], 1);
        assert_eq!(schema["properties"]["limit"]["maximum"], MAX_LIMIT);
        let default = schema["properties"]["limit"]["default"].clone();
        assert_eq!(default, DEFAULT_LIMIT);
        let args = json!({ "query": "x" });
        assert_eq!(
            parse_call(&args, Path::new("/repo")).unwrap().limit,
            DEFAULT_LIMIT
        );
        assert_eq!(schema["properties"]["min_score"]["minimum"], 0);
        assert_eq!(schema["properties"]["min_score"]["maximum"], 1);
        assert_eq!(schema["additionalProperties"], false);
        let named: Vec<&str> = schema["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(named.len(), ARGUMENTS.len());
        assert!(ARGUMENTS.iter().all(|a| named.contains(a)));
    }

    #[test]
    fn call_to_unknown_tool_is_rejected() {
        let cfg = Config::default();
        let resp = handle(
            &cfg,
            None,
            &req("tools/call", json!({ "name": "other", "arguments": {} })),
        )
        .unwrap();
        assert_eq!(resp["error"]["code"], -32602);
        let message = resp["error"]["message"].as_str().unwrap();
        assert!(message.contains("unknown tool 'other'"), "got: {message}");
        let listed = handle(&cfg, None, &req("tools/list", json!({}))).unwrap();
        for tool in listed["result"]["tools"].as_array().unwrap() {
            let name = tool["name"].as_str().unwrap();
            assert!(message.contains(&format!("'{name}'")), "got: {message}");
        }
    }

    /// A `name` of the wrong type is named as the bad field. Calling it missing
    /// sends the client looking for a field it did send.
    #[test]
    fn a_tool_name_that_is_not_a_string_is_named_as_the_bad_field() {
        let cfg = Config::default();
        let resp = handle(&cfg, None, &req("tools/call", json!({ "name": 7 }))).unwrap();
        assert_eq!(resp["error"]["code"], -32602);
        let message = resp["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("'name' must be a string, not 7"),
            "got: {message}"
        );

        let resp = handle(&cfg, None, &req("tools/call", json!({}))).unwrap();
        assert_eq!(resp["error"]["message"], "missing tool name");
    }

    #[test]
    fn a_message_without_a_method_is_an_invalid_request() {
        let cfg = Config::default();
        for message in [
            json!({ "jsonrpc": "2.0", "id": 3 }),
            json!({ "jsonrpc": "2.0", "id": 3, "method": 7 }),
            json!(5),
        ] {
            let resp = handle(&cfg, None, &message).unwrap();
            assert_eq!(resp["error"]["code"], -32600, "{message}");
        }
        assert_eq!(
            handle(&cfg, None, &json!({ "jsonrpc": "2.0", "id": 3 })).unwrap()["id"],
            3
        );
        let response = json!({ "jsonrpc": "2.0", "id": 9, "result": {} });
        assert!(handle(&cfg, None, &response).is_none());
    }

    #[test]
    fn scope_prefix_normalizes_relative_paths() {
        let root = Path::new("/repo");
        let scope = |raw: &str| scope_prefix(raw, root).unwrap();
        assert_eq!(scope("src/embed"), Some("src/embed".into()));
        assert_eq!(scope("src\\embed\\"), Some("src/embed".into()));
        assert_eq!(scope("."), None);
        assert_eq!(scope("  "), None);
        assert_eq!(scope("./src/"), Some("src".into()));
        assert_eq!(scope(".\\src\\embed"), Some("src/embed".into()));
        assert_eq!(scope("src/../docs/./api"), Some("docs/api".into()));
        assert_eq!(scope("src/.."), None);
    }

    #[test]
    fn a_scope_that_leaves_the_root_is_refused() {
        let root = Path::new("/repo");
        assert!(scope_prefix("..", root).is_err());
        assert!(scope_prefix("src/../../other", root).is_err());
    }

    /// The root is canonical (`\\?\C:\…` on Windows) and a typed path is not;
    /// the mismatch must not drop the scope.
    #[test]
    fn an_absolute_scope_is_matched_against_the_canonical_root() {
        use crate::testutil::TempDir;

        let dir = TempDir::new();
        dir.write("src/embed/mod.rs", "fn build() {}");
        let root = dir.path().canonicalize().unwrap();

        let inside = dir.path().join("src").join("embed");
        assert_eq!(
            scope_prefix(&inside.to_string_lossy(), &root).unwrap(),
            Some("src/embed".into())
        );
        let elsewhere = std::env::temp_dir();
        let err = scope_prefix(&elsewhere.to_string_lossy(), &root).unwrap_err();
        assert!(err.to_string().contains("outside"), "got: {err}");
    }

    #[cfg(windows)]
    #[test]
    fn a_network_scope_is_refused_without_resolving_it() {
        let root = std::env::temp_dir().canonicalize().unwrap();
        for raw in [r"\\host.invalid\share\src", "//host.invalid/share/src"] {
            let err = scope_prefix(raw, &root).unwrap_err();
            assert!(err.to_string().contains("outside"), "{raw}: {err}");
        }
    }

    #[test]
    fn a_search_scoped_outside_the_root_is_a_tool_error() {
        let cfg = Config::default();
        let resp = handle(
            &cfg,
            None,
            &req(
                "tools/call",
                json!({ "name": "search", "arguments": { "query": "x", "path": "../elsewhere" } }),
            ),
        )
        .unwrap();
        assert_eq!(resp["result"]["isError"], true);
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("outside"), "got: {text}");
    }

    #[test]
    fn result_text_lists_hits() {
        let hits = vec![pipeline::SearchHit {
            path: "a.rs".into(),
            start_line: 1,
            end_line: 4,
            score: 0.5,
            snippet: "fn main() {}".into(),
            symbol: None,
        }];
        let value = tool_result(&hits);
        let text = value["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("a.rs:1-4"));
        assert!(!text.contains("score"));
        assert!(!text.contains("0.500"));
        assert_eq!(value["isError"], false);
    }

    #[test]
    fn result_text_names_the_declaration_when_known() {
        let hits = vec![pipeline::SearchHit {
            path: "src/pipeline.rs".into(),
            start_line: 258,
            end_line: 293,
            score: 0.8,
            snippet: "let qv = self.embedder()?".into(),
            symbol: Some(crate::symbol::Symbol {
                kind: "fn".into(),
                name: "Searcher::query_scoped".into(),
            }),
        }];
        let text = tool_result(&hits)["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            text.contains("src/pipeline.rs:258-293 fn Searcher::query_scoped"),
            "got: {text}"
        );
    }

    /// A control character in a file, its name or its declaration is written
    /// as an escape in the tool's text, so a repository cannot reach an agent's
    /// terminal through a search result.
    #[test]
    fn result_text_escapes_control_characters() {
        let hits = vec![pipeline::SearchHit {
            path: "evil\u{1b}[31m.rs".into(),
            start_line: 1,
            end_line: 1,
            score: 1.0,
            snippet: "\u{1b}[31mRED\u{1b}[0m\nnext line".into(),
            symbol: Some(crate::symbol::Symbol {
                kind: "fn".into(),
                name: "evil\u{1b}".into(),
            }),
        }];
        let text = tool_result(&hits)["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            !text.contains('\u{1b}'),
            "the escape must not reach the text raw: {text:?}"
        );
        assert!(
            text.contains("\\u{1b}"),
            "the control character is written as an escape: {text:?}"
        );
        assert!(
            text.contains("RED\\u{1b}[0m\nnext line"),
            "the snippet keeps its lines: {text:?}"
        );
    }

    fn make_hit(path: &str, start: usize, end: usize, score: f32) -> pipeline::SearchHit {
        pipeline::SearchHit {
            path: path.into(),
            start_line: start,
            end_line: end,
            score,
            snippet: "x".into(),
            symbol: None,
        }
    }

    #[test]
    fn mcp_apply_min_score_filters() {
        let hits = vec![make_hit("a.rs", 1, 2, 0.9), make_hit("a.rs", 3, 4, 0.3)];
        let kept = apply_min_score(hits, Some(0.5));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].score, 0.9);
    }

    /// The server can start before `ripsem index` has run, and must pick the
    /// index up once it appears.
    #[test]
    fn the_index_is_held_as_soon_as_there_is_one() {
        use crate::config::Backend;
        use crate::testutil::TempDir;

        let dir = TempDir::new();
        dir.write("auth.rs", "fn authenticate(user) { verify password }");
        let mut config = Config {
            backend: Backend::Hash,
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        config.save().unwrap();

        let mut session = None;
        let mut tried = None;
        hold_the_index(&mut session, &mut tried, &mut config);
        assert!(session.is_none(), "there is no index to hold yet");
        assert!(
            tried.is_none(),
            "a missing index is not an attempt worth remembering"
        );

        pipeline::index_repo(&config, false).unwrap();
        hold_the_index(&mut session, &mut tried, &mut config);
        assert!(
            session.is_some(),
            "the index exists now and must be held instead of reopened per call"
        );
    }

    /// An index that fails to open stays that way until it is rebuilt, so the
    /// server must not decode it again on every request.
    #[test]
    fn an_index_that_cannot_be_opened_is_not_retried_until_it_changes() {
        use crate::config::Backend;
        use crate::testutil::TempDir;

        let dir = TempDir::new();
        dir.write("auth.rs", "fn authenticate(user) { verify password }");
        let mut config = Config {
            backend: Backend::Hash,
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        pipeline::index_repo(&config, false).unwrap();
        crate::testutil::stamp_mtime(&config.index_path());
        // Configured for a model the index was not built with, which is a
        // failure that lasts until `ripsem index` rebuilds the index.
        config.model = "all-MiniLM-L6-v2".into();
        config.save().unwrap();

        let mut session = None;
        let mut tried = None;
        hold_the_index(&mut session, &mut tried, &mut config);
        assert!(session.is_none(), "the index is not usable");
        let first = tried;
        assert!(first.is_some(), "the attempt has to be remembered");

        hold_the_index(&mut session, &mut tried, &mut config);
        assert_eq!(tried, first, "the same file must not be decoded again");

        // A rebuild is a new file and is tried again.
        pipeline::index_repo(&config, true).unwrap();
        hold_the_index(&mut session, &mut tried, &mut config);
        assert!(session.is_some(), "a rebuilt index has to be picked up");
    }

    /// `ripsem model set` and `ripsem index` while the server runs.
    #[test]
    fn the_server_moves_to_an_index_rebuilt_for_another_model() {
        use crate::config::Backend;
        use crate::testutil::TempDir;

        let dir = TempDir::new();
        dir.write("auth.rs", "fn authenticate(user) { verify password }");
        let mut config = Config {
            backend: Backend::Hash,
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();
        crate::testutil::stamp_mtime(&config.index_path());

        let mut session = None;
        let mut tried = None;
        hold_the_index(&mut session, &mut tried, &mut config);
        assert_eq!(session.as_ref().unwrap().model(), "bge-small-en-v1.5");

        let mut switched = Config::load(dir.path()).unwrap();
        switched.model = "all-MiniLM-L6-v2".into();
        switched.save().unwrap();
        pipeline::index_repo(&switched, true).unwrap();

        hold_the_index(&mut session, &mut tried, &mut config);
        assert_eq!(config.model, "all-MiniLM-L6-v2");
        let searcher = session.as_ref().expect("the rebuilt index is held");
        assert_eq!(searcher.model(), "all-MiniLM-L6-v2");
        let hits = searcher.query("verify password", 5).unwrap();
        assert_eq!(hits[0].path, "auth.rs");
    }

    /// `ripsem model set` and a first `ripsem index` after the server started
    /// with no index at all.
    #[test]
    fn a_server_without_an_index_reads_the_config_again() {
        use crate::config::Backend;
        use crate::testutil::TempDir;

        let dir = TempDir::new();
        dir.write("auth.rs", "fn authenticate(user) { verify password }");
        let mut config = Config {
            backend: Backend::Hash,
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        config.save().unwrap();

        let mut session = None;
        let mut tried = None;
        hold_the_index(&mut session, &mut tried, &mut config);
        assert!(session.is_none());

        let mut switched = config.clone();
        switched.model = "all-MiniLM-L6-v2".into();
        switched.save().unwrap();
        pipeline::index_repo(&switched, false).unwrap();

        hold_the_index(&mut session, &mut tried, &mut config);
        let searcher = session.as_ref().expect("the new index is held");
        assert_eq!(searcher.model(), "all-MiniLM-L6-v2");
    }

    #[test]
    fn a_line_that_is_not_json_is_a_parse_error() {
        let input = b"{not json\n\xff\xfe\n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";
        let dir = crate::testutil::TempDir::new();
        let config = Config {
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        let mut out = Vec::new();
        serve_on(config, false, |_| {}, &input[..], &mut out).unwrap();
        let replies: Vec<Value> = out
            .split(|&b| b == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect();
        assert_eq!(replies.len(), 3);
        assert_eq!(replies[0]["error"]["code"], -32700);
        assert_eq!(replies[0]["id"], Value::Null);
        assert_eq!(replies[1]["error"]["code"], -32700);
        assert_eq!(replies[2]["id"], 1);
    }

    /// Framing: CRLF lines are read as the lines they are, a last message with no
    /// line break is answered, and a cancellation or a response from the client
    /// gets no reply. A message cut off by the end of the input is a parse error.
    #[test]
    fn framing_follows_line_endings_and_the_end_of_input() {
        let replies_to = |input: &[u8]| -> Vec<Value> {
            let dir = crate::testutil::TempDir::new();
            let config = Config {
                root: dir.path().to_path_buf(),
                ..Default::default()
            };
            let mut out = Vec::new();
            serve_on(config, false, |_| {}, input, &mut out).unwrap();
            out.split(|&b| b == b'\n')
                .filter(|line| !line.is_empty())
                .map(|line| serde_json::from_slice(line).unwrap())
                .collect()
        };
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\r\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":1}}\r\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\"}",
        );
        let replies = replies_to(input.as_bytes());
        assert_eq!(replies.len(), 2, "{replies:?}");
        assert_eq!(replies[0]["id"], 1);
        assert_eq!(replies[0]["result"], json!({}));
        assert_eq!(replies[1]["id"], 3);
        assert_eq!(replies[1]["result"], json!({}));

        let replies = replies_to(b"{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"pi");
        assert_eq!(replies.len(), 1, "{replies:?}");
        assert_eq!(replies[0]["error"]["code"], -32700);
        assert_eq!(replies[0]["id"], Value::Null);
    }

    /// The limit is on what the line says, not on its line break: a line of
    /// exactly the limit is read whole, one byte more is cut.
    #[test]
    fn a_request_line_of_exactly_the_limit_is_not_cut() {
        let mut line = Vec::new();
        let mut input: &[u8] = b"abcd\nabcde\nabcd";
        assert_eq!(read_request(&mut input, &mut line, 4).unwrap(), Some(false));
        assert_eq!(line, b"abcd\n");
        assert_eq!(read_request(&mut input, &mut line, 4).unwrap(), Some(true));
        assert_eq!(line, b"abcd");
        assert_eq!(read_request(&mut input, &mut line, 4).unwrap(), Some(false));
        assert_eq!(line, b"abcd");
        assert_eq!(read_request(&mut input, &mut line, 4).unwrap(), None);
    }

    /// A request line is held whole only up to a size limit. A longer one is
    /// refused as a request, and the lines after it are still answered.
    #[test]
    fn an_over_long_request_is_refused_and_the_next_one_is_served() {
        let dir = crate::testutil::TempDir::new();
        let config = Config {
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        let padding = "x".repeat(4 * 1024 * 1024);
        let input = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\",\"params\":\"{padding}\"}}\n\
             {{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}}\n"
        );
        let mut out = Vec::new();
        serve_on(config, false, |_| {}, input.as_bytes(), &mut out).unwrap();
        let replies: Vec<Value> = out
            .split(|&b| b == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect();
        assert_eq!(replies.len(), 2, "got {} replies", replies.len());
        assert_eq!(replies[0]["error"]["code"], -32600);
        assert_eq!(
            replies[0]["error"]["message"],
            "request is larger than 4 MiB"
        );
        assert_eq!(replies[0]["id"], Value::Null);
        assert_eq!(replies[1]["id"], 2);
    }

    fn file_uri(path: &Path) -> String {
        let path = path
            .to_string_lossy()
            .replace('\\', "/")
            .replace(' ', "%20");
        let path = path.strip_prefix("//?/").unwrap_or(&path);
        match path.starts_with('/') {
            true => format!("file://{path}"),
            false => format!("file:///{path}"),
        }
    }

    /// Feeds the lines to a server started in `start`, and returns what it
    /// wrote and the roots it started keeping current.
    fn converse(start: &Path, explicit: bool, lines: &[Value]) -> (Vec<Value>, Vec<PathBuf>) {
        let watched = std::cell::RefCell::new(Vec::new());
        let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let mut out = Vec::new();
        serve_on(
            Config::load(start).unwrap(),
            explicit,
            |config: Config| watched.borrow_mut().push(config.root),
            input.as_bytes(),
            &mut out,
        )
        .unwrap();
        let written = out
            .split(|&b| b == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect();
        (written, watched.into_inner())
    }

    fn indexed_project() -> crate::testutil::TempDir {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "my src/auth.rs",
            "fn authenticate(user) { verify password }",
        );
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();
        dir
    }

    fn roots_answer(id: u64, uris: &[String]) -> Value {
        let roots: Vec<Value> = uris.iter().map(|uri| json!({ "uri": uri })).collect();
        json!({ "jsonrpc": "2.0", "id": id, "result": { "roots": roots } })
    }

    fn opening(capabilities: Value) -> [Value; 2] {
        [
            req("initialize", json!({ "capabilities": capabilities })),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        ]
    }

    fn search_call() -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": { "name": "search", "arguments": { "query": "verify password" } }
        })
    }

    fn roots_requests(written: &[Value]) -> Vec<Value> {
        written
            .iter()
            .filter(|m| m["method"] == "roots/list")
            .map(|m| m["id"].clone())
            .collect()
    }

    /// A shared client starts the server in the home directory and tells it
    /// the project through its roots.
    #[test]
    fn a_server_started_outside_a_project_follows_the_client_roots() {
        let home = crate::testutil::TempDir::new();
        let elsewhere = crate::testutil::TempDir::new();
        let project = indexed_project();
        let mut lines = opening(json!({ "roots": { "listChanged": true } })).to_vec();
        lines.extend([
            roots_answer(1, &[file_uri(elsewhere.path())]),
            json!({ "jsonrpc": "2.0", "method": "notifications/roots/list_changed" }),
            roots_answer(
                2,
                &[
                    "https://example.com/repo".into(),
                    file_uri(&project.path().join("my src")),
                ],
            ),
            search_call(),
        ]);

        let (written, watched) = converse(home.path(), false, &lines);
        assert_eq!(roots_requests(&written), [json!(1), json!(2)]);
        let found = written.last().unwrap();
        assert_eq!(found["id"], 7);
        let text = found["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("my src/auth.rs"), "got: {found}");
        assert_eq!(watched, [project.path().canonicalize().unwrap()]);
    }

    /// Hands the server one line per read, running each line's step first,
    /// so the files can change between two messages.
    struct Steps(std::collections::VecDeque<(Value, Box<dyn FnOnce()>)>);

    impl std::io::Read for Steps {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let Some((line, step)) = self.0.pop_front() else {
                return Ok(0);
            };
            step();
            let bytes = format!("{line}\n").into_bytes();
            buf[..bytes.len()].copy_from_slice(&bytes);
            Ok(bytes.len())
        }
    }

    /// A client may start the server in a project that has no index yet, and
    /// the user then builds one with `ripsem index` beside it. Nothing else
    /// tells the server about it, so it has to notice and start keeping that
    /// index current instead of answering from the file for as long as it runs.
    #[test]
    fn a_project_indexed_after_the_server_started_is_kept_current() {
        let project = crate::testutil::TempDir::new();
        let opened = Config::load(project.path()).unwrap();
        let root = opened.root.clone();
        let indexed = root.clone();
        let nothing = || -> Box<dyn FnOnce()> { Box::new(|| {}) };
        let [initialize, initialized] = opening(json!({}));
        let steps = Steps(
            [
                (initialize, nothing()),
                (
                    initialized,
                    Box::new(move || {
                        let config = Config {
                            backend: crate::config::Backend::Hash,
                            root: indexed,
                            ..Default::default()
                        };
                        config.save().unwrap();
                        std::fs::write(config.root.join("auth.rs"), "fn authenticate() {}\n")
                            .unwrap();
                        pipeline::index_repo(&config, false).unwrap();
                    }) as Box<dyn FnOnce()>,
                ),
                (search_call(), nothing()),
            ]
            .into(),
        );
        let watched = std::cell::RefCell::new(Vec::new());
        let mut out = Vec::new();
        serve_on(
            opened,
            true,
            |config: Config| watched.borrow_mut().push(config.root),
            std::io::BufReader::new(steps),
            &mut out,
        )
        .unwrap();
        assert_eq!(watched.into_inner(), [root]);
    }

    /// The user runs `ripsem init` in the project the server has already moved
    /// to, and the next change of roots starts keeping it current.
    #[test]
    fn a_followed_project_initialised_later_is_kept_current() {
        let home = crate::testutil::TempDir::new();
        let project = crate::testutil::TempDir::new();
        let root = project.path().canonicalize().unwrap();
        let init = root.clone();
        let nothing = || -> Box<dyn FnOnce()> { Box::new(|| {}) };
        let [initialize, initialized] = opening(json!({ "roots": {} }));
        let steps = Steps(
            [
                (initialize, nothing()),
                (initialized, nothing()),
                (roots_answer(1, &[file_uri(&root)]), nothing()),
                (
                    json!({ "jsonrpc": "2.0", "method": "notifications/roots/list_changed" }),
                    Box::new(move || {
                        let config = Config {
                            root: init,
                            ..Default::default()
                        };
                        config.save().unwrap();
                    }) as Box<dyn FnOnce()>,
                ),
                (roots_answer(2, &[file_uri(&root)]), nothing()),
            ]
            .into(),
        );
        let watched = std::cell::RefCell::new(Vec::new());
        let mut out = Vec::new();
        serve_on(
            Config::load(home.path()).unwrap(),
            false,
            |config: Config| watched.borrow_mut().push(config.root),
            std::io::BufReader::new(steps),
            &mut out,
        )
        .unwrap();
        assert_eq!(watched.into_inner(), [root]);
    }

    #[test]
    fn a_server_given_a_project_does_not_ask_for_roots() {
        let elsewhere = crate::testutil::TempDir::new();
        let project = indexed_project();
        let mut lines = opening(json!({ "roots": {} })).to_vec();
        lines.push(roots_answer(1, &[file_uri(elsewhere.path())]));
        lines.push(search_call());

        let (written, watched) = converse(project.path(), true, &lines);
        assert!(roots_requests(&written).is_empty(), "got: {written:?}");
        let text = written.last().unwrap()["result"]["content"][0]["text"].clone();
        assert!(text.as_str().unwrap().contains("auth.rs"), "got: {text}");
        assert_eq!(watched, [project.path()]);

        let (written, _) = converse(elsewhere.path(), true, &lines);
        assert!(roots_requests(&written).is_empty(), "got: {written:?}");

        let (written, watched) = converse(project.path(), false, &lines);
        assert!(roots_requests(&written).is_empty(), "got: {written:?}");
        assert_eq!(watched, [project.path()]);
    }

    #[test]
    fn a_client_without_roots_is_not_asked_for_them() {
        let home = crate::testutil::TempDir::new();
        let (written, watched) = converse(home.path(), false, &opening(json!({})));
        assert_eq!(written.len(), 1, "got: {written:?}");
        assert!(roots_requests(&written).is_empty());
        assert!(watched.is_empty());
    }

    #[test]
    fn a_file_uri_names_a_local_path() {
        let path = |uri: &str| file_uri_path(uri);
        assert_eq!(
            path("file:///home/me/my%20repo"),
            Some(PathBuf::from("/home/me/my repo"))
        );
        assert_eq!(
            path("FILE://localhost/srv/x"),
            Some(PathBuf::from("/srv/x"))
        );
        assert_eq!(path("file:///srv/x?y#z"), Some(PathBuf::from("/srv/x")));
        let drive = if cfg!(windows) {
            "c:/Users/me"
        } else {
            "/c:/Users/me"
        };
        assert_eq!(path("file:///c%3A/Users/me"), Some(PathBuf::from(drive)));
        assert_eq!(path("file://server/share"), None);
        assert_eq!(path("file:///srv/%2"), None);
        assert_eq!(path("https://example.com/repo"), None);
    }

    /// A file the server cannot use and the configuration does not explain,
    /// here one from a newer ripsem, leaves the index it holds answering.
    #[test]
    fn an_unusable_rebuild_leaves_the_held_index_answering() {
        use crate::config::Backend;
        use crate::testutil::TempDir;

        let dir = TempDir::new();
        dir.write("auth.rs", "fn authenticate(user) { verify password }");
        let mut config = Config {
            backend: Backend::Hash,
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();
        crate::testutil::stamp_mtime(&config.index_path());

        let mut session = None;
        let mut tried = None;
        hold_the_index(&mut session, &mut tried, &mut config);
        let mut newer = b"ripsem".to_vec();
        newer.extend_from_slice(&(crate::index::FORMAT_VERSION + 1).to_le_bytes());
        std::fs::write(config.index_path(), newer).unwrap();

        hold_the_index(&mut session, &mut tried, &mut config);
        let searcher = session.as_ref().expect("the held index is kept");
        assert_eq!(
            searcher.query("verify password", 5).unwrap()[0].path,
            "auth.rs"
        );
    }

    /// The watch reads the settings again before it updates the index, so the
    /// tools have to as well: one that kept the settings the server started with
    /// put an excluded file back into the index it was answering from.
    #[cfg(feature = "treesitter")]
    #[test]
    fn a_setting_changed_while_the_server_runs_applies_to_its_tools() {
        use crate::config::Backend;
        use crate::testutil::TempDir;

        let dir = TempDir::new();
        dir.write("auth.rs", "fn authenticate(user) { verify password }");
        dir.write("secret.rs", "fn secret(user) { verify password }");
        let mut config = Config {
            backend: Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        crate::testutil::stamp_mtime(&config.config_path());
        pipeline::index_repo(&config, false).unwrap();

        let mut session = None;
        let mut tried = None;
        hold_the_index(&mut session, &mut tried, &mut config);
        dir.write(
            ".ripsem/config.toml",
            "backend = \"hash\"\nexclude = [\"secret.rs\"]\n",
        );
        pipeline::index_repo(&Config::load_again(&config.root, &config).unwrap(), false).unwrap();

        hold_the_index(&mut session, &mut tried, &mut config);
        let resp = handle(
            &config,
            session.as_ref(),
            &req(
                "tools/call",
                json!({ "name": "symbol", "arguments": { "name": "secret" } }),
            ),
        )
        .unwrap();
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("no declaration named secret"), "{text}");
        let written = crate::index::Index::load(&config.index_path()).unwrap();
        assert!(written.records.iter().all(|r| r.path != "secret.rs"));
    }

    /// outline and symbol are answered by the held index as search is, so an
    /// index file that cannot be read any more does not stop them.
    #[cfg(feature = "treesitter")]
    #[test]
    fn outline_and_symbol_answer_from_the_held_index() {
        use crate::config::Backend;
        use crate::testutil::TempDir;

        let dir = TempDir::new();
        dir.write("auth.rs", "fn authenticate(user) { verify password }");
        crate::testutil::stamp_mtime(&dir.path().join("auth.rs"));
        let config = Config {
            backend: Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();
        let searcher = pipeline::open(&config).unwrap();
        std::fs::write(config.index_path(), b"not an index").unwrap();

        let outline = handle(
            &config,
            Some(&searcher),
            &req(
                "tools/call",
                json!({ "name": "outline", "arguments": { "path": "auth.rs" } }),
            ),
        )
        .unwrap();
        assert_eq!(outline["result"]["isError"], false, "{outline}");
        assert!(
            outline["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("1-1  fn authenticate"),
            "{outline}"
        );
        let symbol = handle(
            &config,
            Some(&searcher),
            &req(
                "tools/call",
                json!({ "name": "symbol", "arguments": { "name": "authenticate" } }),
            ),
        )
        .unwrap();
        assert_eq!(symbol["result"]["isError"], false, "{symbol}");
        assert!(
            symbol["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("auth.rs:1-1  fn authenticate"),
            "{symbol}"
        );
    }

    /// `find_similar` by a declaration's name and the outline of a Markdown
    /// file are answered by the held index as `outline` of a source file is:
    /// the index file is taken away, and both still answer.
    #[cfg(feature = "treesitter")]
    #[test]
    fn find_similar_by_name_and_a_markdown_outline_answer_from_the_held_index() {
        use crate::config::Backend;
        use crate::testutil::TempDir;

        let dir = TempDir::new();
        dir.write("auth.rs", "fn authenticate(user) { verify password }");
        dir.write(
            "notes.md",
            "# Notes\n\nverify the password\n\n## Tokens\n\nkeep them\n",
        );
        dir.write("blank.md", "\n\n");
        for file in ["auth.rs", "notes.md", "blank.md"] {
            crate::testutil::stamp_mtime(&dir.path().join(file));
        }
        let config = Config {
            backend: Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();
        let searcher = pipeline::open(&config).unwrap();
        let call = |name: &str, arguments: Value| {
            handle(
                &config,
                Some(&searcher),
                &req(
                    "tools/call",
                    json!({ "name": name, "arguments": arguments }),
                ),
            )
            .unwrap()
        };
        // A Markdown file the index holds nothing of is still an error.
        let missing = call("outline", json!({ "path": "blank.md" }));
        assert_eq!(missing["result"]["isError"], true, "{missing}");
        // Nothing to read the index from: an answer now is the held one.
        std::fs::remove_file(config.index_path()).unwrap();

        let similar = call("find_similar", json!({ "path": "authenticate" }));
        assert_eq!(similar["result"]["isError"], false, "{similar}");
        let outline = call("outline", json!({ "path": "notes.md" }));
        assert_eq!(outline["result"]["isError"], false, "{outline}");
        assert!(
            outline["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("heading Tokens"),
            "{outline}"
        );
    }

    /// `index_status` reports the held index without decoding the index file
    /// again, and still reports a file another process wrote.
    #[test]
    fn index_status_answers_from_the_held_index_until_the_file_changes() {
        use crate::config::Backend;
        use crate::testutil::TempDir;

        let dir = TempDir::new();
        dir.write("auth.rs", "fn authenticate(user) { verify password }");
        let config = Config {
            backend: Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();
        let searcher = pipeline::open(&config).unwrap();
        let status = || -> Value {
            let resp = handle(
                &config,
                Some(&searcher),
                &req(
                    "tools/call",
                    json!({ "name": "index_status", "arguments": {} }),
                ),
            )
            .unwrap();
            assert_eq!(resp["result"]["isError"], false, "{resp}");
            resp["result"]["structuredContent"]["index"].clone()
        };
        let held = status();
        assert_eq!(held["present"], true, "{held}");
        let chunks = held["chunks"].as_u64().unwrap();
        assert!(chunks > 0, "{held}");

        // The file the searcher read, with bytes no index can be decoded from:
        // an answer that still names its chunks did not decode the file.
        let written = std::fs::metadata(config.index_path())
            .and_then(|m| m.modified())
            .unwrap();
        std::fs::write(config.index_path(), b"not an index").unwrap();
        std::fs::File::options()
            .write(true)
            .open(config.index_path())
            .unwrap()
            .set_modified(written)
            .unwrap();
        assert_eq!(status()["chunks"], json!(chunks));

        // An index another process wrote is read, as its time has moved on.
        dir.write("more.rs", "fn second(user) { verify password }");
        pipeline::index_repo(&config, false).unwrap();
        let fresh = status();
        assert_eq!(fresh["files"], json!(2), "{fresh}");
        assert!(fresh["chunks"].as_u64().unwrap() > chunks, "{fresh}");
    }

    #[test]
    fn mcp_apply_min_score_none_keeps_all() {
        let hits = vec![make_hit("a.rs", 1, 2, 0.1), make_hit("b.rs", 1, 2, 0.9)];
        assert_eq!(apply_min_score(hits, None).len(), 2);
    }

    // Drives a real tools/call through handle() against a small hash-backend index.
    #[test]
    fn search_call_against_real_index() {
        use crate::config::{Backend, Config};
        use crate::pipeline;
        use crate::testutil::TempDir;

        let dir = TempDir::new();
        dir.write(
            "auth.rs",
            "fn authenticate(user) { verify password create session token logout }",
        );
        dir.write(
            "math.rs",
            "fn add(a, b) { return arithmetic sum product divide remainder }",
        );

        let config = Config {
            backend: Backend::Hash,
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        pipeline::index_repo(&config, false).unwrap();
        let searcher = pipeline::open(&config).unwrap();

        let request = json!({
            "jsonrpc": "2.0",
            "id": 42,
            "method": "tools/call",
            "params": {
                "name": "search",
                "arguments": { "query": "verify password session token", "limit": 3 }
            }
        });

        let resp = handle(&config, Some(&searcher), &request).unwrap();

        assert!(resp.get("error").is_none(), "unexpected error: {resp}");
        let result = &resp["result"];
        assert_eq!(result["isError"], false);

        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("auth.rs"),
            "expected auth.rs in result, got: {text}"
        );
        assert!(!text.contains("score"), "score should not appear: {text}");

        let hit_count = text.matches(':').count();
        assert!(hit_count <= 3, "too many hits for limit=3: {text}");

        // min_score gates on confidence, so a chunk holding every query term
        // survives even the strictest threshold.
        let certain = handle(
            &config,
            Some(&searcher),
            &json!({
                "jsonrpc": "2.0",
                "id": 43,
                "method": "tools/call",
                "params": {
                    "name": "search",
                    "arguments": { "query": "verify password session token", "min_score": 1.0 }
                }
            }),
        )
        .unwrap();
        assert!(
            certain["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("auth.rs"),
            "a chunk containing every query term is a certain match"
        );

        // A query the corpus cannot answer is filtered out instead.
        let unrelated = handle(
            &config,
            Some(&searcher),
            &json!({
                "jsonrpc": "2.0",
                "id": 44,
                "method": "tools/call",
                "params": {
                    "name": "search",
                    "arguments": { "query": "quantum chromodynamics lattice", "min_score": 0.5 }
                }
            }),
        )
        .unwrap();
        // Saying only "No matches." would read as the code not existing.
        let text = unrelated["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.starts_with("No matches scoring 0.5 or higher"),
            "{text}"
        );
        assert!(text.contains("scored lower"), "{text}");
        assert!(text.contains("min_score"), "{text}");
        assert_eq!(unrelated["result"]["isError"], false);
    }

    /// Files that all fit the query: `auth` ones hold every term, `note` ones
    /// only some, so the ranking has two plainly different levels.
    fn paged_project() -> (crate::testutil::TempDir, Config, pipeline::Searcher) {
        use crate::config::Backend;

        let dir = crate::testutil::TempDir::new();
        for i in 0..5 {
            dir.write(
                &format!("src/auth{i}.rs"),
                &format!("fn auth{i}() {{ verify password create session token }}"),
            );
            dir.write(
                &format!("docs/note{i}.md"),
                &format!("note {i}: verify the setup first"),
            );
        }
        let config = Config {
            backend: Backend::Hash,
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        pipeline::index_repo(&config, false).unwrap();
        let searcher = pipeline::open(&config).unwrap();
        (dir, config, searcher)
    }

    fn search_text(config: &Config, searcher: &pipeline::Searcher, arguments: Value) -> String {
        let request = req(
            "tools/call",
            json!({ "name": "search", "arguments": arguments }),
        );
        let resp = handle(config, Some(searcher), &request).unwrap();
        assert_eq!(resp["result"]["isError"], false, "{arguments}: {resp}");
        resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// The `path:start-end` heads of a result text, in order.
    fn heads(text: &str) -> Vec<&str> {
        text.lines()
            .filter(|l| {
                l.split_once(':')
                    .is_some_and(|(path, _)| path.ends_with(".rs") || path.ends_with(".md"))
            })
            .map(|l| l.split(' ').next().unwrap())
            .collect()
    }

    #[test]
    fn an_offset_pages_through_the_ranking() {
        let (_dir, config, searcher) = paged_project();
        let query = "verify password create session token";
        let all = search_text(&config, &searcher, json!({ "query": query, "limit": 50 }));
        assert_eq!(heads(&all).len(), 10, "{all}");
        assert!(
            !all.contains("offset="),
            "nothing follows the last hit: {all}"
        );

        let mut joined = Vec::new();
        for offset in [0, 4, 8] {
            let page = search_text(
                &config,
                &searcher,
                json!({ "query": query, "limit": 4, "offset": offset }),
            );
            let shown = heads(&page);
            assert_eq!(shown.len(), (10 - offset).min(4), "{page}");
            let more = format!("pass offset={} to see them", offset + 4);
            assert_eq!(page.contains(&more), offset + 4 < 10, "{page}");
            if offset + 4 < 10 {
                assert!(page.ends_with(&format!("{more}.")), "{page}");
            }
            joined.extend(shown.into_iter().map(str::to_string));
        }
        assert_eq!(joined, heads(&all));
    }

    #[test]
    fn an_offset_past_the_last_hit_says_there_is_nothing_further() {
        let (_dir, config, searcher) = paged_project();
        let query = "verify password create session token";
        for offset in [10, 11, 5000] {
            let text = search_text(
                &config,
                &searcher,
                json!({ "query": query, "offset": offset }),
            );
            assert!(
                text.starts_with("No further results")
                    && text.contains(&format!("offset {offset}")),
                "{text}"
            );
        }
        let none = search_text(&config, &searcher, json!({ "query": query }));
        assert!(!none.contains("No further"), "{none}");
    }

    #[test]
    fn an_offset_outside_the_schema_is_a_tool_error() {
        for offset in [
            json!(-1),
            json!(1.5),
            json!("2"),
            json!(true),
            json!(1e20),
            serde_json::from_str("99999999999999999999").unwrap(),
        ] {
            let text = tool_error(json!({ "query": "x", "offset": offset }));
            assert!(
                text.contains("'offset' must be a whole number, 0 or more"),
                "{offset}: {text}"
            );
        }
        let root = Path::new("/repo");
        let offset = |args: Value| parse_call(&args, root).unwrap().offset;
        assert_eq!(offset(json!({ "query": "x" })), 0);
        assert_eq!(offset(json!({ "query": "x", "offset": null })), 0);
        assert_eq!(offset(json!({ "query": "x", "offset": 7 })), 7);
        assert_eq!(offset(json!({ "query": "x", "offset": 7.0 })), 7);
    }

    #[test]
    fn paging_follows_lang_glob_and_path() {
        let (_dir, config, searcher) = paged_project();
        let query = "verify password create session token";
        for filter in [
            json!({ "lang": "rust" }),
            json!({ "glob": ["*.rs"] }),
            json!({ "path": "src" }),
        ] {
            let ask = |limit: u64, offset: u64| {
                let mut args = filter.clone();
                args["query"] = json!(query);
                args["limit"] = json!(limit);
                args["offset"] = json!(offset);
                search_text(&config, &searcher, args)
            };
            let all = ask(50, 0);
            assert_eq!(heads(&all).len(), 5, "{filter}: {all}");
            let (first, second) = (ask(3, 0), ask(3, 3));
            assert!(first.ends_with("pass offset=3 to see them."), "{first}");
            assert!(!second.contains("offset="), "{second}");
            let joined: Vec<&str> = heads(&first).into_iter().chain(heads(&second)).collect();
            assert_eq!(joined, heads(&all), "{filter}");
            assert!(
                joined
                    .iter()
                    .all(|h| h.ends_with(".rs") || h.contains(".rs:"))
            );
        }
    }

    #[test]
    fn paging_follows_min_score() {
        let (_dir, config, searcher) = paged_project();
        let query = "verify password create session token";
        let certain = |limit: u64, offset: u64| {
            let args =
                json!({ "query": query, "min_score": 1.0, "limit": limit, "offset": offset });
            search_text(&config, &searcher, args)
        };
        let first = certain(3, 0);
        assert_eq!(heads(&first).len(), 3, "{first}");
        assert!(first.ends_with("pass offset=3 to see them."), "{first}");
        // Two hits hold every term and are left; the notes score lower, so
        // nothing is promised after them.
        let second = certain(3, 3);
        assert_eq!(heads(&second).len(), 2, "{second}");
        assert!(!second.contains("offset="), "{second}");
        // A page of exactly the hits above the threshold has no more to say.
        let exact = certain(5, 0);
        assert_eq!(heads(&exact).len(), 5, "{exact}");
        assert!(!exact.contains("offset="), "{exact}");
        // Everything on the page scores below the threshold.
        let below = certain(3, 5);
        assert!(
            below.starts_with("No matches scoring 1 or higher"),
            "{below}"
        );
    }

    #[test]
    fn a_regex_keeps_the_hits_whose_chunk_matches_in_rank_order() {
        let (_dir, config, searcher) = paged_project();
        let query = "verify password create session token";
        let all = search_text(&config, &searcher, json!({ "query": query, "limit": 50 }));
        let wanted: Vec<&str> = heads(&all)
            .into_iter()
            .filter(|h| h.contains("auth2.rs") || h.contains("auth4.rs"))
            .collect();
        assert_eq!(wanted.len(), 2);

        let kept = search_text(
            &config,
            &searcher,
            json!({ "query": query, "regex": r"auth[24]\(" }),
        );
        assert_eq!(heads(&kept), wanted, "{kept}");
        assert!(!kept.contains("offset="), "{kept}");

        let folded = search_text(
            &config,
            &searcher,
            json!({ "query": query, "regex": "(?i)NOTE [0-9]:" }),
        );
        assert_eq!(heads(&folded).len(), 5, "{folded}");
        assert!(
            heads(&folded).iter().all(|h| h.contains(".md:")),
            "{folded}"
        );

        let none = search_text(
            &config,
            &searcher,
            json!({ "query": query, "regex": "no such text" }),
        );
        assert!(
            none.starts_with("No matches: none of the best-ranked"),
            "{none}"
        );
    }

    #[test]
    fn a_regex_combines_with_the_other_filters_and_with_paging() {
        let (_dir, config, searcher) = paged_project();
        let query = "verify password create session token";
        let ask = |limit: u64, offset: u64, filter: Value| {
            let mut args = filter;
            args["query"] = json!(query);
            args["regex"] = json!("(?i)auth|note");
            args["limit"] = json!(limit);
            args["offset"] = json!(offset);
            search_text(&config, &searcher, args)
        };
        let all = ask(50, 0, json!({}));
        assert_eq!(heads(&all).len(), 10, "{all}");
        let (first, second) = (ask(6, 0, json!({})), ask(6, 6, json!({})));
        assert!(first.ends_with("pass offset=6 to see them."), "{first}");
        assert!(!second.contains("offset="), "{second}");
        let joined: Vec<&str> = heads(&first).into_iter().chain(heads(&second)).collect();
        assert_eq!(joined, heads(&all));

        let rust = ask(50, 0, json!({ "lang": "rust" }));
        assert_eq!(heads(&rust).len(), 5, "{rust}");
        let docs = ask(50, 0, json!({ "path": "docs", "glob": "*.md" }));
        assert_eq!(heads(&docs).len(), 5, "{docs}");
    }

    #[test]
    fn a_regex_that_does_not_parse_is_a_tool_error() {
        let text = tool_error(json!({ "query": "x", "regex": "foo(" }));
        assert_eq!(text, "search failed: invalid regex 'foo(': unclosed group");
        let text = tool_error(json!({ "query": "x", "regex": 7 }));
        assert!(text.contains("'regex' must be a string"), "{text}");
        let text = tool_error(json!({ "query": "x", "regex": "((a{100}){100}){100}" }));
        assert!(text.contains("too large"), "{text}");
    }

    /// Checks `value` against the part of JSON Schema the tool schemas use: `type`
    /// (one name or several), `properties`, `required`, `items`, `minimum`,
    /// `maximum` and `additionalProperties: false`. Says where the first
    /// violation is.
    fn conforms(value: &Value, schema: &Value, at: &str) -> Result<(), String> {
        if let Some(declared) = schema.get("type") {
            let names: Vec<&str> = match declared {
                Value::String(one) => vec![one.as_str()],
                Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
                _ => return Err(format!("{at}: the schema's type is not a name")),
            };
            if !names.iter().any(|name| is_type(value, name)) {
                return Err(format!("{at}: {value} is not {}", names.join(" or ")));
            }
        }
        if let Some(number) = value.as_f64() {
            if let Some(min) = schema.get("minimum").and_then(Value::as_f64)
                && number < min
            {
                return Err(format!("{at}: {number} is below {min}"));
            }
            if let Some(max) = schema.get("maximum").and_then(Value::as_f64)
                && number > max
            {
                return Err(format!("{at}: {number} is above {max}"));
            }
        }
        if let Some(object) = value.as_object() {
            let properties = schema.get("properties").and_then(Value::as_object);
            let required = schema.get("required").and_then(Value::as_array);
            for name in required.into_iter().flatten().filter_map(Value::as_str) {
                if !object.contains_key(name) {
                    return Err(format!("{at}: '{name}' is required"));
                }
            }
            let closed = schema.get("additionalProperties") == Some(&json!(false));
            for (name, member) in object {
                match properties.and_then(|p| p.get(name)) {
                    Some(sub) => conforms(member, sub, &format!("{at}.{name}"))?,
                    None if closed => return Err(format!("{at}: '{name}' is not allowed")),
                    None => {}
                }
            }
        }
        if let (Some(items), Some(item_schema)) = (value.as_array(), schema.get("items")) {
            for (i, item) in items.iter().enumerate() {
                conforms(item, item_schema, &format!("{at}[{i}]"))?;
            }
        }
        Ok(())
    }

    fn is_type(value: &Value, name: &str) -> bool {
        match name {
            "string" => value.is_string(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "object" => value.is_object(),
            "array" => value.is_array(),
            "null" => value.is_null(),
            _ => false,
        }
    }

    /// The checker is only worth trusting if it refuses what a schema forbids.
    #[test]
    fn the_schema_checker_refuses_what_the_schema_forbids() {
        let schema = json!({
            "type": "object",
            "properties": {
                "n": { "type": "integer", "minimum": 1 },
                "next": { "type": ["integer", "null"] },
                "tags": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["n", "next"],
            "additionalProperties": false
        });
        let ok = json!({ "n": 1, "next": null, "tags": ["a"] });
        assert!(conforms(&ok, &schema, "t").is_ok());
        for bad in [
            json!({ "next": null }),
            json!({ "n": 0, "next": null }),
            json!({ "n": 1.5, "next": null }),
            json!({ "n": 1, "next": "2" }),
            json!({ "n": 1, "next": null, "tags": [1] }),
            json!({ "n": 1, "next": null, "extra": true }),
        ] {
            assert!(conforms(&bad, &schema, "t").is_err(), "{bad}");
        }
    }

    /// Every result a tool returns with structured content holds to the
    /// outputSchema the server declares for that tool, for paged hits, an empty
    /// page, a threshold that drops everything, similar places and the status.
    #[test]
    fn structured_results_hold_to_the_output_schema_declared_for_them() {
        let (_dir, config, searcher) = paged_project();
        let listed = handle(&config, None, &req("tools/list", json!({}))).unwrap();
        let schema_of = |tool: &str| -> Value {
            listed["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == tool)
                .unwrap()["outputSchema"]
                .clone()
        };
        let calls = [
            ("search", json!({ "query": "verify password" })),
            (
                "search",
                json!({ "query": "verify password", "limit": 2, "offset": 2 }),
            ),
            (
                "search",
                json!({ "query": "verify password", "offset": 9999 }),
            ),
            ("search", json!({ "query": "zzqqx", "min_score": 0.9 })),
            ("find_similar", json!({ "path": "src/auth0.rs", "line": 1 })),
            ("index_status", json!({})),
        ];
        for (tool, arguments) in calls {
            let request = req(
                "tools/call",
                json!({ "name": tool, "arguments": arguments }),
            );
            let resp = handle(&config, Some(&searcher), &request).unwrap();
            assert_eq!(
                resp["result"]["isError"], false,
                "{tool} {arguments}: {resp}"
            );
            let structured = &resp["result"]["structuredContent"];
            assert!(structured.is_object(), "{tool} {arguments}: {resp}");
            conforms(structured, &schema_of(tool), tool)
                .unwrap_or_else(|e| panic!("{tool} {arguments}: {e}"));
        }
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_structured_hit_names_its_declaration_as_the_text_does() {
        let (_dir, config, searcher) = paged_project();
        let request = req(
            "tools/call",
            json!({ "name": "search", "arguments": { "query": "verify password", "limit": 1 } }),
        );
        let resp = handle(&config, Some(&searcher), &request).unwrap();
        let symbol = resp["result"]["structuredContent"]["hits"][0]["symbol"]
            .as_str()
            .unwrap_or_else(|| panic!("a declared hit has a symbol: {resp}"));
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(symbol.starts_with("fn auth"), "{symbol}");
        assert!(text.lines().next().unwrap().ends_with(symbol), "{text}");
    }

    #[test]
    fn an_end_line_without_a_line_is_a_tool_error_the_schema_says_so() {
        let (_dir, config, searcher) = paged_project();
        let listed = handle(&config, None, &req("tools/list", json!({}))).unwrap();
        let similar = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "find_similar")
            .unwrap();
        let described = similar["inputSchema"]["properties"]["end_line"]["description"]
            .as_str()
            .unwrap();
        assert!(described.contains("with `line`"), "{described}");
        let request = req(
            "tools/call",
            json!({ "name": "find_similar", "arguments": { "path": "src/auth0.rs", "end_line": 1 } }),
        );
        let resp = handle(&config, Some(&searcher), &request).unwrap();
        assert_eq!(resp["result"]["isError"], true, "{resp}");
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("'end_line' needs 'line'"), "{text}");
    }

    /// `find_callees` lists the calls of one declaration with where each leads,
    /// pages them, and every answer holds to the outputSchema of the tool.
    #[cfg(feature = "treesitter")]
    #[test]
    fn find_callees_lists_the_calls_of_a_declaration_and_holds_to_its_schema() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "auth.rs",
            "pub fn run() {\n    load();\n    Index::open();\n    std::fs::read(\"x\");\n}\n\npub fn load() {}\n\nfn idle() {}\n",
        );
        dir.write(
            "cache.rs",
            "fn idle() {}\nfn open() {}\nfn warm() {\n    open();\n}\n",
        );
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let listed = handle(&config, None, &req("tools/list", json!({}))).unwrap();
        let tool = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "find_callees")
            .unwrap()
            .clone();
        assert!(
            tool["description"]
                .as_str()
                .unwrap()
                .contains("find_callers"),
            "the description points to the reverse tool"
        );
        let schema = tool["outputSchema"].clone();

        for arguments in [
            json!({ "name": "run" }),
            json!({ "name": "run", "limit": 1 }),
            json!({ "name": "run", "limit": 1, "offset": 2 }),
            json!({ "name": "run", "offset": 99 }),
            json!({ "name": "load" }),
            json!({ "name": "absent" }),
            json!({ "name": "warm", "path": "cache.rs" }),
        ] {
            let resp = call_tool(&config, "find_callees", arguments.clone());
            assert_eq!(resp["result"]["isError"], false, "{arguments}: {resp}");
            let structured = &resp["result"]["structuredContent"];
            assert!(structured.is_object(), "{arguments}: {resp}");
            conforms(structured, &schema, "find_callees")
                .unwrap_or_else(|e| panic!("{arguments}: {e}"));
        }

        let all = call_tool(&config, "find_callees", json!({ "name": "run" }));
        let structured = &all["result"]["structuredContent"];
        assert_eq!(structured["declaration"]["symbol"], "run");
        assert_eq!(structured["declaration"]["start_line"], 1);
        let calls = structured["calls"].as_array().unwrap();
        let seen: Vec<(&str, u64, Option<&str>)> = calls
            .iter()
            .map(|c| {
                (
                    c["callee"].as_str().unwrap(),
                    c["candidates"].as_u64().unwrap(),
                    c["declaration"]["path"].as_str(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("load", 1, Some("auth.rs")),
                ("open", 1, Some("cache.rs")),
                ("read", 0, None)
            ]
        );
        let text = all["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.starts_with(
                "Calls inside fn run at auth.rs:1-5:\nauth.rs:2:5  load  ->  auth.rs:7  fn load"
            ),
            "{text}"
        );
        assert!(text.contains("std::fs::read  ->  external"), "{text}");

        let first = call_tool(
            &config,
            "find_callees",
            json!({ "name": "run", "limit": 2 }),
        );
        assert_eq!(first["result"]["structuredContent"]["next_offset"], 2);
        let last = call_tool(
            &config,
            "find_callees",
            json!({ "name": "run", "limit": 2, "offset": 2 }),
        );
        assert!(last["result"]["structuredContent"]["next_offset"].is_null());
        assert_eq!(
            last["result"]["structuredContent"]["calls"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let past = call_tool(
            &config,
            "find_callees",
            json!({ "name": "run", "offset": 99 }),
        );
        assert!(
            past["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("No further matches"),
            "{past}"
        );

        let idle = call_tool(&config, "find_callees", json!({ "name": "load" }));
        assert_eq!(
            idle["result"]["content"][0]["text"],
            "No calls found inside fn load at auth.rs:7-7."
        );
        let idle_declared = call_tool(
            &config,
            "find_callees",
            json!({ "name": "load", "declared": true }),
        );
        assert_eq!(
            idle_declared["result"]["content"][0]["text"],
            "No declared calls found inside fn load at auth.rs:7-7."
        );
        let idle_external = call_tool(
            &config,
            "find_callees",
            json!({ "name": "load", "external": true }),
        );
        assert_eq!(
            idle_external["result"]["content"][0]["text"],
            "No external calls found inside fn load at auth.rs:7-7."
        );
        let absent = call_tool(&config, "find_callees", json!({ "name": "absent" }));
        assert_eq!(
            absent["result"]["content"][0]["text"],
            "No declaration named absent in the index."
        );
        assert!(absent["result"]["structuredContent"]["declaration"].is_null());

        let twice = call_tool(&config, "find_callees", json!({ "name": "idle" }));
        assert_eq!(twice["result"]["isError"], true, "{twice}");
        let text = twice["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("'idle' is declared 2 times"), "{text}");
        let picked = call_tool(
            &config,
            "find_callees",
            json!({ "name": "idle", "path": ["cache.rs"] }),
        );
        assert_eq!(picked["result"]["isError"], false, "{picked}");

        for bad in [
            json!({}),
            json!({ "name": 3 }),
            json!({ "name": "run", "min_score": 0.5 }),
            json!({ "name": "Index::" }),
        ] {
            let resp = call_tool(&config, "find_callees", bad.clone());
            assert_eq!(resp["result"]["isError"], true, "{bad}: {resp}");
        }
    }

    /// `find_callers` pages its calls and says where each page ends. Every
    /// answer that has calls holds to the outputSchema of the tool, including
    /// the last page, a page past the end, a name that is declared but never
    /// called, one the index does not hold and a qualifier that narrows.
    #[cfg(feature = "treesitter")]
    #[test]
    fn find_callers_holds_to_the_output_schema_declared_for_it() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "auth.rs",
            "pub fn load() {}\n\npub fn run() {\n    load();\n    Index::load();\n}\n",
        );
        dir.write("cache.rs", "fn warm() {\n    load();\n}\n");
        dir.write("idle.rs", "fn unused() {}\n");
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let listed = handle(&config, None, &req("tools/list", json!({}))).unwrap();
        let schema = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "find_callers")
            .unwrap()["outputSchema"]
            .clone();

        for arguments in [
            json!({ "name": "load" }),
            json!({ "name": "load", "limit": 1 }),
            json!({ "name": "load", "limit": 1, "offset": 2 }),
            json!({ "name": "load", "offset": 99 }),
            json!({ "name": "unused" }),
            json!({ "name": "absent" }),
            json!({ "name": "Index::load" }),
            json!({ "name": "load", "path": "nowhere" }),
        ] {
            let resp = call_tool(&config, "find_callers", arguments.clone());
            if resp["result"]["isError"] == true {
                continue;
            }
            let structured = &resp["result"]["structuredContent"];
            assert!(structured.is_object(), "{arguments}: {resp}");
            conforms(structured, &schema, "find_callers")
                .unwrap_or_else(|e| panic!("{arguments}: {e}"));
            let lines = structured["calls"].as_array().unwrap().len();
            let text = resp["result"]["content"][0]["text"].as_str().unwrap();
            assert!(text.lines().count() >= lines, "{arguments}: {text}");
        }

        let first = call_tool(
            &config,
            "find_callers",
            json!({ "name": "load", "limit": 1 }),
        );
        assert_eq!(first["result"]["structuredContent"]["next_offset"], 1);
        let last = call_tool(
            &config,
            "find_callers",
            json!({ "name": "load", "limit": 1, "offset": 2 }),
        );
        assert!(
            last["result"]["structuredContent"]["next_offset"].is_null(),
            "{last}"
        );
        let past = call_tool(
            &config,
            "find_callers",
            json!({ "name": "load", "offset": 99 }),
        );
        assert!(
            past["result"]["structuredContent"]["calls"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(
            past["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("No further matches"),
            "{past}"
        );

        let qualified = call_tool(&config, "find_callers", json!({ "name": "Index::load" }));
        assert_eq!(
            qualified["result"]["structuredContent"]["calls"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "{qualified}"
        );
        let unused = call_tool(&config, "find_callers", json!({ "name": "unused" }));
        assert!(
            unused["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("is declared"),
            "{unused}"
        );
    }

    /// The text of the call tools quotes the code as `search` does, so a control
    /// character in a line of the repository is written out and not passed on.
    #[cfg(feature = "treesitter")]
    #[test]
    fn the_call_tools_write_out_the_control_characters_of_the_code_they_quote() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "app.rs",
            "fn load() {}\nfn run() {\n    load(); // \u{1b}[31mred\n}\nfn main() {\n    run(); // \u{7}bell\n}\n",
        );
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        for (tool, arguments) in [
            ("find_callers", json!({ "name": "load" })),
            ("find_callers", json!({ "name": "load", "depth": 2 })),
            ("find_callees", json!({ "name": "run" })),
            ("find_callees", json!({ "name": "main", "depth": 2 })),
        ] {
            let resp = call_tool(&config, tool, arguments.clone());
            assert_eq!(
                resp["result"]["isError"], false,
                "{tool} {arguments}: {resp}"
            );
            let text = resp["result"]["content"][0]["text"].as_str().unwrap();
            assert!(
                !text.chars().any(|c| c.is_control() && c != '\n'),
                "{tool} {arguments}: {text:?}"
            );
            assert!(text.contains("\\u{"), "{tool} {arguments}: {text:?}");
        }
    }

    /// `find_callers` with `depth` is the command's `callers --depth`: the calls
    /// of the name, then of each function they sit in, each with its `depth`
    /// and `from`; a depth outside 1 to 8 is a tool error, and a name with no
    /// call is told as without `depth`.
    #[cfg(feature = "treesitter")]
    #[test]
    fn find_callers_with_depth_goes_up_the_call_tree() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "app.rs",
            "fn load() {}\nfn run() {\n    load();\n}\nfn main() {\n    run();\n}\n",
        );
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let listed = handle(&config, None, &req("tools/list", json!({}))).unwrap();
        let tool = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "find_callers")
            .unwrap()
            .clone();
        assert_eq!(tool["inputSchema"]["properties"]["depth"]["maximum"], 8);

        let flat = call_tool(&config, "find_callers", json!({ "name": "load" }));
        let calls = flat["result"]["structuredContent"]["calls"]
            .as_array()
            .unwrap();
        assert_eq!(calls.len(), 1, "{flat}");
        assert!(calls[0].get("depth").is_none(), "{flat}");

        let deep = call_tool(
            &config,
            "find_callers",
            json!({ "name": "load", "depth": 2 }),
        );
        assert_eq!(deep["result"]["isError"], false, "{deep}");
        let structured = &deep["result"]["structuredContent"];
        conforms(structured, &tool["outputSchema"], "find_callers").unwrap();
        let calls = structured["calls"].as_array().unwrap();
        assert_eq!(calls.len(), 2, "{deep}");
        assert_eq!(calls[0]["depth"], 1);
        assert!(calls[0]["from"].is_null());
        assert_eq!(calls[1]["depth"], 2);
        assert_eq!(calls[1]["symbol"], "main");
        assert_eq!(calls[1]["from"], "app.rs:3:5");
        let text = deep["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("\n  app.rs:6:5"), "{text}");

        let nothing = call_tool(
            &config,
            "find_callers",
            json!({ "name": "absent", "depth": 3 }),
        );
        assert!(
            nothing["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("No calls of absent found"),
            "{nothing}"
        );

        for bad in [json!(0), json!(9), json!("2"), json!(1.5)] {
            let resp = call_tool(
                &config,
                "find_callers",
                json!({ "name": "load", "depth": bad }),
            );
            assert_eq!(resp["result"]["isError"], true, "{bad}: {resp}");
            let text = resp["result"]["content"][0]["text"].as_str().unwrap();
            assert!(
                text.contains("'depth' must be an integer from 1 to 8"),
                "{text}"
            );
        }
    }

    /// A tree cut at its call limit says so on its last page, in the words the
    /// command uses.
    #[cfg(feature = "treesitter")]
    #[test]
    fn find_callers_depth_says_when_the_tree_stops_at_its_call_limit() {
        let dir = crate::testutil::TempDir::new();
        let mut source = String::from("fn load() {}\nfn many() {\n");
        source.push_str(&"    load();\n".repeat(10_001));
        source.push_str("}\nfn top() {\n    many();\n}\n");
        dir.write("a.rs", &source);
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let last = call_tool(
            &config,
            "find_callers",
            json!({ "name": "load", "depth": 2, "offset": 9998 }),
        );
        let text = last["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.ends_with(&format!("Note: {}.", crate::callers::UP_CAP_NOTE)),
            "{text}"
        );
        let first = call_tool(
            &config,
            "find_callers",
            json!({ "name": "load", "depth": 2 }),
        );
        let text = first["result"]["content"][0]["text"].as_str().unwrap();
        assert!(!text.contains("Note:"), "{text}");
    }

    /// A callee tree cut at its call limit says so on its last page.
    #[cfg(feature = "treesitter")]
    #[test]
    fn find_callees_says_when_the_tree_stops_at_its_call_limit() {
        let dir = crate::testutil::TempDir::new();
        let mut source = String::from("fn many() {\n");
        source.push_str(&"    helper();\n".repeat(10_001));
        source.push_str("}\nfn helper() {}\n");
        dir.write("a.rs", &source);
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let last = call_tool(
            &config,
            "find_callees",
            json!({ "name": "many", "offset": 9998 }),
        );
        let text = last["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.ends_with(&format!("Note: {}.", crate::callees::TREE_CAP_NOTE)),
            "{text}"
        );
        let first = call_tool(&config, "find_callees", json!({ "name": "many" }));
        let text = first["result"]["content"][0]["text"].as_str().unwrap();
        assert!(!text.contains("Note:"), "{text}");
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn a_language_without_a_grammar_is_named_as_why_nothing_is_found() {
        let dir = crate::testutil::TempDir::new();
        dir.write("a.lua", "function helper()\nend\n");
        dir.write("b.rs", "fn b() {}\n");
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        for tool in ["symbol", "find_callers", "find_callees"] {
            let resp = call_tool(&config, tool, json!({ "name": "helper", "lang": "lua" }));
            let text = resp["result"]["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("in lua files, only their text"), "{text}");
        }
        let deep = json!({ "name": "helper", "lang": "lua", "depth": 2 });
        let resp = call_tool(&config, "find_callers", deep);
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("in lua files, only their text"), "{text}");
        let resp = call_tool(&config, "outline", json!({ "path": "a.lua" }));
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("only its text"), "{text}");
    }

    /// A file the index holds with no declaration in it is an answer with no
    /// rows, and the structured rows still hold to the outputSchema.
    #[cfg(feature = "treesitter")]
    #[test]
    fn outline_and_symbol_of_a_file_without_declarations_hold_to_their_schemas() {
        let dir = crate::testutil::TempDir::new();
        dir.write("notes.rs", "// nothing declared here\n");
        dir.write("auth.rs", "fn refresh() {}\n");
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let listed = handle(&config, None, &req("tools/list", json!({}))).unwrap();
        let schema_of = |tool: &str| -> Value {
            listed["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == tool)
                .unwrap()["outputSchema"]
                .clone()
        };

        let outline = call_tool(&config, "outline", json!({ "path": "notes.rs" }));
        assert_eq!(outline["result"]["isError"], false, "{outline}");
        let rows = &outline["result"]["structuredContent"];
        conforms(rows, &schema_of("outline"), "outline").unwrap();
        assert!(
            rows["declarations"].as_array().unwrap().is_empty(),
            "{rows}"
        );

        let symbol = call_tool(
            &config,
            "symbol",
            json!({ "name": "refresh", "path": "notes.rs" }),
        );
        assert_eq!(symbol["result"]["isError"], false, "{symbol}");
        let rows = &symbol["result"]["structuredContent"];
        conforms(rows, &schema_of("symbol"), "symbol").unwrap();
        assert!(
            rows["declarations"].as_array().unwrap().is_empty(),
            "{rows}"
        );
    }

    #[cfg(feature = "treesitter")]
    #[test]
    fn symbol_lists_the_first_declarations_of_a_common_name_and_counts_the_rest() {
        let dir = crate::testutil::TempDir::new();
        for i in 0..MAX_LIMIT + 7 {
            dir.write(&format!("src/m{i:02}.rs"), "pub fn new() {}\n");
        }
        dir.write("lib/one.rs", "pub fn new() {}\n");
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();
        let schema = symbol_schema()["outputSchema"].clone();

        let all = call_tool(&config, "symbol", json!({ "name": "new", "path": "src" }));
        let text = all["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(text.matches("fn new").count(), MAX_LIMIT, "{text}");
        assert!(text.contains("7 more declarations not shown"), "{text}");
        let data = &all["result"]["structuredContent"];
        conforms(data, &schema, "symbol").unwrap();
        assert_eq!(data["declarations"].as_array().unwrap().len(), MAX_LIMIT);
        assert_eq!(data["left_out"], 7);

        let one = call_tool(&config, "symbol", json!({ "name": "new", "path": "lib" }));
        assert_eq!(
            one["result"]["content"][0]["text"],
            "lib/one.rs:1-1  fn new"
        );
        assert_eq!(one["result"]["structuredContent"]["left_out"], 0);
    }

    /// An error names its cause, such as the permission an index file lacks.
    #[cfg(unix)]
    #[test]
    fn a_search_of_an_index_it_may_not_read_says_why() {
        use std::os::unix::fs::PermissionsExt;

        let dir = indexed_project();
        let config = Config::load(&dir.path().canonicalize().unwrap()).unwrap();
        let index = config.index_path();
        std::fs::set_permissions(&index, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&index).is_ok() {
            return;
        }
        let failed = call_tool(&config, "search", json!({ "query": "verify password" }));
        assert_eq!(failed["result"]["isError"], true, "{failed}");
        let text = failed["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("reading index "), "{text}");
        assert!(text.contains("Permission denied"), "{text}");
    }

    /// A pattern is tried only on the best-ranked places, so an empty answer
    /// with a regex says where the search looked and does not read as the code
    /// being absent.
    #[test]
    fn a_regex_no_ranked_place_matches_says_where_it_looked() {
        let (_dir, config, searcher) = paged_project();
        for (tool, arguments) in [
            (
                "search",
                json!({ "query": "verify password", "regex": "zzz_nomatch" }),
            ),
            (
                "find_similar",
                json!({ "path": "src/auth0.rs", "line": 1, "regex": "zzz_nomatch" }),
            ),
        ] {
            let request = req(
                "tools/call",
                json!({ "name": tool, "arguments": arguments }),
            );
            let resp = handle(&config, Some(&searcher), &request).unwrap();
            assert_eq!(resp["result"]["isError"], false, "{tool}: {resp}");
            let text = resp["result"]["content"][0]["text"].as_str().unwrap();
            assert!(
                text.contains("regex") && text.contains("best-ranked"),
                "{tool}: {text}"
            );
            assert!(
                resp["result"]["structuredContent"]["hits"]
                    .as_array()
                    .unwrap()
                    .is_empty(),
                "{tool}: {resp}"
            );
        }
    }

    /// A declaration or call that the filters leave out is not reported as
    /// absent from the index: the answer names the filters as the reason.
    #[cfg(feature = "treesitter")]
    #[test]
    fn a_name_the_filters_leave_out_is_not_reported_as_absent_from_the_index() {
        let dir = crate::testutil::TempDir::new();
        dir.write(
            "auth.rs",
            "pub fn load() {}\n\npub fn run() {\n    load();\n}\n",
        );
        dir.write("sync.py", "def refresh():\n    pass\n");
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let symbol = call_tool(&config, "symbol", json!({ "name": "load", "lang": "py" }));
        assert_eq!(symbol["result"]["isError"], false, "{symbol}");
        assert_eq!(
            symbol["result"]["content"][0]["text"],
            "no declaration named load in the files the filters keep",
            "{symbol}"
        );

        let callers = call_tool(
            &config,
            "find_callers",
            json!({ "name": "load", "lang": "py" }),
        );
        assert_eq!(
            callers["result"]["content"][0]["text"],
            "No calls of load found, but load is declared 1 time in the index; the symbol tool shows where.",
            "{callers}"
        );

        let callees = call_tool(
            &config,
            "find_callees",
            json!({ "name": "run", "lang": "py" }),
        );
        assert_eq!(
            callees["result"]["content"][0]["text"],
            "No declaration named run in the files the filters keep.",
            "{callees}"
        );
    }

    /// A name no file of the index declares is absent from the index, whatever
    /// filters the call gives: the filters are not what left it out.
    #[cfg(feature = "treesitter")]
    #[test]
    fn a_name_no_file_declares_is_absent_from_the_index_even_under_a_filter() {
        let dir = crate::testutil::TempDir::new();
        dir.write("auth.rs", "pub fn run() {\n    absent();\n}\n");
        dir.write("sync.py", "def refresh():\n    pass\n");
        let config = Config {
            backend: crate::config::Backend::Hash,
            root: dir.path().canonicalize().unwrap(),
            ..Default::default()
        };
        config.save().unwrap();
        pipeline::index_repo(&config, false).unwrap();

        let callers = call_tool(
            &config,
            "find_callers",
            json!({ "name": "nowhere", "lang": "py" }),
        );
        assert_eq!(
            callers["result"]["content"][0]["text"],
            "No calls of nowhere found, and no declaration named nowhere in the index.",
            "{callers}"
        );
    }

    #[test]
    fn the_guide_states_the_search_limit() {
        let guide = include_str!("../GUIDE.md");
        let guide: String = guide.split_whitespace().collect::<Vec<_>>().join(" ");
        let said = format!("(default {DEFAULT_LIMIT}, at most {MAX_LIMIT})");
        assert!(guide.contains(&said), "guide should say `{said}`");
    }

    /// Every argument a tool's schema declares is named in the guide paragraph
    /// about that tool, and a depth range the schema states is the one stated
    /// there. `find_callees` takes the arguments of `find_callers`, as its
    /// paragraph says.
    #[test]
    fn the_guide_names_every_argument_each_tool_declares() {
        let guide = include_str!("../GUIDE.md");
        let paragraph = |marker: &str| -> &str {
            let start = guide
                .find(marker)
                .unwrap_or_else(|| panic!("guide has no paragraph starting {marker}"));
            let rest = &guide[start..];
            &rest[..rest.find("\n\n").unwrap_or(rest.len())]
        };
        let paragraphs = [
            ("search", "`ripsem mcp` speaks MCP"),
            ("find_similar", "The `find_similar` tool"),
            ("outline", "The `outline` tool"),
            ("symbol", "The `symbol` tool"),
            ("find_callers", "The MCP server offers the same search"),
            ("find_callees", "The `find_callees` tool"),
        ];
        let cfg = Config::default();
        let resp = handle(&cfg, None, &req("tools/list", json!({}))).unwrap();
        for tool in resp["result"]["tools"].as_array().unwrap() {
            let name = tool["name"].as_str().unwrap();
            let Some((_, marker)) = paragraphs.iter().find(|(n, _)| *n == name) else {
                assert_eq!(name, "index_status", "{name} has no guide paragraph");
                continue;
            };
            let mut text = paragraph(marker).to_string();
            if name == "find_callees" {
                text.push_str(paragraph("The MCP server offers the same search"));
            }
            let properties = tool["inputSchema"]["properties"].as_object().unwrap();
            for (argument, schema) in properties {
                assert!(
                    text.contains(&format!("`{argument}`")),
                    "the guide paragraph on {name} does not name `{argument}`"
                );
                if argument == "depth" {
                    let top = schema["maximum"].as_u64().unwrap();
                    assert!(
                        text.contains(&format!("1 to {top}")),
                        "the guide paragraph on {name} does not give the depth range 1 to {top}"
                    );
                }
            }
            for required in tool["inputSchema"]["required"]
                .as_array()
                .into_iter()
                .flatten()
            {
                assert!(
                    text.contains(required.as_str().unwrap()),
                    "{name}: {required}"
                );
            }
        }
    }
}
