use super::*;
/// The bridge has two sockets and the global `--socket` already owns one of
/// them. When the subcommand flag was also `--socket`, clap bound the global
/// and the bridge listened on, and dialled, the same path: it came up looking
/// healthy and every SDK client got ECONNREFUSED. Keep the names distinct.
///
/// Not platform-gated: an SDK client starts this subcommand on demand, so a
/// platform that cannot parse it leaves every client waiting on a socket nothing
/// binds. That is exactly how the Windows client timed out, so parsing is
/// asserted everywhere.
#[test]
fn api_bridge_socket_flags_do_not_collide() {
    let args = Args::try_parse_from([
        "horon-agent",
        "--socket",
        "/tmp/daemon.sock",
        "api-bridge",
        "--api-socket",
        "/tmp/api.sock",
    ])
    .expect("api-bridge should accept both socket flags");
    assert_eq!(args.socket.as_deref(), Some("/tmp/daemon.sock"));
    assert!(matches!(
        args.command,
        Some(Command::ApiBridge { api_socket: Some(ref path), stdio: false, .. }) if path == "/tmp/api.sock"
    ));

    // The bare form must resolve both paths from the environment.
    let bare = Args::try_parse_from(["horon-agent", "api-bridge"]).expect("bare api-bridge should parse");
    assert!(matches!(
        bare.command,
        Some(Command::ApiBridge {
            api_socket: None,
            stdio: false,
            ..
        })
    ));

    // `--socket` after the subcommand must not be silently accepted as the
    // API socket, which is the exact confusion this test exists to prevent.
    let ambiguous = Args::try_parse_from(["horon-agent", "api-bridge", "--socket", "/tmp/x.sock"]).ok();
    assert!(
        matches!(
            ambiguous.map(|args| (args.socket, args.command)),
            None | Some((
                Some(_),
                Some(Command::ApiBridge {
                    api_socket: None,
                    stdio: false,
                    ..
                })
            ))
        ),
        "`--socket` after api-bridge must bind the daemon socket, never the API socket"
    );
}

/// What an administrator fixed wins over the flags: one that asks for anything
/// else stops the start and names the setting and the file.
#[test]
fn a_launch_flag_cannot_change_what_the_administrator_fixed() {
    let mut config = crate::config::Config::default();
    config.advisor.enabled = true;
    config.provider.default_provider = Some("company".to_string());
    config.tools.profile = "core".to_string();
    config.tools.disabled = vec!["browser".to_string()];
    config.display.language = crate::config::LanguageSetting::parse_strict("ko").expect("a language");
    let file = |key: &str| {
        let fixed = [
            "advisor.enabled",
            "provider.default_provider",
            "tools.profile",
            "tools.disabled",
            "language",
        ];
        fixed
            .contains(&key)
            .then(|| std::path::PathBuf::from("/etc/horon/managed.toml"))
    };
    let launch = |flags: &[&str]| {
        let args = Args::try_parse_from([&["horon-agent", "run"][..], flags, &["hi"]].concat()).expect("flags parse");
        let managed = crate::config::Managed {
            config: &config,
            file: &file,
        };
        crate::cli::launch_overrides::refuse_managed(&args, &managed).map_err(|error| format!("{error:#}"))
    };

    for (flags, key) in [
        (["--advisor", "off"], "advisor.enabled"),
        (["--provider-profile", "other"], "provider.default_provider"),
        (["--tool-profile", "full"], "tools.profile"),
        (["--disabled-tools", "bash"], "tools.disabled"),
        (["--language", "en"], "language"),
    ] {
        let error = launch(&flags).expect_err("the administrator's value wins");
        assert!(
            error.contains(&format!("{key} is fixed for this machine in /etc/horon/managed.toml")),
            "{error}"
        );
    }
    launch(&["--advisor", "on", "--provider-profile", "company"]).expect("the fixed values themselves pass");
    launch(&[
        "--tool-profile",
        "core",
        "--disabled-tools",
        "browser",
        "--language",
        "ko",
    ])
    .expect("so do these");
    launch(&["--thinking", "high", "--tools", "read"]).expect("the file leaves these to the user");
}

#[test]
fn the_help_of_a_command_lists_its_own_options_first() {
    let mut command = <Args as clap::CommandFactory>::command();
    command.build();
    let session = command.find_subcommand_mut("session").expect("session");
    let help = session
        .find_subcommand_mut("anonymize")
        .expect("anonymize")
        .render_long_help()
        .to_string();
    let at = |text: &str| help.find(text).unwrap_or_else(|| panic!("no {text} in {help}"));
    assert!(at("--output") < at("Options for every command") && at("Options for every command") < at("--provider"));
}
