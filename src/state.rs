use crate::Result;
use crate::host::HostTarget;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Creating,
    Ready,
    Failed,
    Deleting,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Creating => "creating",
            Self::Ready => "ready",
            Self::Failed => "failed",
            Self::Deleting => "deleting",
        }
    }
}

#[derive(Deserialize, Serialize)]
pub struct Instance {
    pub id: String,
    #[serde(flatten)]
    pub host: HostTarget,
    pub status: Status,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub provision_pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<crate::harness::Assessment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_host: Option<HostTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sprite_host: Option<HostTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_sprite: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer: Option<Transfer>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Transfer {
    pub id: String,
    pub destination: HostTarget,
    #[serde(default)]
    pub publishing: bool,
}

impl Instance {
    pub fn status_label(&self) -> &'static str {
        if self.transfer.is_some() {
            "moving"
        } else {
            self.status.label()
        }
    }

    pub fn workspace_name(&self) -> &str {
        self.id.rsplit_once('-').expect("validated instance ID").0
    }

    pub fn workspace_path(&self) -> String {
        format!("workspaces/{}/{}", self.workspace_name(), self.id)
    }

    pub fn other_hosts(&self) -> impl Iterator<Item = &HostTarget> {
        let saved = [self.local_host.as_ref(), self.sprite_host.as_ref()];
        let pending = self
            .transfer
            .as_ref()
            .map(|transfer| &transfer.destination)
            .filter(|host| !saved.contains(&Some(*host)));
        saved
            .into_iter()
            .chain([pending])
            .flatten()
            .filter(|host| *host != &self.host)
    }
}

pub struct Store(PathBuf);

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Self(root)
    }

    pub fn check_machine_workspace(&self, host: &HostTarget, workspace: &str) -> Result<()> {
        if let Some(instance) = self
            .list()?
            .into_iter()
            .find(|instance| &instance.host == host && instance.workspace_name() != workspace)
        {
            return Err(format!(
                "Machine {} belongs to workspace {}. Use another machine for {workspace}.",
                host.machine,
                instance.workspace_name()
            )
            .into());
        }
        Ok(())
    }

    pub fn allocate(
        &self,
        workspace: &str,
        provision_pending: bool,
        mut select_host: impl FnMut(&str) -> Result<Option<HostTarget>>,
    ) -> Result<(Instance, File)> {
        fs::create_dir_all(&self.0)?;
        for number in 1..=u64::MAX {
            let id = format!("{workspace}-{number}");
            let directory = self.directory(&id)?;
            match fs::create_dir(&directory) {
                Ok(()) => (),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err.into()),
            }
            let lock = self.lock(&id)?;
            let host = match select_host(&id) {
                Ok(Some(host)) => host,
                unavailable => {
                    fs::remove_dir(&directory)?;
                    unavailable?;
                    continue;
                }
            };
            let instance = Instance {
                id,
                host,
                status: Status::Creating,
                provision_pending,
                harness: None,
                local_host: None,
                sprite_host: None,
                staged_sprite: None,
                transfer: None,
            };
            self.save(&instance)?;
            return Ok((instance, lock));
        }
        Err(format!("no instance numbers available for {workspace}").into())
    }

    pub fn lock(&self, id: &str) -> Result<File> {
        self.lock_if_present(id)?
            .ok_or_else(|| format!("cannot open instance {id}: instance does not exist").into())
    }

    pub fn lock_if_present(&self, id: &str) -> Result<Option<File>> {
        let directory = self.directory(id)?;
        if !directory.is_dir() {
            return Ok(None);
        }
        // A reusable ID keeps its lock when its instance directory is removed.
        let locks = self.0.join(".locks");
        fs::create_dir_all(&locks)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(locks.join(instance_key(id)))
            .map_err(|err| format!("cannot open instance {id}: {err}"))?;
        lock.lock()?;
        Ok(directory.is_dir().then_some(lock))
    }

    pub fn save(&self, instance: &Instance) -> Result<()> {
        let dir = self.directory(&instance.id)?;
        let pending = dir.join("instance.json.pending");
        let mut file = File::create(&pending)?;
        serde_json::to_writer_pretty(&mut file, instance)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        fs::rename(pending, dir.join("instance.json"))?;
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<Instance> {
        self.find(id)?
            .ok_or_else(|| format!("cannot read instance {id}: instance does not exist").into())
    }

    pub fn find(&self, id: &str) -> Result<Option<Instance>> {
        let path = self.directory(id)?.join("instance.json");
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("cannot read instance {id}: {err}").into()),
        };
        let instance: Instance = serde_json::from_reader(file)
            .map_err(|err| format!("invalid instance state at {}: {err}", path.display()))?;
        if instance.id != id {
            return Err(format!("instance state ID does not match {id}").into());
        }
        Ok(Some(instance))
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        fs::remove_dir_all(self.directory(id)?)
            .map_err(|err| format!("cannot remove instance record {id}: {err}").into())
    }

    pub fn list(&self) -> Result<Vec<Instance>> {
        let entries = match fs::read_dir(&self.0) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        let mut instances = Vec::new();
        for entry in entries {
            let entry = entry?;
            if let Some(id) = entry.file_name().to_str().and_then(instance_id)
                && entry.path().is_dir()
                && let Some(instance) = self.find(&id)?
            {
                instances.push(instance);
            }
        }
        instances.sort_by(|a, b| {
            a.workspace_name()
                .cmp(b.workspace_name())
                .then_with(|| instance_number(&a.id).cmp(&instance_number(&b.id)))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(instances)
    }

    fn directory(&self, id: &str) -> Result<PathBuf> {
        if !valid_id(id) {
            return Err(format!("invalid instance ID: {id}").into());
        }
        Ok(self.0.join(instance_key(id)))
    }
}

// Encode uppercase letters in disk keys so case-insensitive volumes preserve distinct IDs.
// The keys for existing lowercase IDs stay the same.
fn instance_key(id: &str) -> String {
    let mut key = String::with_capacity(id.len());
    for character in id.chars() {
        if character.is_ascii_uppercase() {
            key.push('~');
            key.push(character.to_ascii_lowercase());
        } else {
            key.push(character);
        }
    }
    key
}

fn instance_id(key: &str) -> Option<String> {
    let mut id = String::with_capacity(key.len());
    let mut characters = key.chars();
    while let Some(character) = characters.next() {
        if character == '~' {
            id.push(
                characters
                    .next()
                    .filter(char::is_ascii_lowercase)?
                    .to_ascii_uppercase(),
            );
        } else {
            id.push(character);
        }
    }
    (valid_id(&id) && instance_key(&id) == key).then_some(id)
}

fn valid_id(id: &str) -> bool {
    id.rsplit_once('-').is_some_and(|(name, suffix)| {
        crate::workspace::valid_name(name)
            && (parse_number(suffix).is_some()
                || (suffix.len() == 16 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())))
    })
}

fn instance_number(id: &str) -> u64 {
    id.rsplit_once('-')
        .and_then(|(_, suffix)| parse_number(suffix))
        .unwrap_or(u64::MAX)
}

fn parse_number(suffix: &str) -> Option<u64> {
    if suffix
        .as_bytes()
        .first()
        .is_some_and(|byte| (b'1'..=b'9').contains(byte))
    {
        suffix.parse().ok()
    } else {
        None
    }
}
