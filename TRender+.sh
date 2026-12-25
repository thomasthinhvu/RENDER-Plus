#!/usr/bin/env bash
set -e
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$DIR"

if command -v python3 >/dev/null 2>&1; then
    exec python3 "$DIR/run_app.py" "$@"
elif command -v python >/dev/null 2>&1; then
    exec python "$DIR/run_app.py" "$@"
fi

echo "Python 3 not found. Please install Python 3.10+ or Nuke 16+." >&2
exit 1
