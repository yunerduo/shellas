//! The account server's API: sign-in, the profile, and the cloud sync
//! documents. Blocking calls, made from a background thread; the store
//! never touches the network on the UI thread.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zeroize::Zeroizing;

/// Where the account server lives. The website and the update feed are on
/// the same host.
pub const API_BASE: &str = "https://shellas.agree.host";

/// The largest picture the server takes, in bytes: 2 MiB.
pub const MAX_AVATAR_BYTES: usize = 2 * 1024 * 1024;

/// The `recovery` wrap inside `sync_key` (or `rotate_recovery`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryKeyData {
    pub ciphertext: String,
    pub salt: String,
}

/// Client-submitted `sync_key` payload (no `set_at`; assigned by server).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncKeyUpload {
    pub version: i64,
    pub ciphertext: String,
    pub salt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery: Option<RecoveryKeyData>,
}

/// Server-returned `sync_key` object (contract §4.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncKey {
    pub version: i64,
    pub ciphertext: String,
    pub salt: String,
    #[serde(default)]
    pub recovery: Option<RecoveryKeyData>,
    #[serde(default)]
    pub set_at: String,
}

/// Tri-state representation of `sync_key` in register / login / refresh / me
/// responses (contract §4.1 & client design §5).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ServerSyncKey {
    /// Key absent from JSON: legacy server that does not support DEK yet.
    #[default]
    Unsupported,
    /// `"sync_key": null`: new server, account has not set a DEK (`dek_version=0`).
    Unset,
    /// `"sync_key": { ... }`: new server, DEK is configured (`dek_version=1`).
    Set(SyncKey),
}

impl ServerSyncKey {
    pub fn as_set(&self) -> Option<&SyncKey> {
        match self {
            Self::Set(key) => Some(key),
            _ => None,
        }
    }

    pub fn is_set(&self) -> bool {
        matches!(self, Self::Set(_))
    }
}

/// How the client proved possession of the DEK when calling `PUT /me/sync-key`
/// with `mode=rewrap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RewrapVia {
    Password,
    Recovery,
}

impl RewrapVia {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Recovery => "recovery",
        }
    }
}

/// Request body for `PUT /api/v1/me/sync-key` (contract §4.6).
#[derive(Clone)]
pub enum SyncKeyRequest {
    Create {
        expect_dek_version: i64,
        sync_key: SyncKeyUpload,
    },
    Rewrap {
        expect_dek_version: i64,
        current_password: Zeroizing<String>,
        via: RewrapVia,
        sync_key: SyncKeyUpload,
    },
    RotateRecovery {
        current_password: Zeroizing<String>,
        recovery: RecoveryKeyData,
    },
}

/// The account's profile as the server returns it.
#[derive(Clone, Debug)]
pub struct MeReply {
    pub username: String,
    pub email: Option<String>,
    pub nickname: Option<String>,
    /// Relative to the API's scheme and host, e.g. `/api/v1/avatars/…png`.
    pub avatar_url: Option<String>,
    /// Grows by one whenever the nickname or the avatar really changes.
    pub profile_version: i64,
    pub profile_updated_at: String,
    pub quota_bytes: u64,
    pub used_bytes: u64,
    pub sync_salt: String,
    pub created_at: String,
    /// Tri-state `sync_key` from register / login / refresh / me.
    pub sync_key: ServerSyncKey,
    /// Display-only DEK mismatch state (`""` or `"needs_rewrap"`).
    pub dek_state: String,
    /// Account-level switch from admin; defaults to `true` on older servers.
    pub sync_enabled: bool,
    /// Whether self-service password reset is enabled; defaults to `true`.
    pub allow_self_reset: bool,
}

impl Default for MeReply {
    fn default() -> Self {
        Self {
            username: String::new(),
            email: None,
            nickname: None,
            avatar_url: None,
            profile_version: 0,
            profile_updated_at: String::new(),
            quota_bytes: 0,
            used_bytes: 0,
            sync_salt: String::new(),
            created_at: String::new(),
            sync_key: ServerSyncKey::Unsupported,
            dek_state: String::new(),
            sync_enabled: true,
            allow_self_reset: true,
        }
    }
}

/// What the profile endpoints return: the five fields they share.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileReply {
    pub username: String,
    pub nickname: Option<String>,
    pub avatar_url: Option<String>,
    pub profile_version: i64,
    pub profile_updated_at: String,
}

/// A successful sign-in or registration.
#[derive(Clone, Debug)]
pub struct AuthReply {
    pub token: Zeroizing<String>,
    pub expires_at: String,
    pub user: MeReply,
}

/// A successful registration. The phone is optional and the server may not
/// take it yet; `phone_used` is false when the number was dropped so that
/// the account could still be created.
#[derive(Clone, Debug)]
pub struct RegisterReply {
    pub auth: AuthReply,
    pub phone_used: bool,
}

/// A verification code the server says it has sent, with the two intervals
/// the client shows: how long the code lasts and how long until another may
/// be requested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeSent {
    pub expires_in: u64,
    pub resend_after: u64,
}

/// One cloud sync document, as the server stores it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocumentReply {
    pub version: i64,
    pub size: u64,
    pub sha256: String,
    pub created_at: String,
    /// Document encryption scheme (`1` or `2`), required on new servers.
    pub crypto: Option<u8>,
}

/// One entry returned by `GET /api/v1/sync/documents` (contract §4.7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedDocument {
    pub kind: SyncKind,
    pub version: i64,
    pub size: u64,
    pub sha256: String,
    pub crypto: u8,
    pub created_at: String,
}

/// Downloaded document bytes along with the required `X-Doc-Crypto` header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadedDocument {
    pub bytes: Vec<u8>,
    pub crypto: u8,
}

/// Which cloud sync document a request is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncKind {
    Settings,
    Hosts,
}

