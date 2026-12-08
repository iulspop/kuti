use crate::Result;
use crate::host::{Backend, Host, HostStatus, HostTarget, Input, RexEndpoint};
use serde::Deserialize;
use std::ffi::OsStr;
use std::process::{Command, Stdio};

// OrbStack reports saved settings even when a running machine still uses its old mounts.
const CHECK_ISOLATION: &str = r#"
while read -r id parent device root mount options; do
  if [[ "$root" == / && "$mount" == /mnt/mac && "$options" == *' - virtiofs mac '* ]]; then
    exit 73
  fi
done < /proc/self/mountinfo
"#;

pub struct OrbStack {
    machine: String,
}

#[derive(Deserialize)]
struct MachineInfo {
    record: MachineRecord,
}

#[derive(Deserialize)]
struct MachineRecord {
    state: String,
    config: MachineConfig,
}

#[derive(Deserialize)]
struct MachineConfig {
    isolated: bool,
}

#[derive(Deserialize)]
struct ListedMachine {
    name: String,
    state: String,
}

impl OrbStack {
    pub fn list_hosts() -> Result<Vec<HostStatus>> {
        let output = Command::new("orbctl")
            .args(["list", "--format", "json"])
            .stdin(Stdio::null())
            .output()
            .map_err(|err| format!("could not invoke orbctl: {err}"))?;
        if !output.status.success() {
            crate::process::show_diagnostics(&output);
            return Err(format!("could not list OrbStack machines ({})", output.status).into());
        }
        let machines: Vec<ListedMachine> = serde_json::from_slice(&output.stdout)
            .map_err(|err| format!("could not read OrbStack machine statuses: {err}"))?;
        Ok(machines
            .into_iter()
            .map(|machine| HostStatus {
                target: HostTarget {
                    backend: Backend::OrbStack,
                    machine: machine.name,
                },
                state: machine.state,
            })
            .collect())
    }

    pub fn new(machine: &str) -> Result<Self> {
        if !machine
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            || !machine
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        {
            return Err(format!("invalid OrbStack machine name: {machine}").into());
        }
        Ok(Self {
            machine: machine.to_owned(),
        })
    }
}

impl Host for OrbStack {
    fn prepare(&self) -> Result<()> {
        let machine = &self.machine;
        let output = Command::new("orbctl")
            .args(["info", "--format", "json", machine])
            .output()
            .map_err(|err| format!("could not invoke orbctl for {machine}: {err}"))?;
        if !output.status.success() {
            return Err(format!(
                "could not inspect {}: {}",
                self.description(),
                String::from_utf8_lossy(&output.stderr).trim()
            )
            .into());
        }
        let info: MachineInfo = serde_json::from_slice(&output.stdout).map_err(|err| {
            format!(
                "could not read isolation settings for {}: {err}",
                self.description()
            )
        })?;
        if !info.record.config.isolated {
            if info.record.state != "stopped" {
                return Err(format!(
                    "{0} is running without isolation. When its work has finished, run `orbctl stop {machine}` and retry Kuti to enable isolation.",
                    self.description()
                ).into());
            }
            let status = Command::new("orbctl")
                .args([
                    "config",
                    "set",
                    &format!("machine.{machine}.isolated"),
                    "true",
                ])
                .status()?;
            if !status.success() {
                return Err(format!(
                    "could not enable isolation for {} ({status})",
                    self.description()
                )
                .into());
            }
            eprintln!("Enabled isolation for {}", self.description());
        }

        let args = ["bash", "-ec", CHECK_ISOLATION].map(OsStr::new);
        let status = self
            .command(&args, Input::None)?
            .stdin(Stdio::null())
            .status()?;
        match status.code() {
            Some(0) => Ok(()),
            Some(73) => Err(format!(
                "{0} still has its Mac file sharing mounted. When its work has finished, run `orbctl restart {machine}` to apply isolation, then retry Kuti.",
                self.description()
            ).into()),
            _ => Err(format!("could not verify isolation for {} ({status})", self.description()).into()),
        }
    }

    fn command(&self, args: &[&OsStr], _input: Input) -> Result<Command> {
        let mut command = Command::new("orbctl");
        command
            .args(["run", "-m", &self.machine, "-w", "/"])
            .args(args);
        Ok(command)
    }

    fn rex_endpoint(&self) -> Result<RexEndpoint> {
        let label = format!("{}@orb", self.machine);
        Ok(RexEndpoint {
            address: format!("ssh://{label}"),
            label,
        })
    }

    fn description(&self) -> String {
        format!("OrbStack machine {}", self.machine)
    }
}
