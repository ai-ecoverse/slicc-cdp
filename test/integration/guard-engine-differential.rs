#[path = "fixtures/protected_before_engine.rs"]
mod before;

use cdp_client::protected::{Opener, Protected};
use serde_json::Value;
use slicc_browsers::{protected::vectors, GUARD_VECTORS};
use std::collections::BTreeMap;
use url::Url;

struct Pair(before::Protected, Protected, slicc_browsers::engine::Engine);

impl Pair {
    fn new(extra: &[&str]) -> Self {
        let engine = slicc_browsers::engine::Engine::embedded().unwrap().try_with_extra_origins(&extra.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
        Self(before::Protected::new(extra), Protected::new(extra), engine)
    }

    fn socket_url(text: &str) -> Option<String> {
        text.strip_prefix("ws://").map(|host| format!("http://{host}"))
            .or_else(|| text.strip_prefix("wss://").map(|host| format!("https://{host}")))
    }

    fn socket_origin(&self, text: &str) -> bool {
        Self::socket_url(text).is_some_and(|origin| self.0.url(&origin))
    }

    fn zone_kept(&self, text: &str) -> bool {
        self.0.unparseable(text) && self.1.url(text) && matches!(self.2.url_class(text).role, slicc_browsers::engine::Role::Seven | slicc_browsers::engine::Role::Slicc)
    }

    fn url(&self, text: &str) {
        let socket = self.socket_origin(text);
        let zone = self.zone_kept(text);
        assert_eq!(self.0.url(text) || socket, self.1.url(text), "protected zones and extra origins include websocket transports: {text}");
        if self.0.url_read_only(text) != self.1.url_read_only(text) {
            assert!(self.1.url_read_only(text) && (socket || zone || self.1.unparseable(text)), "only websocket, a zone host kept in its zone class or protective parser fallback may tighten a read: {text}");
        }
        assert_eq!(self.0.unparseable(text) && !zone, self.1.unparseable(text), "parse {text}");
        assert_eq!(self.0.cookie_url(text), self.1.cookie_url(text), "cookie URL {text}");
        assert_eq!(self.0.extension_frame(text), self.1.extension_frame(text), "extension {text}");
        assert_eq!(self.0.kept_origin(text), self.1.kept_origin(text), "kept {text}");
        assert_eq!(self.0.target(text, false, Opener::None) || socket, self.1.target(text, false, Opener::None), "target {text}");
    }

    fn cookie(&self, domain: &str) {
        assert_eq!(self.0.cookie_domain(domain), self.1.cookie_domain(domain), "cookie {domain}");
        assert_eq!(self.0.cookie_scope(domain), self.1.cookie_scope(domain), "cookie scope {domain}");
    }

    fn storage(&self, key: &str) {
        if self.0.storage_key(key) != self.1.storage_key(key) {
            let mut parts = key.split('^');
            let first = parts.next().unwrap_or_default();
            let fallback = self.socket_origin(first) || self.1.unparseable(first) || self.zone_kept(first) || parts.filter_map(|part| part.strip_prefix('0')).any(|site| {
                self.1.unparseable(site) || self.zone_kept(site) || Self::socket_url(site).is_some_and(|url| self.0.storage_key(&format!("https://ordinary.example/^0{url}")))
            });
            let class = self.2.storage_key_class(key);
            let strict = matches!(class.role, slicc_browsers::engine::Role::Unparseable | slicc_browsers::engine::Role::Extra);
            assert!(self.1.storage_key(key) && (strict || fallback), "unlisted storage key change: {key} {class:?}");
        }
    }
}

#[test]
fn protected_corpus() {
    let rows = vectors();
    let extra = rows.origins.iter().map(String::as_str).collect::<Vec<_>>();
    compare_protected_corpus(Pair::new(&extra));
    compare_protected_corpus(Pair::new(&[]));
}

#[allow(deprecated)]
fn compare_protected_corpus(pair: Pair) {
    let rows = vectors();
    for row in rows.urls { pair.url(&row.url); }
    for row in rows.targets {
        let opener = match row.opener.as_deref() {
            None => Opener::None,
            Some("protected") => Opener::Protected,
            Some("unprotected") => Opener::Unprotected,
            Some("unknown") => Opener::Unknown,
            other => panic!("unexpected opener {other:?}"),
        };
        let kind = row.kind.as_deref().unwrap_or_default();
        assert_eq!(pair.0.target_type(kind), pair.1.target_type(kind), "{row:?}");
        let old = pair.0.target_with_document(&row.url, row.previous, opener, row.document_url.as_deref(), row.unreachable_url.as_deref(), row.navigating, row.context_origin.as_deref());
        let new = pair.1.target_with_document(&row.url, row.previous, opener, row.document_url.as_deref(), row.unreachable_url.as_deref(), row.navigating, row.context_origin.as_deref());
        if old != new {
            let inherited = pair.0.inheriting(&row.url);
            let context = row.context_origin.as_deref().unwrap_or_default();
            let lost_parent = inherited && !new && (row.previous || matches!(opener, Opener::Protected | Opener::Unknown));
            let about_lookalike = inherited && !new && context.to_ascii_lowercase().starts_with("about:");
            let own_origin = inherited && new && pair.1.url(context);
            let committed_error = row.document_url.as_deref().is_some_and(|url| pair.1.error_page_url(url)) && !new && (row.sealed == Some(true) || row.previous && row.unreachable_url.as_deref() == Some(&row.url));
            assert!(lost_parent || about_lookalike || own_origin || committed_error || new && pair.socket_origin(&row.url), "unlisted target change: {row:?} ({old} -> {new})");
        }
    }
    for row in rows.kept { pair.url(&row.url); }
    for row in rows.kept_targets {
        assert_eq!(pair.0.kept_target(&row.url, row.context_origin.as_deref()), pair.1.kept_target(&row.url, row.context_origin.as_deref()), "{row:?}");
    }
    for row in rows.cookie_domains { pair.cookie(&row.domain); }
    for row in rows.storage_keys { pair.storage(&row.key); }
}

fn inputs(pair: &Pair, bindings: &BTreeMap<&str, String>, key: &str, value: &Value) {
    match value {
        Value::Object(fields) => fields.iter().for_each(|(key, v)| inputs(pair, bindings, key, v)),
        Value::Array(items) => items.iter().for_each(|v| inputs(pair, bindings, key, v)),
        Value::String(template) if matches!(key, "url" | "urls" | "urlPrefix" | "origin" | "securityOrigin" | "storageKey" | "domain" | "served" | "topLevelSite" | "to" | "from" | "frame" | "between" | "beacon") => {
            let text = bindings.iter().fold(template.clone(), |s, (k, v)| s.replace(&format!("{{{k}}}"), v));
            assert!(!text.contains('{'), "unbound {key}: {text}");
            match key {
                "domain" => pair.cookie(&text),
                "storageKey" => pair.storage(&text),
                _ => pair.url(&text),
            }
        }
        _ => {}
    }
}

#[test]
fn named_target_changes_have_witnesses() {
    let pair = Pair::new(&[]);
    let protected = "https://seven.sliccy.ai/";
    let error = "chrome-error://chromewebdata/";
    let rows = [
        ("previous document is not evidence", "about:blank", true, Opener::None, None, None, None, true, false),
        ("protected opener is not evidence", "about:srcdoc", false, Opener::Protected, None, None, None, true, false),
        ("unknown opener is not evidence", "", false, Opener::Unknown, None, None, None, true, false),
        ("about lookalike is not an origin", "about:blank", false, Opener::None, None, None, Some("ABOUT://"), true, false),
        ("reported Seven origin protects a blank document", "about:blank", false, Opener::None, None, None, Some(protected), false, true),
        ("confirmed error owns its document", protected, true, Opener::None, Some(error), Some(protected), None, true, false),
        ("unparseable failed URL seals rather than protects a page", "http://[", false, Opener::None, Some(error), Some("http://["), None, false, false),
        ("ordinary origin cannot clear a protected URL", protected, false, Opener::None, None, None, Some("https://ordinary.example"), true, true),
    ];
    for (reason, url, previous, opener, doc, failed, origin, old, new) in rows {
        assert_eq!(pair.0.target_with_document(url, previous, opener, doc, failed, false, origin), old, "old: {reason}");
        assert_eq!(pair.1.target_with_document(url, previous, opener, doc, failed, false, origin), new, "engine: {reason}");
    }
}

#[test]
fn guard_compare_classification_inputs() {
    let corpus: Value = serde_json::from_str(GUARD_VECTORS).unwrap();
    let own = "http://client.guard.test:8000";
    let mut names = BTreeMap::from([
        ("own", own.to_owned()), ("ordinary", "http://plain.guard.test:8000".into()),
        ("ordinary-same-site", "http://same.guard.test:8000".into()),
        ("cross", "http://cross.other.test:8000".into()), ("tag", "guard-compare".into()),
        ("plain", "http://plain.guard.test:8000".into()),
    ]);
    for (name, target) in corpus["targets"].as_object().unwrap() {
        if let Some(url) = target["url"].as_str() { names.insert(name, url.into()); }
        if let Some(host) = target["host"].as_str() {
            let scheme = if matches!(name.as_str(), "idp" | "idp-stg") { "https" } else { "http" };
            names.insert(name, format!("{scheme}://{host}:8000"));
        }
    }
    let pair = Pair::new(&[own]);
    for row in corpus["vectors"].as_array().unwrap() {
        for name in row["targets"].as_array().unwrap() {
            let target = &names[name.as_str().unwrap()];
            let host = Url::parse(target).unwrap().host_str().unwrap_or_default().to_owned();
            pair.url(target);
            pair.cookie(&host);
            pair.storage(target);
            for leg in [target, &names["plain"]] {
                let mut bindings = names.clone();
                bindings.insert("target", leg.clone());
                bindings.insert("protectedTarget", target.clone());
                let leg_host = Url::parse(leg).unwrap().host_str().unwrap_or_default().to_owned();
                let parent = if leg == target { leg_host.split_once('.').map_or(leg_host.clone(), |(_, parent)| parent.to_owned()) } else { leg_host.clone() };
                bindings.insert("targetHost", leg_host);
                bindings.insert("targetParent", parent);
                inputs(&pair, &bindings, "", &row["setup"]);
                inputs(&pair, &bindings, "", &row["trigger"]);
            }
        }
    }
    for domain in ["sliccy.ai", ".sliccy.ai", ".adobelogin.com", "com"] { pair.cookie(domain); }
    pair.storage("https://widget.example/^0https://adobelogin.com");
    pair.storage("https://seven.sliccy.ai/^0https://adobelogin.com");
}

#[test]
fn local_shield_inputs() {
    let pair = Pair::new(&["chrome-extension://abcdefghijklmnopabcdefghijklmnop", "http://client.example.test:8080"]);
    for text in [
        "chrome-extension://abcdefghijklmnopabcdefghijklmnop/frame.html?username=private#fragment",
        "chrome-extension://pejdijmoenmkgeppbflobdenhhabjlaj/completion_list.html",
        "chrome://settings/passwords", "wss://shop.example.test/socket",
        "http://client.example.test:8080/x", "http://client.example.test:8081/x",
        "https://seven.sliccy.ai/private?secret=yes", "https://ordinary.test/page?public=yes",
        "http://xn--a.sliccy.ai/", "http://xn--1ug.sliccy.ai/", "https://ims-na1.adobelogin.com/ims",
    ] { pair.url(text); }
    for scope in [".sliccy.ai", "example.test", ".adobelogin.com"] { pair.cookie(scope); }
    for key in ["https://seven.sliccy.ai/", "https://example.com/^0https://sliccy.ai"] { pair.storage(key); }
}

#[test]
fn invalid_policy_and_extra_origin_refuse_instead_of_allowing_by_default() {
    let mut rules = slicc_browsers::catalog().protected_origins;
    rules.unparseable = "unsupported".into();
    for (guard, error) in [(Protected::with_rules(rules, &[]), "slicc: refused: invalid protection rules"),
        (Protected::new(&["https://own.example/", "data:,fixture"]), "slicc: refused: invalid extraOrigins[1]")] {
        let url = "https://ordinary.example/";
        assert!(guard.url(url) && guard.url_read_only(url));
        assert!(guard.target("about:blank", false, Opener::None));
        assert!(guard.cookie_domain("ordinary.example") && guard.storage_key(url));
        assert!(guard.kept_target("about:blank", None) && guard.extension_frame(url));
        assert!(guard.pattern("**/*"));
        assert_eq!(guard.refusal_for_url(url), error);
    }
}
