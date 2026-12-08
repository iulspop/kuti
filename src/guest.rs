use crate::credentials::Credentials;
use crate::host::{Host, Input};
use crate::process;
use crate::state::Instance;
use crate::workspace::Workspace;
use crate::{Result, random_id};
use ring::digest::{Context, SHA256};
use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal};
use std::process::{Command, ExitStatus, Output, Stdio};

const GUEST_SCRIPT: &str = include_str!("../lib/guest.sh");
const TRANSFER_SCRIPT: &str = include_str!("../lib/transfer.sh");
const RUN_SCRIPT: &str = include_str!("../lib/run.sh");
const CLAUDE_GOAL_SCRIPT: &str = include_str!("../lib/claude-goal.sh");
const HARNESS_SCRIPT: &str = include_str!("../lib/harness.sh");
const BUNDLE: &[(&str, &str)] = &[
    ("flake.nix", include_str!("../flake.nix")),
    ("flake.lock", include_str!("../flake.lock")),
    ("lib/bootstrap.sh", include_str!("../lib/bootstrap.sh")),
    ("lib/infisical.sh", include_str!("../lib/infisical.sh")),
    (
        "lib/system-service.sh",
        include_str!("../lib/system-service.sh"),
    ),
];

pub struct Guest<'a> {
    host: &'a dyn Host,
    workspace: &'a Workspace,
    version: String,
    launcher_variables: Vec<&'a str>,
}

pub enum GoalSession {
    Latest,
    Resume(String),
    Fresh,
}

