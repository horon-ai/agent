# Horon for Orca

## Use Horon without an Orca plugin

Install [Horon and its TUI](https://agent.horon.ai/reference/release/install) on the machine that runs the terminal. In Orca, open a workspace terminal (choose **Blank Terminal** if asked for an agent) and run `horon`. Run `horon --continue` to reopen the latest session for that directory, or use `/resume` to choose a session.

In an Orca pane with program-status support, Horon reports working, waiting for input, done, and error using [OSC 7501](https://github.com/stablyai/orca/blob/v1.4.310/src/main/agent-hooks/README.md). Horon detects the pane locally; no plugin, credentials, socket calls, or third-party settings are needed. Only state, progress and the two input-wait kinds are sent, not your prompt, tool arguments, session ID, or error text. Turn it off by setting `program_status = false` under `[terminal]` in `tui.toml` or `HORON_TUI_TERMINAL_PROGRAM_STATUS=false`.

Install on the execution host for SSH or WSL. Automatic status depends on Orca's pane marker reaching Horon; a shell you open yourself with nested SSH may not carry it. Orca's native **New Agent** picker, structured Chat UI, managed hooks, and Orca-native session resume/history are separate features not provided by this integration.

## Optional command-palette plugin

The older plugin adds the following commands to Orca's command palette. Each command opens its own terminal tab, leaving any running shell or agent alone.

| Command | Runs | Result |
| --- | --- | --- |
| **Horon: New Session** | `horon` | Start a new interactive session. |
| **Horon: Continue Last Session** | `horon --continue` | Ask Horon to reopen the latest saved session for the working directory. |

## Load the optional plugin

1. Use Orca desktop with host API 1.7 or later (manifest minimum `1.4.259`). In the workspace terminal, check that `horon` opens the TUI. Install [Horon with its TUI](https://agent.horon.ai/reference/release/install) on the machine running that terminal, including for SSH or WSL. Leave `HORON_NO_TUI` unset.
2. In **Settings → Plugins**, turn on plugins. Under **Development folders…**, add the folder containing `orca-plugin.json` (`packages/orca-plugin` in this checkout). No build or package install is needed.
3. Review the worker and enable `local.horon`. Open a workspace, open the command palette, then search for **Horon**. To remove the plugin, remove its development folder in Settings.

If focus stays on another tab, select the new **Horon** tab. Terminal creation only confirms the tab opened. Check that tab for CLI errors. If there is no saved session, use **New Session**. To choose a different session, use `/resume` in Horon.

## Permissions and scope

Orca runs a `trusted-worker` outside a sandbox as your desktop user, even for a remote workspace. Review `worker.mjs` before enabling it. The host permissions allow reading the focused workspace (`workspace:read`), opening a terminal with a fixed command (`terminal:send`), and focusing that terminal (`workspace:write`). The worker passes the workspace ID to Orca and never interpolates a path or prompt into the shell command.

This plugin uses the [terminal API](https://github.com/stablyai/orca/blob/main/docs/reference/plugin-host-api.md). Orca reserves `agentHarnesses` for future use. The plugin does not add Horon to the native chat picker, status hooks or Orca's agent history.

## Check and distribute

From this folder with the Orca CLI installed, run `orca plugin validate .` and `orca plugin test .`. The tests use Orca's `orca/testing` host. For a desktop check, start a session in a workspace, save a conversation, exit, then continue it from that same workspace. Check that an existing terminal is unchanged.

For a [community listing](https://orca.dev/plugins?publish=1), follow the [authoring guide](https://github.com/stablyai/orca/blob/main/docs/reference/plugin-authoring.md). Use this folder as the root of a dedicated public GitHub repository with the `orca-plugin` topic and a `vX.Y.Z` tag matching the manifest. The agent repository's release tags belong to Horon itself.
