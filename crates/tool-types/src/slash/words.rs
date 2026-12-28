//! The fixed words a command takes as its first argument.
//!
//! Each list mirrors the words the server's handler accepts
//! (`crates/app-core/src/server/runtime_commands.rs` and the modules it calls),
//! in the order its usage line names them, followed by the other spellings the
//! handler accepts for the same word. A command whose argument is free text,
//! such as `/goal <token-budget> <objective>`, or whose first argument is a name
//! only the server knows, such as `/logout <profile> confirm`, has no list:
//! offering words there would offer a line the server refuses.

/// One word: what it is typed as, what it does, the argument that follows it,
/// and the word it is another spelling of.
///
/// An argument written `<name>` is required, so taking the word leaves a space
/// for it; one written `[name]` may be left out, so the word is sent as it is.
#[derive(Debug, Clone, Copy)]
pub struct Word {
    pub name: &'static str,
    pub does: &'static str,
    pub takes: Option<&'static str>,
    /// The listed word this one means the same as. Such a word is offered
    /// only once something is typed, so the bare list stays the usage line.
    pub same_as: Option<&'static str>,
}

const fn word(name: &'static str, does: &'static str) -> Word {
    Word {
        name,
        does,
        takes: None,
        same_as: None,
    }
}

const fn taking(name: &'static str, does: &'static str, takes: &'static str) -> Word {
    Word {
        name,
        does,
        takes: Some(takes),
        same_as: None,
    }
}

const fn alias(name: &'static str, same_as: &'static str) -> Word {
    Word {
        name,
        does: "",
        takes: None,
        same_as: Some(same_as),
    }
}

const fn alias_taking(name: &'static str, same_as: &'static str, takes: &'static str) -> Word {
    Word {
        name,
        does: "",
        takes: Some(takes),
        same_as: Some(same_as),
    }
}

