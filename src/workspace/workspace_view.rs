use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Root, Sizable as _, TitleBar, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    dialog::{DialogButtonProps, DialogClose, DialogFooter},
    dock::{DockArea, DockEvent, DockLayout, DockPlacement, PanelId, TabGroup, panel_handle},
    form::{Field, Form},
    h_flex,
    input::{Input, InputContentType, InputState},
    notification::Notification,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::editors::describe_files;
use super::front::follow_focus;
use crate::account::{
    AccountEvent, AccountStore, HttpAccountService, LoginMode, ProfileChange, RollbackNotice,
    SyncKeyOp, SyncKind, UploadOutcome, account_error, cloud_sync, open_change_email_dialog,
    open_change_password_dialog, open_create_sync_key_dialog, open_discard_and_rebuild_dialog,
    open_login_dialog, open_migrate_dialog, open_nickname_dialog, open_recover_with_code_dialog,
    open_recovery_code_dialog, open_rollback_confirm_dialog, open_rotate_recovery_dialog,
    upload_error,
};
use crate::analytics::{Analytics, AnalyticsServices, Counter};
use crate::app::ExplorerDispatch as _;
use crate::app::{
    CenterTab, ChangeAccountAvatar, ChangeAccountEmail, ChangeAccountPassword, ClearTerminal,
    CloseActiveTab, CloseEditor, CloseExplorer, CloseLocalTerminal, CloseSettings, CloseTabs,
    CloseTerminal, CloudConfirmOverwrite, CloudKeepBoth, CloudMerge, CloudTakeCloud,
    CloudTakeLocal, CollapseAllGroups, ConfirmCloudRollback, ConnectGroup, ConnectHost,
    ConnectHosts, CopyAgentSkill, CopyBridgePath, CopyHostAddress, CopyHostAddresses, CopyHostId,
    CopyHostIds, CopyTerminal, CreateSyncKey, DeleteGroup, DeleteHost, DeleteHosts,
    DiscardAndRebuildCloudSync, DisconnectTerminal, DismissTerminalFind, DuplicateHost,
    DuplicateHosts, DuplicateTerminal, EditAccountNickname, EditHost, ExpandAllGroups,
    ExplorerAction, ExplorerCommand, ExplorerShortcut, FindInTerminal, FindNextInTerminal,
    FindPreviousInTerminal, FocusSearch, InstallAgentSkill, InstallBridge, InstallCliCommand,
    MaximizeWindow, MigrateCloudSync, MoveHostNode, NewChildGroup, NewGroup, NewHost,
    NewHostInGroup, NewLocalTerminal, NewTemporaryConnection, OpenAccountSettings, OpenExplorer,
    OpenExplorerHosts, OpenSettings, PasteTerminal, QuickConnect, ReconnectTerminal,
    RecoverWithCode, RefreshBridgeIntegration, RefreshCliIntegration, RegisterAccount,
    RemoveAccountAvatar, RemoveAgentSkill, RemoveBridge, RemoveCliCommand, RenameExplorer,
    RenameGroup, RenameTerminal, ResetAccountPassword, RestartLocalTerminal, RestoreWindow,
    RotateRecoveryCode, SelectAllTerminal, SendBreak, SetCloudSync, SetFileSizeFormat,
    ShowOrHideApp, SignInAccount, SignOutAccount, ToggleHiddenFiles, ToggleHostDetails,
    ToggleHostPanel, ToggleTheme, ToolKind, UploadCloudSyncNow, ZoomIn, ZoomOut, ZoomReset,
    ZoomTerminalIn, ZoomTerminalOut, ZoomTerminalReset,
};
use crate::assistant::panel::AssistantPanel;
use crate::bridge::{BridgeIntegration, BridgePaths};
use crate::cli::{CliIntegration, CliServer, IntegrationPaths, SshCliBackend};
use crate::connection::{
    ConnectionPrompt, ConnectionPromptField, ConnectionPromptKind, ConnectionPromptReply,
    ConnectionSecret, SharedConnectionTester,
};
use crate::credential::CredentialPanel;
use crate::editor::{EditorId, EditorPanel};
use crate::explorer::{
    ExplorerId, ExplorerPanel, ExplorerPanelEvent, PreviewKind, confirm_close_transfer,
};
use crate::forward::{
    ForwardManager, ForwardManagerEvent, ForwardPanel, SharedForwardTransportProvider,
    SshForwardTransportProvider,
};
use crate::host::{
    ConnectionState, Dependents, ForwardId, GroupId, Host, HostConnection, HostId, HostLogin,
    HostNode, HostOs, HostPanel, HostStore, HostStoreEvent, Route, SavedTerminal, SavedTerminalId,
    confirm_delete_group, confirm_delete_host, confirm_delete_hosts, open_group_dialog,
    open_host_dialog, open_quick_connect_dialog, open_temporary_connection_dialog,
};
use crate::i18n::{t, tn};
use crate::settings::{
    Appearance, DEFAULT_INTERFACE_FONT_SIZE, Integrations, SettingsPanel, SettingsPanelEvent,
    SettingsStore, SettingsStoreEvent, WindowSettings,
};
use crate::sftp::{
    SftpRoute, SharedLocalDirectoryProvider, SharedSftpTransportProvider, SshSftpTransportProvider,
    SystemLocalDirectoryProvider, TransferDirection,
};
use crate::shared::{commit_footer, confirm_danger, open_rename_tab_dialog};
use crate::ssh::{
    authentication_fields, authentication_instructions, authentication_title,
    unknown_host_description,
};
use crate::sync::{SyncEvent, SyncService};
use crate::terminal::{
    DEFAULT_FONT_SIZE, HostTerminalTransports, LocalPtyTransportProvider, LocalTerminalId,
    LocalTerminalPanel, LocalTerminalPanelEvent, RemoteTerminalId, SavedName, SearchDirection,
    SharedLocalTerminalTransportProvider, SharedRemoteTerminalTransportProvider,
    SharedSerialTerminalTransportProvider, SharedTelnetTerminalTransportProvider,
    SharedTerminalTransportFactory, TerminalCopy, TerminalPanel, TerminalPanelEvent, TerminalView,
};
use crate::update::{UpdateServices, Updater, UpdaterEvent};

use super::{
    compose::COMPOSE_HEIGHT,
    compose_pane::ComposePane,
    dock_skin::WorkspaceDockSkin,
    recent_hosts::RecentHosts,
    sidebar::Sidebar,
    sidebar_widths::opening_widths,
    status_bar::WorkspaceStatus,
    title_bar::{SwitchEnd, render_sidebar_toggle, render_title_bar},
    tool_sidebar::{ToolSidebar, render_tool_switch},
    tools::set_right_dock_open,
    window_state::{WindowState, window_placement},
};

const DOCK_ID: &str = "shellas-dock";
const DOCK_VERSION: usize = 1;
/// How far the zoom keys move 界面字号 a press, in pixels.
const INTERFACE_ZOOM_STEP: f32 = 2.;
/// Paint order of the notification layer. gpui-base draws a dialog, backdrop
/// and all, deferred at priority `10 + its layer` (the dock skin's start page
/// at 0); anything lower lands under the backdrop, dimmed, and a click on it
/// hits the backdrop. Just below popups (`POPUP_PRIORITY`) keeps a
/// notification above any stack of dialogs without covering an open menu.
const NOTIFICATION_PRIORITY: usize = gpui_kit::base::POPUP_PRIORITY - 1;
/// How long after a local change the automatic cloud sync starts: long
/// enough that a burst of changes (typing in a form, dragging a host) syncs
/// once, short enough that it lands while the person is still there.
const AUTO_SYNC_DELAY: std::time::Duration = std::time::Duration::from_millis(1500);
/// Show a notification from code that runs while the window is still being
/// built: loading what is on disk, starting the services.
///
/// Notifications belong to the window's `Root`, which is only in place once
/// the closure that builds the window has returned; pushing one before that
/// panics. Deferred, it arrives as soon as the window is there.
pub fn notify_once_open(notification: Notification, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| {
        window.push_notification(notification, cx)
    });
}

/// Say how many of a batch were left out because they cannot connect, so a
/// skipped host is not silently dropped.
fn notify_skipped(skipped: usize, window: &mut Window, cx: &mut App) {
    if skipped > 0 {
        window.push_notification(
            Notification::warning(tn!("workspace.batch.skipped", skipped)),
            cx,
        );
    }
}

/// Every group's full path, spelled with plain slashes as a cloud document
/// spells it, and the group it names.
fn local_group_paths(store: &HostStore) -> std::collections::HashMap<String, GroupId> {
    fn walk(
        groups: &[crate::host::HostGroup],
        parent: Option<GroupId>,
        prefix: &str,
        out: &mut std::collections::HashMap<String, GroupId>,
    ) {
        for group in groups.iter().filter(|group| group.parent == parent) {
            let path = if prefix.is_empty() {
                group.name.to_string()
            } else {
                format!("{prefix}/{}", group.name)
            };
            out.insert(path.clone(), group.id);
            walk(groups, Some(group.id), &path, out);
        }
    }
    let mut paths = std::collections::HashMap::new();
    walk(store.groups(), None, "", &mut paths);
    paths
}

/// Window options for the main workspace window: where it was last, as much
/// of it as 设置 › 应用 › 窗口 remembers.
pub fn window_options(
    saved: Option<&WindowState>,
    settings: WindowSettings,
    cx: &mut App,
) -> WindowOptions {
    let (window_bounds, display_id) = window_placement(saved, settings, cx);
    WindowOptions {
        window_bounds: Some(window_bounds),
        display_id,
        // Window geometry is a platform boundary; `px` is the API's unit.
        window_min_size: Some(gpui_kit::Size {
            width: px(960.),
            height: px(600.),
        }),
        app_id: Some(crate::app::DESKTOP_APP_ID.into()),
        ..TitleBar::window_options()
    }
}

/// Who a connection question belongs to, and so who gets the answer. The
/// number tells one connection attempt of the owner from the next: an answer
/// to a question of an attempt that is over is dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PromptOwner {
    Terminal(RemoteTerminalId),
    Sftp(ExplorerId, u64),
    Forward(ForwardId, u64),
}

/// The main window content: title bar above the dock, status bar below.
///
/// Owns the host store, the dock and the registry of open per-host
/// panels, and handles every application action.
pub struct Workspace {
    pub(super) broadcast: super::terminal_groups::TerminalBroadcast,
    /// 撰写窗格, in the bottom dock while it shows.
    pub(super) compose: Entity<ComposePane>,
    /// How tall 撰写窗格 was last: it opens again so.
    pub(super) compose_height: Pixels,
    pub(super) store: Entity<HostStore>,
    pub(super) dock_area: Entity<DockArea>,
    pub(super) skin: Rc<WorkspaceDockSkin>,
    /// The left dock's panel: the host tree or the forward list.
    pub(super) sidebar: Entity<Sidebar>,
    /// The right dock's panel: the tools for the host of the tab in front.
    pub(super) tools: Entity<ToolSidebar>,
    pub(super) host_panel: Entity<HostPanel>,
    /// The port forwards that are running, each on a connection of its own.
    pub(super) forwards: Entity<ForwardManager>,
    /// The start page the dock skin shows while the center has no tab.
    recent: Entity<RecentHosts>,
    pub(super) terminals: HashMap<RemoteTerminalId, Entity<TerminalPanel>>,
    /// SFTP tabs; a host can have several, like terminals. The right
    /// sidebar's 文件 are here too, so commands, questions and editors reach
    /// them the same way.
    pub(super) explorers: HashMap<ExplorerId, Entity<ExplorerPanel>>,
    /// Each remote terminal's 文件, once shown: on the terminal's own
    /// connection, and gone with the terminal.
    pub(super) file_sidebars: HashMap<RemoteTerminalId, ExplorerId>,
    /// 目录跟随: what each terminal's current connection was found to be.
    pub(super) directory_follow: HashMap<RemoteTerminalId, super::follow::FollowState>,
    pub(super) local_terminals: HashMap<LocalTerminalId, Entity<LocalTerminalPanel>>,
    /// The local terminals kept in 项目, by the tab each is open in.
    pub(super) saved_terminals: HashMap<LocalTerminalId, SavedTerminalId>,
    /// The saved terminal's tab in front last, for the next launch to put
    /// in front again.
    pub(super) front_saved_terminal: Option<LocalTerminalId>,
    /// The settings tab, while it is open. There is only ever one.
    settings_tab: Option<Entity<SettingsPanel>>,
    /// What the settings tab edits; the workspace applies it to the window.
    settings: Entity<SettingsStore>,
    /// The optional account. Signed out by default, and the only state on a
    /// machine with no network: it adds cloud sync and the profile, and
    /// gates nothing.
    pub(super) account: Entity<AccountStore>,
    /// Where the `shellas` command and the agent skills go, and whether
    /// they are there. No paths in UI tests, so nothing reaches the home
    /// directory unless a test hands it a temporary one.
    cli_integration: Entity<CliIntegration>,
    /// What of the bastion bridge is deployed into the data directory, and
    /// whether it is this build's. No paths in UI tests, so nothing reaches
    /// the real data directory unless a test hands it a temporary one.
    bridge: Entity<BridgeIntegration>,
    /// Answers the `shellas` command. Production only: UI tests never
    /// listen on the real socket.
    pub(super) cli_server: Option<CliServer>,
    pub(super) locked_links: Vec<crate::cli::OpenLink>,
    /// Looks for, downloads and installs newer versions. Without services
    /// in UI tests, so it never reaches the network unless a test hands it
    /// fakes.
    pub(super) updater: Entity<Updater>,
    /// The version whose update dialog was opened on its own. It is
    /// announced once; closing the dialog is an answer.
    pub(super) announced_update: Option<String>,
    /// The once-per-launch cloud sync has been started (or skipped because
    /// cloud sync is off), so a later resume event does not start another.
    startup_cloud_sync: bool,
    pending_rollback: Option<(SyncKind, i64, i64)>,
    /// What the last automatic sync was about to send, as a digest: a change
    /// that does not alter either document (a terminal connecting, a group
    /// expanded) must not start a sync.
    cloud_sync_digest: Option<String>,
    /// The debounce of an automatic sync: a burst of changes syncs once.
    cloud_sync_timer: Option<Task<()>>,
    /// True while applying cloud/merged documents into local stores so the
    /// resulting store notifications do not re-trigger another sync.
    applying_cloud_sync: bool,
    /// True when local edits occurred while a sync/upload was in flight; once
    /// the current sync finishes, a fresh sync runs from the latest local state.
    cloud_sync_dirty: bool,
    /// Whether the first successful sync after sign-in has already shown a
    /// toast notification; subsequent background syncs stay silent.
    cloud_sync_notified_this_session: bool,
    /// True when the user explicitly clicked 「立即同步」 so the result is
    /// always announced.
    cloud_sync_manual_requested: bool,
    /// 同步. Without services in UI tests, so it never reaches a folder
    /// unless a test hands it a store.
    pub(super) sync: Entity<SyncService>,
    /// 匿名使用统计. Production only, like the CLI server: UI tests hand in
    /// one that only records.
    pub(super) analytics: Option<super::analytics::Reporting>,
    local_terminal_provider: SharedLocalTerminalTransportProvider,
    host_terminals: HostTerminalTransports,
    sftp_provider: SharedSftpTransportProvider,
    pub(super) local_directory_provider: SharedLocalDirectoryProvider,
    /// Backs the host dialog's 「测试连接」.
    connection_tester: SharedConnectionTester,
    next_remote_terminal_id: u64,
    next_local_terminal_id: u64,
    next_explorer_id: u64,
    /// The center tab in front: shown most recently, or, with the center
    /// split, the one the focus went into last (see `front.rs`).
    /// `CloseActiveTab` closes it. Changed through `set_active_tab`, which
    /// brings the right sidebar in line.
    pub(super) active_tab: Option<CenterTab>,
    /// The terminal the right sidebar goes with while it shows: the last
    /// one in front, SSH or local. Another tab in front of the other half
    /// of a split leaves it be.
    pub(super) tool_target_choice: Option<super::tools::ToolTarget>,
    /// The right sidebar's tool for the terminals of a host deleted while
    /// they are open: the store no longer has the host to keep it on.
    pub(super) deleted_host_tools: HashMap<HostId, ToolKind>,
    pub(super) prompt_queue: VecDeque<(PromptOwner, HostId, ConnectionPrompt)>,
    pub(super) active_prompt: Option<(PromptOwner, HostId, u64)>,
    /// Dispatch target for the title bar and start page: actions sent to it
    /// reach the workspace handlers whatever is focused.
    pub(super) focus_handle: FocusHandle,
    /// Editor tabs, one per file.
    pub(super) editors: HashMap<EditorId, Entity<EditorPanel>>,
    pub(super) next_editor_id: u64,
    /// When each terminal last notified, of each kind, keyed by
    /// `notices::notice_tag` and the kind.
    pub(super) notice_times: HashMap<String, std::time::Instant>,
    /// The pending write of the window's size and place, see
    /// `window_state.rs`.
    pub(super) window_state_save: Option<Task<()>>,
    /// The sidebars' widths as the settings last had them from this
    /// workspace, and the pending write of new ones; see
    /// `sidebar_widths.rs`.
    pub(super) sidebar_widths: crate::settings::SidebarWidths,
    pub(super) sidebar_widths_save: Option<Task<()>>,
    /// Where the title bar's list switch ends, for the sidebar toggle.
    pub(super) switch_end: SwitchEnd,
    /// Where 导入 reads `~/.ssh/config` and `known_hosts`. Production only:
    /// UI tests hand in a temporary one, so nothing reads the home
    /// directory.
    pub(super) ssh_dir: Option<PathBuf>,
    pub(super) _subscriptions: Vec<Subscription>,
}

impl Workspace {
    /// `store` is built by `main` from the database on disk, and by the UI
    /// tests from `HostStore::seed`; `settings` likewise from the settings
    /// file, or kept in memory.
    pub fn new(
        store: Entity<HostStore>,
        settings: Entity<SettingsStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_cli_server(store, settings, None, window, cx)
    }

