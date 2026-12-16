use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);

const ORB: &str = r#"#!/bin/bash
set -eu
case "$1" in
  list)
    [[ "$#" == 3 && "$2" == --format && "$3" == json ]]
    printf '%s\n' '[{"name":"second","state":"stopped"},{"name":"first","state":"running"}]'
    exit 0
    ;;
  info)
    [[ "$2" == --format && "$3" == json ]]
    isolated=true state=running
    [[ ! -f "$TEST_GUEST/orb-unisolated" ]] || isolated=false
    [[ ! -f "$TEST_GUEST/orb-stopped" ]] || state=stopped
    printf '{"record":{"state":"%s","config":{"isolated":%s}}}\n' "$state" "$isolated"
    exit 0
    ;;
  config)
    [[ "$2" == set && "$3" == machine.nixos-test.isolated && "$4" == true ]]
    [[ -f "$TEST_GUEST/orb-stopped" ]]
    /bin/rm "$TEST_GUEST/orb-unisolated"
    exit 0
    ;;
esac
[[ "$1" == run && "$2" == -m && "$4" == -w && "$5" == / ]]
if [[ "$6" == bash && "$7" == -ec ]]; then
  [[ ! -f "$TEST_GUEST/orb-live-mac-mount" ]] || exit 73
  /bin/rm -f "$TEST_GUEST/orb-stopped"
  exit 0
fi
[[ -z ${INFISICAL_CLIENT_SECRET+x} && -z ${KUTI_GITHUB_TOKEN+x} ]]
[[ -z ${TEST_GITHUB_SECRET+x} && -z ${TEST_GITHUB_WRITE_SECRET+x} && -z ${TEST_APP_SECRET+x} ]]
[[ -z ${GH_TOKEN+x} ]]
case "$3" in
  nixos-second-test|nixos-third-test) TEST_GUEST="$TEST_GUEST-$3" ;;
esac
if [[ "${10}" == cleanup && -f "$TEST_GUEST/cleanup-unavailable" ]]; then
  exit 43
fi
export HOME="$TEST_GUEST"
export XDG_DATA_HOME="$HOME/data" XDG_RUNTIME_DIR="$HOME/runtime"
if [[ "${10}" == harness && -f "$HOME/harness-probe.json" ]]; then
  cat "$HOME/harness-probe.json"
  touch "$HOME/harness-checked"
  exit 0
fi
shift 5
exec "$@"
"#;

const NIX: &str = r#"#!/bin/bash
set -eu
if [[ "$1" == --version ]]; then exit 0; fi
[[ "$1" == --extra-experimental-features && "$2" == 'nix-command flakes' && "$3" == --quiet ]]
[[ "$4" == --log-format && "$5" == raw && "$6" == run && "$8" == -- ]]
definition=${7#path:}
workspace=${definition##*#}
definition=${definition%#*}
[[ -f "$definition/flake.lock" && -f "$definition/workspaces/$workspace-repositories.json" ]]
if [[ -f "$definition/workspaces/$workspace-source-example.py" ]]; then
  cat "$definition/workspaces/$workspace-source-example.py" > "$HOME/installed-source"
fi
[[ -n "$KUTI_INSTANCE_ID" && -d "$KUTI_APP_STATE_DIR" && -z ${CLAUDE_CONFIG_DIR+x} ]]
shift 8
if [[ "$1" == --bootstrap-only || "$1" == --reconcile ]]; then
  [[ -z ${DATABASE_URL+x} && -z ${GH_TOKEN+x} ]]
  [[ "$(cat "$KUTI_GITHUB_TOKEN_DIR/sample-app")" == fixture-github ]]
  if [[ ${TEST_FAIL_FIRST:-} == yes && ! -f "$HOME/failed-once" ]]; then
    touch "$HOME/failed-once"
    exit 42
  fi
fi
cd "$KUTI_WORKSPACE_ROOT"
if [[ ! -f checkout.txt ]]; then
  printf 'initial\n' > checkout.txt
fi
if [[ "$1" != --bootstrap-only && "$1" != --reconcile ]]; then
  exec "$@"
fi
"#;

const SPRITE: &str = r#"#!/bin/bash
set -eu
root="$TEST_GUEST/sprites"
case "$1" in
  list)
    [[ "$2" == --json ]]
    printf '{"org":{"name":"fixture"},"sprites":['
    if [[ "$#" == 6 && -d "$root/$6" ]]; then printf '{"name":"%s"}' "$6"; fi
    printf ']}\n'
    ;;
  create)
    [[ "$2" == -o && "$3" == fixture && "$4" == --skip-console ]]
    mkdir -p "$root"
    if [[ -f "$root/fail-once" ]]; then
      rm -f "$root/fail-once"
      exit 2
    fi
    mkdir "$root/$5" "$root/$5/runtime"
    ;;
  exec)
    [[ "$2" == -o && "$3" == fixture && "$4" == -s && "$6" == --no-port-forward && "$8" == -- ]]
    export HOME="$root/$5"
    [[ -d "$HOME" ]]
    export XDG_DATA_HOME="$HOME/data" XDG_RUNTIME_DIR="$HOME/runtime"
    shift 8
    exec "$@"
    ;;
  *) exit 2 ;;