impl SyncKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Hosts => "hosts",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "settings" => Some(Self::Settings),
            "hosts" => Some(Self::Hosts),
            _ => None,
        }
    }

    /// The plain document is `settings.json` or `hosts.json` in the cloud.
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Settings => "settings.json",
            Self::Hosts => "hosts.json",
        }
    }
}

/// What one request failed with. `Network` means the server could not be
/// reached at all: an offline or intranet machine, which is not an error
/// condition for ShellAs and only affects the account features.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountError {
    Network(String),
    Unauthorized,
    Credentials(String),
    Forbidden(String),
    Locked(String),
    TooMany(String),
    TooLarge(String),
    /// The server does not take this picture's format.
    UnsupportedMedia(String),
    BadRequest(String),
    Conflict(String),
    Server(String),
    Decode(String),
    /// The registration wants a code for this e-mail address before it can
    /// go on. The dialog answers by showing the code field.
    EmailVerificationRequired,
    /// The server no longer requires the code: the registration can be sent
    /// again as it is.
    EmailVerificationDisabled,
    /// The code is wrong.
    EmailCodeInvalid,
    /// The code is older than ten minutes; a new one is needed.
    EmailCodeExpired,
    /// The code was entered wrong too many times and is void.
    EmailCodeLocked,
    /// Mail cannot be sent at all: SMTP is unset, or the template is missing
    /// or broken. Not the user's problem to fix.
    EmailUnavailable,
    /// The mail server could not be reached, refused the login or the
    /// message. Worth trying again.
    EmailSendFailed,
    /// `400 recovery_required`: creating/registering a DEK requires a recovery wrap.
    RecoveryRequired,
    /// `400 sync_key_required`: changing password on a `dek_version=1` account requires `sync_key`.
    SyncKeyRequired,
    /// `401 reauth_failed`: `current_password` verification failed on `rewrap`/`rotate_recovery`.
    ReauthFailed,
    /// The login password does not open the account's sync key wrap. Not a
    /// typo: the key was wrapped with another password, so only the recovery
    /// code can open it. Kept apart from [`Self::ReauthFailed`] so the user is
    /// not told to retype a password that is in fact right.
    SyncKeyUnwrapFailed,
    /// `409 recovery_immutable`: attempted to alter `recovery_*` outside `rotate_recovery`.
    RecoveryImmutable,
    /// `409 sync_key_not_applicable`: reset with `sync_key` on a `dek_version=0` account.
    SyncKeyNotApplicable,
    /// `409 clear_confirmation_required`: reset without `sync_key` on `dek_version=1` needs `confirm_clear=true`.
    ClearConfirmationRequired,
    /// `409 sync_key_conflict`: concurrent `create` or `expect_dek_version` mismatch; carries winner's `sync_key`.
    SyncKeyConflict(Box<Option<SyncKey>>),
    /// `409 crypto_upgrade_required`: `dek_version=1` account refused `crypto=1` upload.
    CryptoUpgradeRequired,
    /// `429 sync_key_rate_limited`: `PUT /me/sync-key` rate limit exceeded.
    SyncKeyRateLimited,
    /// `429 sync_state_rate_limited`: `POST /me/sync-state` rate limit exceeded.
    SyncStateRateLimited,
    /// Downloaded document response lacked a valid `X-Doc-Crypto` header.
    MissingCryptoHeader,
    /// The server has no route for this yet. Local state stays as it is.
    NotSupported,
}

impl AccountError {
    /// Whether the server was not reached. The caller treats this as "not
    /// signed in for now" rather than as a failure.
    pub fn is_unreachable(&self) -> bool {
        matches!(self, Self::Network(_))
    }
}

/// How much of the quota an upload used, when it did not fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quota {
    pub used_bytes: u64,
    pub quota_bytes: u64,
}

/// Why an upload did not happen. A conflict carries the server's latest
/// version so the client can compare the two copies; `None` means the server
/// has no document of this kind yet (a probe with `X-Base-Version: 0`).
#[derive(Clone, Debug)]
pub enum UploadError {
    Conflict { latest: Option<DocumentReply> },
    Quota(Quota),
    Other(AccountError),
}

impl From<AccountError> for UploadError {
    fn from(error: AccountError) -> Self {
        Self::Other(error)
    }
}

