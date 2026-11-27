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
use subtle::ConstantTimeEq as _;
use zeroize::Zeroizing;

use super::service::SyncKind;
use crate::host::HostStore;
use crate::settings::{AppSettings, ConfigSection};

/// Bound into every v1 sealed document, so a ciphertext of another format or
/// version cannot be passed off as one of these.
const AAD: &[u8] = b"shellas-sync-v1";

/// AAD for wrapping/unwrapping the DEK with the login-password KEK.
const DEK_AAD: &[u8] = b"shellas-dek-v2";

/// AAD for wrapping/unwrapping the DEK with the recovery-code KEK.
const RECOVERY_AAD: &[u8] = b"shellas-recovery-v2";

/// AES-GCM's nonce length.
const NONCE_LEN: usize = 12;

/// AES-GCM authentication tag length.
const TAG_LEN: usize = 16;

/// DEK byte length (256-bit AES key).
const DEK_LEN: usize = 32;

/// Crockford base32 alphabet (32 symbols; excludes I, L, O, U).
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Total characters in a recovery code: 23 random payload chars (~115 bit) +
/// 1 CRC-8 check character.
pub const RECOVERY_CODE_LEN: usize = 24;
const RECOVERY_PAYLOAD_LEN: usize = 23;

/// Argon2id's cost, matching the server's documentation: 64 MiB, three
/// passes.
const MEMORY_KIB: u32 = 64 * 1024;
const PASSES: u32 = 3;
const PARALLELISM: u32 = 1;

/// The format marker of the hosts document. It is for review and backup,
/// not the sync core's device-file format.
const HOSTS_FORMAT: &str = "shellas-cloud-hosts";
const HOSTS_VERSION: i64 = 1;

/// Per-account 256-bit Data Encryption Key. Zeroized on drop.
/// Deliberately does NOT implement `Debug` or `Display` so it can never be
/// formatted into logs or error messages.
#[derive(Clone)]
pub struct Dek(Zeroizing<[u8; DEK_LEN]>);

impl Dek {
    /// Generate a fresh 256-bit random DEK.
    pub fn generate() -> Self {
        Self(Zeroizing::new(rand::random()))
    }

    /// Construct a DEK from raw 32 bytes.
    pub fn from_bytes(bytes: [u8; DEK_LEN]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// Access the raw 32-byte key material.
    pub fn as_bytes(&self) -> &[u8; DEK_LEN] {
        &self.0
    }

    /// Encode as base64url (no padding) for storage in the OS keychain DEK cache.
    pub fn to_base64(&self) -> Zeroizing<String> {
        Zeroizing::new(URL_SAFE_NO_PAD.encode(*self.0))
    }

    /// Decode a base64url-encoded DEK read back from the DEK cache.
    pub fn from_base64(encoded: &str) -> Result<Self, CryptoError> {
        let bytes = Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(encoded.trim())
                .map_err(|_| CryptoError::BadCiphertext)?,
        );
        let raw: [u8; DEK_LEN] = bytes
            .as_slice()
            .try_into()
            .map_err(|_| CryptoError::BadCiphertext)?;
        Ok(Self::from_bytes(raw))
    }
}

impl PartialEq for Dek {
    fn eq(&self, other: &Self) -> bool {
        bool::from(self.0.ct_eq(&*other.0))
    }
}

impl Eq for Dek {}

/// One-time 24-character Crockford base32 recovery code. Zeroized on drop.
/// Deliberately does NOT implement `Debug` or `Display`.
#[derive(Clone)]
pub struct RecoveryCode(Zeroizing<String>);

impl RecoveryCode {
    /// Normalized 24-character uppercase string (without hyphens).
    pub fn normalized(&self) -> Zeroizing<String> {
        self.0.clone()
    }

    /// Formatted for human display: 6 groups of 4 chars (`XXXX-XXXX-...`).
    pub fn formatted(&self) -> Zeroizing<String> {
        Zeroizing::new(format_recovery_code(&self.0))
    }
}

/// Why a user-entered recovery code is invalid before decryption is even tried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryCodeProblem {
    Empty,
    WrongLength,
    InvalidCharacter,
    BadChecksum,
}

/// What sealing or opening a document or DEK failed with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CryptoError {
    BadSalt,
    BadCiphertext,
    Key(argon2::Error),
    Cipher(String),
    TooShort,
    MissingKey,
    UnsupportedCrypto(u8),
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadSalt => formatter.write_str("bad sync salt"),
            Self::BadCiphertext => formatter.write_str("invalid ciphertext encoding"),
            Self::Key(error) => write!(formatter, "key derivation failed: {error}"),
            Self::Cipher(error) => write!(formatter, "cipher failed: {error}"),
            Self::TooShort => formatter.write_str("sealed document is too short"),
            Self::MissingKey => formatter.write_str("missing decryption key"),
            Self::UnsupportedCrypto(crypto) => {
                write!(formatter, "unsupported document crypto version: {crypto}")
            }
        }
    }
}

/// Generate a fresh 16-byte random salt encoded as base64url without padding.
pub fn generate_salt() -> String {
    let salt: [u8; 16] = rand::random();
    URL_SAFE_NO_PAD.encode(salt)
}

/// Derive a 32-byte AES key from a password (or normalized recovery code) and
/// base64url salt using Argon2id (64 MiB, 3 passes, parallelism 1).
/// Used for KEK derivation and for reading legacy `crypto=1` documents during
/// the migration window.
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

