use std::io::Write;

use clap::CommandFactory;

use crate::cli::args::{Args, CompletionShell};

const SHELL_CONTEXT: &str = r#"_horon_context() {
    local context=horon token skip=0
    for token in "$@"; do
        if ((skip)); then
            # Bash splits --option=value at the equals sign by default.
            if [[ $token == "=" && $skip == 1 ]]; then skip=2; else skip=0; fi
            continue
        fi
        case "$token" in
            --) return ;;
            -*) if _horon_takes_value "$token"; then skip=1; fi; continue ;;
        esac
        case "$context/$token" in
"#;

const BASH: &str = r#"_horon_complete() {
    local context item
    local current=${COMP_WORDS[COMP_CWORD]}
    COMPREPLY=()
    context=$(_horon_context "${COMP_WORDS[@]:1:COMP_CWORD-1}")
    for item in $(_horon_choices "$context"); do
        [[ $item == "$current"* ]] && COMPREPLY+=("$item")
    done
    return 0
}
complete -o default -F _horon_complete horon horon-agent hrn
"#;

const ZSH: &str = r#"_horon_complete() {
    local context choices
    context=$(_horon_context "${words[@]:1:$((CURRENT-2))}")
    choices=$(_horon_choices "$context")
    if [[ -n $choices ]]; then
        compadd -- ${(s: :)choices}
    else
        _files
    fi
}
compdef _horon_complete horon horon-agent hrn
"#;

// Only global options can precede the top-level command. A value like
// `--model run` must not change which subcommands are offered next.
fn value_flags(command: &clap::Command) -> Vec<String> {
    let mut flags = Vec::new();
    for arg in command.get_opts() {
        if let Some(short) = arg.get_short() {
            flags.push(format!("-{short}"));
        }
        for long in arg.get_long_and_visible_aliases().into_iter().flatten() {
            flags.push(format!("--{long}"));
        }
    }
    flags
}

fn contexts<'a>(command: &'a clap::Command, context: &str) -> impl Iterator<Item = String> + 'a {
    let parent = context.rsplit_once('/').map(|(parent, _)| parent.to_owned());
    parent.into_iter().flat_map(move |parent| {
        std::iter::once(command.get_name())
            .chain(command.get_all_aliases())
            .map(move |name| format!("'{parent}/{name}'"))
    })
}

pub(in crate::cli) fn write(shell: CompletionShell, mut out: impl Write) -> anyhow::Result<()> {
    let mut command = Args::command();
    command.build();
    let mut context = String::from("horon");
    match shell {
        CompletionShell::Bash | CompletionShell::Zsh => {
            writeln!(
                out,
                "_horon_takes_value() {{\n    case \"$1\" in\n        {}) return 0 ;;\n    esac\n    return 1\n}}",
                value_flags(&command).join("|")
            )?;
            out.write_all(SHELL_CONTEXT.as_bytes())?;
            walk(&command, &mut context, &mut |command, context| {
                if context != "horon" {
                    writeln!(
                        out,
                        "            {}) context='{context}' ;;",
                        contexts(command, context).collect::<Vec<_>>().join("|")
                    )?;
                }
                Ok(())
            })?;
            out.write_all(b"        esac\n    done\n    if (( !skip )); then printf '%s\\n' \"$context\"; fi\n}\n_horon_choices() {\n    case \"$1\" in\n")?;
            walk(&command, &mut context, &mut |command, context| {
                write!(out, "        '{context}') printf '%s\\n' '")?;
                let mut first = true;
                write_words(out_subcommands(command), &mut first, &mut out)?;
                for value in out_possible_values(command) {
                    write_space_word(value.get_name(), &mut first, &mut out)?;
                }
                for opt in command.get_arguments().filter(|arg| !arg.is_hide_set()) {
                    if let Some(short) = opt.get_short() {
                        if !first {
                            out.write_all(b" ")?;
                        }
                        first = false;
                        write!(out, "-{short}")?;
                    }
                    for long in opt.get_long_and_visible_aliases().into_iter().flatten() {
                        if !first {
                            out.write_all(b" ")?;
                        }
                        first = false;
                        write!(out, "--{long}")?;
                    }
                }
                writeln!(out, "' ;;")
            })?;
            writeln!(out, "    esac\n}}")?;
            out.write_all(
                if matches!(shell, CompletionShell::Bash) {
                    BASH
                } else {
                    ZSH
                }
                .as_bytes(),
            )?;
        }
        CompletionShell::Fish => write_fish(&command, &mut context, &mut out)?,
    }
    Ok(())
}

