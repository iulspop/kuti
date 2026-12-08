set -euo pipefail
shopt -u nocasematch
umask 077

mode=$1 workspace=$2 version=$3 instance=$4 exchange=$5
shift 5
definitions="${XDG_DATA_HOME:-$HOME/.local/share}/kuti/definitions"
definition="$definitions/$workspace-$version"
workspace_manifest="workspaces/$workspace.nix"
repositories="workspaces/$workspace-repositories.json"
runtime=${XDG_RUNTIME_DIR:-/dev/shm}
receipt="$runtime/kuti-$exchange"
rex_profile="${definitions%/definitions}/rex-server"
workspace_name_pattern='^[a-zA-Z][a-zA-Z0-9-]*$'
workspace_root="$HOME/workspaces/$workspace/$instance"

claim_machine() (
  local data="${definitions%/definitions}" owner_file owner marker directory parent instance_name
  [[ "$workspace" =~ $workspace_name_pattern ]]
  owner_file="$data/machine-workspace"
  mkdir -p -- "$data"
  exec 6>>"$data/machine-workspace.lock"
  flock -x 6

  if [[ -e "$owner_file" || -L "$owner_file" ]]; then
    owner=$(<"$owner_file")
    [[ "$owner" == "$workspace" ]] || reject_machine_owner "$owner"
    return
  fi

  # Identify live instances created before machines recorded their workspace owner.
  for marker in "$HOME/workspaces/"*/*/.kuti; do
    [[ -d "$marker" ]] || continue
    directory=${marker%/.kuti}
    instance_name=${directory##*/}
    parent=${directory%/*}
    owner=${parent##*/}
    [[ "$owner" =~ $workspace_name_pattern && "$instance_name" =~ ^"$owner"-([1-9][0-9]*|[a-fA-F0-9]{16})$ ]] || continue
    [[ "$owner" == "$workspace" ]] || reject_machine_owner "$owner"
  done
  printf '%s\n' "$workspace" > "$owner_file.pending"
  mv -T -- "$owner_file.pending" "$owner_file"
)

reject_machine_owner() {
  printf 'kuti: this machine belongs to workspace %s. Use another machine for %s.\n' "$1" "$workspace" >&2
  return 1
}

workspace_lock() {
  local lock_dir="${definitions%/definitions}/locks"
  mkdir -p -- "$lock_dir"
  exec 8>>"$lock_dir/$instance"
  flock "$@" 8
}

close_rex_instance() {
  local target=$1 rex="$rex_profile/bin/rex" selector=$instance tab_session='' tab_window tab_access
  [[ -x "$rex" ]] || return 0
  unset REX_SERVER REX_BLOCK REX_CLIENT
  rex_group_lock
  run_rex ls --json >/dev/null
  if [[ -r "$target/.kuti/rex-window" ]]; then
    read -r tab_session tab_window tab_access < "$target/.kuti/rex-window"
    [[ "$tab_session" =~ ^session:[a-zA-Z0-9-]+$ && "$tab_window" =~ ^window:[a-zA-Z0-9-]+$ ]]
    if run_rex window inspect -s "$tab_session" "$tab_window" >/dev/null 2>&1; then
      run_rex window close -s "$tab_session" "$tab_window"
    fi
    [[ -r "$target/.kuti/rex-session" ]] || return 0
  fi
  if [[ -r "$target/.kuti/rex-session" ]]; then
    selector=$(<"$target/.kuti/rex-session")
    [[ "$selector" =~ ^session:[a-zA-Z0-9-]+$ ]]
  fi
  [[ "$selector" != "$tab_session" ]] || return 0
  if run_rex session inspect "$selector" >/dev/null 2>&1; then
    run_rex kill "$selector"
  fi
}

rex_group_lock() {
  local lock_dir="${definitions%/definitions}/rex-locks"
  mkdir -p -- "$lock_dir"
  exec 7>>"$lock_dir/$workspace"
  flock -x 7
}

run_rex() {
  # A newly started Rex daemon must not inherit the group lock.
  "$rex" "$@" 7>&-
}

