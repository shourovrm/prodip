//! Logins saved by `/login`, in `<data_dir>/credentials.json`, which only
//! the user can read (mode 0600 on Unix; on Windows the user's profile
//! folder is private already). An API key is kept as it is; the browser
//! sign-ins of `OpenAI` and Claude keep tokens renewed by `login::refresh_openai`
//! and `login::refresh_claude`.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Context, Result, paths};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Credential {
    ApiKey { key: String },
    OAuth(Tokens),
}

/// Tokens from a browser sign-in.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
    /// Seconds since 1970, a few minutes before the real expiry.
    pub expires_at: u64,
    /// The client id the provider issued at sign-in; renewing needs it.
    pub client_id: String,
}

/// Names the kind of login only, so a secret never reaches a log or an error.
impl fmt::Debug for Credential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ApiKey { .. } => formatter.write_str("ApiKey(hidden)"),
            Self::OAuth(_) => formatter.write_str("OAuth(hidden)"),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Credentials {
    /// A random id for this installation, which `OpenAI`'s sign-in asks for.
    pub device_id: String,
    /// Provider id to its login.
    pub logins: BTreeMap<String, Credential>,
}

impl Credentials {
    /// The saved logins; none when the file does not exist yet.
    ///
    /// # Errors
    /// Fails when the file cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path).context(format!("reading {}", path.display()))?;
        serde_json::from_str(&text).context(format!("parsing {}", path.display()))
    }

    /// Writes beside the file and renames, so a crash never leaves half a
    /// file; the new file is created readable by the user alone.
    ///
    /// # Errors
    /// Fails when the file cannot be written.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).context(format!("creating {}", dir.display()))?;
        }
        let partial = path.with_extension("json.partial");
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options
            .open(&partial)
            .context(format!("creating {}", partial.display()))?;
        file.write_all(serde_json::to_string_pretty(self)?.as_bytes())
            .context(format!("writing {}", partial.display()))?;
        fs::rename(&partial, path).context(format!("writing {}", path.display()))
    }
}

/// `<data_dir>/credentials.json`.
///
/// # Errors
/// Fails when the data folder is unknown.
pub fn path() -> Result<PathBuf> {
    Ok(paths::data_dir()?.join("credentials.json"))
}

/// The saved login for a provider, if any.
///
/// # Errors
/// Fails when the file cannot be read.
pub fn saved(provider_id: &str) -> Result<Option<Credential>> {
    Ok(Credentials::load(&path()?)?.logins.remove(provider_id))
}

/// Saves or replaces the login for a provider.
///
/// # Errors
/// Fails when the file cannot be read or written.
pub fn save_login(provider_id: &str, credential: Credential) -> Result<()> {
    let path = path()?;
    let mut credentials = Credentials::load(&path)?;
    credentials
        .logins
        .insert(provider_id.to_string(), credential);
    credentials.save(&path)
}

/// Forgets the login for a provider; false when there was none.
///
/// # Errors
/// Fails when the file cannot be read or written.
pub fn remove_login(provider_id: &str) -> Result<bool> {
    let path = path()?;
    let mut credentials = Credentials::load(&path)?;
    if credentials.logins.remove(provider_id).is_none() {
        return Ok(false);
    }
    credentials.save(&path)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn logins_survive_a_round_trip_in_a_private_file() {
        let dir = std::env::temp_dir().join(format!("prodip-credentials-{}", std::process::id()));
        let path = dir.join("credentials.json");
        let mut credentials = Credentials::load(&path).unwrap();
        assert!(credentials.logins.is_empty());
        credentials.logins.insert(
            "groq".into(),
            Credential::ApiKey {
                key: "gsk-test".into(),
            },
        );
        credentials.save(&path).unwrap();
        let mode =
            std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&path).unwrap().permissions());
        let loaded = Credentials::load(&path).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(mode & 0o777, 0o600);
        assert!(
            loaded.logins["groq"]
                == Credential::ApiKey {
                    key: "gsk-test".into()
                }
        );
    }

    #[test]
    fn debug_output_hides_the_secret() {
        let credential = Credential::ApiKey {
            key: "sk-secret".into(),
        };
        assert_eq!(format!("{credential:?}"), "ApiKey(hidden)");
    }
}
