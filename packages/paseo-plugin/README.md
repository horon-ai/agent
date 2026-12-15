# Horon for Paseo

Installing a Horon release on the same machine as an existing, configured Paseo
registers Horon as a [custom ACP provider](https://paseo.sh/docs/custom-providers).
No Paseo plugin installation, global plugin enablement, TUI install or relay is
needed for this connection. On a Paseo daemon already running, apply the change
with `paseo reload` or restart Paseo yourself. Select **Horon** as a provider.

The provider opens the installed, stable Horon launcher as the two argv entries
`[launcher, "acp"]`. JSON-RPC is on stdio; no shell interpreter or TCP listener
is added. Paseo controls session launch; Horon still needs its own working model
configuration and approval policy. Paseo's generic ACP provider does not apply
Horon system-prompt overrides; configure those in Horon. History/resume depends
on the capabilities negotiated by the two installed versions.

After successful release activation, Horon updates an existing regular
`$PASEO_HOME/config.json` (default `~/.paseo/config.json`) by adding
`agents.providers.horon` only if unset. It does not install Paseo, create a new
Paseo home, change credentials, plugins or networking, start or reload a
daemon, or update a custom or explicitly disabled Horon entry. Invalid or
symlinked configuration is left alone; write errors never fail Horon install.
The replacement is atomic and rechecks the original data first, but external
Paseo writes do not participate in a shared lock; avoid simultaneous edits.

Set `HORON_NO_PASEO=1` or `HORON_NO_SETUP=1` to skip registration. CI skips it
by default. For a remote Paseo host, install Horon there; the installer never
changes a remote host. If Paseo is installed later, reinstall Horon with that
Paseo config present or add the custom ACP provider using the Paseo guide.

Verify on an isolated Paseo daemon: register an installed launcher, run
`paseo provider diagnostic horon --json`, start one benign task, and test stop
and resume separately. Never point these checks at a live user daemon unless
requested. A successful config edit is not proof of model or UI behavior.
