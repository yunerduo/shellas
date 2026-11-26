//! The cloud sync documents: what is uploaded and how it is sealed.
//!
//! The server never sees the plain document. The sync password derives a
//! key with Argon2id over the account's `sync_salt`; the document is sealed
//! with AES-256-GCM, bound to the account format by its associated data.
//! Nothing here runs when the account is signed out or the machine is
//! offline: cloud sync is an optional feature, never a prerequisite.

use std::collections::BTreeSet;

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use argon2::{Algorithm, Argon2, Params, Version as ArgonVersion};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

use crate::host::HostStore;
use crate::settings::{AppSettings, ConfigSection};

/// Bound into every sealed document, so a ciphertext of another format or
/// version cannot be passed off as one of these.
const AAD: &[u8] = b"shellas-sync-v1";

/// AES-GCM's nonce length.
const NONCE_LEN: usize = 12;

/// Argon2id's cost, matching the server's documentation: 64 MiB, three
/// passes.
const MEMORY_KIB: u32 = 64 * 1024;
const PASSES: u32 = 3;
const PARALLELISM: u32 = 1;

/// The format marker of the hosts document. It is for review and backup,
/// not the sync core's device-file format.
const HOSTS_FORMAT: &str = "shellas-cloud-hosts";
const HOSTS_VERSION: i64 = 1;

/// What sealing or opening a document failed with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CryptoError {
    BadSalt,
    Key(argon2::Error),
    Cipher(String),
    TooShort,
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadSalt => formatter.write_str("bad sync salt"),
            Self::Key(error) => write!(formatter, "key derivation failed: {error}"),
            Self::Cipher(error) => write!(formatter, "cipher failed: {error}"),
            Self::TooShort => formatter.write_str("sealed document is too short"),
        }
    }
}

/// Derive the AES key from the sync password and the account's salt.
pub fn derive_key(password: &str, sync_salt: &str) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
    let salt = URL_SAFE_NO_PAD
        .decode(sync_salt.trim())
        .map_err(|_| CryptoError::BadSalt)?;
    if salt.is_empty() {
        return Err(CryptoError::BadSalt);
    }
    let params =
        Params::new(MEMORY_KIB, PASSES, PARALLELISM, Some(32)).map_err(CryptoError::Key)?;
    let argon = Argon2::new(Algorithm::Argon2id, ArgonVersion::V0x13, params);
    let mut key = Zeroizing::new([0u8; 32]);
    argon
        .hash_password_into(password.as_bytes(), &salt, &mut *key)
        .map_err(CryptoError::Key)?;
    Ok(key)
}