/// The account server's API, as the store uses it.
pub trait AccountService: Send + Sync + 'static {
    fn login(&self, username: &str, password: &str) -> Result<AuthReply, AccountError>;
    fn register(
        &self,
        username: &str,
        password: &str,
        email: Option<&str>,
        phone: Option<&str>,
        verification_code: Option<&str>,
        sync_key: Option<&SyncKeyUpload>,
    ) -> Result<RegisterReply, AccountError>;
    /// Refresh the current session token and receive the updated user + `sync_key`.
    fn refresh(&self, _token: &str) -> Result<AuthReply, AccountError> {
        Err(AccountError::NotSupported)
    }
    /// Ask for the code a registration needs. Only works when the server has
    /// the registration verification switched on.
    fn request_email_code(
        &self,
        email: &str,
        username: Option<&str>,
    ) -> Result<CodeSent, AccountError>;
    /// Ask for a password reset code. The server answers the same way whether
    /// or not the address has an account, on purpose.
    fn request_password_code(&self, email: &str) -> Result<CodeSent, AccountError>;
    fn reset_password(
        &self,
        email: &str,
        code: &str,
        password: &str,
        sync_key: Option<&SyncKeyUpload>,
        confirm_clear: bool,
    ) -> Result<(), AccountError>;
    /// 改密码 with the current password. The server ends every session,
    /// this one included.
    fn change_password(
        &self,
        _token: &str,
        _current_password: &str,
        _new_password: &str,
        _sync_key: Option<&SyncKeyUpload>,
    ) -> Result<(), AccountError> {
        Err(AccountError::NotSupported)
    }
    /// `PUT /api/v1/me/sync-key`: create, rewrap, or rotate recovery wrap.
    fn put_sync_key(
        &self,
        _token: &str,
        _request: &SyncKeyRequest,
    ) -> Result<SyncKey, AccountError> {
        Err(AccountError::NotSupported)
    }
    /// `PUT /api/v1/me/sync-key` `mode=discard`: 服务端先复核当前登录口令，
    /// 再删掉本账号全部云端文档、清空 `dek_*` / `recovery_*` 并把
    /// `dek_version` 归零。会话保留，调用方随即用同一份口令 `mode=create`
    /// 重建密钥。口令不对时服务端一个字节都不删。
    fn discard_sync_key(&self, _token: &str, _current_password: &str) -> Result<(), AccountError> {
        Err(AccountError::NotSupported)
    }
    /// `POST /api/v1/me/sync-state`: report `"needs_rewrap"` or `""`.
    fn report_sync_state(&self, _token: &str, _state: &str) -> Result<(), AccountError> {
        Err(AccountError::NotSupported)
    }
    /// Ask for the code a change of e-mail needs. It goes to the new
    /// address; the account keeps its mailbox until the code checks out.
    fn request_email_change_code(
        &self,
        _token: &str,
        _email: &str,
    ) -> Result<CodeSent, AccountError> {
        Err(AccountError::NotSupported)
    }
    /// Change the mailbox with the code sent to it. The session stays
    /// valid: the token is not tied to the address.
    fn change_email(&self, _token: &str, _email: &str, _code: &str) -> Result<(), AccountError> {
        Err(AccountError::NotSupported)
    }
    fn logout(&self, token: &str) -> Result<(), AccountError>;
    fn me(&self, token: &str) -> Result<MeReply, AccountError>;
    /// Set or clear the nickname. `None` clears it and the client shows the
    /// username instead. The reply is the profile snapshot.
    fn update_nickname(
        &self,
        _token: &str,
        _nickname: Option<&str>,
    ) -> Result<ProfileReply, AccountError> {
        Err(AccountError::NotSupported)
    }
    /// Send the picture's bytes as they are (PNG, JPEG or WebP, at most
    /// 2 MiB). The reply is the profile snapshot with the new `avatar_url`.
    fn upload_avatar(&self, _token: &str, _picture: Vec<u8>) -> Result<ProfileReply, AccountError> {
        Err(AccountError::NotSupported)
    }
    /// Remove the custom picture. The reply is the profile snapshot with a
    /// null `avatar_url`.
    fn delete_avatar(&self, _token: &str) -> Result<ProfileReply, AccountError> {
        Err(AccountError::NotSupported)
    }
    /// Download a picture from the account server's own `avatar_url`. The
    /// URL is relative to [`API_BASE`]'s scheme and host.
    fn fetch_avatar(&self, _url: &str) -> Result<Vec<u8>, AccountError> {
        Err(AccountError::NotSupported)
    }
    fn list_documents(&self, _token: &str) -> Result<Vec<ListedDocument>, AccountError> {
        Err(AccountError::NotSupported)
    }
    fn upload_document(
        &self,
        token: &str,
        kind: SyncKind,
        body: Vec<u8>,
        sha256: &str,
        base_version: Option<i64>,
        crypto: u8,
    ) -> Result<DocumentReply, UploadError>;
    fn download_document(
        &self,
        token: &str,
        kind: SyncKind,
        version: i64,
    ) -> Result<DownloadedDocument, AccountError>;
    fn delete_document_version(
        &self,
        _token: &str,
        _kind: SyncKind,
        _version: i64,
    ) -> Result<(), AccountError> {
        Err(AccountError::NotSupported)
    }
    fn clear_legacy_documents(&self, _token: &str) -> Result<(), AccountError> {
        Err(AccountError::NotSupported)
    }
}

pub type SharedAccountService = Arc<dyn AccountService>;

/// The real server, over HTTPS through the system proxy.
pub struct HttpAccountService {
    base: String,
    client: reqwest::blocking::Client,
}

impl HttpAccountService {
    pub fn system() -> Self {
        Self::new(API_BASE)
    }

