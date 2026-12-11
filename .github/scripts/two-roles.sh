#!/usr/bin/env bash
# Runs the built server the way a deployment does: migrations as the owner, then the server
# logged in as app_liquidsrs and app_liquidsrs_accounts on two connections. The test suite shares
# one connection, so this is where a query sent to the wrong connection shows up.
#
# Needs OWNER_URL, a superuser URL with no database name, such as
# postgres://postgres:password@127.0.0.1:5432, and psql, curl and jq.
set -euo pipefail

: "${OWNER_URL:?set OWNER_URL}"
database="liquidsrs_two_roles"
host="${OWNER_URL#*@}"
port="${PORT:-8765}"
base="http://127.0.0.1:$port"

fail() { echo "FAILED: $*" >&2; exit 1; }

psql "$OWNER_URL/postgres" -qc "DROP DATABASE IF EXISTS $database" -c "CREATE DATABASE $database"

export APP_ENV=production APP_URL="$base" LOG_CHANNEL=stderr LOG_LEVEL=warning
export APP_KEY="base64:$(head -c 32 /dev/urandom | base64)"
export SESSION_DRIVER=database CACHE_STORE=database QUEUE_CONNECTION=database

DATABASE_URL="$OWNER_URL/$database" cargo run --locked --quiet -- migrate --force

psql "$OWNER_URL/$database" -q \
    -c "ALTER ROLE app_liquidsrs LOGIN PASSWORD 'two-roles'" \
    -c "ALTER ROLE app_liquidsrs_accounts LOGIN PASSWORD 'two-roles'"

learners="postgres://app_liquidsrs:two-roles@$host/$database"
accounts="postgres://app_liquidsrs_accounts:two-roles@$host/$database"
export DATABASE_URL="$learners" ACCOUNTS_DATABASE_URL="$accounts"

ada=$(cargo run --locked --quiet -- tokens:create ada@example.com | head -n 1)
grace=$(cargo run --locked --quiet -- tokens:create grace@example.com | head -n 1)
cargo run --locked --quiet -- tokens:list ada@example.com | grep -q Assistant || fail "tokens:list shows no token"

cargo run --locked --quiet -- serve --port "$port" &
server=$!
trap 'kill $server 2>/dev/null || true' EXIT

for _ in $(seq 1 60); do
    curl -fsS "$base/up" >/dev/null 2>&1 && break
    sleep 1
done
curl -fsS "$base/up" >/dev/null || fail "the server did not come up"

call() { # token, tool, arguments
    curl -fsS "$base/mcp/v1" \
        -H "authorization: Bearer $1" \
        -H "content-type: application/json" \
        -H "accept: application/json, text/event-stream" \
        -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"$2\",\"arguments\":$3}}"
}

created=$(call "$ada" create_cards '{"deck":"Spanish","cards":[{"front":"hola","back":"hello"}]}')
[ "$(echo "$created" | jq '.result.structuredContent.created')" = 1 ] || fail "create_cards: $created"
card=$(echo "$created" | jq '.result.structuredContent.card_ids[0]')

reviewed=$(call "$ada" record_reviews "{\"reviews\":[{\"card_id\":$card,\"grade\":\"good\",\"request_id\":\"two-roles\"}]}")
[ "$(echo "$reviewed" | jq '.result.structuredContent.recorded | length')" = 1 ] || fail "record_reviews: $reviewed"

[ "$(call "$ada" list_decks '{}' | jq '.result.structuredContent.decks | length')" = 1 ] || fail "Ada sees no deck"
[ "$(call "$grace" list_decks '{}' | jq '.result.structuredContent.decks | length')" = 0 ] || fail "Grace sees Ada's deck"
[ "$(call "$grace" record_reviews "{\"reviews\":[{\"card_id\":$card,\"grade\":\"good\"}]}" \
    | jq '.result.structuredContent.unknown_card_ids | length')" = 1 ] || fail "Grace graded Ada's card"

saved=$(call "$ada" tutor_state '{"topic":"Rust","subskills":[{"name":"Ownership","level":2}]}')
[ "$(echo "$saved" | jq '.result.isError')" = false ] || fail "tutor_state: $saved"

status=$(curl -s -o /dev/null -w '%{http_code}' "$base/mcp/v1" -H 'content-type: application/json' -d '{}')
[ "$status" = 401 ] || fail "a call without a token answered $status"
[ "$(curl -fsS "$base/api/v1/version" | jq -r .api)" = v1 ] || fail "/api/v1/version"

# Another server reads and sends a learner's archive with their token, and sees only their decks.
archive=$(curl -fsS "$base/api/v1/archive" -H "authorization: Bearer $ada")
[ "$(echo "$archive" | jq '.decks | length')" = 1 ] || fail "Ada's archive: $archive"
[ "$(curl -fsS "$base/api/v1/archive" -H "authorization: Bearer $grace" | jq '.decks | length')" = 0 ] \
    || fail "Grace's archive has Ada's deck"
sent=$(curl -fsS "$base/api/v1/archive" -H "authorization: Bearer $grace" -H 'content-type: application/json' \
    -d '{"liquidsrs_archive":1,"decks":[{"uid":"0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b","name":"Synced","cards":[]}]}')
[ "$(echo "$sent" | jq .decks)" = 1 ] || fail "Grace's archive import: $sent"
[ "$(call "$ada" list_decks '{}' | jq '.result.structuredContent.decks | length')" = 1 ] || fail "Grace's import reached Ada"

# Each login reaches only its own tables, and the learners' login sees no rows until it acts as one.
[ "$(psql "$learners" -Atc 'SELECT count(*) FROM decks')" = 0 ] || fail "app_liquidsrs sees decks with no learner set"
psql "$learners" -Atc 'SELECT count(*) FROM users' 2>/dev/null && fail "app_liquidsrs read users"
psql "$learners" -Atc 'SELECT count(*) FROM sessions' 2>/dev/null && fail "app_liquidsrs read sessions"
psql "$accounts" -Atc 'SELECT count(*) FROM decks' 2>/dev/null && fail "app_liquidsrs_accounts read decks"
[ "$(psql "$accounts" -Atc 'SELECT count(*) FROM users')" = 2 ] || fail "app_liquidsrs_accounts can't count users"

echo "two-role run passed"
