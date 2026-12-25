#!/usr/bin/env bash
# What of chrono stays in Kage's dependency graph once its crates name jiff.
# Resolves only: nothing is compiled.
set -euo pipefail
mkdir -p measure-out
cp Cargo.lock measure-out/before.lock
sed -i -E '/^chrono-tz = /d; s/^chrono = \{ version.*$/jiff = { version = "=1.1.1", default-features = false, features = ["std", "serde", "tzdb-bundle-always"] }\njiff-sqlx = { version = "=1.0.0", default-features = false, features = ["postgres"] }/; s/^    "chrono",$/    "sqlx-toml",/' Cargo.toml
sed -i -E '/^chrono-tz = /d; s/^chrono = \{ workspace = true \}/jiff = { workspace = true }/; s/features = \["chrono", "uuid"\]/features = ["uuid"]/' crates/*/Cargo.toml
sed -i -E 's/^jiff = \{ workspace = true \}/&\njiff-sqlx = { workspace = true }/' crates/kage-store/Cargo.toml
git diff --unified=0 -- '*.toml' | grep '^[+-]'
if git grep -nE '^(chrono|chrono-tz) = |"chrono"' -- '*Cargo.toml' ':!measure'; then
    echo "error: chrono is still named"; exit 1
fi
cargo metadata --format-version 1 > /dev/null

echo "==> packages that came and went"
names() { awk '/^name = /{n=$3} /^version = /{print n, $3}' "$1" | tr -d '"' | sort; }
diff <(names measure-out/before.lock) <(names Cargo.lock) | grep '^[<>]' || true
echo "==> chrono in Cargo.lock"
grep -nE '^name = "chrono' Cargo.lock || echo "    gone"
echo "==> who brings chrono, in every feature and target"
cargo tree --workspace --all-features --target all --edges all --invert chrono || true
echo "==> who brings jiff"
cargo tree --workspace --all-features --target all --edges all --invert jiff@1.1.1 --depth 2 || true
echo "==> cargo deny and cargo audit without the two exceptions"
sed -i -E '/RUSTSEC-2026-05(43|55)/d' deny.toml .cargo/audit.toml
failed=0
cargo deny --all-features --locked check || { echo "cargo deny: not clean"; failed=1; }
cargo audit || { echo "cargo audit: not clean"; failed=1; }
cp Cargo.lock measure-out/after.lock
echo "deny or audit not clean: ${failed}"
