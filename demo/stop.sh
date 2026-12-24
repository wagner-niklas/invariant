#!/usr/bin/env bash
# Stops the demo. Your work in the app stays for the next start.
#
#   ./demo/stop.sh        stops it
#   ./demo/stop.sh all    also deletes your work in the demo app, and the downloaded data
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

case "${1:-}" in
  '')
    # The databases start anew each time, so what they stored goes with them. The app's volume stays.
    docker compose rm --stop --force --volumes sales engineering
    docker compose down
    ;;
  all)
    docker compose down --volumes
    rm -rf .data registers.csv
    ;;
  *) echo "There is no \"$1\". Use ./demo/stop.sh or ./demo/stop.sh all" >&2; exit 1 ;;
esac
