use crate::credentials::Config;
use crate::guest::{self, Guest};
use crate::host::{Backend, HostTarget, Input};
use crate::process;
use crate::sprite::Sprite;
use crate::state::{Instance, Status, Store, Transfer};
use crate::sync_progress::{FileProgress, Stage, format_duration, format_size, read_stderr};
use crate::workspace::Workspace;
use crate::{Result, random_id};
use ring::digest::{SHA256, digest};
use std::io::{self, Read};
use std::process::{Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

// Keep exec streams bounded in both directions. The guest uses the same 8 MiB block size.
const CHUNK_SIZE: u64 = 8 * 1024 * 1024;

pub fn sync_instance(store: &Store, id: &str) -> Result<()> {
    let _lock = store.lock(id)?;
    let mut instance = store.get(id)?;
    crate::ensure_not_moving(&instance)?;
    if !matches!(instance.status, Status::Ready) {
        return Err(format!("{id} must be ready before syncing").into());
    }
    if instance.host.backend == Backend::Sprite {
        println!("{id} is already active on its Sprite");
        return Ok(());
    }

    let config = Config::load()?;
    let workspace = Workspace::load(instance.workspace_name())?;
    let started = Instant::now();
    eprintln!("Syncing {id} to its standby host");
    let connecting = Stage::start("1/3 Getting standby host ready");
    let target = destination(&instance, &config, "sprite")?;
    let ticket = match &instance.staged_sprite {
        Some(ticket) => ticket.clone(),
        None => random_id()?,
    };
    prepare_sprite(store, &mut instance, &target)?;
    instance.staged_sprite = Some(ticket.clone());
    store.save(&instance)?;

    let active = instance.host.connect()?;
    let standby = target.connect()?;
    connecting.finish(&format!("Connected to {}", standby.description()));
    let source = Guest::new(active.as_ref(), &workspace, config.launcher_variables());
    let replica = Guest::new(standby.as_ref(), &workspace, config.launcher_variables());
    sync_workspace_copy(&source, &replica, id, &ticket)?;
    println!(
        "Copy of {id} ready on {} in {}. Active on {}.",
        standby.description(),
        format_duration(started.elapsed()),
        active.description(),
    );
    Ok(())
}

pub fn remove_staged_sprite(instance: &Instance, config: &Config) -> Result<()> {
    let (Some(target), Some(ticket)) = (&instance.sprite_host, &instance.staged_sprite) else {
        return Ok(());
    };
    let host = Sprite::new(&target.machine)?;
    guest::remove_replica(&host, instance, &config.launcher_variables(), ticket)
}

pub fn move_instance(store: &Store, id: &str, selector: &str) -> Result<()> {
    let _lock = store.lock(id)?;
    let mut instance = store.get(id)?;
    if !matches!(instance.status, Status::Ready) {
        return Err(format!("{id} must be ready before moving").into());
    }

    let config = Config::load()?;
    let destination = destination(&instance, &config, selector)?;
    let staged_ticket = instance
        .staged_sprite
        .as_ref()
        .filter(|_| instance.sprite_host.as_ref() == Some(&destination));
    let staged = staged_ticket.is_some();
    let mut transfer = match &instance.transfer {
        Some(transfer) if transfer.destination == destination => transfer.clone(),
        Some(transfer) => {
            return Err(format!(
                "{id} already has a pending move to {}",
                transfer.destination.selector()
            )
            .into());
        }
        None if instance.host == destination => {
            println!("{id} is already on {}", destination.selector());
            return Ok(());
        }
        None => Transfer {
            id: match staged_ticket {
                Some(ticket) => ticket.clone(),
                None => random_id()?,
            },
            destination,
            publishing: false,
        },
    };

    let workspace = Workspace::load(instance.workspace_name())?;
    let preparing = Progress::start(
        format!("Preparing {}", transfer.destination.selector()),
        None,
    );
    if instance.host.backend == Backend::OrbStack {
        instance.local_host = Some(instance.host.clone());
    } else {
        instance.sprite_host = Some(instance.host.clone());
    }
    if transfer.destination.backend == Backend::Sprite {
        prepare_sprite(store, &mut instance, &transfer.destination)?;
    }
    store.check_machine_workspace(&transfer.destination, &workspace.name)?;
    let destination = transfer.destination.connect()?;
    let destination_guest = Guest::new(
        destination.as_ref(),
        &workspace,
        config.launcher_variables(),
    );
    let output = destination_guest
        .transfer_command("preflight", id, &transfer.id, Input::None, &[])?
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        process::show_diagnostics(&output);
        return Err(format!("could not prepare {}", destination.description()).into());
    }
    let target_state = str::from_utf8(&output.stdout)?.trim();
    drop(preparing);
    match target_state {
        "empty" if staged && transfer.publishing => (),
        "empty" => {
            let source = instance.host.connect()?;
            let source_guest = Guest::new(source.as_ref(), &workspace, config.launcher_variables());
            {
                let _progress = Progress::start(format!("Preparing tools for {id}"), None);
                build_move_tools(&destination_guest, id, &transfer.id)?;
                if staged {
                    prepare_sync_tools(&source_guest, &destination_guest, id, &transfer.id)?;
                }
            }
            run(&source_guest, id, &transfer.id, "check-source", &[])?;
            instance.transfer = Some(transfer.clone());
            store.save(&instance)?;
            if staged {
                run(&source_guest, id, &transfer.id, "capture", &[])?;
                sync_replica(
                    &source_guest,
                    &destination_guest,
                    id,
                    &transfer.id,
                    "frozen",
                    "Syncing files",
                )?;
            } else {
                copy_workspace(&source_guest, &destination_guest, id, &transfer.id)?;
            }
        }
        "received" | "published" if instance.transfer.is_some() => (),
        _ => return Err("unexpected response from destination transfer".into()),
    }
    if target_state != "published" {
        let _progress = Progress::start(format!("Activating {id} on the destination"), None);
        transfer.publishing = true;
        instance.transfer = Some(transfer.clone());
        store.save(&instance)?;
        let action = if staged { "publish-replica" } else { "publish" };
        run(&destination_guest, id, &transfer.id, action, &[])?;
    }
    if instance.host.backend == Backend::Sprite {
        // A return to OrbStack parks the Sprite's existing files for future syncs.
        instance.staged_sprite = Some(transfer.id);
    } else if staged {
        instance.staged_sprite = None;
    }
    instance.host = transfer.destination;
    instance.transfer = None;
    store.save(&instance)?;
    println!("Moved {id} to {}", instance.host.selector());
    Ok(())
}

