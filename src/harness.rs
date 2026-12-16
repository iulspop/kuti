use crate::credentials::Config;
use crate::guest::Guest;
use crate::host::HostTarget;
use crate::process;
use crate::state::{Instance, Status, Store};
use crate::sync_progress::format_duration;
use crate::workspace::Workspace;
use crate::{Result, ensure_not_moving};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const USAGE: &str = "usage: kuti harness status [<instance-id>] [--check | --verify] [--json]";

#[derive(Clone, Copy, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Login {
    #[default]
    Unknown,
    Unavailable,
    SignInRequired,
    SignedIn,
    Expired,
}

impl Login {
    fn label(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Unavailable => "unavailable",
            Self::SignInRequired => "sign-in required",
            Self::SignedIn => "signed in",
            Self::Expired => "expired",
        }
    }
}

#[derive(Clone, Copy, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Verification {
    #[default]
    Unchecked,
    Passed,
    Failed,
}

#[derive(Default, Deserialize, Serialize)]
struct Probe {
    login: Login,
    auth_method: Option<String>,
    expires_at: Option<String>,
    expires_epoch: Option<u64>,
    #[serde(default)]
    verification: Verification,
}

#[derive(Deserialize, Serialize)]
pub struct Assessment {
    host: HostTarget,
    probe: Probe,
    checked_at: u64,
    verified_at: Option<u64>,
}

#[derive(Serialize)]
struct Report<'a> {
    instance: &'a str,
    host: String,
    harness: &'static str,
    login: Login,
    auth_method: Option<&'a str>,
    expires_at: Option<&'a str>,
    checked_at_unix: Option<u64>,
    verified_at_unix: Option<u64>,
    verification: Verification,
    ready: bool,
}

impl<'a> Report<'a> {
    fn from_instance(instance: &'a Instance, now: u64) -> Self {
        let assessment = assessment_for_active_host(instance);
        let probe = assessment.map(|assessment| &assessment.probe);
        let login = match probe {
            Some(probe)
                if probe.login == Login::SignedIn
                    && probe.expires_epoch.is_some_and(|expiry| expiry <= now) =>
            {
                Login::Expired
            }
            Some(probe) => probe.login,
            None => Login::Unknown,
        };
        let verification = probe.map_or(Verification::Unchecked, |probe| probe.verification);
        Self {
            instance: &instance.id,
            host: instance.host.selector(),
            harness: "claude-code",
            login,
            auth_method: probe.and_then(|probe| probe.auth_method.as_deref()),
            expires_at: probe.and_then(|probe| probe.expires_at.as_deref()),
            checked_at_unix: assessment.map(|assessment| assessment.checked_at),
            verified_at_unix: assessment.and_then(|assessment| assessment.verified_at),
            verification,
            ready: login == Login::SignedIn
                && verification == Verification::Passed
                && instance.transfer.is_none()
                && matches!(instance.status, Status::Ready),
        }
    }
}

pub fn cached_ready(instance: &Instance) -> Result<bool> {
    Ok(Report::from_instance(instance, current_epoch()?).ready)
}

pub fn run(store: &Store, mut args: impl Iterator<Item = OsString>) -> Result<u8> {
    if args.next().as_deref().and_then(std::ffi::OsStr::to_str) != Some("status") {
        return Err(USAGE.into());
    }
    let mut id = None;
    let mut refresh = None;
    let mut json = false;
    for arg in args {
        match arg.to_str() {
            Some("--check" | "--verify") if refresh.is_none() => refresh = Some(arg == "--verify"),
            Some("--json") if !json => json = true,
            Some(value) if id.is_none() && !value.starts_with('-') => id = Some(value.to_owned()),
            _ => return Err(USAGE.into()),
        }
    }
    if refresh == Some(true) && id.is_none() {
        return Err("--verify requires one instance ID".into());
    }
    let mut instances = match &id {
        Some(id) => vec![store.get(id)?],
        None => store.list()?,
    };
    let mut failed = false;
    if let Some(verify) = refresh {
        let config = Config::load()?;
        for instance in &mut instances {
            if id.is_none() && !matches!(instance.status, Status::Ready) {
                continue;
            }
            if let Err(err) = check_instance(store, &config, instance, verify) {
                eprintln!("kuti: {}: {err}", instance.id);
                failed = true;
            }
        }
    }

    let now = current_epoch()?;
    let reports: Vec<_> = instances
        .iter()
        .map(|instance| Report::from_instance(instance, now))
        .collect();
    if json {
        println!("{}", serde_json::to_string_pretty(&reports)?);
    } else {
        print_reports(&reports, now);
    }
    if refresh == Some(true) && !reports.iter().all(|report| report.ready) {
        failed = true;
    }
    Ok(u8::from(failed))
}

