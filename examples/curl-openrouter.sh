#!/usr/bin/env sh
# OpenRouter — cần Bearer key. Free: 20 req/phút, 50 req/ngày.
# Dùng: OPENROUTER_API_KEY=sk-or-... ./examples/curl-openrouter.sh
set -eu

: "${OPENROUTER_API_KEY:?cần đặt OPENROUTER_API_KEY}"

BASE="${OPENROUTER_BASE_URL:-https://openrouter.ai/api/v1}"
MODEL="${MODEL:-nvidia/nemotron-3-ultra-550b-a55b:free}"
PROMPT="${PROMPT:-Tra loi ngan gon: 2+2 bang may?}"

echo "→ $BASE  model=$MODEL" >&2

curl -sS "$BASE/chat/completions" \
  -H "Authorization: Bearer $OPENROUTER_API_KEY" \
  -H 'Content-Type: application/json' \
  -H 'HTTP-Referer: https://example.invalid' \
  -H 'X-Title: free-agent-harness' \
  -d "{
    \"model\": \"$MODEL\",
    \"messages\": [{\"role\": \"user\", \"content\": \"$PROMPT\"}],
    \"max_tokens\": 256
  }"

echo
