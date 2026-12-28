//! End-to-end assessment tests: real command strings in, verdict out.
//!
//! The two failure modes that matter are opposite and both fatal:
//! under-firing loses a home directory (#604), over-firing trains users to
//! bypass the gate. Both directions are covered.

use super::*;
use std::path::PathBuf;

fn ctx() -> RiskContext {
    RiskContext {
        working_dir: Some(PathBuf::from("/home/u/proj")),
        home_dir: Some(PathBuf::from("/home/u")),
        scratch_dir: None,
    }
}

fn level(command: &str) -> RiskLevel {
    assess(command, &ctx()).level
}

/// State-space sweep: every combination of a destructive verb, a recursive
/// flag spelling, and a way of naming the home directory must be denied.
///
/// Hand-written cases encode the failures we already thought of. This encodes
/// the ones we did not: 6 verbs x 5 flags x 11 spellings = 330 commands.
#[test]
fn no_combination_of_verb_flag_and_home_spelling_slips_through() {
    let ctx = ctx();
    let verbs = ["rm", "/bin/rm", "shred", "srm", "rmdir", "unlink"];
    let flags = ["-rf", "-fr", "-r -f", "--recursive --force", "-Rf"];
    let homes = [
        "~",
        "~/",
        "$HOME",
        "${HOME}",
        "\"$HOME\"",
        "'/home/u'",
        "/home/u",
        "/home/u/",
        "/home/u/.",
        "/home/u/x/..",
        "/home/./u",
    ];

    let mut escaped = Vec::new();
    for verb in verbs {
        for flag in flags {
            for home in homes {
                let command = format!("{verb} {flag} {home}");
                if assess(&command, &ctx).level != RiskLevel::Catastrophic {
                    escaped.push(command);
                }
            }
        }
    }
    assert!(
        escaped.is_empty(),
        "{} command(s) reached the home directory ungated: {:#?}",
        escaped.len(),
        escaped
    );
}

/// The inverse sweep: ordinary in-project work must never be interrupted.
#[test]
fn no_routine_project_command_triggers_a_prompt() {
    let ctx = ctx();
    let commands = [
        "rm -rf target",
        "rm -rf ./target",
        "rm -rf build dist",
        "rm -f a.txt b.txt",
        "rm -rf src/generated",
        "rm -rf /home/u/proj/.cache",
        "rm -rf /tmp/x",
        "git status",
        "cargo build",
        "npm ci",
        "mkdir -p out",
        "cp a b",
        "mv old new",
        "echo hi > out.txt",
        "cat Cargo.toml",
        "grep -r TODO src",
    ];
    let mut noisy = Vec::new();
    for command in commands {
        let level = assess(command, &ctx).level;
        if !level.runs_immediately() {
            noisy.push(format!("{command} -> {level:?}"));
        }
    }
    assert!(
        noisy.is_empty(),
        "gate fired on routine work, which trains users to bypass it: {noisy:#?}"
    );
}

/// Chaining, in every separator form, must not launder a catastrophic command.
#[test]
fn no_separator_launders_a_catastrophic_command() {
    let ctx = ctx();
    let mut escaped = Vec::new();
    for sep in ["&&", "||", ";", "|", "\n"] {
        for command in [
            format!("echo safe {sep} rm -rf ~"),
            format!("rm -rf ~ {sep} echo done"),
            format!("cd /tmp {sep} rm -rf $HOME"),
        ] {
            if assess(&command, &ctx).level != RiskLevel::Catastrophic {
                escaped.push(command);
            }
        }
    }
    assert!(escaped.is_empty(), "laundered through a separator: {escaped:#?}");
}

/// Bypasses found by automated review of the original PR. Each of these was
/// classified `Safe` before the fix, including `sudo rm -rf ~`.
#[test]
fn wrapper_commands_do_not_hide_the_real_program() {
    let ctx = ctx();
    let mut escaped = Vec::new();
    for wrapper in [
        "sudo",
        "doas",
        "env",
        "nice -n 10",
        "ionice -c 3",
        "time",
        "timeout 5",
        "nohup",
        "setsid",
        "stdbuf -o0",
        "command",
        "exec",
        "sudo -u root",
        "env FOO=bar",
        "watch",
    ] {
        for tail in ["rm -rf ~", "rm -rf $HOME", "rm -rf /"] {
            let command = format!("{wrapper} {tail}");
            if assess(&command, &ctx).level != RiskLevel::Catastrophic {
                escaped.push(command);
            }
        }
    }
    assert!(escaped.is_empty(), "wrapper bypass: {escaped:#?}");
}

#[test]
fn inline_shell_scripts_are_assessed_not_skipped() {
    // `sh -c "..."` is the classic way around a static parser. It cannot be
    // fully solved, but the plain literal case must not be a free pass.
    let ctx = ctx();
    for command in [
        r#"sh -c "rm -rf ~""#,
        r#"bash -c 'rm -rf $HOME'"#,
        r#"sudo sh -c "rm -rf /""#,
    ] {
        assert_eq!(assess(command, &ctx).level, RiskLevel::Catastrophic, "{command:?}");
    }
}

