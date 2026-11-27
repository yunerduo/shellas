//! The account as it is kept on this computer, and what the forms accept.
//!
//! The account is optional. Everything here works with no server, no
//! network and no login: the profile is a small JSON file beside the
//! database, and the login token lives in the system keychain only.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::app::data_dir;
use crate::settings::ConfigSection;

/// What a cloud sync does on its own when this computer and the cloud
/// differ, instead of asking. 每次询问 asks, with the four answers in the
/// dialog; the other two settle both documents without a dialog.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AutoSync {
    #[default]
    Ask,
    /// 本机为主: this computer's copies go over the cloud's.
    Local,
    /// 合并差异: of two changes to the same item, the later one wins.
    Merge,
}

impl AutoSync {
    /// The key `account.json` and the dropdown use; not the label.
    pub fn key(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Local => "local",
            Self::Merge => "merge",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "ask" => Some(Self::Ask),
            "local" => Some(Self::Local),
            "merge" => Some(Self::Merge),
            _ => None,
        }
    }

    /// Every policy, in the order the dropdown lists them.
    pub const ALL: [Self; 3] = [Self::Ask, Self::Local, Self::Merge];
}

/// The account's public state, as `account.json` keeps it. It never holds
/// the login token or the sync password.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountProfile {
    pub username: String,
    pub email: String,
    pub nickname: String,
    /// Relative to the data directory, e.g. `account/avatars/<uuid>.png`.
    pub avatar: Option<String>,
    /// The server's picture, relative to the API's host. At most one profile
    /// version owns it; `avatar` above is the local copy of this upload.
    pub avatar_url: Option<String>,
    /// The profile version the fields above came from. Local edits do not
    /// raise it; only a server reply does, so a newer server profile always
    /// wins over an older local copy.
    pub profile_version: i64,
    /// Whether the mailbox avatar service may be asked for a picture. On
    /// unless the user turned it off; off means no request leaves the app.
    pub email_avatar: bool,
    /// base64url, from the server: the salt the sync key is derived with.
    pub sync_salt: String,
    pub quota_bytes: u64,
    pub used_bytes: u64,
    pub cloud_sync: bool,
    /// What a sync settles on its own when the two sides differ.
    pub auto_sync: AutoSync,
    /// Whether 软件配置 goes into the cloud settings document. Hosts and
    /// credentials always sync; turning this off only leaves the settings
    /// document out.
    pub cloud_config: bool,
    /// What an older build recorded from the per-group 同步内容 picker. It
    /// is still honoured when present, but current builds no longer write
    /// it: the settings document carries the default selection.
    pub cloud_sections: Option<Vec<ConfigSection>>,
    /// Whether the cloud sync password is kept in the keychain. Off by
    /// default: it stays in memory for the session only.
    pub remember_sync_password: bool,
    pub settings_version: Option<i64>,
    pub hosts_version: Option<i64>,
    pub last_sync_at: Option<String>,
    /// The account's password changed, and with it the key the cloud copies
    /// were sealed with. Nothing in the cloud can be opened until this
    /// computer uploads again; see `finish_password_change`.
    pub sync_stale: bool,
}

impl Default for AccountProfile {
    fn default() -> Self {
        Self {
            username: String::new(),
            email: String::new(),
            nickname: String::new(),
            avatar: None,
            avatar_url: None,
            profile_version: 0,
            // A fresh profile takes the mailbox picture: the setting exists
            // to turn it off, not to turn it on.
            email_avatar: true,
            sync_salt: String::new(),
            quota_bytes: 0,
            used_bytes: 0,
            cloud_sync: false,
            // Asking is the safe default: nothing is overwritten without a
            // word the first time.
            auto_sync: AutoSync::default(),
            cloud_config: true,
            cloud_sections: None,
            remember_sync_password: false,
            settings_version: None,
            hosts_version: None,
            last_sync_at: None,
            sync_stale: false,
        }
    }
}

