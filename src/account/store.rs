//! The optional account's state, kept in memory while the app runs and in
//! `account.json` between runs. The login token goes to the system keychain
//! and nowhere else.
//!
//! Nothing here is required to use ShellAs. With no account, no token and no
//! network the store simply reports signed out, and every local feature keeps
//! working. The store never blocks the UI thread on the keychain or the
//! network: both run on the background executor.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use gpui_kit::{AppContext as _, Context, EventEmitter};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::cloud_sync::{self, Dek, RecoveryCodeProblem};
use super::gravatar;
use super::model::{
    AccountNotice, AccountPhase, AccountProfile, AccountSnapshot, AutoSync, CloudSyncStatus,
};
use super::remote_avatar;
use crate::settings::ConfigSection;

use super::service::{
    AccountError, DocumentReply, MAX_AVATAR_BYTES, MeReply, ProfileReply, RecoveryKeyData,
    RewrapVia, ServerSyncKey, SharedAccountService, SyncKey, SyncKeyRequest, SyncKeyUpload,
    SyncKind, UploadError,
};
use crate::app::{avatars_dir, data_dir};
use crate::i18n::t;
use crate::secrets::{
    InMemoryDekCache, NoDekCache, SecretRef, SharedDekCache, SharedSecretStore, system_dek_cache,
};

/// Consecutive failed local recovery-code attempts before temporary lockout.
const RECOVERY_MAX_ATTEMPTS: u32 = 5;
/// Local recovery-code lockout duration in seconds (5 minutes).
const RECOVERY_LOCK_SECS: i64 = 300;

/// One cloud document a sync compared with the local copy.
#[derive(Clone, Debug)]
pub struct CloudSide {
    pub version: i64,
    /// `None` when the password in hand does not open it: the cloud copy was
    /// sealed with a password this account no longer uses.
    pub plaintext: Option<Vec<u8>>,
}

/// What one sync found when the two copies differ. Both documents are
/// decided in one dialog; `local_empty` is only set when this computer has
/// no saved connections, which turns 云端为主 into a silent replacement.
#[derive(Clone, Debug)]
pub struct CloudDecision {
    pub settings: Option<CloudSide>,
    pub hosts: Option<CloudSide>,
    pub local_settings: Option<Vec<u8>>,
    pub local_hosts: Vec<u8>,
    pub local_empty: bool,
}

impl CloudDecision {
    /// A side that could not be opened cannot be applied or merged.
    pub fn unreadable(&self) -> bool {
        [&self.settings, &self.hosts]
            .into_iter()
            .flatten()
            .any(|side| side.plaintext.is_none())
    }

    pub fn settings_base(&self) -> Option<i64> {
        self.settings.as_ref().map(|side| side.version)
    }

    pub fn hosts_base(&self) -> Option<i64> {
        self.hosts.as_ref().map(|side| side.version)
    }

    /// The version to record as applied: only a copy this computer could
    /// actually open counts. A side sealed with another password was never
    /// put on this computer, and marking it applied would make the next sync
    /// skip it for good — the cloud copy would never arrive.
    pub fn applied_settings_version(&self) -> Option<i64> {
        self.settings
            .as_ref()
            .filter(|side| side.plaintext.is_some())
            .map(|side| side.version)
    }

    pub fn applied_hosts_version(&self) -> Option<i64> {
        self.hosts
            .as_ref()
            .filter(|side| side.plaintext.is_some())
            .map(|side| side.version)
    }
}

/// Which asynchronous sync-key operation completed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncKeyOp {
    Create,
    RotateRecovery,
    RecoverWithCode,
    Migrate,
    DiscardAndRebuild,
}

/// Why unlocking the DEK locally with a recovery code failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryUnlockError {
    InvalidCode(RecoveryCodeProblem),
    RateLimited { remaining_secs: u64 },
    NoRecoveryKey,
    UnwrapFailed,
}

/// What happened outside the store's own state, for the workspace to turn
/// into notifications and dialogs.
#[derive(Clone, Debug)]
pub enum AccountEvent {
    /// `account.json` could not be written. The in-memory state stands.
    PersistFailed(String),
    /// The account was created, but the optional phone number was not
    /// stored: the server does not take that field yet. Worth saying, not
    /// worth failing over.
    PhoneNotApplied,
    /// One-time formatted 24-character recovery code (`XXXX-XXXX-...`) issued
    /// after registration, DEK creation, or recovery rotation. Must be shown
    /// once with explicit user confirmation.
    RecoveryCodeIssued(Zeroizing<String>),
    /// Login or migration detected that `sync_key` cannot be unwrapped with
    /// the current login password; local `crypto=2` uploads are blocked and
    /// `needs_rewrap` has been reported to the server.
    SyncKeyNeedsRewrap,
    /// Legacy `crypto=1` documents exist on the server and require one-time
    /// migration or explicit discard & rebuild.
    MigrationRequired,
    /// Server returned a document version smaller than the highest version
    /// previously observed on this computer. Sync is paused until confirmed.
    ServerRollbackDetected {
        kind: SyncKind,
        local_seen: i64,
        server_version: i64,
    },
    /// An async DEK operation (`create`, `rotate_recovery`, `recover`,
    /// `migrate`, `discard_and_rebuild`) finished.
    SyncKeyOperationFinished {
        operation: SyncKeyOp,
        result: Result<(), AccountError>,
    },
    /// One upload operation finished: every document it queued, and how
    /// each came out, in the order they were sent.
    CloudUploadFinished(Vec<UploadOutcome>),
    CloudFailed(UploadError),
    /// The cloud and this computer differ. One dialog decides both
    /// documents.
    CloudDecisionReady(CloudDecision),
    /// A new key made the last comparison stale: the copies it could not open
    /// may open now, so the workspace syncs again.
    CloudDecisionDropped,
    /// This computer had no connections, so the cloud copy replaced it
    /// without asking.
    CloudAdopted {
        settings: Option<Vec<u8>>,
        hosts: Option<Vec<u8>>,
    },
    /// A session resumed or signed in. The workspace starts the once-per-launch
    /// cloud sync from here.
    SignedIn,
    /// 改密码 succeeded: the server ended every session, this computer's
    /// included, so the account is signed out again.
    PasswordChanged,
    /// 改邮箱 succeeded. The session stays valid; other devices see the new
    /// address on their next `me`.
    EmailChanged(String),
    /// A profile change was refused. The local state has already been put
    /// back to what the server still has.
    ProfileFailed {
        change: ProfileChange,
        error: AccountError,
    },
}

/// How one document of an upload came out.
#[derive(Clone, Debug)]
pub enum UploadOutcome {
    Uploaded(SyncKind),
    /// The document did not reach the cloud; the other one still went.
    Failed {
        kind: SyncKind,
        error: UploadError,
    },
}

impl UploadOutcome {
    pub fn kind(&self) -> SyncKind {
        match self {
            Self::Uploaded(kind) | Self::Failed { kind, .. } => *kind,
        }
    }
}

/// Which profile change failed, so the notice can name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileChange {
    Nickname,
    Avatar,
    AvatarRemoval,
}

/// One document waiting to be uploaded.
struct PendingUpload {
    kind: SyncKind,
    plaintext: Vec<u8>,
    /// `Some(version)` when the upload overwrites a cloud version this sync
    /// compared with; `None` uses the version this computer last uploaded.
    base: Option<i64>,
}

/// The account. Optional: every method degrades to signed out when there is
/// no token, no service or no network.
pub struct AccountStore {
    path: Option<PathBuf>,
    profile: Option<AccountProfile>,
    phase: AccountPhase,
    token: Option<Zeroizing<String>>,
    /// Unlocked per-account DEK in memory. Zeroized on drop; never logged.
    dek: Option<Dek>,
    /// Per-account DEK cache in the system keychain (`shellas-dek:<account>`).
    dek_cache: SharedDekCache,
    /// Whether `dek_cache` was explicitly injected (e.g. by tests).
    dek_cache_injected: bool,
    /// Tri-state `sync_key` from the server's latest auth/me reply.
    server_sync_key: ServerSyncKey,
    /// Display-only `dek_state` reported by the server (`""` or `"needs_rewrap"`).
    dek_state: String,
    /// Account-level switch from admin; false greys out cloud sync.
    sync_enabled: bool,
    /// Whether self-service password reset is enabled by admin.
    allow_self_reset: bool,
    /// True when this computer has no way to open the account's DEK: neither
    /// the login password nor the keychain cache. Display only — it describes
    /// the cloud wrap, not what this machine may write, so it gates nothing.
    needs_rewrap: bool,
    /// True when legacy `crypto=1` documents were detected on the server.
    migration_required: bool,
    /// True when `sync_key` became `null` after previously being configured.
    data_cleared: bool,
    /// True when server returned a document version smaller than locally seen.
    rollback_detected: bool,
    /// Last sync error message for the status area.
    last_sync_error: Option<String>,
    /// One-time formatted recovery code held until the UI takes/displays it.
    pending_recovery_code: Option<Zeroizing<String>>,
    /// Derived v1 key used ONLY when talking to a legacy server (`sync_key`
    /// absent in JSON). Never used on new servers.
    legacy_key: Option<Zeroizing<[u8; 32]>>,
    login_error: Option<AccountError>,
    notice: Option<AccountNotice>,
    services: Option<SharedAccountService>,
    secrets: SharedSecretStore,
    pending: VecDeque<PendingUpload>,
    uploading: bool,
    /// What the current upload operation's documents came to, until the
    /// queue is empty and the result is said in one notice.
    batch: Vec<UploadOutcome>,
    /// The documents a sync found differing, held until the user picks one
    /// of the four answers.
    decision: Option<CloudDecision>,
    /// A sync waiting to run.
    queued_sync: Option<(Option<Vec<u8>>, Vec<u8>)>,
    /// A sync is comparing or downloading; no second one starts on top.
    syncing: bool,
    /// The email avatar service's picture for the current mailbox, when one
    /// was cached. `None` falls back to the initial.
    email_avatar: Option<PathBuf>,
    /// The mailbox whose picture was already asked for in this run, so a miss
    /// is not retried on every redraw.
    gravatar_for: Option<String>,
    /// The account server's picture, downloaded and cached. It stands in for
    /// a local upload on a computer that never chose this picture.
    server_avatar: Option<PathBuf>,
    /// The `avatar_url` already asked for in this run, so a miss is not
    /// retried on every redraw.
    server_avatar_for: Option<String>,
}

impl EventEmitter<AccountEvent> for AccountStore {}

/// Which key material a sync run uses.
enum SyncKeyMaterial {
    Dek(Dek),
    Legacy(Zeroizing<[u8; 32]>),
}

/// What one sync saw, gathered off the UI thread.
struct SyncReport {
    local_settings: Option<Vec<u8>>,
    local_hosts: Vec<u8>,
    /// No saved hosts or groups, so the cloud may replace this computer.
    local_empty: bool,
    /// Cloud documents that exist, with the plaintext when the key in hand
    /// opens them.
    cloud: Vec<(SyncKind, CloudSide)>,
    /// Documents the cloud did not have, now there as their first version.
    uploaded: Vec<(SyncKind, DocumentReply)>,
    failures: Vec<(SyncKind, UploadError)>,
    /// Legacy `crypto=1` document encountered on a DEK-capable server.
    migration_required: bool,
    /// Server returned a version smaller than `last_seen_*_version`.
    rollback: Option<(SyncKind, i64, i64)>,
}

/// Compare both documents with the cloud, one after the other, without
/// touching what is up there: a version-0 base is answered with the latest
/// metadata instead of being written.
#[allow(clippy::too_many_arguments)]
fn sync_documents(
    service: SharedAccountService,
    token: Zeroizing<String>,
    key: SyncKeyMaterial,
    settings: Option<Vec<u8>>,
    hosts: Vec<u8>,
    last_seen_settings: Option<i64>,
    last_seen_hosts: Option<i64>,
) -> SyncReport {
    let mut report = SyncReport {
        local_settings: settings.clone(),
        local_empty: cloud_sync::hosts_document_is_empty(&hosts),
        local_hosts: hosts.clone(),
        cloud: Vec::new(),
        uploaded: Vec::new(),
        failures: Vec::new(),
        migration_required: false,
        rollback: None,
    };
    if let Some(settings) = settings.as_deref() {
        sync_one(
            &service,
            token.as_str(),
            &key,
            SyncKind::Settings,
            settings,
            last_seen_settings,
            &mut report,
        );
    }
    if report.rollback.is_none() && !report.migration_required {
        sync_one(
            &service,
            token.as_str(),
            &key,
            SyncKind::Hosts,
            &hosts,
            last_seen_hosts,
            &mut report,
        );
    }
    report
}

fn sync_one(
    service: &SharedAccountService,
    token: &str,
    key: &SyncKeyMaterial,
    kind: SyncKind,
    plaintext: &[u8],
    last_seen_version: Option<i64>,
    report: &mut SyncReport,
) {
    let (crypto, sealed) = match key {
        SyncKeyMaterial::Dek(dek) => match cloud_sync::seal_with_dek(dek, kind, plaintext) {
            Ok(sealed) => (2u8, sealed),
            Err(error) => {
                report.failures.push((
                    kind,
                    UploadError::Other(AccountError::Server(error.to_string())),
                ));
                return;
            }
        },
        SyncKeyMaterial::Legacy(legacy) => match cloud_sync::seal(legacy, plaintext) {
            Ok(sealed) => (1u8, sealed),
            Err(error) => {
                report.failures.push((
                    kind,
                    UploadError::Other(AccountError::Server(error.to_string())),
                ));
                return;
            }
        },
    };
    let digest = cloud_sync::sha256_hex(&sealed);
    match service.upload_document(token, kind, sealed.clone(), &digest, Some(0), crypto) {
        Ok(reply) => report.uploaded.push((kind, reply)),
        // No document of this kind yet: the probe found an empty cloud, so
        // this upload is the real first version.
        Err(UploadError::Conflict { latest: None }) => {
            if let Some(seen) = last_seen_version
                && seen > 0
            {
                report.rollback = Some((kind, seen, 0));
                return;
            }
            match service.upload_document(token, kind, sealed, &digest, None, crypto) {
                Ok(reply) => report.uploaded.push((kind, reply)),
                Err(error) => report.failures.push((kind, error)),
            }
        }
        Err(UploadError::Conflict {
            latest: Some(latest),
        }) => {
            if let Some(seen) = last_seen_version
                && latest.version < seen
            {
                report.rollback = Some((kind, seen, latest.version));
                return;
            }
            if matches!(key, SyncKeyMaterial::Dek(_)) && latest.crypto == Some(1) {
                report.migration_required = true;
                return;
            }
            match service.download_document(token, kind, latest.version) {
                Ok(downloaded) => {
                    if matches!(key, SyncKeyMaterial::Dek(_)) && downloaded.crypto == 1 {
                        report.migration_required = true;
                        return;
                    }
                    let plaintext = match key {
                        SyncKeyMaterial::Dek(dek) => cloud_sync::open_document(
                            downloaded.crypto,
                            kind,
                            Some(dek),
                            None,
                            &downloaded.bytes,
                        )
                        .ok(),
                        SyncKeyMaterial::Legacy(legacy) => cloud_sync::open_document(
                            downloaded.crypto,
                            kind,
                            None,
                            Some(legacy),
                            &downloaded.bytes,
                        )
                        .ok(),
                    };
                    report.cloud.push((
                        kind,
                        CloudSide {
                            version: latest.version,
                            plaintext,
                        },
                    ));
                }
                Err(error) => report.failures.push((kind, UploadError::Other(error))),
            }
        }
        Err(error) => report.failures.push((kind, error)),
    }
}

fn take_side(sides: &mut Vec<(SyncKind, CloudSide)>, kind: SyncKind) -> Option<CloudSide> {
    let index = sides.iter().position(|(seen, _)| *seen == kind)?;
    Some(sides.remove(index).1)
}

/// Whether a cloud side was found and says something else than the local
/// document. An unreadable side counts as different: it cannot be compared.
fn side_differs(kind: SyncKind, local: Option<&[u8]>, side: &Option<CloudSide>) -> bool {
    let (Some(local), Some(side)) = (local, side) else {
        return false;
    };
    match &side.plaintext {
        None => true,
        Some(cloud) => !cloud_sync::documents_agree(kind, local, cloud),
    }
}

/// Result of unlocking or provisioning the DEK on a background thread during
/// login / register / resume.
enum UnlockOutcome {
    Unlocked(Dek),
    NeedsRewrap,
    Unset,
    Legacy(Zeroizing<[u8; 32]>),
    Locked,
}

/// Generate a fresh DEK + recovery code and wrap both for `PUT /me/sync-key`
/// (`mode=create`) or `POST /auth/register`.
fn build_fresh_sync_key(
    login_password: &str,
) -> Result<(Dek, cloud_sync::RecoveryCode, SyncKeyUpload), AccountError> {
    let dek = Dek::generate();
    let dek_salt = cloud_sync::generate_salt();
    let login_kek = cloud_sync::derive_key(login_password, &dek_salt)
        .map_err(|error| AccountError::Server(error.to_string()))?;
    let dek_ct = cloud_sync::wrap_dek(&login_kek, &dek)
        .map_err(|error| AccountError::Server(error.to_string()))?;

    let recovery_code = cloud_sync::generate_recovery_code();
    let recovery_salt = cloud_sync::generate_salt();
    let rec_kek = cloud_sync::derive_recovery_key(&recovery_code.normalized(), &recovery_salt)
        .map_err(|error| AccountError::Server(error.to_string()))?;
    let rec_ct = cloud_sync::wrap_dek_recovery(&rec_kek, &dek)
        .map_err(|error| AccountError::Server(error.to_string()))?;

    let upload = SyncKeyUpload {
        version: 1,
        ciphertext: dek_ct,
        salt: dek_salt,
        recovery: Some(RecoveryKeyData {
            ciphertext: rec_ct,
            salt: recovery_salt,
        }),
    };
    Ok((dek, recovery_code, upload))
}