    /// Take over the activation listener reserved by the startup password gate.
    pub fn new_with_cli_server(
        store: Entity<HostStore>,
        settings: Entity<SettingsStore>,
        server: Option<CliServer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let connector = crate::ssh::SshConnector::new(
            crate::app::data_dir().join("known_hosts"),
            crate::secrets::KeychainSource::shared(store.read(cx).secrets()),
        );
        let remote = Arc::new(crate::ssh::SshTerminalTransportProvider::with_connector(
            connector.clone(),
        ));
        let tester = Arc::new(crate::ssh::SshConnectionTester::new(connector.clone()));
        let sftp: SharedSftpTransportProvider = Arc::new(SshSftpTransportProvider::new(
            connector.clone(),
            crate::app::data_dir().join("upload-resume"),
            crate::app::data_dir().join("download-resume"),
        ));
        let forward = Arc::new(SshForwardTransportProvider::new(connector.clone()));
        let mut this = Self::new_with_services(
            store,
            settings,
            remote,
            Arc::new(crate::telnet::TelnetTransportProvider::new(
                connector.clone(),
            )),
            Arc::new(crate::serial::SerialTransportProvider),
            Arc::new(LocalPtyTransportProvider),
            sftp.clone(),
            Arc::new(SystemLocalDirectoryProvider),
            tester,
            forward,
            window,
            cx,
        );
        this.ssh_dir = dirs::home_dir().map(|home| home.join(".ssh"));
        this.cli_integration.update(cx, |integration, cx| {
            integration.set_paths(IntegrationPaths::system(), cx);
            integration.update_outdated(cx);
        });
        this.bridge.update(cx, |bridge, cx| {
            bridge.set_paths(BridgePaths::system(), cx);
        });
        let secrets = this.store.read(cx).secrets();
        let backend = Arc::new(SshCliBackend::new(connector, sftp, secrets));
        let server = match server {
            Some(server) => {
                server.set_backend(backend);
                Ok(server)
            }
            None => CliServer::start(crate::app::cli_socket_path(), backend),
        };
        match server {
            Ok(server) => {
                this.cli_server = Some(server);
                this.serve_cli(window, cx);
                this.serve_cli_runs(window, cx);
            }
            Err(error) => notify_once_open(
                Notification::error(error.to_string()).title(t!("workspace.cli.start_failed")),
                window,
                cx,
            ),
        }
        this.sync_cli_server(cx);
        this.remember_window(crate::app::window_state_path(), window, cx);
        this.compose.update(cx, |pane, _| {
            pane.keep_history(crate::app::compose_history_path())
        });
        let bundle = cx.app_path().ok();
        this.updater.update(cx, |updater, cx| {
            updater.set_services(UpdateServices::system(bundle), cx);
            updater.start(cx);
        });
        this.sync.update(cx, |sync, cx| {
            sync.set_services(crate::sync::system_services(), cx)
        });
        this.account.update(cx, |account, cx| {
            account.attach(crate::app::account_path().ok(), cx);
            account.set_services(Arc::new(HttpAccountService::system()), cx);
        });
        if let Some(services) = AnalyticsServices::system() {
            let enabled = this.settings.read(cx).settings().analytics.enabled;
            this.set_analytics(Analytics::start(services, enabled), window, cx);
            this.report_started(cx);
            this.count_automatic_forwards(cx);
        }
        this
    }

    /// Tell the CLI server what it may use: whether 启用外部 CLI is on, and
    /// the hosts as they are now.
    fn sync_cli_server(&self, cx: &App) {
        if let Some(server) = &self.cli_server {
            let ready =
                crate::app_lock::AppLock::global(cx).is_none_or(|lock| lock.read(cx).is_ready());
            server.set_enabled(
                ready
                    && self
                        .settings
                        .read(cx)
                        .settings()
                        .is_external_cli_allowed(crate::app_lock::is_locked(cx)),
            );
            server.set_hosts(self.store.read(cx));
        }
    }

    /// Inject every filesystem and transport service; tests require neither a server nor a keychain.
    // One parameter per injected service, which is the point of this
    // constructor; bundling them would only move the list elsewhere.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_services(
        store: Entity<HostStore>,
        settings: Entity<SettingsStore>,
        remote_terminal_provider: SharedRemoteTerminalTransportProvider,
        telnet_terminal_provider: SharedTelnetTerminalTransportProvider,
        serial_terminal_provider: SharedSerialTerminalTransportProvider,
        local_terminal_provider: SharedLocalTerminalTransportProvider,
        sftp_provider: SharedSftpTransportProvider,
        local_directory_provider: SharedLocalDirectoryProvider,
        connection_tester: SharedConnectionTester,
        forward_provider: SharedForwardTransportProvider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let host_terminals = HostTerminalTransports {
            ssh: remote_terminal_provider,
            telnet: telnet_terminal_provider,
            serial: serial_terminal_provider,
        };
        let recent = cx.new(|cx| RecentHosts::new(store.clone(), focus_handle.clone(), cx));
        let compose =
            cx.new(|cx| ComposePane::new(store.clone(), focus_handle.clone(), window, cx));
        let (dock_area, skin) = WorkspaceDockSkin::dock_area(
            DOCK_ID,
            Some(DOCK_VERSION),
            recent.clone().into(),
            focus_handle.clone(),
            window,
            cx,
        );
        let host_panel = cx.new(|cx| HostPanel::new(store.clone(), window, cx));
        let forwards = cx.new(|cx| ForwardManager::new(store.clone(), forward_provider, cx));
        let update_settings = settings.read(cx).settings().update.clone();
        let updater = cx.new(|cx| {
            let mut updater = Updater::new();
            updater.set_channel(update_settings.channel, cx);
            updater
        });
        let sync_location = settings.read(cx).settings().sync.location.clone();
        let sync = cx.new(|cx| {
            let mut sync = SyncService::new(store.clone(), cx);
            sync.set_location(sync_location, cx);
            sync
        });
        // No path and no service in tests: the account stays signed out and
        // offline, which is exactly what the local features need.
        let account = cx.new(|cx| AccountStore::new(None, store.read(cx).secrets(), cx));
        let forward_panel = cx.new(|cx| {
            ForwardPanel::new(
                store.clone(),
                forwards.clone(),
                focus_handle.clone(),
                window,
                cx,
            )
        });
        let credential_panel =
            cx.new(|cx| CredentialPanel::new(store.clone(), focus_handle.clone(), window, cx));
        let sidebar = cx.new(|_| Sidebar::new(host_panel.clone(), forward_panel, credential_panel));
        let tools = cx.new(|cx| {
            ToolSidebar::new(
                store.clone(),
                settings.clone(),
                account.clone(),
                focus_handle.clone(),
                window,
                cx,
            )
        });
        // Start with focus in the host panel so window-level actions have a
        // dispatch path. The workspace's own handle is never focused: the
        // dialog layer is its child, and a focused ancestor would keep the
        // dialog's focus trap from taking focus.
        let panel_focus = host_panel.read(cx).focus_handle(cx);
        window.focus(&panel_focus, cx);
        // Before the first frame, so a dark theme never starts out light.
        crate::settings::apply(settings.read(cx).settings(), window, cx);