impl AccountProfile {
    /// What the AI assistant calls the user: the nickname, else the
    /// username.
    pub fn display_name(&self) -> &str {
        let nickname = self.nickname.trim();
        if nickname.is_empty() {
            &self.username
        } else {
            nickname
        }
    }

    /// The avatar file, when one was chosen and is still there.
    pub fn avatar_path(&self) -> Option<PathBuf> {
        let avatar = self.avatar.as_deref()?;
        let path = data_dir().join(avatar);
        path.is_file().then_some(path)
    }

    /// The initial on the placeholder avatar.
    pub fn initial(&self) -> String {
        self.display_name()
            .chars()
            .next()
            .map(|ch| ch.to_uppercase().to_string())
            .unwrap_or_default()
    }

    /// A missing file is a fresh start, not an error: a first launch has no
    /// account.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Self::from_json(&text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Every field is read on its own, so one field of the wrong type does
    /// not throw the rest away.
    pub fn from_json(text: &str) -> Self {
        let Ok(Value::Object(object)) = serde_json::from_str::<Value>(text) else {
            return Self::default();
        };
        let string = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let number = |key: &str| object.get(key).and_then(Value::as_u64).unwrap_or(0);
        let version = |key: &str| object.get(key).and_then(Value::as_i64);
        let optional_string = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        Self {
            username: string("username"),
            email: string("email"),
            nickname: string("nickname"),
            avatar: optional_string("avatar"),
            avatar_url: optional_string("avatar_url"),
            profile_version: object
                .get("profile_version")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            email_avatar: object
                .get("email_avatar")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            sync_salt: string("sync_salt"),
            quota_bytes: number("quota_bytes"),
            used_bytes: number("used_bytes"),
            cloud_sync: object
                .get("cloud_sync")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            auto_sync: object
                .get("auto_sync")
                .and_then(Value::as_str)
                .and_then(AutoSync::from_key)
                .unwrap_or_default(),
            cloud_config: object
                .get("cloud_config")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            cloud_sections: object
                .get("cloud_sections")
                .and_then(Value::as_array)
                .map(|keys| {
                    keys.iter()
                        .filter_map(Value::as_str)
                        .filter_map(ConfigSection::from_key)
                        .collect()
                }),
            remember_sync_password: object
                .get("remember_sync_password")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            settings_version: version("settings_version"),
            hosts_version: version("hosts_version"),
            last_sync_at: optional_string("last_sync_at"),
            sync_stale: object
                .get("sync_stale")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }

    pub fn to_json(&self) -> String {
        let mut object = Map::new();
        object.insert("username".into(), self.username.clone().into());
        object.insert("email".into(), self.email.clone().into());
        object.insert("nickname".into(), self.nickname.clone().into());
        if let Some(avatar) = &self.avatar {
            object.insert("avatar".into(), avatar.clone().into());
        }
        if let Some(avatar_url) = &self.avatar_url {
            object.insert("avatar_url".into(), avatar_url.clone().into());
        }
        object.insert("profile_version".into(), self.profile_version.into());
        object.insert("email_avatar".into(), self.email_avatar.into());
        object.insert("sync_salt".into(), self.sync_salt.clone().into());
        object.insert("quota_bytes".into(), self.quota_bytes.into());
        object.insert("used_bytes".into(), self.used_bytes.into());
        object.insert("cloud_sync".into(), self.cloud_sync.into());
        object.insert("auto_sync".into(), self.auto_sync.key().into());
        object.insert("cloud_config".into(), self.cloud_config.into());
        if let Some(sections) = &self.cloud_sections {
            object.insert(
                "cloud_sections".into(),
                Value::Array(
                    sections
                        .iter()
                        .map(|section| Value::String(section.key().to_owned()))
                        .collect(),
                ),
            );
        }
        object.insert(
            "remember_sync_password".into(),
            self.remember_sync_password.into(),
        );
        if let Some(version) = self.settings_version {
            object.insert("settings_version".into(), version.into());
        }
        if let Some(version) = self.hosts_version {
            object.insert("hosts_version".into(), version.into());
        }
        if let Some(at) = &self.last_sync_at {
            object.insert("last_sync_at".into(), at.clone().into());
        }
        object.insert("sync_stale".into(), self.sync_stale.into());
        Value::Object(object).to_string()
    }

    /// Write the file whole, through a temporary one beside it, so a crash
    /// never leaves half a profile.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, self.to_json()).map_err(|error| error.to_string())?;
        std::fs::rename(&temporary, path).map_err(|error| error.to_string())
    }
}