/// Re-wrap an existing DEK with `new_password` + a fresh salt, omitting
/// `recovery` so the server leaves `recovery_*` untouched (contract §4.4/4.5/4.6).
fn rewrap_dek_for_password(dek: &Dek, new_password: &str) -> Result<SyncKeyUpload, AccountError> {
    let salt = cloud_sync::generate_salt();
    let kek = cloud_sync::derive_key(new_password, &salt)
        .map_err(|error| AccountError::Server(error.to_string()))?;
    let ciphertext =
        cloud_sync::wrap_dek(&kek, dek).map_err(|error| AccountError::Server(error.to_string()))?;
    Ok(SyncKeyUpload {
        version: 1,
        ciphertext,
        salt,
        recovery: None,
    })
}

/// Open the account's DEK with a login password. The failure is a mismatched
/// wrap, not a wrong password: the caller has to tell the two apart itself.
fn unwrap_dek_with_password(password: &str, sync_key: &SyncKey) -> Result<Dek, AccountError> {
    let kek = cloud_sync::derive_key(password, &sync_key.salt)
        .map_err(|error| AccountError::Server(error.to_string()))?;
    cloud_sync::unwrap_dek(&kek, &sync_key.ciphertext)
        .map_err(|_| AccountError::SyncKeyUnwrapFailed)
}

/// The DEK this account left in the keychain slot `shellas-dek:<account>`.
fn cached_dek(cache: &SharedDekCache, username: &str) -> Option<Dek> {
    cache
        .get(username)
        .ok()
        .flatten()
        .and_then(|encoded| Dek::from_base64(encoded.as_str()).ok())
}

fn cache_dek(cache: &SharedDekCache, username: &str, dek: &Dek) {
    let encoded = dek.to_base64();
    let _ = cache.set(username, encoded.as_str());
}

/// 封装 DEK 之前先确认这份口令**就是登录口令**。
///
/// 本机不存口令散列，唯一能判定的是服务端，所以借一次登录判定，拿到结果
/// 后立刻作废这条临时会话，本机手里的令牌不动。没验过就封装是 11-28 那次
/// 的事故：对话框里输了一串不是登录口令的密码，两边都没报错，DEK 被封在
/// 那串密码上，此后每台新设备登录都解不开，只能靠原机的钥匙串续命。
fn verify_login_password(
    service: &SharedAccountService,
    username: &str,
    password: &str,
) -> Result<(), AccountError> {
    let reply = service.login(username, password)?;
    let _ = service.logout(reply.token.as_str());
    Ok(())
}

fn now_unix_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

impl AccountStore {
    pub fn new(path: Option<PathBuf>, secrets: SharedSecretStore, cx: &mut Context<Self>) -> Self {
        let profile = match path.as_deref().map(AccountProfile::load) {
            Some(Ok(profile)) => Some(profile),
            Some(Err(error)) => {
                cx.emit(AccountEvent::PersistFailed(error));
                None
            }
            None => None,
        };
        let email_avatar = profile
            .as_ref()
            .filter(|profile| profile.avatar.is_none() && profile.email_avatar)
            .and_then(|profile| gravatar::cached(&profile.email));
        let server_avatar = profile
            .as_ref()
            .filter(|profile| profile.avatar.is_none())
            .and_then(|profile| profile.avatar_url.as_deref())
            .and_then(remote_avatar::cached);
        let dek_cache: SharedDekCache = if !secrets.is_available() {
            std::sync::Arc::new(NoDekCache)
        } else if path.is_some() {
            system_dek_cache()
        } else {
            std::sync::Arc::new(InMemoryDekCache::default())
        };
        Self {
            path,
            profile,
            phase: AccountPhase::SignedOut,
            token: None,
            dek: None,
            dek_cache,
            dek_cache_injected: false,
            server_sync_key: ServerSyncKey::Unsupported,
            dek_state: String::new(),
            sync_enabled: true,
            allow_self_reset: true,
            needs_rewrap: false,
            migration_required: false,
            data_cleared: false,
            rollback_detected: false,
            last_sync_error: None,
            pending_recovery_code: None,
            legacy_key: None,
            login_error: None,
            notice: None,
            services: None,
            secrets,
            pending: VecDeque::new(),
            uploading: false,
            batch: Vec::new(),
            decision: None,
            queued_sync: None,
            syncing: false,
            email_avatar,
            gravatar_for: None,
            server_avatar,
            server_avatar_for: None,
        }
    }

    /// Inject a custom per-account DEK cache (e.g. `InMemoryDekCache` or
    /// `NoDekCache` in tests).
    pub fn set_dek_cache(&mut self, cache: SharedDekCache) {
        self.dek_cache = cache;
        self.dek_cache_injected = true;
    }

    pub fn set_services(&mut self, services: SharedAccountService, cx: &mut Context<Self>) {
        self.services = Some(services);
        self.resume(cx);
    }

    /// The server client, for the flows the login dialog drives itself:
    /// asking for a code and resetting the password do not change the
    /// account's state until they succeed, so their results belong to the
    /// form, not here.
    pub fn service(&self) -> Option<SharedAccountService> {
        self.services.clone()
    }

    /// The held login token, for a dialog that calls the server itself and
    /// only reports back once the request succeeded.
    pub fn token(&self) -> Option<Zeroizing<String>> {
        self.token.clone()
    }

    /// Whether a DEK is currently unlocked in memory.
    pub fn has_dek(&self) -> bool {
        self.dek.is_some()
    }

    /// The server's latest tri-state `sync_key`.
    pub fn server_sync_key(&self) -> &ServerSyncKey {
        &self.server_sync_key
    }

    /// Seconds remaining in the local recovery-code lockout (0 when unlocked).
    pub fn recovery_lock_remaining_secs(&self) -> u64 {
        self.recovery_lock_remaining_at(now_unix_secs())
    }

    fn recovery_lock_remaining_at(&self, now: i64) -> u64 {
        self.profile
            .as_ref()
            .and_then(|profile| profile.recovery_locked_until)
            .map(|until| (until - now).max(0) as u64)
            .unwrap_or(0)
    }

    /// Take the one-time formatted recovery code issued after registration,
    /// DEK creation, or recovery rotation.
    pub fn take_pending_recovery_code(&mut self) -> Option<Zeroizing<String>> {
        self.pending_recovery_code.take()
    }

    /// Where `account.json` lives. Production attaches it once the workspace
    /// is built; UI tests never do, so nothing reads or writes the real
    /// account file.
    pub fn attach(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        self.path = path;
        if self.path.is_some() && !self.dek_cache_injected && self.secrets.is_available() {
            self.dek_cache = system_dek_cache();
        }
        match self.path.as_deref().map(AccountProfile::load) {
            Some(Ok(profile)) => self.profile = Some(profile),
            Some(Err(error)) => {
                self.profile = None;
                cx.emit(AccountEvent::PersistFailed(error));
            }
            None => self.profile = None,
        }
        self.email_avatar = self
            .profile
            .as_ref()
            .filter(|profile| profile.avatar.is_none() && profile.email_avatar)
            .and_then(|profile| gravatar::cached(&profile.email));
        self.gravatar_for = None;
        self.server_avatar = self
            .profile
            .as_ref()
            .filter(|profile| profile.avatar.is_none())
            .and_then(|profile| profile.avatar_url.as_deref())
            .and_then(remote_avatar::cached);
        self.server_avatar_for = None;
        cx.notify();
    }

    fn compute_cloud_sync_status(&self) -> CloudSyncStatus {
        if !self.is_signed_in() {
            return CloudSyncStatus::SignedOut;
        }
        if !self.sync_enabled {
            return CloudSyncStatus::DisabledByAdmin;
        }
        if self.server_sync_key == ServerSyncKey::Unsupported {
            return CloudSyncStatus::LegacyServer;
        }
        if self.needs_rewrap {
            return CloudSyncStatus::NeedsRewrap;
        }
        if self.migration_required {
            return CloudSyncStatus::MigrationRequired;
        }
        match &self.server_sync_key {
            ServerSyncKey::Unset => {
                if self.data_cleared {
                    CloudSyncStatus::DataCleared
                } else {
                    CloudSyncStatus::Unset
                }
            }
            ServerSyncKey::Set(_) => {
                if self.dek.is_some() {
                    CloudSyncStatus::Unlocked
                } else {
                    CloudSyncStatus::LockedNeedsRelogin
                }
            }
            ServerSyncKey::Unsupported => CloudSyncStatus::LegacyServer,
        }
    }

    pub fn phase(&self) -> AccountPhase {
        self.phase
    }

    pub fn is_signed_in(&self) -> bool {
        self.phase == AccountPhase::SignedIn && self.token.is_some()
    }

    pub fn login_error(&self) -> Option<&AccountError> {
        self.login_error.as_ref()
    }

    /// Forget the last request's error, e.g. when the form switches between
    /// signing in and registering.
    pub fn clear_login_error(&mut self, cx: &mut Context<Self>) {
        if self.login_error.take().is_some() {
            cx.notify();
        }
    }

    pub fn notice(&self) -> Option<AccountNotice> {
        self.notice
    }

    pub fn decision(&self) -> Option<&CloudDecision> {
        self.decision.as_ref()
    }

