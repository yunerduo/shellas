//! Dialogs for the DEK cloud sync key lifecycle:
//! - One-time recovery code display with mandatory "I saved it" confirmation
//! - Create sync key (for accounts with `sync_key = null` / cleared)
//! - Rotate recovery code (requires current login password)
//! - Recover with recovery code (instant checksum feedback + local rate limit + current password)
//! - One-time legacy migration (old sync password + login password, or switch to discard & rebuild)
//! - Discard legacy cloud data and rebuild (explicit checkbox + second AlertDialog confirmation)
//! - Server version rollback confirmation

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    dialog::{DialogAction, DialogButtonProps, DialogClose, DialogFooter},
    form::{Field, Form},
    h_flex,
    input::{Input, InputContentType, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use zeroize::Zeroizing;

use super::cloud_sync::{check_recovery_code, format_recovery_code, normalize_recovery_code};
use super::describe::recovery_code_problem;
use super::model::CloudSyncStatus;
use super::service::{ServerSyncKey, SyncKind};
use super::store::AccountStore;
use crate::i18n::t;

/// A wrapped, full-width status/error line inside a dialog.
fn notice_box(
    id: &'static str,
    text: SharedString,
    tone: Hsla,
    radius: Pixels,
) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .aria_label(text.clone())
        .w_full()
        .min_w_0()
        .rounded(radius)
        .border_1()
        .border_color(tone.opacity(0.35))
        .bg(tone.opacity(0.08))
        .px_3()
        .py_2()
        .text_sm()
        .text_color(tone)
        .whitespace_normal()
        .child(text)
}

// ---------------------------------------------------------------------------
// 1. One-time recovery code display & confirmation
// ---------------------------------------------------------------------------

struct RecoveryCodeDialog {
    formatted_code: Zeroizing<String>,
    saved: bool,
    copied: bool,
}

impl RecoveryCodeDialog {
    fn new(code: Zeroizing<String>) -> Self {
        let normalized = normalize_recovery_code(code.as_str());
        let formatted_code = Zeroizing::new(format_recovery_code(normalized.as_str()));
        Self {
            formatted_code,
            saved: false,
            copied: false,
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.formatted_code.to_string()));
        self.copied = true;
        cx.notify();
    }
}

impl Render for RecoveryCodeDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let copy_label = if self.copied {
            t!("account.recovery.copied")
        } else {
            t!("account.recovery.copy")
        };
        v_flex()
            .w_full()
            .gap_4()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .whitespace_normal()
                    .child(t!("account.recovery.description")),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .id("account-recovery-code-display")
                            .test_support()
                            .aria_label(self.formatted_code.to_string())
                            .flex_1()
                            .min_w_0()
                            .rounded(theme.radius)
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.muted)
                            .px_3()
                            .py_2()
                            .font_family("monospace")
                            .text_sm()
                            .font_medium()
                            .child(self.formatted_code.to_string()),
                    )
                    .child(
                        Button::new("account-recovery-copy")
                            .outline()
                            .label(copy_label)
                            .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
                    ),
            )
            .child(
                Checkbox::new("account-recovery-saved")
                    .label(t!("account.recovery.confirm_saved"))
                    .checked(self.saved)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.saved = *checked;
                        cx.notify();
                    })),
            )
    }
}

struct RecoveryCodeFooter {
    view: Entity<RecoveryCodeDialog>,
    _subscription: Subscription,
}

impl RecoveryCodeFooter {
    fn new(view: Entity<RecoveryCodeDialog>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&view, |_, _, cx| cx.notify());
        Self {
            view,
            _subscription: subscription,
        }
    }
}

impl Render for RecoveryCodeFooter {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let saved = self.view.read(cx).saved;
        DialogFooter::new().child(
            DialogAction::new().child(
                Button::new("account-recovery-done")
                    .primary()
                    .label(t!("account.recovery.done"))
                    .disabled(!saved),
            ),
        )
    }
}

