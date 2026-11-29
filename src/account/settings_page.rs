//! 设置 › 账号. Signed out, the page explains what an account is for and
//! offers the two ways in; signed in, it edits the avatar and nickname and
//! holds the cloud sync switches. No row here is needed to use ShellAs.

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    avatar::Avatar,
    button::{Button, ButtonVariants as _},
    form::{Field, Form},
    h_flex,
    input::{Input, InputState},
    setting::{SettingField, SettingGroup, SettingItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::describe::{auto_sync_label, notice_text};
use super::model::{AutoSync, CloudSyncStatus};
use super::store::AccountStore;
use crate::app::{
    ChangeAccountAvatar, ChangeAccountEmail, ChangeAccountPassword, ConfirmCloudRollback,
    CreateSyncKey, DiscardAndRebuildCloudSync, EditAccountNickname, MigrateCloudSync,
    RecoverWithCode, RegisterAccount, RemoveAccountAvatar, RotateRecoveryCode, SignInAccount,
    UploadCloudSyncNow,
};
use crate::i18n::t;
use crate::settings::SettingsPanel;
use crate::shared::commit_footer;

/// The 账号 category: one group signed out, two signed in.
pub fn account_groups(panel: &SettingsPanel, cx: &App) -> Vec<SettingGroup> {
    let account = panel.account().clone();
    let snapshot = account.read(cx).snapshot();
    if !snapshot.signed_in {
        return signed_out_groups(&account, snapshot.notice);
    }
    vec![profile_group(&account), cloud_group(&account)]
}

fn signed_out_groups(
    _account: &Entity<AccountStore>,
    notice: Option<super::model::AccountNotice>,
) -> Vec<SettingGroup> {
    let field = SettingField::render(|_, _, _| {
        h_flex()
            .gap_2()
            .child(
                Button::new("account-settings-sign-in")
                    .primary()
                    .small()
                    .label(t!("account.sign_in"))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(SignInAccount), cx)),
            )
            .child(
                Button::new("account-settings-register")
                    .ghost()
                    .small()
                    .label(t!("account.register"))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(RegisterAccount), cx)
                    }),
            )
    });
    let mut items = vec![
        SettingItem::new(t!("settings.account.signed_out"), field)
            .description(t!("settings.account.signed_out_description"))
            .layout(Axis::Vertical),
        SettingItem::new(
            t!("settings.account.local_first"),
            SettingField::render(|_, _, _| {
                div()
                    .min_w_0()
                    .whitespace_normal()
                    .text_sm()
                    .child(t!("settings.account.local_first_description"))
            }),
        ),
    ];
    if let Some(notice) = notice {
        items.push(SettingItem::new(
            t!("settings.account.notice"),
            SettingField::render(move |_, _, _| {
                div()
                    .min_w_0()
                    .whitespace_normal()
                    .text_sm()
                    .child(notice_text(notice))
            }),
        ));
    }
    vec![
        SettingGroup::new()
            .title(t!("settings.account.group.account"))
            .items(items),
    ]
}