    /// What the AI assistant calls the user, when signed in. `None` keeps
    /// its neutral 「你」.
    pub fn assistant_addressing(&self) -> Option<String> {
        if !self.is_signed_in() {
            return None;
        }
        self.profile
            .as_ref()
            .map(AccountProfile::display_name)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string)
    }

    pub fn snapshot(&self) -> AccountSnapshot {
        let signed_in = self.is_signed_in();
        let cloud_sync_status = self.compute_cloud_sync_status();
        let keychain_available = self.dek_cache.is_available();
        match (self.profile.as_ref(), signed_in) {
            (Some(profile), true) => AccountSnapshot {
                phase: self.phase,
                signed_in,
                username: profile.username.clone(),
                display_name: profile.display_name().to_string(),
                email: profile.email.clone(),
                nickname: profile.nickname.clone(),
                avatar: profile
                    .avatar_path()
                    .or_else(|| self.server_avatar.clone())
                    .or_else(|| self.email_avatar.clone()),
                custom_avatar: profile.avatar.is_some() || profile.avatar_url.is_some(),
                initial: profile.initial(),
                email_avatar: profile.email_avatar,
                cloud_sync: profile.cloud_sync,
                auto_sync: profile.auto_sync,
                cloud_config: profile.cloud_config,
                cloud_sections: profile
                    .cloud_sections
                    .as_ref()
                    .map(|sections| sections.iter().copied().collect())
                    .unwrap_or_else(ConfigSection::default_selection),
                quota_bytes: profile.quota_bytes,
                used_bytes: profile.used_bytes,
                settings_version: profile.settings_version,
                hosts_version: profile.hosts_version,
                last_sync_at: profile.last_sync_at.clone(),
                cloud_sync_status,
                sync_enabled: self.sync_enabled,
                allow_self_reset: self.allow_self_reset,
                has_recovery: profile.has_recovery,
                sync_key_set_at: profile.sync_key_set_at.clone(),
                dek_unlocked: self.dek.is_some(),
                keychain_available,
                last_sync_error: self.last_sync_error.clone(),
                rollback_detected: self.rollback_detected,
                notice: self.notice,
            },
            _ => AccountSnapshot {
                phase: self.phase,
                cloud_sync_status,
                keychain_available,
                notice: self.notice,
                ..AccountSnapshot::default()
            },
        }
    }

    /// Read the token from the keychain and ask the server who it belongs
    /// to. If the account has a DEK configured, attempt to load the cached
    /// DEK from the per-account keychain slot (`shellas-dek:<username>`); if
    /// absent, stay in `LockedNeedsRelogin` without prompting for a password.
    pub fn resume(&mut self, cx: &mut Context<Self>) {
        if self.token.is_some() || self.phase != AccountPhase::SignedOut {
            return;
        }
        let Some(service) = self.services.clone() else {
            return;
        };
        let secrets = self.secrets.clone();
        let dek_cache = self.dek_cache.clone();
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move { secrets.get(&SecretRef::AccountToken) })
                .await;
            let Ok(Some(token)) = read else {
                return;
            };
            let request = token.clone();
            let (result, unlock) = cx
                .background_spawn(async move {
                    let result = service.me(request.as_str());
                    let unlock = match &result {
                        Ok(me) => match &me.sync_key {
                            // 只有本机能不能开这份密钥才算数。服务端记的
                            // `dek_state` 是别的设备上报的展示字段，一台设备
                            // 上报失配不该把其他还能用的设备一起锁死。
                            ServerSyncKey::Set(_) => match cached_dek(&dek_cache, &me.username) {
                                Some(dek) => UnlockOutcome::Unlocked(dek),
                                None => UnlockOutcome::Locked,
                            },
                            ServerSyncKey::Unset => UnlockOutcome::Unset,
                            ServerSyncKey::Unsupported => UnlockOutcome::Locked,
                        },
                        Err(_) => UnlockOutcome::Locked,
                    };
                    (result, unlock)
                })
                .await;
            this.update(cx, |store, cx| store.apply_me(result, token, unlock, cx))
                .ok();
        })
        .detach();
    }

    /// Sign in with the account server. If `sync_key` is present, unwrap the
    /// DEK immediately with the login password and cache it per account. If
    /// that fails but the keychain still holds a DEK, unlock with the cached
    /// copy and re-wrap the cloud one with the password the server just
    /// accepted; report `needs_rewrap` only when neither works.
    pub fn login(&mut self, username: String, password: Zeroizing<String>, cx: &mut Context<Self>) {
        if self.phase == AccountPhase::SigningIn {
            return;
        }
        let Some(service) = self.services.clone() else {
            self.login_error = Some(AccountError::Network(String::new()));
            cx.notify();
            return;
        };
        self.phase = AccountPhase::SigningIn;
        self.login_error = None;
        self.notice = None;
        cx.notify();
        let request_username = username.trim().to_string();
        let dek_cache = self.dek_cache.clone();
        cx.spawn(async move |this, cx| {
            let (result, unlock, issued_recovery) = cx
                .background_spawn(async move {
                    let mut result = service.login(&request_username, password.as_str());
                    let (unlock, issued_recovery) = match &mut result {
                        Ok(reply) => match &reply.user.sync_key {
                            ServerSyncKey::Set(sync_key) => {
                                match unwrap_dek_with_password(password.as_str(), sync_key) {
                                    Ok(dek) => {
                                        cache_dek(&dek_cache, &reply.user.username, &dek);
                                        (UnlockOutcome::Unlocked(dek), None)
                                    }
                                    // 登录本身就证明了这份口令是对的，那么解不开
                                    // 只可能是云端封装用了别的口令。本机钥匙串里
                                    // 还有能用的 DEK 就照常解锁，并顺手把云端封装
                                    // 重封回来——修好它，别的设备才解得开。
                                    Err(_) => match cached_dek(&dek_cache, &reply.user.username) {
                                        Some(dek) => {
                                            if let Ok(server_key) =
                                                rewrap_dek_for_password(&dek, password.as_str())
                                                    .and_then(|upload| {
                                                        service.put_sync_key(
                                                            reply.token.as_str(),
                                                            &SyncKeyRequest::Rewrap {
                                                                expect_dek_version: 1,
                                                                current_password: Zeroizing::new(
                                                                    password.as_str().to_owned(),
                                                                ),
                                                                via: RewrapVia::Password,
                                                                sync_key: upload,
                                                            },
                                                        )
                                                    })
                                            {
                                                reply.user.sync_key =
                                                    ServerSyncKey::Set(server_key);
                                            }
                                            cache_dek(&dek_cache, &reply.user.username, &dek);
                                            (UnlockOutcome::Unlocked(dek), None)
                                        }
                                        // 连缓存都没有，才是真的失配：本机没有任何
                                        // 能开的副本。
                                        None => {
                                            let _ = service.report_sync_state(
                                                reply.token.as_str(),
                                                "needs_rewrap",
                                            );
                                            (UnlockOutcome::NeedsRewrap, None)
                                        }
                                    },
                                }
                            }
                            ServerSyncKey::Unset => {
                                // First sign-in on an account without a DEK yet (e.g. admin-created
                                // or cleared account): if there are no legacy crypto=1 documents
                                // requiring migration, create the DEK + recovery code right away
                                // with the login password just entered — no second password prompt.
                                let has_legacy_v1 = service
                                    .list_documents(reply.token.as_str())
                                    .map(|docs| docs.iter().any(|doc| doc.crypto == 1))
                                    .unwrap_or(true);
                                if !has_legacy_v1
                                    && reply.user.sync_enabled
                                    && let Ok((dek, recovery_code, sync_key_upload)) =
                                        build_fresh_sync_key(password.as_str())
                                {
                                    let req = SyncKeyRequest::Create {
                                        expect_dek_version: 0,
                                        sync_key: sync_key_upload,
                                    };
                                    match service.put_sync_key(reply.token.as_str(), &req) {
                                        Ok(created_key) => {
                                            reply.user.sync_key = ServerSyncKey::Set(created_key);
                                            let encoded = dek.to_base64();
                                            let _ = dek_cache
                                                .set(&reply.user.username, encoded.as_str());
                                            (
                                                UnlockOutcome::Unlocked(dek),
                                                Some(recovery_code.formatted()),
                                            )
                                        }
                                        Err(AccountError::SyncKeyConflict(winner_box)) => {
                                            if let Some(winner) = *winner_box {
                                                match cloud_sync::derive_key(
                                                    password.as_str(),
                                                    &winner.salt,
                                                )
                                                .and_then(|kek| {
                                                    cloud_sync::unwrap_dek(&kek, &winner.ciphertext)
                                                }) {
                                                    Ok(winner_dek) => {
                                                        let encoded = winner_dek.to_base64();
                                                        let _ = dek_cache.set(
                                                            &reply.user.username,
                                                            encoded.as_str(),
                                                        );
                                                        reply.user.sync_key =
                                                            ServerSyncKey::Set(winner);
                                                        (UnlockOutcome::Unlocked(winner_dek), None)
                                                    }
                                                    Err(_) => {
                                                        reply.user.sync_key =
                                                            ServerSyncKey::Set(winner);
                                                        let _ = service.report_sync_state(
                                                            reply.token.as_str(),
                                                            "needs_rewrap",
                                                        );
                                                        (UnlockOutcome::NeedsRewrap, None)
                                                    }
                                                }
                                            } else {
                                                (UnlockOutcome::Unset, None)
                                            }
                                        }
                                        Err(_) => (UnlockOutcome::Unset, None),
                                    }
                                } else {
                                    (UnlockOutcome::Unset, None)
                                }
                            }
                            ServerSyncKey::Unsupported => {
                                if !reply.user.sync_salt.is_empty() {
                                    match cloud_sync::derive_key(
                                        password.as_str(),
                                        &reply.user.sync_salt,
                                    ) {
                                        Ok(key) => (UnlockOutcome::Legacy(key), None),
                                        Err(_) => (UnlockOutcome::Locked, None),
                                    }
                                } else {
                                    (UnlockOutcome::Locked, None)
                                }
                            }
                        },
                        Err(_) => (UnlockOutcome::Locked, None),
                    };
                    (result, unlock, issued_recovery)
                })
                .await;
            this.update(cx, |store, cx| {
                store.apply_auth(result, true, unlock, issued_recovery, cx)
            })
            .ok();
        })
        .detach();
    }

    /// Register a new account. Generates a fresh DEK and 24-character recovery
    /// code, wraps both, and submits `sync_key` with registration. On success
    /// the DEK is unlocked immediately and `RecoveryCodeIssued` is emitted.
    pub fn register(
        &mut self,
        username: String,
        password: Zeroizing<String>,
        email: String,
        phone: String,
        verification_code: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.phase == AccountPhase::SigningIn {
            return;
        }
        let Some(service) = self.services.clone() else {
            self.login_error = Some(AccountError::Network(String::new()));
            cx.notify();
            return;
        };
        self.phase = AccountPhase::SigningIn;
        self.login_error = None;
        self.notice = None;
        cx.notify();
        let request_username = username.trim().to_string();
        let request_email = email.trim().to_string();
        let request_phone = phone.trim().to_string();
        let request_code = verification_code
            .map(|code| code.trim().to_string())
            .filter(|code| !code.is_empty());
        let dek_cache = self.dek_cache.clone();
        cx.spawn(async move |this, cx| {
            let (result, unlock, issued_recovery) = cx
                .background_spawn(async move {
                    let (dek, recovery_code, sync_key_upload) =
                        match build_fresh_sync_key(password.as_str()) {
                            Ok(built) => built,
                            Err(error) => return (Err(error), UnlockOutcome::Locked, None),
                        };
                    let result = service.register(
                        &request_username,
                        password.as_str(),
                        (!request_email.is_empty()).then_some(request_email.as_str()),
                        (!request_phone.is_empty()).then_some(request_phone.as_str()),
                        request_code.as_deref(),
                        Some(&sync_key_upload),
                    );
                    match &result {
                        Ok(reply) => match &reply.auth.user.sync_key {
                            ServerSyncKey::Set(_) => {
                                let encoded = dek.to_base64();
                                let _ = dek_cache.set(&reply.auth.user.username, encoded.as_str());
                                (
                                    result,
                                    UnlockOutcome::Unlocked(dek),
                                    Some(recovery_code.formatted()),
                                )
                            }
                            ServerSyncKey::Unsupported => {
                                let legacy = if !reply.auth.user.sync_salt.is_empty() {
                                    cloud_sync::derive_key(
                                        password.as_str(),
                                        &reply.auth.user.sync_salt,
                                    )
                                    .ok()
                                    .map(UnlockOutcome::Legacy)
                                    .unwrap_or(UnlockOutcome::Locked)
                                } else {
                                    UnlockOutcome::Locked
                                };
                                (result, legacy, None)
                            }
                            ServerSyncKey::Unset => (result, UnlockOutcome::Unset, None),
                        },
                        Err(_) => (result, UnlockOutcome::Locked, None),
                    }
                })
                .await;
            let phone_used = result
                .as_ref()
                .map(|reply| reply.phone_used)
                .unwrap_or(true);
            this.update(cx, |store, cx| {
                store.apply_auth(
                    result.map(|reply| reply.auth),
                    phone_used,
                    unlock,
                    issued_recovery,
                    cx,
                )
            })
            .ok();
        })
        .detach();
    }

    /// Sign out. Every local thing stays: hosts, terminals, SFTP and
    /// settings are not the account's. Only the cloud features stop.
    pub fn sign_out(&mut self, cx: &mut Context<Self>) {
        let token = self.token.take();
        let username = self
            .profile
            .as_ref()
            .map(|profile| profile.username.clone())
            .filter(|name| !name.is_empty());
        self.phase = AccountPhase::SignedOut;
        self.profile = None;
        self.login_error = None;
        self.notice = None;
        self.clear_dek_state();
        self.pending.clear();
        self.batch.clear();
        self.decision = None;
        self.queued_sync = None;
        self.syncing = false;
        self.uploading = false;
        self.email_avatar = None;
        self.gravatar_for = None;
        self.server_avatar = None;
        self.server_avatar_for = None;
        self.persist(cx);
        self.forget_token(cx);
        if let Some(username) = username {
            self.forget_cached_dek(cx, username);
        }
        if let (Some(service), Some(token)) = (self.services.clone(), token) {
            cx.background_spawn(async move {
                let _ = service.logout(token.as_str());
            })
            .detach();
        }
        cx.notify();
    }

    /// A password reset on the server ends every session of the account, so
    /// whatever token this computer held opens nothing now.
    pub fn forget_after_reset(&mut self, cx: &mut Context<Self>) {
        let username = self
            .profile
            .as_ref()
            .map(|profile| profile.username.clone())
            .filter(|name| !name.is_empty());
        self.token = None;
        self.phase = AccountPhase::SignedOut;
        self.login_error = None;
        self.clear_dek_state();
        self.pending.clear();
        self.batch.clear();
        self.uploading = false;
        self.decision = None;
        self.queued_sync = None;
        self.syncing = false;
        self.email_avatar = None;
        self.gravatar_for = None;
        self.server_avatar = None;
        self.server_avatar_for = None;
        self.forget_token(cx);
        if let Some(username) = username {
            self.forget_cached_dek(cx, username);
        }
        cx.notify();
    }

    /// 改密码 succeeded. The server ended every session of the account,
    /// including the one this computer held, so the store signs out and asks
    /// the user to sign in again. `sync_stale` is deprecated and gone.
    pub fn finish_password_change(&mut self, cx: &mut Context<Self>) {
        let username = self
            .profile
            .as_ref()
            .map(|profile| profile.username.clone())
            .filter(|name| !name.is_empty());
        self.token = None;
        self.phase = AccountPhase::SignedOut;
        self.login_error = None;
        self.notice = None;
        self.clear_dek_state();
        self.pending.clear();
        self.batch.clear();
        self.uploading = false;
        self.decision = None;
        self.queued_sync = None;
        self.syncing = false;
        self.email_avatar = None;
        self.gravatar_for = None;
        self.server_avatar = None;
        self.server_avatar_for = None;
        self.forget_token(cx);
        if let Some(username) = username {
            self.forget_cached_dek(cx, username);
        }
        cx.emit(AccountEvent::PasswordChanged);
        cx.notify();
    }

    fn clear_dek_state(&mut self) {
        self.dek = None;
        self.legacy_key = None;
        self.server_sync_key = ServerSyncKey::Unsupported;
        self.dek_state.clear();
        self.sync_enabled = true;
        self.allow_self_reset = true;
        self.needs_rewrap = false;
        self.migration_required = false;
        self.data_cleared = false;
        self.rollback_detected = false;
        self.last_sync_error = None;
        self.pending_recovery_code = None;
    }

    fn forget_cached_dek(&self, cx: &mut Context<Self>, username: String) {
        let dek_cache = self.dek_cache.clone();
        cx.background_spawn(async move {
            let _ = dek_cache.delete(&username);
        })
        .detach();
    }

    /// 改邮箱 succeeded. The mailbox is not the token, so the session stays;
    /// the profile takes the new address and, when the picture comes from
    /// the mailbox, the old one is dropped for the new address's.
    pub fn apply_email(&mut self, email: String, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_mut() else {
            return;
        };
        profile.email = email.clone();
        self.email_avatar = None;
        self.gravatar_for = None;
        self.persist(cx);
        self.refresh_email_avatar(cx);
        cx.emit(AccountEvent::EmailChanged(email));
        cx.notify();
    }

    /// Forget the rejected token and go back to signed out. The local
    /// profile stays on disk so an offline launch can retry; the UI treats
    /// the account as signed out either way.
    fn forget_session(
        &mut self,
        cx: &mut Context<Self>,
        notice: AccountNotice,
        remove_token: bool,
    ) {
        self.token = None;
        self.phase = AccountPhase::SignedOut;
        self.notice = Some(notice);
        self.clear_dek_state();
        self.pending.clear();
        self.batch.clear();
        self.uploading = false;
        self.decision = None;
        self.queued_sync = None;
        self.syncing = false;
        self.email_avatar = None;
        self.gravatar_for = None;
        self.server_avatar = None;
        self.server_avatar_for = None;
        if remove_token {
            self.forget_token(cx);
        }
        cx.notify();
    }

    fn apply_unlock(&mut self, unlock: UnlockOutcome, cx: &mut Context<Self>) {
        match unlock {
            UnlockOutcome::Unlocked(dek) => {
                self.dek = Some(dek);
                self.needs_rewrap = false;
                self.legacy_key = None;
            }
            UnlockOutcome::NeedsRewrap => {
                self.dek = None;
                self.needs_rewrap = true;
                self.legacy_key = None;
                cx.emit(AccountEvent::SyncKeyNeedsRewrap);
            }
            UnlockOutcome::Unset => {
                self.dek = None;
                self.needs_rewrap = false;
                self.legacy_key = None;
            }
            UnlockOutcome::Legacy(key) => {
                self.dek = None;
                self.needs_rewrap = false;
                self.legacy_key = Some(key);
            }
            UnlockOutcome::Locked => {
                // 没有缓存的 DEK，也没试过口令：算不上失配，只是需要重新登录
                // 一次解锁。别把用户往「清空云端」那条路上推。
                self.dek = None;
                self.needs_rewrap = false;
                self.legacy_key = None;
            }
        }
    }

    fn apply_me(
        &mut self,
        result: Result<MeReply, AccountError>,
        token: Zeroizing<String>,
        unlock: UnlockOutcome,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(me) => {
                self.token = Some(token);
                self.phase = AccountPhase::SignedIn;
                self.notice = None;
                self.login_error = None;
                self.apply_reply(&me);
                self.apply_unlock(unlock, cx);
                self.persist(cx);
                self.refresh_server_avatar(cx);
                self.refresh_email_avatar(cx);
                cx.emit(AccountEvent::SignedIn);
            }
            Err(error) if error.is_unreachable() => {
                // Offline or intranet: not an error, just no cloud today.
                self.token = None;
                self.phase = AccountPhase::SignedOut;
                self.notice = Some(AccountNotice::Unreachable);
            }
            Err(_) => self.forget_session(cx, AccountNotice::Expired, true),
        }
        cx.notify();
    }

    fn apply_auth(
        &mut self,
        result: Result<super::service::AuthReply, AccountError>,
        phone_used: bool,
        unlock: UnlockOutcome,
        issued_recovery: Option<Zeroizing<String>>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(reply) => {
                self.token = Some(reply.token.clone());
                self.phase = AccountPhase::SignedIn;
                self.login_error = None;
                self.notice = None;
                self.apply_reply(&reply.user);
                self.apply_unlock(unlock, cx);
                self.store_token(cx, reply.token);
                self.persist(cx);
                self.refresh_server_avatar(cx);
                self.refresh_email_avatar(cx);
                if !phone_used {
                    cx.emit(AccountEvent::PhoneNotApplied);
                }
                if let Some(code) = issued_recovery {
                    self.pending_recovery_code = Some(code.clone());
                    cx.emit(AccountEvent::RecoveryCodeIssued(code));
                }
                cx.emit(AccountEvent::SignedIn);
                self.start_next(cx);
            }
            Err(error) => {
                self.phase = AccountPhase::SignedOut;
                self.login_error = Some(error);
            }
        }
        cx.notify();
    }

    /// Take what `me` or a sign-in reply says. The profile fields follow the
    /// same version rule as every other reply, so a stale local copy never
    /// replaces a newer server one.
    fn apply_reply(&mut self, me: &MeReply) {
        let other_user = self.profile.as_ref().is_some_and(|profile| {
            !profile.username.is_empty()
                && !me.username.is_empty()
                && profile.username != me.username
        });
        if other_user {
            // Another account signed in on this computer: the local picture,
            // the server picture and the versions are not this account's.
            if let Some(profile) = self.profile.as_mut() {
                if let Some(old) = profile.avatar.take() {
                    let _ = std::fs::remove_file(data_dir().join(old));
                }
                profile.nickname.clear();
                profile.username.clear();
                profile.avatar_url = None;
                profile.profile_version = 0;
                profile.settings_version = None;
                profile.hosts_version = None;
                profile.last_sync_at = None;
                profile.sync_key_configured = false;
                profile.sync_key_set_at = None;
                profile.has_recovery = false;
                profile.last_seen_settings_version = None;
                profile.last_seen_hosts_version = None;
                profile.recovery_failed_attempts = 0;
                profile.recovery_locked_until = None;
            }
            self.dek = None;
            self.legacy_key = None;
            self.server_avatar = None;
            self.server_avatar_for = None;
            self.email_avatar = None;
            self.gravatar_for = None;
        }
        let previously_configured = self
            .profile
            .as_ref()
            .is_some_and(|profile| profile.sync_key_configured);
        self.profile.get_or_insert_with(AccountProfile::default);
        self.apply_profile(
            &ProfileReply {
                username: me.username.clone(),
                nickname: me.nickname.clone(),
                avatar_url: me.avatar_url.clone(),
                profile_version: me.profile_version,
                profile_updated_at: me.profile_updated_at.clone(),
            },
            false,
        );
        let profile = self.profile.get_or_insert_with(AccountProfile::default);
        profile.username = me.username.clone();
        if let Some(email) = &me.email {
            profile.email = email.clone();
        }
        profile.quota_bytes = me.quota_bytes;
        profile.used_bytes = me.used_bytes;
        if !me.sync_salt.is_empty() {
            profile.sync_salt = me.sync_salt.clone();
        }
        self.server_sync_key = me.sync_key.clone();
        self.dek_state = me.dek_state.clone();
        self.sync_enabled = me.sync_enabled;
        self.allow_self_reset = me.allow_self_reset;
        // `needs_rewrap` is decided by what this computer can open; see
        // `apply_unlock`. The server's `dek_state` above is display only.
        match &me.sync_key {
            ServerSyncKey::Set(sync_key) => {
                profile.sync_key_configured = true;
                profile.sync_key_set_at =
                    (!sync_key.set_at.is_empty()).then(|| sync_key.set_at.clone());
                profile.has_recovery = sync_key.recovery.is_some();
                self.data_cleared = false;
            }
            ServerSyncKey::Unset => {
                profile.sync_key_configured = false;
                profile.sync_key_set_at = None;
                profile.has_recovery = false;
                self.data_cleared = previously_configured && !other_user;
            }
            ServerSyncKey::Unsupported => {
                self.data_cleared = false;
            }
        }
    }

    /// Prepare the `sync_key` payload for `PUT /api/v1/me/password`.
    /// - When `dek_version == 1`: unwraps DEK with `current_password`, re-wraps
    ///   with `new_password` + fresh salt, and leaves `recovery` omitted so the
    ///   server keeps `recovery_*` unchanged.
    /// - When `dek_version == 0` or legacy server: returns `Ok(None)`.
    pub fn prepare_change_password_sync_key(
        &self,
        current_password: &str,
        new_password: &str,
    ) -> Result<Option<SyncKeyUpload>, AccountError> {
        let Some(sync_key) = self.server_sync_key.as_set() else {
            return Ok(None);
        };
        let kek = cloud_sync::derive_key(current_password, &sync_key.salt)
            .map_err(|error| AccountError::Server(error.to_string()))?;
        let dek = cloud_sync::unwrap_dek(&kek, &sync_key.ciphertext)
            .map_err(|_| AccountError::SyncKeyUnwrapFailed)?;
        rewrap_dek_for_password(&dek, new_password).map(Some)
    }

    /// Prepare the `sync_key` payload for `POST /api/v1/auth/password/reset`.
    /// Returns `Ok(Some(upload))` when a local DEK is unlocked (preserving
    /// cloud documents and leaving `recovery_*` untouched), or `Ok(None)` when
    /// no local DEK is held (caller must guide recovery-code unlock or require
    /// explicit `confirm_clear=true`).
    pub fn prepare_reset_sync_key(
        &self,
        new_password: &str,
    ) -> Result<Option<SyncKeyUpload>, AccountError> {
        if !self.server_sync_key.is_set() {
            return Ok(None);
        }
        let Some(dek) = self.dek.as_ref() else {
            return Ok(None);
        };
        rewrap_dek_for_password(dek, new_password).map(Some)
    }

    /// Locally unlock the DEK using the 24-character recovery code (e.g.
    /// before a self-service password reset when no local DEK is cached).
    /// Enforces the 5-attempt / 5-minute persistent local rate limit.
    pub fn unlock_with_recovery_code(
        &mut self,
        recovery_code: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), RecoveryUnlockError> {
        let now = now_unix_secs();
        let remaining = self.recovery_lock_remaining_at(now);
        if remaining > 0 {
            return Err(RecoveryUnlockError::RateLimited {
                remaining_secs: remaining,
            });
        }
        let normalized = cloud_sync::check_recovery_code(recovery_code)
            .map_err(RecoveryUnlockError::InvalidCode)?;
        let Some(recovery) = self
            .server_sync_key
            .as_set()
            .and_then(|sk| sk.recovery.as_ref())
        else {
            return Err(RecoveryUnlockError::NoRecoveryKey);
        };
        let unwrapped = cloud_sync::derive_recovery_key(normalized.as_str(), &recovery.salt)
            .and_then(|kek| cloud_sync::unwrap_dek_recovery(&kek, &recovery.ciphertext));
        match unwrapped {
            Ok(dek) => {
                self.reset_recovery_failures(cx);
                self.dek = Some(dek);
                cx.notify();
                Ok(())
            }
            Err(_) => {
                let locked = self.record_recovery_failure(now, cx);
                if locked > 0 {
                    Err(RecoveryUnlockError::RateLimited {
                        remaining_secs: locked,
                    })
                } else {
                    Err(RecoveryUnlockError::UnwrapFailed)
                }
            }
        }
    }

    fn record_recovery_failure(&mut self, now: i64, cx: &mut Context<Self>) -> u64 {
        let Some(profile) = self.profile.as_mut() else {
            return 0;
        };
        profile.recovery_failed_attempts = profile.recovery_failed_attempts.saturating_add(1);
        let locked = if profile.recovery_failed_attempts >= RECOVERY_MAX_ATTEMPTS {
            profile.recovery_failed_attempts = 0;
            profile.recovery_locked_until = Some(now + RECOVERY_LOCK_SECS);
            RECOVERY_LOCK_SECS as u64
        } else {
            0
        };
        self.persist(cx);
        cx.notify();
        locked
    }

    fn reset_recovery_failures(&mut self, cx: &mut Context<Self>) {
        if let Some(profile) = self.profile.as_mut()
            && (profile.recovery_failed_attempts > 0 || profile.recovery_locked_until.is_some())
        {
            profile.recovery_failed_attempts = 0;
            profile.recovery_locked_until = None;
            self.persist(cx);
        }
    }

    /// Create a DEK (`PUT /api/v1/me/sync-key`, `mode=create`, `expect_dek_version=0`)
    /// for an account whose `sync_key` is currently `null`. Handles concurrent
    /// `409 sync_key_conflict` by adopting the winner's `sync_key`.
    ///
    /// The password is checked against the server before it is used to wrap
    /// anything: this dialog is typed by hand, and a wrong password here used
    /// to seal the DEK with something nobody would ever type again.
    pub fn create_sync_key(&mut self, login_password: Zeroizing<String>, cx: &mut Context<Self>) {
        let (Some(service), Some(token), Some(username)) = (
            self.services.clone(),
            self.token.clone(),
            self.profile.as_ref().map(|p| p.username.clone()),
        ) else {
            return;
        };
        let dek_cache = self.dek_cache.clone();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    verify_login_password(&service, &username, login_password.as_str())?;
                    let (dek, recovery_code, upload) =
                        build_fresh_sync_key(login_password.as_str())?;
                    let req = SyncKeyRequest::Create {
                        expect_dek_version: 0,
                        sync_key: upload,
                    };
                    match service.put_sync_key(token.as_str(), &req) {
                        Ok(server_key) => {
                            let encoded = dek.to_base64();
                            let _ = dek_cache.set(&username, encoded.as_str());
                            Ok((
                                server_key,
                                Some(dek),
                                Some(recovery_code.formatted()),
                                false,
                            ))
                        }
                        Err(AccountError::SyncKeyConflict(winner)) => {
                            let Some(winner_key) = *winner else {
                                return Err(AccountError::SyncKeyConflict(Box::new(None)));
                            };
                            match cloud_sync::derive_key(login_password.as_str(), &winner_key.salt)
                                .and_then(|kek| {
                                    cloud_sync::unwrap_dek(&kek, &winner_key.ciphertext)
                                }) {
                                Ok(winner_dek) => {
                                    let encoded = winner_dek.to_base64();
                                    let _ = dek_cache.set(&username, encoded.as_str());
                                    Ok((winner_key, Some(winner_dek), None, false))
                                }
                                Err(_) => {
                                    let _ =
                                        service.report_sync_state(token.as_str(), "needs_rewrap");
                                    Ok((winner_key, None, None, true))
                                }
                            }
                        }
                        Err(error) => Err(error),
                    }
                })
                .await;
            this.update(cx, |store, cx| {
                match outcome {
                    Ok((server_key, maybe_dek, issued_code, needs_rewrap)) => {
                        store.apply_server_sync_key(server_key, maybe_dek, needs_rewrap, cx);
                        if let Some(code) = issued_code {
                            store.pending_recovery_code = Some(code.clone());
                            cx.emit(AccountEvent::RecoveryCodeIssued(code));
                        }
                        cx.emit(AccountEvent::SyncKeyOperationFinished {
                            operation: SyncKeyOp::Create,
                            result: Ok(()),
                        });
                    }
                    Err(error) => {
                        cx.emit(AccountEvent::SyncKeyOperationFinished {
                            operation: SyncKeyOp::Create,
                            result: Err(error),
                        });
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Rotate the recovery code (`PUT /api/v1/me/sync-key`, `mode=rotate_recovery`),
    /// the ONLY path allowed to modify `recovery_*`. Requires `current_password`
    /// and an unlocked DEK.
    pub fn rotate_recovery_code(
        &mut self,
        current_password: Zeroizing<String>,
        cx: &mut Context<Self>,
    ) {
        let (Some(service), Some(token), Some(dek)) =
            (self.services.clone(), self.token.clone(), self.dek.clone())
        else {
            cx.emit(AccountEvent::SyncKeyOperationFinished {
                operation: SyncKeyOp::RotateRecovery,
                result: Err(AccountError::Unauthorized),
            });
            return;
        };
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    let recovery_code = cloud_sync::generate_recovery_code();
                    let recovery_salt = cloud_sync::generate_salt();
                    let rec_kek = cloud_sync::derive_recovery_key(
                        &recovery_code.normalized(),
                        &recovery_salt,
                    )
                    .map_err(|error| AccountError::Server(error.to_string()))?;
                    let rec_ct = cloud_sync::wrap_dek_recovery(&rec_kek, &dek)
                        .map_err(|error| AccountError::Server(error.to_string()))?;
                    let req = SyncKeyRequest::RotateRecovery {
                        current_password,
                        recovery: RecoveryKeyData {
                            ciphertext: rec_ct,
                            salt: recovery_salt,
                        },
                    };
                    let server_key = service.put_sync_key(token.as_str(), &req)?;
                    Ok::<_, AccountError>((server_key, recovery_code.formatted()))
                })
                .await;
            this.update(cx, |store, cx| {
                match outcome {
                    Ok((server_key, formatted)) => {
                        let current_dek = store.dek.clone();
                        store.apply_server_sync_key(server_key, current_dek, false, cx);
                        store.pending_recovery_code = Some(formatted.clone());
                        cx.emit(AccountEvent::RecoveryCodeIssued(formatted));
                        cx.emit(AccountEvent::SyncKeyOperationFinished {
                            operation: SyncKeyOp::RotateRecovery,
                            result: Ok(()),
                        });
                    }
                    Err(error) => {
                        cx.emit(AccountEvent::SyncKeyOperationFinished {
                            operation: SyncKeyOp::RotateRecovery,
                            result: Err(error),
                        });
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Recover from `NeedsRewrap` using the 24-character recovery code and the
    /// current login password:
    /// 1. Check local 5-attempt/5-min rate limit & recovery-code checksum.
    /// 2. Unwrap DEK from `sync_key.recovery`.
    /// 3. Re-wrap DEK with `current_password` (leaving `recovery` untouched).
    /// 4. Call `PUT /me/sync-key` (`mode=rewrap, via=recovery, current_password`).
    /// 5. Report `POST /me/sync-state {"state": ""}` and resume sync.
    pub fn recover_with_code(
        &mut self,
        recovery_code: Zeroizing<String>,
        current_password: Zeroizing<String>,
        cx: &mut Context<Self>,
    ) {
        let now = now_unix_secs();
        let remaining = self.recovery_lock_remaining_at(now);
        if remaining > 0 {
            cx.emit(AccountEvent::SyncKeyOperationFinished {
                operation: SyncKeyOp::RecoverWithCode,
                result: Err(AccountError::TooMany(format!("{remaining}s"))),
            });
            return;
        }
        let normalized = match cloud_sync::check_recovery_code(recovery_code.as_str()) {
            Ok(code) => code,
            Err(_) => {
                cx.emit(AccountEvent::SyncKeyOperationFinished {
                    operation: SyncKeyOp::RecoverWithCode,
                    result: Err(AccountError::BadRequest("invalid recovery code".into())),
                });
                return;
            }
        };
        let (Some(service), Some(token), Some(username), Some(recovery)) = (
            self.services.clone(),
            self.token.clone(),
            self.profile.as_ref().map(|p| p.username.clone()),
            self.server_sync_key
                .as_set()
                .and_then(|sk| sk.recovery.clone()),
        ) else {
            cx.emit(AccountEvent::SyncKeyOperationFinished {
                operation: SyncKeyOp::RecoverWithCode,
                result: Err(AccountError::BadRequest("no recovery key".into())),
            });
            return;
        };
        let dek_cache = self.dek_cache.clone();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    let dek =
                        match cloud_sync::derive_recovery_key(normalized.as_str(), &recovery.salt)
                            .and_then(|kek| {
                                cloud_sync::unwrap_dek_recovery(&kek, &recovery.ciphertext)
                            }) {
                            Ok(dek) => dek,
                            Err(_) => return Err((true, AccountError::Credentials(String::new()))),
                        };
                    let upload = rewrap_dek_for_password(&dek, current_password.as_str())
                        .map_err(|e| (false, e))?;
                    let req = SyncKeyRequest::Rewrap {
                        expect_dek_version: 1,
                        current_password,
                        via: RewrapVia::Recovery,
                        sync_key: upload,
                    };
                    let server_key = service
                        .put_sync_key(token.as_str(), &req)
                        .map_err(|e| (false, e))?;
                    let _ = service.report_sync_state(token.as_str(), "");
                    let encoded = dek.to_base64();
                    let _ = dek_cache.set(&username, encoded.as_str());
                    Ok((server_key, dek))
                })
                .await;
            this.update(cx, |store, cx| {
                match outcome {
                    Ok((server_key, dek)) => {
                        store.reset_recovery_failures(cx);
                        store.apply_server_sync_key(server_key, Some(dek), false, cx);
                        cx.emit(AccountEvent::SyncKeyOperationFinished {
                            operation: SyncKeyOp::RecoverWithCode,
                            result: Ok(()),
                        });
                    }
                    Err((count_failure, error)) => {
                        if count_failure {
                            store.record_recovery_failure(now_unix_secs(), cx);
                        }
                        cx.emit(AccountEvent::SyncKeyOperationFinished {
                            operation: SyncKeyOp::RecoverWithCode,
                            result: Err(error),
                        });
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// One-time migration from `crypto=1` to `crypto=2` (contract §9.1 & §9.2):
    /// 1. List and decrypt existing `crypto=1` documents using `old_sync_password`.
    /// 2. Generate DEK + recovery code, wrap with `login_password`.
    /// 3. `PUT /me/sync-key` `mode=create(expect_dek_version=0)` FIRST (before
    ///    any `crypto=2` upload). On `409 sync_key_conflict`, discard local DEK
    ///    and unwrap winner's `sync_key` with `login_password` (or enter
    ///    `needs_rewrap` if unwrap fails).
    /// 4. Upload `crypto=2` documents (`X-Doc-Crypto: 2`, `X-Base-Version`
    ///    pointing to the latest v1 version).
    /// 5. Delete residual v1 versions.
    pub fn migrate_from_legacy(
        &mut self,
        old_sync_password: Zeroizing<String>,
        login_password: Zeroizing<String>,
        local_settings: Option<Vec<u8>>,
        local_hosts: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        let (Some(service), Some(token), Some(profile)) = (
            self.services.clone(),
            self.token.clone(),
            self.profile.clone(),
        ) else {
            return;
        };
        let existing_key = self.server_sync_key.clone();
        let existing_dek = self.dek.clone();
        let dek_cache = self.dek_cache.clone();
        let username = profile.username.clone();
        let sync_salt = profile.sync_salt.clone();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    migrate_legacy_blocking(
                        &service,
                        token.as_str(),
                        &username,
                        &sync_salt,
                        &existing_key,
                        existing_dek,
                        &dek_cache,
                        old_sync_password.as_str(),
                        login_password.as_str(),
                        local_settings,
                        local_hosts,
                    )
                })
                .await;
            this.update(cx, |store, cx| {
                match outcome {
                    Ok(migrated) => {
                        store.migration_required = false;
                        store.apply_server_sync_key(
                            migrated.server_key,
                            migrated.dek,
                            migrated.needs_rewrap,
                            cx,
                        );
                        if let Some(profile) = store.profile.as_mut() {
                            if let Some(v) = migrated.settings_version {
                                profile.settings_version = Some(v);
                                profile.last_seen_settings_version =
                                    Some(profile.last_seen_settings_version.unwrap_or(0).max(v));
                            }
                            if let Some(v) = migrated.hosts_version {
                                profile.hosts_version = Some(v);
                                profile.last_seen_hosts_version =
                                    Some(profile.last_seen_hosts_version.unwrap_or(0).max(v));
                            }
                            profile.last_sync_at = Some(chrono::Utc::now().to_rfc3339());
                        }
                        store.persist(cx);
                        if let Some(code) = migrated.issued_recovery {
                            store.pending_recovery_code = Some(code.clone());
                            cx.emit(AccountEvent::RecoveryCodeIssued(code));
                        }
                        cx.emit(AccountEvent::SyncKeyOperationFinished {
                            operation: SyncKeyOp::Migrate,
                            result: if migrated.needs_rewrap {
                                Err(AccountError::SyncKeyUnwrapFailed)
                            } else {
                                Ok(())
                            },
                        });
                    }
                    Err(error) => {
                        cx.emit(AccountEvent::SyncKeyOperationFinished {
                            operation: SyncKeyOp::Migrate,
                            result: Err(error),
                        });
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Discard cloud `crypto=1` copies and rebuild with local data (`crypto=2`)
    /// after explicit user double-confirmation (contract §5 & client §6):
    /// 1. `DELETE /sync/documents?crypto=1` (`{"confirm": true}`).
    /// 2. If `dek_version == 0`, first `PUT /me/sync-key` (`mode=create`).
    /// 3. Upload local settings (if enabled) and hosts with `X-Doc-Crypto: 2`.
    pub fn discard_and_rebuild(
        &mut self,
        login_password: Option<Zeroizing<String>>,
        local_settings: Option<Vec<u8>>,
        local_hosts: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        let (Some(service), Some(token), Some(username)) = (
            self.services.clone(),
            self.token.clone(),
            self.profile.as_ref().map(|p| p.username.clone()),
        ) else {
            return;
        };
        let existing_key = self.server_sync_key.clone();
        let existing_dek = self.dek.clone();
        let dek_cache = self.dek_cache.clone();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    discard_and_rebuild_blocking(
                        &service,
                        token.as_str(),
                        &username,
                        &existing_key,
                        existing_dek,
                        &dek_cache,
                        login_password.as_deref().map(String::as_str),
                        local_settings,
                        local_hosts,
                    )
                })
                .await;
            this.update(cx, |store, cx| {
                match outcome {
                    Ok(rebuilt) => {
                        store.migration_required = false;
                        store.data_cleared = false;
                        store.rollback_detected = false;
                        store.apply_server_sync_key(
                            rebuilt.server_key,
                            rebuilt.dek,
                            rebuilt.needs_rewrap,
                            cx,
                        );
                        if let Some(profile) = store.profile.as_mut() {
                            profile.settings_version = rebuilt.settings_version;
                            profile.hosts_version = rebuilt.hosts_version;
                            profile.last_seen_settings_version = rebuilt.settings_version;
                            profile.last_seen_hosts_version = rebuilt.hosts_version;
                            profile.last_sync_at = Some(chrono::Utc::now().to_rfc3339());
                        }
                        store.persist(cx);
                        if let Some(code) = rebuilt.issued_recovery {
                            store.pending_recovery_code = Some(code.clone());
                            cx.emit(AccountEvent::RecoveryCodeIssued(code));
                        }
                        cx.emit(AccountEvent::SyncKeyOperationFinished {
                            operation: SyncKeyOp::DiscardAndRebuild,
                            result: if rebuilt.needs_rewrap {
                                Err(AccountError::SyncKeyUnwrapFailed)
                            } else {
                                Ok(())
                            },
                        });
                    }
                    Err(error) => {
                        cx.emit(AccountEvent::SyncKeyOperationFinished {
                            operation: SyncKeyOp::DiscardAndRebuild,
                            result: Err(error),
                        });
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// User explicitly acknowledged the server rollback warning ("云端版本比本机记录旧");
    /// reset `last_seen_*_version` and retry sync.
    pub fn confirm_server_rollback(
        &mut self,
        settings: Option<Vec<u8>>,
        hosts: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        self.rollback_detected = false;
        if let Some(profile) = self.profile.as_mut() {
            profile.last_seen_settings_version = None;
            profile.last_seen_hosts_version = None;
        }
        self.persist(cx);
        self.sync_now(settings, hosts, cx);
    }

    fn apply_server_sync_key(
        &mut self,
        server_key: SyncKey,
        dek: Option<Dek>,
        needs_rewrap: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(profile) = self.profile.as_mut() {
            profile.sync_key_configured = true;
            profile.sync_key_set_at =
                (!server_key.set_at.is_empty()).then(|| server_key.set_at.clone());
            profile.has_recovery = server_key.recovery.is_some();
        }
        self.server_sync_key = ServerSyncKey::Set(server_key);
        self.dek = dek;
        self.needs_rewrap = needs_rewrap;
        self.dek_state = if needs_rewrap {
            "needs_rewrap".into()
        } else {
            String::new()
        };
        if needs_rewrap {
            cx.emit(AccountEvent::SyncKeyNeedsRewrap);
        }
        self.persist(cx);
    }

    /// Set or clear the nickname (at most 24 characters, per the account
    /// API). The change shows at once and rolls back if the server refuses
    /// it, so the local state never claims more than the server has.
    pub fn set_nickname(&mut self, nickname: String, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_mut() else {
            return;
        };
        let next: String = nickname.trim().chars().take(24).collect();
        let username = profile.username.clone();
        let previous = std::mem::replace(&mut profile.nickname, next.clone());
        if previous == next {
            return;
        }
        self.persist(cx);
        cx.notify();
        let (Some(service), Some(token)) = (self.services.clone(), self.token.clone()) else {
            return;
        };
        let sent = (!next.is_empty()).then_some(next);
        cx.spawn(async move |this, cx| {
            let reply = cx
                .background_spawn(async move {
                    service.update_nickname(token.as_str(), sent.as_deref())
                })
                .await;
            this.update(cx, |store, cx| {
                store.nickname_replied(username, previous, reply, cx)
            })
            .ok();
        })
        .detach();
    }

    fn nickname_replied(
        &mut self,
        username: String,
        previous: String,
        reply: Result<ProfileReply, AccountError>,
        cx: &mut Context<Self>,
    ) {
        match reply {
            Ok(profile) => self.profile_applied(&profile, false, cx),
            Err(error) => {
                if self.belongs_to(&username) {
                    if let Some(profile) = self.profile.as_mut() {
                        profile.nickname = previous;
                    }
                    self.persist(cx);
                }
                cx.emit(AccountEvent::ProfileFailed {
                    change: ProfileChange::Nickname,
                    error,
                });
                cx.notify();
            }
        }
    }

    /// Copy a chosen picture into `account/avatars/` and upload it. The
    /// picture is checked against the API's limits here, before any request,
    /// so an oversized or unreadable file never leaves the computer. A new
    /// file name each time keeps the image cache from showing the old one.
    pub fn set_avatar(&mut self, source: &Path, cx: &mut Context<Self>) -> Result<(), String> {
        if self.profile.is_none() {
            return Err(t!("account.error.expired").to_string());
        }
        let picture = std::fs::read(source).map_err(|error| error.to_string())?;
        check_avatar(&picture)?;
        let extension = source
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase)
            .filter(|extension| matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "webp"))
            .unwrap_or_else(|| "png".to_string());
        let directory = avatars_dir();
        std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        let name = format!("{}.{extension}", Uuid::new_v4());
        let target = directory.join(&name);
        std::fs::write(&target, &picture).map_err(|error| error.to_string())?;
        let relative = format!("account/avatars/{name}");
        let previous = self
            .profile
            .as_ref()
            .and_then(|profile| profile.avatar.clone());
        if let Some(profile) = self.profile.as_mut() {
            profile.avatar = Some(relative.clone());
        }
        self.persist(cx);
        cx.notify();
        let (Some(service), Some(token)) = (self.services.clone(), self.token.clone()) else {
            return Ok(());
        };
        cx.spawn(async move |this, cx| {
            let reply = cx
                .background_spawn(async move { service.upload_avatar(token.as_str(), picture) })
                .await;
            this.update(cx, |store, cx| {
                store.avatar_replied(previous, relative, target, reply, cx)
            })
            .ok();
        })
        .detach();
        Ok(())
    }

    fn avatar_replied(
        &mut self,
        previous: Option<String>,
        relative: String,
        target: PathBuf,
        reply: Result<ProfileReply, AccountError>,
        cx: &mut Context<Self>,
    ) {
        match reply {
            Ok(profile) => {
                if !self.is_signed_in() {
                    return;
                }
                // The local file is this very upload; keep it rather than
                // downloading the same picture back.
                self.profile_applied(&profile, true, cx);
                if let Some(old) = previous.filter(|old| old != &relative) {
                    let _ = std::fs::remove_file(data_dir().join(old));
                }
            }
            Err(error) => {
                if let Some(profile) = self.profile.as_mut()
                    && profile.avatar.as_deref() == Some(relative.as_str())
                {
                    profile.avatar = previous;
                }
                let _ = std::fs::remove_file(&target);
                self.persist(cx);
                cx.emit(AccountEvent::ProfileFailed {
                    change: ProfileChange::Avatar,
                    error,
                });
                cx.notify();
            }
        }
    }

    /// Remove the custom picture. It leaves the local display at once and
    /// goes back if the server refuses, so the button is never a no-op and
    /// the result is always visible.
    pub fn remove_avatar(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref() else {
            return;
        };
        if profile.avatar.is_none() && profile.avatar_url.is_none() {
            return;
        }
        let username = profile.username.clone();
        let previous_avatar = profile.avatar.clone();
        let previous_url = profile.avatar_url.clone();
        if let Some(profile) = self.profile.as_mut() {
            profile.avatar = None;
            profile.avatar_url = None;
        }
        self.server_avatar = None;
        self.server_avatar_for = None;
        self.persist(cx);
        cx.notify();
        let (Some(service), Some(token)) = (self.services.clone(), self.token.clone()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let reply = cx
                .background_spawn(async move { service.delete_avatar(token.as_str()) })
                .await;
            this.update(cx, |store, cx| {
                store.avatar_removed(username, previous_avatar, previous_url, reply, cx)
            })
            .ok();
        })
        .detach();
    }

    fn avatar_removed(
        &mut self,
        username: String,
        previous_avatar: Option<String>,
        previous_url: Option<String>,
        reply: Result<ProfileReply, AccountError>,
        cx: &mut Context<Self>,
    ) {
        match reply {
            Ok(profile) => {
                if !self.is_signed_in() || !self.belongs_to(&username) {
                    return;
                }
                self.profile_applied(&profile, false, cx);
                if let Some(old) = previous_avatar {
                    let _ = std::fs::remove_file(data_dir().join(old));
                }
                self.server_avatar = None;
                self.server_avatar_for = None;
            }
            Err(error) => {
                if self.belongs_to(&username) {
                    if let Some(profile) = self.profile.as_mut() {
                        profile.avatar = previous_avatar;
                        profile.avatar_url = previous_url;
                    }
                    self.persist(cx);
                    self.refresh_server_avatar(cx);
                    self.refresh_email_avatar(cx);
                }
                cx.emit(AccountEvent::ProfileFailed {
                    change: ProfileChange::AvatarRemoval,
                    error,
                });
                cx.notify();
            }
        }
    }

    /// Whether the profile still belongs to the account a request was made
    /// for: another account may have signed in while it was out.
    fn belongs_to(&self, username: &str) -> bool {
        self.profile
            .as_ref()
            .is_some_and(|profile| profile.username.is_empty() || profile.username == username)
    }

    /// Take a server profile snapshot, unless the local one is already at
    /// that version. The version only rises on a real server change, so a
    /// newer server profile always replaces an older local copy, and a local
    /// edit that has not reached the server is not overwritten by the same
    /// version coming back.
    fn apply_profile(&mut self, reply: &ProfileReply, keep_local_avatar: bool) -> bool {
        let Some(profile) = self.profile.as_mut() else {
            return false;
        };
        let other_user = !profile.username.is_empty()
            && !reply.username.is_empty()
            && profile.username != reply.username;
        // A reply for another account — a request that finished after the
        // user switched — is not this profile's to apply.
        if other_user {
            return false;
        }
        if reply.profile_version <= profile.profile_version {
            return false;
        }
        if !reply.username.is_empty() {
            profile.username = reply.username.clone();
        }
        profile.nickname = reply.nickname.clone().unwrap_or_default();
        let avatar_changed = profile.avatar_url != reply.avatar_url;
        profile.avatar_url = reply.avatar_url.clone();
        profile.profile_version = reply.profile_version;
        if avatar_changed
            && !keep_local_avatar
            && let Some(old) = profile.avatar.take()
        {
            let _ = std::fs::remove_file(data_dir().join(old));
        }
        true
    }

    fn profile_applied(
        &mut self,
        reply: &ProfileReply,
        keep_local_avatar: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.apply_profile(reply, keep_local_avatar) {
            return;
        }
        self.persist(cx);
        self.refresh_server_avatar(cx);
        self.refresh_email_avatar(cx);
        cx.notify();
    }

    /// The picture the account server names, from the cache, or (once per
    /// run) downloaded. A local upload stands in front of it.
    fn refresh_server_avatar(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref() else {
            self.server_avatar = None;
            self.server_avatar_for = None;
            return;
        };
        if profile.avatar.is_some() {
            self.server_avatar = None;
            return;
        }
        let Some(url) = profile.avatar_url.clone() else {
            self.server_avatar = None;
            self.server_avatar_for = None;
            return;
        };
        self.server_avatar = remote_avatar::cached(&url);
        if self.server_avatar.is_some()
            || !self.is_signed_in()
            || self.server_avatar_for.as_deref() == Some(url.as_str())
        {
            return;
        }
        let Some(service) = self.services.clone() else {
            return;
        };
        self.server_avatar_for = Some(url.clone());
        let wanted = url.clone();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move { remote_avatar::fetch(service, url) })
                .await;
            let Ok(path) = found else {
                return;
            };
            this.update(cx, |store, cx| {
                let still_wanted = store.is_signed_in()
                    && store.profile.as_ref().is_some_and(|profile| {
                        profile.avatar.is_none()
                            && profile.avatar_url.as_deref() == Some(wanted.as_str())
                    });
                if !still_wanted || !path.is_file() {
                    return;
                }
                store.server_avatar = Some(path);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Pick the picture the avatar shows after a sign-in or a profile change:
    /// the email service's cache first, then (asynchronously, once per run)
    /// a request for the mailbox's picture. A missing one leaves the initial.
    fn refresh_email_avatar(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_ref() else {
            self.email_avatar = None;
            return;
        };
        let email = profile.email.trim().to_lowercase();
        if !profile.email_avatar {
            // The switch is off: use the initial, and ask nothing.
            self.email_avatar = None;
            self.gravatar_for = None;
            return;
        }
        if profile.avatar.is_some() || profile.avatar_url.is_some() || email.is_empty() {
            // A picture of the user's own — uploaded here or chosen on
            // another device — stands ahead of the mailbox service, so it
            // is not asked for at all.
            self.email_avatar = None;
            return;
        }
        self.email_avatar = gravatar::cached(&email);
        if self.email_avatar.is_some()
            || !self.is_signed_in()
            || self.gravatar_for.as_deref() == Some(email.as_str())
        {
            return;
        }
        self.gravatar_for = Some(email.clone());
        let wanted = email.clone();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move { gravatar::fetch(&email) })
                .await;
            let Ok(path) = found else {
                return;
            };
            this.update(cx, |store, cx| {
                // The mailbox or the chosen picture may have changed while
                // the request was out; only a still-wanted picture is used.
                let still_wanted = store.is_signed_in()
                    && store.profile.as_ref().is_some_and(|profile| {
                        profile.avatar.is_none()
                            && profile.avatar_url.is_none()
                            && profile.email.trim().to_lowercase() == wanted
                    });
                if !still_wanted || !path.is_file() {
                    return;
                }
                store.email_avatar = Some(path);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn set_cloud_sync(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if enabled && !self.is_signed_in() {
            return;
        }
        let Some(profile) = self.profile.as_mut() else {
            return;
        };
        profile.cloud_sync = enabled;
        self.persist(cx);
        cx.notify();
    }

    /// What a sync does on its own when the two sides differ. Recorded in
    /// `account.json`; the question it replaces is the one a sync asks when
    /// this is 每次询问.
    pub fn set_auto_sync(&mut self, policy: AutoSync, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_mut() else {
            return;
        };
        profile.auto_sync = policy;
        self.persist(cx);
        cx.notify();
    }

    /// Whether 软件配置 goes into the sync payload. Hosts and credentials
    /// always sync, so this only leaves the settings document out.
    pub fn set_cloud_config(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_mut() else {
            return;
        };
        profile.cloud_config = enabled;
        self.persist(cx);
        cx.notify();
    }

    /// The groups of 应用设置 the settings document carries. The per-group
    /// picker is gone, so this is the default selection; a choice recorded
    /// by an older build is still honoured until it is cleared.
    pub fn cloud_sections(&self) -> BTreeSet<ConfigSection> {
        self.profile
            .as_ref()
            .and_then(|profile| profile.cloud_sections.as_ref())
            .map(|sections| sections.iter().copied().collect())
            .unwrap_or_else(ConfigSection::default_selection)
    }

    /// Turn the mailbox avatar service on or off. Off clears the picture in
    /// hand and makes sure nothing is requested; the choice is local only.
    pub fn set_email_avatar(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let Some(profile) = self.profile.as_mut() else {
            return;
        };
        profile.email_avatar = enabled;
        self.persist(cx);
        self.refresh_email_avatar(cx);
        cx.notify();
    }

    /// Whether a cloud sync comparison or upload is currently in flight.
    pub fn is_sync_busy(&self) -> bool {
        self.syncing || self.uploading || !self.pending.is_empty()
    }

    /// Start one cloud sync: compare both documents with the cloud, push
    /// whichever the cloud does not have, and ask once when the copies
    /// differ. Used by 「立即同步」 and by the once-per-launch sync.
    pub fn sync_now(&mut self, settings: Option<Vec<u8>>, hosts: Vec<u8>, cx: &mut Context<Self>) {
        if !self.is_signed_in() {
            return;
        }
        self.decision = None;
        self.queued_sync = Some((settings, hosts));
        self.drive_sync(cx);
    }

    /// 暂不同步: forget the comparison; the next sync starts over.
    pub fn drop_decision(&mut self, cx: &mut Context<Self>) {
        self.decision = None;
        cx.notify();
    }

    /// 云端为主: the workspace applied both documents, so record the versions
    /// it applied — the next sync starts from there.
    pub fn adopt_decision(&mut self, cx: &mut Context<Self>) {
        let Some(decision) = self.decision.take() else {
            return;
        };
        if let Some(profile) = self.profile.as_mut() {
            if let Some(version) = decision.applied_settings_version() {
                profile.settings_version = Some(version);
                profile.last_seen_settings_version =
                    Some(profile.last_seen_settings_version.unwrap_or(0).max(version));
            }
            if let Some(version) = decision.applied_hosts_version() {
                profile.hosts_version = Some(version);
                profile.last_seen_hosts_version =
                    Some(profile.last_seen_hosts_version.unwrap_or(0).max(version));
            }
            profile.last_sync_at = Some(chrono::Utc::now().to_rfc3339());
        }
        self.persist(cx);
        cx.notify();
    }

    /// 本地为主: push the local copies over the versions this sync saw.
    pub fn overwrite_decision(&mut self, cx: &mut Context<Self>) {
        let Some(decision) = self.decision.take() else {
            return;
        };
        self.pending.clear();
        self.batch.clear();
        if decision.settings.is_some()
            && let Some(settings) = decision.local_settings.clone()
        {
            self.pending.push_back(PendingUpload {
                kind: SyncKind::Settings,
                plaintext: settings,
                base: decision.settings_base(),
            });
        }
        self.pending.push_back(PendingUpload {
            kind: SyncKind::Hosts,
            plaintext: decision.local_hosts.clone(),
            base: decision.hosts_base(),
        });
        self.persist(cx);
        self.start_next(cx);
        cx.notify();
    }

    /// 合并差异: the workspace merged the cloud copy into the local store and
    /// rebuilt both documents; push them over the versions this sync saw.
    pub fn upload_merged(
        &mut self,
        settings: Option<Vec<u8>>,
        hosts: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        let Some(decision) = self.decision.take() else {
            return;
        };
        self.pending.clear();
        self.batch.clear();
        if let Some(settings) = settings {
            self.pending.push_back(PendingUpload {
                kind: SyncKind::Settings,
                plaintext: settings,
                base: decision.settings_base(),
            });
        }
        self.pending.push_back(PendingUpload {
            kind: SyncKind::Hosts,
            plaintext: hosts,
            base: decision.hosts_base(),
        });
        self.persist(cx);
        self.start_next(cx);
        cx.notify();
    }

    /// Resolve the key material allowed for sync right now.
    /// Strictly refuses any upload when `!sync_enabled`, `rollback_detected`,
    /// or the DEK is locked. `needs_rewrap` is deliberately not consulted: it
    /// only describes the cloud wrap, and the DEK being absent already keeps a
    /// machine from writing what it cannot read.
    fn sync_key_material(&self) -> Option<SyncKeyMaterial> {
        if !self.sync_enabled || self.rollback_detected {
            return None;
        }
        match &self.server_sync_key {
            ServerSyncKey::Set(_) => self.dek.clone().map(SyncKeyMaterial::Dek),
            ServerSyncKey::Unsupported => self.legacy_key.clone().map(SyncKeyMaterial::Legacy),
            ServerSyncKey::Unset => None,
        }
    }

    /// Begin the queued sync when the DEK (or legacy server key) and session
    /// are in hand. Never emits `NeedsSyncPassword` or prompts for a sync
    /// password.
    fn drive_sync(&mut self, cx: &mut Context<Self>) {
        if self.syncing || self.uploading || self.decision.is_some() {
            return;
        }
        let Some((settings, hosts)) = self.queued_sync.clone() else {
            return;
        };
        let Some(service) = self.services.clone() else {
            return;
        };
        let Some(token) = self.token.clone() else {
            return;
        };
        if !self.sync_enabled || self.rollback_detected {
            return;
        }
        let Some(key) = self.sync_key_material() else {
            // Unset (`sync_key: null`) or locked (`LockedNeedsRelogin`):
            // do not prompt for an old sync password; UI shows the matching
            // action in the status area.
            return;
        };
        let (last_seen_settings, last_seen_hosts) = self
            .profile
            .as_ref()
            .map(|p| (p.last_seen_settings_version, p.last_seen_hosts_version))
            .unwrap_or((None, None));
        self.queued_sync = None;
        self.syncing = true;
        self.last_sync_error = None;
        self.batch.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    sync_documents(
                        service,
                        token,
                        key,
                        settings,
                        hosts,
                        last_seen_settings,
                        last_seen_hosts,
                    )
                })
                .await;
            this.update(cx, |store, cx| store.apply_sync(result, cx))
                .ok();
        })
        .detach();
    }

    fn apply_sync(&mut self, report: SyncReport, cx: &mut Context<Self>) {
        self.syncing = false;
        let SyncReport {
            local_settings,
            local_hosts,
            local_empty,
            mut cloud,
            uploaded,
            failures,
            migration_required,
            rollback,
        } = report;
        if let Some((kind, local_seen, server_version)) = rollback {
            self.rollback_detected = true;
            cx.emit(AccountEvent::ServerRollbackDetected {
                kind,
                local_seen,
                server_version,
            });
            cx.notify();
            return;
        }
        if migration_required {
            self.migration_required = true;
            cx.emit(AccountEvent::MigrationRequired);
            cx.notify();
            return;
        }
        for (kind, reply) in &uploaded {
            self.record_outcome(UploadOutcome::Uploaded(*kind));
            if let Some(profile) = self.profile.as_mut() {
                match kind {
                    SyncKind::Settings => {
                        profile.settings_version = Some(reply.version);
                        profile.last_seen_settings_version = Some(
                            profile
                                .last_seen_settings_version
                                .unwrap_or(0)
                                .max(reply.version),
                        );
                    }
                    SyncKind::Hosts => {
                        profile.hosts_version = Some(reply.version);
                        profile.last_seen_hosts_version = Some(
                            profile
                                .last_seen_hosts_version
                                .unwrap_or(0)
                                .max(reply.version),
                        );
                    }
                }
                profile.last_sync_at = Some(if reply.created_at.is_empty() {
                    chrono::Utc::now().to_rfc3339()
                } else {
                    reply.created_at.clone()
                });
            }
        }
        let settings_side = take_side(&mut cloud, SyncKind::Settings);
        let hosts_side = take_side(&mut cloud, SyncKind::Hosts);
        let settings_differ = side_differs(
            SyncKind::Settings,
            local_settings.as_deref(),
            &settings_side,
        );
        let hosts_differ = side_differs(SyncKind::Hosts, Some(local_hosts.as_slice()), &hosts_side);
        let settings_readable = settings_side
            .as_ref()
            .is_some_and(|side| side.plaintext.is_some());
        let hosts_readable = hosts_side
            .as_ref()
            .is_some_and(|side| side.plaintext.is_some());
        if let Some(profile) = self.profile.as_mut() {
            if let Some(side) = settings_side.as_ref() {
                profile.last_seen_settings_version = Some(
                    profile
                        .last_seen_settings_version
                        .unwrap_or(0)
                        .max(side.version),
                );
            }
            if let Some(side) = hosts_side.as_ref() {
                profile.last_seen_hosts_version = Some(
                    profile
                        .last_seen_hosts_version
                        .unwrap_or(0)
                        .max(side.version),
                );
            }
        }
        // A side that came back identical only needs its version recorded.
        if !settings_differ
            && let (Some(profile), Some(side)) = (self.profile.as_mut(), settings_side.as_ref())
        {
            profile.settings_version = Some(side.version);
        }
        if !hosts_differ
            && let (Some(profile), Some(side)) = (self.profile.as_mut(), hosts_side.as_ref())
        {
            profile.hosts_version = Some(side.version);
        }
        // 本地没有连接信息: take the cloud copy without asking. A side that
        // exists but does not open is the one case still worth a dialog,
        // since it cannot be applied.
        let unreadable = [&settings_side, &hosts_side]
            .into_iter()
            .flatten()
            .any(|side| side.plaintext.is_none());
        if local_empty && !unreadable && (settings_side.is_some() || hosts_side.is_some()) {
            let settings = settings_side
                .as_ref()
                .and_then(|side| side.plaintext.clone());
            let hosts = hosts_side.as_ref().and_then(|side| side.plaintext.clone());
            if let Some(profile) = self.profile.as_mut() {
                if let Some(side) = settings_side.as_ref() {
                    profile.settings_version = Some(side.version);
                }
                if let Some(side) = hosts_side.as_ref() {
                    profile.hosts_version = Some(side.version);
                }
                profile.last_sync_at = Some(chrono::Utc::now().to_rfc3339());
            }
            self.persist(cx);
            cx.emit(AccountEvent::CloudAdopted { settings, hosts });
            // The applied copy is the notice; a second "uploaded" summary
            // beside it would say the same thing twice.
            self.batch.clear();
            cx.notify();
            return;
        }
        if settings_differ || hosts_differ {
            let decision = CloudDecision {
                settings: settings_differ.then_some(settings_side).flatten(),
                hosts: hosts_differ.then_some(hosts_side).flatten(),
                local_settings,
                local_hosts,
                local_empty,
            };
            self.persist(cx);
            self.decision = Some(decision.clone());
            cx.emit(AccountEvent::CloudDecisionReady(decision));
            cx.notify();
            return;
        }
        // Nothing to ask about: both copies are the same or the cloud was
        // empty and now has them.
        let settings_ok =
            settings_readable || uploaded.iter().any(|(kind, _)| *kind == SyncKind::Settings);
        let hosts_ok = hosts_readable || uploaded.iter().any(|(kind, _)| *kind == SyncKind::Hosts);
        if let Some(profile) = self.profile.as_mut()
            && settings_ok
            && hosts_ok
        {
            profile.last_sync_at = Some(chrono::Utc::now().to_rfc3339());
        }
        if let Some((_, first_err)) = failures.first() {
            self.last_sync_error = Some(super::upload_error(first_err).to_string());
        }
        for (kind, error) in failures {
            self.record_outcome(UploadOutcome::Failed { kind, error });
        }
        self.persist(cx);
        self.finish_upload(cx);
    }

    fn start_next(&mut self, cx: &mut Context<Self>) {
        if self.uploading || self.decision.is_some() {
            return;
        }
        let Some(service) = self.services.clone() else {
            return;
        };
        let Some(token) = self.token.clone() else {
            return;
        };
        // Strictly refuse uploads when disabled, rollback detected, or the DEK
        // is locked. `needs_rewrap` is not part of the check on purpose.
        let Some(key) = self.sync_key_material() else {
            return;
        };
        let Some(profile) = self.profile.as_ref() else {
            return;
        };
        let Some(pending) = self.pending.pop_front() else {
            return;
        };
        let base = pending.base.or(match pending.kind {
            SyncKind::Settings => profile.settings_version,
            SyncKind::Hosts => profile.hosts_version,
        });
        let kind = pending.kind;
        let plaintext = pending.plaintext;
        self.uploading = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let (crypto, sealed) = match key {
                        SyncKeyMaterial::Dek(dek) => (
                            2u8,
                            cloud_sync::seal_with_dek(&dek, kind, &plaintext)
                                .map_err(|error| AccountError::Server(error.to_string()))?,
                        ),
                        SyncKeyMaterial::Legacy(legacy) => (
                            1u8,
                            cloud_sync::seal(&legacy, &plaintext)
                                .map_err(|error| AccountError::Server(error.to_string()))?,
                        ),
                    };
                    let digest = cloud_sync::sha256_hex(&sealed);
                    service.upload_document(token.as_str(), kind, sealed, &digest, base, crypto)
                })
                .await;
            this.update(cx, |store, cx| {
                store.uploading = false;
                store.apply_upload(kind, result, cx);
            })
            .ok();
        })
        .detach();
    }

    fn apply_upload(
        &mut self,
        kind: SyncKind,
        result: Result<DocumentReply, UploadError>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(reply) => {
                if let Some(profile) = self.profile.as_mut() {
                    match kind {
                        SyncKind::Settings => {
                            profile.settings_version = Some(reply.version);
                            profile.last_seen_settings_version = Some(
                                profile
                                    .last_seen_settings_version
                                    .unwrap_or(0)
                                    .max(reply.version),
                            );
                        }
                        SyncKind::Hosts => {
                            profile.hosts_version = Some(reply.version);
                            profile.last_seen_hosts_version = Some(
                                profile
                                    .last_seen_hosts_version
                                    .unwrap_or(0)
                                    .max(reply.version),
                            );
                        }
                    }
                    profile.last_sync_at = Some(if reply.created_at.is_empty() {
                        chrono::Utc::now().to_rfc3339()
                    } else {
                        reply.created_at.clone()
                    });
                }
                self.last_sync_error = None;
                self.persist(cx);
                self.record_outcome(UploadOutcome::Uploaded(kind));
                self.finish_upload(cx);
            }
            Err(error) => {
                self.last_sync_error = Some(super::upload_error(&error).to_string());
                // A version conflict here means another device wrote between
                // the comparison and this upload; the next sync compares
                // again and asks once.
                self.record_outcome(UploadOutcome::Failed { kind, error });
                self.finish_upload(cx);
            }
        }
        cx.notify();
    }

    /// Keep the newest result for a document: a conflict retried later
    /// replaces what an earlier attempt said.
    fn record_outcome(&mut self, outcome: UploadOutcome) {
        let kind = outcome.kind();
        self.batch.retain(|seen| seen.kind() != kind);
        self.batch.push(outcome);
    }

    /// Send the next queued document, or, once none is left, say in one
    /// notice how the operation's documents came out. A failed document
    /// does not stop the other one: each is reported on its own.
    fn finish_upload(&mut self, cx: &mut Context<Self>) {
        if !self.pending.is_empty() {
            self.start_next(cx);
            return;
        }
        let outcomes = std::mem::take(&mut self.batch);
        if outcomes.is_empty() {
            if self.queued_sync.is_some() {
                self.drive_sync(cx);
            }
            return;
        }
        cx.emit(AccountEvent::CloudUploadFinished(outcomes));
        // A sync asked for while this queue was busy runs now.
        if self.queued_sync.is_some() {
            self.drive_sync(cx);
        }
    }

    fn persist(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.as_deref() else {
            return;
        };
        let result = match self.profile.as_ref() {
            Some(profile) => profile.save(path),
            None => match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.to_string()),
            },
        };
        if let Err(error) = result {
            cx.emit(AccountEvent::PersistFailed(error));
        }
    }

    fn store_token(&self, cx: &mut Context<Self>, token: Zeroizing<String>) {
        let secrets = self.secrets.clone();
        cx.background_spawn(async move {
            let _ = secrets.set(&SecretRef::AccountToken, token.as_str());
        })
        .detach();
    }

    fn forget_token(&self, cx: &mut Context<Self>) {
        let secrets = self.secrets.clone();
        cx.background_spawn(async move {
            let _ = secrets.delete(&SecretRef::AccountToken);
        })
        .detach();
    }
}

struct MigrationOutcome {
    server_key: SyncKey,
    dek: Option<Dek>,
    issued_recovery: Option<Zeroizing<String>>,
    needs_rewrap: bool,
    settings_version: Option<i64>,
    hosts_version: Option<i64>,
}

/// Blocking one-time migration following the strict §9.1/§9.2 order:
/// 1. List and decrypt `crypto=1` documents with `old_sync_password`.
/// 2. Create DEK via `PUT /me/sync-key mode=create(expect_dek_version=0)`
///    BEFORE any `crypto=2` upload (handling `409 sync_key_conflict` by
///    discarding local DEK and unwrapping winner's `sync_key`).
/// 3. Upload `crypto=2` documents (`X-Doc-Crypto: 2`, `X-Base-Version` = latest v1).
/// 4. Delete residual v1 versions.
#[allow(clippy::too_many_arguments)]
fn migrate_legacy_blocking(
    service: &SharedAccountService,
    token: &str,
    username: &str,
    sync_salt: &str,
    existing_key: &ServerSyncKey,
    existing_dek: Option<Dek>,
    dek_cache: &SharedDekCache,
    old_sync_password: &str,
    login_password: &str,
    local_settings: Option<Vec<u8>>,
    local_hosts: Vec<u8>,
) -> Result<MigrationOutcome, AccountError> {
    if sync_salt.is_empty() {
        return Err(AccountError::BadRequest("missing sync salt".into()));
    }
    let legacy_key = cloud_sync::derive_key(old_sync_password, sync_salt)
        .map_err(|error| AccountError::Server(error.to_string()))?;

    let listed = service.list_documents(token)?;
    let v1_docs: Vec<_> = listed.iter().filter(|doc| doc.crypto == 1).collect();

    // Step 1: Download and decrypt the latest v1 document for each kind.
    let mut latest_v1_settings: Option<(i64, Vec<u8>)> = None;
    let mut latest_v1_hosts: Option<(i64, Vec<u8>)> = None;
    for kind in [SyncKind::Settings, SyncKind::Hosts] {
        if let Some(latest) = v1_docs
            .iter()
            .filter(|doc| doc.kind == kind)
            .max_by_key(|doc| doc.version)
        {
            let downloaded = service.download_document(token, kind, latest.version)?;
            let plain = cloud_sync::open_document(
                downloaded.crypto,
                kind,
                None,
                Some(&legacy_key),
                &downloaded.bytes,
            )
            .map_err(|_| AccountError::Credentials("wrong legacy sync password".into()))?;
            match kind {
                SyncKind::Settings => latest_v1_settings = Some((latest.version, plain)),
                SyncKind::Hosts => latest_v1_hosts = Some((latest.version, plain)),
            }
        }
    }

    // Step 2 & 3: Claim `sync_key` via `mode=create(expect_dek_version=0)` BEFORE uploading `crypto=2`.
    let (server_key, dek, issued_recovery) = match (existing_key, existing_dek) {
        (ServerSyncKey::Set(sk), Some(dek)) => (sk.clone(), dek, None),
        (ServerSyncKey::Set(sk), None) => {
            match cloud_sync::derive_key(login_password, &sk.salt)
                .and_then(|kek| cloud_sync::unwrap_dek(&kek, &sk.ciphertext))
            {
                Ok(dek) => (sk.clone(), dek, None),
                Err(_) => {
                    let _ = service.report_sync_state(token, "needs_rewrap");
                    return Ok(MigrationOutcome {
                        server_key: sk.clone(),
                        dek: None,
                        issued_recovery: None,
                        needs_rewrap: true,
                        settings_version: None,
                        hosts_version: None,
                    });
                }
            }
        }
        _ => {
            // 先在服务端验一次口令，再拿它封装新 DEK（见 `verify_login_password`）。
            verify_login_password(service, username, login_password)?;
            let (fresh_dek, recovery_code, upload) = build_fresh_sync_key(login_password)?;
            let req = SyncKeyRequest::Create {
                expect_dek_version: 0,
                sync_key: upload,
            };
            match service.put_sync_key(token, &req) {
                Ok(sk) => (sk, fresh_dek, Some(recovery_code.formatted())),
                Err(AccountError::SyncKeyConflict(winner)) => {
                    // Concurrent migration loser: discard local DEK and unwrap winner's sync_key.
                    let Some(winner_key) = *winner else {
                        return Err(AccountError::SyncKeyConflict(Box::new(None)));
                    };
                    match cloud_sync::derive_key(login_password, &winner_key.salt)
                        .and_then(|kek| cloud_sync::unwrap_dek(&kek, &winner_key.ciphertext))
                    {
                        Ok(winner_dek) => (winner_key, winner_dek, None),
                        Err(_) => {
                            let _ = service.report_sync_state(token, "needs_rewrap");
                            return Ok(MigrationOutcome {
                                server_key: winner_key,
                                dek: None,
                                issued_recovery: None,
                                needs_rewrap: true,
                                settings_version: None,
                                hosts_version: None,
                            });
                        }
                    }
                }
                Err(error) => return Err(error),
            }
        }
    };

    let encoded = dek.to_base64();
    let _ = dek_cache.set(username, encoded.as_str());

    // Step 4: Upload `crypto=2` documents AFTER `sync_key` is claimed.
    let mut settings_version = None;
    if let Some((base_v, plain)) =
        latest_v1_settings.or_else(|| local_settings.map(|bytes| (0, bytes)))
    {
        let base = (base_v > 0).then_some(base_v);
        let sealed = cloud_sync::seal_with_dek(&dek, SyncKind::Settings, &plain)
            .map_err(|error| AccountError::Server(error.to_string()))?;
        let digest = cloud_sync::sha256_hex(&sealed);
        let reply = service
            .upload_document(token, SyncKind::Settings, sealed, &digest, base, 2)
            .map_err(|error| match error {
                UploadError::Other(err) => err,
                UploadError::Conflict { .. } => AccountError::Conflict(String::new()),
                UploadError::Quota(_) => AccountError::TooLarge(String::new()),
            })?;
        settings_version = Some(reply.version);
    }

    let (hosts_base_v, hosts_plain) = latest_v1_hosts.unwrap_or((0, local_hosts));
    let hosts_base = (hosts_base_v > 0).then_some(hosts_base_v);
    let sealed_hosts = cloud_sync::seal_with_dek(&dek, SyncKind::Hosts, &hosts_plain)
        .map_err(|error| AccountError::Server(error.to_string()))?;
    let hosts_digest = cloud_sync::sha256_hex(&sealed_hosts);
    let hosts_reply = service
        .upload_document(
            token,
            SyncKind::Hosts,
            sealed_hosts,
            &hosts_digest,
            hosts_base,
            2,
        )
        .map_err(|error| match error {
            UploadError::Other(err) => err,
            UploadError::Conflict { .. } => AccountError::Conflict(String::new()),
            UploadError::Quota(_) => AccountError::TooLarge(String::new()),
        })?;
    let hosts_version = Some(hosts_reply.version);

    // Step 5: Delete residual v1 versions.
    for doc in v1_docs {
        let _ = service.delete_document_version(token, doc.kind, doc.version);
    }

    Ok(MigrationOutcome {
        server_key,
        dek: Some(dek),
        issued_recovery,
        needs_rewrap: false,
        settings_version,
        hosts_version,
    })
}

/// The key a rebuild wrote with: what the server now holds, the DEK this
/// computer keeps, the one-time recovery code to show, and whether the cloud
/// copies were already dropped on the way here.
struct SettledKey {
    server_key: SyncKey,
    dek: Dek,
    issued_recovery: Option<Zeroizing<String>>,
    cloud_cleared: bool,
}

/// `mode=create` with a password the server has already verified. A
/// concurrent `409` means another device claimed the key first: open its wrap
/// with that same password instead of fighting over it.
fn create_sync_key_with_password(
    service: &SharedAccountService,
    token: &str,
    password: &str,
) -> Result<SettledKey, AccountError> {
    let (dek, recovery_code, upload) = build_fresh_sync_key(password)?;
    let request = SyncKeyRequest::Create {
        expect_dek_version: 0,
        sync_key: upload,
    };
    match service.put_sync_key(token, &request) {
        Ok(server_key) => Ok(SettledKey {
            server_key,
            dek,
            issued_recovery: Some(recovery_code.formatted()),
            cloud_cleared: false,
        }),
        Err(AccountError::SyncKeyConflict(winner)) => {
            let Some(winner_key) = *winner else {
                return Err(AccountError::SyncKeyConflict(Box::new(None)));
            };
            let dek = unwrap_dek_with_password(password, &winner_key)?;
            Ok(SettledKey {
                server_key: winner_key,
                dek,
                issued_recovery: None,
                cloud_cleared: false,
            })
        }
        Err(error) => Err(error),
    }
}

/// The cloud wrap does not open: void it and start over. `mode=discard` makes
/// the server verify `password` before it deletes anything, so a typo leaves
/// the account untouched, and the key created right after is wrapped with a
/// password the server has just accepted.
fn discard_and_create_key(
    service: &SharedAccountService,
    token: &str,
    password: &str,
) -> Result<SettledKey, AccountError> {
    service.discard_sync_key(token, password)?;
    let mut settled = create_sync_key_with_password(service, token, password)?;
    settled.cloud_cleared = true;
    Ok(settled)
}

/// Blocking discard & rebuild flow (contract §5.1 & client §6):
/// 1. Settle the key this computer will write with: the one it already holds,
///    the one the cloud has and this password opens, or a fresh one.
/// 2. Clear what is being replaced: `crypto=1` documents only when the key
///    survives, every document when the key itself is being dropped.
/// 3. Upload local data as `crypto=2`.
///
/// When the cloud wrap does not open — the state 封装失配 names — the only
/// way through is `mode=discard`: the server checks the password, drops every
/// document and voids the key, then this computer builds a new one with that
/// same password. A wrong password fails there and nothing is deleted, so the
/// deletion gate is "the server accepted this password", not "we happened to
/// unwrap the old key".
#[allow(clippy::too_many_arguments)]
fn discard_and_rebuild_blocking(
    service: &SharedAccountService,
    token: &str,
    username: &str,
    existing_key: &ServerSyncKey,
    existing_dek: Option<Dek>,
    dek_cache: &SharedDekCache,
    login_password: Option<&str>,
    local_settings: Option<Vec<u8>>,
    local_hosts: Vec<u8>,
) -> Result<MigrationOutcome, AccountError> {
    // Settle the key this computer will write with.
    let settled = match (existing_key, existing_dek) {
        // 本机已经握着 DEK：密钥不动，只清掉旧版文档。
        (ServerSyncKey::Set(sk), Some(dek)) => SettledKey {
            server_key: sk.clone(),
            dek,
            issued_recovery: None,
            cloud_cleared: false,
        },
        // 云端有封装、这份口令能打开：沿用云端密钥，同样只清旧版文档。
        (ServerSyncKey::Set(sk), None) => {
            let password = login_password.ok_or(AccountError::ReauthFailed)?;
            match unwrap_dek_with_password(password, sk) {
                Ok(dek) => SettledKey {
                    server_key: sk.clone(),
                    dek,
                    issued_recovery: None,
                    cloud_cleared: false,
                },
                // 解不开：这正是「丢弃并重建」要覆盖的状态。
                Err(_) => discard_and_create_key(service, token, password)?,
            }
        }
        // 云端还没有密钥：没有可丢的，验过口令后新建。
        _ => {
            let password = login_password.ok_or(AccountError::ReauthFailed)?;
            verify_login_password(service, username, password)?;
            create_sync_key_with_password(service, token, password)?
        }
    };
    let SettledKey {
        server_key,
        dek,
        issued_recovery,
        cloud_cleared,
    } = settled;

    if !cloud_cleared {
        service.clear_legacy_documents(token)?;
    }

    cache_dek(dek_cache, username, &dek);

    let mut settings_version = None;
    if let Some(settings) = local_settings {
        let sealed = cloud_sync::seal_with_dek(&dek, SyncKind::Settings, &settings)
            .map_err(|error| AccountError::Server(error.to_string()))?;
        let digest = cloud_sync::sha256_hex(&sealed);
        let reply = service
            .upload_document(token, SyncKind::Settings, sealed, &digest, None, 2)
            .map_err(|error| match error {
                UploadError::Other(err) => err,
                UploadError::Conflict { .. } => AccountError::Conflict(String::new()),
                UploadError::Quota(_) => AccountError::TooLarge(String::new()),
            })?;
        settings_version = Some(reply.version);
    }

    let sealed_hosts = cloud_sync::seal_with_dek(&dek, SyncKind::Hosts, &local_hosts)
        .map_err(|error| AccountError::Server(error.to_string()))?;
    let hosts_digest = cloud_sync::sha256_hex(&sealed_hosts);
    let hosts_reply = service
        .upload_document(token, SyncKind::Hosts, sealed_hosts, &hosts_digest, None, 2)
        .map_err(|error| match error {
            UploadError::Other(err) => err,
            UploadError::Conflict { .. } => AccountError::Conflict(String::new()),
            UploadError::Quota(_) => AccountError::TooLarge(String::new()),
        })?;

    Ok(MigrationOutcome {
        server_key,
        dek: Some(dek),
        issued_recovery,
        needs_rewrap: false,
        settings_version,
        hosts_version: Some(hosts_reply.version),
    })
}

/// The API's picture rule, checked before anything leaves the computer:
/// PNG, JPEG or WebP, at most 2 MiB. The crop dialog always writes a small
/// PNG; this guards the paths that do not go through it.
fn check_avatar(picture: &[u8]) -> Result<(), String> {
    if picture.len() > MAX_AVATAR_BYTES {
        return Err(t!("account.avatar.too_large").to_string());
    }
    match image::guess_format(picture) {
        Ok(image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP) => Ok(()),
        _ => Err(t!("account.avatar.unsupported_format").to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::{CloudDecision, CloudSide};

    fn side(version: i64, opened: bool) -> CloudSide {
        CloudSide {
            version,
            plaintext: opened.then(|| b"{}".to_vec()),
        }
    }

    #[test]
    fn a_copy_that_did_not_open_is_not_recorded_as_applied() {
        let decision = CloudDecision {
            settings: Some(side(7, false)),
            hosts: Some(side(9, true)),
            local_settings: Some(b"{}".to_vec()),
            local_hosts: b"{}".to_vec(),
            local_empty: false,
        };
        assert!(decision.unreadable());
        // The settings copy was never put on this computer, so its version
        // must stay behind: the next sync has to offer it again instead of
        // believing it was already taken.
        assert_eq!(decision.applied_settings_version(), None);
        // The hosts copy did arrive.
        assert_eq!(decision.applied_hosts_version(), Some(9));
        // Overwriting the cloud still replaces the version it knows of.
        assert_eq!(decision.settings_base(), Some(7));
        assert_eq!(decision.hosts_base(), Some(9));
    }

    #[test]
    fn migration_claims_sync_key_before_uploading_v2_and_cleans_v1() {
        use std::sync::{Arc, Mutex};

        use super::super::cloud_sync;
        use super::super::service::{
            AccountError, AccountService, AuthReply, CodeSent, DocumentReply, DownloadedDocument,
            ListedDocument, MeReply, RegisterReply, ServerSyncKey, SharedAccountService, SyncKey,
            SyncKeyRequest, SyncKeyUpload, SyncKind, UploadError,
        };
        use crate::secrets::InMemoryDekCache;

        let legacy_salt = cloud_sync::generate_salt();
        let legacy_key = cloud_sync::derive_key("old-sync-pw", &legacy_salt).unwrap();
        let v1_hosts_ct = cloud_sync::seal(&legacy_key, br#"{"hosts":[]}"#).unwrap();

        #[derive(Default)]
        struct Log {
            events: Vec<String>,
            deleted: Vec<(SyncKind, i64)>,
        }

        struct FakeService {
            v1_hosts_ct: Vec<u8>,
            log: Mutex<Log>,
        }

        impl AccountService for FakeService {
            fn login(&self, _: &str, _: &str) -> Result<AuthReply, AccountError> {
                // 迁移在建密钥前先借登录校验口令。
                Ok(AuthReply {
                    token: zeroize::Zeroizing::new("verify-token".into()),
                    expires_at: String::new(),
                    user: MeReply::default(),
                })
            }
            fn register(
                &self,
                _: &str,
                _: &str,
                _: Option<&str>,
                _: Option<&str>,
                _: Option<&str>,
                _: Option<&SyncKeyUpload>,
            ) -> Result<RegisterReply, AccountError> {
                unimplemented!()
            }
            fn request_email_code(
                &self,
                _: &str,
                _: Option<&str>,
            ) -> Result<CodeSent, AccountError> {
                unimplemented!()
            }
            fn request_password_code(&self, _: &str) -> Result<CodeSent, AccountError> {
                unimplemented!()
            }
            fn reset_password(
                &self,
                _: &str,
                _: &str,
                _: &str,
                _: Option<&SyncKeyUpload>,
                _: bool,
            ) -> Result<(), AccountError> {
                unimplemented!()
            }
            fn logout(&self, _: &str) -> Result<(), AccountError> {
                Ok(())
            }
            fn me(&self, _: &str) -> Result<MeReply, AccountError> {
                unimplemented!()
            }
            fn list_documents(&self, _: &str) -> Result<Vec<ListedDocument>, AccountError> {
                self.log.lock().unwrap().events.push("list".into());
                Ok(vec![ListedDocument {
                    kind: SyncKind::Hosts,
                    version: 3,
                    size: self.v1_hosts_ct.len() as u64,
                    sha256: "sha".into(),
                    crypto: 1,
                    created_at: "2026-11-27T09:00:00Z".into(),
                }])
            }
            fn put_sync_key(&self, _: &str, req: &SyncKeyRequest) -> Result<SyncKey, AccountError> {
                self.log.lock().unwrap().events.push("put_sync_key".into());
                match req {
                    SyncKeyRequest::Create {
                        expect_dek_version: 0,
                        sync_key,
                    } => Ok(SyncKey {
                        version: 1,
                        ciphertext: sync_key.ciphertext.clone(),
                        salt: sync_key.salt.clone(),
                        recovery: sync_key.recovery.clone(),
                        set_at: "2026-11-27T10:00:00Z".into(),
                    }),
                    _ => panic!("expected create with expect_dek_version=0"),
                }
            }
            fn upload_document(
                &self,
                _: &str,
                kind: SyncKind,
                _: Vec<u8>,
                _: &str,
                base_version: Option<i64>,
                crypto: u8,
            ) -> Result<DocumentReply, UploadError> {
                assert_eq!(crypto, 2, "migration must only upload crypto=2");
                assert_eq!(
                    base_version,
                    Some(3),
                    "base version must point to latest v1"
                );
                self.log
                    .lock()
                    .unwrap()
                    .events
                    .push(format!("upload:{}:c{crypto}", kind.as_str()));
                Ok(DocumentReply {
                    version: 4,
                    size: 10,
                    sha256: "s2".into(),
                    created_at: "2026-11-27T10:01:00Z".into(),
                    crypto: Some(2),
                })
            }
            fn download_document(
                &self,
                _: &str,
                _: SyncKind,
                _: i64,
            ) -> Result<DownloadedDocument, AccountError> {
                self.log.lock().unwrap().events.push("download_v1".into());
                Ok(DownloadedDocument {
                    bytes: self.v1_hosts_ct.clone(),
                    crypto: 1,
                })
            }
            fn delete_document_version(
                &self,
                _: &str,
                kind: SyncKind,
                version: i64,
            ) -> Result<(), AccountError> {
                let mut log = self.log.lock().unwrap();
                log.events
                    .push(format!("delete:{}:v{version}", kind.as_str()));
                log.deleted.push((kind, version));
                Ok(())
            }
        }

        let fake = Arc::new(FakeService {
            v1_hosts_ct,
            log: Mutex::new(Log::default()),
        });
        let service: SharedAccountService = fake.clone();
        let cache: crate::secrets::SharedDekCache = Arc::new(InMemoryDekCache::default());

        let outcome = super::migrate_legacy_blocking(
            &service,
            "tok",
            "alice",
            &legacy_salt,
            &ServerSyncKey::Unset,
            None,
            &cache,
            "old-sync-pw",
            "LoginPass123!",
            None,
            br#"{"hosts":[]}"#.to_vec(),
        )
        .unwrap();

        assert!(!outcome.needs_rewrap);
        assert!(outcome.dek.is_some());
        assert!(outcome.issued_recovery.is_some());
        assert_eq!(outcome.hosts_version, Some(4));

        let log = fake.log.lock().unwrap();
        assert_eq!(
            log.events,
            vec![
                "list",
                "download_v1",
                "put_sync_key",
                "upload:hosts:c2",
                "delete:hosts:v3"
            ]
        );
        assert_eq!(log.deleted, vec![(SyncKind::Hosts, 3)]);
    }

    #[test]
    fn concurrent_migration_loser_adopts_winner_dek_and_uploads_v2() {
        use std::sync::{Arc, Mutex};

        use super::super::cloud_sync::{self, Dek};
        use super::super::service::{
            AccountError, AccountService, AuthReply, CodeSent, DocumentReply, DownloadedDocument,
            ListedDocument, MeReply, RecoveryKeyData, RegisterReply, ServerSyncKey,
            SharedAccountService, SyncKey, SyncKeyRequest, SyncKeyUpload, SyncKind, UploadError,
        };
        use crate::secrets::InMemoryDekCache;

        let legacy_salt = cloud_sync::generate_salt();
        let legacy_key = cloud_sync::derive_key("old-sync-pw", &legacy_salt).unwrap();
        let v1_hosts_ct = cloud_sync::seal(&legacy_key, br#"{"hosts":[]}"#).unwrap();

        // Winner device already created a DEK with the same login password.
        let winner_dek = Dek::generate();
        let winner_salt = cloud_sync::generate_salt();
        let winner_kek = cloud_sync::derive_key("LoginPass123!", &winner_salt).unwrap();
        let winner_ct = cloud_sync::wrap_dek(&winner_kek, &winner_dek).unwrap();
        let winner_sync_key = SyncKey {
            version: 1,
            ciphertext: winner_ct,
            salt: winner_salt,
            recovery: Some(RecoveryKeyData {
                ciphertext: "r-ct".into(),
                salt: "r-salt".into(),
            }),
            set_at: "2026-11-27T10:00:00Z".into(),
        };

        struct ConflictService {
            v1_hosts_ct: Vec<u8>,
            winner_sync_key: SyncKey,
            uploaded_body: Mutex<Option<Vec<u8>>>,
        }

        impl AccountService for ConflictService {
            fn login(&self, _: &str, _: &str) -> Result<AuthReply, AccountError> {
                // 迁移在建密钥前先借登录校验口令。
                Ok(AuthReply {
                    token: zeroize::Zeroizing::new("verify-token".into()),
                    expires_at: String::new(),
                    user: MeReply::default(),
                })
            }
            fn register(
                &self,
                _: &str,
                _: &str,
                _: Option<&str>,
                _: Option<&str>,
                _: Option<&str>,
                _: Option<&SyncKeyUpload>,
            ) -> Result<RegisterReply, AccountError> {
                unimplemented!()
            }
            fn request_email_code(
                &self,
                _: &str,
                _: Option<&str>,
            ) -> Result<CodeSent, AccountError> {
                unimplemented!()
            }
            fn request_password_code(&self, _: &str) -> Result<CodeSent, AccountError> {
                unimplemented!()
            }
            fn reset_password(
                &self,
                _: &str,
                _: &str,
                _: &str,
                _: Option<&SyncKeyUpload>,
                _: bool,
            ) -> Result<(), AccountError> {
                unimplemented!()
            }
            fn logout(&self, _: &str) -> Result<(), AccountError> {
                Ok(())
            }
            fn me(&self, _: &str) -> Result<MeReply, AccountError> {
                unimplemented!()
            }
            fn list_documents(&self, _: &str) -> Result<Vec<ListedDocument>, AccountError> {
                Ok(vec![ListedDocument {
                    kind: SyncKind::Hosts,
                    version: 1,
                    size: self.v1_hosts_ct.len() as u64,
                    sha256: "s1".into(),
                    crypto: 1,
                    created_at: "2026-11-27T09:00:00Z".into(),
                }])
            }
            fn put_sync_key(&self, _: &str, _: &SyncKeyRequest) -> Result<SyncKey, AccountError> {
                Err(AccountError::SyncKeyConflict(Box::new(Some(
                    self.winner_sync_key.clone(),
                ))))
            }
            fn upload_document(
                &self,
                _: &str,
                _: SyncKind,
                body: Vec<u8>,
                _: &str,
                _: Option<i64>,
                crypto: u8,
            ) -> Result<DocumentReply, UploadError> {
                assert_eq!(crypto, 2);
                *self.uploaded_body.lock().unwrap() = Some(body);
                Ok(DocumentReply {
                    version: 2,
                    size: 10,
                    sha256: "s2".into(),
                    created_at: "2026-11-27T10:01:00Z".into(),
                    crypto: Some(2),
                })
            }
            fn download_document(
                &self,
                _: &str,
                _: SyncKind,
                _: i64,
            ) -> Result<DownloadedDocument, AccountError> {
                Ok(DownloadedDocument {
                    bytes: self.v1_hosts_ct.clone(),
                    crypto: 1,
                })
            }
            fn delete_document_version(
                &self,
                _: &str,
                _: SyncKind,
                _: i64,
            ) -> Result<(), AccountError> {
                Ok(())
            }
        }

        let fake = Arc::new(ConflictService {
            v1_hosts_ct,
            winner_sync_key,
            uploaded_body: Mutex::new(None),
        });
        let service: SharedAccountService = fake.clone();
        let cache: crate::secrets::SharedDekCache = Arc::new(InMemoryDekCache::default());

        let outcome = super::migrate_legacy_blocking(
            &service,
            "tok",
            "alice",
            &legacy_salt,
            &ServerSyncKey::Unset,
            None,
            &cache,
            "old-sync-pw",
            "LoginPass123!",
            None,
            br#"{"hosts":[]}"#.to_vec(),
        )
        .unwrap();

        assert!(!outcome.needs_rewrap);
        // Loser must discard its local DEK and adopt the winner's DEK.
        assert!(outcome.dek.as_ref().unwrap() == &winner_dek);
        assert!(outcome.issued_recovery.is_none());
        let uploaded = fake.uploaded_body.lock().unwrap().clone().unwrap();
        let decrypted = cloud_sync::open_with_dek(&winner_dek, SyncKind::Hosts, &uploaded).unwrap();
        assert_eq!(decrypted, br#"{"hosts":[]}"#);
    }

    #[test]
    fn discarding_a_wrap_the_password_does_not_open_deletes_nothing() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use super::super::cloud_sync::{self, Dek};
        use super::super::service::{
            AccountError, AccountService, AuthReply, CodeSent, DocumentReply, DownloadedDocument,
            ListedDocument, MeReply, RegisterReply, ServerSyncKey, SharedAccountService, SyncKey,
            SyncKeyRequest, SyncKeyUpload, SyncKind, UploadError,
        };
        use crate::secrets::InMemoryDekCache;

        // 云端那份是用账号改密码之前的旧口令封的：账号设置里显示为「封装失配」。
        let dek = Dek::generate();
        let salt = cloud_sync::generate_salt();
        let old_kek = cloud_sync::derive_key("OldPassword#2025", &salt).unwrap();
        let key = SyncKey {
            version: 1,
            ciphertext: cloud_sync::wrap_dek(&old_kek, &dek).unwrap(),
            salt,
            recovery: None,
            set_at: "2026-12-31T00:00:00Z".into(),
        };

        #[derive(Default)]
        struct Rejecting {
            discarded: AtomicUsize,
        }

        impl AccountService for Rejecting {
            fn login(&self, _: &str, _: &str) -> Result<AuthReply, AccountError> {
                unimplemented!()
            }
            fn register(
                &self,
                _: &str,
                _: &str,
                _: Option<&str>,
                _: Option<&str>,
                _: Option<&str>,
                _: Option<&SyncKeyUpload>,
            ) -> Result<RegisterReply, AccountError> {
                unimplemented!()
            }
            fn request_email_code(
                &self,
                _: &str,
                _: Option<&str>,
            ) -> Result<CodeSent, AccountError> {
                unimplemented!()
            }
            fn request_password_code(&self, _: &str) -> Result<CodeSent, AccountError> {
                unimplemented!()
            }
            fn reset_password(
                &self,
                _: &str,
                _: &str,
                _: &str,
                _: Option<&SyncKeyUpload>,
                _: bool,
            ) -> Result<(), AccountError> {
                unimplemented!()
            }
            fn me(&self, _: &str) -> Result<MeReply, AccountError> {
                unimplemented!()
            }
            fn logout(&self, _: &str) -> Result<(), AccountError> {
                Ok(())
            }
            fn list_documents(&self, _: &str) -> Result<Vec<ListedDocument>, AccountError> {
                Ok(Vec::new())
            }
            fn put_sync_key(&self, _: &str, _: &SyncKeyRequest) -> Result<SyncKey, AccountError> {
                unimplemented!()
            }
            fn discard_sync_key(&self, _: &str, _: &str) -> Result<(), AccountError> {
                self.discarded.fetch_add(1, Ordering::SeqCst);
                // 服务端先复核口令：这里模拟用户输错了登录密码。
                Err(AccountError::ReauthFailed)
            }
            fn upload_document(
                &self,
                _: &str,
                _: SyncKind,
                _: Vec<u8>,
                _: &str,
                _: Option<i64>,
                _: u8,
            ) -> Result<DocumentReply, UploadError> {
                unimplemented!()
            }
            fn download_document(
                &self,
                _: &str,
                _: SyncKind,
                _: i64,
            ) -> Result<DownloadedDocument, AccountError> {
                unimplemented!()
            }
            fn clear_legacy_documents(&self, _: &str) -> Result<(), AccountError> {
                unimplemented!()
            }
        }

        let fake = Arc::new(Rejecting::default());
        let service: SharedAccountService = fake.clone();
        let cache: crate::secrets::SharedDekCache = Arc::new(InMemoryDekCache::default());

        let result = super::discard_and_rebuild_blocking(
            &service,
            "tok",
            "alice",
            &ServerSyncKey::Set(key),
            None,
            &cache,
            Some("WrongPassword#2026"),
            None,
            br#"{"hosts":[]}"#.to_vec(),
        );

        // 服务端拒了这份口令，就没到下结论的时候：一个字节都没删。
        assert!(matches!(result, Err(AccountError::ReauthFailed)));
        assert_eq!(fake.discarded.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn binding_a_new_key_needs_the_login_password_the_server_accepts() {
        use std::sync::Arc;

        use super::super::service::{
            AccountError, AccountService, AuthReply, CodeSent, DocumentReply, DownloadedDocument,
            ListedDocument, MeReply, RegisterReply, ServerSyncKey, SharedAccountService, SyncKey,
            SyncKeyRequest, SyncKeyUpload, SyncKind, UploadError,
        };
        use crate::secrets::InMemoryDekCache;

        struct RejectingLogin;

        impl AccountService for RejectingLogin {
            fn login(&self, _: &str, password: &str) -> Result<AuthReply, AccountError> {
                // 服务端说这串不是登录口令。
                Err(AccountError::Credentials(format!(
                    "rejected {password} as the login password"
                )))
            }
            fn register(
                &self,
                _: &str,
                _: &str,
                _: Option<&str>,
                _: Option<&str>,
                _: Option<&str>,
                _: Option<&SyncKeyUpload>,
            ) -> Result<RegisterReply, AccountError> {
                unimplemented!()
            }
            fn request_email_code(
                &self,
                _: &str,
                _: Option<&str>,
            ) -> Result<CodeSent, AccountError> {
                unimplemented!()
            }
            fn request_password_code(&self, _: &str) -> Result<CodeSent, AccountError> {
                unimplemented!()
            }
            fn reset_password(
                &self,
                _: &str,
                _: &str,
                _: &str,
                _: Option<&SyncKeyUpload>,
                _: bool,
            ) -> Result<(), AccountError> {
                unimplemented!()
            }
            fn me(&self, _: &str) -> Result<MeReply, AccountError> {
                unimplemented!()
            }
            fn logout(&self, _: &str) -> Result<(), AccountError> {
                Ok(())
            }
            fn list_documents(&self, _: &str) -> Result<Vec<ListedDocument>, AccountError> {
                unimplemented!()
            }
            // 口令没过关，任何封装都不该发出去。
            fn put_sync_key(&self, _: &str, _: &SyncKeyRequest) -> Result<SyncKey, AccountError> {
                unimplemented!()
            }
            fn upload_document(
                &self,
                _: &str,
                _: SyncKind,
                _: Vec<u8>,
                _: &str,
                _: Option<i64>,
                _: u8,
            ) -> Result<DocumentReply, UploadError> {
                unimplemented!()
            }
            fn download_document(
                &self,
                _: &str,
                _: SyncKind,
                _: i64,
            ) -> Result<DownloadedDocument, AccountError> {
                unimplemented!()
            }
            fn clear_legacy_documents(&self, _: &str) -> Result<(), AccountError> {
                unimplemented!()
            }
        }

        let service: SharedAccountService = Arc::new(RejectingLogin);
        let cache: crate::secrets::SharedDekCache = Arc::new(InMemoryDekCache::default());

        let result = super::discard_and_rebuild_blocking(
            &service,
            "tok",
            "alice",
            &ServerSyncKey::Unset,
            None,
            &cache,
            Some("TypoPassword#2026"),
            None,
            br#"{"hosts":[]}"#.to_vec(),
        );

        // 用户把口令打错了：报口令不对，别把 DEK 封在这一串上。
        assert!(matches!(result, Err(AccountError::Credentials(_))));
    }

    #[test]
    fn discarding_an_unopenable_wrap_voids_the_key_and_rebuilds_with_the_verified_password() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use super::super::cloud_sync::{self, Dek};
        use super::super::service::{
            AccountError, AccountService, AuthReply, CodeSent, DocumentReply, DownloadedDocument,
            ListedDocument, MeReply, RegisterReply, ServerSyncKey, SharedAccountService, SyncKey,
            SyncKeyRequest, SyncKeyUpload, SyncKind, UploadError,
        };
        use crate::secrets::InMemoryDekCache;

        let dek = Dek::generate();
        let salt = cloud_sync::generate_salt();
        let old_kek = cloud_sync::derive_key("OldPassword#2025", &salt).unwrap();
        let key = SyncKey {
            version: 1,
            ciphertext: cloud_sync::wrap_dek(&old_kek, &dek).unwrap(),
            salt,
            recovery: None,
            set_at: "2026-12-31T00:00:00Z".into(),
        };

        #[derive(Default)]
        struct Recording {
            discarded: AtomicUsize,
            created: AtomicUsize,
            uploaded: AtomicUsize,
        }

        impl AccountService for Recording {
            fn login(&self, _: &str, _: &str) -> Result<AuthReply, AccountError> {
                unimplemented!()
            }
            fn register(
                &self,
                _: &str,
                _: &str,
                _: Option<&str>,
                _: Option<&str>,
                _: Option<&str>,
                _: Option<&SyncKeyUpload>,
            ) -> Result<RegisterReply, AccountError> {
                unimplemented!()
            }
            fn request_email_code(
                &self,
                _: &str,
                _: Option<&str>,
            ) -> Result<CodeSent, AccountError> {
                unimplemented!()
            }
            fn request_password_code(&self, _: &str) -> Result<CodeSent, AccountError> {
                unimplemented!()
            }
            fn reset_password(
                &self,
                _: &str,
                _: &str,
                _: &str,
                _: Option<&SyncKeyUpload>,
                _: bool,
            ) -> Result<(), AccountError> {
                unimplemented!()
            }
            fn me(&self, _: &str) -> Result<MeReply, AccountError> {
                unimplemented!()
            }
            fn logout(&self, _: &str) -> Result<(), AccountError> {
                Ok(())
            }
            fn list_documents(&self, _: &str) -> Result<Vec<ListedDocument>, AccountError> {
                Ok(Vec::new())
            }
            fn put_sync_key(&self, _: &str, req: &SyncKeyRequest) -> Result<SyncKey, AccountError> {
                match req {
                    SyncKeyRequest::Create {
                        expect_dek_version: 0,
                        sync_key,
                    } => {
                        self.created.fetch_add(1, Ordering::SeqCst);
                        Ok(SyncKey {
                            version: 1,
                            ciphertext: sync_key.ciphertext.clone(),
                            salt: sync_key.salt.clone(),
                            recovery: sync_key.recovery.clone(),
                            set_at: "2026-12-31T01:00:00Z".into(),
                        })
                    }
                    _ => panic!("discard & rebuild must claim the key with mode=create"),
                }
            }
            fn discard_sync_key(&self, _: &str, _: &str) -> Result<(), AccountError> {
                self.discarded.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
            fn upload_document(
                &self,
                _: &str,
                _: SyncKind,
                body: Vec<u8>,
                sha256: &str,
                _: Option<i64>,
                crypto: u8,
            ) -> Result<DocumentReply, UploadError> {
                assert_eq!(crypto, 2, "rebuild must only upload crypto=2");
                self.uploaded.fetch_add(1, Ordering::SeqCst);
                Ok(DocumentReply {
                    version: 1,
                    size: body.len() as u64,
                    sha256: sha256.to_string(),
                    created_at: "2026-12-31T01:01:00Z".into(),
                    crypto: Some(2),
                })
            }
            fn download_document(
                &self,
                _: &str,
                _: SyncKind,
                _: i64,
            ) -> Result<DownloadedDocument, AccountError> {
                unimplemented!()
            }
            // `mode=discard` 已经清空了云端，不该再走只删旧版文档那条路。
            fn clear_legacy_documents(&self, _: &str) -> Result<(), AccountError> {
                unimplemented!()
            }
        }

        let fake = Arc::new(Recording::default());
        let service: SharedAccountService = fake.clone();
        let cache: crate::secrets::SharedDekCache = Arc::new(InMemoryDekCache::default());

        let outcome = super::discard_and_rebuild_blocking(
            &service,
            "tok",
            "alice",
            &ServerSyncKey::Set(key),
            None,
            &cache,
            Some("NewPassword#2026"),
            None,
            br#"{"hosts":[]}"#.to_vec(),
        )
        .unwrap();

        assert_eq!(fake.discarded.load(Ordering::SeqCst), 1);
        assert_eq!(fake.created.load(Ordering::SeqCst), 1);
        assert_eq!(fake.uploaded.load(Ordering::SeqCst), 1);
        assert!(outcome.issued_recovery.is_some());
        // 新 DEK 封在刚被服务端接受的那份口令上，换台设备登录就解得开。
        let kek = cloud_sync::derive_key("NewPassword#2026", &outcome.server_key.salt).unwrap();
        let reopened = cloud_sync::unwrap_dek(&kek, &outcome.server_key.ciphertext).unwrap();
        assert!(Some(&reopened) == outcome.dek.as_ref());
    }
}