fn write_fish(command: &clap::Command, context: &mut String, out: &mut impl Write) -> std::io::Result<()> {
    writeln!(
        out,
        "function __horon_at
    set -l context horon
    set -l skip 0
    set -l tokens (commandline -opc)
    for token in $tokens[2..-1]
        if test $skip = 1
            set skip 0
            continue
        end
        switch $token
            case --
                return 1
            case {}
                set skip 1
                continue
        end
        switch \"$context/$token\"",
        value_flags(command).join(" ")
    )?;
    walk(command, context, &mut |cmd, context| {
        if context != "horon" {
            writeln!(
                out,
                "            case {}\n                set context '{context}'",
                contexts(cmd, context).collect::<Vec<_>>().join(" ")
            )?;
        }
        Ok(())
    })?;
    writeln!(
        out,
        "        end\n    end\n    test $skip = 0; and test \"$context\" = \"$argv[1]\"\nend"
    )?;
    walk(command, context, &mut |command, context| {
        let mut first = true;
        let mut write_choice = |word: &str| -> std::io::Result<()> {
            if first {
                write!(out, "complete -c horon -n '__horon_at {context}' -f -a '")?;
            }
            write_space_word(word, &mut first, out)
        };
        for name in out_subcommands(command) {
            write_choice(name)?;
        }
        for value in out_possible_values(command) {
            write_choice(value.get_name())?;
        }
        if !first {
            writeln!(out, "'")?;
        }
        for arg in command.get_arguments().filter(|arg| !arg.is_hide_set()) {
            if let Some(short) = arg.get_short() {
                writeln!(out, "complete -c horon -n '__horon_at {context}' -s {short}")?;
            }
            for long in arg.get_long_and_visible_aliases().into_iter().flatten() {
                writeln!(out, "complete -c horon -n '__horon_at {context}' -l {long}")?;
            }
        }
        Ok(())
    })?;
    writeln!(out, "complete -c horon-agent -w horon\ncomplete -c hrn -w horon")
}

fn walk(
    command: &clap::Command,
    context: &mut String,
    f: &mut impl FnMut(&clap::Command, &str) -> std::io::Result<()>,
) -> std::io::Result<()> {
    f(command, context)?;
    let prefix_len = context.len();
    for subcommand in command.get_subcommands().filter(|subcommand| !subcommand.is_hide_set()) {
        context.push('/');
        context.push_str(subcommand.get_name());
        walk(subcommand, context, f)?;
        context.truncate(prefix_len);
    }
    Ok(())
}

fn out_subcommands(command: &clap::Command) -> impl Iterator<Item = &str> {
    command
        .get_subcommands()
        .filter(|subcommand| !subcommand.is_hide_set())
        .map(clap::Command::get_name)
}

fn out_possible_values(command: &clap::Command) -> impl Iterator<Item = clap::builder::PossibleValue> + '_ {
    command
        .get_positionals()
        .filter(|arg| !arg.is_hide_set())
        .flat_map(|arg| arg.get_value_parser().possible_values().into_iter().flatten())
        .filter(|value| !value.is_hide_set())
}

fn write_space_word(word: &str, first: &mut bool, out: &mut impl Write) -> std::io::Result<()> {
    if !*first {
        out.write_all(b" ")?;
    }
    *first = false;
    out.write_all(word.as_bytes())
}

fn write_words<'a>(
    words: impl Iterator<Item = &'a str>,
    first: &mut bool,
    out: &mut impl Write,
) -> std::io::Result<()> {
    for word in words {
        write_space_word(word, first, out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn scripts_offer_run_options_and_shells() -> anyhow::Result<()> {
        for shell in [CompletionShell::Bash, CompletionShell::Zsh, CompletionShell::Fish] {
            let mut out = Vec::new();
            write(shell, &mut out)?;
            let script = String::from_utf8(out)?;
            assert!(script.contains("horon/run"));
            assert!(script.contains(if matches!(shell, CompletionShell::Fish) {
                "-l ndjson"
            } else {
                "--ndjson"
            }));
            assert!(script.contains("bash zsh fish"));
            assert!(!script.contains("temporary-server"));
        }
        Ok(())
    }
}