pub fn cancel(store: &Store, id: &str) -> Result<()> {
    let _lock = store.lock(id)?;
    let mut instance = store.get(id)?;
    let transfer = instance
        .transfer
        .as_ref()
        .ok_or("this instance has no pending move")?;
    if transfer.publishing {
        return Err(format!(
            "destination activation has begun. Retry with kuti move {id} --to {}",
            transfer.destination.selector()
        )
        .into());
    }
    let workspace = Workspace::load(instance.workspace_name())?;
    let config = Config::load()?;
    let source = instance.host.connect()?;
    let guest = Guest::new(source.as_ref(), &workspace, config.launcher_variables());
    run(&guest, id, &transfer.id, "cancel-source", &[])?;
    instance.transfer = None;
    store.save(&instance)?;
    println!("Cancelled the move of {id}");
    Ok(())
}

fn prepare_sprite(store: &Store, instance: &mut Instance, target: &HostTarget) -> Result<()> {
    if let Some(home) = &instance.sprite_host
        && home != target
    {
        return Err(format!("{} is assigned to {}", instance.id, home.selector()).into());
    }
    if let Some(other) = store.list()?.into_iter().find(|other| {
        other.id != instance.id
            && (other.host == *target || other.sprite_host.as_ref() == Some(target))
    }) {
        return Err(format!("{} is already assigned to {}", target.selector(), other.id).into());
    }
    instance.sprite_host = Some(target.clone());
    store.save(instance)?;
    target.adapter()?.provision()
}

