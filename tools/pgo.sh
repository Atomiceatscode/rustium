#!/usr/bin/env bash
# Builds Rustium with what running it showed to matter (profile-guided
# optimisation), which makes scripts and pages about a tenth faster.
#
#   tools/pgo.sh PAGE...      (from the root of the repository)
#
# The pages are loaded for learning. It takes two builds, and once
# `rustup component add llvm-tools`.
set -e
[ $# -gt 0 ] || { echo "Which pages should it learn from?"; exit 1; }
target=${CARGO_TARGET_DIR:-target}
data=$(pwd -W 2>/dev/null || pwd)/target/pgo-data
rm -rf "$data"; mkdir -p "$data"
RUSTFLAGS="-Ctarget-cpu=x86-64-v2 -Cprofile-generate=$data" CARGO_TARGET_DIR="$target/learn" cargo build --release --bin rustium
for page in "$@"; do
  # The sandbox would keep the pages from writing down what they learn.
  LLVM_PROFILE_FILE="$data/%p-%m.profraw" "$target/learn/release/rustium" --headless --no-sandbox --timeout=60000 --screenshot="$data/page.png" "$page" > /dev/null || true
done
"$(rustc --print sysroot)/lib/rustlib/x86_64-pc-windows-msvc/bin/llvm-profdata" merge -o "$data/all.profdata" "$data"/*.profraw
RUSTFLAGS="-Ctarget-cpu=x86-64-v2 -Cprofile-use=$data/all.profdata" CARGO_TARGET_DIR="$target/tuned" cargo build --release --bin rustium
echo "$target/tuned/release/rustium.exe"