esac
"#;

const MV: &str = r#"#!/bin/bash
set -eu
[[ "$1" == -T && "$2" == -- ]]
[[ ! -e "$4" ]] || exit 1
exec /bin/mv "$3" "$4"
"#;

const RM: &str = r#"#!/bin/bash
if [[ "${2:-}" == --one-file-system ]]; then
  shift 2
  exec /bin/rm -r "$@"
fi
exec /bin/rm "$@"
"#;

const FLOCK: &str = r#"#!/bin/bash
if [[ "$1" == -x && "${2:-}" == -w && -e "$HOME/workspace-busy" ]]; then
  exit 1
fi
"#;

const REX: &str = r#"#!/bin/bash
set -eu
[[ ! -e /dev/fd/7 ]]
case "$1" in
  ls) [[ "$2" == --json ]] ;;
  session) [[ "$2" == inspect && "$3" == session:test-pixee && ! -e "$HOME/rex-closed" ]] ;;
  kill) [[ "$2" == session:test-pixee ]]; touch "$HOME/rex-closed" ;;
  *) exit 2 ;;
esac
"#;

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "kuti-cli-test-{}-{}",
            std::process::id(),
            NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::create_dir_all(root.join("guest/runtime")).unwrap();
        fs::create_dir_all(root.join("guest-nixos-second-test/runtime")).unwrap();
        fs::create_dir_all(root.join("guest-nixos-third-test/runtime")).unwrap();
        fs::create_dir(root.join("bin")).unwrap();
        fs::create_dir(root.join("workspaces")).unwrap();
        fs::write(
            root.join("workspaces/sample-app.nix"),
            r#"pkgs: {
          repositories = builtins.fromJSON (builtins.readFile ./sample-app-repositories.json);
          tools = [];
        }"#,
        )
        .unwrap();
        fs::write(
            root.join("workspaces/sample-app-repositories.json"),
            r#"{
          "example": "https://github.com/sample-app/example.git"
        }"#,
        )
        .unwrap();
        for (name, source) in [
            ("orbctl", ORB),
            ("nix", NIX),
            ("mv", MV),
            ("rm", RM),
            ("flock", FLOCK),
        ] {
            let path = root.join("bin").join(name);
            fs::write(&path, source).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(
            root.join("config.json"),
            r#"{
              "orb_machine": "nixos-test",
              "secrets": { "type": "environment" },
              "github_tokens": { "sample-app": "TEST_GITHUB_SECRET" },
              "github_write_tokens": { "sample-app": "TEST_GITHUB_WRITE_SECRET" },
              "development_secrets": { "DATABASE_URL": "TEST_APP_SECRET" }
            }"#,
        )
        .unwrap();
        Self { root }
    }

    fn run(&self, args: &[&str], fail_first: bool) -> Output {
        let path = std::env::var_os("PATH").unwrap();
        let path = std::env::join_paths(
            std::iter::once(self.root.join("bin")).chain(std::env::split_paths(&path)),
        )
        .unwrap();
        Command::new(env!("CARGO_BIN_EXE_kuti"))
            .args(args)
            .env("PATH", path)
            .env("KUTI_STATE_DIR", self.root.join("state"))
            .env("KUTI_CONFIG", self.root.join("config.json"))
            .env("KUTI_WORKSPACES_DIR", self.root.join("workspaces"))
            .env_remove("KUTI_ORB_MACHINE")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env("TEST_GUEST", self.root.join("guest"))
            .env("TEST_GITHUB_SECRET", "fixture-github")
            .env("TEST_GITHUB_WRITE_SECRET", "fixture-writer")
            .env("TEST_APP_SECRET", "postgres://fixture-db")
            .env("GH_TOKEN", "launcher-only")
            .env("INFISICAL_CLIENT_SECRET", "launcher-only")
            .env("TEST_FAIL_FIRST", if fail_first { "yes" } else { "no" })
            .output()
            .unwrap()
    }

    fn guest(&self) -> PathBuf {
        self.root.join("guest")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn success(output: &Output) -> &str {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    str::from_utf8(&output.stdout).unwrap()
}

#[test]
fn creates_dedicated_sprite_instances_and_retries_the_saved_host() {
    let fixture = Fixture::new();
    let sprite = fixture.root.join("bin/sprite");
    fs::write(&sprite, SPRITE).unwrap();
    fs::set_permissions(&sprite, fs::Permissions::from_mode(0o700)).unwrap();
    let hosts = fixture.guest().join("sprites");
    fs::create_dir(&hosts).unwrap();
    fs::write(hosts.join("fail-once"), "").unwrap();

    let command = fixture.run(
        &["create", "sample-app", "--host", "sprite", "--count", "2"],
        false,
    );
    assert!(!command.status.success());
    assert_eq!(str::from_utf8(&command.stdout).unwrap(), "sample-app-2\n");
    let listing = fixture.run(&["list"], false);
    let mut rows = success(&listing)
        .lines()
        .skip(1)
        .map(|line| line.split_whitespace().collect::<Vec<_>>());
    let failed = rows.next().unwrap();
    let ready = rows.next().unwrap();
    assert_eq!(&failed[..2], ["sample-app-1", "failed"]);
    assert_eq!(&ready[..2], ["sample-app-2", "ready"]);
    let first = failed[2].strip_prefix("sprite:fixture/").unwrap();
    let second = ready[2].strip_prefix("sprite:fixture/").unwrap();
    assert_ne!(first, second);

    success(&fixture.run(&["open", "sample-app-1", "--", "true"], false));
    for (name, id) in [(first, "sample-app-1"), (second, "sample-app-2")] {
        assert!(
            hosts
                .join(name)
                .join("workspaces/sample-app")
                .join(id)
                .join("checkout.txt")
                .is_file()
        );
    }
}

#[test]
fn harness_status_caches_verification_for_the_active_host_and_checks_expiry() {
    let fixture = Fixture::new();
    success(&fixture.run(&["create", "sample-app"], false));
    let probe = fixture.guest().join("harness-probe.json");
    let marker = fixture.guest().join("harness-checked");
    let status = |flags: &[&str]| {
        let mut command = vec!["harness", "status", "sample-app-1", "--json"];
        command.extend_from_slice(flags);
        fixture.run(&command, false)
    };
    fs::write(
        &probe,
        r#"{"login":"signed_in","auth_method":"claude.ai","verification":"passed"}"#,
    )
    .unwrap();
    let report = status(&["--verify"]);
    let report: serde_json::Value = serde_json::from_str(success(&report)).unwrap();
    assert_eq!(report[0]["ready"], true);
    assert!(marker.exists());
    fs::remove_file(&marker).unwrap();

    let report = status(&[]);
    let report: serde_json::Value = serde_json::from_str(success(&report)).unwrap();
    assert_eq!(report[0]["ready"], true);
    assert!(!marker.exists());

    fs::write(&probe, r#"{"login":"signed_in","expires_at":"2000-01-01T00:00:00Z","expires_epoch":946684800,"verification":"passed"}"#).unwrap();
    let report = status(&["--verify"]);
    assert!(!report.status.success());
    let report: serde_json::Value = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(report[0]["login"], "expired");
    assert_eq!(report[0]["ready"], false);

    let path = fixture
        .root
        .join("state/instances/sample-app-1/instance.json");
    let mut instance: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    instance["backend"] = serde_json::json!("sprite");
    instance["machine"] = serde_json::json!("fixture/new-host");
    fs::write(path, serde_json::to_vec(&instance).unwrap()).unwrap();
    let report = status(&[]);
    let report: serde_json::Value = serde_json::from_str(success(&report)).unwrap();
    assert_eq!(report[0]["login"], "unknown");
    assert_eq!(report[0]["ready"], false);
}

#[test]
fn orbstack_enables_isolation_when_stopped_and_refuses_to_interrupt_a_running_machine() {
    let fixture = Fixture::new();
    let unisolated = fixture.guest().join("orb-unisolated");
    fs::write(&unisolated, "").unwrap();

    let blocked = fixture.run(&["create", "sample-app"], false);
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("orbctl stop nixos-test"));
    assert!(unisolated.exists());
    assert!(!fixture.guest().join("data/kuti").exists());

    fs::write(fixture.guest().join("orb-stopped"), "").unwrap();
    assert_eq!(
        success(&fixture.run(&["create", "sample-app"], false)),
        "sample-app-1\n"
    );
    assert!(!unisolated.exists());

    // Changing the configured setting alone does not remove a live Mac mount.
    fs::write(fixture.guest().join("orb-live-mac-mount"), "").unwrap();
    let blocked = fixture.run(&["open", "sample-app-1", "--", "true"], false);
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("orbctl restart nixos-test"));
}

