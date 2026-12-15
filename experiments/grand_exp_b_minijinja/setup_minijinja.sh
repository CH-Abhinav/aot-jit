#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
TARGET_DIR="$REPO_ROOT/.work/minijinja"
PATCH_FILE="$SCRIPT_DIR/minijinja_tiered_jit.patch"
OVERLAY_JIT="$SCRIPT_DIR/overlay/minijinja/src/vm/jit.rs"
UPSTREAM_URL="https://github.com/mitsuhiko/minijinja.git"
UPSTREAM_COMMIT="f42734b"

if [[ ! -f "$PATCH_FILE" ]]; then
    echo "ERROR: Missing patch file: $PATCH_FILE" >&2
    exit 1
fi
if [[ ! -f "$OVERLAY_JIT" ]]; then
    echo "ERROR: Missing overlay file: $OVERLAY_JIT" >&2
    exit 1
fi

mkdir -p "$(dirname "$TARGET_DIR")"

if [[ -d "$TARGET_DIR/.git" ]]; then
    echo "Resetting existing minijinja checkout in $TARGET_DIR..."
    git -C "$TARGET_DIR" config core.autocrlf false
    git -C "$TARGET_DIR" reset --hard HEAD
    git -C "$TARGET_DIR" clean -fd
else
    rm -rf "$TARGET_DIR"
    echo "Shallow-cloning $UPSTREAM_URL into $TARGET_DIR..."
    if ! git clone -c core.autocrlf=false --filter=blob:none --no-checkout "$UPSTREAM_URL" "$TARGET_DIR" 2>/dev/null; then
        rm -rf "$TARGET_DIR"
        git clone -c core.autocrlf=false --no-checkout "$UPSTREAM_URL" "$TARGET_DIR"
    fi
fi

echo "Checking out upstream commit $UPSTREAM_COMMIT (v3.1.0+)..."
if ! git -C "$TARGET_DIR" checkout -q "$UPSTREAM_COMMIT" 2>/dev/null; then
    git -C "$TARGET_DIR" fetch --unshallow origin || git -C "$TARGET_DIR" fetch origin
    git -C "$TARGET_DIR" checkout -q "$UPSTREAM_COMMIT"
fi

echo "Applying tiered JIT patch..."
git -C "$TARGET_DIR" apply --check "$PATCH_FILE"
git -C "$TARGET_DIR" apply "$PATCH_FILE"

echo "Installing overlay minijinja/src/vm/jit.rs..."
mkdir -p "$TARGET_DIR/minijinja/src/vm"
cp "$OVERLAY_JIT" "$TARGET_DIR/minijinja/src/vm/jit.rs"

echo "Verifying git status (checking for merge/apply conflicts)..."
if git -C "$TARGET_DIR" status --porcelain | grep -qE '^(UU|AA|DD|AU|UA|DU|UD) '; then
    echo "ERROR: Git conflict markers detected in $TARGET_DIR" >&2
    git -C "$TARGET_DIR" status --short
    exit 1
fi

git -C "$TARGET_DIR" status --short
echo "MiniJinja tiered JIT workspace ready at $TARGET_DIR"