        let mut sidebar_width = dock_area.read(cx).dock_size(DockPlacement::Left);
        let mut subscriptions = vec![
            // What the saved terminals show, for the next launch to draw: the
            // workspace goes with its window, as ShellRS quits (and on
            // Windows and Linux as the window closes, before it quits).
            // So are the sidebars' widths, if a drag has not settled.
            cx.on_release(|this, cx| {
                this.keep_on_close(cx);
                this.save_sidebar_widths(cx);
            }),
            // Neither sidebar is dragged narrower than its minimum, nor
            // 撰写窗格 lower than a line or two.
            cx.observe_in(&dock_area, window, move |this, area, window, cx| {
                this.hold_sidebar_widths(window, cx);
                this.hold_compose_height(window, cx);
                this.remember_sidebar_widths(cx);
                // Keep every entry point, including search and the list
                // switches that reopen the sidebar, for the next launch.
                let collapsed = !area.read(cx).is_dock_open(DockPlacement::Left);
                if this.settings.read(cx).settings().sidebar_collapsed != collapsed {
                    this.settings.update(cx, |store, cx| {
                        store.update(|settings| settings.sidebar_collapsed = collapsed, cx);
                    });
                }
                // The title-bar toggle follows the left dock's current width.
                let width = area.read(cx).dock_size(DockPlacement::Left);
                if sidebar_width != width {
                    sidebar_width = width;
                    cx.notify();
                }
            }),
            cx.observe_in(&store, window, |this, _, window, cx| {
                this.sync_cli_server(cx);
                // The system a host runs decides which tools it is offered.
                this.sync_tool_sidebar(window, cx);
                cx.notify()
            }),
            cx.subscribe_in(
                &store,
                window,
                |_, _, event: &HostStoreEvent, window, cx| match event {
                    HostStoreEvent::PersistFailed(message) => {
                        window.push_notification(Notification::error(message.clone()), cx);
                    }
                    // The forward manager restarts the rule itself.
                    HostStoreEvent::ForwardSettingsChanged(_) => {}
                },
            ),
            cx.observe(&store, |this, _, cx| this.on_saved_terminals_changed(cx)),
            // 同步设置与主机 on: a local change reaches the cloud on its own.
            cx.observe(&store, |this, _, cx| this.note_cloud_change(cx)),
            cx.observe(&settings, |this, _, cx| this.note_cloud_change(cx)),
            cx.subscribe_in(
                &forwards,
                window,
                |this, _, event: &ForwardManagerEvent, window, cx| {
                    this.on_forward_event(event, window, cx)
                },
            ),
            cx.observe_in(&settings, window, |this, settings, window, cx| {
                crate::settings::apply(settings.read(cx).settings(), window, cx);
                if !settings.read(cx).settings().local_terminal.keep_output {
                    this.store.read(cx).forget_kept_outputs();
                }
                this.sync_cli_server(cx);
                this.sync_updater(cx);
                this.follow_sync_settings(cx);
                this.sync_analytics(window, cx);
                if !settings
                    .read(cx)
                    .settings()
                    .sidebar_tools
                    .shows(crate::app::ToolKind::Kubernetes)
                {
                    this.tools
                        .update(cx, |tools, cx| tools.disable_kubernetes(cx));
                }
                this.sync_tool_sidebar(window, cx);
                this.follow_sidebar_widths(window, cx);
            }),
            cx.subscribe_in(
                &updater,
                window,
                |this, _, event: &UpdaterEvent, window, cx| {
                    this.on_updater_event(event, window, cx)
                },
            ),
            cx.subscribe_in(&sync, window, |this, _, event: &SyncEvent, window, cx| {
                this.on_sync_event(event, window, cx)
            }),
            // Coming back to ShellRS, the other computers' edits come too.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.sync.update(cx, |sync, cx| sync.window_activated(cx));
                }
            }),
            cx.subscribe_in(
                &settings,
                window,
                |_, _, event: &SettingsStoreEvent, window, cx| match event {
                    SettingsStoreEvent::PersistFailed(message) => {
                        window.push_notification(Notification::error(message.clone()), cx);
                    }
                },
            ),
            // 跟随系统 follows the system appearance as it changes.
            cx.observe_window_appearance(window, |this, window, cx| {
                crate::settings::apply(this.settings.read(cx).settings(), window, cx);
            }),
            cx.subscribe_in(
                &account,
                window,
                |this, _, event: &AccountEvent, window, cx| {
                    this.on_account_event(event, window, cx)
                },
            ),
            // The title bar draws the account's avatar and name, so a profile
            // change has to redraw the workspace, not just the account panels.
            cx.observe(&account, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &dock_area,
                window,
                |this, _, event: &DockEvent, window, cx| {
                    if matches!(event, DockEvent::LayoutChanged) {
                        this.on_layout_changed(window, cx);
                    }
                },
            ),
            // Zoom and sidebar toggles only notify. Keep the permanent
            // broadcast control on the leading visible tab bar.
            cx.observe(&dock_area, |this, _, cx| this.sync_broadcast(cx)),
        ];

        // A fixture's hosts start with a terminal tab each.
        let connected: Vec<HostId> = store.read(cx).starting_terminals().to_vec();
        // A click on a terminal's system notification shows that terminal.
        let this = cx.weak_entity();
        let handle = window.window_handle();
        cx.on_system_notification_response(move |response, cx| {
            _ = handle.update(cx, |_, window, cx| {
                _ = this.update(cx, |this, cx| {
                    this.on_notice_clicked(&response.tag, window, cx)
                });
            });
        });
        // ⌘Q (and on Windows and Linux the window's close button) asks first
        // when an editor has changes not saved yet.
        let this = cx.weak_entity();
        crate::app::set_quit_guard(
            window.window_handle(),
            move |window, cx| {
                this.update(cx, |this, cx| this.ask_before_quit(window, cx))
                    .unwrap_or(false)
            },
            cx,
        );
        let mut terminals = HashMap::new();
        let mut center = DockLayout::tabs();
        let mut next_remote_terminal_id = 1;
        let (restore, restore_front) = super::projects::terminals_to_restore(store.read(cx));
        for id in connected {
            let terminal_id = RemoteTerminalId(next_remote_terminal_id);
            next_remote_terminal_id += 1;
            let (panel, subscription) = new_terminal_panel(
                &store,
                host_terminals.clone(),
                terminal_id,
                id,
                None,
                window,
                cx,
            );
            center = center.panel_view(panel_handle(panel.clone()), cx);
            subscriptions.push(subscription);
            let focus = panel.read(cx).focus_handle(cx);
            subscriptions.push(follow_focus(
                CenterTab::Terminal(terminal_id),
                &focus,
                window,
                cx,
            ));
            terminals.insert(terminal_id, panel);
        }
        // The saved terminals the last launch left open, after a fixture's
        // terminals, with the one in front then in front again.
        let mut local_terminals = HashMap::new();
        let mut saved_terminals = HashMap::new();
        let mut next_local_terminal_id = 1;
        let launch_settings = settings.read(cx).settings();
        for saved in restore {
            let id = LocalTerminalId(next_local_terminal_id);
            next_local_terminal_id += 1;
            let replay = super::projects::kept_replay(store.read(cx), &launch_settings, saved.id);
            let factory = local_terminal_provider.factory_for(&super::projects::local_launch(
                &launch_settings,
                Some(&saved),
                replay,
            ));
            let (panel, subscription) = new_local_terminal_panel(
                id,
                factory,
                Some(super::projects::saved_name(&saved)),
                window,
                cx,
            );
            center = center.panel_view(panel_handle(panel.clone()), cx);
            subscriptions.push(subscription);
            let focus = panel.read(cx).focus_handle(cx);
            subscriptions.push(follow_focus(
                CenterTab::LocalTerminal(id),
                &focus,
                window,
                cx,
            ));
            local_terminals.insert(id, panel);
            saved_terminals.insert(id, saved.id);
        }
        let front_saved_terminal = restore_front.map(|index| LocalTerminalId(index as u64 + 1));
        if let Some(index) = restore_front {
            center = center.active_index(terminals.len() + index);
        }
        let center_empty = terminals.is_empty() && local_terminals.is_empty();
        let (left_width, right_width) = opening_widths(launch_settings.sidebar_widths);

        dock_area.update(cx, |area, cx| {
            // With nothing to show, the center keeps the empty layout the
            // area starts with; the skin draws the start page over it.
            if !center_empty {
                area.set_center(center, window, cx);
            }
            area.set_dock(
                DockPlacement::Left,
                DockLayout::tabs().panel_view(panel_handle(sidebar.clone()), cx),
                window,
                cx,
            );
            // Dock geometry is an API boundary that takes `Pixels`.
            area.set_dock_size(DockPlacement::Left, left_width, window, cx);
            area.set_dock_collapsible(DockPlacement::Left, true, window, cx);
            if launch_settings.sidebar_collapsed {
                area.toggle_dock(DockPlacement::Left, window, cx);
            }
            area.set_dock(
                DockPlacement::Right,
                DockLayout::tabs().panel_view(panel_handle(tools.clone()), cx),
                window,
                cx,
            );
            area.set_dock_size(DockPlacement::Right, right_width, window, cx);
            // Hidden until a tool is picked; see `set_right_dock_open`.
            set_right_dock_open(area, false, window, cx);
            area.set_dock_collapsible(DockPlacement::Right, false, window, cx);
        });
        // Settled before the first `LayoutChanged` arrives, so the handler
        // does not take the initial state for a tab having just closed.
        skin.set_center_empty(center_empty, cx);
        if let Some(lock) = crate::app_lock::AppLock::global(cx) {
            lock.update(cx, |lock, cx| lock.record_activity(cx));
            Self::watch_idle_lock(lock.clone(), window, cx);
            subscriptions.push(cx.observe_in(&lock, window, |this, _, window, cx| {
                this.sync_cli_server(cx);
                if !crate::app_lock::is_locked(cx) {
                    for link in std::mem::take(&mut this.locked_links) {
                        this.open_link(link, window, cx);
                    }
                }
            }));
        }
        // Rules marked to start with the application. What they need to ask
        // arrives as events, once the workspace is there to show it.
        forwards.update(cx, |forwards, cx| forwards.start_automatic(cx));

        let this = Self {
            store,
            dock_area,
            skin,
            sidebar,
            tools,
            host_panel,
            forwards,
            recent,
            terminals,
            explorers: HashMap::new(),
            file_sidebars: HashMap::new(),
            directory_follow: HashMap::new(),
            local_terminals,
            saved_terminals,
            front_saved_terminal,
            settings_tab: None,
            settings,
            account,
            cli_integration: cx.new(|_| CliIntegration::new(None)),
            bridge: cx.new(|_| BridgeIntegration::new(None)),
            cli_server: None,
            locked_links: Vec::new(),
            updater,
            announced_update: None,
            startup_cloud_sync: false,
            pending_rollback: None,
            cloud_sync_digest: None,
            cloud_sync_timer: None,
            applying_cloud_sync: false,
            cloud_sync_dirty: false,
            cloud_sync_notified_this_session: false,
            cloud_sync_manual_requested: false,
            sync,
            analytics: None,
            local_terminal_provider,
            host_terminals,
            sftp_provider,
            local_directory_provider,
            connection_tester,
            next_remote_terminal_id,
            next_local_terminal_id,
            next_explorer_id: 1,
            active_tab: None,
            broadcast: Default::default(),
            compose,
            compose_height: COMPOSE_HEIGHT,
            tool_target_choice: None,
            deleted_host_tools: HashMap::new(),
            prompt_queue: VecDeque::new(),
            active_prompt: None,
            focus_handle,
            editors: HashMap::new(),
            next_editor_id: 1,
            notice_times: HashMap::new(),
            window_state_save: None,
            sidebar_widths: launch_settings.sidebar_widths,
            sidebar_widths_save: None,
            switch_end: SwitchEnd::default(),
            ssh_dir: None,
            _subscriptions: subscriptions,
        };
        if launch_settings.sidebar_collapsed {
            // The hidden host panel cannot provide a keyboard dispatch path.
            let focus = this
                .visible_center_tabs(cx)
                .first()
                .and_then(|tab| this.tab_focus_handle(*tab, cx))
                .unwrap_or_else(|| this.recent.read(cx).focus_handle(cx));
            window.focus(&focus, cx);
        }
        this
    }

    /// The center tab in front.
    pub fn active_tab(&self) -> Option<CenterTab> {
        self.active_tab
    }

    /// The host store, for tests and for panels created later.
    /// The dock area: the center's tabs and the two sidebars.
    pub fn dock_area(&self) -> &Entity<DockArea> {
        &self.dock_area
    }

    pub fn store(&self) -> &Entity<HostStore> {
        &self.store
    }

    pub fn terminal(&self, id: HostId, cx: &App) -> Option<&Entity<TerminalPanel>> {
        self.terminals
            .values()
            .filter(|panel| panel.read(cx).host_id() == id)
            .max_by_key(|panel| panel.read(cx).id().0)
    }

    pub fn remote_terminal(&self, id: RemoteTerminalId) -> Option<&Entity<TerminalPanel>> {
        self.terminals.get(&id)
    }

    pub fn terminal_count(&self, id: HostId, cx: &App) -> usize {
        self.terminals_of(id, cx).count()
    }

    /// A host's terminal tabs, in no particular order.
    fn terminals_of<'a>(
        &'a self,
        host: HostId,
        cx: &'a App,
    ) -> impl Iterator<Item = &'a Entity<TerminalPanel>> {
        self.terminals
            .values()
            .filter(move |panel| panel.read(cx).host_id() == host)
    }

    pub fn explorer(&self, id: ExplorerId) -> Option<&Entity<ExplorerPanel>> {
        self.explorers.get(&id)
    }

    /// A host's SFTP tabs, oldest first. Not its terminals' 文件, which
    /// come and go with the terminals.
    pub fn explorers_of(&self, host: HostId, cx: &App) -> Vec<Entity<ExplorerPanel>> {
        let mut explorers: Vec<_> = self
            .explorers
            .iter()
            .filter(|(_, panel)| {
                let panel = panel.read(cx);
                panel.host_id() == host && !panel.is_sidebar()
            })
            .collect();
        explorers.sort_by_key(|(id, _)| id.0);
        explorers
            .into_iter()
            .map(|(_, panel)| panel.clone())
            .collect()
    }

    /// Whether a host has any tab open in the center.
    pub(super) fn has_tabs(&self, host: HostId, cx: &App) -> bool {
        self.terminals_of(host, cx).next().is_some() || !self.explorers_of(host, cx).is_empty()
    }

    /// Whether one of the host's terminals or SFTP tabs is connected. Each
    /// tab goes by its own connection; this is for whoever asks after the
    /// host as a whole.
    pub fn has_connection(&self, host: HostId, cx: &App) -> bool {
        self.terminals_of(host, cx)
            .any(|panel| panel.read(cx).connection_state(cx).is_connected())
            || self
                .explorers_of(host, cx)
                .iter()
                .any(|panel| panel.read(cx).connection_state().is_connected())
    }

    /// A remote terminal's 文件, once it has been shown.
    pub fn file_sidebar(&self, terminal: RemoteTerminalId) -> Option<&Entity<ExplorerPanel>> {
        self.explorers.get(self.file_sidebars.get(&terminal)?)
    }

    /// The terminal whose 文件 an explorer is, if it is one.
    pub(super) fn sidebar_terminal(&self, explorer: ExplorerId) -> Option<RemoteTerminalId> {
        self.file_sidebars
            .iter()
            .find(|(_, id)| **id == explorer)
            .map(|(terminal, _)| *terminal)
    }

    /// A remote terminal's 文件, made the first time it is shown: SFTP on a
    /// channel of the terminal's own connection, no login of its own.
    pub(super) fn ensure_file_sidebar(
        &mut self,
        terminal: RemoteTerminalId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ExplorerPanel>> {
        if let Some(panel) = self.file_sidebar(terminal) {
            return Some(panel.clone());
        }
        // On the terminal's connection, so as the terminal took the host.
        let panel = self.terminals.get(&terminal)?.read(cx);
        let HostConnection::Ssh(login) = panel.connection().clone() else {
            return None;
        };
        let host = panel.host().clone();
        let channels = panel.terminal().read(cx).channels(cx);
        let id = ExplorerId(self.next_explorer_id);
        self.next_explorer_id += 1;
        let route = SftpRoute::Terminal(channels);
        let (panel, subscription) = new_explorer_panel(self, id, host, login, route, window, cx);
        self._subscriptions.push(subscription);
        self.explorers.insert(id, panel.clone());
        self.file_sidebars.insert(terminal, id);
        let follow = self.initial_follow(terminal, cx);
        panel.update(cx, |panel, cx| panel.set_follow(follow, cx));
        // Where the terminal is, rather than home, if its shell said.
        self.follow_current_directory(terminal, window, cx);
        Some(panel)
    }

    /// End a terminal's 文件 with the terminal. Its `Closed` does the rest,
    /// as for an SFTP tab: its editors, its place in the registers.
    fn close_file_sidebar(
        &mut self,
        terminal: RemoteTerminalId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // It logs in nowhere, so no question of its own can be waiting.
        if let Some(panel) = self.file_sidebar(terminal).cloned() {
            panel.update(cx, |panel, cx| panel.close(window, cx));
        }
    }

    pub fn local_terminal(&self, id: LocalTerminalId) -> Option<&Entity<LocalTerminalPanel>> {
        self.local_terminals.get(&id)
    }

    pub fn settings_tab(&self) -> Option<&Entity<SettingsPanel>> {
        self.settings_tab.as_ref()
    }

    pub fn settings(&self) -> &Entity<SettingsStore> {
        &self.settings
    }

    /// The running port forwards, for tests.
    pub fn forwards(&self) -> &Entity<ForwardManager> {
        &self.forwards
    }

    /// Tests hand it a temporary home and bin directory.
    pub fn cli_integration(&self) -> &Entity<CliIntegration> {
        &self.cli_integration
    }

    /// Tests hand it temporary folders so nothing reaches the real data
    /// directory or the program beside the test binary.
    pub fn bridge_integration(&self) -> &Entity<BridgeIntegration> {
        &self.bridge
    }

    pub fn updater(&self) -> &Entity<Updater> {
        &self.updater
    }

    /// The optional account, for tests to sign in with a fake service.
    pub fn account(&self) -> &Entity<AccountStore> {
        &self.account
    }

    /// The assistant, for tests that talk to it without a click.
    pub fn assistant(&self, cx: &App) -> Entity<AssistantPanel> {
        self.tools.read(cx).assistant().clone()
    }

    pub fn sync(&self) -> &Entity<SyncService> {
        &self.sync
    }

    /// Give the focus to the center: the tab shown last, or the start page
    /// while there is none. For when the focus is about to go off screen.
    pub(super) fn focus_center(&self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self
            .active_tab
            .and_then(|tab| self.tab_focus_handle(tab, cx));
        let handle = tab.or_else(|| {
            self.skin
                .is_center_empty()
                .then(|| self.recent.read(cx).focus_handle(cx))
        });
        if let Some(handle) = handle {
            window.focus(&handle, cx);
        }
    }

    /// Where the focus goes in `tab`.
    pub(super) fn tab_focus_handle(&self, tab: CenterTab, cx: &App) -> Option<FocusHandle> {
        match tab {
            CenterTab::Terminal(id) => self
                .terminals
                .get(&id)
                .map(|panel| panel.read(cx).focus_handle(cx)),
            CenterTab::Explorer(id) => self
                .explorers
                .get(&id)
                .map(|panel| panel.read(cx).focus_handle(cx)),
            CenterTab::LocalTerminal(id) => self
                .local_terminals
                .get(&id)
                .map(|panel| panel.read(cx).focus_handle(cx)),
            CenterTab::Settings => self
                .settings_tab
                .as_ref()
                .map(|panel| panel.read(cx).focus_handle(cx)),
            CenterTab::Editor(id) => self
                .editors
                .get(&id)
                .map(|panel| panel.read(cx).focus_handle(cx)),
        }
    }

    /// Keep the start page and focus in step with the center: once its last
    /// tab closes, the page fills it and takes the focus the tab held, so
    /// window-level shortcuts keep a dispatch path.
    fn on_layout_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let empty = self.dock_area.read(cx).is_empty(DockPlacement::Center, cx);
        let was_empty = self.skin.is_center_empty();
        self.skin.set_center_empty(empty, cx);
        if empty && !was_empty {
            self.recent
                .update(cx, |recent, cx| recent.clear_selection(cx));
            let page = self.recent.read(cx).focus_handle(cx);
            window.focus(&page, cx);
        }
        // A tab dragged into another group may hide the one in front.
        self.sync_front(window, cx);
        self.sync_broadcast(cx);
        self.sync_compose(window, cx);
        // Tabs reordered, moved, opened or closed: what the next launch
        // opens again.
        self.sync_saved_terminals(cx);
    }

    pub(super) fn enqueue_prompt(
        &mut self,
        terminal_id: PromptOwner,
        host_id: HostId,
        prompt: ConnectionPrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt_queue.push_back((terminal_id, host_id, prompt));
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(40))
                    .await;
                let done = this
                    .update_in(cx, |this, window, cx| {
                        if this.prompt_queue.is_empty() {
                            return true;
                        }
                        if crate::app_lock::is_locked(cx)
                            || this.active_prompt.is_some()
                            || window.has_active_dialog(cx)
                        {
                            return false;
                        }
                        this.open_next_prompt(window, cx);
                        true
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
            }
        })
        .detach();
    }

    fn open_next_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (terminal_id, host_id, prompt) = loop {
            let Some(next) = self.prompt_queue.pop_front() else {
                return;
            };
            if self.prompt_owner_is_live(next.0, cx) {
                break next;
            }
        };
        let request_id = prompt.request_id();
        self.active_prompt = Some((terminal_id, host_id, request_id));
        let origin = match terminal_id {
            PromptOwner::Forward(id, _) => self.forward_prompt_origin(id, cx),
            PromptOwner::Terminal(_) | PromptOwner::Sftp(..) => None,
        };
        // What a question says first when it needs saying who is asking.
        let introduced = |text: String| match &origin {
            Some(origin) if text.trim().is_empty() => origin.clone(),
            Some(origin) => format!("{origin}\n\n{text}"),
            None => text,
        };
        let workspace = cx.entity().downgrade();
        // Every button of a prompt ends it the same way, with its own reply.
        let answer = move |reply: ConnectionPromptReply, cx: &mut App| {
            workspace
                .update(cx, |this, cx| {
                    this.finish_prompt(terminal_id, request_id, reply, cx)
                })
                .ok();
        };
        match prompt.kind().clone() {
            ConnectionPromptKind::UnknownHost(prompt) => {
                let description = introduced(unknown_host_description(&prompt));
                window.open_alert_dialog(cx, move |alert, _, _| {
                    alert
                        .title(t!("workspace.host_key.unknown_title"))
                        .description(description.clone())
                        .button_props(
                            DialogButtonProps::default()
                                .ok_text(t!("workspace.host_key.trust"))
                                .cancel_text(t!("common.cancel")),
                        )
                        .show_cancel(true)
                        .on_ok({
                            let answer = answer.clone();
                            move |_, _, cx| {
                                answer(ConnectionPromptReply::TrustAndSave, cx);
                                true
                            }
                        })
                        .on_cancel({
                            let answer = answer.clone();
                            move |_, _, cx| {
                                answer(ConnectionPromptReply::Cancel, cx);
                                true
                            }
                        })
                        .on_close({
                            let answer = answer.clone();
                            move |_, _, cx| answer(ConnectionPromptReply::Cancel, cx)
                        })
                });
            }
            ConnectionPromptKind::HostKeyChanged(prompt) => {
                let old = prompt.old_fingerprints().join(&t!("common.list.separator"));
                let description = introduced(
                    match prompt.jump_host() {
                        Some(jump_host) => t!(
                            "workspace.host_key.changed_via_jump_host",
                            jump_host = jump_host,
                            host = prompt.host(),
                            port = prompt.port(),
                            algorithm = prompt.algorithm(),
                            old = old,
                            fingerprint = prompt.fingerprint()
                        ),
                        None => t!(
                            "workspace.host_key.changed",
                            host = prompt.host(),
                            port = prompt.port(),
                            algorithm = prompt.algorithm(),
                            old = old,
                            fingerprint = prompt.fingerprint()
                        ),
                    }
                    .to_string(),
                );
                // Updating is the risky answer: it trusts a key that may be
                // someone posing as the server.
                window.open_alert_dialog(cx, move |alert, _, _| {
                    alert
                        .title(t!("workspace.host_key.changed_title"))
                        .description(description.clone())
                        .button_props(
                            DialogButtonProps::default()
                                .ok_text(t!("workspace.host_key.update"))
                                .ok_variant(ButtonVariant::Danger)
                                .cancel_text(t!("common.cancel")),
                        )
                        .show_cancel(true)
                        .on_ok({
                            let answer = answer.clone();
                            move |_, _, cx| {
                                answer(ConnectionPromptReply::TrustAndSave, cx);
                                true
                            }
                        })
                        .on_cancel({
                            let answer = answer.clone();
                            move |_, _, cx| {
                                answer(ConnectionPromptReply::Cancel, cx);
                                true
                            }
                        })
                        .on_close({
                            let answer = answer.clone();
                            move |_, _, cx| answer(ConnectionPromptReply::Cancel, cx)
                        })
                });
            }
            ConnectionPromptKind::Authentication(prompt) => {
                let title = authentication_title(&prompt);
                let instructions = introduced(authentication_instructions(&prompt));
                let fields = authentication_fields(&prompt);
                let dialog_title: SharedString = if title.trim().is_empty() {
                    t!("workspace.auth.title")
                } else {
                    title.clone().into()
                };
                let form = cx.new(|cx| AuthenticationPromptForm::new(fields, window, cx));
                window.open_dialog(cx, move |dialog, _, _| {
                    dialog
                        .title(dialog_title.clone())
                        .child(
                            v_flex()
                                .gap_3()
                                .when(!instructions.trim().is_empty(), |view| {
                                    view.child(div().text_sm().child(instructions.clone()))
                                })
                                .child(form.clone()),
                        )
                        .footer(commit_footer(
                            "ssh-auth-submit",
                            t!("workspace.auth.continue"),
                        ))
                        .on_ok({
                            let answer = answer.clone();
                            let form = form.clone();
                            move |_, window, cx| {
                                let answers =
                                    form.update(cx, |form, cx| form.take_answers(window, cx));
                                answer(ConnectionPromptReply::Answers(answers), cx);
                                true
                            }
                        })
                        .on_cancel({
                            let answer = answer.clone();
                            move |_, _, cx| {
                                answer(ConnectionPromptReply::Cancel, cx);
                                true
                            }
                        })
                        .on_close({
                            let answer = answer.clone();
                            move |_, _, cx| answer(ConnectionPromptReply::Cancel, cx)
                        })
                        .overlay_closable(false)
                });
            }
        }
    }

    fn finish_prompt(
        &mut self,
        terminal_id: PromptOwner,
        request_id: u64,
        reply: ConnectionPromptReply,
        cx: &mut Context<Self>,
    ) {
        let Some((active_terminal, _, active_request)) = self.active_prompt else {
            return;
        };
        if (active_terminal, active_request) != (terminal_id, request_id) {
            return;
        }
        self.active_prompt = None;
        let canceled = matches!(&reply, ConnectionPromptReply::Cancel);
        self.reply_to_owner(terminal_id, request_id, reply, cx);
        if canceled {
            match terminal_id {
                PromptOwner::Terminal(id) => {
                    if let Some(panel) = self.terminals.get(&id).cloned() {
                        panel.update(cx, |panel, cx| panel.cancel_connection(cx));
                    }
                }
                // Declining the question is declining the forward: it ends
                // as stopped, not as failed.
                PromptOwner::Forward(id, _) => {
                    self.forwards
                        .update(cx, |forwards, cx| forwards.stop(id, cx));
                }
                PromptOwner::Sftp(..) => {}
            }
        }
    }

    fn prompt_owner_is_live(&self, owner: PromptOwner, cx: &App) -> bool {
        match owner {
            PromptOwner::Terminal(id) => self.terminals.contains_key(&id),
            PromptOwner::Sftp(id, generation) => self
                .explorers
                .get(&id)
                .is_some_and(|p| p.read(cx).generation() == generation),
            PromptOwner::Forward(id, generation) => {
                self.forwards.read(cx).generation(id) == Some(generation)
            }
        }
    }

    fn reply_to_owner(
        &self,
        owner: PromptOwner,
        request_id: u64,
        reply: ConnectionPromptReply,
        cx: &App,
    ) {
        match owner {
            PromptOwner::Terminal(id) => {
                if let Some(panel) = self.terminals.get(&id) {
                    panel.read(cx).reply_to_prompt(request_id, reply, cx);
                }
            }
            PromptOwner::Sftp(id, generation) => {
                if let Some(panel) = self.explorers.get(&id)
                    && panel.read(cx).generation() == generation
                {
                    panel.read(cx).reply_to_prompt(request_id, reply);
                }
            }
            PromptOwner::Forward(id, generation) => {
                self.forwards
                    .read(cx)
                    .reply_to_prompt(id, generation, request_id, reply);
            }
        }
    }

    pub(super) fn cancel_prompts_for_owner(
        &mut self,
        owner: PromptOwner,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt_queue.retain(|(id, _, _)| *id != owner);
        if let Some((id, _, request_id)) = self.active_prompt
            && id == owner
        {
            self.active_prompt = None;
            self.reply_to_owner(id, request_id, ConnectionPromptReply::Cancel, cx);
            if window.has_active_dialog(cx) {
                window.close_dialog(cx);
            }
        }
    }
    fn cancel_prompts_for_terminal(
        &mut self,
        terminal_id: RemoteTerminalId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_prompts_for_owner(PromptOwner::Terminal(terminal_id), window, cx);
    }
    pub(super) fn cancel_prompts_for_host(
        &mut self,
        host_id: HostId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A port forward through the host is on its own: what the
        // host's tabs are told does not reach it. Its questions end when
        // the forward does.
        let of_a_tab = |owner: &PromptOwner| !matches!(owner, PromptOwner::Forward(..));
        self.prompt_queue
            .retain(|(owner, id, _)| *id != host_id || !of_a_tab(owner));
        if let Some((owner, id, _)) = self.active_prompt
            && id == host_id
            && of_a_tab(&owner)
        {
            self.cancel_prompts_for_owner(owner, window, cx);
        }
    }

    fn on_connect_host(
        &mut self,
        action: &ConnectHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.connect_host(action.0, window, cx);
    }

    fn on_connect_group(
        &mut self,
        action: &ConnectGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host_ids = self.store.read(cx).hosts_under(action.0);
        for host_id in host_ids {
            self.connect_host(host_id, window, cx);
        }
    }

    /// Connect each host of a multi-selection: a tab apiece, as 连接 does for
    /// one. A host that cannot connect is left out and counted, so that one
    /// bad entry does not stop the rest.
    fn on_connect_hosts(
        &mut self,
        action: &ConnectHosts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (ready, skipped) = self.connectable_hosts(action.0.iter().copied(), cx);
        for host_id in ready {
            self.connect_host(host_id, window, cx);
        }
        notify_skipped(skipped, window, cx);
    }

    /// The hosts among `ids` that can connect now, and how many cannot: one
    /// that has gone, or whose configuration is incomplete (no address, or a
    /// route with a jump host that was deleted).
    fn connectable_hosts(
        &self,
        ids: impl IntoIterator<Item = HostId>,
        cx: &App,
    ) -> (Vec<HostId>, usize) {
        let store = self.store.read(cx);
        let mut ready = Vec::new();
        let mut skipped = 0;
        for id in ids {
            let connectable = store.host(id).is_some_and(|host| {
                !host.address.trim().is_empty()
                    && !matches!(&host.route, Route::Jump(hops) if hops.iter().any(Option::is_none))
            });
            if connectable {
                ready.push(id);
            } else {
                skipped += 1;
            }
        }
        (ready, skipped)
    }

    pub(super) fn connect_host(
        &mut self,
        host_id: HostId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_remote_terminal(host_id, None, window, cx);
    }

    fn on_duplicate_terminal(
        &mut self,
        action: &DuplicateTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.terminals.get(&action.0) else {
            return;
        };
        let source = source.read(cx);
        let (host_id, copy) = (source.host_id(), source.copy_for_new_tab(cx));
        self.open_remote_terminal(host_id, Some(copy), window, cx);
    }

    fn open_remote_terminal(
        &mut self,
        host_id: HostId,
        copy: Option<TerminalCopy>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).host(host_id).is_none() {
            return;
        }
        let terminal_id = RemoteTerminalId(self.next_remote_terminal_id);
        self.next_remote_terminal_id += 1;
        let (panel, subscription) = new_terminal_panel(
            &self.store,
            self.host_terminals.clone(),
            terminal_id,
            host_id,
            copy,
            window,
            cx,
        );
        self._subscriptions.push(subscription);
        let focus = panel.read(cx).focus_handle(cx);
        self._subscriptions.push(follow_focus(
            CenterTab::Terminal(terminal_id),
            &focus,
            window,
            cx,
        ));
        self.terminals.insert(terminal_id, panel.clone());
        self.dock_area.update(cx, |area, cx| {
            area.add_panel_view(panel_handle(panel), DockPlacement::Center, None, window, cx);
        });
    }

    fn on_open_explorer(
        &mut self,
        action: &OpenExplorer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_explorer(action.0, window, cx);
    }

    /// Open SFTP for each SSH host of a multi-selection, a tab apiece. The
    /// others have no SFTP to open; the menu's count already says how many
    /// are meant.
    fn on_open_explorer_hosts(
        &mut self,
        action: &OpenExplorerHosts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for host_id in action.0.iter().copied() {
            self.open_explorer(host_id, window, cx);
        }
    }

    pub(super) fn open_explorer(
        &mut self,
        host_id: HostId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only an SSH host has SFTP; nothing offers it another.
        let store = self.store.read(cx);
        let Some((host, login)) = store
            .host(host_id)
            .filter(|host| host.is_ssh())
            .cloned()
            .zip(store.login(host_id))
        else {
            return;
        };
        // Every request opens a tab of its own, as connecting does for
        // terminals: two directories of one host side by side.
        let id = ExplorerId(self.next_explorer_id);
        self.next_explorer_id += 1;
        let (panel, subscription) =
            new_explorer_panel(self, id, host, login, SftpRoute::Login, window, cx);
        self._subscriptions.push(subscription);
        let focus = panel.read(cx).focus_handle(cx);
        self._subscriptions
            .push(follow_focus(CenterTab::Explorer(id), &focus, window, cx));
        self.explorers.insert(id, panel.clone());
        self.dock_area.update(cx, |area, cx| {
            area.add_panel_view(panel_handle(panel), DockPlacement::Center, None, window, cx);
        });
    }

    fn on_new_local_terminal(
        &mut self,
        _: &NewLocalTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_local_terminal(None, window, cx);
        self.count(Counter::LocalTerminal);
    }

    /// Open a local terminal tab: in the home folder, or a saved terminal's
    /// in the folder it was last in, named as it is.
    pub(super) fn open_local_terminal(
        &mut self,
        saved: Option<&SavedTerminal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> LocalTerminalId {
        let id = LocalTerminalId(self.next_local_terminal_id);
        self.next_local_terminal_id += 1;
        let factory = self.local_terminal_factory(saved, true, cx);
        let name = saved.map(super::projects::saved_name);
        let (panel, subscription) = new_local_terminal_panel(id, factory, name, window, cx);
        self._subscriptions.push(subscription);
        let focus = panel.read(cx).focus_handle(cx);
        self._subscriptions.push(follow_focus(
            CenterTab::LocalTerminal(id),
            &focus,
            window,
            cx,
        ));
        self.local_terminals.insert(id, panel.clone());
        if let Some(saved) = saved {
            self.saved_terminals.insert(id, saved.id);
        }
        self.dock_area.update(cx, |area, cx| {
            area.add_panel_view(panel_handle(panel), DockPlacement::Center, None, window, cx);
        });
        id
    }

    /// Open the settings tab, or bring the open one forward: settings are
    /// one place, not one tab per visit.
    ///
    /// Bringing it forward leaves the category alone: the open tab is where
    /// the user left it, and jumping back to the first page on every ⌘, would
    /// take them away from what they were changing.
    fn on_open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_at(None, window, cx);
    }

    /// The account entry opens 设置 › 账号.
    fn on_open_account_settings(
        &mut self,
        _: &OpenAccountSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_at(
            Some(crate::settings::category_index("settings.category.account")),
            window,
            cx,
        );
    }

    /// `category` names a page to show; `None` keeps the one the open tab is
    /// on, and starts a new tab on the first.
    fn open_settings_at(
        &mut self,
        category: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(panel) = self.settings_tab.clone() {
            if let Some(category) = category {
                panel.update(cx, |panel, _| panel.start_at(category));
            }
            let group = panel.read(cx).tab_group();
            self.activate_tab(group, panel.entity_id(), window, cx);
            // Already displayed, the group reports nothing, so the panel
            // takes the focus itself.
            panel.update(cx, |panel, cx| panel.show(window, cx));
            return;
        }
        let store = self.settings.clone();
        let integration = self.cli_integration.clone();
        // Something may have been installed or removed since last time.
        integration.update(cx, |integration, cx| integration.refresh(cx));
        let bridge = self.bridge.clone();
        bridge.update(cx, |bridge, cx| bridge.refresh(cx));
        let updater = self.updater.clone();
        let sync = self.sync.clone();
        let account = self.account.clone();
        let panel = cx.new(|cx| {
            let mut panel = SettingsPanel::new(
                store,
                Integrations {
                    cli: integration,
                    bridge,
                },
                updater,
                sync,
                account,
                window,
                cx,
            );
            if let Some(category) = category {
                panel.start_at(category);
            }
            panel
        });
        let subscription = cx.subscribe_in(
            &panel,
            window,
            |this, _, event: &SettingsPanelEvent, window, cx| {
                match event {
                    SettingsPanelEvent::Activated => {
                        this.set_active_tab(Some(CenterTab::Settings), window, cx);
                    }
                    SettingsPanelEvent::Closed => {
                        this.settings_tab = None;
                        if this.active_tab == Some(CenterTab::Settings) {
                            this.set_active_tab(None, window, cx);
                        }
                    }
                }
                cx.notify();
            },
        );
        self._subscriptions.push(subscription);
        let focus = panel.read(cx).focus_handle(cx);
        self._subscriptions
            .push(follow_focus(CenterTab::Settings, &focus, window, cx));
        self.settings_tab = Some(panel.clone());
        self.dock_area.update(cx, |area, cx| {
            area.add_panel_view(panel_handle(panel), DockPlacement::Center, None, window, cx);
        });
    }

    fn on_sign_in_account(
        &mut self,
        _: &SignInAccount,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        open_login_dialog(self.account.clone(), LoginMode::SignIn, window, cx);
    }

    fn on_register_account(
        &mut self,
        _: &RegisterAccount,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        open_login_dialog(self.account.clone(), LoginMode::Register, window, cx);
    }

    fn on_reset_account_password(
        &mut self,
        _: &ResetAccountPassword,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        open_login_dialog(self.account.clone(), LoginMode::Reset, window, cx);
    }

    fn on_sign_out_account(&mut self, _: &SignOutAccount, _: &mut Window, cx: &mut Context<Self>) {
        self.startup_cloud_sync = false;
        self.cloud_sync_notified_this_session = false;
        self.cloud_sync_manual_requested = false;
        self.cloud_sync_dirty = false;
        self.cloud_sync_timer = None;
        self.account.update(cx, |account, cx| account.sign_out(cx));
    }

    fn on_set_cloud_sync(&mut self, action: &SetCloudSync, _: &mut Window, cx: &mut Context<Self>) {
        let enabled = action.enabled;
        self.account
            .update(cx, |account, cx| account.set_cloud_sync(enabled, cx));
    }

    fn on_create_sync_key(
        &mut self,
        _: &CreateSyncKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        open_create_sync_key_dialog(self.account.clone(), window, cx);
    }

    fn on_rotate_recovery_code(
        &mut self,
        _: &RotateRecoveryCode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        open_rotate_recovery_dialog(self.account.clone(), window, cx);
    }

    fn on_recover_with_code(
        &mut self,
        _: &RecoverWithCode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        open_recover_with_code_dialog(self.account.clone(), window, cx);
    }

    fn on_migrate_cloud_sync(
        &mut self,
        _: &MigrateCloudSync,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.cloud_documents(cx) {
            Ok((settings, hosts)) => {
                open_migrate_dialog(self.account.clone(), settings, hosts, window, cx);
            }
            Err(error) => window.push_notification(Notification::error(error), cx),
        }
    }

    fn on_discard_and_rebuild_cloud_sync(
        &mut self,
        _: &DiscardAndRebuildCloudSync,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.cloud_documents(cx) {
            Ok((settings, hosts)) => {
                open_discard_and_rebuild_dialog(self.account.clone(), settings, hosts, window, cx);
            }
            Err(error) => window.push_notification(Notification::error(error), cx),
        }
    }

    fn on_confirm_cloud_rollback(
        &mut self,
        _: &ConfirmCloudRollback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (kind, local_seen, server_version) =
            self.pending_rollback.unwrap_or((SyncKind::Hosts, 0, 0));
        match self.cloud_documents(cx) {
            Ok((settings, hosts)) => {
                open_rollback_confirm_dialog(
                    self.account.clone(),
                    RollbackNotice {
                        kind,
                        local_seen,
                        server_version,
                    },
                    settings,
                    hosts,
                    window,
                    cx,
                );
            }
            Err(error) => window.push_notification(Notification::error(error), cx),
        }
    }

    fn on_upload_cloud_sync_now(
        &mut self,
        _: &UploadCloudSyncNow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cloud_sync_manual_requested = true;
        self.start_cloud_sync(window, cx);
    }

    /// Build both documents and hand them to the store, which compares them
    /// with the cloud and settles the difference the way 自动同步策略 says.
    /// 立即同步 and the start-up sync both come through here.
    fn start_cloud_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.cloud_documents(cx) {
            Ok((settings, hosts)) => {
                self.cloud_sync_dirty = false;
                self.account
                    .update(cx, |account, cx| account.sync_now(settings, hosts, cx));
            }
            Err(error) => {
                self.cloud_sync_manual_requested = false;
                window.push_notification(Notification::error(error), cx);
            }
        }
    }

    /// The same without a window: an automatic sync runs off a timer, and
    /// documents that cannot be built (never in practice) simply skip it.
    fn start_cloud_sync_quiet(&mut self, cx: &mut Context<Self>) {
        if !self.account.read(cx).snapshot().cloud_sync {
            return;
        }
        // A question on screen is the user's to answer; `sync_now` would
        // drop it.
        if self.account.read(cx).decision().is_some() {
            return;
        }
        // If a sync or upload is already in flight, do not enqueue stale
        // bytes right now — mark dirty so a fresh sync runs from the latest
        // local state once the in-flight operation finishes.
        if self.account.read(cx).is_sync_busy() {
            self.cloud_sync_dirty = true;
            return;
        }
        self.cloud_sync_dirty = false;
        if let Ok((settings, hosts)) = self.cloud_documents(cx) {
            self.account
                .update(cx, |account, cx| account.sync_now(settings, hosts, cx));
        }
    }

    /// Both documents a sync sends, from what this computer has now.
    fn cloud_documents(&self, cx: &App) -> Result<(Option<Vec<u8>>, Vec<u8>), SharedString> {
        let include_config = self.account.read(cx).snapshot().cloud_config;
        let hosts = cloud_sync::hosts_document(self.store.read(cx));
        let settings = if include_config {
            let sections = self.account.read(cx).cloud_sections();
            Some(
                cloud_sync::settings_document(&self.settings.read(cx).settings(), &sections)
                    .map_err(SharedString::from)?,
            )
        } else {
            None
        };
        Ok((settings, hosts))
    }

    fn refresh_cloud_sync_digest(&mut self, cx: &App) {
        if let Ok((settings, hosts)) = self.cloud_documents(cx) {
            let mut joined = settings.unwrap_or_default();
            joined.push(0x1f);
            joined.extend_from_slice(&hosts);
            self.cloud_sync_digest = Some(cloud_sync::sha256_hex(&joined));
        }
    }

    /// A local change, with 同步设置与主机 on: the cloud copy follows within
    /// a moment instead of waiting for 立即同步. Only a change that alters
    /// one of the documents counts, and a burst of changes syncs once.
    fn note_cloud_change(&mut self, cx: &mut Context<Self>) {
        if self.applying_cloud_sync {
            return;
        }
        if !self.account.read(cx).snapshot().cloud_sync {
            return;
        }
        if self.account.read(cx).decision().is_some() {
            return;
        }
        let Ok((settings, hosts)) = self.cloud_documents(cx) else {
            return;
        };
        let mut joined = settings.unwrap_or_default();
        joined.push(0x1f);
        joined.extend_from_slice(&hosts);
        let digest = cloud_sync::sha256_hex(&joined);
        if self.cloud_sync_digest.as_deref() == Some(digest.as_str()) {
            return;
        }
        self.cloud_sync_digest = Some(digest);
        // Replacing the task cancels the previous timer, so a burst syncs
        // once, after the last change.
        self.cloud_sync_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AUTO_SYNC_DELAY).await;
            this.update(cx, |workspace, cx| workspace.start_cloud_sync_quiet(cx))
                .ok();
        }));
    }

    fn on_change_account_avatar(
        &mut self,
        _: &ChangeAccountAvatar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.account.read(cx).is_signed_in() {
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("account.avatar.prompt")),
        });
        let account = self.account.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(source) = paths.into_iter().next() else {
                return;
            };
            // Uploading is a crop first: the picture is squared to what the
            // user framed, then copied in by `set_avatar`.
            let _ = this.update_in(cx, |_, window, cx| {
                crate::account::open_avatar_crop_dialog(account, source, window, cx);
            });
        })
        .detach();
    }

    fn on_remove_account_avatar(
        &mut self,
        _: &RemoveAccountAvatar,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.account
            .update(cx, |account, cx| account.remove_avatar(cx));
    }

    fn on_edit_account_nickname(
        &mut self,
        _: &EditAccountNickname,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        open_nickname_dialog(self.account.clone(), window, cx);
    }

    fn on_change_account_password(
        &mut self,
        _: &ChangeAccountPassword,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        open_change_password_dialog(self.account.clone(), window, cx);
    }

    fn on_change_account_email(
        &mut self,
        _: &ChangeAccountEmail,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        open_change_email_dialog(self.account.clone(), window, cx);
    }

    /// What the account has to say: a failed write, a finished upload, or a
    /// cloud conflict. Signed out — the default — none of these happen.
    fn on_account_event(
        &mut self,
        event: &AccountEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            AccountEvent::PersistFailed(message) => {
                window.push_notification(Notification::error(message.clone()), cx);
            }
            AccountEvent::PhoneNotApplied => {
                window.push_notification(
                    Notification::warning(t!("account.notify.phone_not_applied")),
                    cx,
                );
            }
            AccountEvent::RecoveryCodeIssued(_) => {
                // Defer past the triggering dialog's own close (e.g. LoginForm
                // observing SignedIn) so `close_dialog` cannot dismiss the new
                // one-time recovery code dialog.
                let account = self.account.clone();
                window.defer(cx, move |window, cx| {
                    if let Some(code) = account.update(cx, |a, _| a.take_pending_recovery_code()) {
                        open_recovery_code_dialog(code, window, cx);
                    }
                });
            }
            AccountEvent::SyncKeyNeedsRewrap => {
                window
                    .push_notification(Notification::error(t!("account.notify.needs_rewrap")), cx);
            }
            AccountEvent::MigrationRequired => {
                window.push_notification(
                    Notification::warning(t!("account.notify.migration_required")),
                    cx,
                );
            }
            AccountEvent::ServerRollbackDetected {
                kind,
                local_seen,
                server_version,
            } => {
                self.pending_rollback = Some((*kind, *local_seen, *server_version));
                if let Ok((settings, hosts)) = self.cloud_documents(cx) {
                    open_rollback_confirm_dialog(
                        self.account.clone(),
                        RollbackNotice {
                            kind: *kind,
                            local_seen: *local_seen,
                            server_version: *server_version,
                        },
                        settings,
                        hosts,
                        window,
                        cx,
                    );
                }
            }
            AccountEvent::SyncKeyOperationFinished { operation, result } => match result {
                Ok(()) => {
                    let message = match operation {
                        SyncKeyOp::Create => t!("account.notify.key_created"),
                        SyncKeyOp::RotateRecovery => t!("account.notify.recovery_rotated"),
                        SyncKeyOp::RecoverWithCode => t!("account.notify.recovered"),
                        SyncKeyOp::Migrate => t!("account.notify.migrated"),
                        SyncKeyOp::DiscardAndRebuild => t!("account.notify.discarded_rebuilt"),
                    };
                    window.push_notification(Notification::success(message), cx);
                    if matches!(operation, SyncKeyOp::RecoverWithCode | SyncKeyOp::Create)
                        && self.account.read(cx).snapshot().cloud_sync
                    {
                        self.start_cloud_sync(window, cx);
                    }
                }
                Err(error) => {
                    window.push_notification(Notification::error(account_error(error)), cx);
                }
            },
            // A recovery or key update may open what the last comparison could
            // not, so the comparison is made again instead of waiting for a restart.
            AccountEvent::CloudDecisionDropped => {
                if self.account.read(cx).snapshot().cloud_sync {
                    self.start_cloud_sync(window, cx);
                }
            }
            AccountEvent::CloudUploadFinished(outcomes) => {
                if outcomes.is_empty() {
                    return;
                }
                let uploaded = outcomes
                    .iter()
                    .filter(|outcome| matches!(outcome, UploadOutcome::Uploaded(_)))
                    .count();
                let all_ok = uploaded == outcomes.len();
                let should_notify = !all_ok
                    || self.cloud_sync_manual_requested
                    || !self.cloud_sync_notified_this_session;
                self.cloud_sync_manual_requested = false;
                if all_ok {
                    self.cloud_sync_notified_this_session = true;
                }
                if should_notify {
                    let lines: Vec<String> = outcomes
                        .iter()
                        .map(|outcome| {
                            let what = match outcome.kind() {
                                SyncKind::Settings => t!("account.kind.settings"),
                                SyncKind::Hosts => t!("account.kind.hosts"),
                            };
                            let state = match outcome {
                                UploadOutcome::Uploaded(_) => t!("account.notify.upload.ok"),
                                UploadOutcome::Failed { error, .. } => {
                                    t!("account.notify.upload.failed", error = upload_error(error))
                                }
                            };
                            t!("account.notify.upload.item", kind = what, state = state).to_string()
                        })
                        .collect();
                    let body = match lines.as_slice() {
                        [first, second] => t!(
                            "account.notify.upload.join",
                            first = first.clone(),
                            second = second.clone()
                        )
                        .to_string(),
                        lines => lines.concat(),
                    };
                    let notification = if all_ok {
                        Notification::success(body)
                    } else if uploaded == 0 {
                        Notification::error(body)
                    } else {
                        Notification::warning(body)
                    };
                    window.push_notification(notification.title(t!("account.notify.uploaded")), cx);
                }
                if self.cloud_sync_dirty {
                    self.start_cloud_sync_quiet(cx);
                }
            }
            AccountEvent::CloudFailed(error) => {
                self.cloud_sync_manual_requested = false;
                window.push_notification(Notification::error(upload_error(error)), cx);
            }
            AccountEvent::CloudDecisionReady(decision) => {
                self.on_cloud_decision(decision, window, cx);
            }
            AccountEvent::CloudAdopted { settings, hosts } => {
                self.apply_cloud_copy(settings.as_deref(), hosts.as_deref(), false, window, cx);
                if self.cloud_sync_dirty {
                    self.start_cloud_sync_quiet(cx);
                }
            }
            AccountEvent::SignedIn => {
                // One sync per launch. With cloud sync off the switch is
                // the user's answer, so nothing is started or said.
                if self.startup_cloud_sync {
                    return;
                }
                self.startup_cloud_sync = true;
                if self.account.read(cx).snapshot().cloud_sync {
                    self.start_cloud_sync(window, cx);
                }
            }
            // 改密码 signs this computer out; 改邮箱 keeps it signed in. The
            // dialogs have already closed, so the outcome is said here.
            AccountEvent::PasswordChanged => {
                self.startup_cloud_sync = false;
                self.cloud_sync_notified_this_session = false;
                self.cloud_sync_manual_requested = false;
                self.cloud_sync_dirty = false;
                self.cloud_sync_timer = None;
                window.push_notification(
                    Notification::success(t!("account.notify.password_changed")),
                    cx,
                );
                // 服务端作废了全部会话，这一台也在里面，账号已经签出。改密码的
                // 对话框紧接着就会关掉，所以登录框要延到下一帧再拉起，否则会被
                // 那次 close_dialog 一起收走。
                let account = self.account.clone();
                window.defer(cx, move |window, cx| {
                    open_login_dialog(account, LoginMode::SignIn, window, cx);
                });
            }
            AccountEvent::EmailChanged(email) => {
                window.push_notification(
                    Notification::success(t!(
                        "account.notify.email_changed",
                        email = email.clone()
                    )),
                    cx,
                );
            }
            // A nickname or picture the server refused. The store has already
            // put the local state back; the notice says what went wrong.
            AccountEvent::ProfileFailed { change, error } => {
                let reason = account_error(error);
                let text = match change {
                    ProfileChange::Nickname => {
                        t!("account.notify.nickname_failed", error = reason)
                    }
                    ProfileChange::Avatar => t!("account.notify.avatar_failed", error = reason),
                    ProfileChange::AvatarRemoval => {
                        t!("account.notify.avatar_removal_failed", error = reason)
                    }
                };
                window.push_notification(Notification::error(text), cx);
            }
        }
    }

    /// 本地与云端不一致: one dialog for both documents, with the four
    /// answers the user asked for. The buttons only dispatch; the handlers
    /// below read the stored decision, so nothing happens unless one is
    /// chosen.
    fn on_cloud_decision(
        &mut self,
        decision: &crate::account::CloudDecision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 自动同步策略: 本机为主 and 合并差异 are the answers this dialog
        // would ask for, so they settle it here instead. A copy this
        // computer cannot open can only be asked about.
        let policy = self.account.read(cx).snapshot().auto_sync;
        if policy != crate::account::AutoSync::Ask && !decision.unreadable() {
            match policy {
                crate::account::AutoSync::Merge => self.merge_decision(decision, false, window, cx),
                _ => self
                    .account
                    .update(cx, |account, cx| account.overwrite_decision(cx)),
            }
            return;
        }
        let mut kinds: Vec<String> = Vec::new();
        if decision.settings.is_some() {
            kinds.push(t!("account.kind.settings").to_string());
        }
        if decision.hosts.is_some() {
            kinds.push(t!("account.kind.hosts").to_string());
        }
        let kinds = match kinds.as_slice() {
            [only] => only.clone(),
            [first, second] => t!(
                "account.sync_conflict.kind_join",
                first = first.clone(),
                second = second.clone()
            )
            .to_string(),
            _ => String::new(),
        };
        let unreadable = decision.unreadable();
        let warning = cx.theme().warning;
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t!("account.sync_conflict.title"))
                .overlay_closable(true)
                .child(
                    v_flex()
                        .gap_3()
                        .child(t!(
                            "account.sync_conflict.description",
                            kinds = kinds.clone()
                        ))
                        .when(unreadable, |view| {
                            view.child(
                                div()
                                    .text_sm()
                                    .text_color(warning)
                                    .child(t!("account.sync_conflict.unreadable")),
                            )
                        }),
                )
                .footer({
                    let footer = DialogFooter::new()
                        .child(
                            Button::new("account-conflict-later")
                                .ghost()
                                .label(t!("account.sync_conflict.later"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(CloudKeepBoth), cx);
                                    window.close_dialog(cx);
                                }),
                        )
                        .child(
                            Button::new("account-conflict-cloud")
                                .outline()
                                .disabled(unreadable)
                                .label(t!("account.sync_conflict.cloud"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(CloudTakeCloud), cx);
                                    window.close_dialog(cx);
                                }),
                        )
                        .child(
                            Button::new("account-conflict-merge")
                                .outline()
                                .disabled(unreadable)
                                .label(t!("account.sync_conflict.merge"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(CloudMerge), cx);
                                    window.close_dialog(cx);
                                }),
                        )
                        .child(
                            Button::new("account-conflict-local")
                                .primary()
                                .label(t!("account.sync_conflict.local"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(CloudTakeLocal), cx);
                                    window.close_dialog(cx);
                                }),
                        );
                    if unreadable {
                        footer.child(
                            Button::new("account-conflict-recover")
                                .outline()
                                .label(t!("settings.account.action.recover_with_code"))
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    window.dispatch_action(Box::new(RecoverWithCode), cx);
                                }),
                        )
                    } else {
                        footer
                    }
                })
        });
    }

    fn on_cloud_take_cloud(
        &mut self,
        _: &CloudTakeCloud,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(decision) = self.account.read(cx).decision().cloned() else {
            return;
        };
        let settings = decision
            .settings
            .as_ref()
            .filter(|side| side.plaintext.is_some())
            .and_then(|side| side.plaintext.clone());
        let hosts = decision
            .hosts
            .as_ref()
            .filter(|side| side.plaintext.is_some())
            .and_then(|side| side.plaintext.clone());
        // Nothing to put on this computer: the copies are there but sealed
        // with another password. Saying "applied" would be a lie, and the
        // versions must not move — the next sync has to offer this again.
        if settings.is_none() && hosts.is_none() {
            window.push_notification(
                Notification::error(t!("account.sync_conflict.unreadable")),
                cx,
            );
            return;
        }
        if !self.apply_cloud_copy(settings.as_deref(), hosts.as_deref(), true, window, cx) {
            return;
        }
        self.account
            .update(cx, |account, cx| account.adopt_decision(cx));
        // One document arrived, the other is still sealed: say so instead of
        // letting the success above stand for both.
        if decision.unreadable() {
            window.push_notification(
                Notification::warning(t!("account.sync_conflict.partly_applied")),
                cx,
            );
        }
    }

    fn on_cloud_merge(&mut self, _: &CloudMerge, window: &mut Window, cx: &mut Context<Self>) {
        let Some(decision) = self.account.read(cx).decision().cloned() else {
            return;
        };
        self.merge_decision(&decision, true, window, cx);
    }

    /// 合并差异 in full: both documents merged item by item against the
    /// current live local state (never a stale pre-request snapshot), put on
    /// this computer, and sent back up over the versions this sync compared with.
    fn merge_decision(
        &mut self,
        decision: &crate::account::CloudDecision,
        explicit_user_action: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cloud_settings = decision
            .settings
            .as_ref()
            .and_then(|side| side.plaintext.clone());
        let cloud_hosts = decision
            .hosts
            .as_ref()
            .and_then(|side| side.plaintext.clone());
        // A side that could not be opened cannot be merged: writing over it
        // would lose whatever it holds. The dialog is the only way on.
        if decision.unreadable() {
            window.push_notification(
                Notification::error(t!("account.sync_conflict.unreadable")),
                cx,
            );
            return;
        }
        // Re-read the live local documents so edits made while the sync
        // request was in flight are never reverted by a stale snapshot.
        let (live_settings, live_hosts) = self.cloud_documents(cx).unwrap_or_else(|_| {
            (
                decision.local_settings.clone(),
                decision.local_hosts.clone(),
            )
        });
        let merged_settings = match (&cloud_settings, &live_settings) {
            (Some(cloud), Some(local)) => {
                match cloud_sync::merge_settings_documents(local, cloud) {
                    Ok(merged) => Some(merged),
                    Err(error) => {
                        window.push_notification(Notification::error(error), cx);
                        return;
                    }
                }
            }
            (Some(_), None) => None,
            // Nothing up there yet: what this computer has is the whole
            // truth.
            (None, Some(local)) => Some(local.clone()),
            (None, None) => None,
        };
        let merged_hosts = match &cloud_hosts {
            Some(cloud) => match cloud_sync::merge_hosts_documents(&live_hosts, cloud) {
                Ok(merged) => merged,
                Err(error) => {
                    window.push_notification(Notification::error(error), cx);
                    return;
                }
            },
            None => live_hosts,
        };
        self.applying_cloud_sync = true;
        let apply_result = (|| -> Result<(), SharedString> {
            if let Some(bytes) = merged_settings.as_deref() {
                self.apply_settings_bytes(bytes, cx)?;
            }
            self.apply_merged_hosts_bytes(&merged_hosts, cx)?;
            Ok(())
        })();
        self.applying_cloud_sync = false;
        if let Err(error) = apply_result {
            window.push_notification(Notification::error(error), cx);
            return;
        }
        self.refresh_cloud_sync_digest(cx);
        let should_notify = explicit_user_action
            || self.cloud_sync_manual_requested
            || !self.cloud_sync_notified_this_session;
        self.cloud_sync_notified_this_session = true;
        self.cloud_sync_manual_requested = false;
        if should_notify {
            window.push_notification(Notification::success(t!("account.notify.cloud_merged")), cx);
        }
        self.account.update(cx, |account, cx| {
            account.upload_merged(merged_settings, merged_hosts, cx)
        });
    }

    fn on_cloud_take_local(
        &mut self,
        _: &CloudTakeLocal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.account.read(cx).decision().is_none() {
            return;
        }
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t!("account.sync_conflict.confirm_title"))
                .overlay_closable(true)
                .child(t!("account.sync_conflict.confirm_description"))
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogClose::new().trigger(|button| button.label(t!("common.cancel"))),
                        )
                        .child(
                            Button::new("account-conflict-confirm")
                                .primary()
                                .label(t!("account.sync_conflict.confirm"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(CloudConfirmOverwrite), cx);
                                    window.close_dialog(cx);
                                }),
                        ),
                )
        });
    }

    fn on_cloud_confirm_overwrite(
        &mut self,
        _: &CloudConfirmOverwrite,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.account
            .update(cx, |account, cx| account.overwrite_decision(cx));
    }

    fn on_cloud_keep_both(&mut self, _: &CloudKeepBoth, _: &mut Window, cx: &mut Context<Self>) {
        self.account
            .update(cx, |account, cx| account.drop_decision(cx));
    }

    /// 云端为主 or 合并差异: put the cloud documents on this computer.
    /// `replace` clears the saved hosts first; merge only adds the ones this
    /// computer does not have. Returns whether every part applied.
    fn apply_cloud_copy(
        &mut self,
        settings: Option<&[u8]>,
        hosts: Option<&[u8]>,
        explicit_user_action: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.applying_cloud_sync = true;
        let apply_result = (|| -> Result<(), SharedString> {
            if let Some(bytes) = settings {
                self.apply_settings_bytes(bytes, cx)?;
            }
            if let Some(bytes) = hosts {
                self.replace_hosts_bytes(bytes, cx)?;
            }
            Ok(())
        })();
        self.applying_cloud_sync = false;
        if let Err(error) = apply_result {
            window.push_notification(Notification::error(error), cx);
            return false;
        }
        self.refresh_cloud_sync_digest(cx);
        let should_notify = explicit_user_action
            || self.cloud_sync_manual_requested
            || !self.cloud_sync_notified_this_session;
        self.cloud_sync_notified_this_session = true;
        self.cloud_sync_manual_requested = false;
        if should_notify {
            window.push_notification(
                Notification::success(t!("account.notify.cloud_applied")),
                cx,
            );
        }
        true
    }

    fn apply_settings_bytes(
        &mut self,
        bytes: &[u8],
        cx: &mut Context<Self>,
    ) -> Result<(), SharedString> {
        let document = cloud_sync::read_settings_document(bytes).map_err(SharedString::from)?;
        self.settings.update(cx, |store, cx| {
            // Adopted, not edited: the values and their change stamps come
            // from another computer, and a merge must still be able to tell
            // that a later change elsewhere is the later one.
            store.adopt(
                |current| {
                    document.apply_to(current);
                    for (path, at) in &document.settings.modified {
                        current.modified.insert(path.clone(), *at);
                    }
                },
                cx,
            )
        });
        Ok(())
    }

    /// 合并差异 for hosts: a host this computer does not have is imported,
    /// and one whose copy changed later elsewhere takes that copy's editable
    /// fields. A host changed here later keeps this computer's, and a merge
    /// deletes nothing.
    fn apply_merged_hosts_bytes(
        &mut self,
        bytes: &[u8],
        cx: &mut Context<Self>,
    ) -> Result<(), SharedString> {
        let records = cloud_sync::hosts_of(bytes).map_err(SharedString::from)?;
        let fresh = self.store.update(cx, |store, cx| {
            let saved: std::collections::HashMap<String, (HostId, u64)> = store
                .hosts()
                .iter()
                .map(|host| {
                    (
                        host.public_id.as_str().to_owned(),
                        (host.id, host.edited_ms),
                    )
                })
                .collect();
            let groups = local_group_paths(store);
            let mut fresh = std::collections::BTreeSet::new();
            for record in &records {
                match saved.get(&record.public_id) {
                    Some((id, edited)) if record.edited_ms > *edited => {
                        let Some(mut draft) = store
                            .hosts()
                            .iter()
                            .find(|host| host.id == *id)
                            .map(|host| host.draft())
                        else {
                            continue;
                        };
                        draft.name = record.name.clone().into();
                        draft.address = record.address.clone().into();
                        draft.port = record.port;
                        draft.user = record.user.clone().into();
                        draft.notes = record.notes.clone().into();
                        if let Some(group) = groups.get(&record.group) {
                            draft.group = Some(*group);
                        }
                        store.update(*id, draft, cx);
                        store.set_host_os(
                            *id,
                            record.os.as_deref().and_then(HostOs::from_stored),
                            cx,
                        );
                    }
                    Some(_) => {}
                    None => {
                        // Without a public id a host cannot be told apart
                        // from the next one, so it is not imported.
                        if !record.public_id.is_empty() {
                            fresh.insert(record.public_id.clone());
                        }
                    }
                }
            }
            fresh
        });
        if fresh.is_empty() {
            return Ok(());
        }
        // The hosts this computer does not have come in through the import
        // path, which also makes the groups they sit in.
        let only = cloud_sync::only_hosts(bytes, &fresh).map_err(SharedString::from)?;
        self.merge_hosts_bytes(&only, cx)
    }

    fn replace_hosts_bytes(
        &mut self,
        bytes: &[u8],
        cx: &mut Context<Self>,
    ) -> Result<(), SharedString> {
        let archive = cloud_sync::hosts_archive(bytes).map_err(SharedString::from)?;
        self.store.update(cx, |store, cx| {
            let groups: Vec<_> = store.groups().iter().map(|group| group.id).collect();
            for id in groups {
                store.remove_group(id, cx);
            }
            let hosts: Vec<_> = store.hosts().iter().map(|host| host.id).collect();
            for id in hosts {
                store.remove(id, cx);
            }
            crate::host::apply_import(store, &archive, cx);
        });
        Ok(())
    }

    fn merge_hosts_bytes(
        &mut self,
        bytes: &[u8],
        cx: &mut Context<Self>,
    ) -> Result<(), SharedString> {
        let archive = cloud_sync::hosts_archive(bytes).map_err(SharedString::from)?;
        self.store.update(cx, |store, cx| {
            crate::host::apply_import(store, &archive, cx);
        });
        Ok(())
    }

    fn on_install_cli_command(
        &mut self,
        _: &InstallCliCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.change_cli_integration(
            t!("workspace.cli.install_command_failed"),
            crate::cli::install_binary,
            window,
            cx,
        );
    }

    fn on_remove_cli_command(
        &mut self,
        _: &RemoveCliCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.change_cli_integration(
            t!("workspace.cli.remove_command_failed"),
            crate::cli::remove_binary,
            window,
            cx,
        );
    }

    fn on_install_agent_skill(
        &mut self,
        action: &InstallAgentSkill,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let agent = action.0;
        self.change_cli_integration(
            t!("workspace.cli.install_skill_failed"),
            move |paths| crate::cli::install_skill(paths, agent),
            window,
            cx,
        );
    }

    fn on_remove_agent_skill(
        &mut self,
        action: &RemoveAgentSkill,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let agent = action.0;
        self.change_cli_integration(
            t!("workspace.cli.remove_skill_failed"),
            move |paths| crate::cli::remove_skill(paths, agent),
            window,
            cx,
        );
    }

    fn on_refresh_cli_integration(
        &mut self,
        _: &RefreshCliIntegration,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cli_integration
            .update(cx, |integration, cx| integration.refresh(cx));
    }

    fn on_copy_agent_skill(
        &mut self,
        _: &CopyAgentSkill,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.write_to_clipboard(ClipboardItem::new_string(crate::cli::SKILL.to_string()));
        window.push_notification(Notification::success(t!("workspace.cli.skill_copied")), cx);
    }

    fn on_install_bridge(
        &mut self,
        _: &InstallBridge,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.change_bridge(
            t!("workspace.bridge.deploy_failed"),
            crate::bridge::install_bridge,
            window,
            cx,
        );
    }

    fn on_remove_bridge(&mut self, _: &RemoveBridge, window: &mut Window, cx: &mut Context<Self>) {
        self.change_bridge(
            t!("workspace.bridge.remove_failed"),
            crate::bridge::remove_bridge,
            window,
            cx,
        );
    }

    fn on_refresh_bridge_integration(
        &mut self,
        _: &RefreshBridgeIntegration,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bridge.update(cx, |bridge, cx| bridge.refresh(cx));
    }

    fn on_copy_bridge_path(
        &mut self,
        action: &CopyBridgePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = self
            .bridge
            .read(cx)
            .paths()
            .map(|paths| paths.program(action.0).display().to_string());
        let Some(path) = path else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(path));
        window.push_notification(
            Notification::success(t!("workspace.bridge.path_copied")),
            cx,
        );
    }

    /// Install or remove part of the external CLI off the main thread, then
    /// look again at what is there. Installing the command can wait on the
    /// system's administrator prompt.
    fn change_cli_integration(
        &mut self,
        failure: SharedString,
        change: impl FnOnce(&IntegrationPaths) -> std::io::Result<()> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let integration = self.cli_integration.clone();
        let Some(paths) = integration.read(cx).paths().cloned() else {
            return;
        };
        cx.spawn_in(window, async move |_, cx| {
            let result = cx.background_spawn(async move { change(&paths) }).await;
            let _ = cx.update(|window, cx| {
                match result {
                    // The user closed the administrator prompt.
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(error) => window.push_notification(
                        Notification::error(error.to_string()).title(failure),
                        cx,
                    ),
                    Ok(()) => {}
                }
                integration.update(cx, |integration, cx| integration.refresh(cx));
            });
        })
        .detach();
    }

    /// Deploy or remove the bastion bridge off the main thread, then look
    /// again at what is there.
    fn change_bridge(
        &mut self,
        failure: SharedString,
        change: impl FnOnce(&BridgePaths) -> std::io::Result<()> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bridge = self.bridge.clone();
        let Some(paths) = bridge.read(cx).paths().cloned() else {
            return;
        };
        cx.spawn_in(window, async move |_, cx| {
            let result = cx.background_spawn(async move { change(&paths) }).await;
            let _ = cx.update(|window, cx| {
                if let Err(error) = result {
                    window.push_notification(
                        Notification::error(error.to_string()).title(failure),
                        cx,
                    );
                }
                bridge.update(cx, |bridge, cx| bridge.refresh(cx));
            });
        })
        .detach();
    }

    fn on_close_settings(
        &mut self,
        _: &CloseSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(panel) = self.settings_tab.clone() {
            self.dock_area
                .update(cx, |area, cx| area.remove_panel(panel, window, cx));
        }
    }

    /// Display one tab of a tab group, found by its panel's entity.
    pub(super) fn activate_tab(
        &self,
        group: Option<WeakEntity<TabGroup>>,
        panel: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(group) = group.and_then(|group| group.upgrade()) else {
            return;
        };
        group.update(cx, |group, cx| {
            let target = PanelId::from(panel);
            if let Some(ix) = group
                .panels()
                .iter()
                .position(|panel| panel.panel_id(cx) == target)
            {
                group.select_tab(ix, window, cx);
            }
        });
    }

    /// Close a host's terminal tab. Goes through the dock area rather
    /// than the tab group: the group refuses to close the last tab of the
    /// center, and here every tab is closable.
    fn on_close_terminal(
        &mut self,
        action: &CloseTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_terminal(action.0, true, window, cx);
    }

    /// Close a remote terminal tab, asking first while its 文件 transfers or
    /// has files open with changes not saved yet, unless that was asked.
    pub(super) fn close_terminal(
        &mut self,
        id: RemoteTerminalId,
        ask_about_unsaved: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(&sidebar) = self.file_sidebars.get(&id)
            && self.ask_before_closing(sidebar, ask_about_unsaved, true, window, cx)
        {
            return;
        }
        self.remove_terminal(id, window, cx);
    }

    fn remove_terminal(
        &mut self,
        id: RemoteTerminalId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(panel) = self.terminals.get(&id).cloned() {
            self.dock_area
                .update(cx, |area, cx| area.remove_panel(panel, window, cx));
        }
    }

    fn on_close_explorer(
        &mut self,
        action: &CloseExplorer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_explorer(action.0, true, window, cx);
    }

    /// Close an SFTP tab, asking first while it transfers, and while files
    /// it opened have changes not saved yet unless that was asked already.
    pub(super) fn close_explorer(
        &mut self,
        id: ExplorerId,
        ask_about_unsaved: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.explorers.contains_key(&id)
            && !self.ask_before_closing(id, ask_about_unsaved, false, window, cx)
        {
            self.remove_explorer(id, window, cx);
        }
    }

    /// Ask before closing an explorer that transfers, or whose files have
    /// changes not saved yet (unless that was asked already): an SFTP tab,
    /// or a terminal's 文件 as the terminal closes. Confirming sends the
    /// explorer `CloseConfirmed`. `false` when there is nothing to ask.
    fn ask_before_closing(
        &mut self,
        id: ExplorerId,
        ask_about_unsaved: bool,
        terminal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(panel) = self.explorers.get(&id).cloned() else {
            return false;
        };
        let generation = panel.read(cx).generation();
        // Its remote files close with it: changes not saved yet would be
        // lost, so the question names them.
        let unsaved = if ask_about_unsaved {
            self.unsaved_files(&self.editors_of(id, cx), cx)
        } else {
            Vec::new()
        };
        let unsaved = (!unsaved.is_empty()).then(|| {
            let files = describe_files(&unsaved);
            if terminal {
                t!("workspace.unsaved.close_terminal", files = files)
            } else {
                t!("workspace.unsaved.close_sftp", files = files)
            }
            .to_string()
        });
        if panel.read(cx).is_transferring() {
            let direction = panel.read(cx).transfer_direction();
            confirm_close_transfer(
                id,
                generation,
                direction,
                unsaved,
                self.focus_handle.clone(),
                window,
                cx,
            );
        } else if let Some(unsaved) = unsaved {
            let dispatch = self.focus_handle.clone();
            confirm_danger(
                if terminal {
                    t!("workspace.unsaved.close_terminal_title")
                } else {
                    t!("workspace.unsaved.close_sftp_title")
                },
                Some(unsaved.into()),
                t!("workspace.unsaved.discard_and_close"),
                Rc::new(move |window, cx| {
                    dispatch.dispatch_explorer_action(
                        &ExplorerAction::new(id, ExplorerCommand::CloseConfirmed)
                            .with_generation(generation),
                        window,
                        cx,
                    )
                }),
                window,
                cx,
            );
        } else {
            return false;
        }
        true
    }

    /// Close an explorer the user agreed to close. A terminal's 文件 was
    /// asked about as its terminal closed: the terminal goes, and it with it.
    fn remove_explorer(&mut self, id: ExplorerId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(terminal) = self.sidebar_terminal(id) {
            self.remove_terminal(terminal, window, cx);
            return;
        }
        if let Some(panel) = self.explorers.get(&id).cloned() {
            self.cancel_prompts_for_owner(
                PromptOwner::Sftp(id, panel.read(cx).generation()),
                window,
                cx,
            );
            self.dock_area
                .update(cx, |area, cx| area.remove_panel(panel, window, cx));
        }
    }
    fn on_explorer_action(
        &mut self,
        action: &ExplorerAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.explorers.get(&action.explorer()).cloned() else {
            return;
        };
        if action
            .generation()
            .is_some_and(|g| g != panel.read(cx).generation())
        {
            return;
        }
        if matches!(action.command(), ExplorerCommand::CancelTransfer) {
            self.cancel_prompts_for_owner(
                PromptOwner::Sftp(action.explorer(), panel.read(cx).generation()),
                window,
                cx,
            );
        }
        // A file open in an editor already shows that editor: no second read,
        // no second tab.
        if let ExplorerCommand::Edit { remote, path } = action.command()
            && let Some(location) = panel.read(cx).edit_target(*remote, path.as_deref(), cx)
            && let Some(editor) = self.editor_for_location(action.explorer(), &location, cx)
        {
            self.show_editor(&editor, window, cx);
            return;
        }
        match action.command() {
            ExplorerCommand::Enqueue(job) => self.count(match job.direction() {
                TransferDirection::Upload => Counter::Upload,
                TransferDirection::Download => Counter::Download,
            }),
            // The sidebar's 文件 has no 查找文件 to count.
            ExplorerCommand::FindFiles
                if panel.read(cx).connection_state() == ConnectionState::Connected
                    && !panel.read(cx).is_sidebar() =>
            {
                self.count(Counter::SftpFind)
            }
            ExplorerCommand::Preview { remote, path } => {
                if let Some((_, kind)) = panel.read(cx).preview_target(*remote, path.as_deref(), cx)
                {
                    self.count(match kind {
                        PreviewKind::Image(_) => Counter::PreviewImage,
                        PreviewKind::Markdown => Counter::PreviewMarkdown,
                    });
                }
            }
            _ => {}
        }
        if matches!(action.command(), ExplorerCommand::CloseConfirmed) {
            self.remove_explorer(action.explorer(), window, cx);
        } else {
            panel.update(cx, |panel, cx| panel.execute(action.command(), window, cx));
        }
    }
    /// File-list shortcuts go to the explorer holding focus, not the tab
    /// activated last: two SFTP tabs can sit side by side in split groups.
    fn on_explorer_shortcut(
        &mut self,
        action: &ExplorerShortcut,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = self
            .explorers
            .iter()
            .find(|(_, panel)| panel.read(cx).contains_focus(window, cx))
            .map(|(id, _)| *id);
        if let Some(id) = focused {
            self.on_explorer_action(&ExplorerAction::new(id, action.0.clone()), window, cx);
        }
    }

    pub(super) fn on_close_local_terminal(
        &mut self,
        action: &CloseLocalTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(panel) = self.local_terminals.get(&action.0).cloned() {
            self.dock_area
                .update(cx, |area, cx| area.remove_panel(panel, window, cx));
        }
    }

    fn on_close_active_tab(
        &mut self,
        _: &CloseActiveTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.active_tab {
            self.close_center_tab(tab, window, cx);
        }
    }

    /// Close one center tab through its own close path, so an explorer that
    /// is uploading still asks first.
    pub(super) fn close_center_tab(
        &mut self,
        tab: CenterTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match tab {
            CenterTab::Terminal(id) => self.on_close_terminal(&CloseTerminal(id), window, cx),
            CenterTab::Explorer(id) => self.on_close_explorer(&CloseExplorer(id), window, cx),
            CenterTab::LocalTerminal(id) => {
                self.on_close_local_terminal(&CloseLocalTerminal(id), window, cx)
            }
            CenterTab::Settings => self.on_close_settings(&CloseSettings, window, cx),
            CenterTab::Editor(id) => self.on_close_editor(&CloseEditor(id), window, cx),
        }
    }

    /// The tab group holding a center tab, and the tab's panel id in it.
    pub(super) fn center_tab_location(
        &self,
        tab: CenterTab,
        cx: &App,
    ) -> Option<(Entity<TabGroup>, PanelId)> {
        let (group, entity) = match tab {
            CenterTab::Terminal(id) => {
                let panel = self.terminals.get(&id)?;
                (panel.read(cx).tab_group(), panel.entity_id())
            }
            CenterTab::Explorer(id) => {
                let panel = self.explorers.get(&id)?;
                (panel.read(cx).tab_group(), panel.entity_id())
            }
            CenterTab::LocalTerminal(id) => {
                let panel = self.local_terminals.get(&id)?;
                (panel.read(cx).tab_group(), panel.entity_id())
            }
            CenterTab::Settings => {
                let panel = self.settings_tab.as_ref()?;
                (panel.read(cx).tab_group(), panel.entity_id())
            }
            CenterTab::Editor(id) => {
                let panel = self.editors.get(&id)?;
                (panel.read(cx).tab_group(), panel.entity_id())
            }
        };
        Some((group?.upgrade()?, PanelId::from(entity)))
    }

    /// The center tab a dock panel stands for, if it is one of ours.
    pub(super) fn center_tab_for_panel(&self, panel: PanelId) -> Option<CenterTab> {
        let is = |entity: EntityId| PanelId::from(entity) == panel;
        self.terminals
            .iter()
            .find(|(_, entity)| is(entity.entity_id()))
            .map(|(id, _)| CenterTab::Terminal(*id))
            .or_else(|| {
                self.explorers
                    .iter()
                    .find(|(_, entity)| is(entity.entity_id()))
                    .map(|(id, _)| CenterTab::Explorer(*id))
            })
            .or_else(|| {
                self.local_terminals
                    .iter()
                    .find(|(_, entity)| is(entity.entity_id()))
                    .map(|(id, _)| CenterTab::LocalTerminal(*id))
            })
            .or_else(|| {
                self.settings_tab
                    .as_ref()
                    .filter(|panel| is(panel.entity_id()))
                    .map(|_| CenterTab::Settings)
            })
            .or_else(|| {
                self.editors
                    .iter()
                    .find(|(_, entity)| is(entity.entity_id()))
                    .map(|(id, _)| CenterTab::Editor(*id))
            })
    }

    fn on_close_tabs(&mut self, action: &CloseTabs, window: &mut Window, cx: &mut Context<Self>) {
        let Some((group, anchor)) = self.center_tab_location(action.tab, cx) else {
            return;
        };
        let panels: Vec<PanelId> = group
            .read(cx)
            .panels()
            .iter()
            .map(|panel| panel.panel_id(cx))
            .collect();
        let Some(ix) = panels.iter().position(|panel| *panel == anchor) else {
            return;
        };
        let tabs: Vec<CenterTab> = action
            .scope
            .targets(panels.len(), ix)
            .into_iter()
            .filter_map(|target| self.center_tab_for_panel(panels[target]))
            .collect();
        self.close_center_tabs(tabs, window, cx);
    }

    fn on_rename_terminal(
        &mut self,
        action: &RenameTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(panel) = self.terminals.get(&action.0).cloned() {
            open_rename_tab_dialog(panel, window, cx);
        }
    }

    fn on_rename_explorer(
        &mut self,
        action: &RenameExplorer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(panel) = self.explorers.get(&action.0).cloned() {
            open_rename_tab_dialog(panel, window, cx);
        }
    }

    fn on_copy_host_address(
        &mut self,
        action: &CopyHostAddress,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self
            .store
            .read(cx)
            .host(action.0)
            .map(|host| host.address.clone())
        else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(host.to_string()));
        window.push_notification(
            Notification::success(t!("workspace.copied", text = host)),
            cx,
        );
    }

    fn on_copy_host_id(
        &mut self,
        action: &CopyHostId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(public_id) = self
            .store
            .read(cx)
            .host(action.0)
            .map(|host| host.public_id.clone())
        else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(public_id.to_string()));
        window.push_notification(
            Notification::success(t!("workspace.copied_id", id = public_id)),
            cx,
        );
    }

    /// Copy the addresses of several hosts, one a line. Hosts without an
    /// address have nothing to copy and are left out.
    fn on_copy_host_addresses(
        &mut self,
        action: &CopyHostAddresses,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let addresses: Vec<String> = {
            let store = self.store.read(cx);
            action
                .0
                .iter()
                .filter_map(|id| store.host(*id))
                .filter(|host| host.kind().has_address() && !host.address.trim().is_empty())
                .map(|host| host.address.to_string())
                .collect()
        };
        if addresses.is_empty() {
            return;
        }
        let count = addresses.len();
        cx.write_to_clipboard(ClipboardItem::new_string(addresses.join("\n")));
        window.push_notification(
            Notification::success(tn!("workspace.copied_many", count)),
            cx,
        );
    }

    /// Copy the public IDs of several hosts, one a line.
    fn on_copy_host_ids(
        &mut self,
        action: &CopyHostIds,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids: Vec<String> = {
            let store = self.store.read(cx);
            action
                .0
                .iter()
                .filter_map(|id| store.host(*id))
                .map(|host| host.public_id.to_string())
                .collect()
        };
        if ids.is_empty() {
            return;
        }
        let count = ids.len();
        cx.write_to_clipboard(ClipboardItem::new_string(ids.join("\n")));
        window.push_notification(
            Notification::success(tn!("workspace.copied_many", count)),
            cx,
        );
    }

    fn on_restart_local_terminal(
        &mut self,
        action: &RestartLocalTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(panel) = self.local_terminals.get(&action.0).cloned() {
            // A saved terminal starts again where its shell was last.
            let saved = self
                .saved_terminals
                .get(&action.0)
                .and_then(|id| self.store.read(cx).saved_terminal(*id))
                .cloned();
            let factory = self.local_terminal_factory(saved.as_ref(), false, cx);
            panel.update(cx, |panel, cx| panel.restart(factory, window, cx));
        }
    }

    /// A transport for a local terminal starting now: the shell
    /// 设置 › 终端 › 本地终端 names at this moment, in the folder a saved
    /// terminal was last in; opening (rather than restarting) it, drawing
    /// what it kept first.
    fn local_terminal_factory(
        &self,
        saved: Option<&SavedTerminal>,
        opening: bool,
        cx: &App,
    ) -> SharedTerminalTransportFactory {
        let settings = self.settings.read(cx).settings();
        let replay = saved.filter(|_| opening).and_then(|saved| {
            super::projects::kept_replay(self.store.read(cx), &settings, saved.id)
        });
        self.local_terminal_provider
            .factory_for(&super::projects::local_launch(&settings, saved, replay))
    }

    /// The terminal of the center tab shown most recently, remote or local.
    fn active_terminal(&self, cx: &App) -> Option<Entity<TerminalView>> {
        match self.active_tab? {
            CenterTab::Terminal(id) => Some(self.terminals.get(&id)?.read(cx).terminal().clone()),
            CenterTab::LocalTerminal(id) => {
                Some(self.local_terminals.get(&id)?.read(cx).terminal().clone())
            }
            CenterTab::Explorer(_) | CenterTab::Settings | CenterTab::Editor(_) => None,
        }
    }

    fn on_copy_terminal(&mut self, _: &CopyTerminal, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(terminal) = self.active_terminal(cx) {
            terminal.update(cx, |terminal, cx| terminal.copy_selection(cx));
        }
    }

    fn on_paste_terminal(&mut self, _: &PasteTerminal, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(terminal) = self.active_terminal(cx) {
            terminal.update(cx, |terminal, cx| terminal.paste_clipboard(cx));
        }
    }

    fn on_select_all_terminal(
        &mut self,
        _: &SelectAllTerminal,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(terminal) = self.active_terminal(cx) {
            terminal.update(cx, |terminal, cx| terminal.select_all(cx));
        }
    }

    fn on_find_in_terminal(
        &mut self,
        _: &FindInTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(terminal) = self.active_terminal(cx) {
            terminal.update(cx, |terminal, cx| terminal.open_find(window, cx));
            self.count(Counter::Find);
        }
    }

    fn on_find_next_in_terminal(
        &mut self,
        _: &FindNextInTerminal,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(terminal) = self.active_terminal(cx) {
            terminal.update(cx, |terminal, cx| {
                terminal.step_find(SearchDirection::Down, cx)
            });
        }
    }

    fn on_find_previous_in_terminal(
        &mut self,
        _: &FindPreviousInTerminal,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(terminal) = self.active_terminal(cx) {
            terminal.update(cx, |terminal, cx| {
                terminal.step_find(SearchDirection::Up, cx)
            });
        }
    }

    fn on_dismiss_terminal_find(
        &mut self,
        _: &DismissTerminalFind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(terminal) = self.active_terminal(cx) {
            terminal.update(cx, |terminal, cx| terminal.dismiss_find(window, cx));
        }
    }

    fn on_clear_terminal(&mut self, _: &ClearTerminal, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(terminal) = self.active_terminal(cx) {
            terminal.update(cx, |terminal, cx| terminal.clear(cx));
        }
    }

    fn on_send_break(&mut self, action: &SendBreak, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(terminal) = self.terminals.get(&action.0) {
            terminal.read(cx).send_break(cx);
        }
    }

    fn on_disconnect_terminal(
        &mut self,
        action: &DisconnectTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = action.0;
        self.cancel_prompts_for_terminal(id, window, cx);
        if let Some(terminal) = self.terminals.get(&id).cloned() {
            terminal.update(cx, |terminal, cx| terminal.disconnect(cx));
            self.disconnect_file_sidebar(id, window, cx);
        }
    }

    /// A terminal's 文件 goes down with it at once, rather than finding out
    /// when its channel ends and then retrying for a while.
    fn disconnect_file_sidebar(
        &mut self,
        terminal: RemoteTerminalId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(panel) = self.file_sidebar(terminal).cloned() {
            panel.update(cx, |panel, cx| panel.disconnect(window, cx));
        }
    }

    fn on_reconnect_terminal(
        &mut self,
        action: &ReconnectTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = action.0;
        self.cancel_prompts_for_terminal(id, window, cx);
        if let Some(terminal) = self.terminals.get(&id).cloned() {
            terminal.update(cx, |terminal, cx| terminal.reconnect(window, cx));
        }
    }

    fn on_new_host(&mut self, _: &NewHost, window: &mut Window, cx: &mut Context<Self>) {
        open_host_dialog(
            None,
            false,
            None,
            self.store.clone(),
            self.connection_tester.clone(),
            window,
            cx,
        );
    }

    fn on_new_temporary_connection(
        &mut self,
        _: &NewTemporaryConnection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        open_temporary_connection_dialog(
            self.store.clone(),
            self.connection_tester.clone(),
            self.focus_handle.clone(),
            window,
            cx,
        );
    }

    fn on_quick_connect(&mut self, _: &QuickConnect, window: &mut Window, cx: &mut Context<Self>) {
        open_quick_connect_dialog(self.store.clone(), self.focus_handle.clone(), window, cx);
    }

    fn on_edit_host(&mut self, action: &EditHost, window: &mut Window, cx: &mut Context<Self>) {
        // A host opened from a link is not saved, so there is nothing to
        // edit.
        if self
            .store
            .read(cx)
            .hosts()
            .iter()
            .any(|host| host.id == action.0)
        {
            open_host_dialog(
                Some(action.0),
                self.has_tabs(action.0, cx),
                None,
                self.store.clone(),
                self.connection_tester.clone(),
                window,
                cx,
            );
        }
    }

    fn on_duplicate_host(
        &mut self,
        action: &DuplicateHost,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let copy = self
            .store
            .update(cx, |store, cx| store.duplicate(action.0, cx));
        if let Some(copy) = copy {
            self.host_panel
                .update(cx, |panel, cx| panel.select_node(HostNode::Host(copy), cx));
        }
    }

    /// Duplicate each host of a multi-selection in its group, then show the
    /// last copy: a fresh copy is a single selection, as after one duplicate.
    fn on_duplicate_hosts(
        &mut self,
        action: &DuplicateHosts,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut last = None;
        for id in action.0.iter().copied() {
            if let Some(copy) = self.store.update(cx, |store, cx| store.duplicate(id, cx)) {
                last = Some(copy);
            }
        }
        if let Some(copy) = last {
            self.host_panel
                .update(cx, |panel, cx| panel.select_node(HostNode::Host(copy), cx));
        }
    }

    fn on_move_host_node(&mut self, action: &MoveHostNode, _: &mut Window, cx: &mut Context<Self>) {
        let moved = self.store.update(cx, |store, cx| {
            store.move_node(action.source, action.destination, cx)
        });
        if moved {
            self.host_panel
                .update(cx, |panel, cx| panel.reveal_node(action.source, cx));
        }
    }

    fn on_delete_host(&mut self, action: &DeleteHost, window: &mut Window, cx: &mut Context<Self>) {
        let id = action.0;
        // Saved hosts only: one opened from a link goes with its tabs.
        let Some(host) = self
            .store
            .read(cx)
            .hosts()
            .iter()
            .find(|host| host.id == id)
            .cloned()
        else {
            return;
        };
        let workspace = cx.entity().downgrade();
        let store = self.store.read(cx);
        let dependents = Dependents {
            forwards: store.forwards_of(id).count(),
            jump_users: store.jump_users(&[id]),
        };
        confirm_delete_host(
            &host,
            dependents,
            Rc::new(move |_, cx| {
                workspace
                    .update(cx, |this, cx| this.remove_host(id, cx))
                    .ok();
            }),
            window,
            cx,
        );
    }

    /// Its open tabs stay: each has the host as it took it.
    fn remove_host(&mut self, id: HostId, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            store.remove(id, cx);
        });
    }

    /// Delete several hosts after one question that says how many. A host
    /// that has gone meanwhile is not counted; its tabs stay, as after any
    /// delete.
    fn on_delete_hosts(
        &mut self,
        action: &DeleteHosts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hosts: Vec<Host> = {
            let store = self.store.read(cx);
            action
                .0
                .iter()
                .filter_map(|id| store.host(*id))
                .cloned()
                .collect()
        };
        if hosts.is_empty() {
            return;
        }
        let ids: Vec<HostId> = hosts.iter().map(|host| host.id).collect();
        let dependents = {
            let store = self.store.read(cx);
            Dependents {
                forwards: ids.iter().map(|id| store.forwards_of(*id).count()).sum(),
                jump_users: store.jump_users(&ids),
            }
        };
        let workspace = cx.entity().downgrade();
        confirm_delete_hosts(
            &hosts,
            dependents,
            Rc::new(move |_, cx| {
                workspace
                    .update(cx, |this, cx| {
                        for id in &ids {
                            this.remove_host(*id, cx);
                        }
                    })
                    .ok();
            }),
            window,
            cx,
        );
    }

    fn on_new_host_in_group(
        &mut self,
        action: &NewHostInGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        open_host_dialog(
            None,
            false,
            Some(action.0),
            self.store.clone(),
            self.connection_tester.clone(),
            window,
            cx,
        );
    }

    fn on_new_group(&mut self, _: &NewGroup, window: &mut Window, cx: &mut Context<Self>) {
        open_group_dialog(None, None, self.store.clone(), window, cx);
    }

    fn on_expand_all_groups(
        &mut self,
        _: &ExpandAllGroups,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_all_groups_expanded(true, cx);
    }

    fn on_collapse_all_groups(
        &mut self,
        _: &CollapseAllGroups,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_all_groups_expanded(false, cx);
    }

    fn set_all_groups_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.set_all_groups_expanded(expanded, cx));
        self.host_panel
            .update(cx, |panel, cx| panel.set_all_groups_expanded(expanded, cx));
    }

    fn on_new_child_group(
        &mut self,
        action: &NewChildGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).group(action.0).is_some() {
            open_group_dialog(None, Some(action.0), self.store.clone(), window, cx);
        }
    }

    fn on_rename_group(
        &mut self,
        action: &RenameGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).group(action.0).is_some() {
            open_group_dialog(Some(action.0), None, self.store.clone(), window, cx);
        }
    }

    fn on_delete_group(
        &mut self,
        action: &DeleteGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = action.0;
        let store = self.store.read(cx);
        let Some(group) = store.group(id) else {
            return;
        };
        let name = group.name.to_string();
        let subgroups = store.descendant_groups(id).len();
        let doomed = store.hosts_under(id);
        let dependents = Dependents {
            forwards: doomed.iter().map(|id| store.forwards_of(*id).count()).sum(),
            jump_users: store.jump_users(&doomed),
        };
        let workspace = cx.entity().downgrade();
        confirm_delete_group(
            &name,
            doomed.len(),
            subgroups,
            dependents,
            Rc::new(move |_, cx| {
                workspace
                    .update(cx, |this, cx| this.remove_group(id, cx))
                    .ok();
            }),
            window,
            cx,
        );
    }

    /// The store cascades the delete; the hosts' open tabs stay.
    fn remove_group(&mut self, id: GroupId, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.remove_group(id, cx));
    }

    fn on_toggle_host_panel(
        &mut self,
        _: &ToggleHostPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dock_area.update(cx, |area, cx| {
            area.toggle_dock(DockPlacement::Left, window, cx);
        });
        cx.notify();
    }

    fn on_maximize_window(
        &mut self,
        _: &MaximizeWindow,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        if !window.is_maximized() {
            window.zoom_window();
        }
    }

    fn on_restore_window(&mut self, _: &RestoreWindow, window: &mut Window, _: &mut Context<Self>) {
        if window.is_maximized() {
            crate::app::restore_window(window);
        }
    }

    /// 显示或隐藏 ShellRS: in front of other apps, or away when it already
    /// is.
    pub(super) fn on_show_or_hide_app(
        &mut self,
        _: &ShowOrHideApp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.is_window_active() {
            crate::app::send_back(window, cx);
        } else {
            crate::app::bring_forward(window, cx);
        }
    }

    /// The title bar's quick switch: it picks 应用外观 outright, leaving
    /// 跟随系统 if that was chosen, and the settings observer applies it.
    fn on_toggle_theme(&mut self, _: &ToggleTheme, _: &mut Window, cx: &mut Context<Self>) {
        let appearance = if cx.theme().is_dark() {
            Appearance::Light
        } else {
            Appearance::Dark
        };
        self.settings.update(cx, |settings, cx| {
            settings.update(|settings| settings.appearance = appearance, cx)
        });
    }

    /// Saved like any setting; applying it redraws every SFTP tab.
    fn on_set_file_size_format(
        &mut self,
        action: &SetFileSizeFormat,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let format = action.0;
        self.settings.update(cx, |settings, cx| {
            settings.update(|settings| settings.file_size_format = format, cx)
        });
    }

    /// Saved like any setting; applying it lists that side of every SFTP
    /// tab again.
    fn on_toggle_hidden_files(
        &mut self,
        action: &ToggleHiddenFiles,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let side = action.0;
        self.settings.update(cx, |settings, cx| {
            settings.update(|settings| settings.show_hidden.toggle(side), cx)
        });
    }

    /// Saved like any setting; applying it lays the host tree's rows out
    /// again.
    fn on_toggle_host_details(
        &mut self,
        _: &ToggleHostDetails,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.update(cx, |settings, cx| {
            settings.update(
                |settings| settings.host_details = !settings.host_details,
                cx,
            )
        });
    }

    fn on_focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dock_area.read(cx).is_dock_open(DockPlacement::Left) {
            self.dock_area.update(cx, |area, cx| {
                area.toggle_dock(DockPlacement::Left, window, cx);
            });
        }
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.focus_search(window, cx));
    }

    /// The interface larger or smaller, through the settings (外观 › 界面字号),
    /// which keep it in range and for the next launch; applying them sizes
    /// the interface.
    fn change_interface_font_size(&mut self, size: impl FnOnce(f32) -> f32, cx: &mut App) {
        self.settings.update(cx, |store, cx| {
            store.update(
                |settings| settings.interface.font_size = size(settings.interface.font_size),
                cx,
            )
        });
    }

    fn on_zoom_in(&mut self, _: &ZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        self.change_interface_font_size(|size| size + INTERFACE_ZOOM_STEP, cx);
    }

    fn on_zoom_out(&mut self, _: &ZoomOut, _: &mut Window, cx: &mut Context<Self>) {
        self.change_interface_font_size(|size| size - INTERFACE_ZOOM_STEP, cx);
    }

    fn on_zoom_reset(&mut self, _: &ZoomReset, _: &mut Window, cx: &mut Context<Self>) {
        self.change_interface_font_size(|_| DEFAULT_INTERFACE_FONT_SIZE, cx);
    }

    /// The terminals' text a pixel larger or smaller, through the settings
    /// (终端 › 字号), which keep it in range and for the next launch.
    fn change_terminal_font_size(&mut self, size: impl FnOnce(f32) -> f32, cx: &mut App) {
        self.settings.update(cx, |store, cx| {
            store.update(
                |settings| settings.terminal_font.size = size(settings.terminal_font.size),
                cx,
            )
        });
    }

    fn on_zoom_terminal_in(&mut self, _: &ZoomTerminalIn, _: &mut Window, cx: &mut Context<Self>) {
        self.change_terminal_font_size(|size| size + 1., cx);
    }

    fn on_zoom_terminal_out(
        &mut self,
        _: &ZoomTerminalOut,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.change_terminal_font_size(|size| size - 1., cx);
    }

    fn on_zoom_terminal_reset(
        &mut self,
        _: &ZoomTerminalReset,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.change_terminal_font_size(|_| DEFAULT_FONT_SIZE, cx);
    }
}

