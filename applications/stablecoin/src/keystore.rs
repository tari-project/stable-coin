//! Passphrase-encrypted key files.
//!
//! A key file holds the two secrets of an Ootle address (account and view). They are encrypted
//! with XChaCha20-Poly1305 under a key derived from the passphrase with Argon2id.

use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
};

use anyhow::{Context, anyhow, bail};
use argon2::Argon2;
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit},
};
use ootle_rs::{Address, Network, keys::OotleSecretKey};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use tari_crypto::{
    ristretto::RistrettoSecretKey,
    tari_utilities::{ByteArray, Hidden, safe_array::SafeArray},
};

const VERSION: u8 = 1;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
const SECRETS_LEN: usize = 64;
const PASSPHRASE_ENV: &str = "STABLECOIN_PASSPHRASE";

#[derive(Serialize, Deserialize)]
struct KeyFile {
    version: u8,
    network: String,
    /// Not secret, and not trusted: shown by `key show` without the passphrase.
    address: String,
    salt: String,
    nonce: String,
    ciphertext: String,
}

/// Creates a new random key and writes it to `path`, refusing to overwrite an existing file.
pub fn create(path: &Path, network: Network, passphrase: &str) -> anyhow::Result<OotleSecretKey> {
    let mut handle = open_new_key_file(path)?;
    let key = OotleSecretKey::random(network);
    let mut secrets = Hidden::hide(SafeArray::<u8, SECRETS_LEN>::default());
    if let Some(first) = secrets.reveal_mut().get_mut(..32) {
        first.copy_from_slice(key.account_secret().as_bytes());
    }
    if let Some(second) = secrets.reveal_mut().get_mut(32..) {
        second.copy_from_slice(key.view_only_secret().as_bytes());
    }

    let mut salt = [0u8; SALT_LEN];
    let mut nonce = [0u8; NONCE_LEN];
    rand::rng().fill_bytes(&mut salt);
    rand::rng().fill_bytes(&mut nonce);
    let cipher = cipher(passphrase, &salt)?;
    let ciphertext = cipher
        .encrypt(XNonce::from_slice(&nonce), secrets.reveal().as_ref())
        .map_err(|_| anyhow!("Failed to encrypt the key"))?;

    let file = KeyFile {
        version: VERSION,
        network: network.to_string(),
        address: key.to_address().to_string(),
        salt: hex::encode(salt),
        nonce: hex::encode(nonce),
        ciphertext: hex::encode(ciphertext),
    };
    let encoded = serde_json::to_string_pretty(&file)?;
    if let Err(err) = handle
        .write_all(encoded.as_bytes())
        .and_then(|()| handle.sync_all())
    {
        drop(handle);
        let _ = fs::remove_file(path);
        return Err(err).with_context(|| format!("Failed to write {}", path.display()));
    }
    Ok(key)
}

/// Decrypts the key file at `path`.
pub fn open(path: &Path, passphrase: &str) -> anyhow::Result<OotleSecretKey> {
    let file = read(path)?;
    let network: Network = file.network.parse().map_err(|e| anyhow!("{e}"))?;
    validate_recorded_address(&file.address, network)?;
    let salt = hex::decode(&file.salt).context("Invalid salt")?;
    let nonce = hex::decode(&file.nonce).context("Invalid nonce")?;
    let ciphertext = hex::decode(&file.ciphertext).context("Invalid ciphertext")?;
    if salt.len() != SALT_LEN {
        bail!("Invalid salt length");
    }
    if nonce.len() != NONCE_LEN {
        bail!("Invalid nonce length");
    }
    let decrypted = cipher(passphrase, &salt)?
        .decrypt(XNonce::from_slice(&nonce), ciphertext.as_slice())
        .map_err(|_| anyhow!("Wrong passphrase, or the key file is corrupt"))?;
    let secrets = Hidden::hide(decrypted);
    if secrets.reveal().len() != SECRETS_LEN {
        bail!("Unexpected key length");
    }
    let account_bytes = secrets
        .reveal()
        .get(..32)
        .ok_or_else(|| anyhow!("Unexpected key length"))?;
    let view_bytes = secrets
        .reveal()
        .get(32..)
        .ok_or_else(|| anyhow!("Unexpected key length"))?;
    let account =
        RistrettoSecretKey::from_canonical_bytes(account_bytes).map_err(|e| anyhow!("{e}"))?;
    let view = RistrettoSecretKey::from_canonical_bytes(view_bytes).map_err(|e| anyhow!("{e}"))?;
    if account == RistrettoSecretKey::default() || view == RistrettoSecretKey::default() {
        bail!("Key file contains a zero secret key");
    }
    let key = OotleSecretKey::new(network, account, view);
    if key.to_address().to_string() != file.address {
        bail!("Key file address does not match the decrypted key");
    }
    Ok(key)
}

/// The address recorded in the key file, read without the passphrase.
pub fn recorded_address(path: &Path) -> anyhow::Result<String> {
    let file = read(path)?;
    let network: Network = file.network.parse().map_err(|e| anyhow!("{e}"))?;
    validate_recorded_address(&file.address, network)?;
    Ok(file.address)
}

