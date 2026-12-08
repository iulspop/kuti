set -euo pipefail
shopt -s nullglob
run_dir=$1
shift
goal=${!#}
goal=${goal#/goal }
since=$(date -u +'%Y-%m-%dT%H:%M:%S.%3NZ')
result=$(mktemp "$run_dir/.claude-result.XXXXXXXX")
trap 'rm -f -- "$result"' EXIT

# Kuti owns the overall deadline. Let Claude wait for its workers within it.
status=0
CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS=0 \
  claude -p --permission-mode auto --output-format json "$@" > "$result" || status=$?
if ! jq -r 'select(.type == "result") | .result // (.errors // [])[]' "$result"; then
  cat -- "$result"
fi
if (( status != 0 )); then
  exit "$status"
fi

session=$(jq -er 'select(.type == "result" and .is_error == false)
  | .session_id | strings | select(test("^[0-9a-fA-F-]{36}$"))' "$result") || exit 0
for transcript in "${CLAUDE_CONFIG_DIR:-$HOME/.claude}/projects/"*/"$session.jsonl"; do
  # A previous verdict or a manual clear does not establish completion for this run.
  if jq -ne --arg since "$since" --arg goal "$goal" '
    reduce inputs as $entry ({set: false, achieved: false};
      if $entry.type == "attachment" and $entry.attachment.type == "goal_status"
          and (($entry.timestamp // "") >= $since) then
        $entry.attachment as $verdict
        | if $verdict.sentinel == true then
            {set: ($verdict.met == false and $verdict.condition == $goal), achieved: false}
          else
            .achieved = (.set and $verdict.met == true and $verdict.failed != true)
          end
      else . end)
    | .achieved' "$transcript" >/dev/null; then
    : > "$run_dir/goal-achieved"
    break
  fi
done
