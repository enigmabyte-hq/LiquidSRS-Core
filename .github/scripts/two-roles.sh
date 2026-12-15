#!/usr/bin/env bash
# Runs the built server the way a deployment does: migrations as the owner, then the server
# logged in as app_liquidsrs and app_liquidsrs_accounts on two connections. The test suite shares
# one connection, so this is where a query sent to the wrong connection shows up.
#
# Needs OWNER_URL, a superuser URL with no database name, such as
# postgres://postgres:password@127.0.0.1:5432, and psql, curl, jq and python3.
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
export MOST_MCP_CALLS_PER_MINUTE=120
export SESSION_DRIVER=database CACHE_STORE=database QUEUE_CONNECTION=database
export MOST_STORAGE_BYTES_PER_LEARNER=50000000

DATABASE_URL="$OWNER_URL/$database" cargo run --locked --quiet --features oauth -- migrate --force

psql "$OWNER_URL/$database" -q \
    -c "ALTER ROLE app_liquidsrs LOGIN PASSWORD 'two-roles'" \
    -c "ALTER ROLE app_liquidsrs_accounts LOGIN PASSWORD 'two-roles'"

learners="postgres://app_liquidsrs:two-roles@$host/$database"
accounts="postgres://app_liquidsrs_accounts:two-roles@$host/$database"
export DATABASE_URL="$learners" ACCOUNTS_DATABASE_URL="$accounts"

ada=$(cargo run --locked --quiet --features oauth -- tokens:create ada@example.com | head -n 1)
grace=$(cargo run --locked --quiet --features oauth -- tokens:create grace@example.com | head -n 1)
cargo run --locked --quiet --features oauth -- tokens:list ada@example.com | grep -q Assistant || fail "tokens:list shows no token"

cargo run --locked --quiet --features oauth -- serve --port "$port" &
server=$!
trap 'kill $server 2>/dev/null || true' EXIT

for _ in $(seq 1 60); do
    curl -fsS "$base/up" >/dev/null 2>&1 && break
    sleep 1
done
curl -fsS "$base/up" >/dev/null || fail "the server did not come up"