fn new_terminal_panel(
    store: &Entity<HostStore>,
    transports: HostTerminalTransports,
    terminal_id: RemoteTerminalId,
    host_id: HostId,
    copy: Option<TerminalCopy>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> (Entity<TerminalPanel>, Subscription) {
    let panel = cx.new(|cx| match copy {
        Some(copy) => {
            TerminalPanel::from_copy(terminal_id, copy, store.clone(), transports, window, cx)
        }
        None => TerminalPanel::new(terminal_id, host_id, store.clone(), transports, window, cx),
    });
    let subscription = cx.subscribe_in(
        &panel,
        window,
        |this, _, event: &TerminalPanelEvent, window, cx| match event {
            TerminalPanelEvent::Input(id, input) => {
                this.broadcast_input(CenterTab::Terminal(*id), input, cx);
            }
            TerminalPanelEvent::Activated(terminal_id, _) => {
                this.set_active_tab(Some(CenterTab::Terminal(*terminal_id)), window, cx)
            }
            TerminalPanelEvent::Closed(terminal_id, host_id) => {
                this.cancel_prompts_for_terminal(*terminal_id, window, cx);
                this.terminals.remove(terminal_id);
                this.close_file_sidebar(*terminal_id, window, cx);
                this.directory_follow.remove(terminal_id);
                this.sync_broadcast(cx);
                this.sync_compose(window, cx);
                if this.active_tab == Some(CenterTab::Terminal(*terminal_id)) {
                    this.set_active_tab(None, window, cx);
                }
                this.forget_unused_temporary_host(*host_id, window, cx);
            }
            TerminalPanelEvent::StatusChanged(..) => {
                this.sync_broadcast(cx);
                this.sync_compose(window, cx);
                cx.notify();
            }
            TerminalPanelEvent::Connected(terminal_id, host_id) => {
                this.count_connection(*host_id, false, cx);
                this.store
                    .update(cx, |store, cx| store.record_connection(*host_id, cx));
                // A Telnet or serial terminal has no 文件 beside it.
                if this
                    .terminals
                    .get(terminal_id)
                    .is_none_or(|panel| !panel.read(cx).host().is_ssh())
                {
                    return;
                }
                // A new connection, maybe to another machine: its folder is
                // what it reports from now on, and it is checked afresh,
                // first, so the check runs before 文件's channel opens.
                if let Some(panel) = this.file_sidebar(*terminal_id).cloned() {
                    panel.update(cx, |panel, _| panel.forget_follow_target());
                }
                if this.tool_showing(cx) == Some(ToolKind::Files)
                    && this.tool_terminal(cx).map(|shown| shown.id) == Some(*terminal_id)
                {
                    this.check_directory_follow(*terminal_id, window, cx);
                }
                // 文件 comes back with its terminal: a channel on the new
                // connection, whatever the old one's state.
                if let Some(panel) = this.file_sidebar(*terminal_id).cloned()
                    && panel.read(cx).can_reconnect()
                {
                    let id = panel.read(cx).id();
                    this.on_explorer_action(
                        &ExplorerAction::new(id, ExplorerCommand::Reconnect),
                        window,
                        cx,
                    );
                }
            }
            TerminalPanelEvent::PromptRequested(terminal_id, host_id, prompt) => this
                .enqueue_prompt(
                    PromptOwner::Terminal(*terminal_id),
                    *host_id,
                    prompt.clone(),
                    window,
                    cx,
                ),
            TerminalPanelEvent::HostOsDetected(host_id, os) => {
                let (host_id, os) = (*host_id, *os);
                this.store
                    .update(cx, |store, cx| store.set_host_os(host_id, Some(os), cx));
            }
            TerminalPanelEvent::Notice(terminal_id, notice) => {
                this.on_terminal_notice(CenterTab::Terminal(*terminal_id), notice, window, cx)
            }
            TerminalPanelEvent::DirectoryChanged(terminal_id, directory) => {
                this.follow_directory(*terminal_id, directory, window, cx)
            }
            TerminalPanelEvent::ZmodemAsk(terminal_id, direction) => {
                this.ask_zmodem(CenterTab::Terminal(*terminal_id), *direction, window, cx)
            }
            TerminalPanelEvent::FilesDropped(terminal_id, files) => {
                this.upload_dropped(*terminal_id, files, window, cx)
            }
        },
    );
    (panel, subscription)
}

struct AuthenticationPromptForm {
    fields: Vec<(ConnectionPromptField, Entity<InputState>)>,
}

impl AuthenticationPromptForm {
    fn new(
        fields: Vec<ConnectionPromptField>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let fields = fields
            .into_iter()
            .map(|field| {
                let echo = field.echo();
                let input = cx.new(|cx| InputState::new(window, cx).masked(!echo));
                (field, input)
            })
            .collect();
        Self { fields }
    }

    fn take_answers(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<ConnectionSecret> {
        self.fields
            .iter()
            .map(|(_, input)| {
                let answer = ConnectionSecret::new(input.read(cx).value().to_string());
                input.update(cx, |input, cx| input.set_value("", window, cx));
                answer
            })
            .collect()
    }
}

impl Render for AuthenticationPromptForm {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Form::new().children(
            self.fields
                .iter()
                .enumerate()
                .map(|(index, (field, input))| {
                    let mut input = Input::new(input).id(("ssh-auth-answer", index)).small();
                    if !field.echo() {
                        input = input.content_type(InputContentType::Password).mask_toggle();
                    }
                    Field::new().label(field.label().to_string()).child(input)
                }),
        )
    }
}

/// An SFTP tab, or a terminal's 文件, for `host` as it is now, logging in
/// with `login`.
fn new_explorer_panel(
    workspace: &Workspace,
    id: ExplorerId,
    host: Host,
    login: HostLogin,
    route: SftpRoute,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> (Entity<ExplorerPanel>, Subscription) {
    let panel = cx.new(|cx| {
        ExplorerPanel::new(
            id,
            host,
            login,
            workspace.store.clone(),
            workspace.sftp_provider.clone(),
            route,
            workspace.local_directory_provider.clone(),
            workspace.focus_handle.clone(),
            window,
            cx,
        )
    });
    let subscription = cx.subscribe_in(
        &panel,
        window,
        |this, _, event: &ExplorerPanelEvent, window, cx| match event {
            ExplorerPanelEvent::Activated(id) => {
                this.set_active_tab(Some(CenterTab::Explorer(*id)), window, cx)
            }
            ExplorerPanelEvent::Closed(id, host_id) => {
                // Its remote files can no longer be written: their editors
                // go with it (anything unsaved was asked about first).
                for editor in this.editors_of(*id, cx) {
                    this.remove_editor(editor, window, cx);
                }
                this.explorers.remove(id);
                if this.active_tab == Some(CenterTab::Explorer(*id)) {
                    this.set_active_tab(None, window, cx);
                }
                let sidebars = this.file_sidebars.len();
                this.file_sidebars.retain(|_, sidebar| sidebar != id);
                if this.file_sidebars.len() != sidebars {
                    // The right sidebar lets go of it.
                    this.sync_tool_sidebar(window, cx);
                }
                this.forget_unused_temporary_host(*host_id, window, cx);
            }
            ExplorerPanelEvent::StateChanged(id, host_id) => {
                if let Some(panel) = this.explorers.get(id) {
                    let generation = panel.read(cx).generation();
                    this.prompt_queue.retain(|(owner,_,_)| !matches!(owner,PromptOwner::Sftp(s,g) if s == id && *g != generation));
                    if let Some((owner @ PromptOwner::Sftp(s,g),_,_)) = this.active_prompt && s == *id && g != generation {
                        this.cancel_prompts_for_owner(owner,window,cx);
                    }
                }
                // Only connecting, connected and disconnected change it. A
                // terminal's 文件 logs in nowhere: `tool_files` counts it.
                if this.explorers.get(id).is_some_and(|panel| {
                    let panel = panel.read(cx);
                    panel.connection_state() == ConnectionState::Connected && !panel.is_sidebar()
                }) {
                    this.count_connection(*host_id, true, cx);
                    this.store
                        .update(cx, |store, cx| store.record_connection(*host_id, cx));
                }
            },
            ExplorerPanelEvent::StatusChanged(id) => {
                if this.active_tab == Some(CenterTab::Explorer(*id)) {
                    cx.notify();
                }
            }
            ExplorerPanelEvent::PromptRequested(id, host_id, generation, prompt) => this.enqueue_prompt(
                PromptOwner::Sftp(*id, *generation),
                *host_id,
                prompt.clone(),
                window,
                cx,
            ),
            ExplorerPanelEvent::EditFile(id, location, file) => {
                this.open_editor(*id, location.clone(), file.clone(), window, cx)
            }
        },
    );
    (panel, subscription)
}

fn new_local_terminal_panel(
    id: LocalTerminalId,
    factory: SharedTerminalTransportFactory,
    name: Option<SavedName>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> (Entity<LocalTerminalPanel>, Subscription) {
    let panel = cx.new(|cx| LocalTerminalPanel::new(id, factory, name, window, cx));
    let subscription = cx.subscribe_in(
        &panel,
        window,
        |this, panel, event: &LocalTerminalPanelEvent, window, cx| match event {
            LocalTerminalPanelEvent::Input(id, input) => {
                this.broadcast_input(CenterTab::LocalTerminal(*id), input, cx);
            }
            LocalTerminalPanelEvent::Activated(id) => {
                this.set_active_tab(Some(CenterTab::LocalTerminal(*id)), window, cx);
                cx.notify();
            }
            LocalTerminalPanelEvent::Closed(id) => {
                this.keep_what_it_shows(*id, panel, cx);
                this.local_terminals.remove(id);
                this.saved_terminals.remove(id);
                if this.front_saved_terminal == Some(*id) {
                    this.front_saved_terminal = None;
                }
                this.sync_broadcast(cx);
                this.sync_compose(window, cx);
                if this.active_tab == Some(CenterTab::LocalTerminal(*id)) {
                    this.set_active_tab(None, window, cx);
                }
                this.sync_saved_terminals(cx);
                cx.notify();
            }
            LocalTerminalPanelEvent::StatusChanged(id) => {
                this.on_local_terminal_retitled(*id, cx);
                this.sync_broadcast(cx);
                this.sync_compose(window, cx);
                cx.notify();
            }
            LocalTerminalPanelEvent::WorkingDirectory(id, folder) => {
                this.on_local_terminal_moved(*id, folder, cx);
            }
            LocalTerminalPanelEvent::Notice(id, notice) => {
                this.on_terminal_notice(CenterTab::LocalTerminal(*id), notice, window, cx)
            }
            LocalTerminalPanelEvent::ZmodemAsk(id, direction) => {
                this.ask_zmodem(CenterTab::LocalTerminal(*id), *direction, window, cx)
            }
        },
    );
    (panel, subscription)
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Every change of a connection or an upload leads here, so this is
        // where the system-shutdown hook learns whether a quit must ask;
        // nothing has to poll the panels for it.
        crate::app::set_connections_in_use(!self.in_use(cx).is_empty());
        let status = match self.active_tab {
            // A terminal tells its own connection, to the host as it took it.
            Some(CenterTab::Terminal(id)) => match self.terminals.get(&id) {
                Some(panel) => {
                    let panel = panel.read(cx);
                    WorkspaceStatus::Host(
                        Some((panel.host().clone(), panel.connection_state(cx))),
                        Some(panel.status(cx)),
                    )
                }
                None => WorkspaceStatus::Host(None, None),
            },
            Some(CenterTab::LocalTerminal(id)) => self
                .local_terminals
                .get(&id)
                .map(|panel| WorkspaceStatus::Local(panel.read(cx).status(cx)))
                .unwrap_or(WorkspaceStatus::Host(None, None)),
            // An SFTP tab tells its own connection, and what went wrong in it.
            Some(CenterTab::Explorer(id)) => match self.explorers.get(&id) {
                Some(panel) => {
                    let panel = panel.read(cx);
                    WorkspaceStatus::Explorer(Some(panel.host().clone()), panel.status(cx))
                }
                None => WorkspaceStatus::Host(None, None),
            },
            // An editor of a remote file tells the connection of the SFTP
            // tab its saves go through.
            Some(CenterTab::Editor(id)) => match self.editors.get(&id) {
                Some(editor) => {
                    let editor = editor.read(cx);
                    let remote = editor.explorer_id().map(|explorer| {
                        let panel = self.explorers.get(&explorer).map(|panel| panel.read(cx));
                        (
                            panel.map(|panel| panel.host().clone()),
                            panel.map_or(ConnectionState::Disconnected, |panel| {
                                panel.connection_state()
                            }),
                        )
                    });
                    WorkspaceStatus::Editor {
                        remote,
                        cursor: editor.cursor_label(),
                        format: editor.format_label(),
                    }
                }
                None => WorkspaceStatus::Host(None, None),
            },
            _ => WorkspaceStatus::Host(None, None),
        };
        let sidebar = self.sidebar_showing(cx);
        let switch_progress = self
            .switch_end
            .sample(sidebar.is_some(), window, cx.entity_id());
        let running_forwards = self.forwards.read(cx).active_count();
        let tool = self.tool_showing(cx);
        let offered_tools = self.offered_tools(cx);

        div()
            .id("workspace")
            .key_context("Workspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_new_host))
            .on_action(cx.listener(Self::on_new_temporary_connection))
            .on_action(cx.listener(Self::on_quick_connect))
            .on_action(cx.listener(Self::on_new_local_terminal))
            .on_action(cx.listener(Self::on_toggle_terminal_broadcast))
            .on_action(cx.listener(Self::on_set_broadcast_target))
            .on_action(cx.listener(Self::on_toggle_compose_pane))
            .on_action(cx.listener(Self::on_send_compose))
            .on_action(cx.listener(Self::on_send_compose_snippet))
            .on_action(cx.listener(Self::on_send_compose_interrupt))
            .on_action(cx.listener(Self::on_toggle_broadcast_keys))
            .on_action(cx.listener(Self::on_edit_host))
            .on_action(cx.listener(Self::on_duplicate_host))
            .on_action(cx.listener(Self::on_duplicate_hosts))
            .on_action(cx.listener(Self::on_move_host_node))
            .on_action(cx.listener(Self::on_delete_host))
            .on_action(cx.listener(Self::on_delete_hosts))
            .on_action(cx.listener(Self::on_new_host_in_group))
            .on_action(cx.listener(Self::on_new_group))
            .on_action(cx.listener(Self::on_import_ssh_config))
            .on_action(cx.listener(Self::on_import_known_hosts))
            .on_action(cx.listener(Self::on_import_xshell))
            .on_action(cx.listener(Self::on_export_hosts))
            .on_action(cx.listener(Self::on_import_hosts_file))
            .on_action(cx.listener(Self::on_expand_all_groups))
            .on_action(cx.listener(Self::on_collapse_all_groups))
            .on_action(cx.listener(Self::on_new_child_group))
            .on_action(cx.listener(Self::on_rename_group))
            .on_action(cx.listener(Self::on_delete_group))
            .on_action(cx.listener(Self::on_connect_host))
            .on_action(cx.listener(Self::on_connect_hosts))
            .on_action(cx.listener(Self::on_duplicate_terminal))
            .on_action(cx.listener(Self::on_connect_group))
            .on_action(cx.listener(Self::on_reconnect_terminal))
            .on_action(cx.listener(Self::on_disconnect_terminal))
            .on_action(cx.listener(Self::on_send_break))
            .on_action(cx.listener(Self::on_open_explorer))
            .on_action(cx.listener(Self::on_open_explorer_hosts))
            .on_action(cx.listener(Self::on_explorer_action))
            .on_action(cx.listener(Self::on_explorer_shortcut))
            .on_action(cx.listener(Self::on_close_terminal))
            .on_action(cx.listener(Self::on_close_explorer))
            .on_action(cx.listener(Self::on_close_editor))
            .on_action(cx.listener(Self::on_editor_action))
            .on_action(cx.listener(Self::on_editor_shortcut))
            .on_action(cx.listener(Self::on_close_local_terminal))
            .on_action(cx.listener(Self::on_enable_app_lock))
            .on_action(cx.listener(Self::on_change_app_lock_password))
            .on_action(cx.listener(Self::on_disable_app_lock))
            .on_action(cx.listener(Self::on_lock_app))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_open_account_settings))
            .on_action(cx.listener(Self::on_sign_in_account))
            .on_action(cx.listener(Self::on_register_account))
            .on_action(cx.listener(Self::on_reset_account_password))
            .on_action(cx.listener(Self::on_sign_out_account))
            .on_action(cx.listener(Self::on_set_cloud_sync))
            .on_action(cx.listener(Self::on_create_sync_key))
            .on_action(cx.listener(Self::on_rotate_recovery_code))
            .on_action(cx.listener(Self::on_recover_with_code))
            .on_action(cx.listener(Self::on_migrate_cloud_sync))
            .on_action(cx.listener(Self::on_discard_and_rebuild_cloud_sync))
            .on_action(cx.listener(Self::on_confirm_cloud_rollback))
            .on_action(cx.listener(Self::on_upload_cloud_sync_now))
            .on_action(cx.listener(Self::on_change_account_avatar))
            .on_action(cx.listener(Self::on_remove_account_avatar))
            .on_action(cx.listener(Self::on_edit_account_nickname))
            .on_action(cx.listener(Self::on_change_account_password))
            .on_action(cx.listener(Self::on_change_account_email))
            .on_action(cx.listener(Self::on_cloud_take_cloud))
            .on_action(cx.listener(Self::on_cloud_merge))
            .on_action(cx.listener(Self::on_cloud_take_local))
            .on_action(cx.listener(Self::on_cloud_keep_both))
            .on_action(cx.listener(Self::on_cloud_confirm_overwrite))
            .on_action(cx.listener(Self::on_install_cli_command))
            .on_action(cx.listener(Self::on_remove_cli_command))
            .on_action(cx.listener(Self::on_install_agent_skill))
            .on_action(cx.listener(Self::on_set_file_size_format))
            .on_action(cx.listener(Self::on_toggle_hidden_files))
            .on_action(cx.listener(Self::on_toggle_host_details))
            .on_action(cx.listener(Self::on_remove_agent_skill))
            .on_action(cx.listener(Self::on_refresh_cli_integration))
            .on_action(cx.listener(Self::on_install_bridge))
            .on_action(cx.listener(Self::on_remove_bridge))
            .on_action(cx.listener(Self::on_refresh_bridge_integration))
            .on_action(cx.listener(Self::on_copy_bridge_path))
            .on_action(cx.listener(Self::on_check_for_updates))
            .on_action(cx.listener(Self::on_download_update))
            .on_action(cx.listener(Self::on_show_update))
            .on_action(cx.listener(Self::on_restart_to_update))
            .on_action(cx.listener(Self::on_open_download_page))
            .on_action(cx.listener(Self::on_open_changelog))
            .on_action(cx.listener(Self::on_open_website))
            .on_action(cx.listener(Self::on_set_up_sync))
            .on_action(cx.listener(Self::on_set_up_sync_in))
            .on_action(cx.listener(Self::on_set_up_webdav_sync))
            .on_action(cx.listener(Self::on_set_up_s3_sync))
            .on_action(cx.listener(Self::on_set_up_sync_with_code))
            .on_action(cx.listener(Self::on_show_sync_setup_code))
            .on_action(cx.listener(Self::on_change_sync_login))
            .on_action(cx.listener(Self::on_sync_now))
            .on_action(cx.listener(Self::on_review_sync))
            .on_action(cx.listener(Self::on_change_sync_password))
            .on_action(cx.listener(Self::on_turn_off_sync))
            .on_action(cx.listener(Self::on_remove_sync_device))
            .on_action(cx.listener(Self::on_copy_agent_skill))
            .on_action(cx.listener(Self::on_close_settings))
            .on_action(cx.listener(Self::on_close_active_tab))
            .on_action(cx.listener(Self::on_next_tab))
            .on_action(cx.listener(Self::on_previous_tab))
            .on_action(cx.listener(Self::on_switch_to_tab))
            .on_action(cx.listener(Self::on_close_tabs))
            .on_action(cx.listener(Self::on_rename_terminal))
            .on_action(cx.listener(Self::on_rename_explorer))
            .on_action(cx.listener(Self::on_copy_host_address))
            .on_action(cx.listener(Self::on_copy_host_id))
            .on_action(cx.listener(Self::on_copy_host_addresses))
            .on_action(cx.listener(Self::on_copy_host_ids))
            .on_action(cx.listener(Self::on_restart_local_terminal))
            .on_action(cx.listener(Self::on_copy_terminal))
            .on_action(cx.listener(Self::on_paste_terminal))
            .on_action(cx.listener(Self::on_select_all_terminal))
            .on_action(cx.listener(Self::on_find_in_terminal))
            .on_action(cx.listener(Self::on_find_next_in_terminal))
            .on_action(cx.listener(Self::on_find_previous_in_terminal))
            .on_action(cx.listener(Self::on_dismiss_terminal_find))
            .on_action(cx.listener(Self::on_clear_terminal))
            .on_action(cx.listener(Self::on_toggle_host_panel))
            .on_action(cx.listener(Self::on_maximize_window))
            .on_action(cx.listener(Self::on_restore_window))
            .on_action(cx.listener(Self::on_show_or_hide_app))
            .on_action(cx.listener(Self::on_toggle_tool_sidebar))
            .on_action(cx.listener(Self::on_toggle_tool))
            .on_action(cx.listener(Self::on_refresh_gpu))
            .on_action(cx.listener(Self::on_toggle_gpu_device))
            .on_action(cx.listener(Self::on_toggle_all_gpu_devices))
            .on_action(cx.listener(Self::on_refresh_tmux))
            .on_action(cx.listener(Self::on_new_tmux_session))
            .on_action(cx.listener(Self::on_attach_tmux_session))
            .on_action(cx.listener(Self::on_detach_tmux))
            .on_action(cx.listener(Self::on_rename_tmux_session))
            .on_action(cx.listener(Self::on_kill_tmux_session))
            .on_action(cx.listener(Self::on_toggle_directory_follow))
            .on_action(cx.listener(Self::on_install_directory_follow))
            .on_action(cx.listener(Self::on_toggle_monitor_detail))
            .on_action(cx.listener(Self::on_refresh_connections))
            .on_action(cx.listener(Self::on_refresh_processes))
            .on_action(cx.listener(Self::on_sort_processes))
            .on_action(cx.listener(Self::on_end_process))
            .on_action(cx.listener(Self::on_show_process))
            .on_action(cx.listener(Self::on_refresh_services))
            .on_action(cx.listener(Self::on_show_service))
            .on_action(cx.listener(Self::on_control_service))
            .on_action(cx.listener(Self::on_refresh_history))
            .on_action(cx.listener(Self::on_enter_command))
            .on_action(cx.listener(Self::on_copy_command))
            .on_action(cx.listener(Self::on_new_terminal_group))
            .on_action(cx.listener(Self::on_rename_terminal_group))
            .on_action(cx.listener(Self::on_delete_terminal_group))
            .on_action(cx.listener(Self::on_new_saved_terminal))
            .on_action(cx.listener(Self::on_open_saved_terminal))
            .on_action(cx.listener(Self::on_close_saved_terminal))
            .on_action(cx.listener(Self::on_rename_saved_terminal))
            .on_action(cx.listener(Self::on_delete_saved_terminal))
            .on_action(cx.listener(Self::on_move_terminal_node))
            .on_action(cx.listener(Self::on_toggle_terminal_group))
            .on_action(cx.listener(Self::on_new_snippet))
            .on_action(cx.listener(Self::on_new_snippet_in))
            .on_action(cx.listener(Self::on_edit_snippet))
            .on_action(cx.listener(Self::on_delete_snippet))
            .on_action(cx.listener(Self::on_new_snippet_category))
            .on_action(cx.listener(Self::on_rename_snippet_category))
            .on_action(cx.listener(Self::on_delete_snippet_category))
            .on_action(cx.listener(Self::on_toggle_snippet_category))
            .on_action(cx.listener(Self::on_new_snippet_subcategory))
            .on_action(cx.listener(Self::on_move_snippet_node))
            .on_action(cx.listener(Self::on_refresh_docker))
            .on_action(cx.listener(Self::on_kubernetes_action))
            .on_action(cx.listener(Self::on_toggle_docker_project))
            .on_action(cx.listener(Self::on_show_docker_object))
            .on_action(cx.listener(Self::on_control_containers))
            .on_action(cx.listener(Self::on_remove_docker_object))
            .on_action(cx.listener(Self::on_show_hosts))
            .on_action(cx.listener(Self::on_show_forwards))
            .on_action(cx.listener(Self::on_new_forward))
            .on_action(cx.listener(Self::on_edit_forward))
            .on_action(cx.listener(Self::on_delete_forward))
            .on_action(cx.listener(Self::on_start_forward))
            .on_action(cx.listener(Self::on_stop_forward))
            .on_action(cx.listener(Self::on_show_credentials))
            .on_action(cx.listener(Self::on_new_credential))
            .on_action(cx.listener(Self::on_generate_credential_key))
            .on_action(cx.listener(Self::on_edit_credential))
            .on_action(cx.listener(Self::on_copy_credential_public_key))
            .on_action(cx.listener(Self::on_delete_credential))
            .on_action(cx.listener(Self::on_toggle_theme))
            .on_action(cx.listener(Self::on_focus_search))
            .on_action(cx.listener(Self::on_zoom_in))
            .on_action(cx.listener(Self::on_zoom_out))
            .on_action(cx.listener(Self::on_zoom_reset))
            .on_action(cx.listener(Self::on_zoom_terminal_in))
            .on_action(cx.listener(Self::on_zoom_terminal_out))
            .on_action(cx.listener(Self::on_zoom_terminal_reset))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(render_title_bar(
                sidebar,
                switch_progress,
                running_forwards,
                self.updater.read(cx).snapshot().badge(),
                &self.account.read(cx).snapshot(),
                window.viewport_size().width,
                &self.switch_end,
                cx.entity_id(),
                &self.focus_handle,
                cx,
            ))
            .child(render_sidebar_toggle(
                sidebar.is_some(),
                switch_progress,
                &self.switch_end,
                window,
                &self.focus_handle,
            ))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.dock_area.clone()),
                    )
                    // The switch comes and goes with the SSH terminals.
                    .when(!offered_tools.is_empty(), |area| {
                        area.child(render_tool_switch(
                            tool,
                            &offered_tools,
                            &self.focus_handle,
                            cx,
                        ))
                    }),
            )
            .child(status)
            .children(Root::render_sheet_layer(window, cx))
            .children(Root::render_dialog_layer(window, cx))
            .children(
                Root::render_notification_layer(window, cx)
                    .map(|layer| deferred(layer).with_priority(NOTIFICATION_PRIORITY)),
            )
    }
}
