#[derive(Default)]
struct ClientDiscovery {
    called: bool,
    filter: Option<Vec<Value>>,
    reported: BTreeSet<String>,
    upstream_full: bool,
}

fn discovery_default_filter() -> Vec<Value> {
    vec![json!({"type":"browser","exclude":true}), json!({"type":"tab","exclude":true}), json!({})]
}

fn discovery_filter_matches(filter: &[Value], kind: &str) -> bool {
    filter.iter().find(|entry| entry.get("type").and_then(Value::as_str).is_none_or(|wanted| wanted == kind))
        .is_some_and(|entry| entry.get("exclude").and_then(Value::as_bool) != Some(true))
}

fn discovery_filter(params: &Value) -> Option<Option<Vec<Value>>> {
    let Some(filter) = params.get("filter") else { return Some(None) };
    let entries = filter.as_array()?;
    let valid = entries.iter().all(|entry| entry.as_object().is_some_and(|fields| {
        fields.get("type").is_none_or(Value::is_string) && fields.get("exclude").is_none_or(Value::is_boolean)
    }));
    valid.then(|| Some(entries.clone()))
}

impl Cdp {
    fn client_set_discover_targets(&mut self, params: &Value, timeout: Duration) -> Result<Value, String> {
        const METHOD: &str = "Target.setDiscoverTargets";
        let (Some(discover), Some(filter)) = (params.get("discover").and_then(Value::as_bool), discovery_filter(params)) else {
            return Err(format!("{METHOD}: Invalid parameters\n"));
        };
        if !discover && filter.as_ref().is_some_and(|entries| !entries.is_empty()) {
            return Err(format!("{METHOD}: Filter should not be present with `discover` is off\n"));
        }
        self.client_discovery.called = true;
        if !discover {
            self.client_discovery.filter = None;
            self.client_discovery.reported.clear();
            return Ok(json!({}));
        }
        let entries = filter.unwrap_or_else(discovery_default_filter);
        let full = ["browser", "tab"].into_iter().any(|kind| discovery_filter_matches(&entries, kind));
        self.client_discovery.filter = Some(entries.clone());
        let left = timeout.min(GUARD_SETUP);
        let replayed = !self.discovering;
        if !self.discovering || full && !self.client_discovery.upstream_full {
            let upstream = if full || self.client_discovery.upstream_full { json!({"discover":true,"filter":[{}]}) } else { json!({"discover":true}) };
            self.raw_call(METHOD, upstream, None, left)?;
            self.discovering = true;
            self.client_discovery.upstream_full |= full;
        }
        if replayed { return Ok(json!({})) }
        let listed = self.raw_call("Target.getTargets", json!({"filter":[{}]}), None, left).unwrap_or_default();
        for info in target_inventory(&listed).cloned().unwrap_or_default() {
            let id = info["targetId"].as_str().unwrap_or("").to_string();
            if self.client_discovery.reported.contains(&id) || !discovery_filter_matches(&entries, info["type"].as_str().unwrap_or("")) { continue }
            self.deliver(json!({"method":"Target.targetCreated","params":{"targetInfo":info}}));
        }
        Ok(json!({}))
    }

    fn client_discovery_admits(&mut self, value: &Value) -> bool {
        if value.get("sessionId").is_some() { return true }
        let method = value["method"].as_str().unwrap_or("").to_string();
        if !method.strip_prefix("Target.").is_some_and(|name| name.starts_with("target")) { return true }
        let info = &value["params"]["targetInfo"];
        let id = info["targetId"].as_str().or_else(|| value["params"]["targetId"].as_str()).unwrap_or("").to_string();
        let kind = info["type"].as_str().unwrap_or("").to_string();
        let view = &mut self.client_discovery;
        if !view.called {
            match method.as_str() {
                "Target.targetDestroyed" => { view.reported.remove(&id); }
                "Target.targetCreated" | "Target.targetInfoChanged" => { view.reported.insert(id); }
                _ => {}
            }
            return true;
        }
        let Some(filter) = &view.filter else { return false };
        match method.as_str() {
            "Target.targetCreated" => !view.reported.contains(&id) && discovery_filter_matches(filter, &kind) && view.reported.insert(id),
            "Target.targetInfoChanged" => view.reported.contains(&id) || discovery_filter_matches(filter, &kind) && view.reported.insert(id),
            "Target.targetDestroyed" => view.reported.remove(&id),
            _ => view.reported.contains(&id),
        }
    }
}