#[test]
fn existing_instances_use_their_saved_host_after_the_config_changes() {
    let fixture = Fixture::new();
    let config = fixture.root.join("config.json");
    let mut settings: serde_json::Value =
        serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    settings["host"] = serde_json::json!({"backend": "orbstack", "machine": "nixos-second-test"});
    fs::write(&config, serde_json::to_vec(&settings).unwrap()).unwrap();
    success(&fixture.run(&["create", "sample-app"], false));
    let record = fs::read(
        fixture
            .root
            .join("state/instances/sample-app-1/instance.json"),
    )
    .unwrap();
    let record: serde_json::Value = serde_json::from_slice(&record).unwrap();
    assert_eq!(record["backend"], "orbstack");
    assert_eq!(record["machine"], "nixos-second-test");

    settings["host"]["machine"] = serde_json::json!("nixos-third-test");
    fs::write(&config, serde_json::to_vec(&settings).unwrap()).unwrap();
    let result = fixture.run(&["open", "sample-app-1", "--", "pwd"], false);
    assert!(
        success(&result).ends_with("/guest-nixos-second-test/workspaces/sample-app/sample-app-1\n")
    );
}

#[test]
fn hosts_reports_provider_statuses_without_opening_guests() {
    let fixture = Fixture::new();
    let sprite = fixture.root.join("bin/sprite");
    fs::write(
        &sprite,
        r#"#!/bin/bash
set -eu
[[ "$#" == 2 && "$1" == list && "$2" == --json ]]
[[ ! -e "$TEST_GUEST/sprite-unavailable" ]] || exit 1
printf '%s\n' '{"org":{"name":"fixture"},"sprites":[{"name":"c","status":"cold"},{"name":"a","status":"running"},{"name":"b","status":"warm"}]}'
"#,
    )
    .unwrap();
    fs::set_permissions(&sprite, fs::Permissions::from_mode(0o700)).unwrap();

    let output = fixture.run(&["hosts"], false);
    let columns: Vec<_> = success(&output)
        .lines()
        .map(|row| row.split_whitespace().collect::<Vec<_>>())
        .collect();
    assert_eq!(
        columns,
        [
            vec!["HOST", "STATUS"],
            vec!["orbstack:first", "running"],
            vec!["orbstack:second", "stopped"],
            vec!["sprite:fixture/a", "running"],
            vec!["sprite:fixture/b", "warm"],
            vec!["sprite:fixture/c", "cold"],
        ]
    );

    fs::write(fixture.guest().join("sprite-unavailable"), "").unwrap();
    let partial = fixture.run(&["hosts"], false);
    assert!(!partial.status.success());
    assert!(String::from_utf8_lossy(&partial.stdout).contains("orbstack:first"));
    assert!(String::from_utf8_lossy(&partial.stderr).contains("could not list Sprites"));
}