fn profile_group(account: &Entity<AccountStore>) -> SettingGroup {
    let avatar_reader = account.clone();
    let avatar = SettingField::render(move |_, _, cx| {
        let snapshot = avatar_reader.read(cx).snapshot();
        let picture = snapshot
            .avatar
            .map(|path| Avatar::new().src(path).small())
            .unwrap_or_else(|| Avatar::new().name(snapshot.initial).small());
        h_flex()
            .gap_2()
            .child(picture)
            .child(
                Button::new("account-avatar-change")
                    .outline()
                    .small()
                    .label(t!("settings.account.change_avatar"))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(ChangeAccountAvatar), cx)
                    }),
            )
            .when(snapshot.custom_avatar, |row| {
                row.child(
                    Button::new("account-avatar-remove")
                        .ghost()
                        .small()
                        .label(t!("settings.account.remove_avatar"))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(RemoveAccountAvatar), cx)
                        }),
                )
            })
    });
    let nickname_reader = account.clone();
    let nickname = SettingField::render(move |_, _, cx| {
        let snapshot = nickname_reader.read(cx).snapshot();
        let shown = if snapshot.nickname.trim().is_empty() {
            t!("settings.account.nickname_empty")
        } else {
            snapshot.nickname.into()
        };
        h_flex()
            .min_w_0()
            .gap_2()
            .child(div().min_w_0().whitespace_normal().text_sm().child(shown))
            .child(
                Button::new("account-nickname-edit")
                    .outline()
                    .small()
                    .label(t!("settings.account.edit_nickname"))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(EditAccountNickname), cx)
                    }),
            )
    });
    let name_reader = account.clone();
    let name = SettingField::render(move |_, _, cx| {
        let snapshot = name_reader.read(cx).snapshot();
        div()
            .min_w_0()
            .whitespace_normal()
            .text_sm()
            .child(format!("@{}", snapshot.username))
    });
    let email_reader = account.clone();
    let email = SettingField::render(move |_, _, cx| {
        let snapshot = email_reader.read(cx).snapshot();
        let shown = if snapshot.email.is_empty() {
            t!("settings.account.email_empty")
        } else {
            snapshot.email.into()
        };
        h_flex()
            .min_w_0()
            .gap_2()
            .child(div().min_w_0().whitespace_normal().text_sm().child(shown))
            .child(
                Button::new("account-change-email")
                    .outline()
                    .small()
                    .label(t!("settings.account.change_email"))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(ChangeAccountEmail), cx)
                    }),
            )
    });
    let email_avatar_reader = account.clone();
    let email_avatar_writer = account.clone();
    let email_avatar = SettingField::switch(
        move |cx| email_avatar_reader.read(cx).snapshot().email_avatar,
        move |enabled, cx| {
            email_avatar_writer.update(cx, |account, cx| account.set_email_avatar(enabled, cx))
        },
    )
    .default_value(true);
    SettingGroup::new()
        .title(t!("settings.account.group.account"))
        .items([
            SettingItem::new(t!("settings.account.avatar"), avatar)
                .description(t!("settings.account.avatar_description")),
            SettingItem::new(t!("settings.account.email_avatar"), email_avatar)
                .description(t!("settings.account.email_avatar_description")),
            SettingItem::new(t!("settings.account.nickname"), nickname)
                .description(t!("settings.account.nickname_description")),
            SettingItem::new(t!("settings.account.username"), name),
            SettingItem::new(t!("settings.account.email"), email)
                .description(t!("settings.account.email_description")),
            SettingItem::new(
                t!("settings.account.password"),
                SettingField::render(|_, _, _| {
                    h_flex().gap_2().child(
                        Button::new("account-change-password")
                            .outline()
                            .small()
                            .label(t!("settings.account.change_password"))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(ChangeAccountPassword), cx)
                            }),
                    )
                }),
            )
            .description(t!("settings.account.password_description")),
        ])
}