/// Where the account stands in a login or sign-out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AccountPhase {
    /// No account, or a token that no longer works. Every local feature is
    /// available; only the cloud features are not.
    #[default]
    SignedOut,
    /// A request is in flight.
    SigningIn,
    /// A token is held and the profile is known.
    SignedIn,
}

/// Why the account went back to signed out, for the popover to explain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountNotice {
    /// The server no longer accepts the token.
    Expired,
    /// The server could not be reached. This is not an error: an offline or
    /// intranet machine is a supported way to use ShellAs.
    Unreachable,
}

/// What the sidebar button, the popover and the account page need, as a
/// plain snapshot: render callbacks never read the store itself.
#[derive(Clone, Debug, Default)]
pub struct AccountSnapshot {
    pub phase: AccountPhase,
    pub signed_in: bool,
    pub username: String,
    pub display_name: String,
    pub email: String,
    pub nickname: String,
    pub avatar: Option<PathBuf>,
    /// Whether the picture is the user's own (uploaded or from the server)
    /// rather than the mailbox service's or the initial.
    pub custom_avatar: bool,
    pub initial: String,
    pub email_avatar: bool,
    pub cloud_sync: bool,
    /// What a sync settles on its own when this computer and the cloud
    /// differ; see [`AutoSync`].
    pub auto_sync: AutoSync,
    /// Whether 软件配置 goes into the cloud settings document.
    pub cloud_config: bool,
    /// The groups of 应用设置 the cloud settings document carries.
    pub cloud_sections: BTreeSet<ConfigSection>,
    pub remember_sync_password: bool,
    pub quota_bytes: u64,
    pub used_bytes: u64,
    pub settings_version: Option<i64>,
    pub hosts_version: Option<i64>,
    pub last_sync_at: Option<String>,
    /// The cloud copies were sealed with an older password; re-uploading is
    /// the only way back. Shown in 设置 › 账号 › 云同步.
    pub sync_stale: bool,
    pub notice: Option<AccountNotice>,
}

/// Why a username cannot be used. The server accepts 3–32 ASCII letters,
/// digits, `_` and `-`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsernameProblem {
    Empty,
    TooShort,
    TooLong,
    NotPlain,
}

/// Why a password cannot be used, on registration or on sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordProblem {
    Empty,
    TooShort,
    TooLong,
}

/// Why an e-mail address cannot be used. Empty is fine unless the flow
/// needs one, which is what `check_required_email` is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmailProblem {
    Required,
    TooLong,
    NotAddress,
}

/// Why a phone number cannot be used. Empty is fine: it is optional too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhoneProblem {
    NotMobile,
}

/// Why a verification code cannot be used. The code is always six digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeProblem {
    Empty,
    NotSixDigits,
}

pub const USERNAME_MIN: usize = 3;
pub const USERNAME_MAX: usize = 32;
pub const PASSWORD_MIN: usize = 8;
pub const PASSWORD_MAX: usize = 128;
pub const EMAIL_MAX: usize = 254;
pub const PHONE_DIGITS: usize = 11;
pub const CODE_DIGITS: usize = 6;

pub fn check_username(username: &str) -> Result<(), UsernameProblem> {
    let username = username.trim();
    let length = username.chars().count();
    if username.is_empty() {
        return Err(UsernameProblem::Empty);
    }
    if length < USERNAME_MIN {
        return Err(UsernameProblem::TooShort);
    }
    if length > USERNAME_MAX {
        return Err(UsernameProblem::TooLong);
    }
    if !username
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return Err(UsernameProblem::NotPlain);
    }
    Ok(())
}