call() { # token, tool, arguments
    curl -fsS "$base/mcp" \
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
[ "$(echo "$saved" | jq -r '.result.structuredContent.keep_answers')" = ask ] || fail "Ada was never asked: $saved"

linked=$(call "$ada" tutor_state '{"topic":"Go","full":true,"subskills":[{"name":"Values","level":1,"concepts":["Ownership","Copying"],"requires_elsewhere":[{"topic":"Rust","subskill":"Ownership"}]}]}')
[ "$(echo "$linked" | jq -r '.result.structuredContent.subskills[0].requires_elsewhere[0].topic')" = Rust ] || fail "a prerequisite in another topic: $linked"
[ "$(echo "$linked" | jq '.result.structuredContent.subskills[0].concepts | length')" = 2 ] || fail "two concepts: $linked"
relinked=$(call "$ada" revise_topics '{"changes":[{"action":"edit_subskill","topic":"Go","subskill":"Values","concepts":["Copying"],"requires_elsewhere":[]}]}')
[ "$(echo "$relinked" | jq '.result.structuredContent.subskills_edited')" = 1 ] || fail "edit_subskill: $relinked"
[ "$(call "$grace" tutor_state '{"topic":"Go"}' | jq '.result.structuredContent.skill_map')" = null ] || fail "Grace sees Ada's topic"

kept=$(call "$ada" tutor_state '{"topic":"Rust","keep_answers":true,"subskills":[{"name":"Ownership","level":2,"answers":[{"question":"Who owns the string?","answer":"The caller","result":"partly"}]}]}')
[ "$(echo "$kept" | jq '.result.structuredContent.answers_saved')" = 1 ] || fail "Ada's answer wasn't kept: $kept"
[ "$(call "$grace" tutor_state '{"topic":"Rust"}' | jq -r '.result.structuredContent.keep_answers')" = ask ] || fail "Grace has Ada's choice"
dropped=$(call "$ada" tutor_state '{"topic":"Rust","keep_answers":false,"full":true}')
[ "$(echo "$dropped" | jq '.result.structuredContent.subskills[0].answers.partly')" = 0 ] || fail "Ada's answers stayed: $dropped"

# An assistant signs Ada in with OAuth: it registers, she approves with a terminal code, and the
# code it gets back trades with its PKCE verifier for tokens.
redirect=http://localhost:7777/callback
verifier=dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk
challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM
client=$(curl -fsS "$base/oauth/register" -H 'content-type: application/json' \
    -d "{\"client_name\":\"Two roles\",\"redirect_uris\":[\"$redirect\"]}" | jq -r .client_id)
approve() { # email, code
    curl -s -o /dev/null -w '%{redirect_url}' "$base/oauth/authorize" -H 'sec-fetch-site: same-origin' \
        --data-urlencode response_type=code --data-urlencode "client_id=$client" \
        --data-urlencode "redirect_uri=$redirect" --data-urlencode "code_challenge=$challenge" \
        --data-urlencode code_challenge_method=S256 --data-urlencode state=two-roles \
        --data-urlencode "email=$1" --data-urlencode "code=$2" --data-urlencode decision=approve
}
grace_code=$(cargo run --locked --quiet --features oauth -- login:code grace@example.com | head -n 1)
[ -z "$(approve ada@example.com "$grace_code")" ] || fail "Grace's code signed Ada in"
ada_code=$(cargo run --locked --quiet --features oauth -- login:code ada@example.com | head -n 1)
back=$(approve ada@example.com "$ada_code")
[[ "$back" == "$redirect?code="* ]] || fail "Ada's approval went to $back"
code=$(echo "$back" | sed -E 's/.*[?&]code=([^&]+).*/\1/')
tokens=$(curl -fsS "$base/oauth/token" -d grant_type=authorization_code -d "client_id=$client" \
    -d "code=$code" -d "redirect_uri=$redirect" -d "code_verifier=$verifier")
access=$(echo "$tokens" | jq -r .access_token)
[ "$(call "$access" list_decks '{}' | jq '.result.structuredContent.decks | length')" = 1 ] || fail "the OAuth token doesn't reach Ada's deck"
refreshed=$(curl -fsS "$base/oauth/token" -d grant_type=refresh_token -d "client_id=$client" \
    -d "refresh_token=$(echo "$tokens" | jq -r .refresh_token)")
[ "$(call "$(echo "$refreshed" | jq -r .access_token)" list_decks '{}' | jq '.result.structuredContent.decks | length')" = 1 ] \
    || fail "the refreshed token doesn't reach Ada's deck"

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
# A request without a token is answered before its body is read.
status=$(curl -s -o /dev/null -w '%{http_code}' "$base/api/v1/archive" -H 'content-type: application/json' -d '{ not an archive')
[ "$status" = 401 ] || fail "the archive answered a request without a token and a broken body with $status"
# An assistant's token is for MCP: the archive takes only a token the learner made.
assistants=$(echo "$refreshed" | jq -r .access_token)
status=$(curl -s -o /dev/null -w '%{http_code}' "$base/api/v1/archive" -H "authorization: Bearer $assistants")
[ "$status" = 403 ] || fail "the archive answered an assistant's token with $status"
[ "$(call "$ada" list_decks '{}' | jq '.result.structuredContent.decks | length')" = 1 ] || fail "Grace's import reached Ada"

# Each login reaches only its own tables, and the learners' login sees no rows until it acts as one.
[ "$(psql "$learners" -Atc 'SELECT count(*) FROM decks')" = 0 ] || fail "app_liquidsrs sees decks with no learner set"
psql "$learners" -Atc 'SELECT count(*) FROM users' 2>/dev/null && fail "app_liquidsrs read users"
psql "$learners" -Atc 'SELECT count(*) FROM sessions' 2>/dev/null && fail "app_liquidsrs read sessions"
psql "$accounts" -Atc 'SELECT count(*) FROM decks' 2>/dev/null && fail "app_liquidsrs_accounts read decks"
[ "$(psql "$accounts" -Atc 'SELECT count(*) FROM users')" = 2 ] || fail "app_liquidsrs_accounts can't count users"

# The tutor eval runs against this server: its scripted tutor that does everything right gets
# full marks, so a change to tutor_state that the eval can't follow shows up here.
python3 evals/tutor/run.py --model scripted:oracle --check --out "$(mktemp -d)" --mcp-url "$base/mcp" \
    --new-learner 'cargo run --locked --quiet --features oauth -- tokens:create {email}' >/dev/null \
    || fail "the tutor eval's dry run"
python3 evals/tutor/run_openers.py --model scripted:oracle --check --out "$(mktemp -d)" --mcp-url "$base/mcp" \
    --new-learner 'cargo run --locked --quiet --features oauth -- tokens:create {email}' >/dev/null \
    || fail "the opener eval's dry run"

echo "two-role run passed"
