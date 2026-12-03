use crate::credentials::Credentials;
use crate::workspace::Workspace;
use crate::{Result, random_id};
use ring::digest::{Context, SHA256};
use std::ffi::OsString;
use std::io::Write;
use std::process::{Command, ExitStatus, Stdio};

const GUEST_SCRIPT: &str = include_str!("../lib/guest.sh");
const BUNDLE: &[(&str, &str)] = &[
    ("flake.nix", include_str!("../flake.nix")),
    ("flake.lock", include_str!("../flake.lock")),
    ("lib/bootstrap.sh", include_str!("../lib/bootstrap.sh")),
];

pub struct OrbStack<'a> {
    machine: &'a str,
    workspace: &'a Workspace,
    version: String,
    launcher_variables: Vec<&'a str>,
}

impl<'a> OrbStack<'a> {
    pub fn new(
        machine: &'a str,
        workspace: &'a Workspace,
        launcher_variables: Vec<&'a str>,
    ) -> Result<Self> {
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
        let mut hash = Context::new(&SHA256);
        for (path, contents) in bundle(workspace) {
            hash.update(path.as_bytes());
            hash.update(&[0]);
            hash.update(contents.as_bytes());
            hash.update(&[0]);
        }
        let digest = hash.finish();
        let version = digest
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Self {
            machine,
            workspace,
            version,
            launcher_variables,
        })
    }

    pub fn install_workspace(&self) -> Result<()> {
        let mut payload = Vec::new();
        for (path, contents) in bundle(self.workspace) {
            write_field(&mut payload, path)?;
            write_field(&mut payload, contents)?;
        }
        payload.push(0);
        self.send("install", "", "", &payload)
    }

    pub fn bootstrap(&self, instance: &str, credentials: &Credentials) -> Result<()> {
        let status = self.run(
            "bootstrap",
            instance,
            credentials,
            &["--bootstrap-only".into()],
        )?;
        self.check("bootstrap", status)
    }

    pub fn open(
        &self,
        instance: &str,
        credentials: &Credentials,
        command: &[OsString],
    ) -> Result<ExitStatus> {
        self.run("open", instance, credentials, command)
    }

    fn run(
        &self,
        mode: &str,
        instance: &str,
        credentials: &Credentials,
        args: &[OsString],
    ) -> Result<ExitStatus> {
        let exchange = random_id()?;
        let mut payload = Vec::new();
        for (name, value) in &credentials.github {
            write_field(&mut payload, "token")?;
            write_field(&mut payload, name)?;
            write_field(&mut payload, value)?;
        }
        for (name, value) in &credentials.application {
            write_field(&mut payload, "env")?;
            write_field(&mut payload, name)?;
            write_field(&mut payload, value)?;
        }
        if payload.is_empty() {
            return self
                .command(mode, instance, &exchange)
                .args(args)
                .status()
                .map_err(|err| self.start_error(err).into());
        }
        payload.push(0);
        self.send("stage", instance, &exchange, &payload)?;
        drop(payload);

        let outcome = self.command(mode, instance, &exchange).args(args).status();
        // The guest removes the exchange normally; discard also covers a failed handoff.
        if outcome.is_err() || outcome.as_ref().is_ok_and(|status| !status.success()) {
            let _ = self
                .command("discard", instance, &exchange)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        outcome.map_err(|err| self.start_error(err).into())
    }

    fn send(&self, mode: &str, instance: &str, exchange: &str, payload: &[u8]) -> Result<()> {
        let mut child = self
            .command(mode, instance, exchange)
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|err| self.start_error(err))?;
        let written = child
            .stdin
            .take()
            .ok_or("could not open OrbStack stdin")?
            .write_all(payload);
        self.check(mode, child.wait()?)?;
        written.map_err(|err| format!("could not send {mode} input to OrbStack: {err}").into())
    }

    fn command(&self, mode: &str, instance: &str, exchange: &str) -> Command {
        let mut command = Command::new("orbctl");
        command.args([
            "run",
            "-m",
            self.machine,
            "-w",
            "/",
            "bash",
            "-c",
            GUEST_SCRIPT,
            "kuti",
            mode,
            &self.workspace.name,
            &self.version,
            instance,
            exchange,
        ]);
        for variable in &self.launcher_variables {
            command.env_remove(variable);
        }
        command
    }

    fn check(&self, action: &str, status: ExitStatus) -> Result<()> {
        if status.success() {
            Ok(())
        } else {
            Err(format!(
                "{action} on OrbStack machine {} failed ({status})",
                self.machine
            )
            .into())
        }
    }

    fn start_error(&self, err: std::io::Error) -> String {
        format!("could not invoke orbctl for {}: {err}", self.machine)
    }
}

fn bundle(workspace: &Workspace) -> impl Iterator<Item = (&str, &str)> {
    BUNDLE.iter().copied().chain(
        workspace
            .files
            .iter()
            .map(|(path, contents)| (path.as_str(), contents.as_str())),
    )
}

fn write_field(output: &mut Vec<u8>, value: &str) -> Result<()> {
    if value.as_bytes().contains(&0) {
        return Err("workspace input contains a NUL byte".into());
    }
    output.extend_from_slice(value.as_bytes());
    output.push(0);
    Ok(())
}
