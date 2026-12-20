//! `prodip update`: downloads the newest binary and its minisign signature,
//! checks the signature, and swaps the binary in one rename (decisions D-009
//! and D-014). Nothing is touched unless the signature is good.

use std::fs::{self, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use minisign_verify::{PublicKey, Signature};

use crate::{Context, Error, Result};

/// Where a release lives and the key it must be signed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub binary_url: String,
    pub signature_url: String,
    /// The base64 line of a minisign public key, such as `RWQ...`.
    pub public_key: String,
}

/// Replaces `current_exe` with the signed binary from `source`.
///
/// # Errors
/// Fails on a download error, a bad signature, or a failed write or rename.
pub async fn update(source: &Source, current_exe: &Path) -> Result<String> {
    let binary = download(&source.binary_url).await?;
    let signature = download(&source.signature_url).await?;
    let signature =
        String::from_utf8(signature).map_err(|_| Error::new("the signature file is not text"))?;
    verify(&source.public_key, &binary, &signature)?;
    let new_path = beside(current_exe, ".new");
    write_executable(&new_path, &binary)?;
    #[cfg(windows)]
    move_aside(current_exe)?;
    // A rename within one folder is atomic: the old binary stays whole until
    // the new one replaces it, and a running Prodip keeps its open copy.
    fs::rename(&new_path, current_exe).context(format!("replacing {}", current_exe.display()))?;
    Ok(format!(
        "Updated {} ({} bytes, signature checked). Restart Prodip to use the new version.",
        current_exe.display(),
        binary.len()
    ))
}

async fn download(url: &str) -> Result<Vec<u8>> {
    let response = reqwest::get(url)
        .await
        .context(format!("downloading {url}"))?;
    let response = response
        .error_for_status()
        .context(format!("downloading {url}"))?;
    let bytes = response
        .bytes()
        .await
        .context(format!("downloading {url}"))?;
    Ok(bytes.to_vec())
}

fn verify(public_key: &str, binary: &[u8], signature: &str) -> Result<()> {
    let key = PublicKey::from_base64(public_key.trim())
        .map_err(|error| Error::new(format!("reading the release public key: {error}")))?;
    let signature = Signature::decode(signature)
        .map_err(|error| Error::new(format!("reading the signature: {error}")))?;
    // Legacy signatures are plain Ed25519 over the whole file, still sound;
    // minisign makes them for files signed with `-l` and by old versions.
    key.verify(binary, &signature, true).map_err(|error| {
        Error::new(format!(
            "the release signature does not match, nothing was changed: {error}"
        ))
    })
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Windows cannot replace the file of a running program but can rename it,
/// so the running binary moves to `.old`; the next update deletes that.
#[cfg(windows)]
fn move_aside(current_exe: &Path) -> Result<()> {
    let old = beside(current_exe, ".old");
    if old.exists() {
        fs::remove_file(&old).context(format!("deleting {}", old.display()))?;
    }
    fs::rename(current_exe, &old).context(format!("moving {} aside", current_exe.display()))
}

fn write_executable(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o755);
    let mut file = options
        .open(path)
        .context(format!("creating {}", path.display()))?;
    file.write_all(bytes)
        .context(format!("writing {}", path.display()))?;
    file.sync_all()
        .context(format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::{self, Route};

    // The key and signature of the file content "test", from minisign-verify's
    // own test (src/lib.rs, `fn verify`, version 0.3.2).
    const PUBLIC_KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    const SIGNATURE: &str = "untrusted comment: signature from minisign secret key
RWQf6LRCGA9i59SLOFxz6NxvASXDJeRtuZykwQepbDEGt87ig1BNpWaVWuNrm73YiIiJbq71Wi+dP9eKL8OC351vwIasSSbXxwA=
trusted comment: timestamp:1555779966\tfile:test
QtKMXWyYcwdpZAlPF7tE2ENJkRd1ujvKjlj1m9RtHTBnZPa5WKU5uWRs5GoP5M/VqE81QFuMKI5k/SfNQUaOAA==";

    async fn source_serving(binary: &'static str) -> Source {
        let routes = vec![
            Route::new("GET /prodip", 200, binary),
            Route::new("GET /prodip.minisig", 200, SIGNATURE),
        ];
        let (address, _) = test_server::start(routes).await;
        Source {
            binary_url: format!("{address}/prodip"),
            signature_url: format!("{address}/prodip.minisig"),
            public_key: PUBLIC_KEY.to_string(),
        }
    }

    fn old_binary(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("prodip-update-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("prodip");
        fs::write(&exe, "old").unwrap();
        exe
    }

    #[tokio::test]
    async fn a_signed_binary_replaces_the_old_one() {
        let exe = old_binary("good");
        let message = update(&source_serving("test").await, &exe).await.unwrap();
        assert!(message.starts_with("Updated "), "{message}");
        assert_eq!(fs::read_to_string(&exe).unwrap(), "test");
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&exe).unwrap().permissions())
                & 0o777,
            0o755
        );
        assert!(!beside(&exe, ".new").exists());
        fs::remove_dir_all(exe.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn a_bad_signature_touches_nothing() {
        let exe = old_binary("bad");
        let error = update(&source_serving("Test").await, &exe)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("the release signature does not match"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&exe).unwrap(), "old");
        assert!(!beside(&exe, ".new").exists());
        fs::remove_dir_all(exe.parent().unwrap()).unwrap();
    }
}
