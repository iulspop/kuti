use crate::Result;
use crate::host::HostTarget;
use base64::{Engine, engine::general_purpose};
use reqwest::{Url, blocking::Client, redirect::Policy};
use ring::{rand::SystemRandom, signature};
use serde::Deserialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{env, fs};

pub type Secrets = BTreeMap<String, String>;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub host: Option<HostTarget>,
    pub orb_machine: Option<String>,
    pub guest_rex: Option<bool>,
    guest_identity: Option<GuestIdentity>,
    secrets: ProviderConfig,
    development_secrets: BTreeMap<String, String>,
    github_app: Option<GitHubApp>,
    github_tokens: BTreeMap<String, String>,
    github_write_tokens: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GuestIdentity {
    client_id: String,
    keychain_service: String,
}

#[derive(Default, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ProviderConfig {
    #[default]
    Environment,
    Infisical {
        #[serde(default = "infisical_url")]
        url: String,
        #[serde(default)]
        auth: InfisicalAuth,
        project_id: String,
        environment: String,
        #[serde(default = "root_path")]
        secret_path: String,
    },
}

#[derive(Default, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum InfisicalAuth {
    #[default]
    UniversalAuth,
    Cli {
        profile: String,
        org: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GitHubApp {
    client_id: String,
    private_key: String,
    installations: BTreeMap<String, u64>,
}

pub struct Credentials {
    pub application: Secrets,
    pub github: Secrets,
    pub guest_identity: Option<String>,
    pub guest_github: Secrets,
}

trait SecretsProvider {
    fn resolve(&self, names: &BTreeSet<&str>) -> Result<Secrets>;
}

struct Environment;

impl SecretsProvider for Environment {
    fn resolve(&self, names: &BTreeSet<&str>) -> Result<Secrets> {
        names
            .iter()
            .map(|&name| Ok((name.to_owned(), required_env(name)?)))
            .collect()
    }
}

struct Infisical<'a> {
    client: &'a Client,
    url: &'a str,
    auth: &'a InfisicalAuth,
    project_id: &'a str,
    environment: &'a str,
    secret_path: &'a str,
}

impl SecretsProvider for Infisical<'_> {
    fn resolve(&self, names: &BTreeSet<&str>) -> Result<Secrets> {
        #[derive(Deserialize)]
        struct ReadSecret {
            secret: Secret,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Secret {
            secret_value: String,
            #[serde(default)]
            secret_value_hidden: bool,
        }

        if names.is_empty() {
            return Ok(Secrets::new());
        }
        let base = infisical_base(self.url)?;
        let access_token = self.access_token(&base)?;

        let mut values = Secrets::new();
        for &name in names {
            let mut url = base.join("/api/v4/secrets/")?;
            url.path_segments_mut()
                .map_err(|_| "invalid Infisical URL")?
                .pop_if_empty()
                .push(name);
            let get = self.client.get(url).bearer_auth(&access_token).query(&[
                ("projectId", self.project_id),
                ("environment", self.environment),
                ("secretPath", self.secret_path),
            ]);
            let value: ReadSecret = request(get, &format!("read Infisical secret {name}"))?;
            if value.secret.secret_value_hidden {
                return Err(
                    format!("Infisical identity cannot read the value of secret {name}").into(),
                );
            }
            values.insert(name.to_owned(), value.secret.secret_value);
        }
        Ok(values)
    }
}

