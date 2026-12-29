# Packages (extensions and plugins)

A package adds tools, commands and event observers. Its native executable or Node.js script runs as a separate child process under your user account. Nothing is loaded into the agent process.

| Kind | Root file | Carries |
| --- | --- | --- |
| Extension | `extension.toml` | A native executable or script |
| Plugin | `plugin.toml` | One bundled `extension.toml`, resource files, the executable or script |

## Manage packages

| Command | Effect |
| --- | --- |
| `horon package install <dir> [--project <root>] [--replace]` | Validate, copy, register; installing is consent to run it with your permissions |
| `horon package list [--kind extension\|plugin]` | Source, version, scope, kind, state |
| `horon package verify` | Re-check every published copy in the catalog against its recorded SHA-256 hashes (takes no `<id>`) |
| `horon package disable <id>` | Keep the copy, stop loading it |
| `horon package remove <id>` | Remove the record |

A folder dropped into `<home>/packages/inbox/<id>/` is installed by a running daemon the same way.

## What happens at run time

| Case | Result |
| --- | --- |
| A package is installed while a session is open | The session sees it from its next turn |
| A package tool is called | Approved like any tool, then the child process starts (or is reused) after the `extension.toml` digest is checked |
| The digest no longer matches | The child is not started |
| A hosted shared worker | Package children are refused ([hosting.md](hosting.md)) |
| A `core` session | Package tools are listed behind `toolbox` like other non-eager tools |
| `secrets_mode = "obfuscate"` on an executable package command | `lost_secret` refuses unresolved secret placeholders before approval or child launch |

## Writing one

For JavaScript and TypeScript, install Node.js 22.18 or newer on the agent's `PATH`. Use this section in `extension.toml` in place of `[targets]` for either package kind.

```toml
[script]
runtime = "node"
entry = "hello.mjs"
```

The entry path is relative to `extension.toml`. Use a single `.js`, `.mjs`, `.cjs`, `.ts`, `.mts` or `.cts` file. Node strips erasable types without type checking. Bundle dependencies and compile JSX or TypeScript that requires transformation to JavaScript before installation. Horon does not install npm packages or copy undeclared files.

Run `horon package install tests/fixtures/package-node` from the source repository and call `ext__node-hello__greet` with `{"name":"Alex"}`. For Rust, use `horon-agent-extension-sdk` and `tests/fixtures/package-example`. Both speak newline-delimited JSON-RPC over standard input and output. See https://agent.horon.ai/reference/runtime/packages for the protocol, targets, signing and limits.
