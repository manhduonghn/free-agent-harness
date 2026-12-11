#!/usr/bin/env sh
# Kilo AI Gateway — model :free, không cần API key.
# Dùng: ./examples/curl-kilo.sh
set -eu

BASE="${KILO_BASE_URL:-https://ai-gateway.kilo.ai/api/v1}"
MODEL="${MODEL:-nvidia/nemotron-3-ultra-550b-a55b:free}"
PROMPT="${PROMPT:-Tra loi ngan gon: 2+2 bang may?}"

echo "→ $BASE  model=$MODEL" >&2

curl -sS "$BASE/chat/completions" \
  -H 'Content-Type: application/json' \
  -d "{
    \"model\": \"$MODEL\",
    \"messages\": [{\"role\": \"user\", \"content\": \"$PROMPT\"}],
    \"max_tokens\": 256
  }"

echo
