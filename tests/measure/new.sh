#!/usr/bin/env bash
# The tests of F524 and F525.
set -euo pipefail
cargo test --package kage-persona --all-features --locked --test contexts -- \
    two_browsers_that_start_at_once a_browser_that_starts_or_closes_for_nobody
