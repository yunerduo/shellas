//! The words for the account's problems: form checks, the server's answers
//! and the reasons an account went back to signed out. The core and the
//! HTTP layer give types; this is the only place that names them.

use gpui_kit::SharedString;

use super::cloud_sync::RecoveryCodeProblem;
use super::model::{
    AccountNotice, AutoSync, CodeProblem, EmailProblem, PasswordProblem, PhoneProblem,
    UsernameProblem,
};
use super::service::{AccountError, UploadError};
use super::store::RecoveryUnlockError;
use crate::i18n::t;

/// 每次询问 / 本机为主 / 合并差异, as the dropdown lists them.
pub fn auto_sync_label(policy: AutoSync) -> SharedString {
    match policy {
        AutoSync::Ask => t!("settings.account.auto_sync.ask"),
        AutoSync::Local => t!("settings.account.auto_sync.local"),
        AutoSync::Merge => t!("settings.account.auto_sync.merge"),
    }
}

/// Why the account went back to signed out. Both are gentle: an offline or
/// intranet machine is a supported way to work.
pub fn notice_text(notice: AccountNotice) -> SharedString {
    match notice {
        AccountNotice::Expired => t!("account.notice.expired"),
        AccountNotice::Unreachable => t!("account.notice.unreachable"),
    }
}

/// What a failed request says. The server's own message is used when it
/// sent one: it is more precise than anything invented here.
pub fn account_error(error: &AccountError) -> SharedString {
    match error {
        AccountError::Network(_) => t!("account.error.network"),
        AccountError::Unauthorized => t!("account.error.expired"),
        AccountError::Credentials(message) => {
            if message.is_empty() {
                t!("account.error.credentials")
            } else {
                message.clone().into()
            }
        }
        AccountError::Forbidden(message) => {
            if message.is_empty() {
                t!("account.error.disabled")
            } else {
                message.clone().into()
            }
        }
        AccountError::Locked(message) => {
            if message.is_empty() {
                t!("account.error.too_many")
            } else {
                message.clone().into()
            }
        }
        AccountError::TooMany(message) => {
            if message.is_empty() {
                t!("account.error.too_many")
            } else {
                message.clone().into()
            }
        }
        AccountError::TooLarge(message) => {
            if message.is_empty() {
                t!("account.error.too_large")
            } else {
                message.clone().into()
            }
        }
        AccountError::UnsupportedMedia(message) => {
            if message.is_empty() {
                t!("account.error.avatar_format")
            } else {
                message.clone().into()
            }
        }
        AccountError::BadRequest(message) => {
            if message.is_empty() {
                t!("account.error.server")
            } else {
                message.clone().into()
            }
        }
        AccountError::Conflict(message) => {
            if message.is_empty() {
                t!("account.error.conflict")
            } else {
                message.clone().into()
            }
        }
        AccountError::Server(message) => {
            if message.is_empty() {
                t!("account.error.server")
            } else {
                message.clone().into()
            }
        }
        AccountError::Decode(_) => t!("account.error.server"),
        AccountError::EmailVerificationRequired => t!("account.code.required"),
        AccountError::EmailVerificationDisabled => t!("account.code.disabled"),
        AccountError::EmailCodeInvalid => t!("account.code.invalid"),
        AccountError::EmailCodeExpired => t!("account.code.expired"),
        AccountError::EmailCodeLocked => t!("account.code.locked"),
        AccountError::EmailUnavailable => t!("account.code.service_unavailable"),
        AccountError::EmailSendFailed => t!("account.code.send_failed"),
        AccountError::NotSupported => t!("account.error.not_supported"),
        AccountError::RecoveryRequired => t!("account.error.recovery_required"),
        AccountError::SyncKeyRequired => t!("account.error.sync_key_required"),
        AccountError::ReauthFailed => t!("account.error.reauth_failed"),
        AccountError::SyncKeyUnwrapFailed => t!("account.error.sync_key_unwrap_failed"),
        AccountError::RecoveryImmutable => t!("account.error.recovery_immutable"),
        AccountError::SyncKeyNotApplicable => t!("account.error.sync_key_not_applicable"),
        AccountError::ClearConfirmationRequired => t!("account.error.clear_confirmation_required"),
        AccountError::SyncKeyConflict(_) => t!("account.error.sync_key_conflict"),
        AccountError::CryptoUpgradeRequired => t!("account.error.crypto_upgrade_required"),
        AccountError::SyncKeyRateLimited => t!("account.error.sync_key_rate_limited"),
        AccountError::SyncStateRateLimited => t!("account.error.sync_state_rate_limited"),
        AccountError::MissingCryptoHeader => t!("account.error.missing_crypto_header"),
    }
}