fn cloud_group(account: &Entity<AccountStore>) -> SettingGroup {
    let cloud_reader = account.clone();
    let cloud_writer = account.clone();
    let cloud_sync = SettingField::switch(
        move |cx| {
            let snap = cloud_reader.read(cx).snapshot();
            snap.sync_enabled && snap.cloud_sync
        },
        move |enabled, cx| {
            let sync_enabled = cloud_writer.read(cx).snapshot().sync_enabled;
            if sync_enabled {
                cloud_writer.update(cx, |account, cx| account.set_cloud_sync(enabled, cx));
            }
        },
    )
    .default_value(false);
    // 自动同步策略: what a sync settles on its own when the two sides
    // differ, instead of the four-answer dialog.
    let policy_reader = account.clone();
    let policy_writer = account.clone();
    let auto_sync = SettingField::dropdown(
        AutoSync::ALL
            .iter()
            .map(|policy| ((*policy).key().into(), auto_sync_label(*policy)))
            .collect(),
        move |cx| policy_reader.read(cx).snapshot().auto_sync.key().into(),
        move |key: SharedString, cx| {
            if let Some(policy) = AutoSync::from_key(&key) {
                policy_writer.update(cx, |account, cx| account.set_auto_sync(policy, cx))
            }
        },
    )
    .default_value(AutoSync::Ask.key());
    // 同步软件配置 belongs here, beside the switch that turns cloud sync on:
    // it only says whether the settings document travels, not where to find
    // a separate feature.
    let config_reader = account.clone();
    let config_writer = account.clone();
    let sync_config = SettingField::switch(
        move |cx| config_reader.read(cx).snapshot().cloud_config,
        move |enabled, cx| {
            config_writer.update(cx, |account, cx| account.set_cloud_config(enabled, cx))
        },
    )
    .default_value(true);

    // Sync key status & primary recovery/migration actions.
    let key_status_reader = account.clone();
    let key_status = SettingField::render(move |_, _, cx| {
        let snapshot = key_status_reader.read(cx).snapshot();
        let theme = cx.theme();
        let (badge_label, desc, tone) = match snapshot.cloud_sync_status {
            CloudSyncStatus::DisabledByAdmin => (
                t!("settings.account.status.disabled_by_admin"),
                t!("settings.account.status.disabled_by_admin_desc"),
                theme.muted_foreground,
            ),
            CloudSyncStatus::LegacyServer => (
                t!("settings.account.status.legacy_server"),
                t!("settings.account.status.legacy_server_desc"),
                theme.muted_foreground,
            ),
            CloudSyncStatus::Unset => (
                t!("settings.account.status.unset"),
                t!("settings.account.status.unset_desc"),
                theme.warning,
            ),
            CloudSyncStatus::DataCleared => (
                t!("settings.account.status.data_cleared"),
                t!("settings.account.status.data_cleared_desc"),
                theme.warning,
            ),
            CloudSyncStatus::Unlocked => {
                let desc = if snapshot.keychain_available {
                    t!("settings.account.status.unlocked_desc")
                } else {
                    t!("settings.account.status.unlocked_memory")
                };
                (t!("settings.account.status.unlocked"), desc, theme.success)
            }
            CloudSyncStatus::LockedNeedsRelogin => (
                t!("settings.account.status.locked"),
                t!("settings.account.status.locked_desc"),
                theme.muted_foreground,
            ),
            CloudSyncStatus::MigrationRequired => (
                t!("settings.account.status.migration"),
                t!("settings.account.status.migration_desc"),
                theme.warning,
            ),
            CloudSyncStatus::NeedsRewrap => (
                t!("settings.account.status.needs_rewrap"),
                t!("settings.account.status.needs_rewrap_desc"),
                theme.danger,
            ),
            CloudSyncStatus::SignedOut => (
                t!("account.signed_out"),
                t!("settings.account.signed_out_description"),
                theme.muted_foreground,
            ),
        };
        let mut actions = h_flex().gap_2().flex_wrap();
        if snapshot.sync_enabled {
            match snapshot.cloud_sync_status {
                CloudSyncStatus::Unset | CloudSyncStatus::DataCleared => {
                    actions = actions.child(
                        Button::new("account-create-sync-key")
                            .primary()
                            .small()
                            .label(t!("settings.account.action.create_key"))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(CreateSyncKey), cx)
                            }),
                    );
                }
                CloudSyncStatus::LockedNeedsRelogin => {
                    actions = actions
                        .child(
                            Button::new("account-relogin-unlock")
                                .outline()
                                .small()
                                .label(t!("settings.account.action.relogin"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(SignInAccount), cx)
                                }),
                        )
                        .child(
                            Button::new("account-recover-with-code")
                                .ghost()
                                .small()
                                .label(t!("settings.account.action.recover_with_code"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(RecoverWithCode), cx)
                                }),
                        );
                }
                CloudSyncStatus::MigrationRequired => {
                    actions = actions
                        .child(
                            Button::new("account-migrate-sync")
                                .primary()
                                .small()
                                .label(t!("settings.account.action.migrate"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(MigrateCloudSync), cx)
                                }),
                        )
                        .child(
                            Button::new("account-discard-rebuild")
                                .danger()
                                .small()
                                .label(t!("settings.account.action.discard_rebuild"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(DiscardAndRebuildCloudSync), cx)
                                }),
                        );
                }
                CloudSyncStatus::NeedsRewrap => {
                    actions = actions
                        .child(
                            Button::new("account-recover-with-code")
                                .primary()
                                .small()
                                .label(t!("settings.account.action.recover_with_code"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(RecoverWithCode), cx)
                                }),
                        )
                        .child(
                            Button::new("account-discard-rebuild")
                                .danger()
                                .small()
                                .label(t!("settings.account.action.discard_rebuild"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(DiscardAndRebuildCloudSync), cx)
                                }),
                        );
                }
                CloudSyncStatus::Unlocked => {
                    actions = actions.child(
                        Button::new("account-rotate-recovery")
                            .outline()
                            .small()
                            .label(t!("settings.account.action.rotate_recovery"))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(RotateRecoveryCode), cx)
                            }),
                    );
                }
                CloudSyncStatus::LegacyServer
                | CloudSyncStatus::DisabledByAdmin
                | CloudSyncStatus::SignedOut => {}
            }
        }
        v_flex()
            .id("account-sync-key-status")
            .test_support()
            .aria_label(badge_label.clone())
            .w_full()
            .min_w_0()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .whitespace_normal()
                    .text_sm()
                    .font_medium()
                    .text_color(tone)
                    .child(badge_label),
            )
            .child(
                div()
                    .min_w_0()
                    .whitespace_normal()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(desc),
            )
            .child(actions)
    });

    // Recovery code summary & permanent recovery entry.
    let recovery_reader = account.clone();
    let recovery_field = SettingField::render(move |_, _, cx| {
        let snapshot = recovery_reader.read(cx).snapshot();
        let theme = cx.theme();
        let text = if snapshot.has_recovery {
            t!("settings.account.recovery_set")
        } else {
            t!("settings.account.recovery_missing")
        };
        let can_recover = snapshot.sync_enabled
            && !matches!(
                snapshot.cloud_sync_status,
                CloudSyncStatus::LegacyServer
                    | CloudSyncStatus::DisabledByAdmin
                    | CloudSyncStatus::SignedOut
            );
        h_flex()
            .id("account-recovery-status")
            .test_support()
            .aria_label(text.clone())
            .min_w_0()
            .gap_2()
            .flex_wrap()
            .items_center()
            .child(
                div()
                    .min_w_0()
                    .whitespace_normal()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(text),
            )
            .when(can_recover && snapshot.has_recovery, |row| {
                row.child(
                    Button::new("account-recovery-entry")
                        .ghost()
                        .small()
                        .label(t!("settings.account.action.recover_with_code"))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(RecoverWithCode), cx)
                        }),
                )
            })
    });

    let uploader = account.clone();
    let upload = SettingField::render(move |_, _, cx| {
        let snapshot = uploader.read(cx).snapshot();
        let theme = cx.theme();
        let can_sync_now = snapshot.sync_enabled
            && snapshot.cloud_sync
            && matches!(
                snapshot.cloud_sync_status,
                CloudSyncStatus::Unlocked | CloudSyncStatus::LegacyServer
            );

        let (hint, hint_color) = if !snapshot.sync_enabled {
            (
                t!("settings.account.status.disabled_by_admin_desc"),
                theme.muted_foreground,
            )
        } else if snapshot.rollback_detected {
            (t!("settings.account.status.rollback"), theme.danger)
        } else if snapshot.cloud_sync_status == CloudSyncStatus::NeedsRewrap {
            (
                t!("settings.account.status.needs_rewrap_desc"),
                theme.danger,
            )
        } else if snapshot.cloud_sync_status == CloudSyncStatus::MigrationRequired {
            (t!("settings.account.status.migration_desc"), theme.warning)
        } else if snapshot.cloud_sync_status == CloudSyncStatus::LockedNeedsRelogin {
            (
                t!("settings.account.status.locked_desc"),
                theme.muted_foreground,
            )
        } else if let Some(err) = snapshot.last_sync_error.clone() {
            (t!("settings.account.sync_error", error = err), theme.danger)
        } else if snapshot.cloud_sync {
            (
                snapshot
                    .last_sync_at
                    .as_deref()
                    .map(|at| t!("settings.account.last_sync", at = format_last_sync_at(at)))
                    .unwrap_or_else(|| t!("settings.account.never_synced")),
                theme.muted_foreground,
            )
        } else {
            (t!("settings.account.sync_off"), theme.muted_foreground)
        };

        let mut row = h_flex()
            .id("account-sync-status-area")
            .test_support()
            .aria_label(hint.clone())
            .min_w_0()
            .gap_2()
            .flex_wrap()
            .items_center()
            .child(
                Button::new("account-upload")
                    .outline()
                    .small()
                    .label(t!("settings.account.upload_now"))
                    .disabled(!can_sync_now)
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(UploadCloudSyncNow), cx)
                    }),
            );

        // §7: When sync is blocked, failed, locked, mismatched, or rolled back,
        // surface the exact actionable recovery button directly in the sync status area.
        if snapshot.sync_enabled {
            if snapshot.rollback_detected {
                row = row.child(
                    Button::new("account-sync-action-rollback")
                        .primary()
                        .small()
                        .label(t!("settings.account.action.resolve_rollback"))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ConfirmCloudRollback), cx)
                        }),
                );
            } else {
                match snapshot.cloud_sync_status {
                    CloudSyncStatus::LockedNeedsRelogin => {
                        row = row.child(
                            Button::new("account-sync-action-relogin")
                                .primary()
                                .small()
                                .label(t!("settings.account.action.relogin"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(SignInAccount), cx)
                                }),
                        );
                    }
                    CloudSyncStatus::NeedsRewrap => {
                        row = row
                            .child(
                                Button::new("account-sync-action-recover")
                                    .primary()
                                    .small()
                                    .label(t!("settings.account.action.recover_with_code"))
                                    .on_click(|_, window, cx| {
                                        window.dispatch_action(Box::new(RecoverWithCode), cx)
                                    }),
                            )
                            .child(
                                Button::new("account-sync-action-discard")
                                    .danger()
                                    .small()
                                    .label(t!("settings.account.action.discard_rebuild"))
                                    .on_click(|_, window, cx| {
                                        window.dispatch_action(
                                            Box::new(DiscardAndRebuildCloudSync),
                                            cx,
                                        )
                                    }),
                            );
                    }
                    CloudSyncStatus::MigrationRequired => {
                        row = row
                            .child(
                                Button::new("account-sync-action-migrate")
                                    .primary()
                                    .small()
                                    .label(t!("settings.account.action.migrate"))
                                    .on_click(|_, window, cx| {
                                        window.dispatch_action(Box::new(MigrateCloudSync), cx)
                                    }),
                            )
                            .child(
                                Button::new("account-sync-action-discard")
                                    .danger()
                                    .small()
                                    .label(t!("settings.account.action.discard_rebuild"))
                                    .on_click(|_, window, cx| {
                                        window.dispatch_action(
                                            Box::new(DiscardAndRebuildCloudSync),
                                            cx,
                                        )
                                    }),
                            );
                    }
                    CloudSyncStatus::Unset | CloudSyncStatus::DataCleared => {
                        row = row.child(
                            Button::new("account-sync-action-create")
                                .primary()
                                .small()
                                .label(t!("settings.account.action.create_key"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(CreateSyncKey), cx)
                                }),
                        );
                    }
                    _ => {}
                }
            }
        }

        v_flex().w_full().min_w_0().gap_2().child(row).child(
            div()
                .min_w_0()
                .whitespace_normal()
                .text_xs()
                .text_color(hint_color)
                .child(hint),
        )
    });
    SettingGroup::new()
        .title(t!("settings.account.group.cloud"))
        .items([
            SettingItem::new(t!("settings.account.cloud_sync"), cloud_sync)
                .description(t!("settings.account.cloud_sync_description")),
            SettingItem::new(t!("settings.account.sync_key_status"), key_status)
                .layout(gpui_kit::Axis::Vertical),
            SettingItem::new(t!("settings.account.recovery_status"), recovery_field),
            SettingItem::new(t!("settings.account.auto_sync"), auto_sync)
                .description(t!("settings.account.auto_sync_description")),
            SettingItem::new(t!("settings.account.sync_config"), sync_config)
                .description(t!("settings.account.sync_config_description")),
            SettingItem::new(t!("settings.account.sync_now"), upload)
                .description(t!("settings.account.sync_now_description"))
                .layout(gpui_kit::Axis::Vertical),
        ])
}

