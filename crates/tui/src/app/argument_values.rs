//! The fixed words a harness command takes as its first argument.
//!
//! Each list mirrors the words the server's handler accepts
//! (`crates/app-core/src/server/runtime_commands.rs` and the modules it calls),
//! in the order its usage line names them. A command whose argument is free
//! text, such as `/goal <token-budget> <objective>`, has no list: offering
//! words there would offer a line the server refuses.

/// One word: what it is typed as, what it does, and the argument it needs
/// after it, if it needs one.
pub(super) type Word = (&'static str, &'static str, Option<&'static str>);

/// The words `command` takes and what each does, or `None` for a command with
/// no fixed words.
pub(super) fn subcommands(command: &str) -> Option<&'static [Word]> {
    const SWITCH: &[Word] = &[
        ("status", "show whether it is on", None),
        ("on", "turn it on for this session", None),
        ("off", "turn it off for this session", None),
        ("toggle", "flip it", None),
    ];
    let words: &'static [Word] = match command {
        "advisor" | "autoreview" | "autojudge" => SWITCH,
        "memory" => &[
            ("status", "show the memory status", None),
            ("on", "turn memory on for this session", None),
            ("off", "turn memory off and drop pending notes", None),
            ("toggle", "flip memory on or off", None),
            ("extract", "schedule a memory extraction now", None),
        ],
        "plan" => &[
            ("status", "show whether plan mode is on", None),
            ("on", "enter plan mode", None),
            ("off", "leave plan mode", None),
            ("review", "review the submitted plan", None),
            ("approve", "approve the submitted plan", None),
            ("reject", "reject the submitted plan", None),
        ],
        "observations" => &[
            ("show", "show the notes for this session", None),
            ("on", "record notes", None),
            ("off", "stop recording notes", None),
            ("clear", "drop the recorded notes", None),
        ],
        "trim" => &[
            ("status", "show the trim setting", None),
            ("preview", "preview a trim of old tool results", None),
            ("apply", "trim old tool results from requests", None),
            ("off", "stop trimming", None),
        ],
        "dirs" => &[
            ("list", "list the extra workspace directories", None),
            ("add", "add a directory", Some("<path>")),
            ("remove", "remove a directory", Some("<path>")),
        ],
        "transport" => &[
            ("status", "show the transport in use", None),
            ("auto", "let the provider pick", None),
            ("https", "use HTTPS requests", None),
            ("websocket", "use a WebSocket", None),
        ],
        "fast" => &[
            ("status", "show the service tier", None),
            ("on", "use the priority tier", None),
            ("off", "leave the priority tier", None),
            ("flex", "use the flex tier", None),
            ("auto", "let the provider pick the tier", None),
        ],
        "modelpreset" => &[
            ("preview", "show what a preset changes", Some("<name>")),
            ("apply", "apply a preset", Some("<name>")),
        ],
        "agents" => &[
            ("show", "show the agent models", None),
            (
                "global",
                "change the default for every session",
                Some("<agent> <model>"),
            ),
            ("swarm", "set the swarm model", Some("<model>")),
            ("review", "set the review model", Some("<model>")),
            ("judge", "set the judge model", Some("<model>")),
            ("memory", "set the memory model", Some("<model>")),
            ("ambient", "set the ambient model", Some("<model>")),
        ],
        "subagent_model" => &[
            ("show", "show the subagent model", None),
            ("default", "follow the session's model again", None),
        ],
        _ => return None,
    };
    Some(words)
}
