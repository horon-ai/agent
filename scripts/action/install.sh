#!/usr/bin/env bash
# The install step of action.yml: a release in a folder of this job alone.
set -euo pipefail

root="$RUNNER_TEMP/horon-agent"
mkdir -p "$root"
# `uses: horon-ai/agent@v0.1.34` names the release as well as the action.
if [ -z "$HORON_AGENT_VERSION" ] && [[ "$ACTION_REF" =~ ^v[0-9]+\.[0-9]+\.[0-9]+ ]]; then
  HORON_AGENT_VERSION="$ACTION_REF"
fi
[ -n "$HORON_AGENT_VERSION" ] || unset HORON_AGENT_VERSION
HORON_HOME="$root/home" \
  HORON_AGENT_INSTALL_DIR="$root/bin" \
  HORON_NO_SETUP=1 \
  bash "$GITHUB_ACTION_PATH/scripts/install/install.sh"
