use crate::{Result, random_id};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Creating,
    Ready,
    Failed,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Creating => "creating",
            Self::Ready => "ready",
            Self::Failed => "failed",
        }
    }
}

#[derive(Deserialize, Serialize)]
pub struct Instance {
    pub id: String,
    pub machine: String,
    pub status: Status,
}

impl Instance {
    pub fn workspace_name(&self) -> &str {
        self.id.rsplit_once('-').expect("validated instance ID").0
    }

    pub fn workspace_path(&self) -> String {
        format!("workspaces/{}/{}", self.workspace_name(), self.id)
    }
}

pub struct Store(PathBuf);

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Self(root)
    }

    pub fn allocate(&self, workspace: &str, machine: &str) -> Result<(Instance, File)> {
        fs::create_dir_all(&self.0)?;
        loop {
            let id = format!("{workspace}-{}", random_id()?);
            match fs::create_dir(self.0.join(&id)) {
                Ok(()) => {
                    let lock = self.lock(&id)?;
                    let instance = Instance {
                        id,
                        machine: machine.to_owned(),
                        status: Status::Creating,
                    };
                    self.save(&instance)?;
                    return Ok((instance, lock));
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err.into()),
            }
        }
    }

    pub fn lock(&self, id: &str) -> Result<File> {
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.directory(id)?.join("lock"))
            .map_err(|err| format!("cannot open instance {id}: {err}"))?;
        lock.lock()?;
        Ok(lock)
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
        let path = self.directory(id)?.join("instance.json");
        let file = File::open(&path).map_err(|err| format!("cannot read instance {id}: {err}"))?;
        let instance: Instance = serde_json::from_reader(file)
            .map_err(|err| format!("invalid instance state at {}: {err}", path.display()))?;
        if instance.id != id {
            return Err(format!("instance state ID does not match {id}").into());
        }
        Ok(instance)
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
            if let Some(id) = entry.file_name().to_str()
                && valid_id(id)
                && entry.path().join("instance.json").is_file()
            {
                instances.push(self.get(id)?);
            }
        }
        instances.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(instances)
    }

    fn directory(&self, id: &str) -> Result<PathBuf> {
        if !valid_id(id) {
            return Err(format!("invalid instance ID: {id}").into());
        }
        Ok(self.0.join(Path::new(id)))
    }
}

fn valid_id(id: &str) -> bool {
    id.rsplit_once('-').is_some_and(|(name, suffix)| {
        crate::workspace::valid_name(name)
            && suffix.len() == 16
            && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}
