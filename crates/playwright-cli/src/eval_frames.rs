use crate::args::Invocation;
use crate::cdp::Cdp;
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub(crate) const UNAVAILABLE: &str = "cross-origin child tools are unavailable";

pub(crate) fn origins(invocation: &Invocation) -> Result<(bool, Vec<String>), String> {
    let values = invocation.repeated("frames");
    let same = values.contains(&"same-origin");
    let explicit: Vec<_> = values.into_iter().filter(|value| *value != "same-origin").collect();
    let origins = explicit_origins(&explicit)?;
    if origins.iter().any(|origin| url::Url::parse(origin).is_ok_and(|url| url.host_str().is_some_and(|host| host.contains('*')))) {
        return Err("--frames requires an http(s) origin without wildcards\n".into());
    }
    Ok((same, origins))
}

#[derive(Clone)]
pub(crate) struct Document {
    pub(crate) target: String,
    pub(crate) session: String,
    pub(crate) frame: Value,
}

impl Document {
    pub(crate) fn text(&self, key: &str) -> &str { self.frame[key].as_str().unwrap_or("") }

    pub(crate) fn withheld(target: &str, parent: &Value) -> Document {
        Document { target: target.to_string(), session: String::new(), frame: json!({"id":target,"parentId":parent,"withheld":true}) }
    }

    pub(crate) fn withheld_root(target: &str, frame: &str) -> Document {
        Document { target: target.to_string(), session: String::new(), frame: json!({"id":frame,"withheld":true,"root":true}) }
    }

    pub(crate) fn is_withheld_root(&self) -> bool {
        self.is_withheld() && self.frame["root"] == true && self.frame.as_object().is_some_and(|frame| frame.len() == 3) && !self.text("id").is_empty()
    }

    pub(crate) fn withheld_local(target: &str, session: &str, frame: &Value) -> Document {
        Document { target: target.to_string(), session: session.to_string(), frame: json!({"id":frame["id"],"parentId":frame["parentId"],"loaderId":frame["loaderId"],"withheld":true,"local":true}) }
    }

    pub(crate) fn is_withheld(&self) -> bool { self.frame["withheld"] == true }

    pub(crate) fn verify(&self, cdp: &mut Cdp) -> Result<(), String> {
        if self.is_withheld() && self.frame["root"] == true {
            return if self.is_withheld_root() && withheld_root(cdp, &self.target)? { Ok(()) } else { Err("eval-attach: document changed\n".into()) };
        }
        if self.is_withheld() && self.frame["local"] == true {
            if cdp.eval_attach_placement(&self.session, self.text("id"), self.text("parentId"), self.text("loaderId"))? != crate::cdp::FramePlacement::WithheldOwnOrigin {
                return Err("eval-attach: document changed\n".into());
            }
            return Ok(());
        }
        if self.is_withheld() {
            if cdp.eval_attach_target_placement(&self.target, self.text("parentId"))? != crate::cdp::FramePlacement::WithheldOwnOrigin {
                return Err("eval-attach: document changed\n".into());
            }
            return Ok(());
        }
        let current = if self.frame.get("parentId").is_none() {
            cdp.call("Page.getFrameTree", json!({}), Some(&self.session))?["frameTree"]["frame"].clone()
        } else { cdp.eval_attach_document(&self.session, self.text("id"))? };
        if ["id", "loaderId", "url", "securityOrigin", "parentId", "unreachableUrl"].iter().any(|key| current[*key] != self.frame[*key]) {
            return Err("eval-attach: document changed\n".into());
        }
        Ok(())
    }

    pub(crate) fn evidence(&self, cdp: &mut Cdp, parent: Option<&Document>) -> Value {
        if self.is_withheld() {
            return json!({"frameId":self.text("id"),"loaderId":null,"origin":null,"permissionsPolicy":null,"toolsAllowed":null,"allow":null,"srcOrigin":null});
        }
        let parent = parent.filter(|parent| !parent.is_withheld());
        let policy = cdp.events().iter().rev().find(|event| event["sessionId"] == self.session && event["method"] == "Network.responseReceived"
            && event["params"]["type"] == "Document" && event["params"]["frameId"] == self.text("id") && event["params"]["loaderId"] == self.text("loaderId"))
            .and_then(|event| event["params"]["response"]["headers"].as_object()).map(|headers| {
                headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("permissions-policy")).filter_map(|(_, value)| value.as_str()).collect::<Vec<_>>().join(",")
            }).map(|policy| if policy.len() > 16384 { "tools=()".to_string() } else { policy });
        let native = cdp.call("Page.getPermissionsPolicyState", json!({"frameId":self.text("id")}), Some(&self.session)).ok()
            .and_then(|value| value["states"].as_array()?.iter().find(|state| state["feature"] == "tools")?["allowed"].as_bool());
        let owner = parent.and_then(|parent| owner(cdp, parent, self.text("id")).ok()).unwrap_or(Value::Null);
        json!({"frameId":self.text("id"),"loaderId":self.text("loaderId"),"origin":self.text("securityOrigin"),"permissionsPolicy":policy,"toolsAllowed":native,"allow":owner["allow"],"srcOrigin":owner["srcOrigin"]})
    }
}



