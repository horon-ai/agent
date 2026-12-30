# Install and update

## Choose a method

| Situation | Command |
| --- | --- |
| macOS, Linux, FreeBSD | `curl -fsSL https://raw.githubusercontent.com/horon-ai/agent/main/scripts/install/install.sh \| bash` |
| Windows (PowerShell) | `irm https://raw.githubusercontent.com/horon-ai/agent/main/scripts/install/install.ps1 \| iex` |
| You already use npm | `npm i -g @horon-ai/horon` (a launcher plus one platform package with both binaries) |
| Container | `docker run --rm ghcr.io/horon-ai/agent:latest --version` (headless daemon image) |
| From source | `cargo build --release -p horon-agent` (Rust 1.99+, edition 2024); `cargo build --release -p horon-tui` for the client |
| A downloaded release or a local build | `horon install-release --assets <dir> --agent-version <version>`; add `--source-binary <path>` to install a local build the same way |

Release assets cover Linux (x86_64, aarch64), macOS (aarch64, x86_64), Windows (x86_64, aarch64) and FreeBSD (x86_64). FreeBSD has no `horon-tui`, so it runs headless only.

## What the installer does

1. Downloads the release archive and `SHA256SUMS`.
2. `horon install-release` verifies the checksum, stages an immutable version directory under `<home>/builds/versions/<version>/`, and switches the `stable` and `current` links.
3. Links three launchers: `horon`, `hrn`, `horon-agent`. A different program with the same name is never overwritten.
4. Fetches `horon-tui` from the same release when one exists. A client that cannot be verified prints one line and the agent installs alone.
5. On a first install in a terminal, runs `horon setup` (below). An update, a piped or CI run, Git Bash on Windows and `HORON_NO_SETUP=1` (or `-NoSetup` for `install.ps1`) print the hint instead.

| Case | Result |
| --- | --- |
| The version directory already holds the same bytes | Reused |
| It holds different bytes | Refused, never overwritten |
| The archive has links, absolute paths, `..`, duplicates, or exceeds 512 MiB per file / 2 GiB total | Refused |
| Same release reinstalled with `install.sh` | Uses the cached archive when this run's `SHA256SUMS` lists the same digest; `HORON_AGENT_NO_DOWNLOAD_CACHE=1` disables the cache |

## Register with Paseo and Tern

After successful `horon install-release`, Horon adds a custom ACP provider to an existing regular `$PASEO_HOME/config.json` (default `~/.paseo/config.json`) only if `agents.providers.horon` is unset. It does not install Paseo, create its configuration, change its networking, or reload it. Reload or restart Paseo and choose **Horon**. The provider invokes the local launcher with `acp`; no TUI or Paseo plugin is needed.

Set `HORON_NO_PASEO=1` to skip. Setting `HORON_NO_SETUP` or `CI` skips it as well. If Paseo runs on another host, install Horon on that host. Installing with npm alone does not run the release-install hook.

When Tern is installed or its configuration directory exists, `horon install-release` and `horon update` also register `horon` in Tern's `settings.json` (`agents.custom[]`) so bare `horon` inside Tern opens plugin-free native structured chat (`tern acp horon`) without installing a Tern plugin or Python. Existing entries pointing at another command are left untouched. Set `HORON_NO_TERN=1` to opt out (setting `HORON_NO_SETUP` or `CI` also skips registration during install).

## After installing: `horon setup`

`horon setup` checks what this machine needs and installs the missing system packages with the platform's package manager after one confirmation.