/// Show the newly generated 24-character recovery code once and require the user
/// to check "I have saved it" before closing.
pub fn open_recovery_code_dialog(code: Zeroizing<String>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|_| RecoveryCodeDialog::new(code));
    let footer = cx.new(|cx| RecoveryCodeFooter::new(view.clone(), cx));
    window.open_dialog(cx, {
        let view = view.clone();
        move |dialog, _, _| {
            let check = view.clone();
            dialog
                .title(t!("account.recovery.title"))
                .overlay_closable(false)
                .keyboard(false)
                .close_button(false)
                .child(view.clone())
                .footer(footer.clone())
                .on_ok(move |_, _, cx| check.read(cx).saved)
        }
    });
}

// ---------------------------------------------------------------------------
// 2. Create sync key (dek_version == 0 / DataCleared)
// ---------------------------------------------------------------------------

struct CreateSyncKeyForm {
    account: Entity<AccountStore>,
    password: Entity<InputState>,
    error: Option<SharedString>,
}

impl CreateSyncKeyForm {
    fn new(account: Entity<AccountStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        Self {
            account,
            password,
            error: None,
        }
    }

    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let password = Zeroizing::new(self.password.read(cx).value().to_string());
        if password.is_empty() {
            self.error = Some(t!("account.form.password.empty"));
            cx.notify();
            return false;
        }
        self.error = None;
        self.account
            .update(cx, |account, cx| account.create_sync_key(password, cx));
        window.close_dialog(cx);
        false
    }
}

impl Render for CreateSyncKeyForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .w_full()
            .gap_3()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .whitespace_normal()
                    .child(t!("account.create_key.description")),
            )
            .child(
                Form::new().child(
                    Field::new()
                        .label(t!("account.recover_code.password_label"))
                        .required(true)
                        .child(
                            Input::new(&self.password)
                                .id("account-create-key-password")
                                .small()
                                .mask_toggle()
                                .content_type(InputContentType::Password),
                        ),
                ),
            )
            .when_some(self.error.clone(), |view, error| {
                view.child(notice_box(
                    "account-create-key-error",
                    error,
                    theme.danger,
                    theme.radius,
                ))
            })
    }
}

pub fn open_create_sync_key_dialog(
    account: Entity<AccountStore>,
    window: &mut Window,
    cx: &mut App,
) {
    if !account.read(cx).is_signed_in() {
        return;
    }
    let form = cx.new(|cx| CreateSyncKeyForm::new(account, window, cx));
    window.open_dialog(cx, {
        let form = form.clone();
        move |dialog, _, _| {
            let commit = form.clone();
            dialog
                .title(t!("account.create_key.title"))
                .overlay_closable(true)
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogClose::new().trigger(|button| button.label(t!("common.cancel"))),
                        )
                        .child(
                            DialogAction::new().child(
                                Button::new("account-create-key-commit")
                                    .primary()
                                    .label(t!("account.create_key.commit")),
                            ),
                        ),
                )
                .on_ok(move |_, window, cx| commit.update(cx, |form, cx| form.commit(window, cx)))
        }
    });
}

// ---------------------------------------------------------------------------
// 3. Rotate recovery code (requires current login password)
// ---------------------------------------------------------------------------

struct RotateRecoveryForm {
    account: Entity<AccountStore>,
    password: Entity<InputState>,
    error: Option<SharedString>,
}

impl RotateRecoveryForm {
    fn new(account: Entity<AccountStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        Self {
            account,
            password,
            error: None,
        }
    }

    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let password = Zeroizing::new(self.password.read(cx).value().to_string());
        if password.is_empty() {
            self.error = Some(t!("account.form.password.empty"));
            cx.notify();
            return false;
        }
        self.error = None;
        self.account
            .update(cx, |account, cx| account.rotate_recovery_code(password, cx));
        window.close_dialog(cx);
        false
    }
}

impl Render for RotateRecoveryForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .w_full()
            .gap_3()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .whitespace_normal()
                    .child(t!("account.rotate_recovery.description")),
            )
            .child(
                Form::new().child(
                    Field::new()
                        .label(t!("account.recover_code.password_label"))
                        .required(true)
                        .child(
                            Input::new(&self.password)
                                .id("account-rotate-recovery-password")
                                .small()
                                .mask_toggle()
                                .content_type(InputContentType::Password),
                        ),
                ),
            )
            .when_some(self.error.clone(), |view, error| {
                view.child(notice_box(
                    "account-rotate-recovery-error",
                    error,
                    theme.danger,
                    theme.radius,
                ))
            })
    }
}

