use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use crate::sync::crypto::{decrypt, encrypt, VaultKey, KEY_LEN};

const SERVICE_NAME: &str = "azalea";
static KEYS_DIR: OnceLock<PathBuf> = OnceLock::new();
static PASSWORDS_DIR: OnceLock<PathBuf> = OnceLock::new();
static FALLBACK_KEY: OnceLock<VaultKey> = OnceLock::new();

pub fn init_storage(app: &crate::host::AppHandle) -> anyhow::Result<()> {
    let data_dir = app.path().app_data_dir()?;
    let keys_dir = data_dir.join("keys");
    let passwords_dir = data_dir.join("passwords");
    std::fs::create_dir_all(&keys_dir)?;
    std::fs::create_dir_all(&passwords_dir)?;
    KEYS_DIR
        .set(keys_dir)
        .map_err(|_| anyhow::anyhow!("keys storage already initialized"))?;
    PASSWORDS_DIR
        .set(passwords_dir)
        .map_err(|_| anyhow::anyhow!("password storage already initialized"))?;

    let fallback_key = load_or_create_fallback_key(&data_dir)?;
    FALLBACK_KEY
        .set(fallback_key)
        .map_err(|_| anyhow::anyhow!("fallback key already initialized"))?;
    Ok(())
}

fn keys_dir() -> anyhow::Result<&'static Path> {
    KEYS_DIR
        .get()
        .map(PathBuf::as_path)
        .ok_or_else(|| anyhow::anyhow!("keys storage not initialized"))
}

fn passwords_dir() -> anyhow::Result<&'static Path> {
    PASSWORDS_DIR
        .get()
        .map(PathBuf::as_path)
        .ok_or_else(|| anyhow::anyhow!("password storage not initialized"))
}

/// IDs end up as path segments, so anything that could escape the storage
/// directory (`..`, separators, NUL) has to be rejected before the join.
fn safe_id(id: &str) -> anyhow::Result<&str> {
    let valid = !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !valid {
        anyhow::bail!("Invalid identifier");
    }
    Ok(id)
}

fn key_file_path(key_id: &str) -> anyhow::Result<PathBuf> {
    Ok(keys_dir()?.join(format!("{}.enc", safe_id(key_id)?)))
}

fn legacy_key_file_path(key_id: &str) -> anyhow::Result<PathBuf> {
    Ok(keys_dir()?.join(format!("{}.pem", safe_id(key_id)?)))
}

fn host_password_path(host_id: &str) -> anyhow::Result<PathBuf> {
    Ok(passwords_dir()?.join(format!("{}.enc", safe_id(host_id)?)))
}

fn legacy_host_password_path(host_id: &str) -> anyhow::Result<PathBuf> {
    Ok(passwords_dir()?.join(safe_id(host_id)?))
}

