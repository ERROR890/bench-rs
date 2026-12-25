#!/bin/sh
# Runs the kit's builds on Linux through Proton. First time: ./run-linux.sh --check
set -eu
cd "$(dirname "$0")"
CONFIG=config.linux.json
if [ ! -f "$CONFIG" ]; then
  if [ -n "${BENCH_GAME_EXE:-}" ] || [ -n "${BENCH_BUILD_DIR:-}" ]; then
    CONFIG=config.linux.example.json
  else
    cp config.linux.example.json config.linux.json
    echo "Created config.linux.json: set game_exe and builds_dir in it, then start this again."
    exit 1
  fi
fi
PYTHON=python3
[ -x .venv/bin/python ] && PYTHON=.venv/bin/python
exec "$PYTHON" universal_fairkit.py --config "$CONFIG" --queue "$@"
