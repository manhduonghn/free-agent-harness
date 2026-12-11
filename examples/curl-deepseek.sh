#!/usr/bin/env sh
# DeepSeek free — qua host bên thứ ba (không phải API chính thức của DeepSeek).
#
# Chọn một host:
#   APInex       BASE=https://api.apinex.bond/v1                    MODEL=free/deepseek-v4.1-flash
#   Token Harbor BASE=https://api.tokenharbor.ai/v1                 MODEL=deepseek-v4.1-flash:free
#   Openference  BASE=https://api.openference.com/v1                MODEL=DeepSeek-V4.1-Flash-1017-Free
#                (Openference bắt buộc stream=true)
#
# Dùng:
#   DEEPSEEK_API_KEY=... DEEPSEEK_BASE_URL=... DEEPSEEK_MODEL=... ./examples/curl-deepseek.sh
set -eu

: "${DEEPSEEK_API_KEY:?cần đặt DEEPSEEK_API_KEY}"
BASE="${DEEPSEEK_BASE_URL:-https://api.apinex.bond/v1}"
MODEL="${DEEPSEEK_MODEL:-free/deepseek-v4.1-flash}"
PROMPT="${PROMPT:-Tra loi ngan gon: 2+2 bang may?}"
STREAM="${STREAM:-false}"

echo "→ $BASE  model=$MODEL  stream=$STREAM" >&2

curl -sS "$BASE/chat/completions" \
  -H "Authorization: Bearer $DEEPSEEK_API_KEY" \
  -H 'Content-Type: application/json' \
  -d "{
    \"model\": \"$MODEL\",
    \"messages\": [{\"role\": \"user\", \"content\": \"$PROMPT\"}],
    \"max_tokens\": 256,
    \"stream\": $STREAM
  }"

echo
