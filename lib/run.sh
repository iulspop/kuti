set -eu
run_dir=$1 receipt=$2
shift 2
run_id=${run_dir##*/}
job=''

finish() {
  local status=$?
  trap - EXIT
  rm -rf -- "$receipt" || true
  release_lease || true
  printf '%s\n' "$status" > "$run_dir/exit.pending"
  mv -T -- "$run_dir/exit.pending" "$run_dir/exit"
}

stop() {
  if [[ -n "$job" ]]; then
    kill -TERM "$job" 2>/dev/null || true
    wait "$job" || true
  fi
  exit 143
}

trap finish EXIT
trap stop TERM INT
keep_awake
: > "$run_dir/started"

# Wait in short intervals so a quiet build can keep the Sprite awake.
timeout -k 30s 8h "$@" 6>&- 7>&- 8>&- &
job=$!
next_renewal=$((SECONDS + 60))
while kill -0 "$job" 2>/dev/null; do
  sleep 1
  if (( SECONDS >= next_renewal )); then
    if ! keep_awake; then
      printf 'kuti: could not renew the host lease\n' >&2
      stop
    fi
    next_renewal=$((SECONDS + 60))
  fi
done
wait "$job"
