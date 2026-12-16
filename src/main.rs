mod credentials;
mod guest;
mod harness;
mod health;
mod host;
mod orbstack;
mod process;
mod rex;
mod sprite;
mod state;
mod sync_progress;
mod transfer;
mod workspace;

use credentials::Config;
use guest::{GoalSession, Guest};
use host::{Host, HostTarget};
use ring::rand::{SecureRandom, SystemRandom};
use state::{Instance, Status, Store};
use std::env;
use std::ffi::OsString;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::ExitCode;
use workspace::Workspace;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const HELP: &str = "Kuti manages independent workspaces on OrbStack and Sprites.

Usage:
  kuti create <workspace> [--count <N>] [--host <sprite | backend:name> | --machine <name>]
  kuti list
  kuti hosts
  kuti health [<instance-id>] [--json]
  kuti doctor <instance-id> [--json]
  kuti recover <instance-id> [--json]
  kuti harness status [<instance-id>] [--check | --verify] [--json]
  kuti cleanup
  kuti delete <instance-id>
  kuti reconcile <instance-id>
  kuti sync <instance-id> [--to sprite]
  kuti move <instance-id> --to <local | sprite | orbstack:NAME | sprite:ORGANIZATION/NAME>
  kuti move <instance-id> --cancel
  kuti open <instance-id> [--write | --read-only] [-- <command> [args...]]
  kuti run <instance-id> [--resume <session-id> | --fresh] <goal>
  kuti run <instance-id> --logs [<run-id>]
  kuti --help
  kuti --version

Open starts an interactive workspace shell in Rex.
Hosts shows live status for local OrbStack machines and Sprites in the selected organization.
Create with --host sprite provisions a dedicated Sprite per instance.
Harness status reads cached login checks. Use --check to refresh or --verify to test a model request.
Run starts a detached goal in the latest Claude Code session, with an eight-hour limit.
Cleanup removes failed instances and their guest directories.
Delete removes the selected instance, including its local workspace data.
Reconcile applies the current workspace definition to an existing instance.
Sync stages or updates a copy on the assigned Sprite while keeping the current host active.
Use --write to select GitHub write credentials, or --read-only to override a guest development identity.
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
        Some(mode @ ("health" | "doctor" | "recover")) => return health::run(mode, args),
        Some("create") => {
            let workspace = argument(&mut args, "workspace name")?;
            let mut count = 1;
            let mut machine = None;
            let mut placement = None;
            while let Some(flag) = args.next() {
                match flag.to_str() {
                    Some("--count") => {
                        count = argument(&mut args, "instance count")?.parse::<usize>()?;
                        if count == 0 {
                            return Err("--count must be greater than zero".into());
                        }
                    }
                    Some("--machine") => machine = Some(argument(&mut args, "machine name")?),
                    Some("--host") => placement = Some(argument(&mut args, "host selector")?),
                    _ => {
                        return Err(format!(
                            "unexpected create argument: {}",
                            flag.to_string_lossy()
                        )
                        .into());
                    }
                }
            }
            if machine.is_some() && placement.is_some() {
                return Err("use either --machine or --host".into());
            }
            create(&workspace, count, machine, placement.as_deref())?;
        }
        Some("list") => {
            if args.next().is_some() {
                return Err("usage: kuti list".into());
            }
            list_instances(&store()?)?;
        }
        Some("hosts") => {
            if args.next().is_some() {
                return Err("usage: kuti hosts".into());
            }
            return Ok(list_hosts());
        }
        Some("harness") => {
            return harness::run(&store()?, args);
        }
        Some("cleanup") => {
            if args.next().is_some() {
                return Err("usage: kuti cleanup".into());
            }
            cleanup()?;
        }
        Some("delete") => {
            let id = argument(&mut args, "instance ID")?;
            if args.next().is_some() {
                return Err("usage: kuti delete <instance-id>".into());
            }
            delete(&id)?;
        }
        Some("reconcile") => {
            let id = argument(&mut args, "instance ID")?;
            if args.next().is_some() {
                return Err("usage: kuti reconcile <instance-id>".into());
            }
            reconcile(&id)?;
        }
        Some("sync") => {
            let id = argument(&mut args, "instance ID")?;
            if let Some(flag) = args.next()
                && (flag != "--to"
                    || args.next().as_deref() != Some(std::ffi::OsStr::new("sprite"))
                    || args.next().is_some())
            {
                return Err("usage: kuti sync <instance-id> [--to sprite]".into());
            }
            transfer::sync_instance(&store()?, &id)?;
        }
        Some("move") => {
            let id = argument(&mut args, "instance ID")?;
            let flag = args.next();
            let destination = match flag.as_deref().and_then(std::ffi::OsStr::to_str) {
                Some("--to") => Some(argument(&mut args, "destination host")?),
                Some("--cancel") => None,
                _ => return Err("usage: kuti move <instance-id> --to <host> | --cancel".into()),
            };
            if args.next().is_some() {
                return Err("usage: kuti move <instance-id> --to <host> | --cancel".into());
            }
            match destination {
                Some(host) => transfer::move_instance(&store()?, &id, &host)?,
                None => transfer::cancel(&store()?, &id)?,
            }
        }
        Some("open") => {
            let id = argument(&mut args, "instance ID")?;
            let mut write = None;
            let mut command = Vec::<OsString>::new();
            while let Some(flag) = args.next() {
                match flag.to_str() {
                    Some("--write" | "--read-only") if write.is_none() => {
                        write = Some(flag == "--write");
                    }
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
            return launch(&id, write, Launch::Open(&command));
        }
        Some("run") => {
            let id = argument(&mut args, "instance ID")?;
            let first = argument(&mut args, "goal, --resume, --fresh, or --logs")?;
            if first == "--logs" {
                let run_id = args
                    .next()
                    .map(OsString::into_string)
                    .transpose()
                    .map_err(|_| "invalid run ID")?;
                if args.next().is_some() {
                    return Err("usage: kuti run <instance-id> --logs [<run-id>]".into());
                }
                run_logs(&id, run_id.as_deref())?;
            } else {
                let (session, goal) = match first.as_str() {
                    "--fresh" => (GoalSession::Fresh, argument(&mut args, "goal")?),
                    "--resume" => {
                        let session = argument(&mut args, "Claude session ID")?;
                        if session.trim().is_empty() || session.starts_with('-') {
                            return Err("expected a Claude session ID after --resume".into());
                        }
                        (GoalSession::Resume(session), argument(&mut args, "goal")?)
                    }
                    _ => (GoalSession::Latest, first),
                };
                if goal.trim().is_empty() || goal.starts_with("--") || args.next().is_some() {
                    return Err(
                        "usage: kuti run <instance-id> [--resume <session-id> | --fresh] '<goal>'"
                            .into(),
                    );
                }
                return launch(
                    &id,
                    None,
                    Launch::Goal {
                        session,
                        goal: goal.trim(),
                    },
                );
            }
        }
        _ => return Err("unknown command. See kuti --help".into()),
    }
    Ok(0)
}