start_goal() {
  local guest_script=$1 supervisor=$2 goal_script=$3
  shift 3
  local run_dir="$workspace_root/.kuti/runs/$exchange"
  local job_exchange="run-$exchange" job_receipt="$runtime/kuti-run-$exchange"

  workspace_lock -s
  [[ -d "$workspace_root" ]]
  exec 7>>"${definitions%/definitions}/locks/$instance.run"
  if ! flock -nx 7; then
    printf 'kuti: %s already has a background run\n' "$instance" >&2
    return 1
  fi
  mkdir -p -- "${run_dir%/*}"
  mkdir -- "$run_dir"
  exec 6>"$run_dir/lock"
  flock -x 6

  # A failed launcher connection can discard its receipt after the job takes ownership.
  if [[ -d "$receipt" ]]; then
    mv -T -- "$receipt" "$job_receipt"
  fi
  if ! setsid -f bash -c "$supervisor" kuti "$run_dir" "$job_receipt" \
    bash -c "$guest_script" kuti open "$workspace" "$version" "$instance" "$job_exchange" \
    bash -c "$goal_script" kuti "$run_dir" "$@" >"$run_dir/output.log" 2>&1 </dev/null; then
    rm -rf -- "$job_receipt"
    return 1
  fi

  for ((attempt = 0; attempt < 120; attempt++)); do
    if [[ -f "$run_dir/started" ]]; then
      printf 'Started %s on %s\n' "$exchange" "$instance"
      printf 'Read output with kuti run %s --logs\n' "$instance"
      return 0
    fi
    [[ ! -f "$run_dir/exit" ]] || break
    sleep 0.1
  done
  printf 'kuti: run %s did not confirm startup. Check kuti run %s --logs %s\n' \
    "$exchange" "$instance" "$exchange" >&2
  return 1
}

show_run() {
  local runs="$workspace_root/.kuti/runs" run_id=$exchange log latest='' run_dir status
  workspace_lock -s
  if [[ -z "$run_id" ]]; then
    for log in "$runs/"*/output.log; do
      if [[ -f "$log" && "$log" -nt "$latest" ]]; then
        latest=$log
      fi
    done
    if [[ -z "$latest" ]]; then
      printf 'kuti: no runs for %s\n' "$instance" >&2
      return 1
    fi
    run_dir=${latest%/*}
    run_id=${run_dir##*/}
  else
    run_dir="$runs/$run_id"
  fi
  if [[ ! -f "$run_dir/output.log" ]]; then
    printf 'kuti: no run %s for %s\n' "$run_id" "$instance" >&2
    return 1
  fi
  if [[ -f "$run_dir/exit" ]]; then
    status=$(<"$run_dir/exit")
    if [[ "$status" == 0 && -f "$run_dir/goal-achieved" ]]; then
      printf '%s / %s achieved the goal\n' "$instance" "$run_id"
    elif [[ "$status" == 0 ]]; then
      printf '%s / %s exited without a recorded goal completion (status 0)\n' "$instance" "$run_id"
    else
      printf '%s / %s exited with status %s\n' "$instance" "$run_id" "$status"
    fi
  elif flock -sn "$run_dir/lock" true; then
    printf '%s / %s was interrupted\n' "$instance" "$run_id"
  else
    printf '%s / %s is running\n' "$instance" "$run_id"
  fi
  cat -- "$run_dir/output.log"
}

