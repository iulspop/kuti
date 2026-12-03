bootstrap_github_token=${KUTI_GITHUB_TOKEN-}
github_token_dir=${KUTI_GITHUB_TOKEN_DIR:-"${XDG_CONFIG_HOME:-$HOME/.config}/kuti/github-tokens"}
unset KUTI_GITHUB_TOKEN KUTI_GITHUB_TOKEN_DIR

workspace_root=${KUTI_WORKSPACE_ROOT:-"$HOME/workspaces/$workspace_name"}
mkdir -p -- "$workspace_root"
cd -- "$workspace_root"
export KUTI_WORKSPACE_ROOT="$PWD"

exec 9>>.kuti-bootstrap.lock
flock -x 9

clone_repository() {
  local origin=$1 destination=$2 owner token token_file credential_helper
  local -a git_options=()

  if [[ "$origin" =~ ^https://github\.com/([a-zA-Z0-9-]+)/[a-zA-Z0-9_.-]+$ ]]; then
    owner=${BASH_REMATCH[1],,}
    token_file="$github_token_dir/$owner"
    token=$bootstrap_github_token
    if [[ -e "$token_file" ]]; then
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
      git "${git_options[@]}" clone -- "$origin" "$destination"; then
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

  GIT_TERMINAL_PROMPT=0 GIT_ASKPASS='' git clone -- "$origin" "$destination"
}

ensure_checkout() (
  local directory=$1 origin=$2 current_origin staging

  if [[ -e "$directory" || -L "$directory" ]]; then
    if [[ -L "$directory" || ! -d "$directory/.git" ]]; then
      printf 'kuti: existing path is not a checkout: %s\n' "$directory" >&2
      return 1
    fi
    current_origin=$(git -C "$directory" config --local --get remote.origin.url) || current_origin=''
    if [[ "$current_origin" != "$origin" ]]; then
      printf 'kuti: existing checkout has a different origin: %s\n' "$directory" >&2
      return 1
    fi
    return 0
  fi

  staging=$(mktemp -d .kuti-clone.XXXXXXXX)
  trap 'rm -rf -- "$staging"' EXIT
  clone_repository "$origin" "$staging/checkout"
  mv -T -- "$staging/checkout" "$directory"
)