fn encrypt_raw(key: &[u8; 32], aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let cipher =
        Aes256Gcm::new_from_slice(key).map_err(|error| CryptoError::Cipher(error.to_string()))?;
    let nonce_bytes: [u8; NONCE_LEN] = rand::random();
    let nonce = Nonce::from_slice(&nonce_bytes);
    let sealed = cipher
        .encrypt(
            nonce,
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|error| CryptoError::Cipher(error.to_string()))?;
    let mut out = Vec::with_capacity(NONCE_LEN + sealed.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&sealed);
    Ok(out)
}

fn decrypt_raw(key: &[u8; 32], aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if sealed.len() < NONCE_LEN + TAG_LEN {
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
                aad,
            },
        )
        .map_err(|error| CryptoError::Cipher(error.to_string()))
}

/// Wrap `dek` with the login-password-derived `kek` (`AAD = b"shellas-dek-v2"`).
/// Format: base64url(no-pad) of `[12B nonce][32B ct + 16B tag]`.
pub fn wrap_dek(kek: &[u8; 32], dek: &Dek) -> Result<String, CryptoError> {
    let raw = encrypt_raw(kek, DEK_AAD, dek.as_bytes())?;
    Ok(URL_SAFE_NO_PAD.encode(raw))
}

/// Unwrap a DEK wrapped with [`wrap_dek`].
pub fn unwrap_dek(kek: &[u8; 32], ciphertext_b64: &str) -> Result<Dek, CryptoError> {
    let raw = URL_SAFE_NO_PAD
        .decode(ciphertext_b64.trim())
        .map_err(|_| CryptoError::BadCiphertext)?;
    let plain = Zeroizing::new(decrypt_raw(kek, DEK_AAD, &raw)?);
    let dek_bytes: [u8; DEK_LEN] = plain
        .as_slice()
        .try_into()
        .map_err(|_| CryptoError::BadCiphertext)?;
    Ok(Dek::from_bytes(dek_bytes))
}

/// Wrap `dek` with the recovery-code-derived `recovery_kek`
/// (`AAD = b"shellas-recovery-v2"`).
pub fn wrap_dek_recovery(recovery_kek: &[u8; 32], dek: &Dek) -> Result<String, CryptoError> {
    let raw = encrypt_raw(recovery_kek, RECOVERY_AAD, dek.as_bytes())?;
    Ok(URL_SAFE_NO_PAD.encode(raw))
}

/// Unwrap a DEK wrapped with [`wrap_dek_recovery`].
pub fn unwrap_dek_recovery(
    recovery_kek: &[u8; 32],
    ciphertext_b64: &str,
) -> Result<Dek, CryptoError> {
    let raw = URL_SAFE_NO_PAD
        .decode(ciphertext_b64.trim())
        .map_err(|_| CryptoError::BadCiphertext)?;
    let plain = Zeroizing::new(decrypt_raw(recovery_kek, RECOVERY_AAD, &raw)?);
    let dek_bytes: [u8; DEK_LEN] = plain
        .as_slice()
        .try_into()
        .map_err(|_| CryptoError::BadCiphertext)?;
    Ok(Dek::from_bytes(dek_bytes))
}

fn doc_v2_aad(kind: SyncKind) -> String {
    format!("shellas-doc-v2:{}", kind.as_str())
}

/// Seal a `crypto=2` document with the account's DEK
/// (`AAD = b"shellas-doc-v2:<kind>"`). No version prefix byte.
pub fn seal_with_dek(dek: &Dek, kind: SyncKind, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let aad = doc_v2_aad(kind);
    encrypt_raw(dek.as_bytes(), aad.as_bytes(), plaintext)
}

/// Open a `crypto=2` document sealed with [`seal_with_dek`].
pub fn open_with_dek(dek: &Dek, kind: SyncKind, sealed: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let aad = doc_v2_aad(kind);
    decrypt_raw(dek.as_bytes(), aad.as_bytes(), sealed)
}

/// Strictly dispatch document decryption by its explicit `crypto` tag (`1` or
/// `2`). Never sniffs the first byte of `sealed`.
pub fn open_document(
    crypto: u8,
    kind: SyncKind,
    dek: Option<&Dek>,
    legacy_key: Option<&[u8; 32]>,
    sealed: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    match crypto {
        1 => {
            let key = legacy_key.ok_or(CryptoError::MissingKey)?;
            open(key, sealed)
        }
        2 => {
            let dek = dek.ok_or(CryptoError::MissingKey)?;
            open_with_dek(dek, kind, sealed)
        }
        other => Err(CryptoError::UnsupportedCrypto(other)),
    }
}

/// CRC-8 (polynomial 0x07) truncated to 5 bits for the 24th Crockford check
/// character.
fn crc8_check_char(payload: &[u8]) -> char {
    let mut crc: u8 = 0;
    for &byte in payload {
        crc ^= byte;
        for _ in 0..8 {
            if crc & 0x80 != 0 {
                crc = (crc << 1) ^ 0x07;
            } else {
                crc <<= 1;
            }
        }
    }
    CROCKFORD[(crc & 0x1F) as usize] as char
}

/// Generate a fresh 24-character Crockford base32 recovery code (23 random
/// chars ≈ 115 bits + 1 CRC-8 check char).
pub fn generate_recovery_code() -> RecoveryCode {
    let mut code = String::with_capacity(RECOVERY_CODE_LEN);
    let random_bytes: [u8; RECOVERY_PAYLOAD_LEN] = rand::random();
    for byte in random_bytes {
        code.push(CROCKFORD[(byte & 0x1F) as usize] as char);
    }
    let check = crc8_check_char(code.as_bytes());
    code.push(check);
    RecoveryCode(Zeroizing::new(code))
}

