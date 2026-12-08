bootstrap_github_token=${KUTI_GITHUB_TOKEN-}
github_token_dir=${KUTI_GITHUB_TOKEN_DIR:-"${XDG_CONFIG_HOME:-$HOME/.config}/kuti/github-tokens"}
github_reference_dir=${KUTI_GITHUB_REFERENCE_DIR-}
unset KUTI_GITHUB_TOKEN KUTI_GITHUB_TOKEN_DIR KUTI_GITHUB_REFERENCE_DIR

workspace_root=${KUTI_WORKSPACE_ROOT:-"$HOME/workspaces/$workspace_name"}
mkdir -p -- "$workspace_root"
cd -- "$workspace_root"
export KUTI_WORKSPACE_ROOT="$PWD"

exec 9>>.kuti-bootstrap.lock
flock -x 9

checkout_records="$workspace_root/.kuti/repositories"
archive_root="${XDG_DATA_HOME:-$HOME/.local/share}/kuti/archives/${workspace_root##*/}"
mkdir -p -- "$checkout_records"
reconcile_mode=${1-}

remember_checkout() {
  printf '%s\n' "$2" > "$checkout_records/.pending"
  mv -T -- "$checkout_records/.pending" "$checkout_records/$1"
}

is_managed_checkout() {
  local directory=$1 origin=$2 record="$checkout_records/$1"
  [[ -n "$origin" && -f "$record" && "$(<"$record")" == "$origin" ]]
}

adopt_legacy_checkouts() {
  local definitions=${KUTI_WORKSPACE_DEFINITIONS-} manifest directory origin current_origin
  [[ -n "$definitions" && ! -e "$checkout_records/.adopted" ]] || return 0

  # Older instances only recorded their origins in Git and the installed definitions.
  for manifest in "$definitions/$workspace_name-"*/workspaces/"$workspace_name-repositories.json"; do
    [[ -f "$manifest" ]] || continue
    while IFS= read -r -d '' directory && IFS= read -r -d '' origin; do
      [[ "$directory" =~ ^[a-zA-Z0-9_][a-zA-Z0-9_.-]*$ ]] || continue
      [[ ! -e "$checkout_records/$directory" && ! -L "$directory" && -d "$directory/.git" ]] || continue
      current_origin=$(git -C "$directory" config --local --get remote.origin.url) || continue
      if [[ "$current_origin" == "$origin" ]]; then
        remember_checkout "$directory" "$origin"
      fi
    done < <(jq -j 'to_entries[] | .key,"\u0000",.value,"\u0000"' "$manifest")
  done
  touch -- "$checkout_records/.adopted"
}

archive_checkout() {
  local directory=$1 container archive
  mkdir -p -- "$archive_root" || return 1
  container=$(mktemp -d "$archive_root/$directory.XXXXXXXX") || return 1
  archive="$container/$directory"
  if ! mv -T -- "$directory" "$archive"; then
    rmdir -- "$container"
    return 1
  fi
  printf '  Archived %s to %s\n' "$directory" "$archive" >&2
  printf '%s\n' "$archive"
}

