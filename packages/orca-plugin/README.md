# Horon for Orca

Use Orca's command palette to run [Horon](https://agent.horon.ai) in a new terminal in the active workspace. Each command opens its own tab, leaving any running shell or agent alone.

| Command | Runs | Result |
| --- | --- | --- |
| **Horon: New Session** | `horon` | Start a new interactive session. |
| **Horon: Continue Last Session** | `horon --continue` | Ask Horon to reopen the latest saved session for the working directory. |

## Load the plugin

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