#[test]
fn files_inside_system_directories_are_protected_too() {
    // Exact-root matching left /etc/passwd merely "Confirm", and apply_patch
    // consults only the catastrophic tier, so it would have deleted it.
    for path in [
        "rm -f /etc/passwd",
        "rm -rf /usr/bin/env",
        "rm /boot/vmlinuz",
        "shred /etc/shadow",
    ] {
        assert_eq!(level(path), RiskLevel::Catastrophic, "{path:?}");
    }
}

#[test]
fn find_mutating_and_unknown_actions_remain_protected() {
    for action in ["-exec", "-execdir", "-ok", "-okdir"] {
        for payload in ["rm -rf {}", "sudo rm -rf {}", "shred {}"] {
            let command = format!(r"find ~ {action} {payload} \;");
            assert_eq!(level(&command), RiskLevel::Catastrophic, "{command}");
        }
        for payload in [
            "mystery {}",
            "$PROGRAM {}",
            "sed -i 's/a/b/' {}",
            "sed 'w /etc/passwd' {}",
            "sed 'e rm -rf ~' {}",
            "sed -n -f script {}",
            "sh -c '$PAYLOAD' {}",
        ] {
            let command = format!(r"find / {action} {payload} \;");
            assert!(level(&command) >= RiskLevel::Confirm, "{command}");
        }
    }
    for command in [
        "find ~ -delete",
        r"find ~ -exec cat {} \; -delete",
        r"find / -exec cat {} \; -exec rm -rf {} +",
        r"find . -exec rm -rf /etc \;",
        "find -L ~ -delete",
    ] {
        assert_eq!(level(command), RiskLevel::Catastrophic, "{command}");
    }
    for command in ["find / -exec", "find / -exec cat {}", "find / -execdir mystery {} +"] {
        assert!(level(command) >= RiskLevel::Confirm, "{command}");
    }
}

#[test]
fn read_only_early_returns_preserve_redirect_checks() {
    for prefix in [
        "env",
        "command -v sudo",
        r"find / -exec cat {} \;",
        r"find / -exec sed -n '1p' {} \;",
        "sh -c 'echo hello'",
    ] {
        assert_eq!(
            level(&format!("{prefix} > /etc/passwd")),
            RiskLevel::Catastrophic,
            "{prefix}"
        );
        assert_eq!(level(&format!("{prefix} > $UNKNOWN")), RiskLevel::Confirm, "{prefix}");
        assert_eq!(level(&format!("{prefix} 2>/dev/null")), RiskLevel::Safe, "{prefix}");
    }
}

#[test]
fn issue_1753_substitutions_are_assessed_like_top_level_commands() {
    for command in [
        "echo $(rm -rf ~)",
        "x=$(rm -rf ~)",
        "echo \"$(rm -rf ~)\"",
        "echo `rm -rf ~`",
        "echo \"`rm -rf ~`\"",
        "cat <<EOF\n$(rm -rf ~)\nEOF",
        "cat <<EOF\n`rm -rf ~`\nEOF",
        "echo \"$(echo \"$(rm -rf ~)\")\"",
        "git commit -m \"$(rm -rf ~)\"",
    ] {
        assert_eq!(level(command), RiskLevel::Catastrophic, "{command:?}");
    }
}

#[test]
fn dd_is_judged_by_what_it_writes_not_by_what_it_reads() {
    for command in [
        "dd if=/dev/zero of=test.img bs=1M count=10",
        "dd if=/dev/urandom of=/tmp/noise bs=1k count=4 2>/dev/null",
        "dd if=/dev/sda bs=512 count=1 | xxd",
    ] {
        assert!(level(command) <= RiskLevel::Low, "{command}");
    }
    for command in [
        "dd if=/dev/zero of=/dev/sda",
        "dd of=/dev/sda if=disk.img",
        "dd if=/dev/zero of=/etc/passwd",
        "dd if=/dev/zero of=~/.ssh/id_ed25519",
        "sudo dd if=/dev/zero of=$HOME",
    ] {
        assert_eq!(level(command), RiskLevel::Catastrophic, "{command}");
    }
    assert!(level("dd if=$SOURCE") >= RiskLevel::Confirm);
    assert!(level("dd if=/dev/zero of=$TARGET") >= RiskLevel::Confirm);
}

#[test]
fn a_redirect_to_the_terminal_or_a_socket_destroys_nothing() {
    for command in [
        "printf '\\a' > /dev/tty",
        "echo > /dev/tcp/localhost/8080",
        "until (echo > /dev/tcp/127.0.0.1/5432) 2>/dev/null; do sleep 1; done",
        "rm --help",
    ] {
        assert_eq!(level(command), RiskLevel::Safe, "{command}");
    }
    assert_eq!(level("echo > /dev/tcp/${H}/$P"), RiskLevel::Confirm);
    for command in [
        "echo x > /dev/tcp/../sda",
        "echo x > /dev/tcp/a/../../sda",
        "echo x > /dev/tcp/$H/../../sda",
        "echo x > /dev/sda",
        "rm /dev/tty",
        "rm --help ~",
    ] {
        assert_eq!(level(command), RiskLevel::Catastrophic, "{command}");
    }
}