impl<'a> Guest<'a> {
    pub fn new(
        host: &'a dyn Host,
        workspace: &'a Workspace,
        launcher_variables: Vec<&'a str>,
    ) -> Self {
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
        Self {
            host,
            workspace,
            version,
            launcher_variables,
        }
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

    pub fn transfer_command(
        &self,
        action: &str,
        instance: &str,
        transfer: &str,
        input: Input,
        args: &[&str],
    ) -> Result<Command> {
        transfer_command(
            self.host,
            &self.launcher_variables,
            [
                action,
                &self.workspace.name,
                instance,
                transfer,
                &self.version,
            ],
            input,
            args,
        )
    }

    pub fn bootstrap(&self, instance: &str, credentials: &Credentials) -> Result<()> {
        let output = self.run(
            "bootstrap",
            instance,
            credentials,
            &["--bootstrap-only".into()],
        )?;
        self.check("bootstrap", output.status)
    }

    pub fn reconcile(&self, instance: &str, credentials: &Credentials) -> Result<()> {
        let output = self.run("reconcile", instance, credentials, &["--reconcile".into()])?;
        self.check("reconcile", output.status)
    }

    pub fn reserve_workspace(&self, instance: &str) -> Result<bool> {
        let args = if self.host.single_instance() {
            &[OsStr::new("single")][..]
        } else {
            &[]
        };
        let result = self
            .command("reserve", instance, "", args, Input::None)?
            .stdin(Stdio::null())
            .stderr(Stdio::inherit())
            .output()
            .map_err(|err| start_error(self.host, err))?;
        self.check("reserve workspace", result.status)?;
        match std::str::from_utf8(&result.stdout)?.trim() {
            "reserved" => Ok(true),
            "occupied" => Ok(false),
            _ => Err("unexpected response when reserving the workspace directory".into()),
        }
    }

    pub fn open(
        &self,
        instance: &str,
        credentials: &Credentials,
        command: &[OsString],
    ) -> Result<ExitStatus> {
        Ok(self.run("open", instance, credentials, command)?.status)
    }

    pub fn probe_harness(
        &self,
        instance: &str,
        credentials: &Credentials,
        verify: bool,
    ) -> Result<Output> {
        self.run(
            "harness",
            instance,
            credentials,
            &[
                "bash".into(),
                "-c".into(),
                HARNESS_SCRIPT.into(),
                "kuti".into(),
                if verify { "verify" } else { "check" }.into(),
            ],
        )
    }

    pub fn start_goal(
        &self,
        instance: &str,
        credentials: &Credentials,
        session: GoalSession,
        goal: &str,
    ) -> Result<()> {
        let supervisor = format!("{}\n{RUN_SCRIPT}", self.host.run_lease_script());
        let mut args = vec![
            GUEST_SCRIPT.into(),
            supervisor.into(),
            CLAUDE_GOAL_SCRIPT.into(),
        ];
        match session {
            GoalSession::Latest => args.push("--continue".into()),
            GoalSession::Resume(id) => args.extend(["--resume".into(), id.into()]),
            GoalSession::Fresh => {}
        }
        args.push(format!("/goal {goal}").into());
        let output = self.run("start-goal", instance, credentials, &args)?;
        self.check("start goal", output.status)
    }

    pub fn open_in_rex(
        &self,
        instance: &str,
        credentials: &Credentials,
        write: bool,
    ) -> Result<(String, String)> {
        let access = if write { "write" } else { "read" };
        let output = self.run("rex", instance, credentials, &[access.into()])?;
        self.check("open in Rex", output.status)?;
        rex_tab(&output.stdout).ok_or_else(|| "Rex did not report the instance tab".into())
    }

    fn run(
        &self,
        mode: &str,
        instance: &str,
        credentials: &Credentials,
        args: &[OsString],
    ) -> Result<Output> {
        let exchange = random_id()?;
        let mut argv = Vec::new();
        if mode == "rex" {
            argv.push(OsStr::new(GUEST_SCRIPT));
        }
        argv.extend(args.iter().map(OsString::as_os_str));
        let input = if mode != "open" {
            Input::None
        } else if io::stdin().is_terminal() && io::stdout().is_terminal() {
            Input::Terminal
        } else {
            Input::Stream
        };
        let mut command = self.command(mode, instance, &exchange, &argv, input)?;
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
        if let Some(identity) = &credentials.guest_identity {
            write_field(&mut payload, "identity")?;
            write_field(&mut payload, "infisical")?;
            write_field(&mut payload, identity)?;
        }
        for (owner, reference) in &credentials.guest_github {
            write_field(&mut payload, "token-ref")?;
            write_field(&mut payload, owner)?;
            write_field(&mut payload, reference)?;
        }
        if !payload.is_empty() {
            payload.push(0);
            self.send("stage", instance, &exchange, &payload)?;
        }
        drop(payload);

        if matches!(mode, "rex" | "harness") {
            command.stdin(Stdio::null()).stdout(Stdio::piped());
        } else if mode == "open" {
            command.stdin(Stdio::inherit()).stdout(Stdio::inherit());
        } else {
            command.stdin(Stdio::null()).stdout(Stdio::inherit());
        }
        let stderr = if mode == "harness" {
            Stdio::piped()
        } else {
            Stdio::inherit()
        };
        let outcome = command.stderr(stderr).output();
        // The guest removes the exchange normally; discard also covers a failed handoff.
        if !outcome.as_ref().is_ok_and(|output| output.status.success())
            && let Ok(mut discard) = self.command("discard", instance, &exchange, &[], Input::None)
        {
            let _ = discard
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        outcome.map_err(|err| start_error(self.host, err).into())
    }

    fn send(&self, mode: &str, instance: &str, exchange: &str, payload: &[u8]) -> Result<()> {
        let mut command = self.command(mode, instance, exchange, &[], Input::Stream)?;
        let output = process::with_input(&mut command, payload).map_err(|err| {
            format!(
                "could not send {mode} input to {}: {err}",
                self.host.description()
            )
        })?;
        if !output.status.success() {
            process::show_diagnostics(&output);
        }
        self.check(mode, output.status)
    }

    fn command(
        &self,
        mode: &str,
        instance: &str,
        exchange: &str,
        args: &[&OsStr],
        input: Input,
    ) -> Result<Command> {
        guest_command(
            self.host,
            &self.launcher_variables,
            [
                mode,
                &self.workspace.name,
                &self.version,
                instance,
                exchange,
            ],
            args,
            input,
        )
    }

    fn check(&self, action: &str, status: ExitStatus) -> Result<()> {
        check_status(self.host, action, status)
    }
}

fn rex_tab(output: &[u8]) -> Option<(String, String)> {
    String::from_utf8_lossy(output)
        .lines()
        .filter_map(|line| line.strip_prefix("KUTI_REX_TAB=")?.split_once(' '))
        .find(|(session, window)| rex_id(session, "session:") && rex_id(window, "window:"))
        .map(|(session, window)| (session.to_owned(), window.to_owned()))
}

fn rex_id(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|id| {
        !id.is_empty()
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    })
}

pub fn remove_workspace(
    host: &dyn Host,
    instance: &Instance,
    launcher_variables: &[&str],
    action: &str,
) -> Result<()> {
    let status = guest_command(
        host,
        launcher_variables,
        [action, instance.workspace_name(), "", &instance.id, ""],
        &[],
        Input::None,
    )?
    .stdin(Stdio::null())
    .status()
    .map_err(|err| start_error(host, err))?;
    check_status(host, action, status)
}

pub fn remove_replica(
    host: &dyn Host,
    instance: &Instance,
    launcher_variables: &[&str],
    ticket: &str,
) -> Result<()> {
    let status = transfer_command(
        host,
        launcher_variables,
        [
            "remove-replica",
            instance.workspace_name(),
            &instance.id,
            ticket,
            "",
        ],
        Input::None,
        &[],
    )?
    .stdin(Stdio::null())
    .status()
    .map_err(|err| start_error(host, err))?;
    check_status(host, "remove staged Sprite copy", status)
}

fn transfer_command(
    host: &dyn Host,
    launcher_variables: &[&str],
    protocol_args: [&str; 5],
    input: Input,
    args: &[&str],
) -> Result<Command> {
    let capacity = if host.single_instance() {
        "single"
    } else {
        "shared"
    };
    let mut script_args = vec!["bash", "-c", TRANSFER_SCRIPT, "kuti"];
    script_args.extend(protocol_args);
    script_args.push(capacity);
    script_args.extend_from_slice(args);
    let argv: Vec<_> = script_args.into_iter().map(OsStr::new).collect();
    let mut command = host.command(&argv, input)?;
    for variable in launcher_variables {
        command.env_remove(variable);
    }
    Ok(command)
}

pub fn run_logs(
    host: &dyn Host,
    instance: &Instance,
    launcher_variables: &[&str],
    run_id: &str,
) -> Result<()> {
    let status = guest_command(
        host,
        launcher_variables,
        [
            "run-logs",
            instance.workspace_name(),
            "",
            &instance.id,
            run_id,
        ],
        &[],
        Input::None,
    )?
    .stdin(Stdio::null())
    .status()
    .map_err(|err| start_error(host, err))?;
    check_status(host, "read run logs", status)
}

fn guest_command(
    host: &dyn Host,
    launcher_variables: &[&str],
    protocol_args: [&str; 5],
    args: &[&OsStr],
    input: Input,
) -> Result<Command> {
    let argv: Vec<_> = ["bash", "-c", GUEST_SCRIPT, "kuti"]
        .into_iter()
        .chain(protocol_args)
        .map(OsStr::new)
        .chain(args.iter().copied())
        .collect();
    let mut command = host.command(&argv, input)?;
    for variable in launcher_variables {
        command.env_remove(variable);
    }
    Ok(command)
}

fn start_error(host: &dyn Host, err: io::Error) -> String {
    format!("could not start a command on {}: {err}", host.description())
}

fn check_status(host: &dyn Host, action: &str, status: ExitStatus) -> Result<()> {
    if !status.success() {
        return Err(format!("{action} on {} failed ({status})", host.description()).into());
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::rex_tab;

    #[test]
    fn reads_rex_tab_without_terminal_progress() {
        let output = b"\x1b[0m\x1b[K\revaluating a derivation\x1b[K\r\nKUTI_REX_TAB=session:abc-123 window:def-456\r\n";
        assert_eq!(
            rex_tab(output),
            Some(("session:abc-123".to_owned(), "window:def-456".to_owned()))
        );
        assert_eq!(
            rex_tab(b"KUTI_REX_TAB=session:abc window:def\x1b[K\n"),
            None
        );
    }
}
