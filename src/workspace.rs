use crate::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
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
        let filenames = fs::read_dir(&root)
            .map_err(|err| {
                format!(
                    "cannot read workspace definitions at {}: {err}",
                    root.display()
                )
            })?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<std::io::Result<BTreeSet<_>>>()?;
        let mut files = Vec::new();
        for path in [format!("{name}.nix"), format!("{name}-repositories.json")] {
            if !filenames.contains(OsStr::new(&path)) {
                return Err(format!(
                    "workspace file {} was not found with that exact casing",
                    root.join(&path).display()
                )
                .into());
            }
            let contents = fs::read_to_string(root.join(&path)).map_err(|err| {
                format!(
                    "cannot read workspace file {}: {err}",
                    root.join(&path).display()
                )
            })?;
            files.push((format!("workspaces/{path}"), contents));
        }
        let source_prefix = format!("{name}-source-");
        for filename in &filenames {
            let Some(path) = filename.to_str() else {
                continue;
            };
            let Some(suffix) = path.strip_prefix(&source_prefix) else {
                continue;
            };
            if suffix.is_empty()
                || !suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
                || suffix.ends_with(".nix")
                || !fs::symlink_metadata(root.join(path))?.is_file()
            {
                return Err(format!("invalid workspace source file: {path}").into());
            }
            let contents = fs::read_to_string(root.join(path))?;
            if contents.contains('\0') {
                return Err(format!("workspace source file must be text: {path}").into());
            }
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
    name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}