impl Infisical<'_> {
    fn access_token(&self, base: &Url) -> Result<String> {
        match self.auth {
            InfisicalAuth::UniversalAuth => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Login {
                    access_token: String,
                }

                let client_id = required_env("INFISICAL_CLIENT_ID")?;
                let client_secret = required_env("INFISICAL_CLIENT_SECRET")?;
                let auth = self
                    .client
                    .post(base.join("/api/v1/auth/universal-auth/login")?)
                    .json(&json!({ "clientId": client_id, "clientSecret": client_secret }));
                let login: Login = request(auth, "Infisical login")?;
                Ok(login.access_token)
            }
            InfisicalAuth::Cli { profile, org } => {
                let output = Command::new("infisical")
                    .args([
                        "user",
                        "get",
                        "token",
                        "--plain",
                        "--silent",
                        "--domain",
                        self.url,
                        "--profile",
                        profile,
                        "--org",
                        org,
                    ])
                    .output()
                    .map_err(|err| format!("could not run the Infisical CLI: {err}"))?;
                let stdout = String::from_utf8(output.stdout).unwrap_or_default();
                let token = stdout.trim();
                if !output.status.success()
                    || token.is_empty()
                    || token.contains(char::is_whitespace)
                {
                    return Err(format!(
                        "could not get an Infisical access token for profile {profile}; check infisical profile list"
                    )
                    .into());
                }
                Ok(token.to_owned())
            }
        }
    }
}

