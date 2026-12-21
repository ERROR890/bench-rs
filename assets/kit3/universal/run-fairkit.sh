#!/bin/sh
set -eu
cd "$(dirname "$0")"
if [ ! -f config.json ] && [ -f config.fairkit.example.json ]; then
  cp config.fairkit.example.json config.json
  echo "Created config.json from config.fairkit.example.json - edit it before running."
fi
PYTHON=$(command -v python3 || command -v python || true)
if [ -z "$PYTHON" ]; then
  echo "Python 3.10+ was not found on PATH. Install it, then run: python -m pip install -r requirements.txt" >&2
  exit 1
fi
"$PYTHON" -c 'import sys; sys.exit(0 if sys.version_info >= (3, 10) else 1)' || {
  echo "Python 3.10+ is required." >&2
  exit 1
}
exec "$PYTHON" universal_fairkit.py --config config.json "$@"
