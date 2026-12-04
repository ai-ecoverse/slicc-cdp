struct WorkerControl {
    page: DocumentStamp,
    worker: DocumentStamp,
    attachment: String,
    script: String,
    context: String,
    registration: String,
}

impl WorkerControl {
    fn current(&self, cdp: &Cdp, session: &str) -> bool {
        let ordinary = |s: &str, stamp: &DocumentStamp, kind: &str| {
            cdp.live_client_session(s, &stamp.target)
                && stamp.lifetime.is_some()
                && cdp.document_stamp(s).as_ref() == Some(stamp)
                && !cdp.content_blocked(s)
                && !cdp.document_locked(s)
                && !cdp.is_protected_target(&stamp.target)
                && cdp.targets.get(&stamp.target).is_some_and(|info| {
                    info["type"] == kind && info["browserContextId"] == self.context && !cdp.info_protected(info)
                })
        };
        ordinary(session, &self.page, "page")
            && ordinary(&self.attachment, &self.worker, "service_worker")
            && cdp
                .targets
                .get(&self.worker.target)
                .is_some_and(|info| info["url"] == self.script)
    }
}

impl Cdp {
    fn worker_control(&self, session: &str, version: &Value) -> Option<WorkerControl> {
        if version["runningStatus"] != "running"
            || version["status"] != "activated"
            || !version["registrationId"].as_str().is_some_and(frame_text_known)
        {
            return None;
        }
        let page = self.document_stamp(session)?;
        if !version["controlledClients"]
            .as_array()?
            .iter()
            .any(|id| id == &page.target)
        {
            return None;
        }
        let target = version["targetId"].as_str()?;
        let attachment = self
            .client_sessions
            .iter()
            .find(|s| self.live_client_session(s, target))?;
        let context = self.targets.get(target)?["browserContextId"]
            .as_str()
            .filter(|id| !id.is_empty())?;
        let script = version["scriptURL"]
            .as_str()
            .filter(|url| self.ordinary_redirect_url(url))?;
        let control = WorkerControl {
            page,
            worker: self.document_stamp(attachment)?,
            attachment: attachment.clone(),
            script: script.into(),
            context: context.into(),
            registration: version["registrationId"].as_str()?.into(),
        };
        control.current(self, session).then_some(control)
    }

    fn observe_worker_versions(&mut self, event: &Value) {
        let Some(session) = event["sessionId"].as_str() else {
            return;
        };
        let Some(mut known) = self.worker_versions.remove(session) else {
            return;
        };
        if event["method"] == "ServiceWorker.workerRegistrationUpdated" {
            let changed = event
                .pointer("/params/registrations")
                .and_then(Value::as_array)
                .filter(|rows| rows.len() <= 4096)
                .and_then(|rows| {
                    rows.iter()
                        .map(|r| r["registrationId"].as_str())
                        .collect::<Option<BTreeSet<_>>>()
                });
            known.retain(|_, c| {
                changed
                    .as_ref()
                    .is_some_and(|ids| !ids.contains(c.registration.as_str()))
            });
            self.worker_versions.insert(session.into(), known);
            return;
        }
        let mut ids = BTreeSet::new();
        let versions = event.pointer("/params/versions").and_then(Value::as_array);
        if let Some(versions) = versions.filter(|list| {
            list.len() <= 4096
                && list.iter().all(|v| {
                    v["versionId"]
                        .as_str()
                        .is_some_and(|id| !id.is_empty() && ids.insert(id))
                })
        }) {
            for version in versions {
                let id = version["versionId"].as_str().unwrap();
                known.remove(id);
                if let Some(control) = self.worker_control(session, version) {
                    known.insert(id.into(), control);
                }
            }
            if known.len() > 4096 {
                known.clear();
            }
        } else {
            known.clear();
        }
        self.worker_versions.insert(session.into(), known);
    }

    fn consume_worker_stop(&mut self, params: &Value, session: Option<&str>) -> bool {
        let Some((session, version)) = session.zip(params["versionId"].as_str()) else {
            return false;
        };
        params.as_object().is_some_and(|object| object.len() == 1)
            && self
                .worker_versions
                .get_mut(session)
                .and_then(|known| known.remove(version))
                .is_some_and(|control| control.current(self, session))
    }
}