#[cfg_attr(not(unix), allow(unused_variables))]
fn restrict_private_file(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Local key used only when the OS keychain is unavailable (headless Linux, no
/// Secret Service daemon). Encrypting with it keeps secrets off disk in the
/// clear; it is not a substitute for the keychain.
fn load_or_create_fallback_key(data_dir: &Path) -> anyhow::Result<VaultKey> {
    use base64::engine::general_purpose::STANDARD as B64;
    use base64::Engine;

    let path = data_dir.join("storage.key");
    if path.exists() {
        let encoded = std::fs::read_to_string(&path)?;
        if let Ok(bytes) = B64.decode(encoded.trim()) {
            if bytes.len() == KEY_LEN {
                let mut key = [0u8; KEY_LEN];
                key.copy_from_slice(&bytes);
                return Ok(key);
            }
        }
    }

    let key = crate::sync::crypto::generate_key();
    std::fs::write(&path, B64.encode(key))?;
    restrict_private_file(&path)?;
    Ok(key)
}

fn fallback_key() -> anyhow::Result<&'static VaultKey> {
    FALLBACK_KEY
        .get()
        .ok_or_else(|| anyhow::anyhow!("secret storage not initialized"))
}

fn write_encrypted(path: &Path, secret: &str) -> anyhow::Result<()> {
    let blob = encrypt(fallback_key()?, secret.as_bytes())?;
    std::fs::write(path, blob)?;
    restrict_private_file(path)?;
    Ok(())
}

fn read_encrypted(path: &Path) -> anyhow::Result<String> {
    let blob = std::fs::read_to_string(path)?;
    let bytes = decrypt(fallback_key()?, &blob)?;
    Ok(String::from_utf8(bytes)?)
}

fn keyring_entry(account: &str) -> anyhow::Result<keyring::Entry> {
    Ok(keyring::Entry::new(SERVICE_NAME, account)?)
}

/// Android/iOS (and other unsupported targets) use keyring's in-memory mock
/// store. `set_password` succeeds but the secret dies with the Entry, so we
/// must never treat that as success or we skip writing the encrypted file.
///
/// `AZALEA_NO_KEYCHAIN=1` keeps to the encrypted files, for desktops whose
/// keychain is broken (and for tests).
fn keyring_persists() -> bool {
    static PERSISTS: OnceLock<bool> = OnceLock::new();
    *PERSISTS.get_or_init(|| {
        std::env::var("AZALEA_NO_KEYCHAIN").as_deref() != Ok("1")
            && matches!(
                keyring::default::default_credential_builder().persistence(),
                keyring::credential::CredentialPersistence::UntilDelete
            )
    })
}

fn keyring_set(account: &str, secret: &str) -> anyhow::Result<()> {
    keyring_entry(account)?.set_password(secret)?;
    Ok(())
}

/// Pauses before asking a keychain that didn't answer again. Its service
/// starts with the desktop session, sometimes after the apps.
const KEYRING_RETRIES: [Duration; 2] = [Duration::from_millis(300), Duration::from_millis(1200)];

/// Reads a secret from the OS keychain, waiting for the user to unlock it if
/// the system asks. `patient` when the secret is known to be there.
fn keyring_get(account: &str, patient: bool) -> Result<Option<String>, keyring::Error> {
    let mut pauses = KEYRING_RETRIES.iter().filter(|_| patient);
    loop {
        match keyring::Entry::new(SERVICE_NAME, account).and_then(|entry| entry.get_password()) {
            Ok(secret) => return Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => return Ok(None),
            Err(err @ keyring::Error::PlatformFailure(_)) => match pauses.next() {
                Some(pause) => std::thread::sleep(*pause),
                None => return Err(err),
            },
            Err(err) => return Err(err),
        }
    }
}

/// Why a secret that is in the keychain can't be read, for people.
fn explain_keyring(err: &keyring::Error) -> String {
    match err {
        keyring::Error::NoStorageAccess(_) => {
            "the system keychain is locked. Unlock it and try again".into()
        }
        err => format!("the system keychain doesn't answer ({err})"),
    }
}

/// Names of the secrets that are in the OS keychain (never their values).
/// Tells "nothing is saved" from "the keychain can't be reached right now",
/// which look the same from outside and must not: one asks for a password,
/// the other already has it.
#[derive(Default)]
struct Ledger {
    path: Option<PathBuf>,
    accounts: BTreeSet<String>,
}

impl Ledger {
    fn open(path: PathBuf) -> Self {
        let accounts = std::fs::read_to_string(&path)
            .map(|text| text.lines().map(str::to_string).collect())
            .unwrap_or_default();
        Self {
            path: Some(path),
            accounts,
        }
    }

    fn has(&self, account: &str) -> bool {
        self.accounts.contains(account)
    }

    fn set(&mut self, account: &str, there: bool) {
        let changed = if there {
            self.accounts.insert(account.to_string())
        } else {
            self.accounts.remove(account)
        };
        let Some(path) = self.path.as_ref().filter(|_| changed) else {
            return;
        };
        let text: String = self.accounts.iter().map(|a| format!("{a}\n")).collect();
        if std::fs::write(path, text).is_ok() {
            let _ = restrict_private_file(path);
        }
    }
}

fn ledger() -> parking_lot::MutexGuard<'static, Ledger> {
    static LEDGER: OnceLock<parking_lot::Mutex<Ledger>> = OnceLock::new();
    LEDGER
        .get_or_init(|| {
            parking_lot::Mutex::new(match passwords_dir() {
                Ok(dir) => Ledger::open(dir.join("in-keychain.txt")),
                Err(_) => Ledger::default(),
            })
        })
        .lock()
}