fn create(
    name: &str,
    count: usize,
    machine: Option<String>,
    placement: Option<&str>,
) -> Result<()> {
    let workspace = Workspace::load(name)?;
    let config = Config::load()?;
    let store = store()?;
    if placement == Some("sprite") {
        let organization = sprite::Sprite::selected_organization()?;
        return create_dedicated(&workspace, &config, &store, count, |id| {
            sprite::Sprite::instance_target(&organization, id)
        });
    }
    let target = match placement {
        Some(selector) => HostTarget::parse(selector)?,
        None => HostTarget {
            backend: config
                .host
                .as_ref()
                .map(|host| host.backend)
                .unwrap_or_default(),
            machine: machine
                .or_else(|| env::var("KUTI_ORB_MACHINE").ok())
                .or_else(|| config.host.as_ref().map(|host| host.machine.clone()))
                .or_else(|| config.orb_machine.clone())
                .unwrap_or_else(|| "nixos".to_owned()),
        },
    };
    store.check_machine_workspace(&target, &workspace.name)?;
    let host = target.connect()?;
    if host.single_instance() {
        if count > 1 {
            return Err("this host accepts one instance. Use --host sprite to provision a host per instance".into());
        }
        if let Some(instance) = store.list()?.into_iter().find(|instance| {
            instance.host == target || instance.other_hosts().any(|host| *host == target)
        }) {
            return Err(format!(
                "{} is already assigned to {}",
                target.selector(),
                instance.id
            )
            .into());
        }
    }
    let guest = Guest::new(host.as_ref(), &workspace, config.launcher_variables());
    guest.install_workspace()?;

    let mut failures = 0;
    for _ in 0..count {
        let (mut instance, _lock) = store.allocate(name, false, |id| {
            Ok(guest.reserve_workspace(id)?.then(|| target.clone()))
        })?;
        eprintln!("Creating {} on {}", instance.id, target.machine);
        match bootstrap(&guest, &store, &mut instance, &config, &workspace) {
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

fn create_dedicated(
    workspace: &Workspace,
    config: &Config,
    store: &Store,
    count: usize,
    target: impl Fn(&str) -> Result<HostTarget>,
) -> Result<()> {
    let mut failures = 0;
    for _ in 0..count {
        let (mut instance, _lock) =
            store.allocate(&workspace.name, true, |id| target(id).map(Some))?;
        let id = instance.id.clone();
        eprintln!("Creating {id} on {}", instance.host.selector());
        let result = (|| {
            let stage = sync_progress::Stage::start("Provisioning host and preparing Nix");
            let host = connect_instance(store, &mut instance)?;
            let guest = Guest::new(host.as_ref(), workspace, config.launcher_variables());
            guest.install_workspace()?;
            stage.finish("Host ready");
            bootstrap(&guest, store, &mut instance, config, workspace)
        })();
        match result {
            Ok(()) => println!("{id}"),
            Err(err) => {
                instance.status = Status::Failed;
                store.save(&instance)?;
                eprintln!("{id}: {err}. Retry with kuti open {id}");
                failures += 1;
            }
        }
    }
    if failures != 0 {
        return Err(format!("{failures} of {count} workspace instances failed to create").into());
    }
    Ok(())
}

fn connect_instance(store: &Store, instance: &mut Instance) -> Result<Box<dyn Host>> {
    let host = instance.host.adapter()?;
    if instance.provision_pending {
        host.provision()?;
        instance.provision_pending = false;
        store.save(instance)?;
    }
    host.prepare()?;
    Ok(host)
}

fn list_hosts() -> u8 {
    let mut hosts = Vec::new();
    let mut failed = false;
    for inventory in [
        orbstack::OrbStack::list_hosts(),
        sprite::Sprite::list_hosts(),
    ] {
        match inventory {
            Ok(inventory) => hosts.extend(
                inventory
                    .into_iter()
                    .map(|host| (host.target.selector(), host.state)),
            ),
            Err(err) => {
                eprintln!("kuti: {err}");
                failed = true;
            }
        }
    }
    hosts.sort_unstable();
    let width = hosts
        .iter()
        .map(|(host, _)| host.len())
        .fold("HOST".len(), usize::max);
    println!("{:<width$}  STATUS", "HOST");
    for (host, state) in hosts {
        println!("{host:<width$}  {state}");
    }
    u8::from(failed)
}

fn list_instances(store: &Store) -> Result<()> {
    let instances = store.list()?;
    let rows: Vec<_> = instances
        .iter()
        .map(|instance| {
            let active = instance.host.selector();
            let other = instance
                .other_hosts()
                .map(HostTarget::selector)
                .collect::<Vec<_>>()
                .join(", ");
            (instance, active, other)
        })
        .collect();
    let active_width = rows
        .iter()
        .map(|(_, active, _)| active.len())
        .fold("ACTIVE HOST".len(), usize::max);
    let other_width = rows
        .iter()
        .map(|(_, _, other)| other.len())
        .fold("OTHER HOSTS".len(), usize::max);
    println!(
        "{:<22}  {:<9}  {:<active_width$}  {:<other_width$}  DIRECTORY",
        "INSTANCE", "STATUS", "ACTIVE HOST", "OTHER HOSTS"
    );
    for (instance, active, other) in rows {
        let other = if other.is_empty() { "-" } else { &other };
        println!(
            "{:<22}  {:<9}  {active:<active_width$}  {other:<other_width$}  ~/{}",
            instance.id,
            instance.status_label(),
            instance.workspace_path()
        );
    }
    Ok(())
}

fn cleanup() -> Result<()> {
    let store = store()?;
    let mut failed = store
        .list()?
        .into_iter()
        .filter(|instance| matches!(instance.status, Status::Failed))
        .peekable();
    if failed.peek().is_none() {
        println!("No failed workspace instances.");
        return Ok(());
    }
    let config = Config::load()?;
    let launcher_variables = config.launcher_variables();

    let mut failures = 0;
    for instance in failed {
        let id = &instance.id;
        match cleanup_failed(&store, id, &launcher_variables) {
            Ok(true) => println!("Removed {id}"),
            Ok(false) => (),
            Err(err) => {
                eprintln!("{id}: {err}");
                failures += 1;
            }
        }
    }
    if failures != 0 {
        return Err(format!("could not clean up {failures} workspace instance(s)").into());
    }
    Ok(())
}

fn cleanup_failed(store: &Store, id: &str, launcher_variables: &[&str]) -> Result<bool> {
    let Some(_lock) = store.lock_if_present(id)? else {
        return Ok(false);
    };
    let Some(instance) = store.find(id)? else {
        return Ok(false);
    };
    if !matches!(instance.status, Status::Failed) {
        return Ok(false);
    }
    let host = instance.host.connect()?;
    guest::remove_workspace(host.as_ref(), &instance, launcher_variables, "cleanup")?;
    store.remove(id)?;
    Ok(true)
}

fn delete(id: &str) -> Result<()> {
    let store = store()?;
    let _lock = store.lock(id)?;
    let mut instance = store.get(id)?;
    ensure_not_moving(&instance)?;
    let config = Config::load()?;
    let host = instance.host.connect()?;
    instance.status = Status::Deleting;
    store.save(&instance)?;
    transfer::remove_staged_sprite(&instance, &config)?;
    guest::remove_workspace(
        host.as_ref(),
        &instance,
        &config.launcher_variables(),
        "delete",
    )
    .map_err(|err| format!("{err}. Retry with kuti delete {id}"))?;
    store.remove(id)?;
    println!("Removed {id}");
    Ok(())
}

fn reconcile(id: &str) -> Result<()> {
    let store = store()?;
    let _lock = store.lock(id)?;
    let mut instance = store.get(id)?;
    ensure_not_deleting(&instance)?;
    let workspace = Workspace::load(instance.workspace_name())?;
    let config = Config::load()?;
    store.check_machine_workspace(&instance.host, &workspace.name)?;
    let host = connect_instance(&store, &mut instance)?;
    let guest = Guest::new(host.as_ref(), &workspace, config.launcher_variables());
    let credentials = config.credentials(&workspace.github_repos, false, false)?;

    eprintln!("Reconciling {id} on {}", instance.host.machine);
    guest.install_workspace()?;
    guest.reconcile(id, &credentials)?;
    if !matches!(instance.status, Status::Ready) {
        instance.status = Status::Ready;
        store.save(&instance)?;
    }
    println!("Reconciled {id}");
    Ok(())
}

enum Launch<'a> {
    Open(&'a [OsString]),
    Goal { session: GoalSession, goal: &'a str },
}

fn launch(id: &str, write: Option<bool>, launch: Launch<'_>) -> Result<u8> {
    let store = store()?;
    let lock = store.lock(id)?;
    let mut instance = store.get(id)?;
    ensure_not_deleting(&instance)?;
    let workspace = Workspace::load(instance.workspace_name())?;
    let config = Config::load()?;
    store.check_machine_workspace(&instance.host, &workspace.name)?;
    let host = connect_instance(&store, &mut instance)?;
    let guest = Guest::new(host.as_ref(), &workspace, config.launcher_variables());
    guest.install_workspace()?;
    if !matches!(instance.status, Status::Ready) {
        bootstrap(&guest, &store, &mut instance, &config, &workspace)?;
    }
    let write = write.unwrap_or_else(|| config.default_write());
    let credentials = config.credentials(&workspace.github_repos, true, write)?;
    let command = match launch {
        Launch::Open(command) => command,
        Launch::Goal { session, goal } => {
            guest.start_goal(id, &credentials, session, goal)?;
            return Ok(0);
        }
    };
    if config.guest_rex.unwrap_or(true) && command.is_empty() {
        let endpoint = host.rex_endpoint()?;
        let (session, window) = guest.open_in_rex(id, &credentials, write)?;
        println!("{} / {id}", workspace.name);
        if let Err(err) = rex::show_session(&endpoint, &session, &window) {
            eprintln!(
                "kuti: {id} is open in Rex session {} at {}. {err}",
                workspace.name, endpoint.address
            );
        }
        return Ok(0);
    }
    drop(lock);
    let status = guest.open(id, &credentials, command)?;
    Ok(status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(1) as u8)
}

fn run_logs(id: &str, run_id: Option<&str>) -> Result<()> {
    if run_id.is_some_and(|id| id.len() != 16 || !id.bytes().all(|byte| byte.is_ascii_hexdigit())) {
        return Err("invalid run ID".into());
    }
    let store = store()?;
    let _lock = store.lock(id)?;
    let instance = store.get(id)?;
    ensure_not_moving(&instance)?;
    let host = instance.host.connect()?;
    guest::run_logs(
        host.as_ref(),
        &instance,
        &Config::load()?.launcher_variables(),
        run_id.unwrap_or_default(),
    )
}

fn ensure_not_deleting(instance: &Instance) -> Result<()> {
    ensure_not_moving(instance)?;
    if matches!(instance.status, Status::Deleting) {
        return Err(format!(
            "deletion is pending. Retry with kuti delete {}",
            instance.id
        )
        .into());
    }
    Ok(())
}

fn ensure_not_moving(instance: &Instance) -> Result<()> {
    if let Some(transfer) = &instance.transfer {
        return Err(format!(
            "move is pending. Retry with kuti move {} --to {}",
            instance.id,
            transfer.destination.selector()
        )
        .into());
    }
    Ok(())
}

fn bootstrap(
    guest: &Guest<'_>,
    store: &Store,
    instance: &mut Instance,
    config: &Config,
    workspace: &Workspace,
) -> Result<()> {
    instance.status = Status::Creating;
    store.save(instance)?;
    let result = config
        .credentials(&workspace.github_repos, false, false)
        .and_then(|credentials| guest.bootstrap(&instance.id, &credentials));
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