fn build_move_tools(guest: &Guest<'_>, id: &str, ticket: &str) -> Result<()> {
    guest.install_workspace()?;
    run(guest, id, ticket, "build", &[])?;
    Ok(())
}

fn prepare_sync_tools(
    source: &Guest<'_>,
    replica: &Guest<'_>,
    id: &str,
    ticket: &str,
) -> Result<()> {
    source.install_workspace()?;
    run(source, id, ticket, "sync-tools", &[])?;
    run(replica, id, ticket, "sync-tools", &[])?;
    Ok(())
}

fn sync_workspace_copy(
    source: &Guest<'_>,
    replica: &Guest<'_>,
    id: &str,
    ticket: &str,
) -> Result<()> {
    let preparing = Stage::start("2/3 Preparing workspace tools");
    run(replica, id, ticket, "preflight", &[])?;
    build_move_tools(replica, id, ticket)?;
    prepare_sync_tools(source, replica, id, ticket)?;
    preparing.finish("Workspace tools ready");
    sync_replica(source, replica, id, ticket, "live", "3/3 Syncing files")
}

fn sync_replica(
    source: &Guest<'_>,
    replica: &Guest<'_>,
    id: &str,
    ticket: &str,
    mode: &str,
    label: &'static str,
) -> Result<()> {
    let metrics = Arc::new(Mutex::new(FileProgress::default()));
    let progress = Stage::track(label, {
        let metrics = Arc::clone(&metrics);
        move || metrics.lock().unwrap().detail()
    });
    let mut sender = source
        .transfer_command("sync-send", id, ticket, Input::Stream, &[mode])?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let source_stderr = sender.stderr.take().expect("piped sender stderr");
    let source_log = thread::spawn({
        let metrics = Arc::clone(&metrics);
        move || {
            read_stderr(source_stderr, |record| {
                metrics.lock().unwrap().consume(record)
            })
        }
    });
    let receiving = (|| -> Result<_> {
        let mut from_source = sender.stdout.take().expect("piped sender stdout");
        let to_source = sender.stdin.take().expect("piped sender stdin");
        let arguments = read_rsync_arguments(&mut from_source)?;
        let args: Vec<_> = arguments.iter().map(String::as_str).collect();
        Ok(replica
            .transfer_command("sync-receive", id, ticket, Input::Stream, &args)?
            .stdin(from_source)
            .stdout(to_source)
            .stderr(Stdio::piped())
            .spawn()?)
    })();
    let mut receiver = match receiving {
        Ok(receiver) => receiver,
        Err(err) => {
            let _ = sender.kill();
            let _ = sender.wait();
            drop(progress);
            process::show_log(&source_log.join().expect("sender log reader panicked"));
            return Err(err);
        }
    };
    let replica_stderr = receiver.stderr.take().expect("piped receiver stderr");
    let replica_log = thread::spawn(move || read_stderr(replica_stderr, |_| false));
    let sent = sender.wait();
    let received = receiver.wait();
    let source_log = source_log.join().expect("sender log reader panicked");
    let replica_log = replica_log.join().expect("receiver log reader panicked");
    let (sent, received) = (sent?, received?);
    if !sent.success() || !received.success() {
        drop(progress);
        process::show_log(&source_log);
        process::show_log(&replica_log);
        return Err(format!(
            "Workspace sync failed (source {sent}, destination {received}). Retry the same command."
        )
        .into());
    }
    let summary = metrics.lock().unwrap().summary();
    progress.finish(&summary);
    Ok(())
}