/// The words `command` takes, or `None` for a command with no fixed words.
pub fn subcommands(command: &str) -> Option<&'static [Word]> {
    // `boolean_action` in the server: the switches and `/memory` share it.
    const SWITCH: &[Word] = &[
        word("status", "show whether it is on"),
        word("on", "turn it on for this session"),
        word("off", "turn it off for this session"),
        word("toggle", "flip it"),
        alias("show", "status"),
        alias("enable", "on"),
        alias("disable", "off"),
    ];
    // Each list is a `const` block: a table built by `const fn` calls is only
    // `'static` when it is evaluated at compile time.
    let words: &'static [Word] = match command {
        "advisor" | "autoreview" | "autojudge" => SWITCH,
        "memory" => {
            const {
                &[
                    word("view", "show the injected memory payload"),
                    word("stats", "show active memory backend statistics"),
                    word("diagnose", "run active memory backend diagnostics"),
                    word("queue", "show pending sharpshooter deltas"),
                    word("sync", "run backend maintenance and consolidation now"),
                    word("enqueue", "enqueue backend consolidation"),
                    word("rebuild", "rebuild backend memory summary"),
                    word("clear", "clear active backend memory scope"),
                    word("reset", "reset active backend memory scope"),
                    taking(
                        "mm",
                        "manage Hindsight mental models",
                        "<list|show|refresh|history|seed|delete|reload>",
                    ),
                    taking(
                        "backend",
                        "show or switch memory backend",
                        "[off|sharpshooter|mnemopi|local|hindsight|wiki]",
                    ),
                    word("status", "show the memory status"),
                    word("on", "turn memory on for this session"),
                    word("off", "turn memory off and drop pending notes"),
                    word("toggle", "flip memory on or off"),
                    word("extract", "schedule a memory extraction now"),
                    alias("show", "status"),
                    alias("enable", "on"),
                    alias("disable", "off"),
                ]
            }
        }
        "plan" => {
            const {
                &[
                    word("status", "show whether plan mode is on"),
                    word("on", "enter plan mode"),
                    word("off", "leave plan mode"),
                    word("review", "review the submitted plan"),
                    word("approve", "approve the submitted plan"),
                    taking("reject", "reject the submitted plan", "[reason]"),
                    alias("show", "status"),
                    alias("enable", "on"),
                    alias("disable", "off"),
                ]
            }
        }
        "observations" => {
            const {
                &[
                    word("show", "show the notes for this session"),
                    word("on", "record notes"),
                    word("off", "stop recording notes"),
                    word("clear", "drop the recorded notes"),
                    alias("status", "show"),
                    alias("enable", "on"),
                    alias("disable", "off"),
                ]
            }
        }
        "trim" => {
            const {
                &[
                    word("status", "show the trim setting"),
                    taking("preview", "preview a trim of old tool results", "[max_chars]"),
                    taking("apply", "trim old tool results from requests", "[max_chars]"),
                    word("off", "stop trimming"),
                ]
            }
        }
        "dirs" => {
            const {
                &[
                    word("list", "list the extra workspace directories"),
                    taking("add", "add a directory", "<path>"),
                    taking("remove", "remove a directory", "<path>"),
                    alias("status", "list"),
                    alias("show", "list"),
                    alias_taking("rm", "remove", "<path>"),
                ]
            }
        }
        "transport" => {
            const {
                &[
                    word("status", "show the transport in use"),
                    word("auto", "let the provider pick"),
                    word("https", "use HTTPS requests"),
                    word("websocket", "use a WebSocket"),
                    alias("show", "status"),
                ]
            }
        }
        "fast" => {
            const {
                &[
                    word("status", "show the service tier"),
                    word("on", "use the priority tier"),
                    word("off", "leave the priority tier"),
                    word("flex", "use the flex tier"),
                    word("auto", "let the provider pick the tier"),
                    alias("show", "status"),
                    alias("priority", "on"),
                    alias("fast", "on"),
                ]
            }
        }
        "modelpreset" => {
            const {
                &[
                    word("list", "list the presets"),
                    taking("preview", "show what a preset changes", "<name>"),
                    taking("apply", "apply a preset", "<name>"),
                    word("off", "stop using the active preset"),
                    taking("save", "save the current choices as a preset", "<name>"),
                    taking("delete", "remove a preset", "<name>"),
                    taking("default", "preset new sessions start with", "<name|off>"),
                ]
            }
        }
        "agents" => {
            const {
                &[
                    word("show", "show the agent models"),
                    taking("global", "change the default for every session", "<agent> <model>"),
                    taking("swarm", "set the swarm model", "<model>"),
                    taking("review", "set the review model", "<model>"),
                    taking("judge", "set the judge model", "<model>"),
                    taking("memory", "set the memory model", "<model>"),
                    taking("ambient", "set the ambient model", "<model>"),
                    alias("status", "show"),
                    alias_taking("default", "global", "<agent> <model>"),
                ]
            }
        }
        "subagent_model" => {
            const {
                &[
                    word("show", "show the subagent model"),
                    word("default", "follow the session's model again"),
                    alias("status", "show"),
                ]
            }
        }
        // The role name after each word is a name only the server knows, so
        // only the first word is listed.
        "subagents" => {
            const {
                &[
                    word("list", "list the subagent roles"),
                    taking("show", "show one role with its prompt", "<name>"),
                    taking(
                        "set",
                        "set a role's (or all) model or effort",
                        "<name|all> <model|effort> <value>",
                    ),
                    taking("create", "create a role from a description", "<name> <description>"),
                    taking(
                        "edit",
                        "change one field of a role",
                        "<name> <description|prompt|tools|model|effort> <value>",
                    ),
                    taking("rename", "rename a custom role", "<old> <new>"),
                    taking("delete", "delete a custom role", "<name>"),
                    taking("reset", "restore a built-in role", "<name>"),
                ]
            }
        }
        // The built-in `/swarm` sends any argument to the harness's report,
        // which takes only these words.
        "swarm" => {
            const {
                &[
                    word("status", "show the swarm report"),
                    alias("show", "status"),
                    alias("stats", "status"),
                ]
            }
        }
        // The built-in `/mcp` sends its argument to the harness's MCP command.
        "mcp" => const { &[taking("probe", "start one server and list its tools", "<server>")] },
        // `cloud` is left out: the harness answers it with a pointer to the
        // client's own setup dialog.
        "remote" => {
            const {
                &[
                    word("status", "show the remote gateway"),
                    word("on", "turn the remote gateway on"),
                    word("off", "turn the remote gateway off"),
                    word("pair", "pair a new device"),
                    taking("revoke", "remove a paired device", "<device>"),
                    word("help", "show the remote commands"),
                    alias("local", "status"),
                    alias("enable", "on"),
                    alias("disable", "off"),
                    alias_taking("unpair", "revoke", "<device>"),
                ]
            }
        }
        "language" => {
            const {
                &[
                    taking("ui", "change only the TUI display language", "<code>"),
                    taking("reply", "change only the daemon reply language", "<code>"),
                    word("status", "show both language settings"),
                    word("auto", "use device language for both settings (fallback en)"),
                    word("en", "English"),
                    word("ko", "한국어"),
                    word("jp", "日本語"),
                    word("zh", "中文"),
                    word("es", "Español"),
                    alias("ja", "jp"),
                    alias("cn", "zh"),
                ]
            }
        }
        "timezone" | "tz" => {
            const {
                &[
                    word("auto", "use device timezone (fallback UTC)"),
                    word("status", "show active timezone and source"),
                    word("reset", "reset to device timezone (auto)"),
                    taking("session", "change it in this session only", "<auto|clear|zone>"),
                    word("UTC", "Coordinated Universal Time"),
                    word("Asia/Seoul", "Korea Standard Time"),
                    word("Asia/Tokyo", "Japan Standard Time"),
                    word("America/New_York", "Eastern Time"),
                    word("America/Los_Angeles", "Pacific Time"),
                    word("Europe/London", "United Kingdom Time"),
                    word("Europe/Berlin", "Central European Time"),
                    word("Australia/Sydney", "Australian Eastern Time"),
                ]
            }
        }
        "loop" => {
            const {
                &[
                    word("list", "show the loops of this session"),
                    word("stop", "stop them, or the one whose id follows"),
                ]
            }
        }
        // A run starts with a number of hours, which is free text; the words
        // are the ones that read or stop the run in progress.
        "overnight" => {
            const {
                &[
                    word("status", "show the overnight run"),
                    word("log", "show the run's recent events"),
                    word("review", "show the run's review"),
                    word("cancel", "stop the run"),
                    word("help", "show how to start a run"),
                ]
            }
        }
        "persona" => {
            const {
                &[
                    word("status", "show the persona in force"),
                    word("list", "list the personas"),
                    taking("show", "show one persona", "[persona]"),
                    taking("use", "make a persona the default", "<persona>"),
                    taking("session", "use a persona in this session only", "<persona|reset>"),
                    word("reset", "go back to the built-in persona"),
                    taking("new", "create a persona", "<persona>"),
                    taking("set", "change one field of a persona", "<persona> <key> [value]"),
                    taking("delete", "delete a persona", "<persona>"),
                    taking("validate", "check a persona file", "<persona>"),
                ]
            }
        }
        "irc" => {
            const {
                &[
                    word("status", "show the IRC state of this session"),
                    word("peers", "list the peers"),
                    taking("allow", "let a peer message this session", "<peer|--workspace|--all>"),
                    taking("deny", "block a peer", "<peer>"),
                    taking("revoke", "withdraw a permission", "<peer|--workspace|--all>"),
                    taking(
                        "policy",
                        "set the policy for outside peers",
                        "<ask|allow|deny|confirm|default>",
                    ),
                    alias("show", "status"),
                    alias("list", "peers"),
                    alias_taking("block", "deny", "<peer>"),
                ]
            }
        }
        _ => return None,
    };
    Some(words)
}
