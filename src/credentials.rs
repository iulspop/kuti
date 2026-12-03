use crate::Result;
use base64::{Engine, engine::general_purpose};
use reqwest::{Url, blocking::Client, redirect::Policy};
use ring::{rand::SystemRandom, signature};
use serde::Deserialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{env, fs};

pub type Secrets = BTreeMap<String, String>;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub orb_machine: Option<String>,
    secrets: ProviderConfig,
    development_secrets: BTreeMap<String, String>,
    github_app: Option<GitHubApp>,
    github_tokens: BTreeMap<String, String>,
}

#[derive(Default, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ProviderConfig {
    #[default]
    Environment,
    Infisical {
        #[serde(default = "infisical_url")]
        url: String,
        project_id: String,
        environment: String,
        #[serde(default = "root_path")]
        secret_path: String,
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
    project_id: &'a str,
    environment: &'a str,
    secret_path: &'a str,
}

impl SecretsProvider for Infisical<'_> {
    fn resolve(&self, names: &BTreeSet<&str>) -> Result<Secrets> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Login {
            access_token: String,
        }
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
        let base = Url::parse(self.url).map_err(|_| "invalid Infisical URL in Kuti config")?;
        if base.scheme() != "https"
            || base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
        {
            return Err("Infisical URL must be an HTTPS URL without user credentials".into());
        }
        let client_id = required_env("INFISICAL_CLIENT_ID")?;
        let client_secret = required_env("INFISICAL_CLIENT_SECRET")?;
        let auth = self
            .client
            .post(base.join("/api/v1/auth/universal-auth/login")?)
            .json(&json!({ "clientId": client_id, "clientSecret": client_secret }));
        let login: Login = request(auth, "Infisical login")?;

        let mut values = Secrets::new();
        for &name in names {
            let mut url = base.join("/api/v4/secrets/")?;
            url.path_segments_mut()
                .map_err(|_| "invalid Infisical URL")?
                .pop_if_empty()
                .push(name);
            let get = self
                .client
                .get(url)
                .bearer_auth(&login.access_token)
                .query(&[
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
            "KUTI_GITHUB_TOKEN",
        ];
        if matches!(self.secrets, ProviderConfig::Environment) {
            variables.extend(self.development_secrets.values().map(String::as_str));
            variables.extend(self.github_tokens.values().map(String::as_str));
            if let Some(app) = &self.github_app {
                variables.push(&app.private_key);
            }
        }
        variables
    }

    pub fn credentials(
        &self,
        repos: &BTreeMap<String, Vec<String>>,
        launch: bool,
        write: bool,
    ) -> Result<Credentials> {
        if self.github_app.is_some() && !self.github_tokens.is_empty() {
            return Err("configure either github_app or github_tokens in Kuti config".into());
        }
        if write && self.github_app.is_none() {
            return Err(
                "--write requires a GitHub App configured with Contents write access".into(),
            );
        }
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
        for (owner, reference) in &self.github_tokens {
            require_owner(repos, owner)?;
            names.insert(reference.as_str());
        }
        if let Some(app) = &self.github_app {
            if app.installations.is_empty() {
                return Err("github_app needs at least one GitHub installation".into());
            }
            for owner in app.installations.keys() {
                require_owner(repos, owner)?;
            }
            names.insert(app.private_key.as_str());
        }
        if let Some(name) = names.iter().find(|name| {
            name.is_empty()
                || name.len() > 200
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                || **name == "."
                || **name == ".."
        }) {
            return Err(format!("invalid secret reference: {name}").into());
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
                project_id,
                environment,
                secret_path,
            } => Infisical {
                client: &client,
                url,
                project_id,
                environment,
                secret_path,
            }
            .resolve(&names)?,
        };

        let application = if launch {
            self.development_secrets
                .iter()
                .map(|(key, reference)| Ok((key.clone(), lookup(&secrets, reference)?.to_owned())))
                .collect::<Result<Secrets>>()?
        } else {
            Secrets::new()
        };
        let mut github = Secrets::new();
        if let Some(app) = &self.github_app {
            let jwt = github_jwt(&app.client_id, lookup(&secrets, &app.private_key)?)?;
            for (owner, id) in &app.installations {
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
            for (owner, reference) in &self.github_tokens {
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
        Ok(Credentials {
            application,
            github,
        })
    }
}

fn require_owner(repos: &BTreeMap<String, Vec<String>>, owner: &str) -> Result<()> {
    if repos.contains_key(owner) {
        Ok(())
    } else {
        Err(format!("no repositories in this workspace for GitHub owner {owner}").into())
    }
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
