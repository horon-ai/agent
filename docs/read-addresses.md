# What `read` can open

Besides ordinary files, `read` resolves these addresses. Line selectors (`:40-80`, `:raw`) and `start_line`/`end_line`/`offset`/`limit` work as on a file wherever the table does not say otherwise.

| Address | Returns | Notes |
| --- | --- | --- |
| `rule://<name>` | The active rule's body, whole, without frontmatter or line numbers, headed by `## Rule: <name>` and `Source: <path>` | Unknown names fail with sorted active names; subpaths are refused; skipped under `--no-rules` |
| `skill://<name>` | The skill's `SKILL.md`, whole, without line numbers, headed by its base directory | An unknown name fails with the list of installed names. See [skills.md](skills.md) |
| `skill://<name>/<path>` | A file inside the skill folder | Paths leaving the folder are refused |
| `horon://` | The list of these documentation pages | |
| `horon://<page>` | One page of this documentation, whole, without line numbers (`horon://tools.md`; `.md` and letter case may be left out) | Built into the binary, so it matches the running version |
| `memory://` | Stored memories, newest first | Behavior depends on `[memory] backend` (`hindsight` returns `HINDSIGHT_UNADDRESSABLE`; see [memory.md](memory.md)) |
| `memory://<id>` | One memory with its metadata | Change memories with the active backend's memory tools, never `write` |
| `memory://root/<path>` | One file under the `local` backend memory root | Only when `[memory] backend = "local"` ([memory.md](memory.md)) |
| `artifact://<id>` | The full output a tool result was cut from | Only this session's artifacts; kept per session up to 256 MiB, oldest first deleted |
| `history://current` | This session's stored transcript, including what compaction removed from the model's view | Needs `[tools] context_notes = true` (default) |
| `history://<session-id>` | The transcript of a session this one spawned | Not other sessions |
| `agent://<id>` | The result a finished child agent published | See [swarm.md](swarm.md) |
| `pr://<number>` | A pull request: state, failing and running checks, text, changed files, comments, reviews and comments on lines | Needs the GitHub CLI `gh`, signed in. The repository is the one of the working folder; `pr://<owner>/<repository>/<number>` names another |
| `pr://<number>/diff`, `pr://<number>/diff/<path>` | Its changes, all or those of one file or folder | |
| `issue://<number>` | An issue with its comments | Same forms as `pr://` |
| `pr://`, `issue://` | The 30 newest open ones | `pr://<owner>/<repository>` for another repository |
| `<file>.zip`, `.tar`, `.tar.gz`, `.tgz` | Member list; `archive.zip:dir/file.txt` reads one member | The member list always comes whole; leading `./` in member names is normalized. Enforces `restricted_paths` and refuses FIFOs/non-regular files. Members over 8 MiB are refused, with a selector too: extract those with `bash`. Absolute paths and `..` are refused |
| `<file>.db`, `.sqlite`, `.sqlite3`, `.db3` | Tables with row counts, and views; `app.db:users` shows the schema and 50 rows | Opened read-only. Pick rows with `?limit=&offset=`, with a selector (`app.db:users:5-6`, `app.db:users:-20`) or with `limit`/`offset`; `:raw` and several ranges are refused. The table list always comes whole |
| `<file>.pdf` | The text of its pages, up to 64 KiB inline (larger results overflow to an `artifact://` address) | A selector or a line range picks pages: `file.pdf:3-5`, `file.pdf:-1`. Per-page extraction errors are noted without failing readable pages, and pages without text (such as scans) are named. A PDF with a password is refused |
| `<file>.ipynb` | Its cells as text, then their outputs in short form | `:raw` returns the JSON ([editing.md](editing.md#jupyter-notebooks)) |
| PNG, JPEG, GIF, WebP, HEIC, HEIF, AVIF | Sent to the model as an image when it accepts images (up to 20 MB vision cap) | PNG and JPEG are decoded first: a corrupt image is refused with `the image data is corrupt` instead of breaking the conversation |
| BMP, ICO, TIFF | Converted to PNG, then sent | |
| A file that is no UTF-8 text | What it is and how to open it with `bash` | Recognized by their content: images and PDFs without an ending (read as such), UTF-16, Korean and Japanese encodings, Word, Excel, PowerPoint and OpenDocument files |
| UTF-8 text with a few broken bytes | The text, with `�` in those places and a line that counts them | Such as a log with a cut character. The edit tools refuse the file |

## Cases

| Situation | What to do |
| --- | --- |
| A tool result ends with an `artifact://` address | `read` it with a line range for the part you need |
| You need text compaction removed | `read history://current` with a selector, or `conversation_search` |
| A child agent finished | `read agent://<id>` |
| You were asked to look at a pull request | `read pr://<number>`, then `read pr://<number>/diff/<path>` for the files that matter |
| A question about Horon itself | `horon` tool to search, then `read horon://<page>` |
| `history://` refused | `[tools] context_notes` is off |