/// Normalize a user-entered recovery code: uppercase, strip whitespace and
/// hyphens, map `O -> 0`, `I -> 1`, `L -> 1`.
pub fn normalize_recovery_code(input: &str) -> Zeroizing<String> {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch.is_ascii_whitespace() || ch == '-' {
            continue;
        }
        let upper = ch.to_ascii_uppercase();
        let mapped = match upper {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        };
        out.push(mapped);
    }
    Zeroizing::new(out)
}

/// Format a normalized 24-character recovery code into 6 groups of 4 separated
/// by hyphens (`XXXX-XXXX-XXXX-XXXX-XXXX-XXXX`).
pub fn format_recovery_code(normalized: &str) -> String {
    let mut out = String::with_capacity(normalized.len() + 5);
    for (index, ch) in normalized.chars().enumerate() {
        if index > 0 && index % 4 == 0 {
            out.push('-');
        }
        out.push(ch);
    }
    out
}

/// Validate a user-entered recovery code (normalization + Crockford alphabet +
/// 24-char length + CRC-8 check character). Returns the normalized 24-char
/// string on success.
pub fn check_recovery_code(input: &str) -> Result<Zeroizing<String>, RecoveryCodeProblem> {
    let normalized = normalize_recovery_code(input);
    if normalized.is_empty() {
        return Err(RecoveryCodeProblem::Empty);
    }
    if normalized.len() != RECOVERY_CODE_LEN {
        return Err(RecoveryCodeProblem::WrongLength);
    }
    if !normalized.as_bytes().iter().all(|b| CROCKFORD.contains(b)) {
        return Err(RecoveryCodeProblem::InvalidCharacter);
    }
    let (payload, check) = normalized.as_bytes().split_at(RECOVERY_PAYLOAD_LEN);
    let expected = crc8_check_char(payload) as u8;
    if check[0] != expected {
        return Err(RecoveryCodeProblem::BadChecksum);
    }
    Ok(normalized)
}

/// Derive the recovery KEK from a validated/normalized recovery code and
/// `recovery_salt` using Argon2id (64 MiB, 3 passes).
pub fn derive_recovery_key(
    normalized_code: &str,
    recovery_salt: &str,
) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
    derive_key(normalized_code, recovery_salt)
}

/// `nonce || ciphertext`, as a v1 (`crypto=1`) document is uploaded.
pub fn seal(key: &[u8; 32], plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
    encrypt_raw(key, AAD, plaintext)
}

/// Open what [`seal`] wrote (`crypto=1`). A wrong password fails here rather
/// than producing garbage.
pub fn open(key: &[u8; 32], sealed: &[u8]) -> Result<Vec<u8>, CryptoError> {
    decrypt_raw(key, AAD, sealed)
}

/// The `X-Snapshot-Sha256` header the upload needs.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The marker naming the groups a settings document carries.
pub const SECTIONS_KEY: &str = "sync_sections";

/// The marker naming when each leaf of the settings last changed here:
/// `{ "interface.font_size": 1763..., ... }`, milliseconds since the epoch.
/// It travels with the document so two computers settle a field they both
/// changed on the later change; see [`merge_settings_documents`].
pub const MODIFIED_KEY: &str = "modified";

/// The settings document: only the groups the user chose, taken from the
/// `settings.json` shape on this computer, with the change stamps of those
/// groups' fields.
pub fn settings_document(
    settings: &AppSettings,
    sections: &BTreeSet<ConfigSection>,
) -> Result<Vec<u8>, String> {
    let Value::Object(mut object) =
        serde_json::to_value(settings).map_err(|error| error.to_string())?
    else {
        return Err("settings are not an object".to_owned());
    };
    let stamps = object.remove(MODIFIED_KEY);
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
    if let Some(Value::Object(stamps)) = stamps {
        let carried: serde_json::Map<String, Value> = stamps
            .into_iter()
            .filter(|(path, _)| fields.contains(path.split('.').next().unwrap_or_default()))
            .collect();
        if !carried.is_empty() {
            object.insert(MODIFIED_KEY.to_owned(), Value::Object(carried));
        }
    }
    serde_json::to_vec(&Value::Object(object)).map_err(|error| error.to_string())
}

/// The settings documents of two computers, merged field by field: where
/// both carry a different value for the same leaf, the one whose document
/// says it changed later wins; a tie keeps `local`, the computer doing the
/// merging. A leaf only one side has is kept as it is — nothing is dropped.
pub fn merge_settings_documents(local: &[u8], cloud: &[u8]) -> Result<Vec<u8>, String> {
    let local: Value = serde_json::from_slice(local).map_err(|error| error.to_string())?;
    let cloud: Value = serde_json::from_slice(cloud).map_err(|error| error.to_string())?;
    let sections: BTreeSet<ConfigSection> =
        [&local, &cloud].into_iter().flat_map(sections_of).collect();
    let fields: BTreeSet<&str> = sections
        .iter()
        .flat_map(|section| section.fields().iter().copied())
        .collect();
    let local_leaves = leaves(&local, &fields);
    let cloud_leaves = leaves(&cloud, &fields);
    let local_stamps = stamps_of(&local);
    let cloud_stamps = stamps_of(&cloud);
    let mut merged = serde_json::Map::new();
    let mut modified = serde_json::Map::new();
    let mut paths: BTreeSet<&String> = local_leaves.keys().collect();
    paths.extend(cloud_leaves.keys());
    for path in paths {
        let here = local_leaves.get(path);
        let there = cloud_leaves.get(path);
        let value = match (here, there) {
            (Some(here), Some(there)) if here != there => {
                let here_at = local_stamps.get(path).copied().unwrap_or(0);
                let there_at = cloud_stamps.get(path).copied().unwrap_or(0);
                if there_at > here_at { there } else { here }
            }
            (Some(here), _) => here,
            (None, Some(there)) => there,
            (None, None) => continue,
        };
        set_path(&mut merged, path, value.clone());
        let later = local_stamps
            .get(path)
            .copied()
            .unwrap_or(0)
            .max(cloud_stamps.get(path).copied().unwrap_or(0));
        if later > 0 {
            modified.insert(path.clone(), later.into());
        }
    }
    merged.insert(
        SECTIONS_KEY.to_owned(),
        Value::Array(
            sections
                .iter()
                .map(|section| Value::String(section.key().to_owned()))
                .collect(),
        ),
    );
    if !modified.is_empty() {
        merged.insert(MODIFIED_KEY.to_owned(), Value::Object(modified));
    }
    serde_json::to_vec(&Value::Object(merged)).map_err(|error| error.to_string())
}

