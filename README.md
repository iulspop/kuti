# Kuti

Kuti launches independent copies of a Nix workspace and moves them between OrbStack and Fly Sprites. Kuti ships as one executable. It uses `orbctl` for local machines and the Fly `sprite` CLI for Sprites. The workspace flake supplies Git, Rex Server, and the tools declared in the workspace definition.

## Define a workspace

Keep workspace definitions in `workspaces/`, which Git ignores, or point `KUTI_WORKSPACES_DIR` at another directory. Workspace names are case-sensitive and carry through to instance IDs and Rex session names. For a workspace named `example`, create `example.nix` and `example-repositories.json` there.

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

Build with Rust 1.89 or newer. Use an existing NixOS machine named `nixos`, or pass its name with `--machine`. To provision a new machine, run `orbctl create --isolated nixos nixos`.

Kuti requires [OrbStack Isolated mode](https://docs.orbstack.dev/machines/isolated). It enables isolation on a stopped machine and checks that OrbStack's default Mac file sharing is absent before installing or opening a workspace. For a running machine without isolation, finish its work, run `orbctl stop <machine>`, then retry the Kuti command. Existing opt-in mounts, SSH agent forwarding, and network settings are managed in OrbStack. By default, isolated guests still have internet access and accept connections from Mac Rex over SSH.

```sh
cargo build --release --locked
./target/release/kuti create example --count 3 --machine nixos
./target/release/kuti list
./target/release/kuti open example-1
```

Configure GitHub access as described below before creating the private checkouts. `create` uses the lowest available positive number for each workspace name, prints each ready instance ID, and reports failed instances separately. Use `open <instance-id>` to retry a failed bootstrap. `open` opens a Rex terminal in the selected workspace. The workspace's Nix `tools` list determines which agents and other tools are available in that terminal. `kuti open <instance-id> -- <command>` forwards the command and its arguments to the guest.

`kuti list` shows each instance's active host and its other recorded hosts, including the assigned Sprite after syncing.

`kuti hosts` shows the status of all local OrbStack machines and the Sprites in the selected organization. Sprites in `warm` or `cold` are idle. The command reads each provider's inventory without connecting to the guests.

## Create Sprite workspaces

Select the Fly organization in the `sprite` CLI, then provision a dedicated Sprite per workspace instance.

```sh
kuti create example --host sprite --count 2
```

Kuti installs Nix and bootstraps each workspace directly on its Sprite. If provisioning or bootstrap fails, `kuti open <instance-id>` retries the assigned Sprite. `--host orbstack:NAME` or `--host sprite:ORGANIZATION/NAME` selects an existing host explicitly.

Open each new instance in Rex with `kuti open <instance-id>` and run `claude auth login` in its workspace shell. Kuti checks the Claude Code supplied by the workspace and uses the same guest login as an interactive session.

```sh
kuti harness status <instance-id> --check
kuti harness status <instance-id> --verify
kuti harness status
```

`--check` reads the login status and reported expiry. `--verify` also makes a short model request and records a successful check as ready. It exits with a nonzero status when verification fails. With neither flag, status reads the last observation for the active host without waking it. Add `--json` to get structured results. Claude Code 2.1.318 and later report an expected end date for applicable logins.

New checkouts start with the latest commit of the repository's default branch. To fetch another branch or expand the default branch's history, run one of these commands inside the checkout.

```sh
git fetch --depth=1 origin my-branch:refs/remotes/origin/my-branch
git fetch --unshallow --tags
```

Run `kuti cleanup` to remove failed instances and their guest directories. Kuti removes each local record after cleanup on its OrbStack machine succeeds.

Run `kuti delete <instance-id>` to close that instance's Rex tab and permanently remove its checkouts, instance app state, and instance record. Exit any commands or shells still running in the workspace if Kuti reports that it is busy. The instance ID becomes available after deletion succeeds.

Run `kuti reconcile <instance-id>` after editing the workspace definition. Kuti clones missing repositories and archives managed checkouts removed or replaced in the definition. It prints the guest path to each archive, including any local edits. Close and reopen the workspace tab to use changes to the configured tools.

A definition can declare static variables in `environment` and an idempotent shell script in `setup`. Kuti runs setup with the workspace tools after the checkouts are ready on create, reconcile, and open. Setup runs one at a time per guest Linux user. Use `kuti-system-service <name> <Nix executable> [args...]` from setup to start a guest service as root where passwordless sudo is available. It uses Sprite Services or systemd on the guest.

A workspace can declare `claude.mcpServers` in its Nix definition. Kuti builds the Claude launcher and MCP configuration from that definition. Use `claude.secrets` to map environment variable names to secret references for the guest identity. For example, `claude.secrets.MY_TOKEN = "MY_TOKEN"` lets a server header reference `${MY_TOKEN}`. Credential-backed MCP is loaded when Claude starts from a development session with a guest identity. Claude commands with their own MCP configuration or `--strict-mcp-config` keep their explicit configuration.

Each instance lives under `~/workspaces/<workspace>/<instance-id>` in the guest. Kuti supplies `KUTI_INSTANCE_ID`, `KUTI_WORKSPACE_ROOT`, and `KUTI_APP_STATE_DIR`. Each instance has its own checkouts and app state. Agent harnesses use their normal config and login for the guest Linux user, so instances on one machine share those settings.

An OrbStack machine is assigned to one workspace, even after its last instance is deleted. Each workspace can have several instances on a machine and can also use several machines. Use `--machine` to select another existing OrbStack machine when creating an instance.

Launcher state defaults to `${XDG_STATE_HOME:-$HOME/.local/state}/kuti`. Config defaults to `${XDG_CONFIG_HOME:-$HOME/.config}/kuti/config.json`. Set `KUTI_STATE_DIR` or `KUTI_CONFIG` to override these paths. Set `"host": { "backend": "orbstack", "machine": "nixos" }` to choose the default host for new instances. The default machine is `nixos`, overridden by the legacy `orb_machine` setting, `host.machine`, `KUTI_ORB_MACHINE`, or `--machine`, in that order. Existing instances use their saved host.

## Sync or move an instance

Sign in with `sprite login` and select the Fly organization you want Kuti to use. Run `kuti sync Pixee-1` to prepare its Sprite and sync the workspace files and Claude history while the instance stays active on OrbStack. Run it again to update the staged copy. If files disappear during a sync, retry after the current edit or build finishes.

Finish any active agent turn, stop commands using the instance, and close its Rex tab before moving it. A move to a staged Sprite verifies the current files and copies any final changes before activating the instance there.

```sh
kuti sync Pixee-1
kuti move Pixee-1 --to sprite
kuti open Pixee-1
# Later, after closing the workspace tab again
kuti move Pixee-1 --to local
```

The first sync or move to `sprite` provisions a dedicated Sprite in the selected organization and installs Nix there. Kuti records that assignment and reuses it on subsequent moves. `local` returns the instance to its last OrbStack machine and leaves the Sprite files available for the next sync. You can name a move destination explicitly with `orbstack:NAME` or `sprite:ORGANIZATION/NAME`.

The instance ID, checkouts, Git index, uncommitted files, app state, and Claude project history move with the instance. Kuti builds the Nix tools for the destination architecture and keeps a recovery copy on the source. Machine-wide harness credentials stay on their original host. Use Claude's normal sign-in the first time you use Claude Code on a new host. Reinstall any project dependencies that were compiled for the previous architecture.

Kuti shows the current phase. Moves that use a compressed archive also show how much has transferred. Repeat a failed sync or move to reuse the data already sent. `kuti move <instance-id> --cancel` restores the source before destination activation begins. On first use of a new Sprite in the Rex desktop app, add the SSH address Kuti reports through **Add Remote Host…** if the app requires manual enrollment.

## Run a goal in the background

Install `claude` through the workspace definition and sign in on its host. Give the goal a completion condition Claude can verify.

```sh
kuti run Pixee-1 'Finish the change, run the relevant tests, and summarize the results.'
kuti run Pixee-1 --logs
```

`run` resumes the latest Claude Code conversation in the instance's root directory. Use `--resume SESSION_ID` before the goal to select a conversation, or `--fresh` to start a new one. Exit an interactive Claude session before resuming it in the background so both processes don't write to the same transcript.

`run` prints the run ID and returns once the guest starts the supervisor. The job uses Claude Code's `/goal` in auto permission mode and the workspace's default development credentials. Each instance can run one background goal at a time, for up to eight hours. Claude's background work can use that full window. `--logs` shows the most recent run, or you can pass a run ID to check an earlier one. Kuti reports the goal as achieved when it finds Claude's completion verdict for that run in the transcript.

You can disconnect Rex after starting the run. On Fly Sprites, Kuti renews a short lease while the job runs and releases it on exit so Fly can suspend the Sprite when its connections are idle. OrbStack machines follow their own lifecycle.

## Configure development credentials

The launcher resolves bootstrap credentials before passing them to the guest. For sessions configured with a guest identity, the guest resolves its own secrets. With an environment provider, each reference names a variable supplied to Kuti. With Infisical, it names a secret in the configured folder. Claude and the dev app can use the same development variables, including an Anthropic credential for first use.

An Infisical configuration can look like this:

```json
{
  "host": { "backend": "orbstack", "machine": "nixos" },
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

For Infisical Universal Auth, supply the machine identity's `INFISICAL_CLIENT_ID` and `INFISICAL_CLIENT_SECRET` to the launcher. To use a signed-in Infisical CLI profile on your Mac, add an `auth` object inside `secrets` with `type` set to `cli` and set `profile` and `org` to the values shown by `infisical profile list`. The CLI session must be active when Kuti opens the workspace.

Set GitHub App installation IDs for the owners of private workspace repositories. Bootstrap mints `Contents: read` tokens for the repositories listed in the workspace. `kuti open <instance-id> --write` requests `Contents: write` for that session, if the app installation grants it. Reopen the workspace to obtain a fresh token after expiry.

For personal access tokens, replace `github_app` with a `github_tokens` map such as `{ "example-org": "EXAMPLE_REPO_TOKEN" }`. Set `github_write_tokens` to `{ "example-org": "EXAMPLE_REPO_WRITE_TOKEN" }` for write-enabled sessions. Bootstrap always uses `github_tokens`. When the session has credentials for one GitHub owner, Kuti also supplies that token to `gh`, unless you configured `GH_TOKEN` in `development_secrets`.

With Infisical, you can add a `guest_identity` object to the Kuti config. Set `client_id` to the development machine identity's Universal Auth client ID and `keychain_service` to the service name of its macOS Keychain item. The Keychain item account must match the client ID. Give the identity read access to a development-only project. Kuti hands its client credential to a session in the guest's runtime directory. Git and `gh` fetch their credentials as needed, and `kuti-secret <name>` reads a secret for the dev app or agent. The default session then uses the write credentials. Use `--read-only` to open with the launcher's read-only token instead. Without a guest identity, the launcher supplies the session token and `--write` opts into write access.

For launcher-injected single-token use, set `KUTI_GITHUB_TOKEN`. That token needs access to all private repos that use it. The environment provider is the default when no provider is configured.

Kuti delivers workspace credentials through the guest's runtime directory, using `/dev/shm` if `XDG_RUNTIME_DIR` is unavailable. The GitHub App signing key and the launcher’s Infisical login stay in the launcher. The local instance records contain only lifecycle metadata.

## Rex

Kuti starts an interactive workspace shell hosted by the guest's Rex server. Instances of the same workspace on the same machine share a session named after the workspace, with one tab per instance. Opening an instance again selects its existing tab. Close the tab before reopening it with different GitHub access. Kuti registers the OrbStack SSH host in Rex and asks the Mac app to show the session. Enable **Remote Control** under **Rex Settings → General → Client Info** to let Kuti connect and select the tab automatically. Set `guest_rex` to `false` to open the shell in the calling terminal. `kuti open <instance-id> -- <command>` runs in the calling terminal and returns the command's exit status.

## Health checks and workspace recovery

Run `kuti health --json` to probe local instances, grouped by OrbStack machine. Stopped machines stay stopped. The probe has a 5-second limit for machine inspection and 12 seconds for guest commands per host. It checks isolation, workspace access, disk, Nix and, when available, DNS and Docker. Only the explicitly selected instance is probed by `kuti doctor Pixee-1 --json`. A probe of a named Sprite can wake it. Doctor also checks Git heads and reports a missing default committer identity as an advisory when Git is available. The login field uses the last harness observation. Run `kuti harness status Pixee-1 --check` for a live authentication check.

Run `kuti recover Pixee-1 --json` to re-enter a ready workspace through its normal read-only launch path, rerun the workspace's idempotent setup, and probe it again. Setup can start services declared by the workspace. This command never requests a shared machine restart or a repository reconciliation.

JSON commands return an array. Check each row's `healthy`, `problems`, `notes`, and `harness_ready` fields. Human-readable diagnostics exit nonzero for unhealthy instances.

For relay placement, compare `host`, `workspace` and `definition_sha256` on fresh reports. The digest covers the workspace definition, repository manifest and ordered source files that the next open will use. It says nothing about the guest's Git state or unpublished edits. If Kuti cannot load those files, the digest is `null` and the notes include `definition_unavailable`. Leave that workspace out of automatic handoffs. Matching digests still require a healthy idle destination on another host, the correct repository and a verified job checkpoint. Kuti diagnostics do not move any work.