pub fn open_rotate_recovery_dialog(
    account: Entity<AccountStore>,
    window: &mut Window,
    cx: &mut App,
) {
    if !account.read(cx).is_signed_in() {
        return;
    }
    let form = cx.new(|cx| RotateRecoveryForm::new(account, window, cx));
    window.open_dialog(cx, {
        let form = form.clone();
        move |dialog, _, _| {
            let commit = form.clone();
            dialog
                .title(t!("account.rotate_recovery.title"))
                .overlay_closable(true)
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogClose::new().trigger(|button| button.label(t!("common.cancel"))),
                        )
                        .child(
                            DialogAction::new().child(
                                Button::new("account-rotate-recovery-commit")
                                    .primary()
                                    .label(t!("account.rotate_recovery.commit")),
                            ),
                        ),
                )
                .on_ok(move |_, window, cx| commit.update(cx, |form, cx| form.commit(window, cx)))
        }
    });
}

// ---------------------------------------------------------------------------
// 4. Recover with recovery code (instant checksum + rate limit + current password)
// ---------------------------------------------------------------------------

struct RecoverWithCodeForm {
    account: Entity<AccountStore>,
    code: Entity<InputState>,
    password: Entity<InputState>,
    error: Option<SharedString>,
}

impl RecoverWithCodeForm {
    fn new(account: Entity<AccountStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let code = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("account.recover_code.code_placeholder"))
        });
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        Self {
            account,
            code,
            password,
            error: None,
        }
    }

    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let remaining = self.account.read(cx).recovery_lock_remaining_secs();
        if remaining > 0 {
            self.error = Some(t!(
                "account.recovery.error.rate_limited",
                seconds = remaining
            ));
            cx.notify();
            return false;
        }
        let raw_code = Zeroizing::new(self.code.read(cx).value().to_string());
        if let Err(problem) = check_recovery_code(raw_code.as_str()) {
            self.error = Some(recovery_code_problem(problem));
            cx.notify();
            return false;
        }
        let password = Zeroizing::new(self.password.read(cx).value().to_string());
        if password.is_empty() {
            self.error = Some(t!("account.form.password.empty"));
            cx.notify();
            return false;
        }
        self.error = None;
        self.account.update(cx, |account, cx| {
            account.recover_with_code(raw_code, password, cx)
        });
        window.close_dialog(cx);
        false
    }
}

impl Render for RecoverWithCodeForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let remaining = self.account.read(cx).recovery_lock_remaining_secs();
        let raw_code = self.code.read(cx).value().to_string();
        let checksum_hint = if raw_code.trim().is_empty() {
            None
        } else {
            match check_recovery_code(&raw_code) {
                Ok(_) => Some((t!("account.recovery.problem.valid"), theme.success)),
                Err(problem) => Some((recovery_code_problem(problem), theme.warning)),
            }
        };
        v_flex()
            .w_full()
            .gap_3()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .whitespace_normal()
                    .child(t!("account.recover_code.description")),
            )
            .when(remaining > 0, |view| {
                view.child(notice_box(
                    "account-recover-rate-limit",
                    t!("account.recovery.error.rate_limited", seconds = remaining),
                    theme.danger,
                    theme.radius,
                ))
            })
            .child(
                Form::new()
                    .child(
                        Field::new()
                            .label(t!("account.recover_code.code_label"))
                            .required(true)
                            .child(
                                Input::new(&self.code)
                                    .id("account-recover-code-input")
                                    .small()
                                    .disabled(remaining > 0),
                            ),
                    )
                    .child(
                        Field::new()
                            .label(t!("account.recover_code.password_label"))
                            .required(true)
                            .child(
                                Input::new(&self.password)
                                    .id("account-recover-password-input")
                                    .small()
                                    .mask_toggle()
                                    .content_type(InputContentType::Password)
                                    .disabled(remaining > 0),
                            ),
                    ),
            )
            .when_some(checksum_hint, |view, (text, tone)| {
                view.child(
                    div()
                        .id("account-recover-checksum-hint")
                        .test_support()
                        .aria_label(text.clone())
                        .w_full()
                        .min_w_0()
                        .text_xs()
                        .text_color(tone)
                        .whitespace_normal()
                        .child(text),
                )
            })
            .when_some(self.error.clone(), |view, error| {
                view.child(notice_box(
                    "account-recover-error",
                    error,
                    theme.danger,
                    theme.radius,
                ))
            })
    }
}

