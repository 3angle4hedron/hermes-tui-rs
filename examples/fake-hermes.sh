#!/bin/sh
# Fake `hermes` engine for demos and tests. Same argv contract and stream-json
# events as `hermes -p <profile> chat --format stream-json --query-file -`,
# with no network, no model and no credentials.
set -eu
profile=default
resume=""
query=""
while [ $# -gt 0 ]; do
  case "$1" in
    -p|--profile) profile=$2; shift 2 ;;
    --model) shift 2 ;;
    --resume) resume=$2; shift 2 ;;
    --query-file) if [ "$2" = "-" ]; then query=$(cat); else query=$(cat "$2"); fi; shift 2 ;;
    *) shift ;;
  esac
done
sid=${resume:-local-demo-0001}
clean=$(printf '%s' "$query" | head -c 70 | tr '\n' ' ' | tr -d '"\\`')
printf '%s\n' '{"type": "system", "subtype": "init", "model": "demo/fake-model", "session_id": ""}'
printf 'Session: %s\n' "$sid" >&2
if printf '%s' "$query" | grep -q 'tool'; then
  printf '%s\n' '{"type": "tool_use", "name": "read_file", "tool_call_id": "call-1", "input": {"path": "README.md"}}'
  sleep 0.2
  printf '%s\n' '{"type": "tool_result", "name": "read_file", "tool_call_id": "call-1", "output": "# hermes-tui demo README\n", "duration_ms": 12, "is_error": false}'
fi
printf '%s\n' '{"type": "text", "text": "## Demo reply\n\n"}'
sleep 0.2
printf '{"type": "text", "text": "Fake engine, profile **%s**. Prompt seen: `%s`\n\n"}\n' "$profile" "$clean"
printf '%s\n' '{"type": "text", "text": "```rust\nlet reply = 42; // highlighted by the TUI\n```\n"}'
sleep 0.2
printf '{"type": "result", "session_id": "%s", "exit_code": 0, "text": "Demo reply", "tokens": {"input": 1280, "output": 96, "total": 1376, "cache_read": 512, "cache_write": 0}, "duration_ms": 420}\n' "$sid"
printf 'session_id: %s\n' "$sid" >&2