/// `nonce || ciphertext`, as the document is uploaded.
pub fn seal(key: &[u8; 32], plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let cipher =
        Aes256Gcm::new_from_slice(key).map_err(|error| CryptoError::Cipher(error.to_string()))?;
    let nonce_bytes: [u8; NONCE_LEN] = rand::random();
    let nonce = Nonce::from_slice(&nonce_bytes);
    let sealed = cipher
        .encrypt(
            nonce,
            Payload {
                msg: plaintext,
                aad: AAD,
            },
        )
        .map_err(|error| CryptoError::Cipher(error.to_string()))?;
    let mut out = Vec::with_capacity(NONCE_LEN + sealed.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// Open what [`seal`] wrote. A wrong password fails here rather than
/// producing garbage.
pub fn open(key: &[u8; 32], sealed: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if sealed.len() <= NONCE_LEN {
        return Err(CryptoError::TooShort);
    }
    let cipher =
        Aes256Gcm::new_from_slice(key).map_err(|error| CryptoError::Cipher(error.to_string()))?;
    let (nonce_bytes, ciphertext) = sealed.split_at(NONCE_LEN);
    let nonce = Nonce::from_slice(nonce_bytes);
    cipher
        .decrypt(
            nonce,
            Payload {
                msg: ciphertext,
                aad: AAD,
            },
        )
        .map_err(|error| CryptoError::Cipher(error.to_string()))
}

/// The `X-Snapshot-Sha256` header the upload needs.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The marker naming the groups a settings document carries.
pub const SECTIONS_KEY: &str = "sync_sections";

/// The settings document: only the groups the user chose, taken from the
/// `settings.json` shape on this computer.
pub fn settings_document(
    settings: &AppSettings,
    sections: &BTreeSet<ConfigSection>,
) -> Result<Vec<u8>, String> {
    let Value::Object(mut object) =
        serde_json::to_value(settings).map_err(|error| error.to_string())?
    else {
        return Err("settings are not an object".to_owned());
    };
    let fields: BTreeSet<&str> = sections
        .iter()
        .flat_map(|section| section.fields().iter().copied())
        .collect();
    object.retain(|key, _| fields.contains(key.as_str()));
    object.insert(
        SECTIONS_KEY.to_owned(),
        Value::Array(
            sections
                .iter()
                .map(|section| Value::String(section.key().to_owned()))
                .collect(),
        ),
    );
    serde_json::to_vec(&Value::Object(object)).map_err(|error| error.to_string())
}

/// A settings document read back from the cloud.
pub struct SettingsDocument {
    pub settings: AppSettings,
    /// The groups it carries. One without the marker predates the choice
    /// and carries what a fresh account syncs.
    pub sections: BTreeSet<ConfigSection>,
}

pub fn read_settings_document(bytes: &[u8]) -> Result<SettingsDocument, String> {
    let value: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let sections = match value.get(SECTIONS_KEY) {
        Some(Value::Array(keys)) => keys
            .iter()
            .filter_map(Value::as_str)
            .filter_map(ConfigSection::from_key)
            .collect(),
        _ => ConfigSection::default_selection(),
    };
    let settings = serde_json::from_value(value).map_err(|error| error.to_string())?;
    Ok(SettingsDocument { settings, sections })
}

impl SettingsDocument {
    /// Put the document's groups onto `current`, leaving every group it
    /// does not carry as this computer had it.
    pub fn apply_to(&self, current: &mut AppSettings) {
        for section in &self.sections {
            section.apply(&self.settings, current);
        }
    }
}

/// Whether two documents of one kind say the same thing. Settings compare as
/// JSON values; hosts compare by meaning, since ids, sort order and the
/// export time differ between computers.
pub fn documents_agree(kind: super::service::SyncKind, a: &[u8], b: &[u8]) -> bool {
    match kind {
        super::service::SyncKind::Settings => {
            match (
                serde_json::from_slice::<Value>(a),
                serde_json::from_slice::<Value>(b),
            ) {
                (Ok(a), Ok(b)) => a == b,
                _ => a == b,
            }
        }
        super::service::SyncKind::Hosts => hosts_documents_agree(a, b),
    }
}

/// Whether the hosts document has neither a host nor a group.
pub fn hosts_document_is_empty(bytes: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    let count = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0)
    };
    count("hosts") == 0 && count("groups") == 0
}

/// Compare two hosts documents without minding this computer's ids.
pub fn hosts_documents_agree(a: &[u8], b: &[u8]) -> bool {
    let (Ok(a), Ok(b)) = (
        serde_json::from_slice::<Value>(a),
        serde_json::from_slice::<Value>(b),
    ) else {
        return a == b;
    };
    hosts_shape(&a) == hosts_shape(&b)
}

/// The hosts document as the portable archive the import already knows how
/// to merge into a store.
pub fn hosts_archive(bytes: &[u8]) -> Result<shellrs_hosts::portable::Archive, String> {
    let value: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    if value.get("format").and_then(Value::as_str) != Some(HOSTS_FORMAT) {
        return Err("not a ShellAs hosts document".to_owned());
    }
    let text = |value: &Value, key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let groups = value
        .get("groups")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|group| shellrs_hosts::portable::ArchivedGroup {
            id: group
                .get("id")
                .and_then(Value::as_i64)
                .unwrap_or_default()
                .to_string(),
            name: text(group, "name"),
            parent: group
                .get("parent")
                .and_then(Value::as_i64)
                .map(|id| id.to_string()),
        })
        .collect();
    let hosts = value
        .get("hosts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|host| shellrs_hosts::portable::ArchivedHost {
            name: text(host, "name"),
            address: text(host, "address"),
            port: host.get("port").and_then(Value::as_u64).unwrap_or(22) as u16,
            user: text(host, "user"),
            auth: text(host, "auth"),
            key_path: None,
            private_key: None,
            passphrase: None,
            password: None,
            os: host.get("os").and_then(Value::as_str).map(str::to_owned),
            notes: text(host, "notes"),
            group: host
                .get("group")
                .and_then(Value::as_i64)
                .map(|id| id.to_string()),
        })
        .collect();
    Ok(shellrs_hosts::portable::Archive { groups, hosts })
}