/// Sign-in accepts any non-empty password; only registration imposes the
/// server's length rule, so an older account is never locked out here.
pub fn check_login_password(password: &str) -> Result<(), PasswordProblem> {
    if password.is_empty() {
        return Err(PasswordProblem::Empty);
    }
    Ok(())
}

pub fn check_new_password(password: &str) -> Result<(), PasswordProblem> {
    let length = password.chars().count();
    if password.is_empty() {
        return Err(PasswordProblem::Empty);
    }
    if length < PASSWORD_MIN {
        return Err(PasswordProblem::TooShort);
    }
    if length > PASSWORD_MAX {
        return Err(PasswordProblem::TooLong);
    }
    Ok(())
}

/// The e-mail is optional; a filled one has to look like an address.
pub fn check_email(email: &str) -> Result<(), EmailProblem> {
    let email = email.trim();
    if email.is_empty() {
        return Ok(());
    }
    if email.len() > EMAIL_MAX || email.chars().any(char::is_whitespace) {
        return Err(EmailProblem::NotAddress);
    }
    match email.split_once('@') {
        Some((user, domain)) => {
            if user.is_empty()
                || !domain.contains('.')
                || domain.starts_with('.')
                || domain.ends_with('.')
            {
                return Err(EmailProblem::NotAddress);
            }
            Ok(())
        }
        None => Err(EmailProblem::NotAddress),
    }
}

/// The flows that send a code — registration when the server asks for one,
/// and password reset — have nowhere to send it without an address.
pub fn check_required_email(email: &str) -> Result<(), EmailProblem> {
    if email.trim().is_empty() {
        return Err(EmailProblem::Required);
    }
    check_email(email)
}

/// A code from a message: exactly six digits. The server decides whether it
/// is the right one, still fresh, or void.
pub fn check_code(code: &str) -> Result<(), CodeProblem> {
    let code = code.trim();
    if code.is_empty() {
        return Err(CodeProblem::Empty);
    }
    if code.chars().count() == CODE_DIGITS && code.chars().all(|ch| ch.is_ascii_digit()) {
        Ok(())
    } else {
        Err(CodeProblem::NotSixDigits)
    }
}

