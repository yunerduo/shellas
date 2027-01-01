//! 账号: signed out is the default, and it blocks nothing. The account
//! corner and 设置 › 账号 both say so; neither asks for a login on start-up.
//! No server or keychain is touched: the workspace's account has no path and
//! no service.

use crate::support::*;
use shellrs::app::{OpenAccountSettings, RegisterAccount};

#[gpui_kit::test]
fn signed_out_blocks_nothing_and_offers_a_way_in(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        // The host list is the first screen; there is no login wall.
        assert!(window.find("workspace-sidebar").visible());
        assert!(window.find("host-search").visible());
        window.click("account-button", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        // Signed out is a state, not an error: no spinner, just the two
        // ways in.
        assert!(window.find("account-signed-out").visible());
        assert!(window.find("account-sign-in").visible());
        assert!(window.find("account-register").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn account_settings_explains_the_local_features_need_no_account(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(OpenAccountSettings), cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-tab").label(), Some("设置"));
        assert!(window.find("account-settings-sign-in").visible());
        assert!(window.find("account-settings-register").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_dialog_switches_between_signing_in_and_registering(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(RegisterAccount), cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        // One switch, and the fields registration adds are there.
        assert!(window.within("account-mode").find(1usize).visible());
        assert!(window.find("account-email").visible());
        assert!(window.find("account-phone").visible());
        assert_eq!(window.find("account-commit").label(), Some("创建账号"));
        // A number that is not a mainland mobile is refused before
        // anything is sent.
        window.click("account-username", cx);
        window.input("alice", cx);
        window.click("account-password", cx);
        window.input("hunter2hunter2", cx);
        window.click("account-phone", cx);
        window.input("12345", cx);
        window.click("account-commit", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("account-error").label(),
            Some("手机号应为 11 位，以 1 开头")
        );
        window.within("account-mode").click(0usize, cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        // Signing in has neither the e-mail nor the phone, and the error
        // belonged to the registration.
        assert!(window.try_find("account-email").is_none());
        assert!(window.try_find("account-phone").is_none());
        assert!(window.try_find("account-error").is_none());
        assert_eq!(window.find("account-commit").label(), Some("登录"));
        window.within("account-mode").click(1usize, cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        // What was typed is still there, so switching costs nothing.
        assert_eq!(window.find("account-phone").value(), Some("12345"));
        assert_eq!(window.find("account-username").value(), Some("alice"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_forgot_password_flow_has_a_way_back(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx);

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("account-button", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("account-sign-in", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        // Signing in offers 忘记密码; it starts on the e-mail step.
        assert!(window.find("account-forgot").visible());
        window.click("account-forgot", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("account-email").visible());
        assert!(window.try_find("account-password").is_none());
        assert!(window.try_find("account-username").is_none());
        assert_eq!(window.find("account-commit").label(), Some("发送验证码"));
        // Nothing is sent with an empty address.
        window.click("account-commit", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("account-error").label(), Some("请输入邮箱"));
        window.click("account-reset-back", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        // Back where it started, with nothing from the reset left over.
        assert!(window.find("account-username").visible());
        assert!(window.find("account-forgot").visible());
        assert!(window.try_find("account-error").is_none());
        assert_eq!(window.find("account-commit").label(), Some("登录"));
    })
    .unwrap();
}

// ===========================================================================
// M2 + M3: DEK cloud sync key UI integration tests
// ===========================================================================

mod dek_sync_ui {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use shellrs::account::cloud_sync::{self, Dek};
    use shellrs::account::{
        AccountError, AccountService, AuthReply, CloudSyncStatus, CodeSent, DocumentReply,
        DownloadedDocument, ListedDocument, MeReply, RecoveryKeyData, RegisterReply, ServerSyncKey,
        SyncKey, SyncKeyRequest, SyncKeyUpload, SyncKind, UploadError,
    };
    use shellrs::app::{
        ChangeAccountPassword, DiscardAndRebuildCloudSync, MigrateCloudSync, OpenAccountSettings,
        RecoverWithCode, RegisterAccount, SignInAccount, UploadCloudSyncNow,
    };
    use shellrs::secrets::{InMemoryDekCache, NoDekCache};
    use zeroize::Zeroizing;

    use crate::support::*;

    #[derive(Clone)]
    struct StoredDoc {
        version: i64,
        bytes: Vec<u8>,
        sha256: String,
        crypto: u8,
    }

    struct FakeAccountState {
        username: String,
        password: String,
        email: Option<String>,
        sync_salt: String,
        sync_key: ServerSyncKey,
        dek_state: String,
        sync_enabled: bool,
        allow_self_reset: bool,
        docs: HashMap<(u8, i64), StoredDoc>,
        /// Keyed by `(kind_tag, version)`.
        next_version: HashMap<u8, i64>,
        registered_sync_keys: Vec<Option<SyncKeyUpload>>,
        reported_states: Vec<String>,
        uploaded_cryptos: Vec<u8>,
        legacy_cleared_calls: usize,
        deleted_versions: Vec<(SyncKind, i64)>,
        password_change_sync_keys: Vec<Option<SyncKeyUpload>>,
        /// How many times `mode=discard` was accepted.
        discarded: usize,
    }

    impl FakeAccountState {
        fn new(username: &str, password: &str) -> Self {
            Self {
                username: username.to_string(),
                password: password.to_string(),
                email: Some(format!("{username}@example.test")),
                sync_salt: "AAAAAAAAAAAAAAAAAAAAAA".to_string(),
                sync_key: ServerSyncKey::Unset,
                dek_state: String::new(),
                sync_enabled: true,
                allow_self_reset: true,
                docs: HashMap::new(),
                next_version: HashMap::new(),
                registered_sync_keys: Vec::new(),
                reported_states: Vec::new(),
                uploaded_cryptos: Vec::new(),
                legacy_cleared_calls: 0,
                deleted_versions: Vec::new(),
                password_change_sync_keys: Vec::new(),
                discarded: 0,
            }
        }

        fn kind_tag(kind: SyncKind) -> u8 {
            match kind {
                SyncKind::Settings => 1,
                SyncKind::Hosts => 2,
            }
        }

        fn me_reply(&self) -> MeReply {
            MeReply {
                username: self.username.clone(),
                email: self.email.clone(),
                nickname: None,
                avatar_url: None,
                profile_version: 1,
                profile_updated_at: "2026-11-27T00:00:00Z".to_string(),
                quota_bytes: 10 * 1024 * 1024,
                used_bytes: 0,
                sync_salt: self.sync_salt.clone(),
                created_at: "2026-11-27T00:00:00Z".to_string(),
                sync_key: self.sync_key.clone(),
                dek_state: self.dek_state.clone(),
                sync_enabled: self.sync_enabled,
                allow_self_reset: self.allow_self_reset,
            }
        }

        fn put_doc(&mut self, kind: SyncKind, crypto: u8, bytes: Vec<u8>) -> i64 {
            let tag = Self::kind_tag(kind);
            let version = *self.next_version.get(&tag).unwrap_or(&0) + 1;
            self.next_version.insert(tag, version);
            self.docs.insert(
                (tag, version),
                StoredDoc {
                    version,
                    sha256: format!("sha-{tag}-{version}"),
                    bytes,
                    crypto,
                },
            );
            version
        }
    }

    struct FakeAccountService {
        state: Arc<Mutex<FakeAccountState>>,
    }

    impl FakeAccountService {
        fn new(state: FakeAccountState) -> (Arc<Self>, Arc<Mutex<FakeAccountState>>) {
            let state = Arc::new(Mutex::new(state));
            (
                Arc::new(Self {
                    state: state.clone(),
                }),
                state,
            )
        }
    }

    impl AccountService for FakeAccountService {
        fn login(&self, username: &str, password: &str) -> Result<AuthReply, AccountError> {
            let state = self.state.lock().unwrap();
            if state.username != username || state.password != password {
                return Err(AccountError::Credentials("bad credentials".into()));
            }
            Ok(AuthReply {
                token: Zeroizing::new("fake-token".to_string()),
                expires_at: "2099-01-01T00:00:00Z".to_string(),
                user: state.me_reply(),
            })
        }

        fn register(
            &self,
            username: &str,
            password: &str,
            email: Option<&str>,
            _phone: Option<&str>,
            _verification_code: Option<&str>,
            sync_key: Option<&SyncKeyUpload>,
        ) -> Result<RegisterReply, AccountError> {
            let mut state = self.state.lock().unwrap();
            state.username = username.to_string();
            state.password = password.to_string();
            state.email = email.map(str::to_string);
            state.registered_sync_keys.push(sync_key.cloned());
            if let Some(upload) = sync_key {
                if upload.recovery.is_none() {
                    return Err(AccountError::RecoveryRequired);
                }
                state.sync_key = ServerSyncKey::Set(SyncKey {
                    version: upload.version,
                    ciphertext: upload.ciphertext.clone(),
                    salt: upload.salt.clone(),
                    recovery: upload.recovery.clone(),
                    set_at: "2026-11-27T10:00:00Z".to_string(),
                });
            }
            Ok(RegisterReply {
                auth: AuthReply {
                    token: Zeroizing::new("fake-reg-token".to_string()),
                    expires_at: "2099-01-01T00:00:00Z".to_string(),
                    user: state.me_reply(),
                },
                phone_used: true,
            })
        }

        fn request_email_code(
            &self,
            _email: &str,
            _username: Option<&str>,
        ) -> Result<CodeSent, AccountError> {
            Ok(CodeSent {
                expires_in: 600,
                resend_after: 60,
            })
        }

        fn request_password_code(&self, _email: &str) -> Result<CodeSent, AccountError> {
            Ok(CodeSent {
                expires_in: 600,
                resend_after: 60,
            })
        }

        fn reset_password(
            &self,
            _email: &str,
            _code: &str,
            password: &str,
            sync_key: Option<&SyncKeyUpload>,
            confirm_clear: bool,
        ) -> Result<(), AccountError> {
            let mut state = self.state.lock().unwrap();
            let current_key = state.sync_key.clone();
            match (&current_key, sync_key) {
                (ServerSyncKey::Set(existing), Some(upload)) => {
                    if let Some(rec) = &upload.recovery
                        && existing.recovery.as_ref() != Some(rec)
                    {
                        return Err(AccountError::RecoveryImmutable);
                    }
                    state.password = password.to_string();
                    state.sync_key = ServerSyncKey::Set(SyncKey {
                        version: upload.version,
                        ciphertext: upload.ciphertext.clone(),
                        salt: upload.salt.clone(),
                        recovery: existing.recovery.clone(),
                        set_at: existing.set_at.clone(),
                    });
                    Ok(())
                }
                (ServerSyncKey::Set(_), None) => {
                    if !confirm_clear {
                        return Err(AccountError::ClearConfirmationRequired);
                    }
                    state.password = password.to_string();
                    state.docs.clear();
                    state.sync_key = ServerSyncKey::Unset;
                    state.dek_state.clear();
                    Ok(())
                }
                (ServerSyncKey::Unset, Some(_)) => Err(AccountError::SyncKeyNotApplicable),
                _ => {
                    state.password = password.to_string();
                    Ok(())
                }
            }
        }

        fn change_password(
            &self,
            _token: &str,
            current_password: &str,
            new_password: &str,
            sync_key: Option<&SyncKeyUpload>,
        ) -> Result<(), AccountError> {
            let mut state = self.state.lock().unwrap();
            if state.password != current_password {
                return Err(AccountError::BadRequest("wrong password".into()));
            }
            state.password_change_sync_keys.push(sync_key.cloned());
            if let ServerSyncKey::Set(existing) = &state.sync_key {
                let Some(upload) = sync_key else {
                    return Err(AccountError::SyncKeyRequired);
                };
                if let Some(rec) = &upload.recovery
                    && existing.recovery.as_ref() != Some(rec)
                {
                    return Err(AccountError::RecoveryImmutable);
                }
                let updated = SyncKey {
                    version: upload.version,
                    ciphertext: upload.ciphertext.clone(),
                    salt: upload.salt.clone(),
                    recovery: existing.recovery.clone(),
                    set_at: existing.set_at.clone(),
                };
                state.sync_key = ServerSyncKey::Set(updated);
            }
            state.password = new_password.to_string();
            Ok(())
        }

        fn put_sync_key(
            &self,
            _token: &str,
            request: &SyncKeyRequest,
        ) -> Result<SyncKey, AccountError> {
            let mut state = self.state.lock().unwrap();
            match request {
                SyncKeyRequest::Create { sync_key, .. } => {
                    if sync_key.recovery.is_none() {
                        return Err(AccountError::RecoveryRequired);
                    }
                    if let ServerSyncKey::Set(existing) = &state.sync_key {
                        return Err(AccountError::SyncKeyConflict(Box::new(Some(
                            existing.clone(),
                        ))));
                    }
                    let created = SyncKey {
                        version: sync_key.version,
                        ciphertext: sync_key.ciphertext.clone(),
                        salt: sync_key.salt.clone(),
                        recovery: sync_key.recovery.clone(),
                        set_at: "2026-11-27T10:00:00Z".to_string(),
                    };
                    state.sync_key = ServerSyncKey::Set(created.clone());
                    Ok(created)
                }
                SyncKeyRequest::Rewrap {
                    current_password,
                    sync_key,
                    ..
                } => {
                    if state.password != current_password.as_str() {
                        return Err(AccountError::ReauthFailed);
                    }
                    let ServerSyncKey::Set(existing) = &state.sync_key else {
                        return Err(AccountError::SyncKeyConflict(Box::new(None)));
                    };
                    if let Some(rec) = &sync_key.recovery
                        && existing.recovery.as_ref() != Some(rec)
                    {
                        return Err(AccountError::RecoveryImmutable);
                    }
                    let updated = SyncKey {
                        version: sync_key.version,
                        ciphertext: sync_key.ciphertext.clone(),
                        salt: sync_key.salt.clone(),
                        recovery: existing.recovery.clone(),
                        set_at: existing.set_at.clone(),
                    };
                    state.sync_key = ServerSyncKey::Set(updated.clone());
                    Ok(updated)
                }
                SyncKeyRequest::RotateRecovery {
                    current_password,
                    recovery,
                } => {
                    if state.password != current_password.as_str() {
                        return Err(AccountError::ReauthFailed);
                    }
                    let ServerSyncKey::Set(existing) = &state.sync_key else {
                        return Err(AccountError::SyncKeyConflict(Box::new(None)));
                    };
                    let updated = SyncKey {
                        version: existing.version,
                        ciphertext: existing.ciphertext.clone(),
                        salt: existing.salt.clone(),
                        recovery: Some(recovery.clone()),
                        set_at: existing.set_at.clone(),
                    };
                    state.sync_key = ServerSyncKey::Set(updated.clone());
                    Ok(updated)
                }
            }
        }

        fn discard_sync_key(
            &self,
            _token: &str,
            current_password: &str,
        ) -> Result<(), AccountError> {
            let mut state = self.state.lock().unwrap();
            if state.password != current_password {
                return Err(AccountError::ReauthFailed);
            }
            state.discarded += 1;
            state.docs.clear();
            state.sync_key = ServerSyncKey::Unset;
            state.dek_state.clear();
            Ok(())
        }

        fn report_sync_state(&self, _token: &str, dek_state: &str) -> Result<(), AccountError> {
            let mut state = self.state.lock().unwrap();
            state.dek_state = dek_state.to_string();
            state.reported_states.push(dek_state.to_string());
            Ok(())
        }

        fn logout(&self, _token: &str) -> Result<(), AccountError> {
            Ok(())
        }

        fn me(&self, _token: &str) -> Result<MeReply, AccountError> {
            Ok(self.state.lock().unwrap().me_reply())
        }

        fn list_documents(&self, _token: &str) -> Result<Vec<ListedDocument>, AccountError> {
            let state = self.state.lock().unwrap();
            let mut out = Vec::new();
            for (&(tag, _), doc) in &state.docs {
                let kind = if tag == 1 {
                    SyncKind::Settings
                } else {
                    SyncKind::Hosts
                };
                out.push(ListedDocument {
                    kind,
                    version: doc.version,
                    size: doc.bytes.len() as u64,
                    sha256: doc.sha256.clone(),
                    crypto: doc.crypto,
                    created_at: "2026-11-27T10:00:00Z".to_string(),
                });
            }
            Ok(out)
        }

        fn upload_document(
            &self,
            _token: &str,
            kind: SyncKind,
            body: Vec<u8>,
            sha256: &str,
            _base_version: Option<i64>,
            crypto: u8,
        ) -> Result<DocumentReply, UploadError> {
            let mut state = self.state.lock().unwrap();
            if state.sync_key.is_set() && crypto == 1 {
                return Err(UploadError::Other(AccountError::CryptoUpgradeRequired));
            }
            state.uploaded_cryptos.push(crypto);
            let version = state.put_doc(kind, crypto, body.clone());
            Ok(DocumentReply {
                version,
                size: body.len() as u64,
                sha256: sha256.to_string(),
                created_at: "2026-11-27T10:00:00Z".to_string(),
                crypto: Some(crypto),
            })
        }

        fn download_document(
            &self,
            _token: &str,
            kind: SyncKind,
            version: i64,
        ) -> Result<DownloadedDocument, AccountError> {
            let state = self.state.lock().unwrap();
            let tag = FakeAccountState::kind_tag(kind);
            let doc = state
                .docs
                .get(&(tag, version))
                .ok_or_else(|| AccountError::BadRequest("not found".into()))?;
            Ok(DownloadedDocument {
                bytes: doc.bytes.clone(),
                crypto: doc.crypto,
            })
        }

        fn delete_document_version(
            &self,
            _token: &str,
            kind: SyncKind,
            version: i64,
        ) -> Result<(), AccountError> {
            let mut state = self.state.lock().unwrap();
            let tag = FakeAccountState::kind_tag(kind);
            state.docs.remove(&(tag, version));
            state.deleted_versions.push((kind, version));
            Ok(())
        }

        fn clear_legacy_documents(&self, _token: &str) -> Result<(), AccountError> {
            let mut state = self.state.lock().unwrap();
            state.legacy_cleared_calls += 1;
            state.docs.retain(|_, doc| doc.crypto != 1);
            Ok(())
        }
    }

    fn attach_fake_account(
        cx: &mut TestAppContext,
        workspace: &Entity<Workspace>,
        service: Arc<FakeAccountService>,
        dek_cache: shellrs::secrets::SharedDekCache,
    ) {
        cx.update(|cx| {
            let account = workspace.read(cx).account().clone();
            account.update(cx, |store, cx| {
                store.set_dek_cache(dek_cache);
                store.set_services(service, cx);
            });
        });
    }

    fn build_sync_key_for(password: &str) -> (Dek, String, SyncKey) {
        let dek = Dek::generate();
        let dek_salt = cloud_sync::generate_salt();
        let kek = cloud_sync::derive_key(password, &dek_salt).unwrap();
        let dek_ct = cloud_sync::wrap_dek(&kek, &dek).unwrap();
        let recovery_code = cloud_sync::generate_recovery_code();
        let rec_salt = cloud_sync::generate_salt();
        let rec_kek =
            cloud_sync::derive_recovery_key(recovery_code.normalized().as_str(), &rec_salt)
                .unwrap();
        let rec_ct = cloud_sync::wrap_dek_recovery(&rec_kek, &dek).unwrap();
        let key = SyncKey {
            version: 1,
            ciphertext: dek_ct,
            salt: dek_salt,
            recovery: Some(RecoveryKeyData {
                ciphertext: rec_ct,
                salt: rec_salt,
            }),
            set_at: "2026-11-27T10:00:00Z".to_string(),
        };
        (dek, recovery_code.formatted().to_string(), key)
    }

    #[gpui_kit::test]
    fn register_unlocks_immediately_and_requires_recovery_code_confirmation(
        cx: &mut TestAppContext,
    ) {
        let (handle, workspace) = open_workspace(cx);
        let (service, state) = FakeAccountService::new(FakeAccountState::new("alice", "init"));
        attach_fake_account(
            cx,
            &workspace,
            service,
            Arc::new(InMemoryDekCache::default()),
        );

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_action(Box::new(RegisterAccount), cx);
        })
        .unwrap();
        cx.run_until_parked();

        // Typing a weak password shows the weak-password hint.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-username", cx);
            window.input("alice", cx);
            window.click("account-password", cx);
            window.input("pass1234", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("account-password-weak-hint").visible());
            window.click("account-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // Registration succeeded -> unlocked immediately & one-time recovery dialog opened.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let account = workspace.read(cx).account().read(cx);
            assert!(account.is_signed_in());
            assert!(account.has_dek());
            assert_eq!(
                account.snapshot().cloud_sync_status,
                CloudSyncStatus::Unlocked
            );
            let display = window.find("account-recovery-code-display");
            assert!(display.visible());
            let shown_code = display.label().expect("recovery code display label");
            assert_eq!(shown_code.len(), 29);
            let groups: Vec<&str> = shown_code.split('-').collect();
            assert_eq!(groups.len(), 6);
            assert!(groups.iter().all(|g| g.len() == 4));
            assert!(cloud_sync::check_recovery_code(shown_code).is_ok());
            // Done button is disabled until "I saved it" is checked.
            assert!(!enabled(&window.find("account-recovery-done")));
            window.click("account-recovery-saved", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(enabled(&window.find("account-recovery-done")));
            window.click("account-recovery-done", cx);
        })
        .unwrap();
        cx.run_until_parked();

        let guard = state.lock().unwrap();
        assert_eq!(guard.registered_sync_keys.len(), 1);
        let uploaded = guard.registered_sync_keys[0].as_ref().unwrap();
        assert!(uploaded.recovery.is_some());
    }

    #[gpui_kit::test]
    fn login_unlocks_with_single_password_and_degrades_cleanly_without_keychain(
        cx: &mut TestAppContext,
    ) {
        let (handle, workspace) = open_workspace(cx);
        let (_dek, _code, sync_key) = build_sync_key_for("StrongPass#2026");
        let mut fake = FakeAccountState::new("bob", "StrongPass#2026");
        fake.sync_key = ServerSyncKey::Set(sync_key);
        let (service, _) = FakeAccountService::new(fake);
        // Simulate a machine without a system keychain.
        attach_fake_account(cx, &workspace, service, Arc::new(NoDekCache));

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_action(Box::new(SignInAccount), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-username", cx);
            window.input("bob", cx);
            window.click("account-password", cx);
            window.input("StrongPass#2026", cx);
            window.click("account-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let snap = workspace.read(cx).account().read(cx).snapshot();
            assert!(snap.signed_in);
            assert!(snap.dek_unlocked);
            assert!(!snap.keychain_available);
            assert_eq!(snap.cloud_sync_status, CloudSyncStatus::Unlocked);
            window.dispatch_action(Box::new(OpenAccountSettings), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("account-sync-key-status").visible());
            assert!(window.try_find("account-sync-password").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn legacy_server_missing_sync_key_shows_legacy_mode_without_error(cx: &mut TestAppContext) {
        let (handle, workspace) = open_workspace(cx);
        let mut fake = FakeAccountState::new("legacy", "StrongPass#2026");
        fake.sync_key = ServerSyncKey::Unsupported;
        let (service, _) = FakeAccountService::new(fake);
        attach_fake_account(
            cx,
            &workspace,
            service,
            Arc::new(InMemoryDekCache::default()),
        );

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_action(Box::new(SignInAccount), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-username", cx);
            window.input("legacy", cx);
            window.click("account-password", cx);
            window.input("StrongPass#2026", cx);
            window.click("account-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let snap = workspace.read(cx).account().read(cx).snapshot();
            assert_eq!(snap.cloud_sync_status, CloudSyncStatus::LegacyServer);
            window.dispatch_action(Box::new(OpenAccountSettings), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("account-sync-key-status").label(),
                Some("兼容模式")
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn needs_rewrap_stops_uploads_and_recovers_via_recovery_code(cx: &mut TestAppContext) {
        let (handle, workspace) = open_workspace(cx);
        // Server's DEK is wrapped with an older password, while login uses a new password.
        let (_dek, recovery_code, sync_key) = build_sync_key_for("OldPassword#2025");
        let mut fake = FakeAccountState::new("carol", "NewPassword#2026");
        fake.sync_key = ServerSyncKey::Set(sync_key);
        let (service, state) = FakeAccountService::new(fake);
        attach_fake_account(
            cx,
            &workspace,
            service,
            Arc::new(InMemoryDekCache::default()),
        );

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_action(Box::new(SignInAccount), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-username", cx);
            window.input("carol", cx);
            window.click("account-password", cx);
            window.input("NewPassword#2026", cx);
            window.click("account-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // Must enter NeedsRewrap, report needs_rewrap, and refuse uploads.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let snap = workspace.read(cx).account().read(cx).snapshot();
            assert_eq!(snap.cloud_sync_status, CloudSyncStatus::NeedsRewrap);
            assert!(!snap.dek_unlocked);
            window.dispatch_action(Box::new(OpenAccountSettings), cx);
            window.dispatch_action(Box::new(UploadCloudSyncNow), cx);
        })
        .unwrap();
        cx.run_until_parked();

        {
            let guard = state.lock().unwrap();
            assert!(guard.reported_states.contains(&"needs_rewrap".to_string()));
            assert!(guard.uploaded_cryptos.is_empty());
        }

        // The recovery action appears once, on the 恢复码 row. The key row now
        // offers both ways out: discard the cloud copy and rebuild, or reset
        // the login password (which also clears the cloud copy).
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("account-sync-key-status").label(),
                Some("封装失配")
            );
            assert!(window.find("account-recovery-entry").visible());
            assert!(window.find("account-reset-password").visible());
            assert!(window.find("account-discard-rebuild").visible());
            assert!(window.try_find("account-recover-with-code").is_none());
            assert!(window.try_find("account-sync-action-recover").is_none());
            assert!(window.try_find("account-sync-action-discard").is_none());
            window.dispatch_action(Box::new(RecoverWithCode), cx);
        })
        .unwrap();
        cx.run_until_parked();

        // Enter valid recovery code + current login password -> rewraps and unlocks.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-recover-code-input", cx);
            window.input(&recovery_code, cx);
            window.click("account-recover-password-input", cx);
            window.input("NewPassword#2026", cx);
            window.click("account-recover-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let snap = workspace.read(cx).account().read(cx).snapshot();
            assert_eq!(snap.cloud_sync_status, CloudSyncStatus::Unlocked);
            assert!(snap.dek_unlocked);
        })
        .unwrap();
        assert!(
            state
                .lock()
                .unwrap()
                .reported_states
                .iter()
                .any(|s| s.is_empty())
        );
    }

    /// 本机钥匙串里还有能用的 DEK 时，云端封装解不开不算失配：照常解锁，并用刚被
    /// 登录验证过的口令把云端封装重封回来，别的设备才解得开。
    #[gpui_kit::test]
    fn login_prefers_the_cached_dek_and_rewraps_the_cloud_wrap(cx: &mut TestAppContext) {
        let (handle, workspace) = open_workspace(cx);
        // 云端那份用另一串密码封装，正是 11-28 那次事故留下的状态。
        let (dek, _code, stale_key) = build_sync_key_for("SomeOtherPassword");
        let mut fake = FakeAccountState::new("carol", "NewPassword#2026");
        fake.sync_key = ServerSyncKey::Set(stale_key.clone());
        let (service, state) = FakeAccountService::new(fake);
        let cache: shellrs::secrets::SharedDekCache = Arc::new(InMemoryDekCache::default());
        cache
            .set("carol", dek.to_base64().as_str())
            .expect("cache the dek");
        attach_fake_account(cx, &workspace, service, cache);

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_action(Box::new(SignInAccount), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-username", cx);
            window.input("carol", cx);
            window.click("account-password", cx);
            window.input("NewPassword#2026", cx);
            window.click("account-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let snap = workspace.read(cx).account().read(cx).snapshot();
            assert!(snap.signed_in);
            assert!(snap.dek_unlocked, "钥匙串里的 DEK 应该直接解锁");
            assert_eq!(snap.cloud_sync_status, CloudSyncStatus::Unlocked);
        })
        .unwrap();

        let guard = state.lock().unwrap();
        // 本机开得了，就不该对外报失配，把别的设备一起按住。
        assert!(!guard.reported_states.iter().any(|s| s == "needs_rewrap"));
        // 云端封装已按刚验过的口令重封：换台设备登录解得开同一份 DEK。
        let ServerSyncKey::Set(rewrapped) = &guard.sync_key else {
            panic!("sync key should still be set");
        };
        assert_ne!(rewrapped.ciphertext, stale_key.ciphertext);
        let kek = cloud_sync::derive_key("NewPassword#2026", &rewrapped.salt).unwrap();
        assert!(cloud_sync::unwrap_dek(&kek, &rewrapped.ciphertext).unwrap() == dek);
    }

    /// 失配状态下「丢弃并重建」真的能走通：服务端验口令、清空云端，客户端用同一份
    /// 口令建新密钥，再把本机数据传上去。
    #[gpui_kit::test]
    fn discard_rebuild_clears_an_unopenable_cloud_copy(cx: &mut TestAppContext) {
        let (handle, workspace) = open_workspace(cx);
        let (_dek, _code, stale_key) = build_sync_key_for("SomeOtherPassword");
        let mut fake = FakeAccountState::new("carol", "NewPassword#2026");
        fake.sync_key = ServerSyncKey::Set(stale_key);
        // 云端还有一份旧文档，丢弃之后必须一起消失。
        fake.put_doc(SyncKind::Hosts, 2, b"old ciphertext".to_vec());
        let (service, state) = FakeAccountService::new(fake);
        attach_fake_account(
            cx,
            &workspace,
            service,
            Arc::new(InMemoryDekCache::default()),
        );

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_action(Box::new(SignInAccount), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-username", cx);
            window.input("carol", cx);
            window.click("account-password", cx);
            window.input("NewPassword#2026", cx);
            window.click("account-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                workspace
                    .read(cx)
                    .account()
                    .read(cx)
                    .snapshot()
                    .cloud_sync_status,
                CloudSyncStatus::NeedsRewrap
            );
            window.dispatch_action(Box::new(OpenAccountSettings), cx);
            window.dispatch_action(Box::new(DiscardAndRebuildCloudSync), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-discard-login-password", cx);
            window.input("NewPassword#2026", cx);
            window.click("account-discard-confirm", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-discard-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("ok", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let snap = workspace.read(cx).account().read(cx).snapshot();
            assert_eq!(snap.cloud_sync_status, CloudSyncStatus::Unlocked);
            assert!(snap.dek_unlocked);
        })
        .unwrap();

        let guard = state.lock().unwrap();
        assert_eq!(guard.discarded, 1, "应该走服务端的丢弃模式");
        assert!(guard.sync_key.is_set(), "丢弃之后要建回一份新密钥");
        // 丢弃已经清空了云端，不必再单独删旧版文档。
        assert_eq!(guard.legacy_cleared_calls, 0);
        assert!(guard.uploaded_cryptos.contains(&2));
        assert!(guard.docs.values().all(|doc| doc.crypto == 2));
    }

    #[gpui_kit::test]
    fn legacy_crypto1_discard_requires_checkbox_and_second_confirmation(cx: &mut TestAppContext) {
        let (handle, workspace) = open_workspace(cx);
        let mut fake = FakeAccountState::new("dave", "StrongPass#2026");
        fake.sync_key = ServerSyncKey::Unset;
        let legacy_key = cloud_sync::derive_key("OldSyncPass", &fake.sync_salt).unwrap();
        let sealed = cloud_sync::seal(&legacy_key, b"{}").unwrap();
        fake.put_doc(SyncKind::Hosts, 1, sealed);
        let (service, state) = FakeAccountService::new(fake);
        attach_fake_account(
            cx,
            &workspace,
            service,
            Arc::new(InMemoryDekCache::default()),
        );

        // Sign in and enable cloud sync -> detects crypto=1 legacy doc.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_action(Box::new(SignInAccount), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-username", cx);
            window.input("dave", cx);
            window.click("account-password", cx);
            window.input("StrongPass#2026", cx);
            window.click("account-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // Wrong old sync password fails migration without silently clearing cloud data.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_action(Box::new(MigrateCloudSync), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-migrate-old-password", cx);
            window.input("WrongOldPass", cx);
            window.click("account-migrate-login-password", cx);
            window.input("StrongPass#2026", cx);
            window.click("account-migrate-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(state.lock().unwrap().legacy_cleared_calls, 0);

        // Now choose Discard & Rebuild: commit disabled until checkbox is ticked.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_action(Box::new(DiscardAndRebuildCloudSync), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(!enabled(&window.find("account-discard-commit")));
            window.click("account-discard-login-password", cx);
            window.input("StrongPass#2026", cx);
            window.click("account-discard-confirm", cx);
        })
        .unwrap();
        cx.run_until_parked();

        // Clicking commit opens the SECOND confirmation dialog; cloud is NOT cleared yet!
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(enabled(&window.find("account-discard-commit")));
            window.click("account-discard-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(state.lock().unwrap().legacy_cleared_calls, 0);

        // Confirm the second AlertDialog -> clears legacy crypto=1, creates DEK, uploads crypto=2.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("ok", cx);
        })
        .unwrap();
        cx.run_until_parked();

        let guard = state.lock().unwrap();
        assert_eq!(guard.legacy_cleared_calls, 1);
        assert!(guard.sync_key.is_set());
        assert!(guard.uploaded_cryptos.contains(&2));
    }

    #[gpui_kit::test]
    fn change_password_rewraps_dek_signs_out_and_reopens_login(cx: &mut TestAppContext) {
        let (handle, workspace) = open_workspace(cx);
        let (_dek, _code, sync_key) = build_sync_key_for("InitialPass#2026");
        let mut fake = FakeAccountState::new("erin", "InitialPass#2026");
        fake.sync_key = ServerSyncKey::Set(sync_key);
        let (service, state) = FakeAccountService::new(fake);
        attach_fake_account(
            cx,
            &workspace,
            service,
            Arc::new(InMemoryDekCache::default()),
        );

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_action(Box::new(SignInAccount), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-username", cx);
            window.input("erin", cx);
            window.click("account-password", cx);
            window.input("InitialPass#2026", cx);
            window.click("account-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_action(Box::new(ChangeAccountPassword), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-password-current", cx);
            window.input("InitialPass#2026", cx);
            window.click("account-password-new", cx);
            window.input("RotatedPass#2027", cx);
            window.click("account-password-repeat", cx);
            window.input("RotatedPass#2027", cx);
            window.click("account-password-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(!workspace.read(cx).account().read(cx).is_signed_in());
            // 服务端作废了全部会话，账号已经签出，登录框应当自动重新拉起，
            // 用户不必再自己点一次「登录」。拉起来的是登录那一半，不是注册。
            assert!(window.try_find("account-username").is_some());
            assert!(window.try_find("account-email").is_none());
        })
        .unwrap();

        let guard = state.lock().unwrap();
        assert_eq!(guard.password, "RotatedPass#2027");
        assert_eq!(guard.password_change_sync_keys.len(), 1);
        let sent = guard.password_change_sync_keys[0].as_ref().unwrap();
        // Change password must not overwrite recovery_*.
        assert!(sent.recovery.is_none());
    }

    #[gpui_kit::test]
    fn legacy_crypto1_migration_succeeds_and_cleans_v1(cx: &mut TestAppContext) {
        let (handle, workspace) = open_workspace(cx);
        let mut fake = FakeAccountState::new("frank", "StrongPass#2026");
        fake.sync_key = ServerSyncKey::Unset;
        let legacy_key = cloud_sync::derive_key("OldSyncPass", &fake.sync_salt).unwrap();
        let sealed = cloud_sync::seal(&legacy_key, b"{}").unwrap();
        let old_ver = fake.put_doc(SyncKind::Hosts, 1, sealed);
        let (service, state) = FakeAccountService::new(fake);
        attach_fake_account(
            cx,
            &workspace,
            service,
            Arc::new(InMemoryDekCache::default()),
        );

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_action(Box::new(SignInAccount), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-username", cx);
            window.input("frank", cx);
            window.click("account-password", cx);
            window.input("StrongPass#2026", cx);
            window.click("account-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_action(Box::new(MigrateCloudSync), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-migrate-old-password", cx);
            window.input("OldSyncPass", cx);
            window.click("account-migrate-login-password", cx);
            window.input("StrongPass#2026", cx);
            window.click("account-migrate-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();

        let guard = state.lock().unwrap();
        assert!(guard.sync_key.is_set());
        assert!(guard.uploaded_cryptos.contains(&2));
        assert!(guard.deleted_versions.contains(&(SyncKind::Hosts, old_ver)));
        assert!(guard.docs.values().all(|doc| doc.crypto == 2));
    }

    #[gpui_kit::test]
    fn admin_disabled_sync_greys_out_sync_controls(cx: &mut TestAppContext) {
        let (handle, workspace) = open_workspace(cx);
        let (_dek, _code, sync_key) = build_sync_key_for("StrongPass#2026");
        let mut fake = FakeAccountState::new("grace", "StrongPass#2026");
        fake.sync_key = ServerSyncKey::Set(sync_key);
        fake.sync_enabled = false;
        let (service, _) = FakeAccountService::new(fake);
        attach_fake_account(
            cx,
            &workspace,
            service,
            Arc::new(InMemoryDekCache::default()),
        );

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_action(Box::new(SignInAccount), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("account-username", cx);
            window.input("grace", cx);
            window.click("account-password", cx);
            window.input("StrongPass#2026", cx);
            window.click("account-commit", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_action(Box::new(OpenAccountSettings), cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("account-sync-key-status").label(),
                Some("管理员已停用云同步")
            );
            assert!(!enabled(&window.find("account-upload")));
        })
        .unwrap();
    }
}
