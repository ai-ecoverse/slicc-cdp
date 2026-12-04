const PAGE_CONTROL: &str = "slicc: refused: this client route does not control the requested page\n";

#[cfg(feature = "playwright-tab-commands")]
#[derive(Clone, Copy, PartialEq)]
pub enum TabAction {
    Close,
    Activate,
}

#[cfg(feature = "playwright-tab-commands")]
pub struct TabSelection {
    connection: std::rc::Rc<()>,
    target: String,
    action: SelectedTabAction,
    stamp: SelectionStamp,
    root: (String, String),
    protected_document: Option<(String, String, String)>,
}

#[cfg(feature = "playwright-tab-commands")]
#[derive(Clone, Copy, PartialEq)]
enum SelectedTabAction {
    Close,
    ProtectedClose,
    Activate,
}

#[derive(PartialEq)]
struct SelectionStamp {
    lifetime: u64,
    revision: u64,
    location: u64,
    epoch: u64,
    seal_epoch: u64,
}

impl SelectionStamp {
    fn same_target(&self, other: &Self) -> bool {
        self.lifetime == other.lifetime && self.revision == other.revision
    }
}

impl Cdp {
    fn tab_stamp(&self, target: &str) -> Option<SelectionStamp> {
        Some(SelectionStamp {
            lifetime: self.targets.lifetime(target)?,
            revision: self.targets.action_revision(target),
            location: self.targets.location_revision(target),
            epoch: self.document_epochs.get(target).copied().unwrap_or(0),
            seal_epoch: self.seal_epochs.get(target).copied().unwrap_or(0),
        })
    }

    fn selection_protected(&self, target: &str) -> Result<bool, String> {
        let info = self
            .targets
            .get(target)
            .filter(|info| info["targetId"] == target && info["type"] == "page" && info["url"].is_string())
            .ok_or_else(|| self.unverified())?;
        if self.abandoned.contains(target)
            || self.renderer_crashed(None, Some(target))
            || self.document_paused(target)
            || self
                .documents
                .get(target)
                .is_some_and(|doc| doc.navigating && !self.ordinary_http_document_url(&doc.navigation_url))
            || self
                .session_targets
                .iter()
                .any(|(s, t)| t == target && self.eval_attach_early_holding(s))
        {
            return Err(self.unverified());
        }
        Ok(self.is_protected_target(target) || self.info_protected(info))
    }

    #[cfg(feature = "playwright-tab-commands")]
    pub fn select_playwright_tab(
        &mut self,
        action: TabAction,
        target: &str,
        protected: bool,
    ) -> Result<TabSelection, String> {
        if self.selection_protected(target)? != protected {
            return Err(self.refusal());
        }
        let action = match (action, protected) {
            (TabAction::Close, true) => SelectedTabAction::ProtectedClose,
            (TabAction::Close, false) => SelectedTabAction::Close,
            (TabAction::Activate, false) => SelectedTabAction::Activate,
            (TabAction::Activate, true) => return Err(self.refusal()),
        };
        let stamp = self.tab_stamp(target).ok_or_else(|| self.unverified())?;
        if action != SelectedTabAction::Activate && self.check_tab_close(target, protected, protected) != Some(true) {
            return Err(self.close_refusal(target));
        }
        let root = self.playwright_root(target, action)?;
        let now = self.tab_stamp(target).ok_or_else(|| self.unverified())?;
        self.check_action_state(target, &stamp, &now, protected)?;
        if protected && (now.location != stamp.location || now.epoch != stamp.epoch) {
            return Err(self.unverified());
        }
        Ok(TabSelection {
            connection: self.selection_connection.clone(),
            target: target.into(),
            action,
            root,
            protected_document: if protected {
                Some(self.protected_close_document(target)?)
            } else {
                None
            },
            stamp: now,
        })
    }

    #[cfg(feature = "playwright-tab-commands")]
    fn protected_close_document(&self, target: &str) -> Result<(String, String, String), String> {
        let doc = self.documents.get(target).ok_or_else(|| self.unverified())?;
        Ok((doc.url.clone(), doc.origin.clone(), doc.unreachable_url.clone()))
    }

