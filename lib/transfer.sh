set -euo pipefail
shopt -s nullglob
umask 077

action=$1 workspace=$2 instance=$3 ticket=$4 version=$5 capacity=$6
[[ "$workspace" =~ ^[A-Za-z][A-Za-z0-9-]*$ && "$instance" =~ ^"$workspace"-([1-9][0-9]*|[a-fA-F0-9]{16})$ ]]
[[ "$ticket" =~ ^[0-9a-f]{16}$ ]]
data="${XDG_DATA_HOME:-$HOME/.local/share}/kuti"
target="$HOME/workspaces/$workspace/$instance"
transfer="$data/transfers/$instance-$ticket"
source="$transfer/source"
incoming="$transfer/incoming"
replica="$transfer/replica"
rsync="$transfer/rsync/bin/rsync"
claude="${CLAUDE_CONFIG_DIR:-$HOME/.claude}"
archive="$transfer/archive.tar.gz"
chunks="$transfer/chunks"

fail() {
  printf 'kuti: %s\n' "$*" >&2
  exit 1
}

project_key() {
  local LC_ALL=C
  printf '%s' "${1//[^a-zA-Z0-9]/-}"
}

lock_instance() {
  mkdir -p -- "$data/locks"
  exec 8>>"$data/locks/$instance"
  flock -n -x 8 || fail "close the $instance terminals and stop its running commands before retrying the move"
}

lock_destination() {
  mkdir -p -- "$data"
  exec 7>>"$data/transfer-destination.lock"
  flock -x 7
}

check_destination() {
  local other
  if [[ -d "$target" && -f "$target/.kuti/transfer-id" && "$(<"$target/.kuti/transfer-id")" == "$ticket" ]]; then
    printf 'published\n'
    return
  fi
  [[ ! -e "$target" && ! -L "$target" ]] || fail "the destination already has $instance"
  if [[ "$capacity" == single ]]; then
    for other in "$HOME/workspaces/"*/*; do
      [[ ! -d "$other/.kuti" ]] || fail "the destination Sprite already has ${other##*/}; use an empty Sprite"
    done
  fi
  if [[ -d "$incoming" ]]; then
    printf 'received\n'
  else
    printf 'empty\n'
  fi
}

check_source() {
  local process cwd
  lock_instance
  [[ ! -d "$source/workspace" ]] || return 0
  [[ -d "$target" && ! -L "$target" ]] || fail "missing source workspace $instance"
  for process in /proc/[0-9]*/cwd; do
    cwd=$(readlink -- "$process") || continue
    [[ "$cwd" != "$target" && "$cwd" != "$target/"* ]] ||
      fail "exit the process still using $instance before retrying the move"
  done
}

collect_claude() {
  local directory=$1 operation=$2 project key transcript id
  mkdir -p -- "$directory/claude-projects" "$directory/claude-history"
  key=$(project_key "$target")
  for project in "$claude/projects/$key" "$claude/projects/$key-"*; do
    [[ -d "$project" && ! -L "$project" ]] || continue
    if [[ "$operation" == move ]]; then
      mv -T --no-clobber -- "$project" "$directory/claude-projects/${project##*/}"
      [[ ! -d "$project" ]] || fail "could not archive Claude project ${project##*/}"
    else
      cp -a --reflink=auto -- "$project" "$directory/claude-projects/"
    fi
  done
  for transcript in "$directory/claude-projects/"*/*.jsonl; do
    id=${transcript##*/}
    id=${id%.jsonl}
    [[ "$id" =~ ^[a-fA-F0-9-]{36}$ && -d "$claude/file-history/$id" && ! -L "$claude/file-history/$id" ]] || continue
    if [[ "$operation" == move ]]; then
      mv -T --no-clobber -- "$claude/file-history/$id" "$directory/claude-history/$id"
      [[ ! -d "$claude/file-history/$id" ]] || fail "could not archive Claude file history $id"
    else
      [[ -d "$directory/claude-history/$id" ]] ||
        cp -a --reflink=auto -- "$claude/file-history/$id" "$directory/claude-history/"
    fi
  done
}

capture_source() {
  check_source
  if [[ ! -d "$source/workspace" ]]; then
    mkdir -p -- "$source"
    printf '%s\n' "$target" > "$source/source-path"
    mv -T -- "$target" "$source/workspace"
  fi
  collect_claude "$source" move
}

pack_source() {
  capture_source
  if [[ ! -f "$archive" ]]; then
    tar -C "$source" --exclude=workspace/.kuti/rex-window --exclude=workspace/.kuti/rex-session \
      -czpf "$archive.pending" -- workspace source-path claude-projects claude-history
    mv -T -- "$archive.pending" "$archive"
  fi
  local digest
  digest=$(sha256sum -- "$archive")
  printf '%s %s\n' "$(stat -c %s -- "$archive")" "${digest%% *}"
}

