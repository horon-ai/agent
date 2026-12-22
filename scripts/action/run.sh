#!/usr/bin/env bash
# The run step of action.yml: one `horon run`, its answer as an output.
set -euo pipefail

root="$RUNNER_TEMP/horon-agent"
export HORON_HOME="$root/home"
horon="$root/bin/horon-agent"
result="$root/result.json"

# The key goes to a file only this user reads, not to the environment of the
# commands the agent starts.
if [ -n "$ACTION_API_KEY" ]; then key=--api-key-stdin; else key=--no-api-key; fi
printf '%s' "$ACTION_API_KEY" | "$horon" provider add action --overwrite --no-update \
  --type "$ACTION_TYPE" --base-url "$ACTION_BASE_URL" --model "$ACTION_MODEL" "$key" >/dev/null
unset ACTION_API_KEY

flags=(--no-update --json)
while IFS= read -r flag; do
  flag="${flag%$'\r'}"
  [ -z "$flag" ] || flags+=("$flag")
done <<<"$ACTION_ARGS"

status=0
"$horon" --provider-profile action run "${flags[@]}" -- "$ACTION_PROMPT" >"$result" || status=$?

# A failed run reports its reason where the answer would be.
# On Windows jq ends its lines with a carriage return.
response="$(jq -r '.text // .message // empty' "$result" | tr -d '\r')"
session="$(jq -r '.session_id // empty' "$result" | tr -d '\r')"
mark="horon-$RANDOM$RANDOM$RANDOM$RANDOM"
{
  echo "session-id=$session"
  echo "response<<$mark"
  printf '%s\n' "$response"
  echo "$mark"
} >>"$GITHUB_OUTPUT"
printf '%s\n' "$response" >>"$GITHUB_STEP_SUMMARY"
printf '%s\n' "$response"
exit "$status"
