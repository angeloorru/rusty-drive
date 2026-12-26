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
  flood)
    # Over the production stdout cap (64 MiB).
    head -c 67108865 /dev/zero | tr '\0' 'x'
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
    # Over the production stderr cap (1 MiB), then the sign-in URL.
    head -c 1572864 /dev/zero | tr '\0' 'e' >&2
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
  login-crlf)
    printf '{"signInUrl":"https://account.proton.me/login?crlf=1"}\r\n'
    exit 0 ;;
  login-cr-no-newline)
    # Unterminated raw URL with a trailing CR.
    printf 'https://account.proton.me/login?cr=1\r'
    exit 0 ;;
  login-empty)
    exit 0 ;;
  login-stderr-closed)
    # stderr closes before stdout finishes: the read loop must fall back
    # to the stdout-only branch.
    exec 2>&-
    printf 'noise\n'
    sleep 0.2
    printf '{"signInUrl":"https://account.proton.me/login?closed=1"}\n'
    sleep 0.2
    exit 0 ;;
  login-orphan-pipe)
    # Exit quickly but leave a helper holding stdout/stderr open past the
    # hardcoded 5 s LoginAttempt EOF grace.
    sleep 7 &
    echo '{"signInUrl":"https://account.proton.me/login?orphan=1"}'
    exit 0 ;;
  login-auth-error)
    # Over the production stderr cap (1 MiB).
    echo 'You need to login first' >&2
    head -c 1572864 /dev/zero | tr '\0' 'x' >&2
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
        case "${RD_MOCK_AUTH:-ok}" in
          error)
            echo 'You need to login first' >&2
            exit 1 ;;
          linger)
            echo '{"signInUrl":"https://account.proton.me/login?mock=1"}'
            exit 0 ;;
          huge)
            # Over the production stdout cap (64 MiB).
            head -c 67108865 /dev/zero | tr '\0' 'x'
            exit 0 ;;
          keyring)
            echo 'keyring unavailable' >&2
            exit 1 ;;
          *)
            echo '{"signInUrl":"https://account.proton.me/login?mock=1"}'
            sleep 30
            exit 0 ;;
        esac ;;
      filesystem)
        # The liveness probe is `filesystem info`: mirror the real CLI,
        # which exits 1 with "You need to login first" when signed out.
        if [ "${RD_MOCK_AUTH:-ok}" = "error" ]; then
          echo 'You need to login first' >&2
          exit 1
        fi
        case "${2:-}" in
          list)
            if [ -n "${RD_MOCK_LIST:-}" ]; then
              echo "$RD_MOCK_LIST"
            else
              echo '[]'
            fi
            exit 0 ;;
          size)
            echo '{"size":42}'
            exit 0 ;;
          info)
            if [ "${RD_MOCK_INFO_NOT_FOUND:-0}" = "1" ]; then
              echo 'not found' >&2
              exit 1
            fi
            if [ -n "${RD_MOCK_INFO_ERROR:-}" ]; then
              echo "$RD_MOCK_INFO_ERROR" >&2
              exit 1
            fi
            if [ "${RD_MOCK_LIVENESS:-ok}" = "garbage" ]; then
              echo 'this is not json'
              exit 0
            fi
            echo '{"uid":"n1","type":"folder","name":"my-files"}'
            exit 0 ;;
          create-folder)
            if [ "${RD_MOCK_CREATE_FAIL:-0}" = "1" ]; then
              echo 'create failed' >&2
              exit 1
            fi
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