fn check_instance(
    store: &Store,
    config: &Config,
    instance: &mut Instance,
    verify: bool,
) -> Result<()> {
    let _lock = store.lock(&instance.id)?;
    *instance = store.get(&instance.id)?;
    ensure_not_moving(instance)?;
    if !matches!(instance.status, Status::Ready) {
        return Err("workspace must finish bootstrapping before checking its harness".into());
    }

    let result = probe_instance(config, instance, verify);
    let checked_at = current_epoch()?;
    let previous = assessment_for_active_host(instance);
    let mut probe = match result {
        Ok(probe) => probe,
        Err(err) => {
            instance.harness = Some(Assessment {
                host: instance.host.clone(),
                probe: Probe::default(),
                checked_at,
                verified_at: None,
            });
            store.save(instance)?;
            return Err(err);
        }
    };
    let verified_at = match probe.verification {
        Verification::Passed => Some(checked_at),
        Verification::Failed => None,
        Verification::Unchecked => previous
            .filter(|old| {
                probe.login == Login::SignedIn
                    && probe.auth_method == old.probe.auth_method
                    && probe.expires_at == old.probe.expires_at
            })
            .and_then(|old| {
                probe.verification = old.probe.verification;
                old.verified_at
            }),
    };
    instance.harness = Some(Assessment {
        host: instance.host.clone(),
        probe,
        checked_at,
        verified_at,
    });
    store.save(instance)
}

fn assessment_for_active_host(instance: &Instance) -> Option<&Assessment> {
    instance
        .harness
        .as_ref()
        .filter(|assessment| assessment.host == instance.host)
}

fn probe_instance(config: &Config, instance: &Instance, verify: bool) -> Result<Probe> {
    let workspace = Workspace::load(instance.workspace_name())?;
    let host = instance.host.connect()?;
    let guest = Guest::new(host.as_ref(), &workspace, config.launcher_variables());
    guest.install_workspace()?;
    let credentials = config.credentials(&workspace.github_repos, true, config.default_write())?;
    let output = guest.probe_harness(&instance.id, &credentials, verify)?;
    if !output.status.success() {
        process::show_log(&output.stderr);
        return Err(format!(
            "harness check on {} failed ({})",
            host.description(),
            output.status
        )
        .into());
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|err| format!("could not read harness status: {err}").into())
}

fn current_epoch() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn print_reports(reports: &[Report], now: u64) {
    let host_width = reports
        .iter()
        .map(|report| report.host.len())
        .fold(4, usize::max);
    println!(
        "{:<22}  {:<host_width$}  {:<17}  {:<12}  {:<24}  CHECKED",
        "INSTANCE", "HOST", "CLAUDE LOGIN", "READINESS", "LOGIN ENDS (UTC)"
    );
    for report in reports {
        let readiness = if report.ready {
            "ready"
        } else if report.verification == Verification::Failed {
            "probe failed"
        } else if report.login == Login::SignedIn {
            "unverified"
        } else {
            "pending"
        };
        let checked = report.checked_at_unix.map_or_else(
            || "never".to_owned(),
            |checked| {
                format!(
                    "{} ago",
                    format_duration(Duration::from_secs(now.saturating_sub(checked)))
                )
            },
        );
        let expires = report.expires_at.map_or_else(
            || "unknown".to_owned(),
            |expires| expires.trim_end_matches('Z').replace('T', " "),
        );
        println!(
            "{:<22}  {:<host_width$}  {:<17}  {:<12}  {:<24}  {checked}",
            report.instance,
            report.host,
            report.login.label(),
            readiness,
            expires
        );
    }
}
