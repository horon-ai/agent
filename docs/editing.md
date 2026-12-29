# Reading and editing files

## Pick the tool

| Change | Tool |
| --- | --- |
| Look at a file or a range | `read` (`start_line`/`end_line`, or `offset`/`limit`; selectors such as `path:40-80`, `path:raw`) |
| List a directory | `ls` |
| Create or overwrite a whole file | `write` |
| Replace line ranges in one file (default `edit` form) | `read`, then `edit` with anchored `ops`; also `delete: true` or `move_to` |
| Replace exact text in one file | `edit` with `old_string`/`new_string`, or an `edits` array (all apply or none) |
| Same literal or regex replacement in many files | `replace` (all apply or none) |
| Several files or hunks at once, add/delete/move files | `apply_patch` (Codex `*** Begin Patch` envelope or unified diff) |
| Rewrite by syntax shape | `ast_edit` (ast-grep pattern and template) |
| Take back the last file change | `undo`; `redo` reapplies it |

## `read`

- Text comes with line numbers, at most 256 KiB per call; the result names the next `start_line` when there is more. Default page size is 5,000 lines (`[tools] read_default_limit`). Passing an `offset` or `start_line` past EOF reports the file's total line count cleanly.
- Missing paths suggest candidate filename matches in the workspace when available, and broken symlinks are reported explicitly. Reads refused by `restricted_paths` are never remembered as seen.
- Reading a file again: an unchanged range already shown comes back as one line saying so; a whole-file reread of a changed file comes back as a diff. `full: true` always sends the body.
- `read` also opens URLs such as `skill://` and `horon://`, archives, SQLite files, PDFs and images ([read-addresses.md](read-addresses.md)).
- Lines over 2,000 bytes are cut, with the number of bytes left out.
- A UTF-8 byte order mark is not shown. `edit` and `apply_patch` match the text without it and leave it in the file; `write` stores exactly the content it is given.
- A named pipe, a socket or a device is refused, because reading one may never end.

## `edit`

| Case | Result |
| --- | --- |
| `old_string` found once | Replaced |
| Found several times | Refused unless `replace_all: true` |
| Not found | Refused with the closest match; nothing changes |
| The file uses CRLF and `old_string` has LF | Matched as CRLF; CRLF endings are preserved across `hashline`, `replace`, and `ast_edit` |
| `edits` given (as an array or JSON text) and the shorthand fields are empty strings | The shorthand is ignored |
| `old_string`/`new_string` or `ops` accidentally include copied `read` line-number prefixes | Copied line-number/hashline prefixes are stripped when matching |
| Target path does not exist | Refused with missing-file hints (candidate matches or `write` suggestion) |
| `[tools] enforce_seen_line_guard = true` and the lines were not read | Refused until you `read` that range |

The model gets back up to 30 of the changed lines and both ends of the edited region. The complete diff of `edit`, `write` and `apply_patch` stays in the stored result for clients to draw and is not sent to the model, which wrote it.

## Jupyter notebooks

`read` shows an `.ipynb` file as its cells, and `edit` and `write` take the same form back.

```
# %% [markdown] id=intro
# Title
# %% [code] id=calc
x = 41
```

| Need | Do |
| --- | --- |
| Change a cell | `read`, then `edit` its lines as in any file |
| Add a cell | Insert a heading `# %% [code]`, `[markdown]` or `[raw]` and its lines; the id is made for you |
| Move or remove a cell | Move or remove its heading together with its lines |
| Create a notebook | `write` a new `.ipynb` whose first line is a cell heading |
| See the outputs | They follow the last line of a `read`, shortened; images appear as their type and size |
| Work on the JSON itself | `read path:raw`, then `apply_patch` or `replace` |

A changed code cell loses its old outputs and execution count. Every other byte of the file stays as it was. A notebook older than format 4, or one whose cells contain a line like a heading, is shown as JSON.

## `apply_patch`

1. Every file in the patch (`patch`, or the `input` alias) is checked before anything is written, against the content earlier hunks leave behind (a file updated twice sees its first update), including self-move and `@generated` preflight checks and per-chunk macOS NFD normalization matching.
2. One hunk that does not apply fails the whole patch: `✗ <path>`, `No files changed: the patch failed preflight.`, verdict `failed`. Nothing is written.
3. Each file keeps its line endings and its final newline or lack of one; in a mixed-ending file, unchanged lines keep their bytes.
4. A write that fails after preflight (I/O error) leaves earlier files written and carries `failed`.

