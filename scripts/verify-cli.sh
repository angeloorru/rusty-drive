#!/usr/bin/env bash
# Verifies the installed official command-line client and captures its real surface.
# Usage: scripts/verify-cli.sh [path-to-proton-drive] [output-dir]
# Defaults: proton-drive on PATH, output to ./target/cli-probe/<timestamp>/
#
# Captures: version, command tree help, --json output shapes for list/info/
# upload/download/rename/move/trash/mkdir, auth login behavior, error texts
# and exit codes (offline, auth, not-found), and edge-case name handling.
# account identifiers, and personal file names.

set -euo pipefail

CLI="${1:-proton-drive}"
OUT="${2:-target/cli-probe/$(date +%Y%m%d-%H%M%S)}"
mkdir -p "$OUT"

if ! command -v "$CLI" >/dev/null 2>&1; then
    echo "ERROR: $CLI not found on PATH." >&2
    echo "Install it from https://proton.me/download/drive/cli, e.g.:" >&2
    echo '  curl -sL "https://proton.me/download/drive/cli/0.9.0/linux-x64/proton-drive" -o ~/.local/bin/proton-drive && chmod +x ~/.local/bin/proton-drive' >&2
    exit 1
fi

run() {
    local name="$1"; shift
    echo "=== $* ===" > "$OUT/$name.cmd"
    set +e
    "$CLI" "$@" > "$OUT/$name.out" 2> "$OUT/$name.err"
    echo "exit=$?" >> "$OUT/$name.cmd"
    set -e
}

echo "Verifying $CLI -> $OUT"

run version version
run help help
run help-auth auth --help
run help-fs filesystem --help
run help-share sharing --help
run help-fs-list filesystem list --help
run help-fs-upload filesystem upload --help
run help-fs-download filesystem download --help
run help-fs-rename filesystem rename --help
run help-fs-move filesystem move --help
run help-fs-trash filesystem trash --help
run help-fs-create-folder filesystem create-folder --help
run help-fs-info filesystem info --help
run help-fs-size filesystem size --help
run help-fs-copy filesystem copy --help
run help-fs-restore filesystem restore --help
run help-fs-delete filesystem delete --help

# Machine-readable output shapes require an authenticated session. The
# roundtrip section below performs real (trash-recoverable) mutations in a
# uniquely named probe folder under /my-files.
if "$CLI" filesystem info /my-files --json >/dev/null 2>&1; then
    PROBE_NAME="__pdw-probe-$(date +%s)"
    PROBE="/my-files/$PROBE_NAME"
    LOCAL="$(mktemp -d)"

    run json-list-root filesystem list /my-files --json
    run json-list-sections filesystem list / --json
    run json-info-root filesystem info /my-files --json
    run err-notfound filesystem info /my-files/__pdw_probe_does_not_exist__ --json

    # Roundtrip: create-folder -> list -> upload -> info -> download ->
    # rename -> move -> trash. Each step's JSON shape is captured.
    run json-create-folder filesystem create-folder /my-files "$PROBE_NAME" --json
    mkdir -p "$LOCAL/in/sub"
    printf 'probe content\n' > "$LOCAL/probe.txt"
    printf 'probe content 2\n' > "$LOCAL/probe2.txt"
    run json-upload filesystem upload -f rename -d merge "$LOCAL/probe.txt" "$LOCAL/probe2.txt" "$PROBE" --json
    run json-list-probe filesystem list "$PROBE" --json
    run json-info-file filesystem info "$PROBE/probe.txt" --json
    run json-download filesystem download -f rename "$PROBE/probe.txt" "$LOCAL/out" --json
    run json-rename filesystem rename "$PROBE/probe.txt" "renamed.txt" --json
    run json-list-after-rename filesystem list "$PROBE" --json
    run json-create-sub filesystem create-folder "$PROBE" "sub" --json
    run json-move filesystem move "$PROBE/renamed.txt" "$PROBE/sub" --json
    run json-trash filesystem trash "$PROBE" --json
    run json-list-after-trash filesystem list /my-files --json

    rm -rf "$LOCAL"
else
    echo "NOTE: not authenticated; skipping JSON data probes. Log in first:" >&2
    echo "  $CLI auth login" >&2
fi

echo "Probe complete. Review $OUT (especially *.err) and sanitize before"
echo "copying anything into crates/core/tests/fixtures/cli/."