    #[cfg(feature = "playwright-tab-commands")]
    fn playwright_root(&mut self, target: &str, action: SelectedTabAction) -> Result<(String, String), String> {
        let root = match action {
            SelectedTabAction::Close | SelectedTabAction::ProtectedClose => self.root_identity(target),
            SelectedTabAction::Activate => self.read_close_frame(target, DOCUMENT_CHECK).and_then(|frame| {
                let info = self.targets.get(target)?;
                let class = self.root_frame_class(info, &frame);
                let sealed_error = class.sealed
                    && self
                        .guard
                        .error_document(frame["url"].as_str()?, frame["securityOrigin"].as_str()?)
                    && frame["unreachableUrl"].as_str().is_some_and(frame_text_known);
                if frame.get("parentId").is_some()
                    || class.protected
                    || !sealed_error && (class.sealed || self.frame_node_protected(&frame))
                {
                    return None;
                }
                Some((frame["id"].as_str()?.into(), frame["loaderId"].as_str()?.into()))
            }),
        };
        root.filter(|(frame, loader)| frame_text_known(frame) && frame_text_known(loader))
            .ok_or_else(|| self.unverified())
    }

    #[cfg(feature = "playwright-tab-commands")]
    fn check_tab_selection(&self, selected: &TabSelection) -> Result<(), String> {
        let protected = selected.action == SelectedTabAction::ProtectedClose;
        let now = self.tab_stamp(&selected.target).ok_or_else(|| self.unverified())?;
        self.check_action_state(&selected.target, &selected.stamp, &now, protected)?;
        if !std::rc::Rc::ptr_eq(&self.selection_connection, &selected.connection) || protected && now != selected.stamp
        {
            return Err(self.unverified());
        }
        Ok(())
    }

    #[cfg(feature = "playwright-tab-commands")]
    pub fn dispatch_playwright_tab(&mut self, selected: TabSelection) -> Result<(), String> {
        self.check_recording()?;
        self.connected()?;
        if let Some(error) = self.guard.configuration_error() {
            return Err(format!("{error}\n"));
        }
        self.check_tab_selection(&selected)?;
        let route = self.raw_call("Target.getTargetInfo", json!({}), None, DOCUMENT_CHECK)?;
        let info = &route["targetInfo"];
        let target = selected.target.as_str();
        if !target_record(info) || info["type"] != "browser" && !(info["type"] == "page" && info["targetId"] == target)
        {
            return Err(PAGE_CONTROL.into());
        }
        self.refresh_action_target(target)?;
        self.check_tab_selection(&selected)?;
        let method = match selected.action {
            SelectedTabAction::Close | SelectedTabAction::ProtectedClose => "Target.closeTarget",
            SelectedTabAction::Activate => "Target.activateTarget",
        };
        let protected = selected.action == SelectedTabAction::ProtectedClose;
        self.check_moving_action(target, &selected.stamp, protected, |cdp| {
            if protected {
                if cdp.check_tab_close(target, true, true) != Some(true) {
                    return Err(cdp.close_refusal(target));
                }
                if cdp.playwright_root(target, selected.action)? != selected.root
                    || Some(cdp.protected_close_document(target)?) != selected.protected_document
                {
                    return Err(cdp.unverified());
                }
            } else {
                cdp.verify_target_action(method, target)?;
                cdp.playwright_root(target, selected.action)?;
            }
            Ok(())
        })?;
        self.raw_call(method, json!({"targetId":target}), None, Duration::from_secs(30))?;
        self.check_recording()
    }

    fn live_client_session(&self, session: &str, target: &str) -> bool {
        self.client_sessions.contains(session)
            && !self.blocked.contains(session)
            && !self.guard_sessions.contains(session)
            && !self.crashed_sessions.contains(session)
            && !self.detaching.values().any(|id| id == session)
            && self.session_targets.get(session).is_some_and(|id| id == target)
    }