/// The groups a settings document carries, or what a fresh account syncs
/// when it predates the marker.
fn sections_of(document: &Value) -> BTreeSet<ConfigSection> {
    match document.get(SECTIONS_KEY) {
        Some(Value::Array(keys)) => keys
            .iter()
            .filter_map(Value::as_str)
            .filter_map(ConfigSection::from_key)
            .collect(),
        _ => ConfigSection::default_selection(),
    }
}

/// A document's change stamps, by leaf path.
fn stamps_of(document: &Value) -> std::collections::BTreeMap<String, u64> {
    document
        .get(MODIFIED_KEY)
        .and_then(Value::as_object)
        .map(|stamps| {
            stamps
                .iter()
                .filter_map(|(path, at)| Some((path.clone(), at.as_u64()?)))
                .collect()
        })
        .unwrap_or_default()
}

/// The document's leaves of the carried fields, by path.
fn leaves(document: &Value, fields: &BTreeSet<&str>) -> std::collections::BTreeMap<String, Value> {
    let mut out = std::collections::BTreeMap::new();
    let Some(object) = document.as_object() else {
        return out;
    };
    for (key, value) in object {
        if fields.contains(key.as_str()) {
            flatten(key, value, &mut out);
        }
    }
    out
}

/// One leaf, or a whole list: a list's order is part of its value.
fn flatten(path: &str, value: &Value, out: &mut std::collections::BTreeMap<String, Value>) {
    match value {
        Value::Object(object) if !object.is_empty() => {
            for (key, inner) in object {
                flatten(&format!("{path}.{key}"), inner, out);
            }
        }
        _ => {
            out.insert(path.to_owned(), value.clone());
        }
    }
}

fn set_path(object: &mut serde_json::Map<String, Value>, path: &str, value: Value) {
    let Some((first, rest)) = path.split_once('.') else {
        object.insert(path.to_owned(), value);
        return;
    };
    let entry = object
        .entry(first.to_owned())
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(serde_json::Map::new());
    }
    if let Value::Object(inner) = entry {
        set_path(inner, rest, value);
    }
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
        super::service::SyncKind::Settings => settings_documents_agree(a, b),
        super::service::SyncKind::Hosts => hosts_documents_agree(a, b),
    }
}

