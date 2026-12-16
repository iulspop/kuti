// A host probe must work even when Nix, workspace setup or credential delivery is broken.
use crate::{
    Result,
    host::{Backend, Input},
    state::Instance,
    workspace::Workspace,
};
use serde::Serialize;
use std::{
    ffi::{OsStr, OsString},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const PROBE: &str = r#"
if grep -q ' /mnt/mac .* - virtiofs mac ' /proc/self/mountinfo; then exit 73; fi
export PATH="$HOME/.nix-profile/bin:$PATH"
command -v nix >/dev/null || echo nix
test "$(df -Pk "$HOME" | awk 'END {print $4}')" -gt 0 || echo disk
if command -v getent >/dev/null; then timeout 4 getent hosts github.com >/dev/null || echo dns; fi
if command -v docker >/dev/null; then
  timeout 4 docker --host unix:///var/run/docker.sock info >/dev/null 2>&1 || echo docker
fi
detail="$1"
shift
for dir in "$@"; do
  test -d "$HOME/$dir" && test -w "$HOME/$dir" || echo "missing:$dir"
  if [[ "$detail" = full ]] && command -v git >/dev/null; then
    for repo in "$HOME/$dir"/*/.git; do
      [[ -e "$repo" ]] || continue
      git -C "${repo%/.git}" rev-parse --verify HEAD >/dev/null 2>&1 || { echo git_checkout; break; }
    done
    git var GIT_COMMITTER_IDENT >/dev/null 2>&1 || echo git_identity_unset
  fi
done
"#;

#[derive(Serialize)]
struct Report {
    instance: String,
    host: String,
    workspace: String,
    definition_sha256: Option<String>,
    healthy: bool,
    harness_ready: bool,
    problems: Vec<String>,
    notes: Vec<String>,
}

// The definition is the one a subsequent open will install. Include the repository
// manifest and all workspace sources. Never emit their contents or a credential.
fn definition(name: &str) -> Option<String> {
    let workspace = Workspace::load(name).ok()?;
    let bytes = serde_json::to_vec(&workspace.files).ok()?;
    let digest = ring::digest::digest(&ring::digest::SHA256, &bytes);
    Some(digest.as_ref().iter().map(|b| format!("{b:02x}")).collect())
}

fn check(cmd: &mut Command, limit: Duration) -> Result<String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    while child.try_wait()?.is_none() {
        if start.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            return Ok("host_timeout".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let output = child.wait_with_output()?;
    Ok(match output.status.code() {
        Some(0) => String::from_utf8(output.stdout)?,
        Some(73) => "isolation".into(),
        _ => "host_unreachable".into(),
    })
}

fn probe(instances: &[Instance], detail: bool) -> Result<String> {
    if instances[0].host.backend == Backend::OrbStack {
        let info = check(
            Command::new("orbctl").args(["info", "--format", "json", &instances[0].host.machine]),
            Duration::from_secs(5),
        )?;
        if matches!(info.as_str(), "host_timeout" | "host_unreachable") {
            return Ok(info);
        }
        let value: serde_json::Value = serde_json::from_str(&info)?;
        if value["record"]["state"] != "running" {
            return Ok("host_stopped".into());
        }
        if value["record"]["config"]["isolated"] != true {
            return Ok("isolation".into());
        }
    }
    let host = instances[0].host.adapter()?;
    let paths: Vec<_> = instances.iter().map(Instance::workspace_path).collect();
    let mut args = vec![
        OsStr::new("bash"),
        OsStr::new("-c"),
        OsStr::new(PROBE),
        OsStr::new("health"),
        OsStr::new(if detail { "full" } else { "brief" }),
    ];
    args.extend(paths.iter().map(OsStr::new));
    check(
        &mut host.command(&args, Input::None)?,
        Duration::from_secs(12),
    )
}

fn problems(output: &str, path: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| match line.strip_prefix("missing:") {
            Some(dir) if dir == path => Some("workspace".into()),
            Some(_) => None,
            None if line.is_empty() => None,
            None => Some(line.to_owned()),
        })
        .collect()
}

pub fn run(mode: &str, args: impl Iterator<Item = OsString>) -> Result<u8> {
    let mut id = None;
    let mut json = false;
    for arg in args {
        match arg.to_str() {
            Some("--json") if !json => json = true,
            Some(value) if !value.starts_with('-') && id.is_none() => id = Some(value.to_owned()),
            _ => return Err("expected one instance and optional --json".into()),
        }
    }
    let store = crate::store()?;
    let instances = if let Some(id) = id {
        let instance = store.get(&id)?;
        if mode == "recover" {
            if instance.status_label() != "ready" {
                return Err("only ready instances can run workspace setup".into());
            }
            // Reuse Kuti's isolation checks and the definition's idempotent setup. Never restart a shared host.
            let command = [OsString::from("true")];
            if crate::launch(&id, Some(false), crate::Launch::Open(&command))? != 0 {
                return Err("workspace setup failed".into());
            }
        }
        vec![instance]
    } else if mode == "health" {
        store
            .list()?
            .into_iter()
            .filter(|i| i.host.backend == Backend::OrbStack)
            .collect()
    } else {
        return Err("specify one workspace instance".into());
    };
    let mut hosts = std::collections::BTreeMap::<String, Vec<Instance>>::new();
    for i in instances {
        hosts.entry(i.host.selector()).or_default().push(i);
    }
    let mut definitions = std::collections::BTreeMap::new();
    let mut reports = Vec::new();
    for (host, group) in hosts {
        let output = if group.iter().any(|i| i.status_label() == "ready") {
            probe(&group, mode != "health").unwrap_or_else(|_| "host_unreachable".into())
        } else {
            String::new()
        };
        for i in group {
            let mut errors = problems(&output, &i.workspace_path());
            if i.status_label() != "ready" {
                errors.push(i.status_label().to_owned());
            }
            // The relay supplies a per-operation Git identity, so an unset default is advisory.
            let mut notes = Vec::new();
            if errors.iter().any(|e| e == "git_identity_unset") {
                errors.retain(|e| e != "git_identity_unset");
                notes.push("git_identity_unset".into());
            }
            let workspace = i.workspace_name().to_owned();
            let definition_sha256 = definitions
                .entry(workspace.clone())
                .or_insert_with(|| definition(&workspace))
                .clone();
            if definition_sha256.is_none() {
                notes.push("definition_unavailable".into());
            }
            reports.push(Report {
                workspace,
                definition_sha256,
                notes,
                harness_ready: crate::harness::cached_ready(&i)?,
                instance: i.id,
                host: host.clone(),
                healthy: errors.is_empty(),
                problems: errors,
            });
        }
    }
    if json {
        println!("{}", serde_json::to_string(&reports)?)
    } else {
        for r in &reports {
            println!(
                "{} {} {} (cached harness ready: {})",
                r.instance,
                r.host,
                if r.healthy {
                    "healthy".to_owned()
                } else {
                    r.problems.join(", ")
                },
                r.harness_ready
            );
            for note in &r.notes {
                println!("  {note}");
            }
        }
    }
    Ok(u8::from(!json && reports.iter().any(|r| !r.healthy)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scopes_host_and_instance_errors() {
        assert_eq!(problems("dns\nmissing:a\n", "b"), vec!["dns"]);
        assert_eq!(problems("missing:a\n", "a"), vec!["workspace"]);
    }
    #[test]
    fn stalled_host_is_bounded() {
        assert_eq!(
            check(Command::new("sleep").arg("10"), Duration::from_millis(5)).unwrap(),
            "host_timeout"
        );
    }
}