send_replica() (
  local staging transport
  local -a verification=()
  if [[ "$1" == frozen ]]; then
    lock_instance
    [[ -d "$source/workspace" ]] || fail "missing frozen workspace $instance"
    staging=$source
    verification=(--checksum)
  else
    exec 8>>"$data/locks/$instance"
    flock -n -s 8 || fail "$instance is busy; retry the sync"
    [[ -d "$target" && ! -L "$target" ]] || fail "missing source workspace $instance"
    staging=$(mktemp -d "$transfer/send.XXXXXXXX")
    trap 'rm -rf -- "$staging"' EXIT
    ln -s -- "$target" "$staging/workspace"
    printf '%s\n' "$target" > "$staging/source-path"
    collect_claude "$staging" copy
  fi

  # The launcher forwards the remote shell's arguments and protocol to the other guest.
  transport=$(mktemp "$transfer/relay.XXXXXXXX")
  trap 'rm -f -- "$transport"; [[ "$staging" == "$source" ]] || rm -rf -- "$staging"' EXIT
  cat > "$transport" <<'RELAY'
shift
printf '%s\0' "$@" '' >&4
cat <&3 &
reader=$!
# Give each direction its own pipe and exit when either peer closes it.
cat <&0 >&4 &
writer=$!
exec 1>&-
wait -n "$reader" "$writer"
status=$?
kill "$reader" "$writer" 2>/dev/null || true
wait "$reader" "$writer" 2>/dev/null || true
exit "$status"
RELAY
  # The shell script is addressed relative to the working directory to avoid quoting its path.
  exec 3<&0 4>&1
  cd -- "$transfer"
  LC_ALL=C "$rsync" -rlptH --relative --delete --delete-excluded --modify-window=-1 --compress \
    --partial-dir=.kuti-rsync-partial --timeout=120 "${verification[@]}" \
    --info=progress2 --stats --no-human-readable \
    --exclude=/workspace/.kuti/rex-window --exclude=/workspace/.kuti/rex-session \
    --rsh="bash ${transport##*/}" \
    "$staging/./workspace/" "$staging/./source-path" "$staging/./claude-projects/" "$staging/./claude-history/" \
    replica:. >&2
)

receive_replica() {
  lock_destination
  [[ "$(check_destination)" == empty ]] || fail "this Sprite copy is already being activated"
  if [[ ! -d "$replica" && -d "$source/workspace" ]]; then
    mv -T -- "$source" "$replica"
  fi
  mkdir -p -- "$replica"
  cd -- "$replica"
  "$rsync" "$@"
}

cancel_source() {
  local project history
  lock_instance
  [[ -d "$source/workspace" ]] || return 0
  [[ ! -e "$target" && ! -L "$target" ]] || fail "source workspace path is occupied"
  for project in "$source/claude-projects/"*; do
    mv -T --no-clobber -- "$project" "$claude/projects/${project##*/}"
    [[ ! -e "$project" ]] || fail "Claude project ${project##*/} already exists on the source"
  done
  for history in "$source/claude-history/"*; do
    mv -T --no-clobber -- "$history" "$claude/file-history/${history##*/}"
    [[ ! -e "$history" ]] || fail "Claude file history ${history##*/} already exists on the source"
  done
  mv -T -- "$source/workspace" "$target"
}

