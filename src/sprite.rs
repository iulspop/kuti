use crate::Result;
use crate::host::{Backend, Host, HostStatus, HostTarget, Input, RexEndpoint};
use crate::process;
use serde::Deserialize;
use std::env;
use std::ffi::OsStr;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const PREPARE: &str = r#"
if ! command -v nix >/dev/null; then
  if [[ ! -d /nix ]]; then
    sudo -n install -d -o "$(id -u)" -g "$(id -g)" /nix
  fi
  curl -fsSL https://releases.nixos.org/nix/nix-2.36.0/install | sh -s -- --no-daemon --no-modify-profile
fi
nix --version >/dev/null
"#;

const SSH_IDENTITY: &str = "kuti-sprite-ed25519";

pub struct Sprite {
    organization: String,
    name: String,
}

#[derive(Deserialize)]
struct SpriteList {
    org: Organization,
    sprites: Vec<SpriteRecord>,
}

#[derive(Deserialize)]
struct Organization {
    name: String,
}

#[derive(Deserialize)]
struct SpriteRecord {
    name: String,
    status: Option<String>,
}

impl Sprite {
    pub fn list_hosts() -> Result<Vec<HostStatus>> {
        let SpriteList { org, sprites } = list(&[])?;
        Ok(sprites
            .into_iter()
            .map(|sprite| HostStatus {
                target: HostTarget {
                    backend: Backend::Sprite,
                    machine: format!("{}/{}", org.name, sprite.name),
                },
                state: sprite.status.unwrap_or_else(|| "unknown".to_owned()),
            })
            .collect())
    }

    pub fn new(target: &str) -> Result<Self> {
        let (organization, name) = target
            .split_once('/')
            .filter(|(organization, name)| valid_name(organization) && valid_name(name))
            .ok_or("Sprite targets must be in the form ORGANIZATION/NAME")?;
        Ok(Self {
            organization: organization.to_owned(),
            name: name.to_owned(),
        })
    }

    pub fn selected_organization() -> Result<String> {
        Ok(list(&[])?.org.name)
    }

    pub fn instance_target(organization: &str, instance: &str) -> Result<HostTarget> {
        let prefix = instance.to_ascii_lowercase();
        let prefix = &prefix[..prefix.len().min(32)];
        let suffix = crate::random_id()?;
        Ok(HostTarget {
            backend: Backend::Sprite,
            machine: format!("{organization}/kuti-{prefix}-{}", &suffix[..8]),
        })
    }
}

impl Host for Sprite {
    fn provision(&self) -> Result<()> {
        let sprites = list(&["-o", &self.organization, "--prefix", &self.name])?;
        if !sprites
            .sprites
            .iter()
            .any(|sprite| sprite.name == self.name)
        {
            let output = Command::new("sprite")
                .args([
                    "create",
                    "-o",
                    &self.organization,
                    "--skip-console",
                    &self.name,
                ])
                .stdin(Stdio::null())
                .output()?;
            if !output.status.success() {
                process::show_diagnostics(&output);
                return Err(format!(
                    "could not create {} ({})",
                    self.description(),
                    output.status
                )
                .into());
            }
        }
        Ok(())
    }

    fn single_instance(&self) -> bool {
        true
    }

    fn run_lease_script(&self) -> &str {
        include_str!("../lib/sprite-lease.sh")
    }

    fn prepare(&self) -> Result<()> {
        let args = ["bash", "-euo", "pipefail", "-c", PREPARE].map(OsStr::new);
        let output = self
            .command(&args, Input::None)?
            .stdin(Stdio::null())
            .output()?;
        if !output.status.success() {
            process::show_diagnostics(&output);
            return Err(format!(
                "could not prepare {} ({})",
                self.description(),
                output.status
            )
            .into());
        }
        Ok(())
    }

