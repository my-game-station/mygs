#!/usr/bin/env bash
# Headless checks for changes that cross controller, launcher and stream boundaries.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo test --locked -p mss-mynav
cargo test --locked -p myinput -p mss-session -p mss-transport --lib
cargo test --locked -p mss-capture -p mss-media -p mss-audio --lib
cargo test --locked -p mygs-host --lib -- controller_relay controller_seats runtime:: capture_restart live_settings mynav game_program launch_guard
cargo test --locked -p mygs-host --bin myhost -- game_follow live_apply codec_change capture_switch local_remote live_events mynav
cargo test --locked -p mygs-host --test mynav --test stream_target
python3 -m unittest discover -s dependencies/gamescope-pts -p test_build.py
