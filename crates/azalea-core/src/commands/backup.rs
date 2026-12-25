use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::keys::generate::import_private_key_with_id;
use crate::keys::{
    delete_host_password, delete_private_key, get_host_password, get_private_key,
    store_host_password,
};
use crate::models::{Host, HostGroup, HostOptions};
use crate::store::SharedDatabase;

const BACKUP_FORMAT: &str = "azalea-backup";
const BACKUP_VERSION: i64 = 1;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct BackupHost {
    pub id: String,
    pub name: String,
    pub hostname: String,
    pub port: i64,
    pub username: String,
    pub auth_type: String,
    pub key_id: Option<String>,
    pub group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connected_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "HostOptions::is_empty")]
    pub options: HostOptions,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct BackupKey {
    pub id: String,
    pub name: String,
    pub public_key: String,
    pub key_type: String,
    pub fingerprint: String,
    pub created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub private_key_pem: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AzaleaBackup {
    pub format: String,
    pub version: i64,
    pub exported_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Value>,
    pub groups: Vec<HostGroup>,
    pub hosts: Vec<BackupHost>,
    pub keys: Vec<BackupKey>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ImportBackupResult {
    pub hosts_imported: usize,
    pub keys_imported: usize,
    pub groups_imported: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<Value>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ImportResult {
    pub hosts_imported: usize,
    pub keys_imported: usize,
    pub groups_imported: usize,
    pub format: String,
}

#[derive(Debug, Deserialize)]
pub struct ImportBackupInput {
    data: String,
    replace: bool,
}

pub fn export_backup(
    db: crate::host::State<'_, SharedDatabase>,
    settings: Option<Value>,
) -> Result<String, String> {
    let backup = build_backup(&db, settings)?;
    serde_json::to_string_pretty(&backup).map_err(|err| err.to_string())
}

pub fn build_backup(db: &SharedDatabase, settings: Option<Value>) -> Result<AzaleaBackup, String> {
    // Only the lists are read under the lock: the keychain can take its time,
    // and may even ask the user to unlock it.
    let (groups, hosts, keys) = {
        let db = db.lock();
        (
            db.list_groups().map_err(|err| err.to_string())?,
            db.list_hosts().map_err(|err| err.to_string())?,
            db.list_keys().map_err(|err| err.to_string())?,
        )
    };
    // A copy without the passwords it should have is worse than none: syncing
    // it would take them from the other computers too.
    let unreadable = |what: &str, err: anyhow::Error| {
        format!("Nothing was copied, because the secret of {what} can't be read: {err}")
    };

    let backup_hosts = hosts
        .into_iter()
        .map(|host| {
            let password =
                get_host_password(&host.id).map_err(|err| unreadable(&host.name, err))?;
            Ok(BackupHost {
                id: host.id,
                name: host.name,
                hostname: host.hostname,
                port: host.port,
                username: host.username,
                auth_type: host.auth_type,
                key_id: host.key_id,
                group_id: host.group_id,
                mac_address: host.mac_address,
                os_id: host.os_id,
                last_connected_at: host.last_connected_at,
                created_at: host.created_at,
                updated_at: host.updated_at,
                password,
                options: host.options,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    let backup_keys = keys
        .into_iter()
        .map(|key| {
            let private_key_pem =
                get_private_key(&key.id).map_err(|err| unreadable(&key.name, err))?;
            Ok(BackupKey {
                id: key.id,
                name: key.name,
                public_key: key.public_key,
                key_type: key.key_type,
                fingerprint: key.fingerprint,
                created_at: key.created_at,
                private_key_pem,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    Ok(AzaleaBackup {
        format: BACKUP_FORMAT.to_string(),
        version: BACKUP_VERSION,
        exported_at: chrono::Utc::now().timestamp(),
        settings,
        groups,
        hosts: backup_hosts,
        keys: backup_keys,
    })
}

/// Hard cap on backup / import payload size. Azalea vaults are meant to hold
/// hundreds of hosts, not gigabytes; anything above this is either an accident
/// or a memory-exhaustion attempt against `serde_json::from_str`, which
/// buffers the whole document in memory.
const MAX_IMPORT_JSON_BYTES: usize = 16 * 1024 * 1024; // 16 MiB

fn enforce_import_size(data: &str) -> Result<(), String> {
    if data.len() > MAX_IMPORT_JSON_BYTES {
        return Err(format!(
            "Backup file too large ({} MB). Maximum is {} MB.",
            data.len() / 1024 / 1024,
            MAX_IMPORT_JSON_BYTES / 1024 / 1024
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Passphrase-protected backups
//
// The plain backup JSON is sealed with AES-256-GCM under a key derived from
// the passphrase with Argon2id, and wrapped in a small JSON envelope:
//
//   { "format": "azalea-backup-encrypted", "version": 1, "kdf": "argon2id",
//     "kdf_params": { "m_kib": 65536, "t": 3, "p": 1 }, "kdf_salt": "<b64>",
//     "exported_at": 1734400000, "ciphertext": "<b64 V2 blob>" }
//
// The format, version, KDF parameters and salt are bound into the AEAD tag,
// so none of them can be swapped without the decrypt failing. The KDF
// parameters are stored so that a future change of the defaults still opens
// old files; on read they are bounded so a crafted file cannot make the app
// allocate gigabytes.
// ---------------------------------------------------------------------------

pub const ENCRYPTED_BACKUP_FORMAT: &str = "azalea-backup-encrypted";
const ENCRYPTED_BACKUP_VERSION: i64 = 1;
/// Shortest passphrase the app accepts for a new encrypted backup.
pub const MIN_BACKUP_PASSPHRASE_CHARS: usize = 8;
const ENCRYPTED_NEEDS_PASSPHRASE: &str =
    "This backup is encrypted. Enter its passphrase to import it.";

const KDF_M_KIB: u32 = 64 * 1024;
const KDF_T: u32 = 3;
const KDF_P: u32 = 1;
const KDF_MAX_M_KIB: u32 = 1024 * 1024; // 1 GiB
const KDF_MAX_T: u32 = 16;
const KDF_MAX_P: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupKdfParams {
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
}

#[derive(Debug, Serialize, Deserialize)]
struct EncryptedBackup {
    format: String,
    version: i64,
    kdf: String,
    kdf_params: BackupKdfParams,
    kdf_salt: String,
    exported_at: i64,
    ciphertext: String,
}

fn encrypted_backup_aad(version: i64, params: &BackupKdfParams, salt: &str) -> Vec<u8> {
    format!(
        "{ENCRYPTED_BACKUP_FORMAT}|v{version}|argon2id|m={},t={},p={}|{salt}",
        params.m_kib, params.t, params.p
    )
    .into_bytes()
}

fn derive_backup_key(
    passphrase: &str,
    salt_b64: &str,
    params: &BackupKdfParams,
) -> Result<crate::sync::crypto::VaultKey, String> {
    use argon2::{Algorithm, Argon2, Params, Version};
    use base64::Engine;

    if params.m_kib > KDF_MAX_M_KIB
        || params.t == 0
        || params.t > KDF_MAX_T
        || params.p == 0
        || params.p > KDF_MAX_P
    {
        return Err("This backup uses key settings Azalea does not accept.".to_string());
    }
    let salt = base64::engine::general_purpose::STANDARD
        .decode(salt_b64.trim())
        .map_err(|_| "The backup file is damaged (bad salt).".to_string())?;
    if salt.len() < 16 {
        return Err("The backup file is damaged (bad salt).".to_string());
    }
    let argon_params = Params::new(
        params.m_kib,
        params.t,
        params.p,
        Some(crate::sync::crypto::KEY_LEN),
    )
    .map_err(|_| "This backup uses key settings Azalea does not accept.".to_string())?;
    let mut key = [0u8; crate::sync::crypto::KEY_LEN];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, argon_params)
        .hash_password_into(passphrase.as_bytes(), &salt, &mut key)
        .map_err(|err| format!("Key derivation failed: {err}"))?;
    Ok(key)
}

/// True when `data` is a passphrase-protected Azalea backup.
pub fn is_encrypted_backup(data: &str) -> bool {
    // Cheap check first so large plain files are not parsed twice.
    if !data.contains(ENCRYPTED_BACKUP_FORMAT) {
        return false;
    }
    serde_json::from_str::<Value>(data)
        .ok()
        .and_then(|v| v.get("format").and_then(Value::as_str).map(str::to_owned))
        .is_some_and(|f| f == ENCRYPTED_BACKUP_FORMAT)
}

/// Seals a plain backup JSON document with a passphrase.
pub fn encrypt_backup_json(json: &str, passphrase: &str) -> Result<String, String> {
    if passphrase.chars().count() < MIN_BACKUP_PASSPHRASE_CHARS {
        return Err(format!(
            "Use a passphrase of at least {MIN_BACKUP_PASSPHRASE_CHARS} characters."
        ));
    }
    let params = BackupKdfParams {
        m_kib: KDF_M_KIB,
        t: KDF_T,
        p: KDF_P,
    };
    let salt = crate::sync::crypto::generate_salt();
    let key = derive_backup_key(passphrase, &salt, &params)?;
    let aad = encrypted_backup_aad(ENCRYPTED_BACKUP_VERSION, &params, &salt);
    let ciphertext = crate::sync::crypto::encrypt_with_aad(&key, json.as_bytes(), &aad)
        .map_err(|err| err.to_string())?;
    let envelope = EncryptedBackup {
        format: ENCRYPTED_BACKUP_FORMAT.to_string(),
        version: ENCRYPTED_BACKUP_VERSION,
        kdf: "argon2id".to_string(),
        kdf_params: params,
        kdf_salt: salt,
        exported_at: chrono::Utc::now().timestamp(),
        ciphertext,
    };
    serde_json::to_string_pretty(&envelope).map_err(|err| err.to_string())
}

/// Opens a passphrase-protected backup and returns the plain backup JSON.
pub fn decrypt_backup_json(data: &str, passphrase: &str) -> Result<String, String> {
    enforce_import_size(data)?;
    let envelope: EncryptedBackup = serde_json::from_str(data)
        .map_err(|_| "The encrypted backup file is damaged.".to_string())?;
    if envelope.format != ENCRYPTED_BACKUP_FORMAT {
        return Err("Not an encrypted Azalea backup.".to_string());
    }
    if envelope.version != ENCRYPTED_BACKUP_VERSION {
        return Err(format!(
            "This encrypted backup (version {}) was made by a newer Azalea. Update the app and try again.",
            envelope.version
        ));
    }
    if envelope.kdf != "argon2id" {
        return Err(format!("Unsupported key derivation '{}'.", envelope.kdf));
    }
    let key = derive_backup_key(passphrase, &envelope.kdf_salt, &envelope.kdf_params)?;
    let aad = encrypted_backup_aad(envelope.version, &envelope.kdf_params, &envelope.kdf_salt);
    let plain = crate::sync::crypto::decrypt_with_aad(&key, &envelope.ciphertext, &aad)
        .map_err(|_| "Wrong passphrase, or the backup file is damaged.".to_string())?;
    String::from_utf8(plain).map_err(|_| "The backup file is damaged.".to_string())
}

/// exportBackup with a passphrase: the same contents as `export_backup`,
/// sealed so the file is useless without the passphrase.
pub fn export_backup_encrypted(
    db: crate::host::State<'_, SharedDatabase>,
    settings: Option<Value>,
    passphrase: &str,
) -> Result<String, String> {
    let json = export_backup(db, settings)?;
    encrypt_backup_json(&json, passphrase)
}

pub fn import_backup(
    db: crate::host::State<'_, SharedDatabase>,
    input: ImportBackupInput,
) -> Result<ImportBackupResult, String> {
    enforce_import_size(&input.data)?;
    if is_encrypted_backup(&input.data) {
        return Err(ENCRYPTED_NEEDS_PASSPHRASE.to_string());
    }

    let backup: AzaleaBackup = serde_json::from_str(&input.data)
        .map_err(|_| "Unrecognized backup format. Expected an Azalea backup file.".to_string())?;

    if backup.format != BACKUP_FORMAT {
        return Err("Invalid backup format.".to_string());
    }

    import_azalea_backup_db(&db, backup, input.replace, None)
}

pub fn import_data_file(
    db: crate::host::State<'_, SharedDatabase>,
    data: String,
    replace: bool,
) -> Result<ImportResult, String> {
    enforce_import_size(&data)?;
    if is_encrypted_backup(&data) {
        return Err(ENCRYPTED_NEEDS_PASSPHRASE.to_string());
    }

    if let Ok(backup) = serde_json::from_str::<AzaleaBackup>(&data) {
        if backup.format == BACKUP_FORMAT {
            let result = import_azalea_backup_db(&db, backup, replace, None)?;
            return Ok(ImportResult {
                hosts_imported: result.hosts_imported,
                keys_imported: result.keys_imported,
                groups_imported: result.groups_imported,
                format: "azalea-backup".to_string(),
            });
        }
    }

    if let Some(hosts) = super::client_import::parse_client_file(&data) {
        if hosts.is_empty() {
            return Err("No SSH hosts found in this file.".to_string());
        }
        if replace {
            let db = db.lock();
            for host in db.list_hosts().map_err(|err| err.to_string())? {
                let _ = delete_host_password(&host.id);
            }
            db.clear_all_hosts().map_err(|err| err.to_string())?;
        }
        let result = super::client_import::save_hosts(&db, &hosts, false)?;
        return Ok(ImportResult {
            hosts_imported: result.hosts_imported,
            keys_imported: 0,
            groups_imported: result.groups_imported,
            format: "ssh-client".to_string(),
        });
    }

    if data.contains("Host ") {
        let count = import_ssh_config(&db, &data, replace)?;
        return Ok(ImportResult {
            hosts_imported: count,
            keys_imported: 0,
            groups_imported: 0,
            format: "ssh-config".to_string(),
        });
    }

    let imported = import_json_hosts(&db, &data, replace)?;
    Ok(ImportResult {
        hosts_imported: imported.hosts,
        keys_imported: imported.keys,
        groups_imported: imported.groups,
        format: "json-hosts".to_string(),
    })
}

pub fn import_azalea_backup_db(
    db: &SharedDatabase,
    backup: AzaleaBackup,
    replace: bool,
    settings: Option<Value>,
) -> Result<ImportBackupResult, String> {
    let db = db.lock();

    if replace {
        let existing_hosts = db.list_hosts().map_err(|err| err.to_string())?;
        for host in existing_hosts {
            let _ = delete_host_password(&host.id);
        }
        let existing_keys = db.list_keys().map_err(|err| err.to_string())?;
        for key in existing_keys {
            let _ = delete_private_key(&key.id);
        }
        db.clear_all_hosts().map_err(|err| err.to_string())?;
        db.clear_all_keys().map_err(|err| err.to_string())?;
        db.clear_all_groups().map_err(|err| err.to_string())?;
    }

    let mut group_id_map = std::collections::HashMap::new();
    let mut groups_imported = 0usize;

    for group in backup.groups {
        if replace {
            let record = HostGroup {
                id: group.id.clone(),
                name: group.name.clone(),
                created_at: group.created_at,
            };
            db.insert_group(&record).map_err(|err| err.to_string())?;
            group_id_map.insert(group.id.clone(), group.id);
            groups_imported += 1;
        } else {
            match db.create_group(&group.name) {
                Ok(created) => {
                    group_id_map.insert(group.id, created.id);
                    groups_imported += 1;
                }
                Err(_) => {
                    if let Ok(existing) = db.list_groups() {
                        if let Some(found) = existing.iter().find(|g| g.name == group.name) {
                            group_id_map.insert(group.id, found.id.clone());
                        }
                    }
                }
            }
        }
    }

    let mut key_id_map = std::collections::HashMap::new();
    let mut keys_imported = 0usize;

    for key in backup.keys {
        let pem = key.private_key_pem.ok_or_else(|| {
            format!(
                "Backup key \"{}\" is missing its private key material.",
                key.name
            )
        })?;
        let imported = if replace {
            import_private_key_with_id(&key.name, &pem, None, Some(&key.id))
        } else {
            import_private_key_with_id(&key.name, &pem, None, None)
        }
        .map_err(|err| err.to_string())?;
        db.insert_key(&imported).map_err(|err| err.to_string())?;
        key_id_map.insert(key.id, imported.id.clone());
        keys_imported += 1;
    }

    let mut hosts_imported = 0usize;
    let mut host_id_map: std::collections::HashMap<String, String> = Default::default();
    let mut imported_ids: Vec<String> = Vec::new();
    for host in backup.hosts {
        let now = chrono::Utc::now().timestamp();
        let id = if replace {
            host.id.clone()
        } else {
            Uuid::new_v4().to_string()
        };
        let mapped_key_id = host
            .key_id
            .as_ref()
            .and_then(|old| key_id_map.get(old).cloned());
        let mapped_group_id = host
            .group_id
            .as_ref()
            .and_then(|old| group_id_map.get(old).cloned());

        if let Some(password) = host.password.as_ref() {
            store_host_password(&id, password).map_err(|err| err.to_string())?;
        }

        let record = Host {
            id: id.clone(),
            name: host.name,
            hostname: host.hostname,
            port: host.port,
            username: host.username,
            auth_type: normalize_auth_type(
                &host.auth_type,
                mapped_key_id.is_some(),
                host.password.is_some(),
            ),
            key_id: mapped_key_id,
            group_id: mapped_group_id,
            mac_address: host.mac_address,
            os_id: host.os_id,
            last_connected_at: host.last_connected_at,
            created_at: host.created_at.max(0).min(now),
            updated_at: now,
            options: host.options.normalized(),
        };

        db.insert_host(&record).map_err(|err| err.to_string())?;
        host_id_map.insert(host.id, id.clone());
        imported_ids.push(id);
        hosts_imported += 1;
    }

    // Jump hosts point at ids from the backup; rewrite them to the new ids.
    for id in imported_ids {
        let Some(mut record) = db.get_host(&id).map_err(|err| err.to_string())? else {
            continue;
        };
        let Some(old) = record.options.jump_host_id.clone() else {
            continue;
        };
        let mapped = host_id_map.get(&old).cloned();
        if mapped.as_deref() != Some(old.as_str()) {
            record.options.jump_host_id = mapped;
            db.update_host(&record).map_err(|err| err.to_string())?;
        }
    }

    Ok(ImportBackupResult {
        hosts_imported,
        keys_imported,
        groups_imported,
        settings: settings.or(backup.settings),
    })
}

struct JsonHostImportCounts {
    hosts: usize,
    keys: usize,
    groups: usize,
}

fn import_json_hosts(
    db: &crate::host::State<'_, SharedDatabase>,
    data: &str,
    replace: bool,
) -> Result<JsonHostImportCounts, String> {
    let value: Value =
        serde_json::from_str(data).map_err(|_| "Could not parse JSON import file.".to_string())?;

    if replace {
        let db = db.lock();
        let existing_hosts = db.list_hosts().map_err(|err| err.to_string())?;
        for host in existing_hosts {
            let _ = delete_host_password(&host.id);
        }
        db.clear_all_hosts().map_err(|err| err.to_string())?;
    }

    let entries = extract_json_host_entries(&value);
    if entries.is_empty() {
        return Err(
            "No hosts found. Use a JSON host export or an OpenSSH config (Host blocks)."
                .to_string(),
        );
    }

    let db = db.lock();
    let mut hosts_imported = 0usize;
    for entry in entries {
        let now = chrono::Utc::now().timestamp();
        let id = Uuid::new_v4().to_string();
        let auth_type = if entry.password.is_some() {
            "password".to_string()
        } else {
            "none".to_string()
        };

        if let Some(password) = entry.password.as_ref() {
            store_host_password(&id, password).map_err(|err| err.to_string())?;
        }

        let host = Host {
            id,
            name: entry.name,
            hostname: entry.hostname,
            port: entry.port,
            username: entry.username,
            auth_type,
            key_id: None,
            group_id: None,
            mac_address: None,
            os_id: None,
            last_connected_at: None,
            created_at: now,
            updated_at: now,
            options: Default::default(),
        };

        db.insert_host(&host).map_err(|err| err.to_string())?;
        hosts_imported += 1;
    }

    Ok(JsonHostImportCounts {
        hosts: hosts_imported,
        keys: 0,
        groups: 0,
    })
}

struct ParsedHostEntry {
    name: String,
    hostname: String,
    port: i64,
    username: String,
    password: Option<String>,
}

fn extract_json_host_entries(value: &Value) -> Vec<ParsedHostEntry> {
    match value {
        Value::Array(items) => items.iter().filter_map(parse_json_host_object).collect(),
        Value::Object(map) => {
            if let Some(hosts) = map.get("hosts").and_then(|v| v.as_array()) {
                return hosts.iter().filter_map(parse_json_host_object).collect();
            }
            if let Some(hosts) = map.get("data").and_then(|v| v.as_array()) {
                return hosts.iter().filter_map(parse_json_host_object).collect();
            }
            map.get("host")
                .and_then(parse_json_host_object)
                .into_iter()
                .collect()
        }
        _ => Vec::new(),
    }
}

fn parse_json_host_object(value: &Value) -> Option<ParsedHostEntry> {
    let obj = value.as_object()?;
    let ssh = obj.get("ssh").and_then(|v| v.as_object());

    let hostname = pick_string(obj, &["hostname", "address", "host", "ip"])
        .or_else(|| ssh.and_then(|s| pick_string(s, &["hostname", "address", "host"])))?;

    if hostname.is_empty() {
        return None;
    }

    let username = pick_string(obj, &["username", "user"])
        .or_else(|| ssh.and_then(|s| pick_string(s, &["username", "user"])))
        .unwrap_or_else(|| "root".to_string());

    let port = pick_i64(obj, &["port"])
        .or_else(|| ssh.and_then(|s| pick_i64(s, &["port"])))
        .unwrap_or(22);

    let name = pick_string(obj, &["label", "name", "title"])
        .unwrap_or_else(|| hostname.split('.').next().unwrap_or(&hostname).to_string());

    let password = pick_string(obj, &["password"]).or_else(|| {
        obj.get("credentials")
            .and_then(|c| c.as_object())
            .and_then(|cred| pick_string(cred, &["password"]))
    });

    Some(ParsedHostEntry {
        name,
        hostname,
        port,
        username,
        password,
    })
}

fn format_ssh_host_aliases(value: &str) -> Option<String> {
    let aliases: Vec<&str> = value
        .split_whitespace()
        .filter(|alias| !alias.contains('*') && !alias.contains('?'))
        .collect();
    if aliases.is_empty() {
        return None;
    }
    Some(aliases.join(" | "))
}

fn import_ssh_config(
    db: &crate::host::State<'_, SharedDatabase>,
    data: &str,
    replace: bool,
) -> Result<usize, String> {
    if replace {
        let db = db.lock();
        let existing_hosts = db.list_hosts().map_err(|err| err.to_string())?;
        for host in existing_hosts {
            let _ = delete_host_password(&host.id);
        }
        db.clear_all_hosts().map_err(|err| err.to_string())?;
    }

    let mut current_name: Option<String> = None;
    let mut current_hostname: Option<String> = None;
    let mut current_user = "root".to_string();
    let mut current_port = 22i64;
    let mut imported = 0usize;
    let db = db.lock();
    let existing_hosts = db.list_hosts().map_err(|err| err.to_string())?;
    let mut seen: Vec<(String, i64, String)> = existing_hosts
        .iter()
        .map(|h| (h.hostname.to_ascii_lowercase(), h.port, h.username.clone()))
        .collect();

    let mut flush = |name: &str, hostname: &str, user: &str, port: i64| -> Result<(), String> {
        let host_key = (hostname.to_ascii_lowercase(), port, user.to_string());
        if seen
            .iter()
            .any(|(h, p, u)| h == &host_key.0 && *p == host_key.1 && u == &host_key.2)
        {
            return Ok(());
        }
        let now = chrono::Utc::now().timestamp();
        let id = Uuid::new_v4().to_string();
        let host = Host {
            id,
            name: name.to_string(),
            hostname: hostname.to_string(),
            port,
            username: user.to_string(),
            auth_type: "none".to_string(),
            key_id: None,
            group_id: None,
            mac_address: None,
            os_id: None,
            last_connected_at: None,
            created_at: now,
            updated_at: now,
            options: Default::default(),
        };
        db.insert_host(&host).map_err(|err| err.to_string())?;
        seen.push(host_key);
        imported += 1;
        Ok(())
    };

    for raw_line in data.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }

        let mut parts = line.split_whitespace();
        let keyword = parts.next().unwrap_or("").to_ascii_lowercase();
        let value = parts.collect::<Vec<_>>().join(" ");

        if keyword == "host" {
            if let (Some(name), Some(hostname)) = (current_name.as_ref(), current_hostname.as_ref())
            {
                flush(name, hostname, &current_user, current_port)?;
            }
            current_name = format_ssh_host_aliases(&value);
            current_hostname = None;
            current_user = "root".to_string();
            current_port = 22;
            continue;
        }

        match keyword.as_str() {
            "hostname" => current_hostname = Some(value),
            "user" => current_user = value,
            "port" => current_port = value.parse().unwrap_or(22),
            _ => {}
        }
    }

    if let (Some(name), Some(hostname)) = (current_name.as_ref(), current_hostname.as_ref()) {
        flush(name, hostname, &current_user, current_port)?;
    }

    Ok(imported)
}

fn normalize_auth_type(auth_type: &str, has_key: bool, has_password: bool) -> String {
    match auth_type {
        "none" => "none".to_string(),
        "key" if has_key => "key".to_string(),
        "password" if has_password => "password".to_string(),
        _ if has_key => "key".to_string(),
        _ if has_password => "password".to_string(),
        _ => "none".to_string(),
    }
}

fn pick_string(map: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| map.get(*key))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn pick_i64(map: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|key| map.get(*key)).and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    })
}

#[cfg(test)]
mod encrypted_backup_tests {
    use super::*;

    const PLAIN: &str = r#"{"format":"azalea-backup","version":1,"exported_at":1,"groups":[],"hosts":[],"keys":[]}"#;

    #[test]
    fn round_trip() {
        let sealed = encrypt_backup_json(PLAIN, "correct horse").unwrap();
        assert!(is_encrypted_backup(&sealed));
        assert!(!sealed.contains("azalea-backup\""));
        assert_eq!(
            decrypt_backup_json(&sealed, "correct horse").unwrap(),
            PLAIN
        );
    }

    #[test]
    fn wrong_passphrase_fails() {
        let sealed = encrypt_backup_json(PLAIN, "correct horse").unwrap();
        let err = decrypt_backup_json(&sealed, "wrong horse!").unwrap_err();
        assert!(err.contains("Wrong passphrase"), "{err}");
    }

    #[test]
    fn short_passphrase_is_refused() {
        assert!(encrypt_backup_json(PLAIN, "short").is_err());
    }

    #[test]
    fn tampered_params_fail() {
        let sealed = encrypt_backup_json(PLAIN, "correct horse").unwrap();
        let mut v: Value = serde_json::from_str(&sealed).unwrap();
        v["kdf_params"]["t"] = Value::from(2);
        let err = decrypt_backup_json(&v.to_string(), "correct horse").unwrap_err();
        assert!(err.contains("Wrong passphrase"), "{err}");
    }

    #[test]
    fn huge_kdf_memory_is_refused_before_hashing() {
        let sealed = encrypt_backup_json(PLAIN, "correct horse").unwrap();
        let mut v: Value = serde_json::from_str(&sealed).unwrap();
        v["kdf_params"]["m_kib"] = Value::from(u32::MAX);
        let err = decrypt_backup_json(&v.to_string(), "correct horse").unwrap_err();
        assert!(err.contains("does not accept"), "{err}");
    }

    #[test]
    fn newer_version_says_update() {
        let sealed = encrypt_backup_json(PLAIN, "correct horse").unwrap();
        let mut v: Value = serde_json::from_str(&sealed).unwrap();
        v["version"] = Value::from(9);
        let err = decrypt_backup_json(&v.to_string(), "correct horse").unwrap_err();
        assert!(err.contains("newer Azalea"), "{err}");
    }

    #[test]
    fn plain_backup_is_not_encrypted() {
        assert!(!is_encrypted_backup(PLAIN));
        assert!(!is_encrypted_backup(
            "Host foo\n  HostName azalea-backup-encrypted"
        ));
    }
}