reconcile_removed() {
  local -A wanted=()
  local directory record origin
  for directory in "$@"; do
    wanted["$directory"]=1
  done
  for record in "$checkout_records/"*; do
    [[ -f "$record" ]] || continue
    directory=${record##*/}
    [[ "$directory" =~ ^[a-zA-Z0-9_][a-zA-Z0-9_.-]*$ && -z ${wanted[$directory]-} ]] || continue
    if [[ -e "$directory" || -L "$directory" ]]; then
      if [[ -L "$directory" || ! -d "$directory/.git" ]] ||
        ! origin=$(git -C "$directory" config --local --get remote.origin.url) ||
        ! is_managed_checkout "$directory" "$origin"; then
        printf 'kuti: cannot remove %s because its checkout or origin has changed\n' "$directory" >&2
        return 1
      fi
      archive_checkout "$directory" >/dev/null
    fi
    rm -- "$record"
  done
}

adopt_legacy_checkouts

clone_repository() {
  local origin=$1 destination=$2 owner token token_file reference_file credential_helper
  local -a git_options=()
  local -a clone_options=(--quiet --depth 1 --single-branch --no-tags --no-local)

  if [[ "$origin" =~ ^https://github\.com/([a-zA-Z0-9-]+)/[a-zA-Z0-9_.-]+$ ]]; then
    owner=${BASH_REMATCH[1],,}
    token_file="$github_token_dir/$owner"
    token=$bootstrap_github_token
    reference_file="$github_reference_dir/$owner"
    if [[ -n "$github_reference_dir" && -r "$reference_file" ]]; then
      token=$(kuti-secret "$(<"$reference_file")") || return 1
    elif [[ -e "$token_file" ]]; then
      if ! token=$(<"$token_file") || [[ -z "$token" ]]; then
        printf 'kuti: cannot read a GitHub token for %s from %s\n' "$owner" "$token_file" >&2
        return 1
      fi
    fi
    if [[ "$token" == *$'\r'* || "$token" == *$'\n'* ]]; then
      printf 'kuti: GitHub token for %s must be a single line\n' "$owner" >&2
      return 1
    fi

    git_options=(-c credential.helper=)
    if [[ -n "$token" ]]; then
      # Git expands these variables when it invokes the credential helper.
      # shellcheck disable=SC2016
      credential_helper='!f() { [ "$1" != get ] || printf "username=x-access-token\npassword=%s\n" "$KUTI_CLONE_TOKEN"; }; f'
      git_options+=(-c "credential.${origin}.helper=$credential_helper")
    fi
    if ! KUTI_CLONE_TOKEN="$token" GIT_TERMINAL_PROMPT=0 GIT_ASKPASS='' \
      git "${git_options[@]}" clone "${clone_options[@]}" -- "$origin" "$destination"; then
      printf 'kuti: GitHub clone failed for %s.\n' "$origin" >&2
      if [[ -z "$token" ]]; then
        printf 'kuti: no GitHub token was supplied for %s. Configure the launcher credentials or provision %s.\n' "$owner" "$token_file" >&2
      else
        printf 'kuti: a token was supplied for %s. Check its expiration and read access to this repository.\n' "$owner" >&2
      fi
      return 1
    fi
    return 0
  fi

  GIT_TERMINAL_PROMPT=0 GIT_ASKPASS='' git clone "${clone_options[@]}" -- "$origin" "$destination"
}

ensure_checkout() (
  local directory=$1 origin=$2 index=$3 count=$4 current_origin staging archive='' previous_origin=''

  if [[ -e "$directory" || -L "$directory" ]]; then
    if [[ -L "$directory" || ! -d "$directory/.git" ]]; then
      printf 'kuti: existing path is not a checkout: %s\n' "$directory" >&2
      return 1
    fi
    current_origin=$(git -C "$directory" config --local --get remote.origin.url) || current_origin=''
    if [[ "$current_origin" == "$origin" ]]; then
      remember_checkout "$directory" "$origin"
      return 0
    fi
    if [[ "$reconcile_mode" != --reconcile ]] || ! is_managed_checkout "$directory" "$current_origin"; then
      printf 'kuti: existing checkout has a different origin: %s\n' "$directory" >&2
      return 1
    fi
    previous_origin=$current_origin
  fi

  printf '  Cloning %s (%s of %s)\n' "$directory" "$index" "$count" >&2
  staging=$(mktemp -d .kuti-clone.XXXXXXXX)
  trap 'rm -rf -- "$staging"' EXIT
  clone_repository "$origin" "$staging/checkout"
  if [[ -n "$previous_origin" ]]; then
    if [[ -L "$directory" ]] ||
      ! current_origin=$(git -C "$directory" config --local --get remote.origin.url) ||
      [[ "$current_origin" != "$previous_origin" ]]; then
      printf 'kuti: checkout changed during reconciliation: %s\n' "$directory" >&2
      return 1
    fi
    archive=$(archive_checkout "$directory")
  elif [[ -e "$directory" || -L "$directory" ]]; then
    printf 'kuti: checkout path appeared during cloning: %s\n' "$directory" >&2
    return 1
  fi
  if ! mv -T -- "$staging/checkout" "$directory"; then
    if [[ -n "$archive" && ! -e "$directory" && ! -L "$directory" ]]; then
      mv -T -- "$archive" "$directory"
    fi
    return 1
  fi
  remember_checkout "$directory" "$origin"
)
