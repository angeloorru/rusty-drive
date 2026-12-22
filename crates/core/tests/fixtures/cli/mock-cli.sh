#!/usr/bin/env bash
# Mock Proton Drive CLI for subprocess-level tests.
# Behavior selected by the PDW_MOCK_SCENARIO environment variable.
set -u

case "${PDW_MOCK_SCENARIO:-ok}" in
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
  *)
    echo "unknown scenario: $PDW_MOCK_SCENARIO" >&2
    exit 2 ;;
esac