impl Config {
    pub fn load() -> Result<Self> {
        let explicit = env::var_os("KUTI_CONFIG");
        let path = match &explicit {
            Some(path) => path.into(),
            None => crate::xdg_path("XDG_CONFIG_HOME", ".config")?.join("kuti/config.json"),
        };
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|err| format!("invalid Kuti config at {}: {err}", path.display()).into()),
            Err(err) if explicit.is_none() && err.kind() == std::io::ErrorKind::NotFound => {
                Ok(Self::default())
            }
            Err(err) => Err(format!("cannot read {}: {err}", path.display()).into()),
        }
    }

    pub fn launcher_variables(&self) -> Vec<&str> {
        let mut variables = vec![
            "ORBENV",
            "INFISICAL_CLIENT_ID",
            "INFISICAL_CLIENT_SECRET",
            "INFISICAL_TOKEN",
            "KUTI_GITHUB_TOKEN",
            "GH_TOKEN",
            "GITHUB_TOKEN",
        ];
        if matches!(self.secrets, ProviderConfig::Environment) {
            variables.extend(self.development_secrets.values().map(String::as_str));
            variables.extend(self.github_tokens.values().map(String::as_str));
            variables.extend(self.github_write_tokens.values().map(String::as_str));
            if let Some(app) = &self.github_app {
                variables.push(&app.private_key);
            }
        }
        variables
    }

    pub fn default_write(&self) -> bool {
        self.guest_identity.is_some()
    }

    pub fn credentials(
        &self,
        repos: &BTreeMap<String, Vec<String>>,
        launch: bool,
        write: bool,
    ) -> Result<Credentials> {
        if self.github_app.is_some()
            && (!self.github_tokens.is_empty() || !self.github_write_tokens.is_empty())
        {
            return Err(
                "configure either github_app or the GitHub token maps in Kuti config".into(),
            );
        }
        if write && self.github_app.is_none() && self.github_write_tokens.is_empty() {
            return Err(
                "--write requires github_write_tokens or a write-enabled GitHub App".into(),
            );
        }
        let mut github_refs: BTreeMap<_, _> = self.github_tokens.iter().collect();
        if write {
            github_refs.extend(&self.github_write_tokens);
        }
        github_refs.retain(|owner, _| repos.contains_key(*owner));
        if self
            .github_app
            .as_ref()
            .is_some_and(|app| app.installations.is_empty())
        {
            return Err("github_app needs at least one GitHub installation".into());
        }
        let app = self.github_app.as_ref().filter(|app| {
            app.installations
                .keys()
                .any(|owner| repos.contains_key(owner))
        });

        let mut names = BTreeSet::new();
        if launch {
            for (variable, reference) in &self.development_secrets {
                if !environment_name(variable) {
                    return Err(
                        format!("invalid development environment variable: {variable}").into(),
                    );
                }
                names.insert(reference.as_str());
            }
        }
        for reference in github_refs.values() {
            names.insert(reference.as_str());
        }
        if let Some(app) = app {
            names.insert(app.private_key.as_str());
        }
        if let Some(name) = names.iter().find(|name| !valid_reference(name)) {
            return Err(format!("invalid secret reference: {name}").into());
        }

        if launch
            && write
            && let Some(identity) = &self.guest_identity
        {
            let ProviderConfig::Infisical {
                url,
                project_id,
                environment,
                secret_path,
                ..
            } = &self.secrets
            else {
                return Err("guest_identity requires the Infisical secrets provider".into());
            };
            if self.github_app.is_some() || self.github_write_tokens.is_empty() {
                return Err("guest_identity requires github_write_tokens".into());
            }
            let base = infisical_base(url)?;
            let client_secret = identity.client_secret()?;
            return Ok(Credentials {
                application: Secrets::new(),
                github: Secrets::new(),
                guest_identity: Some(
                    json!({
                        "url": base.join("/")?.as_str(),
                        "projectId": project_id,
                        "environment": environment,
                        "secretPath": secret_path,
                        "clientId": identity.client_id,
                        "clientSecret": client_secret,
                        "developmentSecrets": self.development_secrets,
                    })
                    .to_string(),
                ),
                guest_github: github_refs
                    .into_iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            });
        }

        let client = Client::builder()
            .user_agent(concat!("kuti/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(30))
            .redirect(Policy::none())
            .build()?;
        let secrets = match &self.secrets {
            ProviderConfig::Environment => Environment.resolve(&names)?,
            ProviderConfig::Infisical {
                url,
                auth,
                project_id,
                environment,
                secret_path,
            } => Infisical {
                client: &client,
                url,
                auth,
                project_id,
                environment,
                secret_path,
            }
            .resolve(&names)?,
        };

        let mut application = if launch {
            self.development_secrets
                .iter()
                .map(|(key, reference)| Ok((key.clone(), lookup(&secrets, reference)?.to_owned())))
                .collect::<Result<Secrets>>()?
        } else {
            Secrets::new()
        };
        let mut github = Secrets::new();
        if let Some(app) = app {
            let jwt = github_jwt(&app.client_id, lookup(&secrets, &app.private_key)?)?;
            for (owner, id) in app
                .installations
                .iter()
                .filter(|(owner, _)| repos.contains_key(*owner))
            {
                let permissions = if write { "write" } else { "read" };
                let post = client
                    .post(format!(
                        "https://api.github.com/app/installations/{id}/access_tokens"
                    ))
                    .bearer_auth(&jwt)
                    .header("Accept", "application/vnd.github+json")
                    .header("X-GitHub-Api-Version", "2026-03-10")
                    .json(&json!({
                        "repositories": repos[owner],
                        "permissions": {"contents": permissions}
                    }));
                #[derive(Deserialize)]
                struct InstallationToken {
                    token: String,
                }
                let response: InstallationToken =
                    request(post, &format!("mint GitHub token for {owner}"))?;
                github.insert(owner.clone(), response.token);
            }
        } else {
            for (owner, reference) in github_refs {
                github.insert(owner.clone(), lookup(&secrets, reference)?.to_owned());
            }
            if let Ok(token) = env::var("KUTI_GITHUB_TOKEN") {
                for owner in repos.keys() {
                    github.entry(owner.clone()).or_insert_with(|| token.clone());
                }
            }
        }
        for (owner, token) in &github {
            if token.is_empty() || token.contains(['\n', '\r', '\0']) {
                return Err(format!("invalid GitHub token for {owner}").into());
            }
        }
        if launch
            && github.len() == 1
            && let Some(token) = github.values().next()
        {
            application
                .entry("GH_TOKEN".to_owned())
                .or_insert_with(|| token.clone());
        }
        Ok(Credentials {
            application,
            github,
            guest_identity: None,
            guest_github: Secrets::new(),
        })
    }
}

impl GuestIdentity {
    fn client_secret(&self) -> Result<String> {
        let output = Command::new("/usr/bin/security")
            .args([
                "find-generic-password",
                "-s",
                &self.keychain_service,
                "-a",
                &self.client_id,
                "-w",
            ])
            .output()
            .map_err(|err| format!("could not run the macOS Keychain helper: {err}"))?;
        let stdout = String::from_utf8(output.stdout).unwrap_or_default();
        let secret = stdout.trim();
        if !output.status.success() || secret.is_empty() {
            return Err(format!(
                "could not read guest identity from Keychain service {}",
                self.keychain_service
            )
            .into());
        }
        Ok(secret.to_owned())
    }
}

fn valid_reference(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !matches!(name, "." | "..")
}

fn infisical_base(url: &str) -> Result<Url> {
    let base = Url::parse(url).map_err(|_| "invalid Infisical URL in Kuti config")?;
    if base.scheme() != "https"
        || base.host_str().is_none()
        || !base.username().is_empty()
        || base.password().is_some()
    {
        return Err("Infisical URL must be an HTTPS URL without user credentials".into());
    }
    Ok(base)
}

fn request<T: serde::de::DeserializeOwned>(
    request: reqwest::blocking::RequestBuilder,
    action: &str,
) -> Result<T> {
    let response = request.send().map_err(|err| format!("{action}: {err}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{action}: HTTP {status}").into());
    }
    response
        .json()
        .map_err(|_| format!("{action}: unexpected response format").into())
}

