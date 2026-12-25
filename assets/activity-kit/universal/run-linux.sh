#!/bin/sh
# Runs the kit's builds on Linux through Proton. First time: ./run-linux.sh --check
set -eu
cd "$(dirname "$0")"
if [ ! -f config.linux.json ]; then
  cp config.linux.example.json config.linux.json
  echo "Created config.linux.json: set game_exe and builds_dir in it, then start this again."
  exit 1
fi
PYTHON=python3
[ -x .venv/bin/python ] && PYTHON=.venv/bin/python
exec "$PYTHON" universal_fairkit.py --config config.linux.json --queue "$@"