fn validate_recorded_address(raw: &str, expected_network: Network) -> anyhow::Result<()> {
    let address: Address = raw.parse().context("Invalid address in key file")?;
    address
        .validate()
        .context("Invalid public key in key file address")?;
    if address.account_public_key().is_zero() || address.view_only_key().is_zero() {
        bail!("Key file address contains the zero identity key");
    }
    if address.network() != expected_network {
        bail!(
            "Key file address is for {}, expected {expected_network}",
            address.network()
        );
    }
    Ok(())
}

/// Reads the passphrase from `STABLECOIN_PASSPHRASE`, or prompts for it.
pub fn passphrase(confirm: bool) -> anyhow::Result<String> {
    if let Ok(passphrase) = std::env::var(PASSPHRASE_ENV) {
        return Ok(passphrase);
    }
    let passphrase = rpassword::prompt_password("Key passphrase: ")?;
    if confirm && passphrase != rpassword::prompt_password("Repeat passphrase: ")? {
        bail!("The passphrases do not match");
    }
    Ok(passphrase)
}

fn read(path: &Path) -> anyhow::Result<KeyFile> {
    let contents =
        fs::read_to_string(path).with_context(|| format!("Failed to read {}", path.display()))?;
    let file: KeyFile = serde_json::from_str(&contents).context("Not a key file")?;
    if file.version != VERSION {
        bail!("Unsupported key file version {}", file.version);
    }
    Ok(file)
}

fn cipher(passphrase: &str, salt: &[u8]) -> anyhow::Result<XChaCha20Poly1305> {
    let mut key = Hidden::hide(SafeArray::<u8, 32>::default());
    Argon2::default()
        .hash_password_into(passphrase.as_bytes(), salt, key.reveal_mut())
        .map_err(|e| anyhow!("Key derivation failed: {e}"))?;
    Ok(XChaCha20Poly1305::new_from_slice(key.reveal().as_ref())
        .expect("32-byte XChaCha20Poly1305 key"))
}

#[cfg(unix)]
fn open_new_key_file(path: &Path) -> anyhow::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::AlreadyExists {
                anyhow!("{} already exists", path.display())
            } else {
                anyhow::Error::new(err).context(format!("Failed to create {}", path.display()))
            }
        })
}

#[cfg(not(unix))]
fn open_new_key_file(path: &Path) -> anyhow::Result<fs::File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::AlreadyExists {
                anyhow!("{} already exists", path.display())
            } else {
                anyhow::Error::new(err).context(format!("Failed to create {}", path.display()))
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> std::path::PathBuf {
        let mut suffix = [0u8; 8];
        rand::rng().fill_bytes(&mut suffix);
        std::env::temp_dir().join(format!("stablecoin-{name}-{}.key", hex::encode(suffix)))
    }

    #[test]
    fn it_round_trips_a_key() {
        let path = temp_path("roundtrip");
        let created = create(&path, Network::LocalNet, "correct horse").unwrap();
        let opened = open(&path, "correct horse").unwrap();
        assert_eq!(created.to_address(), opened.to_address());
        assert_eq!(
            recorded_address(&path).unwrap(),
            created.to_address().to_string()
        );
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn it_rejects_a_wrong_passphrase_and_refuses_to_overwrite() {
        let path = temp_path("wrong");
        create(&path, Network::LocalNet, "right").unwrap();
        assert!(open(&path, "wrong").is_err());
        assert!(create(&path, Network::LocalNet, "right").is_err());
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn it_detects_tampered_metadata_and_dangling_symlinks() {
        let path = temp_path("tamper");
        create(&path, Network::LocalNet, "secret").unwrap();

        // Tamper network in plaintext JSON while keeping ciphertext intact.
        let mut raw: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        raw.as_object_mut().unwrap().insert(
            "network".to_string(),
            serde_json::Value::String("mainnet".to_string()),
        );
        fs::write(&path, serde_json::to_string_pretty(&raw).unwrap()).unwrap();
        assert!(recorded_address(&path).is_err());
        assert!(open(&path, "secret").is_err());

        // Restore network, tamper recorded address to another valid LocalNet address.
        let attacker = OotleSecretKey::random(Network::LocalNet)
            .to_address()
            .to_string();
        let obj = raw.as_object_mut().unwrap();
        obj.insert(
            "network".to_string(),
            serde_json::Value::String("localnet".to_string()),
        );
        obj.insert("address".to_string(), serde_json::Value::String(attacker));
        fs::write(&path, serde_json::to_string_pretty(&raw).unwrap()).unwrap();
        assert!(open(&path, "secret").is_err());
        fs::remove_file(&path).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode_path = temp_path("mode");
            create(&mode_path, Network::LocalNet, "secret").unwrap();
            let mode = fs::metadata(&mode_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            fs::remove_file(&mode_path).unwrap();

            let target = temp_path("dangling-target");
            let link = temp_path("dangling-link");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert!(create(&link, Network::LocalNet, "secret").is_err());
            assert!(!target.exists());
            fs::remove_file(&link).unwrap();
        }
    }
}
