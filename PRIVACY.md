# Privacy policy

This policy covers ripsem: the command line tool, its MCP server and the
install scripts, in every form they are distributed (GitHub releases, crates.io,
npm, winget).

ripsem is a local tool. It has no account, no server of its own, no telemetry,
no crash reporting and no update check. The author receives no data from it.

## What ripsem reads

ripsem reads the files of the directory it is run in, so it can search them.
Files hidden by `.gitignore`, `.ignore`, `.ripsemignore` or the `exclude`
setting are not read, and neither are binary files. `ripsem index --dry-run`
lists every file an index would take in.

## What ripsem stores, and where

Everything ripsem keeps stays on your machine.

- **The index**, `.ripsem/index.bin` inside the indexed directory. It holds
  the paths of the indexed files, their size, modification time and content
  hash, the text of the indexed chunks, and the search data derived from that
  text (word statistics and embedding vectors). Treat it as a copy of the
  source it was built from. ripsem keeps it out of git by writing
  `.ripsem/.gitignore`.
- **The configuration**, `.ripsem/config.toml`, with the settings you chose.
- **The embedding model**, in the platform cache directory:
  `%LOCALAPPDATA%\ripsem\cache\models` on Windows, `~/.cache/ripsem/models` on
  Linux, `~/Library/Caches/ripsem/models` on macOS, or the directory named by
  `RIPSEM_MODEL_DIR`. These are public model files and hold nothing of yours.
- **Agent integration files**, only when you run `ripsem install <agent>`:
  the MCP server entry and a short note in that agent's own project files.
  `ripsem install --dry-run` prints them first.

## Retention and deletion

ripsem never deletes or expires the index on its own, and nothing is kept
anywhere else. A re-index drops the data of files that were removed or are now
ignored. To delete everything ripsem stored for a project, delete its `.ripsem`
directory. To delete the downloaded model, delete the model directory above.
`ripsem uninstall <agent>` removes the agent integration files it added.

## Network use

ripsem makes one kind of network request: the first time the embedding model
is needed, it downloads the model files over HTTPS from Hugging Face
(`huggingface.co`). That request carries the name of the model and, like any
download, exposes your IP address to Hugging Face, whose own privacy policy
applies to it: <https://huggingface.co/privacy>. No file content, path, query
or other data from your machine is sent. Once the model is cached, ripsem
makes no network requests at all.

The download can be avoided entirely: the `hash` backend
(`ripsem model backend hash`) needs no model, and a model directory copied
from another machine is used as is.

The install scripts and the npm and winget packages download the ripsem binary
from GitHub or the registry you chose; those services' policies apply to that
download.

## The MCP server

`ripsem mcp` talks only to the program that started it, over standard input
and output. It opens no network port. Search results it returns contain
snippets of your code; what the coding agent that asked for them does with
that text is governed by that agent's own privacy policy, not this one.

## Changes and contact

Changes to this policy are made in this file and are visible in its history:
<https://github.com/Sadykhzadeh/ripsem/commits/master/PRIVACY.md>.

Questions: <https://github.com/Sadykhzadeh/ripsem/issues>.