| Part of a patch | Rule |
| --- | --- |
| Context and removed lines | Must equal the file's lines exactly, indentation and trailing spaces included; otherwise the patch fails |
| Position in a unified diff | The declared line; the hunk is not moved. When its lines stand elsewhere, the refusal names the line |
| `git diff` output | Quoted names and empty new or deleted files work. A rename, copy, binary change, symbolic link or bare mode change fails the whole patch and says what to use; a mode beside other changes is left out and named |
| Position in a `*** Begin Patch` hunk | The first exact match after the previous hunk; `@@ <line>` starts the search after that line, whose own indentation may differ |
| `*** Add File` body | Every line starts with `+`, blank ones too; a line without it is refused |
| `*** Add File` on an existing path | Replaces the file and says so; in a unified diff, creating an existing file is refused |

## Edit modes

`[tools] edit_mode` picks the form `edit` is shown with; `edit` accepts both forms in either mode and tells them apart by the fields a call fills. A call that mixes them is refused.

| `edit_mode` | `edit` takes | `read` prints |
| --- | --- | --- |
| `hashline` (default) | `ops` (`start_anchor`, optional `end_anchor`, `new_text`, `kind`, `block`), or `delete: true`, or `move_to: "<path>"` | `line#tag` anchors unless the call passes `hashline: false` |
| `replace` | `old_string`/`new_string`, or an `edits` array | plain numbered lines unless the call passes `hashline: true` |

`HORON_AGENT_EDIT_MODE` overrides the setting for one process. A call to the former tool name `hashline_edit` runs `edit`.

## Hashline edits

Anchored `ops` name the lines `read` printed as `line#tag`.

| Case | Result |
| --- | --- |
| Any anchor stale (file changed since the read) | Whole call refused, file untouched |
| Spans overlap | Refused |
| Empty `new_text` | Deletes the span |
| `move_to` to an existing path | Refused (use `apply_patch` to replace on purpose) |
| `move_to` or `end_anchor` is `""` | Treated as omitted |
| A `----` anchor (line over 2,000 bytes) | Refused |

## `ast_edit` and `ast_grep`

A template metavariable the pattern does not capture is refused, as is a capture group that a `replace` with `regex: true` does not define (`$1xt` names the group `1xt`; write `${1}xt`). Metavariables `$A` (one node) and `$$$ARGS` (many) work in every supported language, including Python and Go. Replacing a node keeps the statement terminator after it (`return a - b;` keeps its `;`).

## Undo and redo

- One tool call is one undo unit, even across several files. History is per session and lasts until the process exits; it holds up to 64 MiB, dropping the oldest units.
- `undo` refuses when another process changed the file since; `force: true` overwrites and lists the paths. `redo` checks the same way.
- After a restart there is nothing to undo.

## Guards on every write

- `~/…` and `file://…` name the file they stand for, in every tool that takes a path. A folder that is really called `~` is `./~`. Addresses such as `skill://` and `history://` are read-only.
- macOS programs store a name such as `한글.txt` or `café.md` with its letters in pieces. A path with whole letters finds that file, a search finds text in either form, an edit or a V4A patch finds such letters inside a file and writes the new text the same way, and writing to it changes that file and makes no second one. A shell command still needs the stored name; a pattern such as `*.txt` matches it.
- Paths outside the workspace are writable by absolute path, `~/`, `..` or a symlink, the same as from `bash`; `[tools] approval_mode` and `restricted_paths` decide whether the call asks first ([safety.md](safety.md)). A hosted process (`HORON_AGENT_HOSTING_MODE` set) or a process with `[sandbox] enabled = true` keeps writes inside the workspace and `--add-dir` roots (plus `[sandbox] writable`), across `..` and symlinks.
- Writes targeting a deleted or renamed working directory are refused (`gone_dir`), calls carrying unresolvable `«SECRET:...»` placeholders under `secrets_mode = "obfuscate"` fail closed (`lost_secret`), and FIFOs/special files are refused without blocking ([safety.md](safety.md)).
- Files marked as generated are refused when `[tools] block_auto_generated = true` (the default).
- Deleting a protected path (the workspace root, home, system folders) is refused ([safety.md](safety.md)).