pub(crate) fn withheld_root(cdp: &mut Cdp, target: &str) -> Result<bool, String> {
    if target.is_empty() || !cdp.is_protected_target(target) && !cdp.target_protected(target, false)? { return Ok(false) }
    let info = cdp.call("Target.getTargetInfo", json!({"targetId":target}), None)?;
    let info = &info["targetInfo"];
    Ok(info["targetId"] == target && info["type"] == "page" && info.get("parentFrameId").is_none() && cdp.is_protected_target(target))
}

pub(crate) fn withheld_record(invocation: &Invocation, target: &str) -> bool {
    let Some(frame) = invocation.flags.get("frame") else { return false };
    crate::eval_lease::context(invocation, target, frame).is_ok_and(|installed| {
        installed["chain"][0]["target"] == target && Document { target: target.to_string(), session: String::new(), frame: installed["chain"][0]["frame"].clone() }.is_withheld_root()
    })
}

pub(crate) fn withheld_child(info: &Value, target: &str) -> bool {
    info["type"] == "iframe" && info["parentFrameId"].as_str().is_some_and(|parent| !parent.is_empty())
        && info.get("parentId").map_or(info["parentFrameId"] == target, |parent| parent == target)
}

pub(crate) fn positive_origin(cdp: &Cdp, value: &Value) -> bool {
    value.as_str().is_some_and(|text| url::Url::parse(text).is_ok_and(|url| matches!(url.scheme(), "http" | "https")) && cdp.guard().url(text))
}

pub(crate) fn verify(cdp: &mut Cdp, chain: &[Document]) -> Result<(), String> {
    for (index, document) in chain.iter().enumerate() {
        document.verify(cdp)?;
        if index > 0 && document.text("parentId") != chain[index - 1].text("id") { return Err("eval-attach: unverified ancestor\n".into()); }
    }
    Ok(())
}

fn owner(cdp: &mut Cdp, parent: &Document, child: &str) -> Result<Value, String> {
    parent.verify(cdp)?;
    let world = cdp.call("Page.createIsolatedWorld", json!({"frameId":parent.text("id"),"worldName":"__slicc_eval_frame_evidence"}), Some(&parent.session))?;
    let owner = match cdp.call("DOM.getFrameOwner", json!({"frameId":child}), Some(&parent.session)) {
        Ok(owner) => owner,
        Err(_) => {
            let document = cdp.call("DOM.getDocument", json!({"depth":1,"pierce":false}), Some(&parent.session))?;
            let nodes = cdp.call("DOM.querySelectorAll", json!({"nodeId":document["root"]["nodeId"],"selector":"iframe,frame"}), Some(&parent.session))?;
            let ids = nodes["nodeIds"].as_array().filter(|ids| ids.len() <= 256).ok_or("eval-attach: unverified frame owner\n")?;
            let mut backend = None;
            for id in ids {
                let node = cdp.call("DOM.describeNode", json!({"nodeId":id,"depth":0,"pierce":false}), Some(&parent.session))?;
                if node["node"]["frameId"] == child {
                    if backend.is_some() { return Err("eval-attach: ambiguous frame owner\n".into()); }
                    backend = node["node"]["backendNodeId"].as_i64();
                }
            }
            json!({"backendNodeId":backend.ok_or("eval-attach: unverified frame owner\n")?})
        }
    };
    let object = cdp.call("DOM.resolveNode", json!({"backendNodeId":owner["backendNodeId"],"executionContextId":world["executionContextId"],"objectGroup":"slicc-eval-frame-evidence"}), Some(&parent.session))?;
    let result = cdp.call("Runtime.callFunctionOn", json!({"objectId":object["object"]["objectId"],"functionDeclaration":"function() { const allow = this.getAttribute('allow') || ''; return {allow:allow.length <= 16384 ? allow : null,srcOrigin:new URL(this.src,document.baseURI).origin}; }","returnByValue":true}), Some(&parent.session));
    let _ = cdp.call("Runtime.releaseObjectGroup", json!({"objectGroup":"slicc-eval-frame-evidence"}), Some(&parent.session));
    parent.verify(cdp)?;
    let result = result?;
    if result.get("exceptionDetails").is_some() { return Err("eval-attach: unverified frame owner\n".into()); }
    result.pointer("/result/value").cloned().ok_or_else(|| "eval-attach: unverified frame owner\n".into())
}

