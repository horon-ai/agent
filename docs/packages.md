# Packages (extensions and plugins)

A package adds tools, commands and event observers. Its native executable or Node.js script runs as a separate child process under your user account. Nothing is loaded into the agent process.

| Kind | Root file | Carries |
| --- | --- | --- |
| Extension | `extension.toml` | A native executable or script |
| Plugin | `plugin.toml` | One bundled `extension.toml`, resource files, the executable or script |

## Manage packages

| Command | Effect |
| --- | --- |
| `horon package install <SOURCE> [--pi] [--project <DIR>] [--replace]` | Validate, copy, register (`<SOURCE>` accepts a Horon directory, a pi `.ts`/`.js`/`.mjs`/`.mts`/`.cjs`/`.cts` script, or `npm:name[@version]`); installing is consent to run it with your permissions |
| `horon package list [--kind extension\|plugin]` | Source, version, scope, kind, state |
| `horon package verify` | Re-check every published copy in the catalog against its recorded SHA-256 hashes (takes no `<id>`) |
| `horon package disable <id>` | Keep the copy, stop loading it |
| `horon package enable <id>` | Load the disabled copy again |
| `horon package invoke <id>:<command> [args...]` | Run in a fresh session without calling a model (`horon --plan package invoke` is refused at startup). A template prints its expansion. |
| `horon package remove <id>` | Revoke the copy. The ID remains reserved until `--replace`. |

A folder dropped into `<home>/packages/inbox/<id>/` is installed by a running daemon the same way.

## Install a pi extension

Use Node.js 22.18+ and npm on `PATH`. Choose a trusted source. Each line below is an alternative installation.

```sh
horon package install ./hello.ts
horon package install ./my-pi-package
horon package install npm:@fitchmultz/pi-calculator@4.1.24
horon package install --pi .pi/extensions --project .
```

A directory with `package.json` and `pi.extensions` is recognized automatically. Use `--pi` to select an index or scan a trusted extensions folder, including `~/.pi/agent/extensions`. Horon never activates a project just because you entered it. All entries in one install share one ID and event bus. To update, repeat the original install with `--replace` and the same scope. Check the ID with `horon package list`.

Use `ext__pi-hello__hello` with `{"name":"Alex"}` for the official `hello.ts`. For the official `event-bus.ts`, run `horon package invoke pi-event-bus:emit hello` or enter `/pi-event-bus:emit hello` in the TUI, ACP or Tern. Read text notifications with `/pi-event-bus:pi-status` in the same session. A CLI invocation starts fresh. Commands use the normal approval policy. If asked, approve and repeat the command. Tool profiles still control exposure. The default `acp` tool profile hides package tools. For model access use `horon acp --tool-profile core`. Direct package commands still work under the command approval policy.

The installer downloads pinned build tools and resolves npm dependencies with lifecycle scripts disabled. It probes registrations in QuickJS and publishes one verified Node script. Installed copies run offline. This subset supports tools, commands and metadata observers. It cannot grant access to Node, filesystem, shell, network, live model, private history or interactive pi widgets. Blocking and rewriting hooks fail at registration. Install failures leave the old copy in place. See the [compatibility matrix](https://agent.horon.ai/reference/runtime/packages#pi-extensions).

## What happens at run time

| Case | Result |
| --- | --- |
| A package is installed while a session is open | The session sees it from its next turn |
| A package tool is called | Approved like any tool, then the child process starts (or is reused) after the `extension.toml` digest is checked |
| The digest no longer matches | The child is not started |
| A hosted shared worker | Package children are refused ([hosting.md](hosting.md)) |
| A `core` session | Package tools are listed behind `toolbox` like other non-eager tools |
| `horon --plan package invoke` | Refused at startup (`package invoke cannot start an extension in plan mode`) |
| `secrets_mode = "obfuscate"` on an executable package command | `lost_secret` refuses unresolved secret placeholders before approval or child launch |

## Writing one

For JavaScript and TypeScript, install Node.js 22.18 or newer on the agent's `PATH`. Use this section in `extension.toml` in place of `[targets]` for either package kind.

```toml
[script]
runtime = "node"
entry = "hello.mjs"
```

The entry path is relative to `extension.toml`. Use a single `.js`, `.mjs`, `.cjs`, `.ts`, `.mts` or `.cts` file. Node strips erasable types without type checking. Bundle dependencies and compile JSX or TypeScript that requires transformation to JavaScript before installation. For native Horon manifests the installer copies only declared files and runs no npm commands.

Run `horon package install tests/fixtures/package-node` from the source repository and call `ext__node-hello__greet` with `{"name":"Alex"}`. For Rust, use `horon-agent-extension-sdk` and `tests/fixtures/package-example`. Both speak newline-delimited JSON-RPC over standard input and output. See https://agent.horon.ai/reference/runtime/packages for the protocol, targets, signing and limits.
