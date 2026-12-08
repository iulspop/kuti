if (( $# < 2 )) || [[ ! "$1" =~ ^[a-z0-9][a-z0-9-]*$ || "$2" != /nix/store/*/bin/* ]]; then
  printf 'Usage: kuti-system-service <name> <Nix executable> [args...]\n' >&2
  exit 1
fi

name="${KUTI_SERVICE_PREFIX:?Run from a workspace setup hook}-$1"
shift
sudo=$(command -v sudo)
package=${1#/nix/store/}
package="/nix/store/${package%%/*}"
roots="${XDG_DATA_HOME:-$HOME/.local/share}/kuti/service-roots"
mkdir -p -- "$roots"
nix --extra-experimental-features nix-command build --out-link "$roots/${package##*/}" "$package"

if command -v sprite-env >/dev/null; then
  if sprite-env services get "$name" >/dev/null 2>&1; then
    sprite-env services start "$name" >/dev/null
    exit
  fi
  for arg in "$@"; do
    if [[ "$arg" == *,* ]]; then
      printf 'kuti: Sprite service arguments cannot contain commas\n' >&2
      exit 1
    fi
  done
  IFS=,
  sprite-env services create "$name" --cmd "$sudo" --args "-n,--,$*" --no-stream >/dev/null
elif [[ -d /run/systemd/system ]]; then
  if ! systemctl is-active --quiet "$name.service"; then
    "$sudo" -n systemd-run --quiet --collect --unit "$name" --property Restart=on-failure -- "$@"
  fi
else
  printf 'kuti: %s needs Sprite Services or systemd on the workspace machine\n' "$name" >&2
  exit 1
fi