pub(crate) fn evaluate(cdp: &mut Cdp, invocation: &Invocation, target: &str, session: &str, expression: &str) -> Result<crate::browser::EvalValue, String> {
    let frame = invocation.flags.get("frame").ok_or("eval: --attachment requires --frame\n")?;
    let installed = crate::eval_lease::context(invocation, target, frame)?;
    let frames = installed["chain"].as_array().ok_or("eval: invalid attachment document\n")?;
    let mut opened = Vec::new();
    let result = (|| {
        let mut chain = Vec::new();
        let mut current_target = target.to_string();
        let mut current_session = session.to_string();
        for entry in frames {
            let owner = entry["target"].as_str().ok_or("eval: invalid attachment owner\n")?;
            if entry["frame"]["withheld"] == true && entry["frame"]["root"] == true {
                let root = Document { target: owner.to_string(), session: String::new(), frame: entry["frame"].clone() };
                if !chain.is_empty() || owner != target || !session.is_empty() || !root.is_withheld_root() { return Err("eval: attachment ancestor changed\n".into()) }
                chain.push(root);
                continue;
            }
            if entry["frame"]["withheld"] == true && entry["frame"]["local"] == true {

                if owner != current_target || chain.last().is_none_or(|parent: &Document| entry["frame"]["parentId"] != parent.text("id")) {
                    return Err("eval: attachment ancestor changed\n".into());
                }
                chain.push(Document::withheld_local(owner, &current_session, &entry["frame"]));
                continue;
            }
            if entry["frame"]["withheld"] == true {
                let document = Document::withheld(owner, &entry["frame"]["parentId"]);
                if chain.last().is_none_or(|parent: &Document| document.frame["parentId"] != parent.text("id")) {
                    return Err("eval: attachment ancestor changed\n".into());
                }
                current_target = owner.to_string();
                chain.push(document);
                continue;
            }
            if owner != current_target {
                let info = cdp.call("Target.getTargetInfo", json!({"targetId":owner}), None)?;
                let under_root = chain.len() == 1 && chain[0].is_withheld_root();
                if info["targetInfo"]["type"] != "iframe" || chain.last().is_none_or(|parent: &Document| info["targetInfo"]["parentFrameId"] != parent.text("id"))
                    || under_root && !withheld_child(&info["targetInfo"], target) {
                    return Err("eval: attachment ancestor changed\n".into());
                }
                current_session = crate::cdp::attach(cdp, owner)?;
                opened.push(current_session.clone());
                current_target = owner.to_string();
            }
            chain.push(Document { session: current_session.clone(), target: owner.to_string(), frame: entry["frame"].clone() });
        }
        if current_session.is_empty() { return Err("eval: attachment document is unavailable or changed\n".into()) }
        verify(cdp, &chain)?;
        let context = installed["context"].as_str().ok_or("eval: invalid attachment context\n")?;
        cdp.call("Runtime.enable", json!({}), Some(&current_session))?;
        let result = crate::browser::evaluate_called_context(cdp, &current_session, None, Some(context), expression)?;
        verify(cdp, &chain)?;
        Ok(result)
    })();
    for session in opened.into_iter().rev() { crate::cdp::detach(cdp, &session); }
    result
}

fn explicit_origins(values: &[&str]) -> Result<Vec<String>, String> {
    let mut result = BTreeSet::new();
    for value in values {
        let parsed = url::Url::parse(value).map_err(|_| "--frames requires an http(s) origin\n")?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.path() != "/" || parsed.query().is_some() || parsed.fragment().is_some() || !parsed.username().is_empty() || parsed.password().is_some() {
            return Err("--frames requires an http(s) origin without path, query, fragment or credentials\n".into());
        }
        result.insert(parsed.origin().ascii_serialization());
    }
    Ok(result.into_iter().collect())
}