fn read_rsync_arguments(reader: &mut impl Read) -> Result<Vec<String>> {
    let mut header = Vec::new();
    // Read only the header. The next byte belongs to rsync and must stay in the pipe.
    for _ in 0..1024 {
        let mut byte = [0];
        if let Err(err) = reader.read_exact(&mut byte) {
            if err.kind() == io::ErrorKind::UnexpectedEof {
                break;
            }
            return Err(err.into());
        }
        let [byte] = byte;
        if byte == 0 && header.last() == Some(&0) {
            let arguments: Vec<_> = str::from_utf8(&header[..header.len() - 1])?
                .split('\0')
                .collect();
            if let ["rsync", "--server", flags, options @ .., ".", "."] = arguments.as_slice()
                && let Some((flags, capabilities)) = flags.split_once("e.")
                && matches!(flags, "-lHtprRz" | "-lHtprcRz")
                && capabilities.bytes().all(|byte| byte.is_ascii_alphabetic())
                && options.iter().all(|option| {
                    matches!(
                        *option,
                        "--timeout=120"
                            | "--delete-excluded"
                            | "--stats"
                            | "-@-1"
                            | "--partial-dir"
                            | ".kuti-rsync-partial"
                    )
                })
            {
                return Ok(arguments[1..]
                    .iter()
                    .map(|argument| (*argument).into())
                    .collect());
            }
            break;
        }
        header.push(byte);
    }
    Err("the workspace sync did not receive a valid transfer header from the source".into())
}

fn destination(instance: &Instance, config: &Config, selector: &str) -> Result<HostTarget> {
    match selector {
        "sprite" => {
            if let Some(host) = &instance.sprite_host {
                return Ok(host.clone());
            }
            if instance.host.backend == Backend::Sprite {
                return Ok(instance.host.clone());
            }
            Sprite::instance_target(&Sprite::selected_organization()?, &instance.id)
        }
        "local" => {
            if instance.host.backend == Backend::OrbStack {
                return Ok(instance.host.clone());
            }
            if let Some(host) = &instance.local_host {
                return Ok(host.clone());
            }
            Ok(HostTarget {
                backend: Backend::OrbStack,
                machine: std::env::var("KUTI_ORB_MACHINE")
                    .ok()
                    .or_else(|| {
                        config
                            .host
                            .as_ref()
                            .filter(|host| host.backend == Backend::OrbStack)
                            .map(|host| host.machine.clone())
                    })
                    .or_else(|| config.orb_machine.clone())
                    .unwrap_or_else(|| "nixos".to_owned()),
            })
        }
        _ => HostTarget::parse(selector),
    }
}

fn run(guest: &Guest<'_>, id: &str, transfer: &str, action: &str, args: &[&str]) -> Result<Output> {
    let mut command = guest.transfer_command(action, id, transfer, Input::None, args)?;
    command.stdin(Stdio::null());
    let mut output = command.output()?;
    if matches!(action, "build" | "sync-tools") && output.status.code() == Some(135) {
        eprintln!("Nix was interrupted while preparing {id}. Retrying the build.");
        output = command.output()?;
    }
    if !output.status.success() {
        process::show_diagnostics(&output);
        return Err(format!("workspace transfer {action} failed ({})", output.status).into());
    }
    Ok(output)
}

fn copy_workspace(
    source: &Guest<'_>,
    destination: &Guest<'_>,
    id: &str,
    transfer: &str,
) -> Result<()> {
    let archive = {
        let _progress = Progress::start(format!("Packing {id} and its Claude history"), None);
        run(source, id, transfer, "pack", &[])?
    };
    let (size, checksum) = str::from_utf8(&archive.stdout)?
        .trim()
        .split_once(' ')
        .ok_or("source did not report the workspace archive size and checksum")?;
    let size: u64 = size.parse()?;
    if size == 0 || checksum.len() != 64 || !checksum.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("source reported invalid workspace archive metadata".into());
    }
    let batches = size.div_ceil(CHUNK_SIZE);
    let existing = run(destination, id, transfer, "received-chunks", &[])?;
    let existing: u64 = str::from_utf8(&existing.stdout)?.trim().parse()?;
    if existing > batches {
        return Err("destination reported too many verified transfer batches".into());
    }

    let transferred = Arc::new(AtomicU64::new((existing * CHUNK_SIZE).min(size)));
    {
        let _progress = Progress::start(
            format!("Copying {id}"),
            Some((Arc::clone(&transferred), size)),
        );
        for batch in existing..batches {
            let index = format!("{batch:08}");
            let expected = CHUNK_SIZE.min(size - batch * CHUNK_SIZE);
            let mut read =
                source.transfer_command("read-chunk", id, transfer, Input::None, &[&index])?;
            read.stdin(Stdio::null());
            retry_batch(&index, || {
                let output = read.output()?;
                if !output.status.success() || output.stdout.len() as u64 != expected {
                    return Err(format!(
                        "source returned {} of {expected} bytes ({}) {}",
                        output.stdout.len(),
                        output.status,
                        String::from_utf8_lossy(&output.stderr).trim()
                    )
                    .into());
                }
                let hash = digest(&SHA256, &output.stdout);
                let hash: String = hash
                    .as_ref()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                let mut write = destination.transfer_command(
                    "write-chunk",
                    id,
                    transfer,
                    Input::Stream,
                    &[&index, &hash],
                )?;
                let received = process::with_input(&mut write, &output.stdout)?;
                if !received.status.success() {
                    return Err(format!(
                        "destination rejected the batch ({}) {}",
                        received.status,
                        String::from_utf8_lossy(&received.stderr).trim()
                    )
                    .into());
                }
                Ok(())
            })?;
            transferred.fetch_add(expected, Ordering::Relaxed);
        }
    }
    eprintln!("Copied {} of {}", format_size(size), format_size(size));
    let _progress = Progress::start(format!("Verifying and unpacking {id}"), None);
    run(destination, id, transfer, "unpack", &[checksum])?;
    Ok(())
}

