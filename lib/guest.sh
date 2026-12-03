set -euo pipefail
umask 077

mode=$1 workspace=$2 version=$3 instance=$4 exchange=$5
shift 5
definitions="${XDG_DATA_HOME:-$HOME/.local/share}/kuti/definitions"
definition="$definitions/$workspace-$version"
workspace_manifest="workspaces/$workspace.nix"
repositories="workspaces/$workspace-repositories.json"
runtime=${XDG_RUNTIME_DIR:-/dev/shm}
receipt="$runtime/kuti-$exchange"

case "$mode" in
  install)
    mkdir -p -- "$definitions"
    tmp=$(mktemp -d "$definitions/.workspace.XXXXXXXX")
    trap 'rm -rf -- "$tmp"' EXIT
    mkdir -- "$tmp/lib" "$tmp/workspaces"
    while :; do
      IFS= read -r -d '' entry
      [[ -n "$entry" ]] || break
      case "$entry" in
        flake.nix|flake.lock|lib/bootstrap.sh|"$workspace_manifest"|"$repositories") ;;
        *) printf 'kuti: invalid workspace definition path\n' >&2; exit 1 ;;
      esac
      IFS= read -r -d '' contents
      printf '%s' "$contents" > "$tmp/$entry"
    done
    for entry in flake.nix flake.lock lib/bootstrap.sh "$workspace_manifest" "$repositories"; do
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
  bootstrap|open)
    trap 'rm -rf -- "$receipt"' EXIT
    export KUTI_INSTANCE_ID="$instance"
    export KUTI_WORKSPACE_ROOT="$HOME/workspaces/$workspace/$instance"
    export KUTI_APP_STATE_DIR="$KUTI_WORKSPACE_ROOT/.kuti/app"
    export CLAUDE_CONFIG_DIR="$KUTI_WORKSPACE_ROOT/.kuti/claude"
    mkdir -p -- "$KUTI_APP_STATE_DIR" "$CLAUDE_CONFIG_DIR"

    if [[ -f "$receipt/credentials" ]]; then
      mkdir -- "$receipt/git"
      # Limit Git configuration for the session to credentials provisioned for it.
      git_count=${GIT_CONFIG_COUNT:-0}
      while :; do
        IFS= read -r -d '' kind
        [[ -n "$kind" ]] || break
        IFS= read -r -d '' name
        IFS= read -r -d '' value
        case "$kind" in
          token)
            [[ "$name" =~ ^[a-zA-Z0-9-]+$ ]]
            printf '%s\n' "$value" > "$receipt/git/$name"
            if [[ "$mode" == open ]]; then
              export KUTI_SESSION_GIT_TOKENS="$receipt/git"
              export "GIT_CONFIG_KEY_$git_count=credential.https://github.com/$name.helper"
              export "GIT_CONFIG_VALUE_$git_count="
              git_count=$((git_count + 1))
              export "GIT_CONFIG_KEY_$git_count=credential.https://github.com/$name.helper"
              helper='!f() { if [ "$1" = get ]; then printf "username=x-access-token\npassword="; cat "$KUTI_SESSION_GIT_TOKENS/'"$name"'"; fi; }; f'
              export "GIT_CONFIG_VALUE_$git_count=$helper"
              git_count=$((git_count + 1))
              export GIT_CONFIG_COUNT="$git_count"
            fi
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
    fi

    nix --extra-experimental-features 'nix-command flakes' run "path:$definition#$workspace" -- "$@"
    ;;
  *) exit 2 ;;
esac