/// 修改昵称: one field, kept local to the account. The server takes
/// 1–24 characters, and an empty field clears it.
struct NicknameForm {
    account: Entity<AccountStore>,
    input: Entity<InputState>,
    error: Option<SharedString>,
}

impl NicknameForm {
    fn new(account: Entity<AccountStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let value = account.read(cx).snapshot().nickname;
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |state, cx| state.set_value(value, window, cx));
        Self {
            account,
            input,
            error: None,
        }
    }

    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let value = self.input.read(cx).value().to_string();
        if value.trim().chars().count() > 24 {
            self.error = Some(t!("settings.account.nickname_too_long"));
            cx.notify();
            return false;
        }
        self.account
            .update(cx, |account, cx| account.set_nickname(value, cx));
        window.close_dialog(cx);
        true
    }
}

impl Render for NicknameForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .gap_3()
            .w_full()
            .child(
                Form::new().child(
                    Field::new()
                        .label(t!("settings.account.nickname"))
                        .child(Input::new(&self.input).id("account-nickname").small()),
                ),
            )
            .child(
                div()
                    .min_w_0()
                    .whitespace_normal()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t!("settings.account.nickname_description")),
            )
            .when_some(self.error.clone(), |view, error| {
                view.child(
                    div()
                        .min_w_0()
                        .whitespace_normal()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(error),
                )
            })
    }
}