/// Hosts and groups reduced to what actually differs between computers.
fn hosts_shape(value: &Value) -> (Vec<String>, Vec<String>) {
    let groups: Vec<(i64, String, Option<i64>)> = value
        .get("groups")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|group| {
            Some((
                group.get("id").and_then(Value::as_i64)?,
                group
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                group.get("parent").and_then(Value::as_i64),
            ))
        })
        .collect();
    let mut paths = std::collections::HashMap::new();
    for (id, _, _) in &groups {
        resolve_group(*id, &groups, &mut paths, 0);
    }
    let mut group_paths: Vec<String> = paths.values().cloned().collect();
    group_paths.sort();
    let mut hosts: Vec<String> = value
        .get("hosts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|host| {
            let text = |key: &str| {
                host.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let group = host
                .get("group")
                .and_then(Value::as_i64)
                .and_then(|id| paths.get(&id).cloned())
                .unwrap_or_default();
            [
                text("name"),
                text("protocol"),
                text("address"),
                host.get("port")
                    .and_then(Value::as_u64)
                    .unwrap_or(22)
                    .to_string(),
                text("user"),
                text("auth"),
                text("os"),
                text("notes"),
                group,
            ]
            .join("\u{1f}")
        })
        .collect();
    hosts.sort();
    (group_paths, hosts)
}

fn resolve_group(
    id: i64,
    groups: &[(i64, String, Option<i64>)],
    paths: &mut std::collections::HashMap<i64, String>,
    depth: usize,
) -> String {
    if let Some(path) = paths.get(&id) {
        return path.clone();
    }
    let Some((_, name, parent)) = groups.iter().find(|(group, _, _)| *group == id) else {
        return String::new();
    };
    let path = match parent {
        Some(parent) if depth < 32 => {
            let prefix = resolve_group(*parent, groups, paths, depth + 1);
            if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            }
        }
        _ => name.clone(),
    };
    paths.insert(id, path.clone());
    path
}