    fn command(&self, args: &[&OsStr], input: Input) -> Result<Command> {
        let input_flag = match input {
            Input::None => "--no-stdin",
            Input::Stream => "--stdin",
            Input::Terminal => "--tty",
        };
        let mut command = Command::new("sprite");
        command
            .args([
                "exec",
                "-o",
                &self.organization,
                "-s",
                &self.name,
                "--no-port-forward",
                input_flag,
                "--",
            ])
            .args([
                "bash",
                "-c",
                "export PATH=\"$HOME/.nix-profile/bin:$PATH\"; exec \"$@\"",
                "kuti",
            ])
            .args(args);
        Ok(command)
    }

    fn rex_endpoint(&self) -> Result<RexEndpoint> {
        let alias = format!("{}.{}.kuti-sprite", self.name, self.organization);
        let bin = env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .map(|entry| entry.join("sprite"))
            .find(|entry| entry.is_absolute() && entry.is_file())
            .ok_or("could not locate the Sprite CLI on PATH")?;
        let proxy = format!(
            "'{}' proxy --ssh -o {} -s {}",
            bin.to_string_lossy().replace('\'', "'\"'\"'"),
            self.organization,
            self.name
        );
        let previous_entry = format!(
            "Host {alias}\n    User sprite\n    ProxyCommand {proxy}\n    StrictHostKeyChecking accept-new\n    ForwardAgent no\n    BatchMode yes\n\n"
        );
        let home = env::var_os("HOME").ok_or("HOME is required to configure Sprite SSH access")?;
        save_ssh_alias(&PathBuf::from(home).join(".ssh"), &alias, &previous_entry)?;
        Ok(RexEndpoint {
            address: format!("ssh://sprite@{alias}"),
            label: self.name.clone(),
        })
    }

    fn description(&self) -> String {
        format!("Sprite {}/{}", self.organization, self.name)
    }
}

fn list(args: &[&str]) -> Result<SpriteList> {
    let output = Command::new("sprite")
        .args(["list", "--json"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("could not invoke sprite: {err}"))?;
    if !output.status.success() {
        process::show_diagnostics(&output);
        return Err(
            "could not list Sprites. Check sprite login and the selected organization".into(),
        );
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|err| format!("could not read the Sprite inventory: {err}").into())
}

fn save_ssh_alias(directory: &Path, alias: &str, previous_entry: &str) -> Result<()> {
    DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(directory)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(directory.join("kuti-config.lock"))?;
    lock.lock()?;
    let config = directory.join("config");
    let (contents, mode) = match fs::read_to_string(&config) {
        Ok(contents) => (
            contents,
            fs::metadata(&config)?.permissions().mode() & 0o777,
        ),
        Err(err) if err.kind() == io::ErrorKind::NotFound => (String::new(), 0o600),
        Err(err) => return Err(err.into()),
    };
    let Some(updated) = update_ssh_alias(&contents, alias, previous_entry)? else {
        return ensure_ssh_identity(directory);
    };
    if config.is_symlink() {
        return Err(format!(
            "add the Sprite alias to your linked SSH config at {}",
            config.display()
        )
        .into());
    }
    ensure_ssh_identity(directory)?;
    let pending = directory.join(format!(".kuti-config-{}", crate::random_id()?));
    let outcome = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(mode)
            .open(&pending)?;
        file.write_all(updated.as_bytes())?;
        file.sync_all()?;
        fs::rename(&pending, &config)?;
        Ok(())
    })();
    if outcome.is_err() {
        let _ = fs::remove_file(&pending);
    }
    outcome
}