    fn admit_page_action(&mut self, method: &str, params: &Value, session: Option<&str>) -> Result<(), String> {
        let route = self
            .raw_call("Target.getTargetInfo", json!({}), session, DOCUMENT_CHECK)
            .map_err(|_| self.unverified())?;
        let info = &route["targetInfo"];
        let route_id = info["targetId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| self.unverified())?;
        let browser = session.is_none() && info["type"] == "browser";
        let target = if method == "Page.close" {
            if browser || !params.as_object().is_some_and(|p| p.is_empty()) {
                return Err(PAGE_CONTROL.into());
            }
            route_id
        } else {
            if !params.as_object().is_some_and(|p| p.len() == 1) {
                return Err(PAGE_CONTROL.into());
            }
            params["targetId"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or(PAGE_CONTROL)?
        };
        if browser && method == "Target.closeTarget" {
            return self.admit_browser_close(target);
        }
        let authorized = |cdp: &Self| {
            if browser {
                cdp.created_pages.contains(target)
                    || cdp.client_sessions.iter().any(|s| cdp.live_client_session(s, target))
            } else {
                info["type"] == "page"
                    && route_id == target
                    && session.is_none_or(|s| cdp.live_client_session(s, target))
            }
        };
        if !authorized(self) {
            return Err(PAGE_CONTROL.into());
        }
        if method == "Page.close" {
            let tree = self
                .raw_call("Page.getFrameTree", json!({}), session, DOCUMENT_CHECK)
                .map_err(|_| self.unverified())?;
            let frame = &tree["frameTree"]["frame"];
            if !self.usable_origin_root(target, frame)
                || frame.get("parentId").is_some()
                || !frame["loaderId"].as_str().is_some_and(frame_text_known)
                || !frame["url"].as_str().is_some_and(frame_text_known)
                || !frame["securityOrigin"]
                    .as_str()
                    .is_some_and(Self::reported_probe_origin)
                || self.frame_node_protected(frame)
                || self.target_own_protected(info)
                || self.close_fail_closed(target)
            {
                return Err(self.close_refusal(target));
            }
        } else {
            self.verify_target_action(method, target)?;
        }
        if !authorized(self) {
            return Err(PAGE_CONTROL.into());
        }
        Ok(())
    }

    fn refresh_action_target(&mut self, target: &str) -> Result<(), String> {
        let pages = self.raw_call("Target.getTargets", json!({}), None, DOCUMENT_CHECK)?;
        let mut matches = target_inventory(&pages)
            .ok_or_else(|| self.unverified())?
            .iter()
            .filter(|page| page["targetId"] == target);
        let page = matches
            .next()
            .filter(|p| p["type"] == "page" && p["url"].is_string())
            .ok_or_else(|| self.unverified())?;
        if matches.next().is_some() {
            return Err(self.unverified());
        }
        self.targets.insert(target.into(), page.clone());
        Ok(())
    }

    fn admit_browser_close(&mut self, target: &str) -> Result<(), String> {
        self.refresh_action_target(target)?;
        let stamp = self.tab_stamp(target).ok_or_else(|| self.unverified())?;
        let protected = self.selection_protected(target)?;
        self.check_moving_action(target, &stamp, protected, |cdp| {
            if cdp.target_protected(target, false)? != protected
                || cdp.check_tab_close(target, protected, protected) != Some(true)
            {
                return Err(cdp.close_refusal(target));
            }
            Ok(())
        })
    }

    fn check_moving_action(
        &mut self,
        target: &str,
        selected: &SelectionStamp,
        protected: bool,
        mut check: impl FnMut(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        let before = self.tab_stamp(target).ok_or_else(|| self.unverified())?;
        check(self)?;
        let after = self.tab_stamp(target).ok_or_else(|| self.unverified())?;
        self.check_action_state(target, selected, &after, protected)?;
        if before.location != after.location || before.epoch != after.epoch {
            if protected {
                return Err(self.unverified());
            }
            check(self)?;
            let last = self.tab_stamp(target).ok_or_else(|| self.unverified())?;
            self.check_action_state(target, selected, &last, false)?;
        }
        Ok(())
    }

    fn check_action_state(
        &self,
        target: &str,
        selected: &SelectionStamp,
        now: &SelectionStamp,
        protected: bool,
    ) -> Result<(), String> {
        if !now.same_target(selected)
            || self.selection_protected(target)? != protected
            || !protected && now.seal_epoch != selected.seal_epoch
        {
            return Err(self.unverified());
        }
        Ok(())
    }

    fn verify_target_action(&mut self, method: &str, target: &str) -> Result<(), String> {
        let protected = self.target_protected(target, false)?;
        if method == "Target.closeTarget" {
            if self.closable_tab_for(target, protected) != Some(true) {
                return Err(self.close_refusal(target));
            }
        } else {
            let current = self
                .raw_call("Target.getTargetInfo", json!({"targetId":target}), None, DOCUMENT_CHECK)
                .map_err(|_| self.unverified())?;
            let page = &current["targetInfo"];
            if protected
                || page["targetId"] != target
                || page["type"] != "page"
                || !page["url"].is_string()
                || self.target_own_protected(page)
            {
                return Err(self.refusal());
            }
        }
        Ok(())
    }
}