#[test]
fn lists_the_active_host_and_other_hosts_once_per_instance() {
    let fixture = Fixture::new();
    success(&fixture.run(&["create", "sample-app"], false));
    let record = fixture
        .root
        .join("state/instances/sample-app-1/instance.json");
    let mut instance: serde_json::Value =
        serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    instance["local_host"] = serde_json::json!({"backend": "orbstack", "machine": "nixos-test"});
    instance["sprite_host"] = serde_json::json!({"backend": "sprite", "machine": "fixture/mock"});
    instance["staged_sprite"] = serde_json::json!("1d83e637b32ec444");
    fs::write(&record, serde_json::to_vec(&instance).unwrap()).unwrap();
    let output = fixture.run(&["list"], false);
    let mut lines = success(&output).lines();
    let heading = lines.next().unwrap();
    assert!(heading.contains("ACTIVE HOST") && heading.contains("OTHER HOSTS"));
    let row: Vec<_> = lines.next().unwrap().split_whitespace().collect();
    assert_eq!(
        row,
        [
            "sample-app-1",
            "ready",
            "orbstack:nixos-test",
            "sprite:fixture/mock",
            "~/workspaces/sample-app/sample-app-1",
        ]
    );

    instance["transfer"] = serde_json::json!({
        "id": "1d83e637b32ec444",
        "destination": instance["sprite_host"],
    });
    fs::write(&record, serde_json::to_vec(&instance).unwrap()).unwrap();
    let output = fixture.run(&["list"], false);
    assert_eq!(success(&output).matches("sprite:fixture/mock").count(), 1);
}

