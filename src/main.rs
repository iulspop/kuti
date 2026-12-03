mod credentials;
mod orbstack;
mod state;
mod workspace;

use credentials::Config;
use orbstack::OrbStack;
use ring::rand::{SecureRandom, SystemRandom};
use state::{Instance, Status, Store};
use std::env;
use std::ffi::OsString;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::ExitCode;
use workspace::Workspace;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const HELP: &str = "Kuti manages independent workspaces in OrbStack.

Usage:
  kuti create <workspace> [--count <N>] [--machine <name>]
  kuti list
  kuti open <instance-id> [--write] [-- <command> [args...]]
  kuti --help
  kuti --version

Open starts Claude Code by default. Run it from Rex for an interactive session.
Use --write to request a repo-scoped GitHub App token with Contents write access.
";

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            eprintln!("kuti: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<u8> {
    let mut args = env::args_os().skip(1);
    let verb = args.next();
    match verb.as_deref().and_then(std::ffi::OsStr::to_str) {
        None if verb.is_none() => print!("{HELP}"),
        Some("help" | "--help" | "-h") => print!("{HELP}"),
        Some("--version" | "-V") => println!("kuti {}", env!("CARGO_PKG_VERSION")),
        Some("create") => {
            let workspace = argument(&mut args, "workspace name")?;
            let mut count = 1;
            let mut machine = None;
            while let Some(flag) = args.next() {
                match flag.to_str() {
                    Some("--count") => {
                        count = argument(&mut args, "instance count")?.parse::<usize>()?;
                        if count == 0 {
                            return Err("--count must be greater than zero".into());
                        }
                    }
                    Some("--machine") => machine = Some(argument(&mut args, "machine name")?),
                    _ => {
                        return Err(format!(
                            "unexpected create argument: {}",
                            flag.to_string_lossy()
                        )
                        .into());
                    }
                }
            }
            create(&workspace, count, machine)?;
        }
        Some("list") => {
            if args.next().is_some() {
                return Err("usage: kuti list".into());
            }
            println!(
                "{:<22}  {:<9}  {:<14}  DIRECTORY",
                "INSTANCE", "STATUS", "MACHINE"
            );
            for instance in store()?.list()? {
                println!(
                    "{:<22}  {:<9}  {:<14}  ~/{}",
                    instance.id,
                    instance.status.label(),
                    instance.machine,
                    instance.workspace_path()
                );
            }
        }
        Some("open") => {
            let id = argument(&mut args, "instance ID")?;
            let mut write = false;
            let mut command = Vec::<OsString>::new();
            while let Some(flag) = args.next() {
                match flag.to_str() {
                    Some("--write") => write = true,
                    Some("--") => {
                        command.extend(args);
                        if command.is_empty() {
                            return Err("expected a command after --".into());
                        }
                        break;
                    }
                    _ => {
                        return Err(format!(
                            "unexpected open argument: {}",
                            flag.to_string_lossy()
                        )
                        .into());
                    }
                }
            }
            if command.is_empty() {
                command.push("claude".into());
            }
            return open(&id, write, &command);
        }
        _ => return Err("unknown command. See kuti --help".into()),
    }
    Ok(0)
}

fn create(name: &str, count: usize, machine: Option<String>) -> Result<()> {
    let workspace = Workspace::load(name)?;
    let config = Config::load()?;
    let machine = machine
        .or_else(|| env::var("KUTI_ORB_MACHINE").ok())
        .or_else(|| config.orb_machine.clone())
        .unwrap_or_else(|| "nixos".to_owned());
    let orb = OrbStack::new(&machine, &workspace, config.launcher_variables())?;
    let store = store()?;
    orb.install_workspace()?;

    let mut failures = 0;
    for _ in 0..count {
        let (mut instance, _lock) = store.allocate(name, &machine)?;
        eprintln!("Creating {} on {}", instance.id, machine);
        match bootstrap(&orb, &store, &mut instance, &config, &workspace) {
            Ok(()) => println!("{}", instance.id),
            Err(err) => {
                failures += 1;
                eprintln!(
                    "{}: {err}. Retry with kuti open {}",
                    instance.id, instance.id
                );
            }
        }
    }
    if failures != 0 {
        return Err(
            format!("{failures} of {count} workspace instances failed to bootstrap").into(),
        );
    }
    Ok(())
}

fn open(id: &str, write: bool, command: &[OsString]) -> Result<u8> {
    let store = store()?;
    let lock = store.lock(id)?;
    let mut instance = store.get(id)?;
    let workspace = Workspace::load(instance.workspace_name())?;
    let config = Config::load()?;
    let machine = instance.machine.clone();
    let orb = OrbStack::new(&machine, &workspace, config.launcher_variables())?;
    orb.install_workspace()?;
    if !matches!(instance.status, Status::Ready) {
        bootstrap(&orb, &store, &mut instance, &config, &workspace)?;
    }
    drop(lock);
    let credentials = config.credentials(&workspace.github_repos, true, write)?;
    let status = orb.open(id, &credentials, command)?;
    Ok(status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(1) as u8)
}

fn bootstrap(
    orb: &OrbStack<'_>,
    store: &Store,
    instance: &mut Instance,
    config: &Config,
    workspace: &Workspace,
) -> Result<()> {
    instance.status = Status::Creating;
    store.save(instance)?;
    let result = config
        .credentials(&workspace.github_repos, false, false)
        .and_then(|credentials| orb.bootstrap(&instance.id, &credentials));
    instance.status = if result.is_ok() {
        Status::Ready
    } else {
        Status::Failed
    };
    store.save(instance)?;
    result
}

fn store() -> Result<Store> {
    let root = match env::var_os("KUTI_STATE_DIR") {
        Some(path) => PathBuf::from(path),
        None => xdg_path("XDG_STATE_HOME", ".local/state")?.join("kuti"),
    };
    Ok(Store::new(root.join("instances")))
}

fn xdg_path(variable: &str, fallback: &str) -> Result<PathBuf> {
    if let Some(path) = env::var_os(variable).filter(|path| !path.is_empty()) {
        return Ok(path.into());
    }
    let home =
        env::var_os("HOME").ok_or("HOME is required to locate Kuti configuration and state")?;
    Ok(PathBuf::from(home).join(fallback))
}

fn random_id() -> Result<String> {
    let mut bytes = [0; 8];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "could not generate an instance identifier")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn argument(args: &mut impl Iterator<Item = OsString>, name: &str) -> Result<String> {
    args.next()
        .and_then(|arg| arg.into_string().ok())
        .filter(|arg| !arg.is_empty())
        .ok_or_else(|| format!("expected {name}").into())
}