/// Open the nickname dialog.
pub fn open_nickname_dialog(account: Entity<AccountStore>, window: &mut Window, cx: &mut App) {
    if !account.read(cx).is_signed_in() {
        return;
    }
    let form = cx.new(|cx| NicknameForm::new(account, window, cx));
    window.open_dialog(cx, {
        let form = form.clone();
        move |dialog, _, _| {
            dialog
                .title(t!("settings.account.nickname_title"))
                .overlay_closable(true)
                .child(form.clone())
                .footer(commit_footer(
                    "account-nickname-commit",
                    t!("settings.account.save_nickname"),
                ))
                .on_ok({
                    let form = form.clone();
                    move |_, window, cx| form.update(cx, |form, cx| form.commit(window, cx))
                })
        }
    });
}

/// Format an RFC 3339 timestamp (`last_sync_at`) into local `YYYY-MM-DD HH:MM:SS`
/// for display. Falls back to the raw string if parsing fails.
fn format_last_sync_at(raw: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|_| raw.to_string())
}

#[cfg(test)]
mod tests {
    use super::format_last_sync_at;

    #[test]
    fn format_last_sync_at_strips_subseconds_and_offset() {
        let formatted = format_last_sync_at("2026-11-28T13:45:12.384920100+00:00");
        assert_eq!(formatted.len(), 19);
        assert_eq!(&formatted[4..5], "-");
        assert_eq!(&formatted[7..8], "-");
        assert_eq!(&formatted[10..11], " ");
        assert_eq!(&formatted[13..14], ":");
        assert_eq!(&formatted[16..17], ":");
        assert!(!formatted.contains('T'));
        assert!(!formatted.contains('.'));
        assert_eq!(format_last_sync_at("not-a-date"), "not-a-date");
    }
}