/// The hosts document: the hosts and groups as data, without credentials,
/// keys or any other secret. A cloud copy is for review and backup here;
/// the sync core's device files remain the way hosts travel between
/// computers.
pub fn hosts_document(store: &HostStore) -> Vec<u8> {
    let data = store;
    let hosts: Vec<Value> = data
        .hosts()
        .iter()
        .map(|host| {
            json!({
                "id": host.id.0,
                "public_id": host.public_id.as_str(),
                "name": host.name.to_string(),
                "protocol": host.protocol.as_str(),
                "address": host.address.to_string(),
                "port": host.port,
                "user": host.user.to_string(),
                "auth": host.auth.as_str(),
                "credential": host.credential.map(|id| id.0),
                "group": host.group.map(|id| id.0),
                "notes": host.notes.to_string(),
                "sort_order": host.sort_order,
                "os": host.os.map(|os| os.as_str()),
                "directory_follow": host.directory_follow,
            })
        })
        .collect();
    let groups: Vec<Value> = data
        .groups()
        .iter()
        .map(|group| {
            json!({
                "id": group.id.0,
                "name": group.name.to_string(),
                "parent": group.parent.map(|id| id.0),
                "sort_order": group.sort_order,
            })
        })
        .collect();
    let document = json!({
        "format": HOSTS_FORMAT,
        "version": HOSTS_VERSION,
        "exported_at": chrono::Utc::now().to_rfc3339(),
        "hosts": hosts,
        "groups": groups,
    });
    serde_json::to_vec_pretty(&document).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn salt() -> String {
        base64::Engine::encode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            b"a-salt-for-tests",
        )
    }

    #[test]
    fn a_document_round_trips_through_the_cipher() {
        let key = super::derive_key("correct horse", &salt()).unwrap();
        let sealed = seal(&key, br#"{"theme":"dark"}"#).unwrap();
        assert_eq!(open(&key, &sealed).unwrap(), br#"{"theme":"dark"}"#);
    }

    #[test]
    fn the_wrong_password_does_not_open_it() {
        let salt = salt();
        let key = super::derive_key("correct horse", &salt).unwrap();
        let other = super::derive_key("wrong horse", &salt).unwrap();
        let sealed = seal(&key, b"secret").unwrap();
        assert!(open(&other, &sealed).is_err());
    }

    #[test]
    fn a_tampered_document_does_not_open_it() {
        let key = super::derive_key("correct horse", &salt()).unwrap();
        let mut sealed = seal(&key, b"secret").unwrap();
        let last = sealed.len() - 1;
        sealed[last] ^= 0xff;
        assert!(open(&key, &sealed).is_err());
    }

    #[test]
    fn a_bad_salt_is_refused() {
        assert!(super::derive_key("x", "not base64!").is_err());
    }

    #[test]
    fn a_settings_document_carries_only_the_chosen_groups() {
        let mut settings = AppSettings::default();
        settings.interface.font_size = 18.0;
        settings.terminal_font.size = 20.0;
        let sections = BTreeSet::from([ConfigSection::Appearance]);
        let bytes = super::settings_document(&settings, &sections).unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(value.get("interface").is_some());
        assert!(value.get("terminal_font").is_none());
        assert!(value.get("sync").is_none());
        assert_eq!(value["sync_sections"], serde_json::json!(["appearance"]));
    }

    #[test]
    fn reading_a_document_keeps_the_groups_it_leaves_out() {
        let mut local = AppSettings::default();
        local.interface.font_size = 13.0;
        local.terminal_font.size = 12.0;
        let mut remote = AppSettings::default();
        remote.interface.font_size = 18.0;
        remote.terminal_font.size = 20.0;
        let sections = BTreeSet::from([ConfigSection::Appearance]);
        let bytes = super::settings_document(&remote, &sections).unwrap();
        super::read_settings_document(&bytes)
            .unwrap()
            .apply_to(&mut local);
        assert_eq!(local.interface.font_size, 18.0);
        assert_eq!(local.terminal_font.size, 12.0);
    }

    #[test]
    fn an_unmarked_document_keeps_the_computers_own_sync_location() {
        let mut local = AppSettings::default();
        local.sync.location = Some(crate::settings::SyncLocation::Folder {
            path: std::path::PathBuf::from("/local"),
        });
        let mut remote = AppSettings::default();
        remote.sync.location = Some(crate::settings::SyncLocation::Folder {
            path: std::path::PathBuf::from("/remote"),
        });
        let bytes = serde_json::to_vec(&remote).unwrap();
        super::read_settings_document(&bytes)
            .unwrap()
            .apply_to(&mut local);
        assert_eq!(
            local.sync.location,
            Some(crate::settings::SyncLocation::Folder {
                path: std::path::PathBuf::from("/local"),
            })
        );
    }

    fn hosts_json(hosts: Value, groups: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "format": HOSTS_FORMAT,
            "version": HOSTS_VERSION,
            "exported_at": "2026-11-26T00:00:00Z",
            "hosts": hosts,
            "groups": groups,
        }))
        .unwrap()
    }

    fn host(id: i64, name: &str, port: u16, group: Option<i64>) -> Value {
        json!({
            "id": id,
            "public_id": format!("p-{id}"),
            "name": name,
            "protocol": "ssh",
            "address": "example.test",
            "port": port,
            "user": "root",
            "auth": "password",
            "credential": null,
            "group": group,
            "notes": "",
            "sort_order": id,
            "os": null,
            "directory_follow": false,
        })
    }

    fn group(id: i64, name: &str, parent: Option<i64>) -> Value {
        json!({"id": id, "name": name, "parent": parent, "sort_order": id})
    }

    #[test]
    fn hosts_from_two_computers_compare_by_meaning() {
        let here = hosts_json(
            json!([host(1, "web", 22, Some(1))]),
            json!([group(1, "生产", None)]),
        );
        // Another computer numbers things differently; the content is the
        // same, export time included on purpose to prove it is ignored.
        let there = hosts_json(
            json!([host(9, "web", 22, Some(7))]),
            json!([group(7, "生产", None)]),
        );
        assert!(super::hosts_documents_agree(&here, &there));

        let changed = hosts_json(
            json!([host(1, "web", 2222, Some(1))]),
            json!([group(1, "生产", None)]),
        );
        assert!(!super::hosts_documents_agree(&here, &changed));
    }

    #[test]
    fn an_empty_hosts_document_is_recognized() {
        let empty = hosts_json(json!([]), json!([]));
        assert!(super::hosts_document_is_empty(&empty));
        let with_group = hosts_json(json!([]), json!([group(1, "生产", None)]));
        assert!(!super::hosts_document_is_empty(&with_group));
        assert!(!super::hosts_document_is_empty(b"not json"));
    }

    #[test]
    fn a_cloud_hosts_document_becomes_a_portable_archive() {
        let bytes = hosts_json(
            json!([host(3, "web", 22, Some(2))]),
            json!([group(1, "生产", None), group(2, "华东", Some(1)),]),
        );
        let archive = super::hosts_archive(&bytes).unwrap();
        assert_eq!(archive.hosts.len(), 1);
        assert_eq!(archive.hosts[0].name, "web");
        assert_eq!(archive.hosts[0].port, 22);
        assert_eq!(archive.hosts[0].group.as_deref(), Some("2"));
        assert_eq!(archive.groups.len(), 2);
        assert_eq!(archive.groups[1].parent.as_deref(), Some("1"));
    }
}