    pub fn new(base: impl Into<String>) -> Self {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        Self {
            base: base.into().trim_end_matches('/').to_string(),
            client,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    /// Send a request and read its body, whatever the status. Only transport
    /// failures become [`AccountError::Network`].
    fn call(
        &self,
        request: reqwest::blocking::RequestBuilder,
    ) -> Result<(reqwest::StatusCode, String), AccountError> {
        let response = request.send().map_err(network_error)?;
        let status = response.status();
        let body = response.text().map_err(network_error)?;
        Ok((status, body))
    }

    fn authorized(
        &self,
        method: reqwest::Method,
        path: &str,
        token: &str,
    ) -> reqwest::blocking::RequestBuilder {
        self.client
            .request(method, self.url(path))
            .bearer_auth(token)
    }
}

fn network_error(error: reqwest::Error) -> AccountError {
    AccountError::Network(error.to_string())
}

fn default_true() -> bool {
    true
}

fn deserialize_server_sync_key<'de, D>(deserializer: D) -> Result<ServerSyncKey, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<SyncKey>::deserialize(deserializer)?;
    Ok(match value {
        None => ServerSyncKey::Unset,
        Some(key) => ServerSyncKey::Set(key),
    })
}

#[derive(Deserialize)]
struct MeBody {
    #[serde(default)]
    username: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    nickname: Option<String>,
    #[serde(default)]
    avatar_url: Option<String>,
    #[serde(default)]
    profile_version: i64,
    #[serde(default)]
    profile_updated_at: String,
    #[serde(default)]
    quota_bytes: i64,
    #[serde(default)]
    used_bytes: i64,
    #[serde(default)]
    sync_salt: String,
    #[serde(default)]
    created_at: String,
    #[serde(default, deserialize_with = "deserialize_server_sync_key")]
    sync_key: ServerSyncKey,
    #[serde(default)]
    dek_state: String,
    #[serde(default = "default_true")]
    sync_enabled: bool,
    #[serde(default = "default_true")]
    allow_self_reset: bool,
}

impl From<MeBody> for MeReply {
    fn from(body: MeBody) -> Self {
        Self {
            username: body.username,
            email: body.email,
            nickname: body.nickname,
            avatar_url: body.avatar_url,
            profile_version: body.profile_version,
            profile_updated_at: body.profile_updated_at,
            quota_bytes: body.quota_bytes.max(0) as u64,
            used_bytes: body.used_bytes.max(0) as u64,
            sync_salt: body.sync_salt,
            created_at: body.created_at,
            sync_key: body.sync_key,
            dek_state: body.dek_state,
            sync_enabled: body.sync_enabled,
            allow_self_reset: body.allow_self_reset,
        }
    }
}

/// The body the three profile endpoints share.
#[derive(Deserialize)]
struct ProfileBody {
    #[serde(default)]
    username: String,
    #[serde(default)]
    nickname: Option<String>,
    #[serde(default)]
    avatar_url: Option<String>,
    #[serde(default)]
    profile_version: i64,
    #[serde(default)]
    profile_updated_at: String,
}

impl From<ProfileBody> for ProfileReply {
    fn from(body: ProfileBody) -> Self {
        Self {
            username: body.username,
            nickname: body.nickname,
            avatar_url: body.avatar_url,
            profile_version: body.profile_version,
            profile_updated_at: body.profile_updated_at,
        }
    }
}

#[derive(Deserialize)]
struct AuthBody {
    #[serde(default)]
    token: String,
    #[serde(default)]
    expires_at: String,
    user: MeBody,
}

/// The `{ "error": ..., "message": ..., "latest": ..., ... }` body of a
/// failed request.
fn error_body(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or(Value::Null)
}

fn message_of(body: &Value) -> String {
    body.get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn code_of(body: &Value) -> String {
    body.get("error")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn document_of(value: &Value) -> Option<DocumentReply> {
    let version = value.get("version").and_then(Value::as_i64)?;
    let crypto = value
        .get("crypto")
        .and_then(Value::as_u64)
        .and_then(|v| u8::try_from(v).ok());
    Some(DocumentReply {
        version,
        size: value.get("size").and_then(Value::as_u64).unwrap_or(0),
        sha256: value
            .get("sha256")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        created_at: value
            .get("created_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        crypto,
    })
}

fn listed_document_of(value: &Value) -> Result<ListedDocument, AccountError> {
    let kind_str = value
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| AccountError::Decode("missing document kind".into()))?;
    let kind = SyncKind::parse(kind_str)
        .ok_or_else(|| AccountError::Decode(format!("unknown document kind: {kind_str}")))?;
    let version = value
        .get("version")
        .and_then(Value::as_i64)
        .ok_or_else(|| AccountError::Decode("missing document version".into()))?;
    let crypto = value
        .get("crypto")
        .and_then(Value::as_u64)
        .and_then(|v| u8::try_from(v).ok())
        .filter(|&c| c == 1 || c == 2)
        .ok_or_else(|| AccountError::Decode("missing or invalid document crypto".into()))?;
    Ok(ListedDocument {
        kind,
        version,
        size: value.get("size").and_then(Value::as_u64).unwrap_or(0),
        sha256: value
            .get("sha256")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        crypto,
        created_at: value
            .get("created_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

fn error_from(status: reqwest::StatusCode, body: &str) -> AccountError {
    let value = error_body(body);
    let message = message_of(&value);
    let code = code_of(&value);
    // The e-mail flows and DEK sync-key flows have their own typed error codes.
    match code.as_str() {
        "email_required" | "email_verification_required" => {
            return AccountError::EmailVerificationRequired;
        }
        "email_verification_disabled" => return AccountError::EmailVerificationDisabled,
        "email_code_invalid" => return AccountError::EmailCodeInvalid,
        "email_code_expired" => return AccountError::EmailCodeExpired,
        "email_code_locked" => return AccountError::EmailCodeLocked,
        "email_not_configured" | "email_template_missing" | "email_template_invalid" => {
            return AccountError::EmailUnavailable;
        }
        "email_unreachable" | "email_auth_failed" | "email_rejected" => {
            return AccountError::EmailSendFailed;
        }
        "recovery_required" => return AccountError::RecoveryRequired,
        "sync_key_required" => return AccountError::SyncKeyRequired,
        "reauth_failed" => return AccountError::ReauthFailed,
        "recovery_immutable" => return AccountError::RecoveryImmutable,
        "sync_key_not_applicable" => return AccountError::SyncKeyNotApplicable,
        "clear_confirmation_required" => return AccountError::ClearConfirmationRequired,
        "sync_key_conflict" => {
            let winner = value
                .get("sync_key")
                .and_then(|sk| serde_json::from_value::<SyncKey>(sk.clone()).ok());
            return AccountError::SyncKeyConflict(Box::new(winner));
        }
        "crypto_upgrade_required" => return AccountError::CryptoUpgradeRequired,
        "sync_key_rate_limited" => return AccountError::SyncKeyRateLimited,
        "sync_state_rate_limited" => return AccountError::SyncStateRateLimited,
        _ => {}
    }
    match status.as_u16() {
        401 if code == "credentials" => AccountError::Credentials(message),
        401 => AccountError::Unauthorized,
        403 => AccountError::Forbidden(message),
        409 => AccountError::Conflict(message),
        429 if code == "locked" => AccountError::Locked(message),
        429 => AccountError::TooMany(message),
        413 => AccountError::TooLarge(message),
        415 => AccountError::UnsupportedMedia(message),
        400 => AccountError::BadRequest(message),
        _ => AccountError::Server(if message.is_empty() {
            format!("HTTP {status}")
        } else {
            message
        }),
    }
}

fn decode<T: serde::de::DeserializeOwned>(body: &str) -> Result<T, AccountError> {
    serde_json::from_str(body).map_err(|error| AccountError::Decode(error.to_string()))
}

fn auth_from(body: &str) -> Result<AuthReply, AccountError> {
    let reply: AuthBody = decode(body)?;
    Ok(AuthReply {
        token: Zeroizing::new(reply.token),
        expires_at: reply.expires_at,
        user: reply.user.into(),
    })
}

#[derive(Deserialize)]
struct CodeBody {
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    resend_after: i64,
}

/// The two intervals both code endpoints return. Missing values fall back to
/// the server's documented defaults rather than to zero, which would let the
/// button be pressed again at once.
fn code_sent(body: &str) -> Result<CodeSent, AccountError> {
    let reply: CodeBody = decode(body)?;
    Ok(CodeSent {
        expires_in: if reply.expires_in > 0 {
            reply.expires_in as u64
        } else {
            600
        },
        resend_after: if reply.resend_after > 0 {
            reply.resend_after as u64
        } else {
            60
        },
    })
}

/// Whether the server refused the optional `phone` field itself rather than
/// the account. Only an explicit complaint about the phone counts, and only
/// on a request the server could otherwise read.
fn phone_refused(status: reqwest::StatusCode, body: &str) -> bool {
    if !matches!(status.as_u16(), 400 | 422) {
        return false;
    }
    let value = error_body(body);
    format!("{} {}", code_of(&value), message_of(&value))
        .to_lowercase()
        .contains("phone")
}

impl AccountService for HttpAccountService {
    fn login(&self, username: &str, password: &str) -> Result<AuthReply, AccountError> {
        let request = self
            .client
            .post(self.url("/api/v1/auth/login"))
            .json(&serde_json::json!({ "username": username, "password": password }));
        let (status, body) = self.call(request)?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        auth_from(&body)
    }

    fn register(
        &self,
        username: &str,
        password: &str,
        email: Option<&str>,
        phone: Option<&str>,
        verification_code: Option<&str>,
        sync_key: Option<&SyncKeyUpload>,
    ) -> Result<RegisterReply, AccountError> {
        let email = email.map(str::trim).filter(|email| !email.is_empty());
        let phone = phone.map(str::trim).filter(|phone| !phone.is_empty());
        let verification_code = verification_code
            .map(str::trim)
            .filter(|code| !code.is_empty());
        let send = |with_phone: bool| {
            let mut payload = serde_json::json!({ "username": username, "password": password });
            if let Some(email) = email {
                payload["email"] = email.into();
            }
            if let Some(phone) = phone.filter(|_| with_phone) {
                payload["phone"] = phone.into();
            }
            if let Some(code) = verification_code {
                payload["verification_code"] = code.into();
            }
            if let Some(sync_key) = sync_key
                && let Ok(value) = serde_json::to_value(sync_key)
            {
                payload["sync_key"] = value;
            }
            self.call(
                self.client
                    .post(self.url("/api/v1/auth/register"))
                    .json(&payload),
            )
        };
        let (status, body) = send(phone.is_some())?;
        if status.is_success() {
            return Ok(RegisterReply {
                auth: auth_from(&body)?,
                phone_used: phone.is_some(),
            });
        }
        // The phone is optional: a server that does not know the field yet
        // must not keep the account from being created. Register once more
        // without it and say the number did not take effect.
        if phone.is_some() && phone_refused(status, &body) {
            let (status, body) = send(false)?;
            if status.is_success() {
                return Ok(RegisterReply {
                    auth: auth_from(&body)?,
                    phone_used: false,
                });
            }
            return Err(error_from(status, &body));
        }
        Err(error_from(status, &body))
    }

    fn refresh(&self, token: &str) -> Result<AuthReply, AccountError> {
        let request = self.authorized(reqwest::Method::POST, "/api/v1/auth/refresh", token);
        let (status, body) = self.call(request)?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        auth_from(&body)
    }

    fn request_email_code(
        &self,
        email: &str,
        username: Option<&str>,
    ) -> Result<CodeSent, AccountError> {
        let mut payload = serde_json::json!({ "email": email.trim() });
        if let Some(username) = username.map(str::trim).filter(|name| !name.is_empty()) {
            payload["username"] = username.into();
        }
        let (status, body) = self.call(
            self.client
                .post(self.url("/api/v1/auth/email/code"))
                .json(&payload),
        )?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        code_sent(&body)
    }

    fn request_password_code(&self, email: &str) -> Result<CodeSent, AccountError> {
        let payload = serde_json::json!({ "email": email.trim() });
        let (status, body) = self.call(
            self.client
                .post(self.url("/api/v1/auth/password/forgot"))
                .json(&payload),
        )?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        code_sent(&body)
    }

    fn reset_password(
        &self,
        email: &str,
        code: &str,
        password: &str,
        sync_key: Option<&SyncKeyUpload>,
        confirm_clear: bool,
    ) -> Result<(), AccountError> {
        let mut payload = serde_json::json!({
            "email": email.trim(),
            "code": code.trim(),
            "password": password,
        });
        if let Some(sync_key) = sync_key
            && let Ok(value) = serde_json::to_value(sync_key)
        {
            payload["sync_key"] = value;
        }
        if confirm_clear {
            payload["confirm_clear"] = Value::Bool(true);
        }
        let (status, body) = self.call(
            self.client
                .post(self.url("/api/v1/auth/password/reset"))
                .json(&payload),
        )?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        Ok(())
    }

    fn logout(&self, token: &str) -> Result<(), AccountError> {
        let request = self.authorized(reqwest::Method::POST, "/api/v1/auth/logout", token);
        let (status, body) = self.call(request)?;
        // A token the server already forgot is as good as logged out.
        if status.is_success() || status == reqwest::StatusCode::UNAUTHORIZED {
            return Ok(());
        }
        Err(error_from(status, &body))
    }

    fn change_password(
        &self,
        token: &str,
        current_password: &str,
        new_password: &str,
        sync_key: Option<&SyncKeyUpload>,
    ) -> Result<(), AccountError> {
        let mut payload = serde_json::json!({
            "current_password": current_password,
            "new_password": new_password,
        });
        if let Some(sync_key) = sync_key
            && let Ok(value) = serde_json::to_value(sync_key)
        {
            payload["sync_key"] = value;
        }
        let request = self
            .authorized(reqwest::Method::PUT, "/api/v1/me/password", token)
            .json(&payload);
        let (status, body) = self.call(request)?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        Ok(())
    }

    fn put_sync_key(&self, token: &str, req: &SyncKeyRequest) -> Result<SyncKey, AccountError> {
        let payload = match req {
            SyncKeyRequest::Create {
                expect_dek_version,
                sync_key,
            } => serde_json::json!({
                "mode": "create",
                "expect_dek_version": expect_dek_version,
                "sync_key": sync_key,
            }),
            SyncKeyRequest::Rewrap {
                expect_dek_version,
                current_password,
                via,
                sync_key,
            } => serde_json::json!({
                "mode": "rewrap",
                "expect_dek_version": expect_dek_version,
                "current_password": current_password.as_str(),
                "via": via.as_str(),
                "sync_key": sync_key,
            }),
            SyncKeyRequest::RotateRecovery {
                current_password,
                recovery,
            } => serde_json::json!({
                "mode": "rotate_recovery",
                "current_password": current_password.as_str(),
                "recovery": recovery,
            }),
        };
        let request = self
            .authorized(reqwest::Method::PUT, "/api/v1/me/sync-key", token)
            .json(&payload);
        let (status, body) = self.call(request)?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        let value: Value = decode(&body)?;
        let key_value = value.get("sync_key").unwrap_or(&value);
        serde_json::from_value(key_value.clone())
            .map_err(|error| AccountError::Decode(error.to_string()))
    }

    fn discard_sync_key(&self, token: &str, current_password: &str) -> Result<(), AccountError> {
        let request = self
            .authorized(reqwest::Method::PUT, "/api/v1/me/sync-key", token)
            .json(&serde_json::json!({
                "mode": "discard",
                "current_password": current_password,
            }));
        let (status, body) = self.call(request)?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        Ok(())
    }

    fn report_sync_state(&self, token: &str, state: &str) -> Result<(), AccountError> {
        let request = self
            .authorized(reqwest::Method::POST, "/api/v1/me/sync-state", token)
            .json(&serde_json::json!({ "state": state }));
        let (status, body) = self.call(request)?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        Ok(())
    }

    fn request_email_change_code(
        &self,
        token: &str,
        email: &str,
    ) -> Result<CodeSent, AccountError> {
        let request = self
            .authorized(reqwest::Method::POST, "/api/v1/me/email/code", token)
            .json(&serde_json::json!({ "email": email.trim() }));
        let (status, body) = self.call(request)?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        code_sent(&body)
    }

    fn change_email(&self, token: &str, email: &str, code: &str) -> Result<(), AccountError> {
        let payload = serde_json::json!({ "email": email.trim(), "code": code.trim() });
        let request = self
            .authorized(reqwest::Method::PUT, "/api/v1/me/email", token)
            .json(&payload);
        let (status, body) = self.call(request)?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        Ok(())
    }

    fn me(&self, token: &str) -> Result<MeReply, AccountError> {
        let request = self.authorized(reqwest::Method::GET, "/api/v1/me", token);
        let (status, body) = self.call(request)?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        let me: MeBody = decode(&body)?;
        Ok(me.into())
    }

    fn update_nickname(
        &self,
        token: &str,
        nickname: Option<&str>,
    ) -> Result<ProfileReply, AccountError> {
        let payload = serde_json::json!({ "nickname": nickname });
        let request = self
            .authorized(reqwest::Method::PUT, "/api/v1/me/profile", token)
            .json(&payload);
        let (status, body) = self.call(request)?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        let profile: ProfileBody = decode(&body)?;
        Ok(profile.into())
    }

    fn upload_avatar(&self, token: &str, picture: Vec<u8>) -> Result<ProfileReply, AccountError> {
        let request = self
            .authorized(reqwest::Method::POST, "/api/v1/me/avatar", token)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(picture);
        let (status, body) = self.call(request)?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        let profile: ProfileBody = decode(&body)?;
        Ok(profile.into())
    }

    fn delete_avatar(&self, token: &str) -> Result<ProfileReply, AccountError> {
        let request = self.authorized(reqwest::Method::DELETE, "/api/v1/me/avatar", token);
        let (status, body) = self.call(request)?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        let profile: ProfileBody = decode(&body)?;
        Ok(profile.into())
    }

    fn fetch_avatar(&self, url: &str) -> Result<Vec<u8>, AccountError> {
        let url = if url.starts_with("http://") || url.starts_with("https://") {
            url.to_string()
        } else {
            self.url(url)
        };
        let response = self
            .client
            .get(url)
            .header(reqwest::header::ACCEPT, "image/png, image/jpeg, image/webp")
            .send()
            .map_err(network_error)?;
        let status = response.status();
        let bytes = response.bytes().map_err(network_error)?;
        if !status.is_success() {
            return Err(error_from(status, &String::from_utf8_lossy(&bytes)));
        }
        // The server caps its own pictures at 2 MiB; anything larger is not
        // the picture the profile named.
        if bytes.len() > MAX_AVATAR_BYTES {
            return Err(AccountError::TooLarge(String::new()));
        }
        Ok(bytes.to_vec())
    }

    fn list_documents(&self, token: &str) -> Result<Vec<ListedDocument>, AccountError> {
        let request = self.authorized(reqwest::Method::GET, "/api/v1/sync/documents", token);
        let (status, body) = self.call(request)?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        let value: Value = decode(&body)?;
        let items = value
            .as_array()
            .or_else(|| value.get("documents").and_then(Value::as_array))
            .ok_or_else(|| AccountError::Decode("expected documents array".into()))?;
        items.iter().map(listed_document_of).collect()
    }

    fn upload_document(
        &self,
        token: &str,
        kind: SyncKind,
        body: Vec<u8>,
        sha256: &str,
        base_version: Option<i64>,
        crypto: u8,
    ) -> Result<DocumentReply, UploadError> {
        let path = format!("/api/v1/sync/documents/{}", kind.as_str());
        let mut request = self
            .authorized(reqwest::Method::PUT, &path, token)
            .header("X-Snapshot-Sha256", sha256)
            .header("X-Doc-Crypto", crypto.to_string())
            .body(body);
        if let Some(version) = base_version {
            request = request.header("X-Base-Version", version.to_string());
        }
        let (status, text) = self.call(request)?;
        if status.is_success() {
            let value = error_body(&text);
            return document_of(&value)
                .ok_or_else(|| AccountError::Decode(text.clone()))
                .map_err(UploadError::Other);
        }
        if status == reqwest::StatusCode::CONFLICT {
            let value = error_body(&text);
            if code_of(&value) == "crypto_upgrade_required" {
                return Err(UploadError::Other(AccountError::CryptoUpgradeRequired));
            }
            // A 409 with `latest: null` is how a probe for "is anything up
            // there?" comes back when the cloud has no document yet.
            let latest = value.get("latest").and_then(document_of);
            return Err(UploadError::Conflict { latest });
        }
        if status == reqwest::StatusCode::PAYLOAD_TOO_LARGE {
            let value = error_body(&text);
            let used = value.get("used_bytes").and_then(Value::as_u64);
            let quota = value.get("quota_bytes").and_then(Value::as_u64);
            if let (Some(used_bytes), Some(quota_bytes)) = (used, quota) {
                return Err(UploadError::Quota(Quota {
                    used_bytes,
                    quota_bytes,
                }));
            }
        }
        Err(UploadError::Other(error_from(status, &text)))
    }

    fn download_document(
        &self,
        token: &str,
        kind: SyncKind,
        version: i64,
    ) -> Result<DownloadedDocument, AccountError> {
        let path = format!("/api/v1/sync/documents/{}/{version}", kind.as_str());
        let request = self.authorized(reqwest::Method::GET, &path, token);
        let response = request.send().map_err(network_error)?;
        let status = response.status();
        let crypto_header = response
            .headers()
            .get("x-doc-crypto")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u8>().ok())
            .filter(|&c| c == 1 || c == 2);
        let bytes = response.bytes().map_err(network_error)?;
        if !status.is_success() {
            return Err(error_from(status, &String::from_utf8_lossy(&bytes)));
        }
        let crypto = crypto_header.ok_or(AccountError::MissingCryptoHeader)?;
        Ok(DownloadedDocument {
            bytes: bytes.to_vec(),
            crypto,
        })
    }

    fn delete_document_version(
        &self,
        token: &str,
        kind: SyncKind,
        version: i64,
    ) -> Result<(), AccountError> {
        let path = format!("/api/v1/sync/documents/{}/{version}", kind.as_str());
        let request = self.authorized(reqwest::Method::DELETE, &path, token);
        let (status, body) = self.call(request)?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        Ok(())
    }

    fn clear_legacy_documents(&self, token: &str) -> Result<(), AccountError> {
        let request = self
            .authorized(
                reqwest::Method::DELETE,
                "/api/v1/sync/documents?crypto=1",
                token,
            )
            .json(&serde_json::json!({ "confirm": true }));
        let (status, body) = self.call(request)?;
        if !status.is_success() {
            return Err(error_from(status, &body));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{AccountError, code_sent, error_from, phone_refused};

    #[test]
    fn only_a_complaint_about_the_phone_drops_it() {
        let bad_request = reqwest::StatusCode::BAD_REQUEST;
        // An unknown field, and the server's own check on the number: both
        // mean "not this request", so it is sent again without the phone.
        assert!(phone_refused(
            bad_request,
            r#"{"error":"unknown_field","message":"unknown field: phone"}"#
        ));
        assert!(phone_refused(
            reqwest::StatusCode::UNPROCESSABLE_ENTITY,
            r#"{"error":"invalid_phone","message":"not a mainland mobile number"}"#
        ));
        // A rejection about anything else is the account's own failure.
        assert!(!phone_refused(
            bad_request,
            r#"{"error":"username_taken","message":"that username is taken"}"#
        ));
        // Only a request the server understood can be retried this way.
        assert!(!phone_refused(
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            r#"{"error":"phone","message":"phone"}"#
        ));
        // Not a JSON error body at all: nothing names the phone.
        assert!(!phone_refused(bad_request, "Bad Request"));
    }

    #[test]
    fn each_email_failure_keeps_its_own_meaning() {
        let bad_request = reqwest::StatusCode::BAD_REQUEST;
        // Four sentences for four situations, none of them "failed".
        assert_eq!(
            error_from(bad_request, r#"{"error":"email_code_invalid"}"#),
            AccountError::EmailCodeInvalid
        );
        assert_eq!(
            error_from(bad_request, r#"{"error":"email_code_expired"}"#),
            AccountError::EmailCodeExpired
        );
        assert_eq!(
            error_from(bad_request, r#"{"error":"email_code_locked"}"#),
            AccountError::EmailCodeLocked
        );
        assert_eq!(
            error_from(
                bad_request,
                r#"{"error":"email_verification_required","message":"verification code required"}"#
            ),
            AccountError::EmailVerificationRequired
        );
        // The switch being off is not a failure of the registration.
        assert_eq!(
            error_from(bad_request, r#"{"error":"email_verification_disabled"}"#),
            AccountError::EmailVerificationDisabled
        );
        // A mail server that is not set up and one that refuses are two
        // different things to say.
        assert_eq!(
            error_from(
                reqwest::StatusCode::SERVICE_UNAVAILABLE,
                r#"{"error":"email_not_configured"}"#
            ),
            AccountError::EmailUnavailable
        );
        assert_eq!(
            error_from(
                reqwest::StatusCode::BAD_GATEWAY,
                r#"{"error":"email_rejected"}"#
            ),
            AccountError::EmailSendFailed
        );
        // Requests too close together stay the generic rate limit.
        assert!(matches!(
            error_from(
                reqwest::StatusCode::TOO_MANY_REQUESTS,
                r#"{"error":"too_many"}"#
            ),
            AccountError::TooMany(_)
        ));
    }

    #[test]
    fn a_code_reply_falls_back_to_the_documented_intervals() {
        let sent = code_sent(r#"{"expires_in":600,"resend_after":60}"#).unwrap();
        assert_eq!((sent.expires_in, sent.resend_after), (600, 60));
        // A reply that leaves the numbers out must not enable the button at
        // once.
        let sent = code_sent("{}").unwrap();
        assert_eq!((sent.expires_in, sent.resend_after), (600, 60));
    }

    #[test]
    fn sync_key_tri_state_parses_missing_null_and_object() {
        use super::{MeBody, MeReply, RecoveryKeyData, ServerSyncKey, SyncKey};

        // 1. Key absent -> Unsupported (legacy server).
        let legacy: MeReply = serde_json::from_str::<MeBody>(r#"{"username":"alice"}"#)
            .unwrap()
            .into();
        assert_eq!(legacy.sync_key, ServerSyncKey::Unsupported);
        assert!(legacy.sync_enabled);
        assert!(legacy.allow_self_reset);

        // 2. Key explicitly null -> Unset (new server, dek_version=0).
        let unset: MeReply =
            serde_json::from_str::<MeBody>(r#"{"username":"alice","sync_key":null}"#)
                .unwrap()
                .into();
        assert_eq!(unset.sync_key, ServerSyncKey::Unset);

        // 3. Key is an object -> Set (new server, dek_version=1).
        let set: MeReply = serde_json::from_str::<MeBody>(
            r#"{
                "username":"alice",
                "sync_enabled":false,
                "dek_state":"needs_rewrap",
                "sync_key":{
                    "version":1,
                    "ciphertext":"ct-dek",
                    "salt":"salt-dek",
                    "recovery":{"ciphertext":"ct-rec","salt":"salt-rec"},
                    "set_at":"2026-11-27T10:00:00Z"
                }
            }"#,
        )
        .unwrap()
        .into();
        assert!(!set.sync_enabled);
        assert_eq!(set.dek_state, "needs_rewrap");
        assert_eq!(
            set.sync_key,
            ServerSyncKey::Set(SyncKey {
                version: 1,
                ciphertext: "ct-dek".into(),
                salt: "salt-dek".into(),
                recovery: Some(RecoveryKeyData {
                    ciphertext: "ct-rec".into(),
                    salt: "salt-rec".into(),
                }),
                set_at: "2026-11-27T10:00:00Z".into(),
            })
        );
    }

    #[test]
    fn sync_key_error_codes_and_conflict_winner_parse() {
        let conflict = reqwest::StatusCode::CONFLICT;
        assert_eq!(
            error_from(
                reqwest::StatusCode::BAD_REQUEST,
                r#"{"error":"recovery_required"}"#
            ),
            AccountError::RecoveryRequired
        );
        assert_eq!(
            error_from(
                reqwest::StatusCode::UNAUTHORIZED,
                r#"{"error":"reauth_failed"}"#
            ),
            AccountError::ReauthFailed
        );
        assert_eq!(
            error_from(conflict, r#"{"error":"recovery_immutable"}"#),
            AccountError::RecoveryImmutable
        );
        assert_eq!(
            error_from(conflict, r#"{"error":"clear_confirmation_required"}"#),
            AccountError::ClearConfirmationRequired
        );
        assert_eq!(
            error_from(conflict, r#"{"error":"crypto_upgrade_required"}"#),
            AccountError::CryptoUpgradeRequired
        );
        assert_eq!(
            error_from(
                reqwest::StatusCode::TOO_MANY_REQUESTS,
                r#"{"error":"sync_key_rate_limited"}"#
            ),
            AccountError::SyncKeyRateLimited
        );
        let winner_err = error_from(
            conflict,
            r#"{"error":"sync_key_conflict","sync_key":{"version":1,"ciphertext":"w-ct","salt":"w-s","recovery":null,"set_at":"2026-11-27T10:00:00Z"}}"#,
        );
        match winner_err {
            AccountError::SyncKeyConflict(winner) => {
                assert_eq!(winner.as_ref().as_ref().unwrap().ciphertext, "w-ct");
            }
            other => panic!("expected SyncKeyConflict, got {other:?}"),
        }
    }

    #[test]
    fn listed_document_requires_valid_crypto_field() {
        let valid = serde_json::json!({
            "kind": "hosts",
            "version": 4,
            "size": 128,
            "sha256": "abc",
            "crypto": 2,
            "created_at": "2026-11-27T10:00:00Z"
        });
        let doc = super::listed_document_of(&valid).unwrap();
        assert_eq!(doc.crypto, 2);
        assert_eq!(doc.version, 4);

        let missing_crypto = serde_json::json!({
            "kind": "hosts",
            "version": 4,
            "size": 128,
            "sha256": "abc"
        });
        assert!(super::listed_document_of(&missing_crypto).is_err());
    }
}