/// Compare two settings documents by what they set. The change stamps are
/// bookkeeping for a merge, not a setting: two computers that set the same
/// values at different times agree, and must not be sent to a conflict.
fn settings_documents_agree(a: &[u8], b: &[u8]) -> bool {
    let without_stamps = |bytes: &[u8]| -> Option<Value> {
        let mut value: Value = serde_json::from_slice(bytes).ok()?;
        value.as_object_mut()?.remove(MODIFIED_KEY);
        Some(value)
    };
    match (without_stamps(a), without_stamps(b)) {
        (Some(a), Some(b)) => a == b,
        _ => a == b,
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
    let paths = group_paths(value);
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

/// The hosts documents of two computers, merged host by host: a host both
/// have is taken from the side that changed it later, a host only one side
/// has is kept, and groups are kept by their full path. Nothing is deleted,
/// and the result is a full document, fit to be uploaded as it is.
pub fn merge_hosts_documents(local: &[u8], cloud: &[u8]) -> Result<Vec<u8>, String> {
    let local: Value = serde_json::from_slice(local).map_err(|error| error.to_string())?;
    let cloud: Value = serde_json::from_slice(cloud).map_err(|error| error.to_string())?;
    let mut groups: std::collections::BTreeMap<String, (u64, Value)> =
        std::collections::BTreeMap::new();
    let mut hosts: std::collections::BTreeMap<String, (u64, Value, String)> =
        std::collections::BTreeMap::new();
    // This computer's copy first, so a tie stays with it.
    for document in [&local, &cloud] {
        let paths = group_paths(document);
        for (id, record) in groups_by_id(document) {
            let Some(path) = paths.get(&id).filter(|path| !path.is_empty()) else {
                continue;
            };
            let edited = edited_ms(&record);
            let later = groups.get(path).is_none_or(|(seen, _)| edited > *seen);
            if later {
                groups.insert(path.clone(), (edited, record));
            }
        }
        for host in hosts_in(document) {
            let edited = edited_ms(&host);
            let group = host
                .get("group")
                .and_then(Value::as_i64)
                .and_then(|id| paths.get(&id).cloned())
                .unwrap_or_default();
            let key = host_identity(&host);
            let later = hosts.get(&key).is_none_or(|(seen, _, _)| edited > *seen);
            if later {
                hosts.insert(key, (edited, host, group));
            }
        }
    }
    // Groups are numbered by path, so a parent's number is known before its
    // children's and a host can name its group.
    let ids: std::collections::BTreeMap<&str, i64> = groups
        .keys()
        .enumerate()
        .map(|(index, path)| (path.as_str(), index as i64 + 1))
        .collect();
    let groups_out: Vec<Value> = groups
        .iter()
        .map(|(path, (_, record))| {
            let parent = path
                .rsplit_once('/')
                .and_then(|(parent, _)| ids.get(parent).copied());
            json!({
                "id": ids[path.as_str()],
                "sync_id": record.get("sync_id").cloned().unwrap_or(Value::Null),
                "name": path.rsplit('/').next().unwrap_or(path.as_str()),
                "parent": parent,
                "sort_order": record.get("sort_order").cloned().unwrap_or(json!(0)),
                "edited_ms": record.get("edited_ms").cloned().unwrap_or(json!(0)),
            })
        })
        .collect();
    let hosts_out: Vec<Value> = hosts
        .values()
        .enumerate()
        .map(|(index, (_, host, group))| {
            let mut host = host.clone();
            if let Value::Object(object) = &mut host {
                object.insert("id".to_owned(), json!(index as i64 + 1));
                object.insert(
                    "group".to_owned(),
                    ids.get(group.as_str())
                        .copied()
                        .map(|id| json!(id))
                        .unwrap_or(Value::Null),
                );
            }
            host
        })
        .collect();
    let document = json!({
        "format": HOSTS_FORMAT,
        "version": HOSTS_VERSION,
        "exported_at": chrono::Utc::now().to_rfc3339(),
        "hosts": hosts_out,
        "groups": groups_out,
    });
    serde_json::to_vec_pretty(&document).map_err(|error| error.to_string())
}

/// A hosts document cut down to the hosts `wanted` names by public id, with
/// the groups those hosts sit in: what importing just those needs, without
/// emptying the groups a merge left alone.
pub fn only_hosts(bytes: &[u8], wanted: &BTreeSet<String>) -> Result<Vec<u8>, String> {
    let document: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let paths = group_paths(&document);
    let hosts: Vec<Value> = hosts_in(&document)
        .into_iter()
        .filter(|host| {
            host.get("public_id")
                .and_then(Value::as_str)
                .is_some_and(|id| wanted.contains(id))
        })
        .collect();
    let needed: BTreeSet<String> = hosts
        .iter()
        .filter_map(|host| {
            host.get("group")
                .and_then(Value::as_i64)
                .and_then(|id| paths.get(&id).cloned())
        })
        .collect();
    // A group comes along when a kept host sits in it or below it; every
    // ancestor of such a group comes along that way too.
    let groups: Vec<Value> = groups_by_id(&document)
        .into_iter()
        .filter(|(id, _)| {
            paths.get(id).is_some_and(|path| {
                needed
                    .iter()
                    .any(|need| need == path || need.starts_with(&format!("{path}/")))
            })
        })
        .map(|(_, record)| record)
        .collect();
    let document = json!({
        "format": HOSTS_FORMAT,
        "version": HOSTS_VERSION,
        "exported_at": chrono::Utc::now().to_rfc3339(),
        "hosts": hosts,
        "groups": groups,
    });
    serde_json::to_vec_pretty(&document).map_err(|error| error.to_string())
}

/// One host of a hosts document, as putting a merge onto this computer
/// needs it: which saved host it is, what changed, and which group by path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloudHost {
    pub public_id: String,
    pub name: String,
    pub address: String,
    pub port: u16,
    pub user: String,
    pub notes: String,
    /// The group's full path, empty for a host at the root.
    pub group: String,
    /// The detected system, as the database spells it.
    pub os: Option<String>,
    pub edited_ms: u64,
}

/// Every host of a hosts document, with its group's path.
pub fn hosts_of(bytes: &[u8]) -> Result<Vec<CloudHost>, String> {
    let document: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let paths = group_paths(&document);
    Ok(hosts_in(&document)
        .into_iter()
        .map(|host| {
            let text = |key: &str| {
                host.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            CloudHost {
                public_id: text("public_id"),
                name: text("name"),
                address: text("address"),
                port: host.get("port").and_then(Value::as_u64).unwrap_or(22) as u16,
                user: text("user"),
                notes: text("notes"),
                group: host
                    .get("group")
                    .and_then(Value::as_i64)
                    .and_then(|id| paths.get(&id).cloned())
                    .unwrap_or_default(),
                os: host.get("os").and_then(Value::as_str).map(str::to_owned),
                edited_ms: edited_ms(&host),
            }
        })
        .collect())
}

fn edited_ms(record: &Value) -> u64 {
    record.get("edited_ms").and_then(Value::as_u64).unwrap_or(0)
}

/// What makes a host the same host on two computers. The public id is made
/// for this; a document from an older build is matched by what it says.
fn host_identity(host: &Value) -> String {
    let text = |key: &str| {
        host.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    match host.get("public_id").and_then(Value::as_str) {
        Some(id) if !id.is_empty() => id.to_owned(),
        _ => format!(
            "{}\u{1f}{}\u{1f}{}\u{1f}{}",
            text("name"),
            text("address"),
            host.get("port").and_then(Value::as_u64).unwrap_or(22),
            text("user")
        ),
    }
}

fn groups_by_id(document: &Value) -> Vec<(i64, Value)> {
    document
        .get("groups")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|group| Some((group.get("id").and_then(Value::as_i64)?, group.clone())))
        .collect()
}

fn hosts_in(document: &Value) -> Vec<Value> {
    document
        .get("hosts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Each group's full path in a hosts document, by the document's own id.
fn group_paths(document: &Value) -> std::collections::HashMap<i64, String> {
    let groups = group_rows(document);
    let mut paths = std::collections::HashMap::new();
    for (id, _, _) in &groups {
        resolve_group(*id, &groups, &mut paths, 0);
    }
    paths
}

/// The groups of a hosts document as id, name and parent.
fn group_rows(document: &Value) -> Vec<(i64, String, Option<i64>)> {
    document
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
        .collect()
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
                // When this host last changed here: the merge settles a
                // host two computers both changed on the later one.
                "edited_ms": host.edited_ms,
            })
        })
        .collect();
    let groups: Vec<Value> = data
        .groups()
        .iter()
        .map(|group| {
            json!({
                "id": group.id.0,
                // The identity a merge matches groups by, across computers.
                "sync_id": group.sync_id.as_str(),
                "name": group.name.to_string(),
                "parent": group.parent.map(|id| id.0),
                "sort_order": group.sort_order,
                "edited_ms": group.edited_ms,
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

    #[test]
    fn the_settings_document_carries_when_each_field_changed() {
        let mut settings = AppSettings::default();
        settings.interface.font_size = 15.0;
        settings
            .modified
            .insert("interface.font_size".to_owned(), 42);
        settings.modified.insert("window.width".to_owned(), 43);
        let sections = BTreeSet::from([ConfigSection::Appearance]);
        let document = super::settings_document(&settings, &sections).unwrap();
        let value: Value = serde_json::from_slice(&document).unwrap();
        assert_eq!(value["modified"]["interface.font_size"], json!(42));
        // A field the document does not carry keeps out, stamps included.
        assert!(value["modified"].get("window.width").is_none());
        // And the stamps read back with the values.
        let read = super::read_settings_document(&document).unwrap();
        assert_eq!(read.settings.modified.get("interface.font_size"), Some(&42));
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

    /// A settings document with one field and the stamp it changed at.
    fn settings_json(font_size: f64, changed_at: u64) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "sync_sections": ["appearance"],
            "interface": {"font_size": font_size},
            "modified": {"interface.font_size": changed_at},
        }))
        .unwrap()
    }

    fn merged_font_size(local: &[u8], cloud: &[u8]) -> f64 {
        let merged: Value =
            serde_json::from_slice(&super::merge_settings_documents(local, cloud).unwrap())
                .unwrap();
        merged["interface"]["font_size"].as_f64().unwrap()
    }

    #[test]
    fn a_settings_merge_takes_the_later_change_of_each_field() {
        // Changed here later: this computer's value stays.
        assert_eq!(
            merged_font_size(&settings_json(13.0, 300), &settings_json(18.0, 100)),
            13.0
        );
        // Changed there later: the cloud copy wins.
        assert_eq!(
            merged_font_size(&settings_json(13.0, 100), &settings_json(18.0, 300)),
            18.0
        );
        // A document without stamps (an older build) never outranks a
        // change made here.
        assert_eq!(
            merged_font_size(&settings_json(13.0, 100), &settings_json(18.0, 0)),
            13.0
        );
    }

    #[test]
    fn the_change_stamps_are_not_part_of_the_comparison() {
        // The same values set at different times on two computers agree:
        // stamps only matter when the values themselves differ.
        assert!(super::documents_agree(
            crate::account::service::SyncKind::Settings,
            &settings_json(13.0, 100),
            &settings_json(13.0, 900),
        ));
        assert!(!super::documents_agree(
            crate::account::service::SyncKind::Settings,
            &settings_json(13.0, 900),
            &settings_json(18.0, 100),
        ));
    }

    #[test]
    fn a_merge_keeps_a_field_only_one_side_has() {
        let local = serde_json::to_vec(&json!({
            "sync_sections": ["appearance"],
            "interface": {"font_size": 13.0},
        }))
        .unwrap();
        let cloud = serde_json::to_vec(&json!({
            "sync_sections": ["appearance"],
            "language": "en",
            "modified": {"language": 5},
        }))
        .unwrap();
        let merged: Value =
            serde_json::from_slice(&super::merge_settings_documents(&local, &cloud).unwrap())
                .unwrap();
        assert_eq!(merged["interface"]["font_size"], json!(13.0));
        assert_eq!(merged["language"], json!("en"));
        assert_eq!(merged["modified"]["language"], json!(5));
    }

    fn host_edited(id: i64, public_id: &str, name: &str, edited_ms: u64) -> Value {
        let mut host = host(id, name, 22, None);
        host["public_id"] = json!(public_id);
        host["edited_ms"] = json!(edited_ms);
        host
    }

    #[test]
    fn a_hosts_merge_takes_the_later_change_of_each_host() {
        // The cloud changed web later: its name and port win.
        let local = hosts_json(json!([host_edited(1, "p-1", "web", 100)]), json!([]));
        let cloud = hosts_json(
            json!([{
                "id": 4,
                "public_id": "p-1",
                "name": "web",
                "protocol": "ssh",
                "address": "example.test",
                "port": 2222,
                "user": "root",
                "auth": "password",
                "group": null,
                "notes": "",
                "os": null,
                "edited_ms": 300,
            }]),
            json!([]),
        );
        let merged: Value =
            serde_json::from_slice(&super::merge_hosts_documents(&local, &cloud).unwrap()).unwrap();
        assert_eq!(merged["hosts"][0]["port"], json!(2222));

        // The other way round, this computer's copy stays, and a host only
        // the cloud had is added.
        let local = hosts_json(json!([host_edited(1, "p-1", "web", 300)]), json!([]));
        let cloud = hosts_json(
            json!([
                host_edited(4, "p-1", "web-cloud", 100),
                host_edited(5, "p-2", "db", 100),
            ]),
            json!([]),
        );
        let merged: Value =
            serde_json::from_slice(&super::merge_hosts_documents(&local, &cloud).unwrap()).unwrap();
        let hosts = merged["hosts"].as_array().unwrap();
        assert_eq!(hosts.len(), 2);
        assert!(
            hosts
                .iter()
                .any(|host| host["public_id"] == json!("p-1") && host["name"] == json!("web"))
        );
        assert!(hosts.iter().any(|host| host["public_id"] == json!("p-2")));
    }

    #[test]
    fn a_merge_keeps_the_groups_its_hosts_sit_in() {
        let local = hosts_json(
            json!([host_edited(1, "p-1", "web", 100)]),
            json!([group(1, "生产", None)]),
        );
        let cloud = hosts_json(
            json!([{
                "id": 9,
                "public_id": "p-9",
                "name": "db",
                "protocol": "ssh",
                "address": "db.test",
                "port": 22,
                "user": "root",
                "auth": "password",
                "group": 8,
                "notes": "",
                "os": null,
                "edited_ms": 100,
            }]),
            json!([group(7, "生产", None), group(8, "华东", Some(7))]),
        );
        let merged =
            serde_json::from_slice::<Value>(&super::merge_hosts_documents(&local, &cloud).unwrap())
                .unwrap();
        let archive = super::hosts_archive(&serde_json::to_vec(&merged).unwrap()).unwrap();
        let paths: Vec<_> = super::group_paths(&merged).into_values().collect();
        assert!(paths.contains(&"生产".to_owned()));
        assert!(paths.contains(&"生产/华东".to_owned()));
        // The cloud's host keeps the cloud group, now under the merged tree.
        let db = archive.hosts.iter().find(|host| host.name == "db").unwrap();
        let id = db.group.clone().unwrap();
        let group = archive.groups.iter().find(|group| group.id == id).unwrap();
        let parent = group.parent.clone().unwrap();
        let parent = archive
            .groups
            .iter()
            .find(|group| group.id == parent)
            .unwrap();
        assert_eq!(parent.name, "生产");
    }

    #[test]
    fn only_hosts_keeps_the_groups_those_hosts_sit_in() {
        let bytes = hosts_json(
            json!([
                host_edited(1, "p-1", "web", 1),
                {
                    "id": 2,
                    "public_id": "p-2",
                    "name": "db",
                    "protocol": "ssh",
                    "address": "db.test",
                    "port": 22,
                    "user": "root",
                    "auth": "password",
                    "group": 2,
                    "notes": "",
                    "os": null,
                    "edited_ms": 1,
                },
            ]),
            json!([
                group(1, "生产", None),
                group(2, "测试", None),
                group(3, "华东", Some(1))
            ]),
        );
        let wanted = std::collections::BTreeSet::from(["p-2".to_owned()]);
        let only = super::only_hosts(&bytes, &wanted).unwrap();
        let archive = super::hosts_archive(&only).unwrap();
        assert_eq!(archive.hosts.len(), 1);
        assert_eq!(archive.hosts[0].name, "db");
        // Only the group the kept host sits in comes along: neither 生产 nor
        // its child 华东 is used by one.
        assert_eq!(archive.groups.len(), 1);
        assert_eq!(archive.groups[0].name, "测试");
    }

    #[test]
    fn dek_wrap_and_unwrap_round_trips_and_rejects_aad_mismatch() {
        let dek = super::Dek::generate();
        let kek: [u8; 32] = rand::random();
        let wrapped = super::wrap_dek(&kek, &dek).unwrap();

        // Correct AAD unwraps to the exact same DEK.
        let unwrapped = super::unwrap_dek(&kek, &wrapped).unwrap();
        assert!(unwrapped == dek);

        // Unwrapping a login-wrapped DEK with the recovery AAD must fail.
        assert!(super::unwrap_dek_recovery(&kek, &wrapped).is_err());

        // Vice versa: wrapping with recovery AAD and unwrapping with login AAD must fail.
        let rec_wrapped = super::wrap_dek_recovery(&kek, &dek).unwrap();
        assert!(super::unwrap_dek(&kek, &rec_wrapped).is_err());
        assert!(super::unwrap_dek_recovery(&kek, &rec_wrapped).unwrap() == dek);
    }

    #[test]
    fn recovery_wrap_and_login_wrap_yield_the_same_dek() {
        let dek = super::Dek::generate();
        let login_salt = super::generate_salt();
        let recovery_salt = super::generate_salt();
        let recovery_code = super::generate_recovery_code();
        let formatted = recovery_code.formatted();

        let login_kek = super::derive_key("CorrectHorse99!", &login_salt).unwrap();
        let normalized = super::check_recovery_code(&formatted).unwrap();
        let recovery_kek = super::derive_recovery_key(&normalized, &recovery_salt).unwrap();

        let dek_ct = super::wrap_dek(&login_kek, &dek).unwrap();
        let rec_ct = super::wrap_dek_recovery(&recovery_kek, &dek).unwrap();

        let from_login = super::unwrap_dek(&login_kek, &dek_ct).unwrap();
        let from_recovery = super::unwrap_dek_recovery(&recovery_kek, &rec_ct).unwrap();
        assert!(from_login == dek);
        assert!(from_recovery == dek);
        assert!(from_login == from_recovery);
    }

    #[test]
    fn doc_v2_aad_binds_kind_and_never_sniffs_first_byte() {
        use aes_gcm::aead::{Aead as _, Payload};
        use aes_gcm::{Aes256Gcm, KeyInit as _, Nonce};

        let dek = super::Dek::generate();
        let legacy_key: [u8; 32] = rand::random();
        let plaintext = b"{\"hosts\":[]}";

        // Seal with DEK for Hosts: opening as Settings must fail (AAD mismatch).
        let sealed_hosts = super::seal_with_dek(&dek, super::SyncKind::Hosts, plaintext).unwrap();
        assert_eq!(
            super::open_with_dek(&dek, super::SyncKind::Hosts, &sealed_hosts).unwrap(),
            plaintext
        );
        assert!(super::open_with_dek(&dek, super::SyncKind::Settings, &sealed_hosts).is_err());

        // Construct a v1 ciphertext whose first byte is intentionally `2`,
        // and a v2 ciphertext whose first byte is intentionally `1`, to prove
        // `open_document` dispatches strictly by the explicit `crypto` tag and
        // never sniffs the first byte.
        let cipher_v1 = Aes256Gcm::new_from_slice(&legacy_key).unwrap();
        let mut nonce_starts_with_2 = [0u8; 12];
        nonce_starts_with_2[0] = 2;
        let mut v1_with_leading_2 = nonce_starts_with_2.to_vec();
        v1_with_leading_2.extend_from_slice(
            &cipher_v1
                .encrypt(
                    Nonce::from_slice(&nonce_starts_with_2),
                    Payload {
                        msg: plaintext,
                        aad: super::AAD,
                    },
                )
                .unwrap(),
        );
        assert_eq!(v1_with_leading_2[0], 2);
        assert_eq!(
            super::open_document(
                1,
                super::SyncKind::Hosts,
                Some(&dek),
                Some(&legacy_key),
                &v1_with_leading_2,
            )
            .unwrap(),
            plaintext
        );
        assert!(
            super::open_document(
                2,
                super::SyncKind::Hosts,
                Some(&dek),
                Some(&legacy_key),
                &v1_with_leading_2,
            )
            .is_err()
        );

        let cipher_v2 = Aes256Gcm::new_from_slice(dek.as_bytes()).unwrap();
        let mut nonce_starts_with_1 = [0u8; 12];
        nonce_starts_with_1[0] = 1;
        let mut v2_with_leading_1 = nonce_starts_with_1.to_vec();
        v2_with_leading_1.extend_from_slice(
            &cipher_v2
                .encrypt(
                    Nonce::from_slice(&nonce_starts_with_1),
                    Payload {
                        msg: plaintext,
                        aad: b"shellas-doc-v2:hosts",
                    },
                )
                .unwrap(),
        );
        assert_eq!(v2_with_leading_1[0], 1);
        assert_eq!(
            super::open_document(
                2,
                super::SyncKind::Hosts,
                Some(&dek),
                Some(&legacy_key),
                &v2_with_leading_1,
            )
            .unwrap(),
            plaintext
        );
        assert!(
            super::open_document(
                1,
                super::SyncKind::Hosts,
                Some(&dek),
                Some(&legacy_key),
                &v2_with_leading_1,
            )
            .is_err()
        );
        assert_eq!(
            super::open_document(
                3,
                super::SyncKind::Hosts,
                Some(&dek),
                Some(&legacy_key),
                &v2_with_leading_1,
            ),
            Err(super::CryptoError::UnsupportedCrypto(3))
        );
    }

    #[test]
    fn recovery_code_normalizes_formats_and_verifies_checksum() {
        let code = super::generate_recovery_code();
        let normalized = code.normalized();
        let formatted = code.formatted();
        assert_eq!(normalized.len(), 24);
        assert_eq!(formatted.len(), 29); // 24 + 5 hyphens
        assert_eq!(formatted.split('-').count(), 6);
        assert!(formatted.split('-').all(|g| g.len() == 4));

        // Lowercase + spaces + O->0 / I->1 / L->1 normalization.
        let messy = formatted
            .to_lowercase()
            .replace('-', " ")
            .replace('0', "o")
            .replace('1', "i");
        assert_eq!(
            super::check_recovery_code(&messy).unwrap().as_str(),
            normalized.as_str()
        );

        // Single-character flip fails checksum.
        let mut tampered = normalized.as_str().to_owned();
        let first = tampered.as_bytes()[0];
        let replacement = if first == b'0' { '1' } else { '0' };
        tampered.replace_range(0..1, &replacement.to_string());
        assert_eq!(
            super::check_recovery_code(&tampered),
            Err(super::RecoveryCodeProblem::BadChecksum)
        );

        assert_eq!(
            super::check_recovery_code("   "),
            Err(super::RecoveryCodeProblem::Empty)
        );
        assert_eq!(
            super::check_recovery_code("ABCD-EFGH"),
            Err(super::RecoveryCodeProblem::WrongLength)
        );
        assert_eq!(
            super::check_recovery_code("UUUU-UUUU-UUUU-UUUU-UUUU-UUUU"),
            Err(super::RecoveryCodeProblem::InvalidCharacter)
        );
    }
}