rebase_git_links() {
  local old_root=$1 file content prefix path
  while IFS= read -r -d '' file; do
    IFS= read -r content < "$file" || continue
    prefix=
    if [[ "${file##*/}" == .git ]]; then
      [[ "$content" == 'gitdir: '* ]] || continue
      prefix='gitdir: '
    fi
    path=${content#"$prefix"}
    if [[ "$path" == "$old_root/"* ]]; then
      printf '%s%s%s\n' "$prefix" "$target" "${path#"$old_root"}" > "$file"
    fi
  done < <(find "$incoming/workspace" -type f \( -name .git -o -path '*/.git/worktrees/*/gitdir' \) -print0)
}

restore_destination() {
  local old_root old_key new_key project directory name transcript jq_bin="$transfer/tools/bin/jq"
  mkdir -p -- "$data" "$claude/projects" "$claude/file-history" "${target%/*}"
  lock_destination
  lock_instance
  local destination_state
  destination_state=$(check_destination)
  [[ "$destination_state" != published ]] || return 0
  if [[ "${1-}" == replica && ! -d "$incoming" ]]; then
    [[ -d "$replica/workspace" && -f "$replica/source-path" && -d "$replica/claude-projects" && -d "$replica/claude-history" ]] ||
      fail "missing verified Sprite copy for $instance"
    mv -T -- "$replica" "$incoming"
  fi
  [[ -d "$incoming/workspace" ]] || fail "missing verified transfer for $instance"

  old_root=$(<"$incoming/source-path")
  old_key=$(project_key "$old_root")
  new_key=$(project_key "$target")
  if [[ "$old_root" != "$target" ]]; then
    rebase_git_links "$old_root"
  fi
  for project in "$incoming/claude-projects/"*; do
    name=${project##*/}
    [[ "$name" == "$old_key" || "$name" == "$old_key-"* ]] || fail "unexpected Claude project in transfer"
    directory="$claude/projects/$new_key${name#"$old_key"}"
    [[ ! -e "$directory" && ! -L "$directory" ]] || fail "Claude project already exists at $directory"
  done
  for directory in "$incoming/claude-history/"*; do
    name=${directory##*/}
    [[ ! -e "$claude/file-history/$name" && ! -L "$claude/file-history/$name" ]] || fail "Claude file history already exists for $name"
  done

  for project in "$incoming/claude-projects/"*; do
    name=${project##*/}
    if [[ "$old_root" != "$target" ]]; then
      for transcript in "$project/"*.jsonl; do
        "$jq_bin" -c --arg old "$old_root" --arg new "$target" '
          if (.cwd | type) != "string" then .
          elif .cwd == $old or (.cwd | startswith($old + "/")) then .cwd |= $new + ltrimstr($old)
          else . end' "$transcript" > "$transcript.kuti-pending"
        mv -T -- "$transcript.kuti-pending" "$transcript"
      done
    fi
    mv -T -- "$project" "$claude/projects/$new_key${name#"$old_key"}"
  done
  for directory in "$incoming/claude-history/"*; do
    mv -T -- "$directory" "$claude/file-history/${directory##*/}"
  done
  mkdir -p -- "$incoming/workspace/.kuti"
  printf '%s\n' "$ticket" > "$incoming/workspace/.kuti/transfer-id"
  mv -T -- "$incoming/workspace" "$target"
}

case "$action" in
  preflight)
    result=$(check_destination)
    if [[ "$result" == empty && -d "$incoming" ]]; then
      result=received
    fi
    printf '%s\n' "$result"
    ;;
  build)
    mkdir -p -- "$transfer"
    nix --extra-experimental-features 'nix-command flakes' --quiet --log-format raw build \
      --no-link "path:$data/definitions/$workspace-$version#$workspace" >&2
    nix --extra-experimental-features 'nix-command flakes' --quiet --log-format raw build \
      --out-link "$transfer/tools" "path:$data/definitions/$workspace-$version#kuti-rex" >&2
    ;;
  pack) pack_source ;;
  capture) capture_source ;;
  check-source) check_source ;;
  cancel-source) cancel_source ;;
  sync-tools)
    mkdir -p -- "$transfer" "$data/locks"
    nix --extra-experimental-features 'nix-command flakes' --quiet --log-format raw build \
      --out-link "$transfer/rsync" "path:$data/definitions/$workspace-$version#kuti-rsync" >&2
    ;;
  sync-send) send_replica "$7" ;;
  sync-receive) receive_replica "${@:7}" ;;
  remove-replica)
    lock_destination
    rm -rf -- "$replica"
    rm -f -- "$transfer/rsync" "$transfer/tools"
    ;;
  read-chunk)
    [[ "$7" =~ ^[0-9]{8}$ ]]
    dd if="$archive" bs=8M skip="$((10#$7))" count=1 status=none
    ;;
  received-chunks)
    parts=("$chunks/"[0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9])
    printf '%s\n' "${#parts[@]}"
    ;;
  write-chunk)
    [[ "$7" =~ ^[0-9]{8}$ && "$8" =~ ^[0-9a-f]{64}$ ]]
    mkdir -p -- "$chunks"
    chunk=$(mktemp "$chunks/.pending.XXXXXXXX")
    trap 'rm -f -- "$chunk"' EXIT
    cat > "$chunk"
    digest=$(sha256sum -- "$chunk")
    [[ "${digest%% *}" == "$8" ]] || fail "received an incomplete or corrupt transfer batch"
    mv -T -- "$chunk" "$chunks/$7"
    ;;
  unpack)
    [[ "$7" =~ ^[0-9a-f]{64}$ ]]
    parts=("$chunks/"[0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9])
    (( ${#parts[@]} > 0 ))
    digest=$(cat -- "${parts[@]}" | sha256sum)
    if [[ "${digest%% *}" != "$7" ]]; then
      rm -- "${parts[@]}"
      fail "archive verification failed. Retry the move to upload a fresh copy"
    fi
    mkdir -p -- "$transfer"
    pending=$(mktemp -d "$transfer/receive.XXXXXXXX")
    trap 'rm -rf -- "$pending"' EXIT
    cat -- "${parts[@]}" | tar --no-same-owner -xzpf - -C "$pending"
    [[ -d "$pending/workspace" && -f "$pending/source-path" && -d "$pending/claude-projects" && -d "$pending/claude-history" ]]
    mv -T -- "$pending" "$incoming"
    rm -- "${parts[@]}"
    ;;
  publish) restore_destination ;;
  publish-replica) restore_destination replica ;;
  *) exit 2 ;;
esac