pub fn open_recover_with_code_dialog(
    account: Entity<AccountStore>,
    window: &mut Window,
    cx: &mut App,
) {
    if !account.read(cx).is_signed_in() {
        return;
    }
    let form = cx.new(|cx| RecoverWithCodeForm::new(account, window, cx));
    window.open_dialog(cx, {
        let form = form.clone();
        move |dialog, _, _| {
            let commit = form.clone();
            dialog
                .title(t!("account.recover_code.title"))
                .overlay_closable(true)
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogClose::new().trigger(|button| button.label(t!("common.cancel"))),
                        )
                        .child(
                            DialogAction::new().child(
                                Button::new("account-recover-commit")
                                    .primary()
                                    .label(t!("account.recover_code.commit")),
                            ),
                        ),
                )
                .on_ok(move |_, window, cx| commit.update(cx, |form, cx| form.commit(window, cx)))
        }
    });
}

// ---------------------------------------------------------------------------
// 5. One-time legacy migration (old sync password + login password)
// ---------------------------------------------------------------------------

struct MigrateForm {
    account: Entity<AccountStore>,
    local_settings: Option<Vec<u8>>,
    local_hosts: Vec<u8>,
    old_sync_password: Entity<InputState>,
    login_password: Entity<InputState>,
    error: Option<SharedString>,
}

impl MigrateForm {
    fn new(
        account: Entity<AccountStore>,
        local_settings: Option<Vec<u8>>,
        local_hosts: Vec<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let old_sync_password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let login_password = cx.new(|cx| InputState::new(window, cx).masked(true));
        Self {
            account,
            local_settings,
            local_hosts,
            old_sync_password,
            login_password,
            error: None,
        }
    }

    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let old_pw = Zeroizing::new(self.old_sync_password.read(cx).value().to_string());
        if old_pw.is_empty() {
            self.error = Some(t!("account.form.password.empty"));
            cx.notify();
            return false;
        }
        let login_pw = Zeroizing::new(self.login_password.read(cx).value().to_string());
        if login_pw.is_empty() {
            self.error = Some(t!("account.form.password.empty"));
            cx.notify();
            return false;
        }
        self.error = None;
        let settings = self.local_settings.clone();
        let hosts = self.local_hosts.clone();
        self.account.update(cx, |account, cx| {
            account.migrate_from_legacy(old_pw, login_pw, settings, hosts, cx)
        });
        window.close_dialog(cx);
        false
    }

    fn switch_to_discard(&self, window: &mut Window, cx: &mut Context<Self>) {
        let account = self.account.clone();
        let settings = self.local_settings.clone();
        let hosts = self.local_hosts.clone();
        window.close_dialog(cx);
        open_discard_and_rebuild_dialog(account, settings, hosts, window, cx);
    }
}

impl Render for MigrateForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .w_full()
            .gap_3()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .whitespace_normal()
                    .child(t!("account.migrate.description")),
            )
            .child(
                Form::new()
                    .child(
                        Field::new()
                            .label(t!("account.migrate.old_sync_password"))
                            .required(true)
                            .child(
                                Input::new(&self.old_sync_password)
                                    .id("account-migrate-old-password")
                                    .small()
                                    .mask_toggle()
                                    .content_type(InputContentType::Password),
                            ),
                    )
                    .child(
                        Field::new()
                            .label(t!("account.migrate.login_password"))
                            .required(true)
                            .child(
                                Input::new(&self.login_password)
                                    .id("account-migrate-login-password")
                                    .small()
                                    .mask_toggle()
                                    .content_type(InputContentType::Password),
                            ),
                    ),
            )
            .child(
                h_flex().w_full().justify_end().child(
                    Button::new("account-migrate-forgot-old")
                        .ghost()
                        .label(t!("account.migrate.forgot_old"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.switch_to_discard(window, cx);
                        })),
                ),
            )
            .when_some(self.error.clone(), |view, error| {
                view.child(notice_box(
                    "account-migrate-error",
                    error,
                    theme.danger,
                    theme.radius,
                ))
            })
    }
}