/// What a request for a code says. Too many requests and a mail server that
/// cannot be reached are this flow's own failures, not the account's.
pub fn code_error(error: &AccountError) -> SharedString {
    match error {
        // The code endpoint says so when the address already has an account.
        AccountError::Conflict(_) => t!("account.code.registered"),
        AccountError::TooMany(_) => t!("account.code.too_many"),
        AccountError::EmailUnavailable => t!("account.code.service_unavailable"),
        AccountError::EmailSendFailed => t!("account.code.send_failed"),
        AccountError::EmailVerificationDisabled => t!("account.code.disabled"),
        other => account_error(other),
    }
}

/// What a refused code says. Wrong, stale and void are three different
/// things, and only one of them is worth retyping.
pub fn reset_error(error: &AccountError) -> SharedString {
    match error {
        AccountError::EmailCodeInvalid => t!("account.code.invalid"),
        AccountError::EmailCodeExpired => t!("account.code.expired"),
        AccountError::EmailCodeLocked => t!("account.code.locked"),
        AccountError::TooMany(_) => t!("account.code.too_many"),
        other => account_error(other),
    }
}

/// What 改密码 with the current password says. The form has already checked
/// the new one's shape, so a 400 is the old password being wrong.
pub fn change_password_error(error: &AccountError) -> SharedString {
    match error {
        AccountError::BadRequest(_) => t!("account.change_password.wrong_current"),
        other => account_error(other),
    }
}

/// What 改邮箱 says. A taken address and three kinds of bad code each have
/// their own sentence.
pub fn change_email_error(error: &AccountError) -> SharedString {
    match error {
        AccountError::Conflict(_) => t!("account.change_email.taken"),
        AccountError::EmailCodeInvalid => t!("account.code.invalid"),
        AccountError::EmailCodeExpired => t!("account.code.expired"),
        AccountError::EmailCodeLocked => t!("account.code.locked"),
        other => account_error(other),
    }
}

/// What an upload that did not happen says. Conflicts and the quota have
/// their own wording, since the user has a choice or a number to read.
pub fn upload_error(error: &UploadError) -> SharedString {
    match error {
        UploadError::Conflict { .. } => t!("account.error.cloud_conflict"),
        UploadError::Quota(quota) => t!(
            "account.error.quota",
            used = super::format_size(quota.used_bytes),
            quota = super::format_size(quota.quota_bytes)
        ),
        UploadError::Other(error) => account_error(error),
    }
}

pub fn username_problem(problem: UsernameProblem) -> SharedString {
    match problem {
        UsernameProblem::Empty => t!("account.form.username.empty"),
        UsernameProblem::TooShort => t!("account.form.username.short"),
        UsernameProblem::TooLong => t!("account.form.username.long"),
        UsernameProblem::NotPlain => t!("account.form.username.plain"),
    }
}

pub fn login_password_problem(_problem: PasswordProblem) -> SharedString {
    t!("account.form.password.empty")
}

pub fn new_password_problem(problem: PasswordProblem) -> SharedString {
    match problem {
        PasswordProblem::Empty => t!("account.form.password.empty"),
        PasswordProblem::TooShort => t!("account.form.password.short"),
        PasswordProblem::TooLong => t!("account.form.password.long"),
    }
}

pub fn email_problem(problem: EmailProblem) -> SharedString {
    match problem {
        EmailProblem::Required => t!("account.form.email.required"),
        EmailProblem::TooLong | EmailProblem::NotAddress => t!("account.form.email.invalid"),
    }
}

pub fn code_problem(problem: CodeProblem) -> SharedString {
    match problem {
        CodeProblem::Empty => t!("account.form.code.empty"),
        CodeProblem::NotSixDigits => t!("account.form.code.invalid"),
    }
}

pub fn phone_problem(_problem: PhoneProblem) -> SharedString {
    t!("account.form.phone.invalid")
}

pub fn recovery_code_problem(problem: RecoveryCodeProblem) -> SharedString {
    match problem {
        RecoveryCodeProblem::Empty => t!("account.recovery.problem.empty"),
        RecoveryCodeProblem::WrongLength => t!("account.recovery.problem.wrong_length"),
        RecoveryCodeProblem::InvalidCharacter => t!("account.recovery.problem.invalid_char"),
        RecoveryCodeProblem::BadChecksum => t!("account.recovery.problem.bad_checksum"),
    }
}

pub fn recovery_unlock_error(error: RecoveryUnlockError) -> SharedString {
    match error {
        RecoveryUnlockError::InvalidCode(problem) => recovery_code_problem(problem),
        RecoveryUnlockError::RateLimited { remaining_secs } => {
            t!(
                "account.recovery.error.rate_limited",
                seconds = remaining_secs
            )
        }
        RecoveryUnlockError::NoRecoveryKey => t!("account.recovery.error.no_recovery_key"),
        RecoveryUnlockError::UnwrapFailed => t!("account.recovery.error.unwrap_failed"),
    }
}