/// A mainland China mobile number: 11 digits, starting with a 1 and a
/// carrier prefix from 3 to 9. Blank is fine, like the e-mail: the account
/// already has a username, so the phone is a contact detail, not a key.
pub fn check_phone(phone: &str) -> Result<(), PhoneProblem> {
    let phone = phone.trim();
    if phone.is_empty() {
        return Ok(());
    }
    let mut digits = phone.chars();
    let valid = phone.len() == PHONE_DIGITS
        && digits.next() == Some('1')
        && digits
            .next()
            .is_some_and(|digit| ('3'..='9').contains(&digit))
        && digits.all(|digit| digit.is_ascii_digit());
    if valid {
        Ok(())
    } else {
        Err(PhoneProblem::NotMobile)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AccountProfile, AutoSync, EmailProblem, check_code, check_email, check_login_password,
        check_new_password, check_phone, check_required_email, check_username,
    };

    #[test]
    fn a_profile_survives_a_round_trip() {
        let profile = AccountProfile {
            username: "alice".into(),
            email: "a@b.co".into(),
            nickname: "Alice".into(),
            avatar: Some("account/avatars/one.png".into()),
            avatar_url: Some("/api/v1/avatars/pic.png".into()),
            profile_version: 4,
            email_avatar: false,
            sync_salt: "c2FsdA".into(),
            quota_bytes: 1024,
            used_bytes: 12,
            cloud_sync: true,
            auto_sync: AutoSync::Merge,
            cloud_config: false,
            cloud_sections: None,
            remember_sync_password: true,
            settings_version: Some(3),
            hosts_version: None,
            last_sync_at: Some("2026-01-02T03:04:05Z".into()),
            sync_stale: true,
        };
        assert_eq!(AccountProfile::from_json(&profile.to_json()), profile);
    }

    #[test]
    fn missing_and_broken_fields_fall_back_one_by_one() {
        let profile = AccountProfile::from_json(
            r#"{"username":"alice","quota_bytes":"lots","cloud_sync":true,"settings_version":7}"#,
        );
        assert_eq!(profile.username, "alice");
        assert_eq!(profile.quota_bytes, 0);
        assert!(profile.cloud_sync);
        // No recorded policy asks first: the safe default.
        assert_eq!(profile.auto_sync, AutoSync::Ask);
        // Software settings sync unless a profile turns them off.
        assert!(profile.cloud_config);
        assert_eq!(profile.settings_version, Some(7));
        // The mailbox picture is on unless a profile says otherwise.
        assert!(profile.email_avatar);
        assert_eq!(
            AccountProfile::from_json("not json"),
            AccountProfile::default()
        );
    }

    #[test]
    fn a_missing_file_is_an_empty_profile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("account.json");
        assert_eq!(
            AccountProfile::load(&path).unwrap(),
            AccountProfile::default()
        );
    }

    #[test]
    fn usernames_match_the_server() {
        assert!(check_username("alice").is_ok());
        assert!(check_username("dev_box-2").is_ok());
        assert!(check_username("ab").is_err());
        assert!(check_username("has space").is_err());
        assert!(check_username(&"a".repeat(33)).is_err());
    }

    #[test]
    fn registration_passwords_are_longer_than_sign_in_ones() {
        assert!(check_login_password("x").is_ok());
        assert!(check_new_password("short").is_err());
        assert!(check_new_password("12345678").is_ok());
        assert!(check_new_password(&"a".repeat(129)).is_err());
    }

    #[test]
    fn an_email_is_optional_but_checked_when_filled() {
        assert!(check_email("").is_ok());
        assert!(check_email("a@b.co").is_ok());
        assert!(check_email("no-at-sign").is_err());
        assert!(check_email("a@localhost").is_err());
        assert!(check_email("a b@c.d").is_err());
    }

    #[test]
    fn the_flows_that_mail_a_code_insist_on_an_address() {
        assert_eq!(check_required_email(""), Err(EmailProblem::Required));
        assert_eq!(check_required_email("  "), Err(EmailProblem::Required));
        assert!(check_required_email("alice@example.com").is_ok());
        assert_eq!(
            check_required_email("no-at-sign"),
            Err(EmailProblem::NotAddress)
        );
    }

    #[test]
    fn a_code_is_six_digits() {
        assert!(check_code("123456").is_ok());
        assert!(check_code(" 042000 ").is_ok());
        assert!(check_code("").is_err());
        assert!(check_code("12345").is_err());
        assert!(check_code("1234567").is_err());
        assert!(check_code("12345a").is_err());
    }

    #[test]
    fn a_phone_number_is_optional_but_must_be_a_mainland_mobile() {
        assert!(check_phone("").is_ok());
        assert!(check_phone("   ").is_ok());
        assert!(check_phone("13800138000").is_ok());
        assert!(check_phone(" 19912345678 ").is_ok());
        // Ten or twelve digits, a wrong first digit, a carrier prefix that
        // does not exist, or anything that is not a digit is refused.
        assert!(check_phone("1380013800").is_err());
        assert!(check_phone("138001380001").is_err());
        assert!(check_phone("23800138000").is_err());
        assert!(check_phone("12800138000").is_err());
        assert!(check_phone("1380013800a").is_err());
        assert!(check_phone("138 0013 8000").is_err());
    }

    #[test]
    fn the_nickname_is_what_the_assistant_says() {
        let signed_out = AccountProfile::default();
        assert_eq!(signed_out.display_name(), "");
        assert_eq!(signed_out.initial(), "");

        let named = AccountProfile {
            username: "ada".into(),
            nickname: "Ada Lovelace".into(),
            ..AccountProfile::default()
        };
        assert_eq!(named.display_name(), "Ada Lovelace");
        assert_eq!(named.initial(), "A");

        // A blank nickname falls back to the username.
        let unnamed = AccountProfile {
            username: "grace".into(),
            nickname: "   ".into(),
            ..AccountProfile::default()
        };
        assert_eq!(unnamed.display_name(), "grace");
    }
}