open_rex_tab() {
  local runner=$1 access=$2 rex="$rex_profile/bin/rex" jq="$rex_profile/bin/jq"
  local state="$HOME/workspaces/$workspace/$instance/.kuti/rex-window"
  local session window saved_session saved_window saved_access result
  local -a launch=(-- bash -c "$runner" kuti open "$workspace" "$version" "$instance" "$exchange")

  rex_group_lock
  mkdir -p -- "${state%/*}"
  session=$(run_rex ls --json | "$jq" -r --arg workspace "$workspace" '
    [(.sessions // [])[] | select(.label == $workspace)]
    | if length > 1 then error("multiple Rex sessions named " + $workspace) else .[0].session_id // empty end')

  if [[ -n "$session" ]]; then
    if [[ -r "$state" ]]; then
      read -r saved_session saved_window saved_access < "$state"
      if [[ "$saved_session" == "$session" && "$saved_window" =~ ^window:[a-zA-Z0-9-]+$ ]] &&
        run_rex window inspect -s "$session" "$saved_window" >/dev/null 2>&1; then
        if [[ "$saved_access" != "$access" ]]; then
          printf 'kuti: close the %s tab in Rex before opening it with different GitHub access\n' "$instance" >&2
          return 1
        fi
        run_rex focus -s "$session" "$saved_window" >/dev/null
        rm -rf -- "$receipt"
        printf '\nKUTI_REX_TAB=%s %s\n' "$session" "$saved_window"
        return 0
      fi
    fi
    if run_rex session inspect "$session" --json | "$jq" -e --arg instance "$instance" \
      'any((.windows // [])[]; .label == $instance)' >/dev/null; then
      printf 'kuti: a tab named %s already exists in %s. Close or rename it before opening this instance\n' "$instance" "$workspace" >&2
      return 1
    fi
    result=$(run_rex window new "$instance" -s "$session" --shell=none --json "${launch[@]}")
    window=$("$jq" -er '.window_id' <<< "$result")
  else
    result=$(run_rex new "$workspace" --window "$instance" --shell=none --json "${launch[@]}")
    session=$("$jq" -er '.session_id' <<< "$result")
    window=$("$jq" -er '.initial_windows[0].window_id' <<< "$result")
  fi
  [[ "$session" =~ ^session:[a-zA-Z0-9-]+$ && "$window" =~ ^window:[a-zA-Z0-9-]+$ ]]
  printf '%s %s %s\n' "$session" "$window" "$access" > "$state.pending"
  mv -T -- "$state.pending" "$state"
  printf '\nKUTI_REX_TAB=%s %s\n' "$session" "$window"
}

case "$mode" in
  install)
    claim_machine
    mkdir -p -- "$definitions"
    tmp=$(mktemp -d "$definitions/.workspace.XXXXXXXX")
    trap 'rm -rf -- "$tmp"' EXIT
    mkdir -- "$tmp/lib" "$tmp/workspaces"
    while :; do
      IFS= read -r -d '' entry
      [[ -n "$entry" ]] || break
      case "$entry" in
        flake.nix|flake.lock|lib/bootstrap.sh|lib/infisical.sh|lib/system-service.sh|"$workspace_manifest"|"$repositories") ;;
        "workspaces/$workspace-source-"*)
          suffix=${entry#"workspaces/$workspace-source-"}
          if [[ ! "$suffix" =~ ^[a-zA-Z0-9_.-]+$ || "$suffix" == *.nix ]]; then
            printf 'kuti: invalid workspace source path\n' >&2
            exit 1
          fi
          ;;
        *) printf 'kuti: invalid workspace definition path\n' >&2; exit 1 ;;
      esac
      IFS= read -r -d '' contents
      printf '%s' "$contents" > "$tmp/$entry"
    done
    for entry in flake.nix flake.lock lib/bootstrap.sh lib/infisical.sh lib/system-service.sh "$workspace_manifest" "$repositories"; do
      [[ -f "$tmp/$entry" ]]
    done
    if [[ ! -d "$definition" ]]; then
      mv -T -- "$tmp" "$definition" || [[ -d "$definition" ]]
    fi
    ;;
  stage)
    mkdir -m 700 -- "$receipt"
    trap 'rm -rf -- "$receipt"' EXIT
    cat > "$receipt/credentials"
    trap - EXIT
    ;;
  discard)
    rm -rf -- "$receipt"
    ;;
  start-goal)
    start_goal "$@"
    ;;
  run-logs)
    show_run
    ;;
  reserve|cleanup|delete)
    [[ "$workspace" =~ $workspace_name_pattern && "$instance" =~ ^"$workspace"-([1-9][0-9]*|[a-fA-F0-9]{16})$ ]]
    target="$HOME/workspaces/$workspace/$instance"
    if [[ "$mode" == reserve ]]; then
      if [[ "${1-}" == single ]]; then
        mkdir -p -- "${definitions%/definitions}"
        exec 7>>"${definitions%/definitions}/transfer-destination.lock"
        flock -x 7
        for existing in "$HOME/workspaces/"*/*; do
          [[ -d "$existing" ]] || continue
          printf 'kuti: this host already has workspace instance %s\n' "${existing##*/}" >&2
          exit 1
        done
      fi
      mkdir -p -- "${target%/*}"
      if mkdir -- "$target" 2>/dev/null; then
        printf 'reserved\n'
      elif [[ -e "$target" || -L "$target" ]]; then
        printf 'occupied\n'
      else
        printf 'kuti: could not create workspace directory %s\n' "$target" >&2
        exit 1
      fi
    else
      if [[ "$mode" == delete ]]; then
        close_rex_instance "$target"
        if ! workspace_lock -x -w 2; then
          printf 'kuti: close any remaining terminals and commands in %s before retrying\n' "$instance" >&2
          exit 1
        fi
      fi
      if [[ -e "$target" || -L "$target" ]]; then
        rm -r --one-file-system -- "$target"
      fi
    fi
    ;;
  rex)
    nix --extra-experimental-features 'nix-command flakes' --quiet --log-format raw \
      build "path:$definition#kuti-rex" --out-link "$rex_profile" >&2
    mkdir -p -- "$HOME/.local/bin"
    if [[ ! -e "$HOME/.local/bin/rex" && ! -L "$HOME/.local/bin/rex" ]]; then
      ln -s -- "$rex_profile/bin/rex" "$HOME/.local/bin/rex"
    fi
    unset REX_SERVER REX_BLOCK REX_CLIENT
    open_rex_tab "$1" "$2"
    ;;
  bootstrap|open|reconcile|harness)
    if [[ "$mode" == harness ]]; then
      mode=open
    fi
    trap 'rm -rf -- "$receipt"' EXIT
    export KUTI_INSTANCE_ID="$instance"
    export KUTI_WORKSPACE_ROOT="$workspace_root"
    export KUTI_WORKSPACE_DEFINITIONS="$definitions"
    workspace_lock -s
    if [[ "$mode" == open ]]; then
      if [[ ! -d "$KUTI_WORKSPACE_ROOT" ]]; then
        printf 'kuti: workspace directory is missing for %s\n' "$instance" >&2
        exit 1
      fi
    fi
    export KUTI_APP_STATE_DIR="$KUTI_WORKSPACE_ROOT/.kuti/app"
    mkdir -p -- "$KUTI_APP_STATE_DIR"

    if [[ -f "$receipt/credentials" ]]; then
      mkdir -- "$receipt/git" "$receipt/github-refs"
      # Limit Git configuration for the session to credentials provisioned for it.
      git_count=${GIT_CONFIG_COUNT:-0}
      while :; do
        IFS= read -r -d '' kind
        [[ -n "$kind" ]] || break
        IFS= read -r -d '' name
        IFS= read -r -d '' value
        case "$kind" in
          token|token-ref)
            [[ "$name" =~ ^[a-zA-Z0-9-]+$ ]]
            if [[ "$kind" == token ]]; then
              printf '%s\n' "$value" > "$receipt/git/$name"
              helper='!f() { if [ "$1" = get ]; then printf "username=x-access-token\npassword="; cat "$KUTI_SESSION_GIT_TOKENS/'"$name"'"; fi; }; f'
            else
              [[ "$mode" == open && "$value" =~ ^[A-Za-z0-9_.-]+$ ]]
              printf '%s\n' "$value" > "$receipt/github-refs/$name"
              helper='!f() { if [ "$1" = get ]; then token=$(kuti-secret '"$value"') || exit 1; case "$token" in ""|*[!a-zA-Z0-9_]*) exit 1;; esac; printf "username=x-access-token\npassword=%s\n" "$token"; fi; }; f'
            fi
            if [[ "$mode" == open ]]; then
              export KUTI_SESSION_GIT_TOKENS="$receipt/git"
              export "GIT_CONFIG_KEY_$git_count=credential.https://github.com/$name.helper"
              export "GIT_CONFIG_VALUE_$git_count="
              git_count=$((git_count + 1))
              export "GIT_CONFIG_KEY_$git_count=credential.https://github.com/$name.helper"
              export "GIT_CONFIG_VALUE_$git_count=$helper"
              git_count=$((git_count + 1))
              export GIT_CONFIG_COUNT="$git_count"
            fi
            ;;
          identity)
            [[ "$mode" == open && "$name" == infisical ]]
            export KUTI_INFISICAL_CONFIG="$receipt/infisical.json"
            printf '%s' "$value" > "$KUTI_INFISICAL_CONFIG"
            ;;
          env)
            [[ "$mode" == open && "$name" =~ ^[A-Z_][A-Z0-9_]*$ ]]
            export "$name=$value"
            ;;
          *) printf 'kuti: invalid credential payload\n' >&2; exit 1 ;;
        esac
      done < "$receipt/credentials"
      unset value
      rm -- "$receipt/credentials"
      if compgen -G "$receipt/git/*" >/dev/null; then
        export KUTI_GITHUB_TOKEN_DIR="$receipt/git"
      fi
      if compgen -G "$receipt/github-refs/*" >/dev/null; then
        export KUTI_GITHUB_REFERENCE_DIR="$receipt/github-refs"
        refs=("$receipt/github-refs/"*)
        if [[ ${#refs[@]} == 1 ]]; then
          export KUTI_GH_SECRET_REF
          KUTI_GH_SECRET_REF=$(<"${refs[0]}")
        fi
      fi
    fi

    if [[ "$mode" == bootstrap || "$mode" == reconcile ]]; then
      printf '  Preparing tools for %s\n' "$workspace" >&2
    fi
    nix --extra-experimental-features 'nix-command flakes' --quiet --log-format raw \
      run "path:$definition#$workspace" -- "$@"
    ;;
  *) exit 2 ;;
esac
