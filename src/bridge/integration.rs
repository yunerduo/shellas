//! What the settings page shows about the bastion bridge: where the
//! programs go and what is there now.
//!
//! Nothing is deployed without the user asking; the state is read from the
//! file system, so an upgrade that leaves older copies there shows as
//! outdated rather than as installed.

use gpui_kit::*;

use super::install::{BridgePaths, BridgeStatus, bridge_status};

pub struct BridgeIntegration {
    paths: Option<BridgePaths>,
    /// `None` until the first check comes back.
    status: Option<BridgeStatus>,
    _check: Option<Task<()>>,
}

impl BridgeIntegration {
    pub fn new(paths: Option<BridgePaths>) -> Self {
        Self {
            paths,
            status: None,
            _check: None,
        }
    }

    pub fn paths(&self) -> Option<&BridgePaths> {
        self.paths.as_ref()
    }

    pub fn status(&self) -> Option<&BridgeStatus> {
        self.status.as_ref()
    }

    pub fn set_paths(&mut self, paths: Option<BridgePaths>, cx: &mut Context<Self>) {
        self.paths = paths;
        self.status = None;
        self.refresh(cx);
    }

    /// Look at the file system again, off the main thread.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(paths) = self.paths.clone() else {
            self._check = None;
            cx.notify();
            return;
        };
        self._check = Some(cx.spawn(async move |this, cx| {
            let status = cx
                .background_spawn(async move { bridge_status(&paths) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.status = Some(status);
                cx.notify();
            });
        }));
    }
}
