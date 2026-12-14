# herdr-plugin

In a local Herdr session, the TUI bundles `packages/herdr-plugin`. It builds a short `project/topic` title from an accepted prompt and local paths without an extra model call. A manual session name or saved label takes priority. The first detected work area stays with the session across resumes. While attached, the TUI publishes `area`, `name`, `session` and `pid` in `$HORON_HOME/herdr-plugin/work-area/<terminal>.json`. `--no-title` or `title.enabled = false` disables naming and area publication independently of status reports.

In herdr-core, a single-terminal tab with `herdr.tab` and `herdr.space` labels follows the session title. Rename the tab to take control and clear its name to resume automatic updates. The plugin checks the document version before writing and leaves split tabs and Ovis layouts alone. Original Herdr v0.9.5 has no version check for tab renames, so the TUI updates the window title and leaves its tab labels alone.

The TUI compiles `mod.rs` directly. No installer is required. Test with `cargo test --locked -p horon-tui --lib herdr -- --test-threads=1`.