fn keyring_delete(account: &str) -> anyhow::Result<()> {
    match keyring_entry(account)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn remove_if_present(path: &Path) {
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
}

/// Stores a secret in the OS keychain when it actually persists; otherwise
/// writes an encrypted file under the app data directory.
fn store_secret(
    account: &str,
    encrypted_path: &Path,
    legacy_path: &Path,
    secret: &str,
) -> anyhow::Result<()> {
    if keyring_persists() && keyring_set(account, secret).is_ok() {
        ledger().set(account, true);
        remove_if_present(encrypted_path);
        remove_if_present(legacy_path);
        return Ok(());
    }

    // The file wins over whatever the keychain still has once it's back.
    write_encrypted(encrypted_path, secret)?;
    ledger().set(account, false);
    remove_if_present(legacy_path);
    Ok(())
}

/// Reads a secret, preferring a persistent OS keychain. Secrets found in the
/// legacy plaintext files are migrated into secure storage and removed.
///
/// Fails when the secret is in the keychain and the keychain can't be read,
/// so callers don't take "locked" for "nothing saved".
fn load_secret(
    account: &str,
    encrypted_path: &Path,
    legacy_path: &Path,
) -> anyhow::Result<Option<String>> {
    // Written while the keychain was away, so newer than what is in there.
    if encrypted_path.exists() {
        let secret = read_encrypted(encrypted_path)?;
        if keyring_persists() && keyring_set(account, &secret).is_ok() {
            ledger().set(account, true);
            remove_if_present(encrypted_path);
        }
        return Ok(Some(secret));
    }

    if keyring_persists() {
        let expected = ledger().has(account);
        match keyring_get(account, expected) {
            Ok(Some(secret)) => {
                ledger().set(account, true);
                remove_if_present(legacy_path);
                return Ok(Some(secret));
            }
            Ok(None) => ledger().set(account, false),
            Err(err) if expected => anyhow::bail!(explain_keyring(&err)),
            Err(_) => {}
        }
    }

    if legacy_path.exists() {
        let secret = std::fs::read_to_string(legacy_path)?;
        store_secret(account, encrypted_path, legacy_path, &secret)?;
        return Ok(Some(secret));
    }

    Ok(None)
}

fn delete_secret(account: &str, encrypted_path: &Path, legacy_path: &Path) -> anyhow::Result<()> {
    remove_if_present(encrypted_path);
    remove_if_present(legacy_path);
    if keyring_persists() {
        keyring_delete(account)?;
        ledger().set(account, false);
    }
    Ok(())
}

pub fn store_host_password(host_id: &str, password: &str) -> anyhow::Result<()> {
    store_secret(
        &format!("host-password-{}", safe_id(host_id)?),
        &host_password_path(host_id)?,
        &legacy_host_password_path(host_id)?,
        password,
    )
}

pub fn get_host_password(host_id: &str) -> anyhow::Result<Option<String>> {
    load_secret(
        &format!("host-password-{}", safe_id(host_id)?),
        &host_password_path(host_id)?,
        &legacy_host_password_path(host_id)?,
    )
}

pub fn delete_host_password(host_id: &str) -> anyhow::Result<()> {
    delete_secret(
        &format!("host-password-{}", safe_id(host_id)?),
        &host_password_path(host_id)?,
        &legacy_host_password_path(host_id)?,
    )
}

pub fn store_private_key(key_id: &str, private_key_pem: &str) -> anyhow::Result<()> {
    store_secret(
        &format!("ssh-key-{}", safe_id(key_id)?),
        &key_file_path(key_id)?,
        &legacy_key_file_path(key_id)?,
        private_key_pem,
    )
}

pub fn get_private_key(key_id: &str) -> anyhow::Result<Option<String>> {
    load_secret(
        &format!("ssh-key-{}", safe_id(key_id)?),
        &key_file_path(key_id)?,
        &legacy_key_file_path(key_id)?,
    )
}

pub fn delete_private_key(key_id: &str) -> anyhow::Result<()> {
    delete_secret(
        &format!("ssh-key-{}", safe_id(key_id)?),
        &key_file_path(key_id)?,
        &legacy_key_file_path(key_id)?,
    )
}

fn ai_key_path(provider_id: &str) -> anyhow::Result<PathBuf> {
    Ok(passwords_dir()?.join(format!("ai-{}.enc", safe_id(provider_id)?)))
}

fn legacy_ai_key_path(provider_id: &str) -> anyhow::Result<PathBuf> {
    Ok(passwords_dir()?.join(format!("ai-{}", safe_id(provider_id)?)))
}

pub fn store_ai_api_key(provider_id: &str, api_key: &str) -> anyhow::Result<()> {
    store_secret(
        &format!("ai-key-{}", safe_id(provider_id)?),
        &ai_key_path(provider_id)?,
        &legacy_ai_key_path(provider_id)?,
        api_key,
    )
}

pub fn get_ai_api_key(provider_id: &str) -> anyhow::Result<Option<String>> {
    load_secret(
        &format!("ai-key-{}", safe_id(provider_id)?),
        &ai_key_path(provider_id)?,
        &legacy_ai_key_path(provider_id)?,
    )
}

pub fn delete_ai_api_key(provider_id: &str) -> anyhow::Result<()> {
    delete_secret(
        &format!("ai-key-{}", safe_id(provider_id)?),
        &ai_key_path(provider_id)?,
        &legacy_ai_key_path(provider_id)?,
    )
}

pub fn ai_api_key_present(provider_id: &str) -> anyhow::Result<bool> {
    Ok(get_ai_api_key(provider_id)?.is_some())
}

fn mcp_token_path() -> anyhow::Result<PathBuf> {
    Ok(passwords_dir()?.join("mcp-token.enc"))
}

fn legacy_mcp_token_path() -> anyhow::Result<PathBuf> {
    Ok(passwords_dir()?.join("mcp-token"))
}

pub fn store_mcp_token(token: &str) -> anyhow::Result<()> {
    store_secret(
        "mcp-token",
        &mcp_token_path()?,
        &legacy_mcp_token_path()?,
        token,
    )
}

pub fn get_mcp_token() -> anyhow::Result<Option<String>> {
    load_secret("mcp-token", &mcp_token_path()?, &legacy_mcp_token_path()?)
}

/// Seals text the app keeps on disk (terminal text of saved workspaces) with
/// a key made for this computer and held with the other secrets.
fn local_text_key() -> anyhow::Result<VaultKey> {
    static KEY: OnceLock<VaultKey> = OnceLock::new();
    static MAKING: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _one = MAKING.lock();
    if let Some(key) = KEY.get() {
        return Ok(*key);
    }
    let path = passwords_dir()?.join("local-text.enc");
    let legacy = passwords_dir()?.join("local-text");
    let saved = load_secret("local-text-key", &path, &legacy)?
        .and_then(|hex_key| hex::decode(hex_key.trim()).ok())
        .and_then(|raw| VaultKey::try_from(raw.as_slice()).ok());
    let key = match saved {
        Some(key) => key,
        None => {
            let mut key = [0u8; KEY_LEN];
            rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut key);
            store_secret("local-text-key", &path, &legacy, &hex::encode(key))?;
            key
        }
    };
    let _ = KEY.set(key);
    Ok(key)
}

pub fn seal_local_text(text: &str) -> anyhow::Result<String> {
    encrypt(&local_text_key()?, text.as_bytes())
}

pub fn open_local_text(sealed: &str) -> anyhow::Result<String> {
    Ok(String::from_utf8(decrypt(&local_text_key()?, sealed)?)?)
}
