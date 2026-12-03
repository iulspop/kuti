use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);

const ORB: &str = r#"#!/bin/bash
set -eu
[[ "$1" == run && "$2" == -m && "$4" == -w && "$5" == / ]]
[[ -z ${INFISICAL_CLIENT_SECRET+x} && -z ${KUTI_GITHUB_TOKEN+x} ]]
[[ -z ${TEST_GITHUB_SECRET+x} && -z ${TEST_APP_SECRET+x} ]]
export HOME="$TEST_GUEST"
export XDG_DATA_HOME="$HOME/data" XDG_RUNTIME_DIR="$HOME/runtime"
shift 5
exec "$@"
"#;

const NIX: &str = r#"#!/bin/bash
set -eu
[[ "$1" == --extra-experimental-features && "$2" == 'nix-command flakes' && "$3" == run && "$5" == -- ]]
definition=${4#path:}
definition=${definition%#sample-app}
[[ -f "$definition/flake.lock" && -f "$definition/workspaces/sample-app-repositories.json" ]]
[[ -n "$KUTI_INSTANCE_ID" && -d "$KUTI_APP_STATE_DIR" && -d "$CLAUDE_CONFIG_DIR" ]]
[[ "$(cat "$KUTI_GITHUB_TOKEN_DIR/sample-app")" == fixture-github ]]
shift 5
if [[ "$1" == --bootstrap-only ]]; then
  [[ -z ${DATABASE_URL+x} ]]
  if [[ ${TEST_FAIL_FIRST:-} == yes && ! -f "$HOME/failed-once" ]]; then
    touch "$HOME/failed-once"
    exit 42
  fi
fi
cd "$KUTI_WORKSPACE_ROOT"
if [[ ! -f checkout.txt ]]; then
  printf 'initial\n' > checkout.txt
fi
if [[ "$1" != --bootstrap-only ]]; then
  exec "$@"
fi
"#;

const MV: &str = r#"#!/bin/bash
set -eu
[[ "$1" == -T && "$2" == -- ]]
[[ ! -e "$4" ]] || exit 1
exec /bin/mv "$3" "$4"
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
        for (name, source) in [("orbctl", ORB), ("nix", NIX), ("mv", MV)] {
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
            .env("TEST_GUEST", self.root.join("guest"))
            .env("TEST_GITHUB_SECRET", "fixture-github")
            .env("TEST_APP_SECRET", "postgres://fixture-db")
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
fn creates_distinct_instances_and_reopens_with_dev_credentials() {
    let fixture = Fixture::new();
    let created = fixture.run(&["create", "sample-app", "--count", "3"], false);
    let ids: Vec<_> = success(&created).lines().collect();
    assert_eq!(ids.len(), 3);
    assert_ne!(ids[0], ids[1]);
    assert_ne!(ids[1], ids[2]);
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
            "-c",
            r#"
        [[ "$DATABASE_URL" == postgres://fixture-db ]]
        [[ -z ${INFISICAL_CLIENT_SECRET+x} ]]
        [[ "$CLAUDE_CONFIG_DIR" == "$PWD/.kuti/claude" ]]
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