#[test]
fn creates_distinct_instances_and_reopens_with_dev_credentials() {
    let fixture = Fixture::new();
    let created = fixture.run(&["create", "sample-app", "--count", "3"], false);
    let ids: Vec<_> = success(&created).lines().collect();
    assert_eq!(ids, ["sample-app-1", "sample-app-2", "sample-app-3"]);
    assert_ne!(ids[0], ids[2]);

    let first = fixture.guest().join("workspaces/sample-app").join(ids[0]);
    let checkout = first.join("checkout.txt");
    fs::write(&checkout, "my edit\n").unwrap();
    let result = fixture.run(
        &[
            "open",
            ids[0],
            "--",
            "bash",
            "-ec",
            r#"
        [[ "$DATABASE_URL" == postgres://fixture-db ]]
        [[ "$GH_TOKEN" == fixture-github ]]
        [[ -z ${INFISICAL_CLIENT_SECRET+x} ]]
        [[ -z ${CLAUDE_CONFIG_DIR+x} && "$KUTI_APP_STATE_DIR" == "$PWD/.kuti/app" ]]
        mkdir -p "$HOME/.claude"
        printf 'shared settings\n' > "$HOME/.claude/settings"
        export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0 GIT_ASKPASS=false
        credential=$(printf 'url=https://github.com/sample-app/example.git\n\n' | git credential fill)
        [[ "$credential" == *password=fixture-github* ]]
        if printf 'url=https://github.com/unrelated/private.git\n\n' | git credential fill >/dev/null 2>&1; then
            exit 99
        fi
        cat checkout.txt
    "#,
        ],
        false,
    );
    assert_eq!(success(&result), "my edit\n");
    let second = fixture.run(
        &[
            "open",
            ids[1],
            "--",
            "bash",
            "-ec",
            r#"
        [[ -z ${CLAUDE_CONFIG_DIR+x} && "$KUTI_APP_STATE_DIR" == "$PWD/.kuti/app" ]]
        [[ $(cat "$HOME/.claude/settings") == 'shared settings' ]]
    "#,
        ],
        false,
    );
    success(&second);
    assert_eq!(
        fs::read_to_string(
            fixture
                .guest()
                .join("workspaces/sample-app")
                .join(ids[1])
                .join("checkout.txt")
        )
        .unwrap(),
        "initial\n"
    );
    let listing = fixture.run(&["list"], false);
    for id in ids {
        let row = success(&listing)
            .lines()
            .find(|line| line.starts_with(id))
            .unwrap();
        assert!(row.contains("ready") && row.contains("nixos-test"));
        let state = fixture
            .root
            .join("state/instances")
            .join(id)
            .join("instance.json");
        let contents = fs::read_to_string(state).unwrap();
        assert!(!contents.contains("fixture-github") && !contents.contains("fixture-db"));
    }
    assert_eq!(
        fs::read_dir(fixture.guest().join("runtime"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn write_access_applies_to_the_open_session_and_uses_read_credentials_for_bootstrap() {
    let fixture = Fixture::new();
    let created = fixture.run(&["create", "sample-app"], true);
    assert!(!created.status.success());
    let listing = fixture.run(&["list"], false);
    let id = success(&listing)
        .lines()
        .find(|line| line.contains("failed"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    let opened = fixture.run(
        &[
            "open",
            id,
            "--write",
            "--",
            "bash",
            "-ec",
            r#"
        [[ "$GH_TOKEN" == fixture-writer ]]
        export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0
        credential=$(printf 'url=https://github.com/sample-app/example.git\n\n' | git credential fill)
        [[ "$credential" == *password=fixture-writer* ]]
    "#,
        ],
        false,
    );
    success(&opened);
}

#[test]
fn runs_a_detached_goal_with_workspace_credentials_and_saves_its_exit_status() {
    let fixture = Fixture::new();
    for (name, source) in [
        (
            "setsid",
            "#!/bin/bash\n[[ $1 == -f ]] || exit 1\nshift\n\"$@\" &\n",
        ),
        (
            "timeout",
            "#!/bin/bash\n[[ $1 == -k && $2 == 30s && $3 == 8h ]] || exit 1\nshift 3\nexec \"$@\"\n",
        ),
        (
            "date",
            "#!/bin/bash\nprintf '%s\\n' 2026-12-04T12:00:00.500Z\n",
        ),
        (
            "claude",
            r#"#!/bin/bash
set -eu
[[ "$1" == -p && "$2" == --permission-mode && "$3" == auto ]]
[[ "$4" == --output-format && "$5" == json && "$CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS" == 0 ]]
shift 5
case "$1" in
  --continue) session=latest; shift ;;
  --resume) session=$2; shift 2 ;;
  *) session=fresh ;;
esac
[[ "$1" == '/goal Check tests $(echo bad); then summarize.' && $# == 1 ]]
[[ "$PWD" == "$KUTI_WORKSPACE_ROOT" && "$GH_TOKEN" == fixture-github ]]
[[ "$(cat "$KUTI_SESSION_GIT_TOKENS/sample-app")" == fixture-github ]]
session_id=12345678-1234-1234-1234-123456789abc
project="$HOME/.claude/projects/fixture"
mkdir -p "$project"
cat > "$project/$session_id.jsonl" <<'RECORDS'
{"type":"attachment","timestamp":"2026-12-04T12:00:00.100Z","attachment":{"type":"goal_status","met":false,"sentinel":true,"condition":"Check tests $(echo bad); then summarize."}}
{"type":"attachment","timestamp":"2026-12-04T12:00:00.120Z","attachment":{"type":"goal_status","met":true}}
{"type":"attachment","timestamp":"2026-12-04T12:00:00.600Z","attachment":{"type":"goal_status","met":false,"sentinel":true,"condition":"Check tests $(echo bad); then summarize."}}
RECORDS
case "$session" in
  fixture-session)
    printf '%s\n' '{"type":"attachment","timestamp":"2026-12-04T12:00:01.001Z","attachment":{"type":"goal_status","met":true}}' >> "$project/$session_id.jsonl"
    ;;
  cleared)
    printf '%s\n' '{"type":"attachment","timestamp":"2026-12-04T12:00:01.001Z","attachment":{"type":"goal_status","met":true,"sentinel":true}}' >> "$project/$session_id.jsonl"
    ;;
esac
printf '{"type":"result","is_error":false,"session_id":"%s","result":"Session: %s\\nGoal output"}\n' "$session_id" "$session"
if [[ "$session" == fresh ]]; then exit 7; fi
"#,
        ),
    ] {
        let file = fixture.root.join("bin").join(name);
        fs::write(&file, source).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    }
    success(&fixture.run(&["create", "sample-app"], false));
    let runs = fixture
        .guest()
        .join("workspaces/sample-app/sample-app-1/.kuti/runs");
    let mut run_ids = Vec::new();
    for (options, session, outcome) in [
        (
            [].as_slice(),
            "latest",
            "without a recorded goal completion",
        ),
        (
            ["--resume", "fixture-session"].as_slice(),
            "fixture-session",
            "achieved the goal",
        ),
        (
            ["--resume", "cleared"].as_slice(),
            "cleared",
            "without a recorded goal completion",
        ),
        (["--fresh"].as_slice(), "fresh", "exited with status 7"),
    ] {
        let mut args = vec!["run", "sample-app-1"];
        args.extend_from_slice(options);
        args.push("Check tests $(echo bad); then summarize.");
        let output = fixture.run(&args, false);
        let run_id = success(&output).split_whitespace().nth(1).unwrap();
        for _ in 0..100 {
            if runs.join(run_id).join("exit").is_file() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let logs = fixture.run(&["run", "sample-app-1", "--logs"], false);
        let logs = success(&logs);
        assert!(logs.contains(run_id), "{logs}");
        assert!(logs.contains(outcome), "{logs}");
        assert!(logs.contains("Goal output"), "{logs}");
        assert!(logs.contains(&format!("Session: {session}")), "{logs}");
        assert!(
            !fixture
                .guest()
                .join(format!("runtime/kuti-run-{run_id}"))
                .exists()
        );
        run_ids.push(run_id.to_owned());
    }
    let original = fixture.run(&["run", "sample-app-1", "--logs", &run_ids[0]], false);
    assert!(success(&original).contains("Session: latest"));
}

#[test]
fn a_failed_copy_can_be_retried_independently() {
    let fixture = Fixture::new();
    let created = fixture.run(
        &["create", "sample-app", "--count", "2", "--machine", "other"],
        true,
    );
    assert!(!created.status.success());
    assert_eq!(String::from_utf8_lossy(&created.stdout).lines().count(), 1);
    let listing = fixture.run(&["list"], false);
    let failed = success(&listing)
        .lines()
        .find(|line| line.contains("failed"))
        .unwrap();
    assert!(failed.contains("other"));
    let id = failed.split_whitespace().next().unwrap();
    let retried = fixture.run(&["open", id, "--", "true"], false);
    success(&retried);
    let listing = fixture.run(&["list"], false);
    assert_eq!(
        success(&listing)
            .lines()
            .filter(|line| line.contains("ready"))
            .count(),
        2
    );
    assert!(
        Path::new(&fixture.guest())
            .join("workspaces/sample-app")
            .join(id)
            .is_dir()
    );
}

#[test]
fn cleanup_preserves_ready_instances_and_retries_failed_guest_removals() {
    let fixture = Fixture::new();
    let created = fixture.run(&["create", "sample-app", "--count", "2"], true);
    assert!(!created.status.success());
    let ready = str::from_utf8(&created.stdout).unwrap().trim();
    let listing = fixture.run(&["list"], false);
    let failed = success(&listing)
        .lines()
        .find(|line| line.contains("failed"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    let workspaces = fixture.guest().join("workspaces/sample-app");
    let records = fixture.root.join("state/instances");
    let unavailable = fixture.guest().join("cleanup-unavailable");
    fs::write(&unavailable, "").unwrap();
    assert!(!fixture.run(&["cleanup"], false).status.success());
    assert!(records.join(failed).is_dir() && workspaces.join(failed).is_dir());

    fs::remove_file(unavailable).unwrap();
    let definitions = fixture.root.join("workspaces");
    let offline_definitions = fixture.root.join("offline-workspaces");
    fs::rename(&definitions, &offline_definitions).unwrap();
    assert_eq!(
        success(&fixture.run(&["cleanup"], false)),
        format!("Removed {failed}\n")
    );
    assert!(!records.join(failed).exists() && !workspaces.join(failed).exists());
    assert!(records.join(ready).is_dir() && workspaces.join(ready).join("checkout.txt").is_file());
    assert_eq!(
        success(&fixture.run(&["cleanup"], false)),
        "No failed workspace instances.\n"
    );
    fs::rename(&offline_definitions, &definitions).unwrap();
    assert_eq!(
        success(&fixture.run(&["create", "sample-app"], false)),
        format!("{failed}\n")
    );
}

#[test]
fn numbering_skips_an_existing_guest_directory_and_keeps_legacy_ids_usable() {
    let fixture = Fixture::new();
    let occupied = fixture.guest().join("workspaces/sample-app/sample-app-1");
    fs::create_dir_all(&occupied).unwrap();
    fs::write(occupied.join("user-file"), "existing work").unwrap();
    let legacy = "sample-app-2d11850fee4301cf";
    fs::create_dir_all(fixture.guest().join("workspaces/sample-app").join(legacy)).unwrap();
    let legacy_record = fixture.root.join("state/instances").join(legacy);
    fs::create_dir_all(&legacy_record).unwrap();
    fs::write(
        legacy_record.join("instance.json"),
        format!(r#"{{"id":"{legacy}","machine":"nixos-test","status":"ready"}}"#),
    )
    .unwrap();

    assert_eq!(
        success(&fixture.run(&["create", "sample-app"], false)),
        "sample-app-2\n"
    );
    assert_eq!(
        fs::read_to_string(occupied.join("user-file")).unwrap(),
        "existing work"
    );
    assert!(success(&fixture.run(&["list"], false)).contains(legacy));
    success(&fixture.run(&["open", legacy, "--", "true"], false));
}

#[test]
fn delete_closes_rex_and_releases_the_instance_id_after_the_workspace_is_idle() {
    let fixture = Fixture::new();
    success(&fixture.run(&["create", "sample-app", "--count", "2"], false));
    let rex = fixture.guest().join("data/kuti/rex-server/bin/rex");
    fs::create_dir_all(rex.parent().unwrap()).unwrap();
    fs::write(&rex, REX).unwrap();
    fs::set_permissions(&rex, fs::Permissions::from_mode(0o700)).unwrap();
    let workspaces = fixture.guest().join("workspaces/sample-app");
    let target = workspaces.join("sample-app-1");
    fs::write(target.join(".kuti/rex-session"), "session:test-pixee\n").unwrap();
    let busy = fixture.guest().join("workspace-busy");
    fs::write(&busy, "").unwrap();

    assert!(
        !fixture
            .run(&["delete", "sample-app-1"], false)
            .status
            .success()
    );
    assert!(fixture.guest().join("rex-closed").exists());
    assert!(target.join("checkout.txt").is_file());
    assert!(success(&fixture.run(&["list"], false)).contains("deleting"));
    assert!(
        !fixture
            .run(&["open", "sample-app-1", "--", "true"], false)
            .status
            .success()
    );

    fs::remove_file(busy).unwrap();
    let deleted = fixture.run(&["delete", "sample-app-1"], false);
    assert_eq!(success(&deleted), "Removed sample-app-1\n");
    assert!(deleted.stderr.is_empty());
    assert!(!target.exists());
    assert!(workspaces.join("sample-app-2/checkout.txt").is_file());
    assert_eq!(
        success(&fixture.run(&["create", "sample-app"], false)),
        "sample-app-1\n"
    );
}

#[test]
fn each_machine_is_assigned_to_one_workspace_even_after_deletion() {
    let fixture = Fixture::new();
    let definitions = fixture.root.join("workspaces");
    fs::write(
        definitions.join("other-app.nix"),
        r#"pkgs: {
        repositories = builtins.fromJSON (builtins.readFile ./other-app-repositories.json);
        tools = [];
    }"#,
    )
    .unwrap();
    fs::copy(
        definitions.join("sample-app-repositories.json"),
        definitions.join("other-app-repositories.json"),
    )
    .unwrap();

    assert_eq!(
        success(&fixture.run(&["create", "sample-app", "--count", "2"], false)),
        "sample-app-1\nsample-app-2\n"
    );
    assert_eq!(
        success(&fixture.run(
            &["create", "sample-app", "--machine", "nixos-second-test"],
            false
        )),
        "sample-app-3\n"
    );
    let conflict = fixture.run(&["create", "other-app"], false);
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("belongs to workspace sample-app"));

    success(&fixture.run(&["delete", "sample-app-1"], false));
    success(&fixture.run(&["delete", "sample-app-2"], false));
    let conflict = fixture.run(&["create", "other-app"], false);
    assert!(!conflict.status.success());
    assert!(
        String::from_utf8_lossy(&conflict.stderr)
            .contains("this machine belongs to workspace sample-app")
    );
    assert_eq!(
        success(&fixture.run(
            &["create", "other-app", "--machine", "nixos-third-test"],
            false
        )),
        "other-app-1\n"
    );
}

#[test]
fn packages_optional_workspace_source_files() {
    let fixture = Fixture::new();
    fs::write(
        fixture.root.join("workspaces/sample-app-source-example.py"),
        "print('workspace tool')\n",
    )
    .unwrap();
    success(&fixture.run(&["create", "sample-app"], false));
    assert_eq!(
        fs::read_to_string(fixture.root.join("guest/installed-source")).unwrap(),
        "print('workspace tool')\n"
    );
}

#[test]
fn workspace_names_and_instance_ids_are_case_sensitive() {
    let fixture = Fixture::new();
    assert_eq!(
        success(&fixture.run(&["create", "sample-app"], false)),
        "sample-app-1\n"
    );

    let definitions = fixture.root.join("workspaces");
    for suffix in [".nix", "-repositories.json"] {
        let original = definitions.join(format!("sample-app{suffix}"));
        let temporary = definitions.join(format!("rename{suffix}"));
        fs::rename(original, &temporary).unwrap();
        fs::rename(temporary, definitions.join(format!("Sample-App{suffix}"))).unwrap();
    }
    let incorrect_case = fixture.run(&["create", "sample-app"], false);
    assert!(!incorrect_case.status.success());
    assert!(String::from_utf8_lossy(&incorrect_case.stderr).contains("exact casing"));

    assert_eq!(
        success(&fixture.run(
            &["create", "Sample-App", "--machine", "nixos-second-test"],
            false
        )),
        "Sample-App-1\n"
    );
    let list = fixture.run(&["list"], false);
    assert!(
        success(&list)
            .lines()
            .any(|line| line.starts_with("sample-app-1"))
    );
    assert!(
        success(&list)
            .lines()
            .any(|line| line.starts_with("Sample-App-1"))
    );
    assert!(
        !fixture
            .run(&["open", "SAMPLE-APP-1", "--", "true"], false)
            .status
            .success()
    );
    success(&fixture.run(&["open", "Sample-App-1", "--", "true"], false));
    success(&fixture.run(&["delete", "Sample-App-1"], false));
    assert!(
        success(&fixture.run(&["list"], false))
            .lines()
            .any(|line| line.starts_with("sample-app-1"))
    );
}

#[test]
fn diagnostics_leave_stopped_and_unisolated_hosts_alone() {
    let fixture = Fixture::new();
    success(&fixture.run(&["create", "sample-app"], false));
    let stopped = fixture.guest().join("orb-stopped");
    fs::write(&stopped, "").unwrap();
    let parse = |args: &[&str]| -> serde_json::Value {
        serde_json::from_str(success(&fixture.run(args, false))).unwrap()
    };
    let fleet = parse(&["health", "--json"]);
    assert_eq!(fleet[0]["instance"], "sample-app-1");
    assert_eq!(fleet[0]["problems"][0], "host_stopped");
    assert_eq!(fleet[0]["workspace"], "sample-app");
    let signature = fleet[0]["definition_sha256"].as_str().unwrap();
    assert_eq!(signature.len(), 64);
    assert_eq!(
        parse(&["health", "--json"])[0]["definition_sha256"],
        signature
    );
    fs::write(fixture.root.join("workspaces/sample-app-source-init"), "v2").unwrap();
    let changed = parse(&["health", "--json"]);
    assert_ne!(changed[0]["definition_sha256"], signature);
    assert!(!changed.to_string().contains("fixture-writer"));
    fs::remove_file(fixture.root.join("workspaces/sample-app.nix")).unwrap();
    let missing = parse(&["health", "--json"]);
    assert!(missing[0]["definition_sha256"].is_null());
    assert_eq!(missing[0]["notes"][0], "definition_unavailable");
    assert!(stopped.exists());
    fs::remove_file(stopped).unwrap();
    let unisolated = fixture.guest().join("orb-unisolated");
    fs::write(&unisolated, "").unwrap();
    let report = parse(&["doctor", "sample-app-1", "--json"]);
    assert_eq!(report[0]["problems"][0], "isolation");
    assert!(unisolated.exists());
    assert!(
        !fixture
            .run(&["recover", "sample-app-1"], false)
            .status
            .success()
    );
    assert!(!fixture.run(&["recover"], false).status.success());
}
