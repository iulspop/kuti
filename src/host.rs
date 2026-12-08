use crate::Result;
use crate::orbstack::OrbStack;
use crate::sprite::Sprite;
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::process::Command;

#[derive(Clone, Copy, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum Backend {
    #[default]
    #[serde(rename = "orbstack")]
    OrbStack,
    #[serde(rename = "sprite")]
    Sprite,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
pub struct HostTarget {
    #[serde(default)]
    pub backend: Backend,
    pub machine: String,
}

pub struct HostStatus {
    pub target: HostTarget,
    pub state: String,
}

impl HostTarget {
    pub fn parse(value: &str) -> Result<Self> {
        let (backend, machine) = value
            .split_once(':')
            .ok_or("expected orbstack:NAME or sprite:ORGANIZATION/NAME")?;
        let backend = match backend {
            "orbstack" => Backend::OrbStack,
            "sprite" => Backend::Sprite,
            _ => return Err("expected orbstack:NAME or sprite:ORGANIZATION/NAME".into()),
        };
        Ok(Self {
            backend,
            machine: machine.to_owned(),
        })
    }

    pub fn selector(&self) -> String {
        let backend = match self.backend {
            Backend::OrbStack => "orbstack",
            Backend::Sprite => "sprite",
        };
        format!("{backend}:{}", self.machine)
    }

    pub fn connect(&self) -> Result<Box<dyn Host>> {
        let host = self.adapter()?;
        host.prepare()?;
        Ok(host)
    }

    pub fn adapter(&self) -> Result<Box<dyn Host>> {
        match self.backend {
            Backend::OrbStack => Ok(Box::new(OrbStack::new(&self.machine)?)),
            Backend::Sprite => Ok(Box::new(Sprite::new(&self.machine)?)),
        }
    }
}

pub enum Input {
    None,
    Stream,
    Terminal,
}

pub struct RexEndpoint {
    pub address: String,
    pub label: String,
}

pub trait Host {
    fn provision(&self) -> Result<()> {
        Err(format!("Kuti cannot provision {}", self.description()).into())
    }
    fn single_instance(&self) -> bool {
        false
    }
    fn run_lease_script(&self) -> &str {
        "keep_awake() { :; }\nrelease_lease() { :; }"
    }
    fn prepare(&self) -> Result<()>;
    fn command(&self, args: &[&OsStr], input: Input) -> Result<Command>;
    fn rex_endpoint(&self) -> Result<RexEndpoint>;
    fn description(&self) -> String;
}
