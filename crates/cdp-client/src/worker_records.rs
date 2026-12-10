enum TargetRead {
    Inventory,
    Detail(Option<String>),
}

impl TargetRead {
    fn request(
        method: &str,
        params: &Value,
        session_target: impl FnOnce() -> Option<String>,
    ) -> Option<Self> {
        match method {
            "Target.getTargets" => Some(Self::Inventory),
            "Target.getTargetInfo" => Some(Self::Detail(
                params["targetId"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(session_target),
            )),
            _ => None,
        }
    }
}

impl Cdp {
    fn apply_worker_record(&mut self, info: &Value, attached: Option<&str>) {
        if !matches!(
            info["type"].as_str(),
            Some("worker" | "shared_worker" | "service_worker")
        ) {
            return;
        }
        let Some(target) = info["targetId"].as_str().filter(|id| !id.is_empty()) else {
            return;
        };
        if !info["url"]
            .as_str()
            .is_some_and(|url| !url.is_empty() && self.guard.url(url))
        {
            return;
        }
        if let Some(session) = attached.filter(|s| !s.is_empty()) {
            self.session_targets.insert(session.into(), target.into());
        }
        self.protect_target(target);
    }

    fn apply_target_read(&mut self, id: i64, reply: &Value) {
        let Some((session, read)) = self.target_reads.remove(&id) else {
            return;
        };
        if reply.get("error").is_some()
            || reply["sessionId"]
                .as_str()
                .is_some_and(|s| Some(s) != session.as_deref())
        {
            return;
        }
        let result = &reply["result"];
        match read {
            TargetRead::Inventory => {
                for info in target_inventory(result).into_iter().flatten() {
                    self.apply_worker_record(info, None);
                }
            }
            TargetRead::Detail(expected) => {
                let info = &result["targetInfo"];
                if expected
                    .as_deref()
                    .is_none_or(|target| info["targetId"] == target)
                {
                    self.apply_worker_record(info, None);
                }
            }
        }
    }
}