pub fn open_migrate_dialog(
    account: Entity<AccountStore>,
    local_settings: Option<Vec<u8>>,
    local_hosts: Vec<u8>,
    window: &mut Window,
    cx: &mut App,
) {
    if !account.read(cx).is_signed_in() {
        return;
    }
    let form = cx.new(|cx| MigrateForm::new(account, local_settings, local_hosts, window, cx));
    window.open_dialog(cx, {
        let form = form.clone();
        move |dialog, _, _| {
            let commit = form.clone();
            dialog
                .title(t!("account.migrate.title"))
                .overlay_closable(true)
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogClose::new().trigger(|button| button.label(t!("common.cancel"))),
                        )
                        .child(
                            DialogAction::new().child(
                                Button::new("account-migrate-commit")
                                    .primary()
                                    .label(t!("account.migrate.commit")),
                            ),
                        ),
                )
                .on_ok(move |_, window, cx| commit.update(cx, |form, cx| form.commit(window, cx)))
        }
    });
}

// ---------------------------------------------------------------------------
// 6. Discard legacy cloud data & rebuild (checkbox + mandatory 2nd confirmation)
// ---------------------------------------------------------------------------

struct DiscardRebuildForm {
    account: Entity<AccountStore>,
    local_settings: Option<Vec<u8>>,
    local_hosts: Vec<u8>,
    /// What the login password is for, or `None` when nothing has to be typed:
    /// the DEK is already here.
    password_hint: Option<SharedString>,
    login_password: Entity<InputState>,
    confirmed: bool,
    error: Option<SharedString>,
}

impl DiscardRebuildForm {
    fn new(
        account: Entity<AccountStore>,
        local_settings: Option<Vec<u8>>,
        local_hosts: Vec<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let password_hint = {
            let account = account.read(cx);
            if matches!(account.server_sync_key(), ServerSyncKey::Unset) {
                // The password becomes the wrap of the key created here.
                Some(t!("account.discard.login_password_hint"))
            } else if account.snapshot().cloud_sync_status == CloudSyncStatus::NeedsRewrap {
                // The wrap is unopenable: the server checks this password and
                // then the cloud copy goes.
                Some(t!("account.discard.rewrap_password_hint"))
            } else if !account.has_dek() {
                // A key exists on the server; the password is tried against
                // it, and clears the cloud copy if it cannot open it.
                Some(t!("account.discard.unlock_password_hint"))
            } else {
                None
            }
        };
        let login_password = cx.new(|cx| InputState::new(window, cx).masked(true));
        Self {
            account,
            local_settings,
            local_hosts,
            password_hint,
            login_password,
            confirmed: false,
            error: None,
        }
    }

    fn proceed_to_second_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.confirmed {
            return false;
        }
        let login_password = if self.password_hint.is_some() {
            let pw = Zeroizing::new(self.login_password.read(cx).value().to_string());
            if pw.is_empty() {
                self.error = Some(t!("account.form.password.empty"));
                cx.notify();
                return false;
            }
            Some(pw)
        } else {
            None
        };
        let account = self.account.clone();
        let settings = self.local_settings.clone();
        let hosts = self.local_hosts.clone();
        window.close_dialog(cx);
        window.open_alert_dialog(cx, move |alert, _, _| {
            let account = account.clone();
            let settings = settings.clone();
            let hosts = hosts.clone();
            let login_password = login_password.clone();
            alert
                .title(t!("account.discard.second_confirm_title"))
                .description(t!("account.discard.second_confirm_desc"))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("account.discard.second_confirm_ok"))
                        .cancel_text(t!("common.cancel")),
                )
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    account.update(cx, |account, cx| {
                        account.discard_and_rebuild(
                            login_password.clone(),
                            settings.clone(),
                            hosts.clone(),
                            cx,
                        )
                    });
                    true
                })
        });
        // Return `false` because we already closed the first dialog above;
        // returning `true` would make Dialog::on_ok close the newly opened
        // second confirmation alert dialog.
        false
    }
}