| Item | Kind | Why | Installed with |
| --- | --- | --- | --- |
| `horon-tui` | required | the terminal client | not installed by setup; reinstall with the installer or `npm i -g @horon-ai/horon` (none on FreeBSD) |
| provider | required | a model to talk to | not installed by setup; `horon provider add <name> --base-url <url> --model <id> --api-key-stdin` ([providers.md](providers.md)) |
| `git` | recommended | worktree isolation, git review | package manager (`xcode-select --install` on macOS without Homebrew) |
| Python 3.10+ | recommended | the `eval` tool | package manager |
| `wl-paste` or `xclip` | recommended, Linux desktop only | pasting images in the TUI | package manager (`wl-clipboard` on Wayland, `xclip` on X11) |
| `rust-analyzer`, `typescript-language-server`, `pyright-langserver`, `gopls` | optional | the `lsp` tool | `rustup`, `npm`, `go`, only when that toolchain exists |
| Chrome, Chromium, Edge or Brave | optional | the `browser` tool | not installed by setup |
| `lldb-dap` or gdb 14+, `debugpy`, `dlv` | optional | the `debug` tool | not installed by setup; Xcode or LLVM, `pip install debugpy`, `go install github.com/go-delve/delve/cmd/dlv@latest` |

| Case | What happens |
| --- | --- |
| Package manager | Homebrew on macOS; apt-get, dnf, pacman, zypper, apk (then Homebrew) on Linux; pkg on FreeBSD; winget, then Scoop, on Windows |
| A system package manager needs root | The command runs behind `sudo` when you are not root; without `sudo` it is printed for you to run as root |
| No package manager | The missing items are listed with what to install |
| Not on a terminal | Nothing is installed; `horon setup --yes` installs without asking |
| Language servers | Asked separately (default no); `--lsp` installs them |
| `--check` / `--json` | Report only; exit `1` when a required item is missing |
| First bare `horon` on a terminal | Runs setup once when `$HORON_HOME/setup.json` is absent and no provider is configured, which covers npm and copied binaries. The marker is written first, so an interrupted run is not offered again. A home whose `config.toml` already names a `[providers.<name>]` profile goes straight to the client, even before its credential is entered. `HORON_NO_SETUP=1`, `HORON_NO_TUI`, `--resume`, `--goal` and a hosted process skip it |

Every run writes `$HORON_HOME/setup.json`; delete it to have the installer or the first launch run setup again.

## Update

| Installed with | Update with |
| --- | --- |
| Installer or `install-release` | `horon update` |
| npm | `npm i -g @horon-ai/horon`; the launcher sets `HORON_AGENT_NO_AUTO_UPDATE=1` so the agent's own updater stays off |
| Container | Pull a newer image tag |

`horon update` and `/update` in the TUI install the release immediately. Keep working in open sessions. Even between turns, clients stay connected to the same server. New clients also use it while the update is pending. The update moves `horon-tui` (the `horon-tui` launcher and `builds/current/horon-tui`) to the new release together with `horon`, so a newly started client is always the same release. Restart `horon-tui` when you want the new client.

The shared server switches versions automatically after the last client disconnects, the reconnect grace expires and all work finishes. There is no forced timeout. A server without safe reload support picks up the installed version on its next start. After a separate installation, `horon server reload --when-idle` requests the same behavior. A plain `horon server reload` restarts the server immediately and clients have to reconnect.

Releases that are finished versions are offered. `horon update` on a prerelease such as `v0.2.0-beta` also takes the next prerelease of the same version, and the finished version once it is out. To install a certain version, set `HORON_AGENT_VERSION=v0.2.0-beta.2` for the installer.

`horon changelog [VERSION]` shows release notes without updating. `horon serve` checks for updates only when asked. `--no-update` skips the check everywhere.

## Linux servers

The release binary needs only glibc, libm and libgcc_s. TLS uses rustls with the union of the built-in webpki roots and the OS trust store, so a private CA added to the OS store is trusted. Verification cannot be turned off.

## Uninstall

Use `bash scripts/install/uninstall.sh --dry-run` from a source checkout to preview removal. The uninstaller preserves custom `horon-tui` wrappers and aliases linked to another installation.

`uninstall.sh` honors `HORON_HOME`, stops only daemons of that installation, and removes only launcher links that point at it. It also removes the archives that `install.sh` keeps in the cache folder. The `PATH` line in the shell's startup files stays, because other programs may use the same folder, and the script names those files.

## Data location

Data lives in `~/.horon`, or `HORON_HOME`. Releases up to v0.1.1 used `~/.horon-agent`.
