# Kuti

Kuti is an OrbStack launcher for independent copies of a workspace. It ships as one executable. The Mac needs OrbStack and its `orbctl` command. The OrbStack Linux guest needs Nix. The workspace flake supplies Git, Rex Server, and the tools declared in the workspace definition.

## Define a workspace

Keep workspace definitions in `workspaces/`, which Git ignores, or point `KUTI_WORKSPACES_DIR` at another directory. For a workspace named `example`, create `example.nix` and `example-repositories.json` there.

```nix
# example.nix
pkgs: {
  repositories = builtins.fromJSON (builtins.readFile ./example-repositories.json);
  tools = [ pkgs.claude-code ];
}
```

```json
{
  "Hello-World": "https://github.com/octocat/Hello-World.git"
}
```

## Build and open a workspace

Build with Rust 1.89 or newer. Start OrbStack and use an existing NixOS machine named `nixos`, or pass its actual name with `--machine`.

```sh
cargo build --release --locked
./target/release/kuti create example --count 3 --machine nixos
./target/release/kuti list
./target/release/kuti open <instance-id>
```

Configure GitHub access as described below before creating the private checkouts. `create` prints each ready instance ID and reports failed instances separately. Use `open <instance-id>` to retry a failed bootstrap. `open` starts Claude Code in the selected instance. Run it in your Rex terminal, or use `kuti open <instance-id> -- bash` for a shell. `kuti open <instance-id> -- <command>` forwards the command and its arguments to the guest.

Each instance lives under `~/workspaces/<workspace>/<instance-id>` in the guest. Kuti supplies `KUTI_INSTANCE_ID`, `KUTI_WORKSPACE_ROOT`, and `KUTI_APP_STATE_DIR` to the command, plus a separate `CLAUDE_CONFIG_DIR`. A workspace uses its own checkouts and keeps local edits on reopen. Dev apps can use the instance ID to name per-instance services and state. The instances on one OrbStack guest share its Linux user and network.

Launcher state defaults to `${XDG_STATE_HOME:-$HOME/.local/state}/kuti`. Config defaults to `${XDG_CONFIG_HOME:-$HOME/.config}/kuti/config.json`. Set `KUTI_STATE_DIR` or `KUTI_CONFIG` to override these paths. The default machine is `nixos`, overridden by `orb_machine` in config, `KUTI_ORB_MACHINE`, or `--machine`, in that order.

## Configure development credentials

The launcher resolves secret references before passing values to the guest. With an environment provider, each reference names a variable supplied to Kuti. With Infisical, it names a secret in the configured folder. Configure only the development variables the workspace needs. Claude and the dev app can use the same variables, including an Anthropic credential for first use.

An Infisical configuration can look like this:

```json
{
  "orb_machine": "nixos",
  "secrets": {
    "type": "infisical",
    "url": "https://us.infisical.com",
    "project_id": "YOUR_PROJECT_ID",
    "environment": "dev",
    "secret_path": "/kuti/example"
  },
  "development_secrets": {
    "ANTHROPIC_API_KEY": "ANTHROPIC_API_KEY",
    "DATABASE_URL": "EXAMPLE_DEV_DATABASE_URL"
  },
  "github_app": {
    "client_id": "YOUR_GITHUB_APP_CLIENT_ID",
    "private_key": "GITHUB_APP_PRIVATE_KEY",
    "installations": {
      "example-org": 12345
    }
  }
}
```

Supply the Infisical machine identity's `INFISICAL_CLIENT_ID` and `INFISICAL_CLIENT_SECRET` to the **launcher**. Set GitHub App installation IDs for the owners of private workspace repositories. Bootstrap mints `Contents: read` tokens for the repositories listed in the workspace. `kuti open <instance-id> --write` requests `Contents: write` for Git operations in that shell, if the app installation grants it. Reopen the workspace to obtain a fresh token after expiry.

For an existing token workflow, replace `github_app` with a `github_tokens` map such as `{ "example-org": "EXAMPLE_REPO_TOKEN" }`. For launcher-injected single-token use, set `KUTI_GITHUB_TOKEN`. That token needs access to all private repos that use it. The environment provider is the default when no provider is configured.

Kuti delivers workspace credentials through the guest's runtime directory, using `/dev/shm` if `XDG_RUNTIME_DIR` is unavailable. The signing key and Infisical login stay in the launcher. Git session credentials are temporary, and the local instance records contain only lifecycle metadata.

## Rex

Run `kuti open` from the Rex terminal on your Mac. If you use a native remote Rex connection, the guest flake also exposes `rex-server` for installation into the guest Nix profile. Add `ssh://nixos@orb` in Rex using your OrbStack machine name.