impl Render for DiscardRebuildForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .w_full()
            .gap_3()
            .child(notice_box(
                "account-discard-warning",
                t!("account.discard.description"),
                theme.warning,
                theme.radius,
            ))
            .when_some(self.password_hint.clone(), |view, hint| {
                view.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .whitespace_normal()
                        .child(hint),
                )
                .child(
                    Form::new().child(
                        Field::new()
                            .label(t!("account.migrate.login_password"))
                            .required(true)
                            .child(
                                Input::new(&self.login_password)
                                    .id("account-discard-login-password")
                                    .small()
                                    .mask_toggle()
                                    .content_type(InputContentType::Password),
                            ),
                    ),
                )
            })
            .child(
                Checkbox::new("account-discard-confirm")
                    .label(t!("account.discard.confirm_check"))
                    .checked(self.confirmed)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.confirmed = *checked;
                        cx.notify();
                    })),
            )
            .when_some(self.error.clone(), |view, error| {
                view.child(notice_box(
                    "account-discard-error",
                    error,
                    theme.danger,
                    theme.radius,
                ))
            })
    }
}

struct DiscardRebuildFooter {
    form: Entity<DiscardRebuildForm>,
    _subscription: Subscription,
}

impl DiscardRebuildFooter {
    fn new(form: Entity<DiscardRebuildForm>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&form, |_, _, cx| cx.notify());
        Self {
            form,
            _subscription: subscription,
        }
    }
}

impl Render for DiscardRebuildFooter {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let confirmed = self.form.read(cx).confirmed;
        DialogFooter::new()
            .child(DialogClose::new().trigger(|button| button.label(t!("common.cancel"))))
            .child(
                DialogAction::new().child(
                    Button::new("account-discard-commit")
                        .danger()
                        .label(t!("account.discard.commit"))
                        .disabled(!confirmed),
                ),
            )
    }
}

/// Open the discard-and-rebuild dialog. Never deletes silently: requires both
/// an explicit checkbox and a second confirmation alert dialog.
pub fn open_discard_and_rebuild_dialog(
    account: Entity<AccountStore>,
    local_settings: Option<Vec<u8>>,
    local_hosts: Vec<u8>,
    window: &mut Window,
    cx: &mut App,
) {
    if !account.read(cx).is_signed_in() {
        return;
    }
    let form =
        cx.new(|cx| DiscardRebuildForm::new(account, local_settings, local_hosts, window, cx));
    let footer = cx.new(|cx| DiscardRebuildFooter::new(form.clone(), cx));
    window.open_dialog(cx, {
        let form = form.clone();
        move |dialog, _, _| {
            let commit = form.clone();
            dialog
                .title(t!("account.discard.title"))
                .overlay_closable(true)
                .child(form.clone())
                .footer(footer.clone())
                .on_ok(move |_, window, cx| {
                    commit.update(cx, |form, cx| form.proceed_to_second_confirm(window, cx))
                })
        }
    });
}

// ---------------------------------------------------------------------------
// 7. Server version rollback confirmation
// ---------------------------------------------------------------------------

/// Metadata for a detected server version rollback.
#[derive(Clone, Copy, Debug)]
pub struct RollbackNotice {
    pub kind: SyncKind,
    pub local_seen: i64,
    pub server_version: i64,
}

pub fn open_rollback_confirm_dialog(
    account: Entity<AccountStore>,
    notice: RollbackNotice,
    local_settings: Option<Vec<u8>>,
    local_hosts: Vec<u8>,
    window: &mut Window,
    cx: &mut App,
) {
    let kind_label = match notice.kind {
        SyncKind::Settings => t!("account.kind.settings"),
        SyncKind::Hosts => t!("account.kind.hosts"),
    };
    let description = t!(
        "account.rollback.description",
        kind = kind_label,
        server = notice.server_version,
        local = notice.local_seen
    );
    window.open_alert_dialog(cx, move |alert, _, _| {
        let account = account.clone();
        let settings = local_settings.clone();
        let hosts = local_hosts.clone();
        alert
            .title(t!("account.rollback.title"))
            .description(description.clone())
            .button_props(
                DialogButtonProps::default()
                    .ok_text(t!("account.rollback.confirm"))
                    .cancel_text(t!("common.cancel")),
            )
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                account.update(cx, |account, cx| {
                    account.confirm_server_rollback(settings.clone(), hosts.clone(), cx)
                });
                true
            })
    });
}
