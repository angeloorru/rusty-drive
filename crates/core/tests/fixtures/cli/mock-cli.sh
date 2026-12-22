#!/usr/bin/env bash
# Mock Proton Drive CLI for subprocess-level tests.
# Behavior selected by the RD_MOCK_SCENARIO environment variable.
set -u

case "${RD_MOCK_SCENARIO:-ok}" in
  ok)
    echo '{"uid":"n1","type":"folder","name":"my-files"}'
    exit 0 ;;
  list)
    echo '[{"uid":"f1","parentUid":"n1","type":"file","name":"a.txt","modificationTime":"2026-01-01T00:00:00.000Z"},{"uid":"f2","parentUid":"n1","type":"folder","name":"docs"}]'
    exit 0 ;;
  auth-error)
    echo 'Session expired, please log in again' >&2
    exit 1 ;;
  offline)
    echo 'getaddrinfo ENOTFOUND api.proton.me' >&2
    exit 1 ;;
  slow)
    sleep 30
    exit 0 ;;
  flood)
    head -c 200000 /dev/zero | tr '\0' 'x'
    exit 0 ;;
  no-json)
    echo 'this is not json at all'
    exit 0 ;;
  login-url)
    echo '{"signInUrl":"https://account.proton.me/login?mock=1"}'
    sleep 30 ;;
  login-linger)
    echo '{"signInUrl":"https://account.proton.me/login?mock=1"}'
    sleep 0.1
    exit 0 ;;
  login-flood)
    head -c 100000 /dev/zero | tr '\0' 'e' >&2
    echo '{"signInUrl":"https://account.proton.me/login?mock=1"}'
    head -c 100000 /dev/zero | tr '\0' 'o'
    exit 0 ;;
  verbose-auth-error)
    echo 'You need to login first' >&2
    head -c 200000 /dev/zero | tr '\0' 'x' >&2
    exit 1 ;;
  trash-partial)
    echo '[{"uid":"n1","ok":true},{"uid":"n2","ok":false}]'
    exit 0 ;;
  login-huge-line)
    head -c 200000 /dev/zero | tr '\0' 'x'
    exit 0 ;;
  login-auth-error)
    echo 'You need to login first' >&2
    head -c 1000 /dev/zero | tr '\0' 'x' >&2
    exit 1 ;;
  orphan-pipe)
    # Exit quickly but leave a helper holding stdout/stderr open.
    sleep 2 &
    echo '{"uid":"n1","type":"folder","name":"my-files"}'
    exit 0 ;;
  create-wrapped)
    echo '{"created":{"uid":"n9","type":"folder","name":"docs"}}'
    exit 0 ;;
  create-direct-folder-field)
    echo '{"uid":"n3","type":"folder","name":"docs","folder":{"isImported":false}}'
    exit 0 ;;
  # Argv-aware mock for app-level tests: behaves like a real CLI enough
  # for initialize()/login/sync. RD_MOCK_VERSION selects the reported
  # version, RD_MOCK_AUTH=error makes the liveness probe unauthenticated.
  drive)
    case "${1:-}" in
      version)
        echo "Proton Drive CLI cli-drive@${RD_MOCK_VERSION:-0.9.0}+75612299"
        echo "Proton Drive SDK js@0.22.2+75612299"
        exit 0 ;;
      auth)
        if [ "${2:-}" = "logout" ]; then
          exit 0
        fi
        if [ "${RD_MOCK_AUTH:-ok}" = "error" ]; then
          echo 'You need to login first' >&2
          exit 1
        fi
        echo '{"signInUrl":"https://account.proton.me/login?mock=1"}'
        sleep 30
        exit 0 ;;
      filesystem)
        # The liveness probe is `filesystem info`: mirror the real CLI,
        # which exits 1 with "You need to login first" when signed out.
        if [ "${RD_MOCK_AUTH:-ok}" = "error" ]; then
          echo 'You need to login first' >&2
          exit 1
        fi
        case "${2:-}" in
          list)
            echo '[]'
            exit 0 ;;
          size)
            echo '{"size":42}'
            exit 0 ;;
          create-folder)
            echo '{"uid":"n2","type":"folder","name":"docs"}'
            exit 0 ;;
          upload|download)
            echo '{"transferredItems":1,"transferredBytes":5,"skippedItems":0,"failedItems":0,"failures":[]}'
            exit 0 ;;
          move|trash|restore)
            echo '[{"uid":"n1","ok":true}]'
            exit 0 ;;
          *)
            echo '{"uid":"n1","type":"folder","name":"my-files"}'
            exit 0 ;;
        esac ;;
      *)
        echo "unexpected drive command: $*" >&2
        exit 2 ;;
    esac ;;
  *)
    echo "unknown scenario: $RD_MOCK_SCENARIO" >&2
    exit 2 ;;
esac
