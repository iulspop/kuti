use crate::Result;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::{env, fs};

pub struct Workspace {
    pub name: String,
    pub files: Vec<(String, String)>,
    pub github_repos: BTreeMap<String, Vec<String>>,
}

impl Workspace {
    pub fn load(name: &str) -> Result<Self> {
        if !valid_name(name) {
            return Err(format!("invalid workspace name: {name}").into());
        }
        let root = env::var_os("KUTI_WORKSPACES_DIR")
            .map_or_else(|| PathBuf::from("workspaces"), PathBuf::from);
        let mut files = Vec::new();
        for path in [format!("{name}.nix"), format!("{name}-repositories.json")] {
            let contents = fs::read_to_string(root.join(&path)).map_err(|err| {
                format!(
                    "cannot read workspace file {}: {err}",
                    root.join(&path).display()
                )
            })?;
            files.push((format!("workspaces/{path}"), contents));
        }
        let manifest: BTreeMap<String, String> = serde_json::from_str(&files[1].1)
            .map_err(|err| format!("invalid repositories manifest for {name}: {err}"))?;
        let mut github_repos = BTreeMap::<String, Vec<String>>::new();
        for (directory, url) in manifest {
            if directory.is_empty()
                || directory.starts_with('.')
                || directory.starts_with('-')
                || !directory
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            {
                return Err(format!("invalid checkout directory in {name}: {directory}").into());
            }
            if let Some((owner, repo)) = url
                .strip_prefix("https://github.com/")
                .and_then(|path| path.split_once('/'))
                && let Some(repo) = repo.strip_suffix(".git")
            {
                github_repos
                    .entry(owner.to_ascii_lowercase())
                    .or_default()
                    .push(repo.to_owned());
            }
        }
        Ok(Self {
            name: name.to_owned(),
            files,
            github_repos,
        })
    }
}

pub fn valid_name(name: &str) -> bool {
    name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}
