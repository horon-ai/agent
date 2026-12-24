#!/bin/sh
# Keep native chat usable on hosts without the optional model picker bridge.
if command -v python3 >/dev/null 2>&1; then
    exec python3 -I -B "${0%/*}/acp.py" "$@"
fi
exec horon acp "$@"
