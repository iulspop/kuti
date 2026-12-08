use crate::Result;
use crate::host::RexEndpoint;
use serde_json::{Value, json};
use std::env;
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::Duration;

pub fn show_session(target: &RexEndpoint, session_id: &str, window_id: &str) -> Result<()> {
    let rex = Rex::find();
    let endpoint = target.address.as_str();
    let hosts = rex.register_host(endpoint, &target.label)?;

    let mut app = rex.mac_client(Some(endpoint))?;
    if app.is_none() {
        let local = rex
            .mac_client(None)?
            .ok_or("open the Rex app to view the session")?;
        let session = rex.local_session()?;
        let connection = rex.connect_host(&local, &hosts, session.as_deref());
        #[cfg(target_os = "macos")]
        let connection = match connection {
            Err(err) if err.to_string().contains("isn't available here right now") => {
                rex.connect_from_host_settings(&local, &hosts)
            }
            result => result,
        };
        for _ in 0..5 {
            thread::sleep(Duration::from_millis(200));
            app = rex.mac_client(Some(endpoint))?;
            if app.is_some() {
                break;
            }
        }
        if app.is_none() {
            connection?;
        }
    }
    let app = app.ok_or("Rex is still connecting to the workspace host")?;
    rex.run(&[
        "-S",
        endpoint,
        "-C",
        &app,
        "do",
        "session.select",
        "--session",
        session_id,
        &format!("session_id={session_id}"),
        &format!("window_id={window_id}"),
    ])?;
    Ok(())
}

struct Rex(PathBuf);

impl Rex {
    fn find() -> Self {
        let installed = env::var_os("PATH")
            .is_some_and(|path| env::split_paths(&path).any(|dir| dir.join("rex").is_file()));
        if installed {
            Self("rex".into())
        } else {
            Self("/Applications/Rex.app/Contents/Helpers/Rex Server.rex/Contents/MacOS/rex".into())
        }
    }

    fn register_host(&self, endpoint: &str, label: &str) -> Result<Vec<String>> {
        let hosts = self.hosts_for(endpoint, label)?;
        if !hosts.is_empty() {
            return Ok(hosts);
        }
        let host = json!({ "host": { "label": label, "endpoints": [endpoint], "icon": "globe" } });
        match self.json(&["api", "call", "hosts.put", &host.to_string()]) {
            Ok(result) => Ok(vec![field(&result["host"], "label")?.to_owned()]),
            Err(err) => {
                let hosts = self.hosts_for(endpoint, label)?;
                if hosts.is_empty() {
                    Err(err)
                } else {
                    Ok(hosts)
                }
            }
        }
    }

    fn hosts_for(&self, endpoint: &str, preferred_label: &str) -> Result<Vec<String>> {
        let hosts = self.json(&["api", "call", "hosts.list"])?;
        let mut labels: Vec<String> = hosts["hosts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|host| {
                host["endpoints"].as_array().is_some_and(|endpoints| {
                    endpoints
                        .iter()
                        .any(|value| value.as_str() == Some(endpoint))
                })
            })
            .filter_map(|host| host["label"].as_str().map(str::to_owned))
            .collect();
        labels.sort_by_key(|label| !label.eq_ignore_ascii_case(preferred_label));
        Ok(labels)
    }

    fn connect_host(&self, client: &str, hosts: &[String], session: Option<&str>) -> Result<()> {
        let mut result = Err("Rex did not return a saved workspace host".into());
        for host in hosts {
            let host_arg = format!("host={host}");
            let mut args = vec!["-C", client, "do", "client.host.connect", &host_arg];
            if let Some(id) = session {
                args.extend(["--session", id]);
            }
            result = self.run(&args).map(|_| ());
            if result.is_ok() {
                break;
            }
        }
        result
    }

    #[cfg(target_os = "macos")]
    fn connect_from_host_settings(&self, client: &str, hosts: &[String]) -> Result<()> {
        // On macOS, the Connect Host action can require the Remote Hosts settings context.
        let status = Command::new("/usr/bin/open")
            .arg("rex://settings/remote-hosts")
            .status()?;
        if !status.success() {
            return Err("could not open Rex Remote Hosts settings".into());
        }
        thread::sleep(Duration::from_millis(250));
        self.connect_host(client, hosts, None)
    }

    fn local_session(&self) -> Result<Option<String>> {
        if let Ok(block) = env::var("REX_BLOCK")
            && let Ok(session) = self.json(&["session", "inspect", &block, "--json"])
        {
            return Ok(Some(field(&session, "session_id")?.to_owned()));
        }
        let sessions = self.json(&["ls", "--json"])?;
        Ok(sessions["sessions"][0]["session_id"]
            .as_str()
            .map(str::to_owned))
    }

    fn mac_client(&self, endpoint: Option<&str>) -> Result<Option<String>> {
        let mut args = Vec::new();
        if let Some(endpoint) = endpoint {
            args.extend(["-S", endpoint]);
        }
        args.extend(["client", "ls", "--json"]);
        let clients = self.json(&args)?;
        Ok(clients["clients"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|client| {
                if client["connection_state"] == "connected"
                    && client["info"]["kind"] == "app"
                    && client["info"]["platform"] == "macos"
                {
                    client["client_id"].as_str().map(str::to_owned)
                } else {
                    None
                }
            }))
    }

    fn json(&self, args: &[&str]) -> Result<Value> {
        Ok(serde_json::from_slice(&self.run(args)?)?)
    }

    fn run(&self, args: &[&str]) -> Result<Vec<u8>> {
        let timeout = if args.contains(&"-S") { "15s" } else { "3s" };
        let output = Command::new(&self.0)
            .args(["--timeout", timeout])
            .args(args)
            .env_remove("REX_SERVER")
            .env_remove("REX_CLIENT")
            .env_remove("REX_BLOCK")
            .output()
            .map_err(|err| format!("could not run the Rex CLI: {err}"))?;
        if !output.status.success() {
            let message = String::from_utf8_lossy(&output.stderr);
            let message = message.trim();
            return Err(message
                .strip_prefix("Error: ")
                .unwrap_or(message)
                .to_owned()
                .into());
        }
        Ok(output.stdout)
    }
}

fn field<'a>(value: &'a Value, name: &str) -> Result<&'a str> {
    value[name]
        .as_str()
        .ok_or_else(|| format!("Rex response did not include {name}").into())
}
