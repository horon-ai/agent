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

# Honor Tern's settings.json opt-outs (native_surfaces: false,
# agents.auto_acp: false, or "horon" in agents.keep_tui) identically to
# horon's built-in Tern handoff.
tern_settings_opted_out() {
    cfg=
    case ${TERN_CONFIG_DIR-} in
        /*) cfg=$TERN_CONFIG_DIR ;;
    esac
    if [ -z "$cfg" ] && [ -n "${HOME-}" ]; then
        os=$(uname -s 2>/dev/null || /usr/bin/uname -s 2>/dev/null || true)
        if [ "$os" = Darwin ]; then
            cfg="$HOME/Library/Application Support/Tern"
        else
            case ${XDG_CONFIG_HOME-} in
                /*) cfg="$XDG_CONFIG_HOME/tern" ;;
                *) cfg="$HOME/.config/tern" ;;
            esac
        fi
    fi
    [ -n "$cfg" ] || return 1
    settings="$cfg/settings.json"
    [ -f "$settings" ] && [ ! -L "$settings" ] || return 1
    py=$(command -v python3 2>/dev/null || true)
    if [ -z "$py" ] && [ -x /usr/bin/python3 ]; then
        py=/usr/bin/python3
    fi
    if [ -n "$py" ]; then
        "$py" -I -B - "$settings" <<'PY' 2>/dev/null
import json, os, stat, sys
path = sys.argv[1]
try:
    st = os.lstat(path)
    if not stat.S_ISREG(st.st_mode) or st.st_size > 1048576:
        sys.exit(1)
    with open(path, 'rb') as f:
        raw = f.read(1048577)
    if len(raw) > 1048576:
        sys.exit(1)
    if raw.startswith(b'\xef\xbb\xbf'):
        raw = raw[3:]
    cfg = json.loads(raw.decode('utf-8'))
except Exception:
    sys.exit(1)
if not isinstance(cfg, dict):
    sys.exit(1)
if cfg.get('native_surfaces') is False:
    sys.exit(0)
agents = cfg.get('agents')
if isinstance(agents, dict):
    if agents.get('auto_acp') is False:
        sys.exit(0)
    keep_tui = agents.get('keep_tui')
    if isinstance(keep_tui, list) and 'horon' in keep_tui:
        sys.exit(0)
sys.exit(1)
PY
        return $?
    fi
    (
        set -f
        ws=$(printf ' \t\r')
        compact=
        while IFS= read -r line || [ -n "$line" ]; do
            IFS=$ws
            for token in $line; do
                compact=$compact$token
            done
            [ "${#compact}" -le 1048576 ] || exit 1
        done < "$settings"
        case $compact in
            *'"native_surfaces":false'*|*'"auto_acp":false'*) exit 0 ;;
            *'"keep_tui":['*)
                rest=${compact#*'"keep_tui":['}
                rest=${rest%%']'*}
                case $rest in
                    *'"horon"'*) exit 0 ;;
                esac ;;
        esac
        exit 1
    )
}

# Keep the original argv intact until the entire launch can be represented.
chat() {
    [ "${TERN_TSP-}" != 0 ] && [ -z "${STY-}${ZELLIJ-}${HORON_NO_TUI+x}${HORON_NO_TERN+x}" ] &&
        [ -t 0 ] && [ -t 1 ] && command -v horon >/dev/null 2>&1 || return 1
    if [ -n "${TMUX-}" ]; then
        [ -n "$(tmux show-options -qv @tern-tsp 2>/dev/null)" ] || return 1
    elif [ "${TERM_PROGRAM-}" != tern ] && [ -z "${TERN_PANE-}" ] && [ -z "${TERN_WINDOW_PANE-}" ]; then
        return 1
    fi
    if tern_settings_opted_out; then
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