fn github_jwt(client_id: &str, pem: &str) -> Result<String> {
    let pem = pem.trim();
    let (label, pkcs8) = if pem.starts_with("-----BEGIN RSA PRIVATE KEY-----") {
        ("RSA PRIVATE KEY", false)
    } else {
        ("PRIVATE KEY", true)
    };
    let start = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let body = pem
        .strip_prefix(&start)
        .and_then(|value| value.strip_suffix(&end))
        .ok_or("GitHub App key must be an unencrypted PEM private key")?;
    let encoded: String = body.split_ascii_whitespace().collect();
    let der = general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| "invalid GitHub App PEM encoding")?;
    let pair = if pkcs8 {
        signature::RsaKeyPair::from_pkcs8(&der)
    } else {
        signature::RsaKeyPair::from_der(&der)
    }
    .map_err(|_| "invalid GitHub App RSA key")?;

    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let encode = &general_purpose::URL_SAFE_NO_PAD;
    let header = encode.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = encode.encode(serde_json::to_vec(
        &json!({"iat": now.saturating_sub(60), "exp": now + 540, "iss": client_id}),
    )?);
    let signed = format!("{header}.{claims}");
    let mut signature = vec![0; pair.public().modulus_len()];
    pair.sign(
        &signature::RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        signed.as_bytes(),
        &mut signature,
    )
    .map_err(|_| "could not sign GitHub App JWT")?;
    Ok(format!("{signed}.{}", encode.encode(signature)))
}

fn lookup<'a>(values: &'a Secrets, name: &str) -> Result<&'a str> {
    values
        .get(name)
        .map(String::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("secret {name} is missing or empty").into())
}

fn required_env(name: &str) -> Result<String> {
    env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("set {name} in the launcher environment").into())
}

fn environment_name(name: &str) -> bool {
    let mut chars = name.bytes();
    chars
        .next()
        .is_some_and(|byte| byte.is_ascii_uppercase() || byte == b'_')
        && chars.all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
        && !["KUTI_", "GIT_CONFIG_", "INFISICAL_", "BASH_"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        && !matches!(
            name,
            "PATH" | "HOME" | "SHELL" | "ENV" | "BASHOPTS" | "SHELLOPTS"
        )
}

fn infisical_url() -> String {
    "https://us.infisical.com".to_owned()
}
fn root_path() -> String {
    "/".to_owned()
}
