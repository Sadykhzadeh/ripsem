<h1 align="center">ripsem</h1>

<p align="center"><i>Where is the code that does this?</i></p>

<p align="center">
  <a href="https://github.com/Sadykhzadeh/ripsem/actions/workflows/ci.yml"><img alt="ci" src="https://github.com/Sadykhzadeh/ripsem/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/Sadykhzadeh/ripsem/releases/latest"><img alt="latest release" src="https://img.shields.io/github/v/release/Sadykhzadeh/ripsem?label=release&color=57606a"></a>
  <a href="LICENSE"><img alt="Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-57606a"></a>
</p>

<p align="center">
  <a href="#get-started">Get started</a> ·
  <a href="#for-your-coding-agent">Coding agents</a> ·
  <a href="#what-you-can-ask">What you can ask</a> ·
  <a href="#does-it-find-the-right-thing">Results</a> ·
  <a href="GUIDE.md">Full guide</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="https://github.com/Sadykhzadeh/ripsem/raw/HEAD/docs/demo/search-light.gif">
    <img alt="ripsem answering a description, an error message and a misremembered name" src="docs/demo/search.gif" width="880">
  </picture>
</p>

You know what the code does, but not what it is called. Describe it in your own words,
paste an error message or half-remember a name, and ripsem takes you to the function.

- **Ask the way you think.** "Strip the auth header when redirecting to another host"
  finds `should_strip_auth`. No keywords to guess.
- **Get the function, not a line.** Every answer is a whole function or type with its
  name and place, in 18 languages.
- **Your code stays with you.** No account, no API key, no server. It runs on your
  computer, and works offline after one download.
- **Your coding agent can use it too.** One command connects it to Claude Code, Cursor,
  VS Code and others.
- **Always up to date.** Each search first picks up what you changed since the last one.

## Get started

**1. Install it**

```bash
npm install -g ripsem
```

<details>
<summary>Cargo, or without npm and Rust</summary>

**Cargo:**

```bash
cargo install --locked ripsem
```

**macOS and Linux:**

```bash
curl -fsSL https://raw.githubusercontent.com/Sadykhzadeh/ripsem/master/install.sh | sh
```

**Windows:**

```powershell
irm https://raw.githubusercontent.com/Sadykhzadeh/ripsem/master/install.ps1 | iex
```

The npm package covers macOS on Apple silicon, and Linux and Windows on x64. For 64-bit
Arm Linux, use the install script. [Exact system requirements](GUIDE.md#install)

</details>

**2. Ask your code something**

```bash
cd your-project
ripsem search "retry when the connection drops"
```

The first search downloads a small language model (about 133 MB) and reads your project,
so give it a moment. After that, a search takes about half a second.

## For your coding agent

An agent that greps for words it has to guess reads a lot of files it does not need.
With ripsem it asks for the behaviour and gets the function:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="https://github.com/Sadykhzadeh/ripsem/raw/HEAD/docs/demo/setup-light.gif">
    <img alt="adding ripsem to Claude Code, indexing a repository and searching it" src="docs/demo/setup.gif" width="880">
  </picture>
</p>

Run the line for your agent inside the project, then restart the agent:

| Agent | Command |
| --- | --- |
| Claude Code | `ripsem install claude-code` |
| Cursor | `ripsem install cursor` |
| VS Code | `ripsem install vscode` |
| Gemini CLI | `ripsem install gemini` |
| Roo Code | `ripsem install roo` |
| OpenCode | `ripsem install opencode` |
| Codex | `ripsem install codex` |

It adds an MCP server and a short note that tells the agent when to use it.
`ripsem uninstall` takes both out again.
[Other clients and all the tools](GUIDE.md#use-with-coding-agents)

## What you can ask

| Your question | Command |
| --- | --- |
| Where is the code that does this? | `ripsem search "check the password"` |
| Where is this defined? | `ripsem symbol refresh` |
| What does its code say? | `ripsem symbol refresh --code` |
| Who calls it? | `ripsem callers refresh` |
| What does it call? | `ripsem callees refresh` |
| What else looks like this code? | `ripsem similar src/auth.rs:40-72` |
| What is in this file? | `ripsem outline src/auth.rs` |

Narrow a question to a folder, a language or the files your branch changed:

```bash
ripsem search "retry on failure" --in src --lang rust --since main
```

Every answer can also be printed as JSON for scripts.
[All commands and options](GUIDE.md#usage)

## ripsem or grep?

Both. They answer different questions.

| | grep | ripsem |
| --- | --- | --- |
| You know | the exact text | what the code does |
| You get | every line that has it | the few functions that answer, best first |
| Best for | renaming, counting, finding all uses of a string | finding your way in code you do not know |

## Does it find the right thing?

We asked it questions about four open-source projects (axum, scrapy, nest and caddy) and
counted how often the right file was among the first ten results:

| | Questions written by hand | Questions from code comments |
| --- | ---: | ---: |
| **ripsem** | **86%** | **91%** |
| ripsem, larger code model | 87% | 93% |
| ripgrep with the same words | 29% | 42% |

That is 100 questions written by hand and 1,043 taken from comments, which were removed
from the code first. It is not perfect: for one hand-written question in seven, the
right file was not in the first ten.
[The method, the limits and the detailed results](GUIDE.md#how-well-it-finds-things)

## How it works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="https://github.com/Sadykhzadeh/ripsem/raw/HEAD/docs/how-it-works-light.svg">
    <img alt="ripsem index cuts files into chunks and stores embedding vectors and code-aware terms; a search runs vector similarity and BM25 over them and merges both rankings into ranked places" src="docs/how-it-works.svg" width="880">
  </picture>
</p>

ripsem cuts your code into functions and types, then searches them in two ways at once:
by meaning, with a language model on your computer, and by the exact words. The two
rankings become one, so both a vague description and a precise error message work. The
index is one file in your project, and git ignores it.
[The full story](GUIDE.md#how-it-works)

## Learn more

- [**The guide**](GUIDE.md): every command, option and setting
- [**Models**](GUIDE.md#models): a larger one for better results, a smaller one for speed
- [**Configuration**](GUIDE.md#configuration): what to leave out of the index
- [**Troubleshooting**](GUIDE.md#troubleshooting): when something is missing or slow
- [**Changelog**](CHANGELOG.md) and [**contributing**](CONTRIBUTING.md)

## License

Apache-2.0, see [LICENSE](LICENSE).
