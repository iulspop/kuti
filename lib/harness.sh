set -euo pipefail

if ! command -v claude >/dev/null; then
  printf '%s\n' '{"login":"unavailable"}'
  exit 0
fi

status=0
auth=$(timeout 25s claude auth status --json) || status=$?
if (( status > 1 )) || ! jq -e '.loggedIn | type == "boolean"' <<<"$auth" >/dev/null; then
  printf 'kuti: Claude Code could not report its login status (exit %s)\n' "$status" >&2
  exit 1
fi

verification=unchecked
if [[ "$1" == verify ]] && jq -e '.loggedIn' <<<"$auth" >/dev/null; then
  if result=$(timeout 60s claude --safe-mode --print 'Reply with OK.' --output-format json \
       --tools '' --strict-mcp-config --no-session-persistence --max-turns 1) && \
     jq -e '.type == "result" and .is_error == false' <<<"$result" >/dev/null; then
    verification=passed
  else
    verification=failed
  fi
fi

jq -c --arg verification "$verification" '
  (.loginExpiresAt | if type == "string" then . else null end) as $expiry |
  {
    login: (if .loggedIn then "signed_in" else "sign_in_required" end),
    auth_method: .authMethod,
    expires_at: $expiry,
    expires_epoch: (try ($expiry | sub("\\.[0-9]+Z$"; "Z") | fromdateiso8601) catch null),
    verification: $verification
  }
' <<<"$auth"
