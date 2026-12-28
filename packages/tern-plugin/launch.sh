#!/bin/sh
# All four entry points share one dispatcher. Remove every copy of the plugin
# directory, including login-shell duplicates, before launching either child.
bin=${1%/*}
cli=${1##*/}
shift
rest=$PATH:
clean_path=
sep=
while [ -n "$rest" ]; do
    entry=${rest%%:*}
    rest=${rest#*:}
    if [ "${entry%/}" != "${bin%/}" ]; then
        clean_path=$clean_path$sep$entry
        sep=:
    fi
done
export PATH="$clean_path"
# A fallback may itself exec horon-tui. Never reinterpret a partial command.
unset HORON_TERN_CHAT

# Keep the original argv intact until the entire launch can be represented.
chat() {
    [ "${TERN_TSP-}" != 0 ] && [ -z "${STY-}${ZELLIJ-}${HORON_NO_TUI+x}${HORON_NO_TERN+x}" ] &&
        [ -t 0 ] && [ -t 1 ] && command -v horon >/dev/null 2>&1 || return 1
    if [ -n "${TMUX-}" ]; then
        [ -n "$(tmux show-options -qv @tern-tsp 2>/dev/null)" ] || return 1
    elif [ "${TERM_PROGRAM-}" != tern ] && [ -z "${TERN_PANE-}" ] && [ -z "${TERN_WINDOW_PANE-}" ]; then
        return 1
    fi
    tern_cli=${TERN_EXE:-${TERN_ACP:-tern}}
    command -v "$tern_cli" >/dev/null 2>&1 || return 1

    cwd=
    start=
    left=$#
    while [ "$left" -gt 0 ]; do
        option=$1
        shift
        left=$((left - 1))
        inline=0
        value=
        case $option in
            *=*)
                value=${option#*=}
                option=${option%%=*}
                inline=1 ;;
        esac
        case $option in
            --continue|--resume|--session)
                [ -z "$start" ] || return 1
                start=$option
                if [ "$option" = --continue ]; then
                    [ "$inline" -eq 0 ] || return 1
                    set -- "$@" --continue
                    continue
                fi
                if [ "$option" = --resume ] && [ "$inline" -eq 0 ] && { [ "$left" -eq 0 ] || [ "${1#-}" != "$1" ]; }; then
                    set -- "$@" --sessions
                    continue
                fi
                option=--resume ;;
            --cwd|--model|--add-dir|--effort) ;;
            *) return 1 ;;
        esac
        if [ "$inline" -eq 0 ]; then
            [ "$left" -gt 0 ] && [ -n "$1" ] && [ "${1#-}" = "$1" ] || return 1
            value=$1
            shift
            left=$((left - 1))
        else
            [ -n "$value" ] || return 1
        fi
        if [ "$option" = --cwd ]; then
            cwd=$value
        else
            set -- "$@" "$option" "$value"
        fi
    done
    if [ -n "$cwd" ]; then
        CDPATH='' cd -- "$cwd" || return 1
    fi
    exec "$tern_cli" acp horon "$@"
}
chat "$@"
if ! command -v "$cli" >/dev/null 2>&1; then
    printf '%s is missing. Install @horon-ai/horon and reopen the Tern tab.\n' "$cli" >&2
    exit 127
fi
exec "$cli" "$@"
