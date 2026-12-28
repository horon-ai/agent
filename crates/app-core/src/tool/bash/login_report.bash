# Prints what this shell holds, for login_state.rs. Every record ends in a NUL:
# `E` an exported variable, `S` a line that recreates something only this shell
# knows. They come in the order in which they can be read back.
IFS=$' \t\n'
printf '\0HORON_AGENT_LOGIN\0'
_horon_exported=$'\n'"$(compgen -e)"$'\n'
for _horon_name in $(compgen -e); do
  printf 'E%s=%s\0' "$_horon_name" "${!_horon_name}"
done
shopt -p | while read -r _horon_name; do printf 'S%s\0' "$_horon_name"; done
for _horon_name in $(compgen -v); do
  # Bash's own, which each shell sets for itself.
  case $_horon_name in
    _ | _horon_* | BASH* | COMP_* | DIRSTACK | EPOCH* | EUID | FUNCNAME | GROUPS | HISTCMD | IFS | LINENO | OPTARG | OPTERR | OPTIND | \
      PIPESTATUS | PPID | RANDOM | SECONDS | SHELLOPTS | SRANDOM | UID) continue ;;
  esac
  case $_horon_exported in *$'\n'"$_horon_name"$'\n'*) continue ;; esac
  printf 'S'
  declare -p "$_horon_name" 2>/dev/null
  printf '\0'
done
printf 'S'
declare -f
declare -Fx
printf '\0S'
alias -p
printf '\0S'
umask -p
printf '\0'
set +o | while read -r _horon_name; do printf 'S%s\0' "$_horon_name"; done
printf 'Z\0'