fn update_ssh_alias(contents: &str, alias: &str, previous_entry: &str) -> Result<Option<String>> {
    let marker = format!("# Kuti Sprite {alias}");
    // The Sprite CLI authenticates the proxy. Its SSH handshake also expects a key.
    let entry = format!(
        "{}\n    IdentityAgent none\n    IdentitiesOnly yes\n    IdentityFile ~/.ssh/{SSH_IDENTITY}\n\n",
        previous_entry.trim_end()
    );
    let block_offset = |block: &str| {
        contents.match_indices(block).find_map(|(offset, _)| {
            (offset == 0 || contents.as_bytes()[offset - 1] == b'\n').then_some(offset)
        })
    };
    // Older versions could insert another block between this comment and its Host line.
    if contents.lines().any(|line| line == marker) {
        if block_offset(&entry).is_some() {
            return Ok(None);
        }
        if let Some(offset) = block_offset(previous_entry) {
            let mut updated = contents.to_owned();
            updated.replace_range(offset..offset + previous_entry.len(), &entry);
            return Ok(Some(updated));
        }
    }
    if contents.lines().any(|line| {
        let mut words = line.split_whitespace();
        words
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("host"))
            && words.any(|word| word.eq_ignore_ascii_case(alias))
    }) {
        return Err(format!("SSH already has a different configuration for {alias}").into());
    }
    // Keep global directives before new hosts and keep comments with existing blocks.
    let mut offset = 0;
    let mut last_directive_end = 0;
    for line in contents.split_inclusive('\n') {
        let directive = line.split_whitespace().next().unwrap_or_default();
        if directive.eq_ignore_ascii_case("host") || directive.eq_ignore_ascii_case("match") {
            break;
        }
        offset += line.len();
        if !directive.is_empty() && !directive.starts_with('#') {
            last_directive_end = offset;
        }
    }
    let position = if offset == contents.len() {
        offset
    } else {
        last_directive_end
    };
    let (global, host_entries) = contents.split_at(position);
    Ok(Some(format!("{global}\n{marker}\n{entry}{host_entries}")))
}

fn ensure_ssh_identity(directory: &Path) -> Result<()> {
    let identity = directory.join(SSH_IDENTITY);
    match fs::symlink_metadata(&identity) {
        Ok(metadata) if metadata.is_file() => return Ok(()),
        Ok(_) => return Err(format!("expected an SSH key file at {}", identity.display()).into()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    let output = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "kuti-sprite", "-f"])
        .arg(identity)
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        process::show_diagnostics(&output);
        return Err(format!("could not generate the Sprite SSH key ({})", output.status).into());
    }
    Ok(())
}

fn valid_name(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserting_a_sprite_alias_keeps_the_previous_marker_next_to_its_host() {
        let original = "Include ~/.orbstack/ssh/config\n\nHost *\n    ForwardAgent yes\n";
        let first = "Host first.fixture.kuti-sprite\n    User sprite\n\n";
        let second = "Host second.fixture.kuti-sprite\n    User sprite\n\n";
        let contents = update_ssh_alias(original, "first.fixture.kuti-sprite", first)
            .unwrap()
            .unwrap();
        let contents = update_ssh_alias(&contents, "second.fixture.kuti-sprite", second)
            .unwrap()
            .unwrap();

        assert!(
            contents.contains(
                "# Kuti Sprite first.fixture.kuti-sprite\nHost first.fixture.kuti-sprite"
            )
        );
        assert!(
            contents.contains(
                "# Kuti Sprite second.fixture.kuti-sprite\nHost second.fixture.kuti-sprite"
            )
        );
        assert!(contents.starts_with("Include ~/.orbstack/ssh/config\n"));
        assert!(contents.ends_with("Host *\n    ForwardAgent yes\n"));
    }

    #[test]
    fn an_alias_with_a_displaced_marker_can_be_upgraded_and_reused() {
        let alias = "first.fixture.kuti-sprite";
        let previous = "Host first.fixture.kuti-sprite\n    User sprite\n\n";
        let contents = concat!(
            "# Kuti Sprite first.fixture.kuti-sprite\n\n",
            "Host second.fixture.kuti-sprite\n    User sprite\n\n",
            "Host first.fixture.kuti-sprite\n    User sprite\n\n",
        );
        let upgraded = update_ssh_alias(contents, alias, previous)
            .unwrap()
            .unwrap();

        assert!(upgraded.contains("Host second.fixture.kuti-sprite\n    User sprite\n\n"));
        assert!(upgraded.contains("    IdentityFile ~/.ssh/kuti-sprite-ed25519"));
        assert!(
            update_ssh_alias(&upgraded, alias, previous)
                .unwrap()
                .is_none()
        );
        let modified =
            upgraded.replace("    IdentityAgent none", "    IdentityAgent SSH_AUTH_SOCK");
        assert!(update_ssh_alias(&modified, alias, previous).is_err());
    }
}