fn retry_batch(index: &str, mut attempt: impl FnMut() -> Result<()>) -> Result<()> {
    for number in 1..=3 {
        match attempt() {
            Ok(()) => return Ok(()),
            Err(err) if number == 3 => {
                return Err(format!(
                    "transfer batch {index} failed: {err}. Retry the same move to continue."
                )
                .into());
            }
            Err(_) => eprintln!("Retrying transfer batch {index} ({}/3)", number + 1),
        }
    }
    unreachable!("the last attempt always returns")
}

struct Progress {
    stop: mpsc::Sender<()>,
    worker: Option<JoinHandle<()>>,
}

impl Progress {
    fn start(label: String, transfer: Option<(Arc<AtomicU64>, u64)>) -> Self {
        let (stop, receiver) = mpsc::channel();
        display_progress(&label, transfer.as_ref(), Duration::ZERO);
        let worker = thread::spawn(move || {
            let started = Instant::now();
            while receiver.recv_timeout(Duration::from_secs(10))
                == Err(mpsc::RecvTimeoutError::Timeout)
            {
                display_progress(&label, transfer.as_ref(), started.elapsed());
            }
        });
        Self {
            stop,
            worker: Some(worker),
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn display_progress(label: &str, transfer: Option<&(Arc<AtomicU64>, u64)>, elapsed: Duration) {
    if let Some((transferred, size)) = transfer {
        eprintln!(
            "{label}… {} of {} ({}s)",
            format_size(transferred.load(Ordering::Relaxed)),
            format_size(*size),
            elapsed.as_secs()
        );
    } else if elapsed.is_zero() {
        eprintln!("{label}…");
    } else {
        eprintln!("{label}… {}s elapsed", elapsed.as_secs());
    }
}

#[cfg(test)]
mod tests {
    use super::read_rsync_arguments;

    #[test]
    fn reads_only_the_rsync_header_and_accepts_only_the_staging_receiver() {
        let mut input = &b"rsync\0--server\0-lHtprRze.iLsfxCIvu\0--timeout=120\0--delete-excluded\0--stats\0-@-1\0--partial-dir\0.kuti-rsync-partial\0.\0.\0\0payload"[..];
        let arguments = read_rsync_arguments(&mut input).unwrap();
        assert_eq!(arguments[0], "--server");
        assert_eq!(input, b"payload");
        assert!(
            read_rsync_arguments(&mut &b"rsync\0--server\0-lHtprRze.iLsfxCIvu\0.\0/home\0\0"[..])
                .is_err()
        );
        assert!(
            read_rsync_arguments(
                &mut &b"rsync\0--server\0-lHtprRze.iLsfxCIvu\0--daemon\0.\0.\0\0"[..]
            )
            .is_err()
        );
    }
}
