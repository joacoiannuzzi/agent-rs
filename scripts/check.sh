#!/bin/sh
# Runs every check the pre-commit hook runs. Usage: scripts/check.sh
set -eu

cd "$(dirname "$0")/.."

# On macOS, linking fails until the Xcode license is accepted; the Command
# Line Tools link fine without it.
if [ "$(uname)" = "Darwin" ] && [ -z "${DEVELOPER_DIR:-}" ] \
    && ! xcodebuild -license check >/dev/null 2>&1 \
    && [ -d /Library/Developer/CommandLineTools ]; then
    export DEVELOPER_DIR=/Library/Developer/CommandLineTools
fi

step() {
    printf '\n==> %s\n' "$1"
}

step "Formatting (cargo fmt --check)"
if ! cargo fmt --all --check; then
    echo "Formatting is off. Run: cargo fmt" >&2
    exit 1
fi

step "Lints (cargo clippy, warnings are errors)"
cargo clippy --all-targets --locked -- -D warnings

step "Tests (cargo test)"
cargo test --all-targets --locked --quiet

printf '\nAll checks passed.\n'
