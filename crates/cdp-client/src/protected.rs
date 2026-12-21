use slicc_browsers::engine::{DocumentClass, Engine, ReadFrameFacts, Role, TargetFacts};
use slicc_browsers::{Catalog, ProtectedOrigins, ProtectedZone, CATALOG};
use std::collections::HashSet;
use std::fmt;
use std::sync::{Arc, LazyLock};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opener {
    None,
    Protected,
    Unprotected,
    Unknown,
}

#[derive(Clone)]
pub struct Protected {
    engine: Option<Arc<Engine>>,
    rules: Arc<ProtectedOrigins>,
    extra: Vec<String>,
    extra_hosts: Vec<String>,
    configuration_error: Option<String>,
}

impl fmt::Debug for Protected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Protected")
            .field("engine", &self.engine.as_ref().map(|e| e.info()))
            .field("extra", &self.extra)
            .finish_non_exhaustive()
    }
}

static CATALOG_RULES: LazyLock<Arc<ProtectedOrigins>> = LazyLock::new(|| {
    Arc::new(Catalog::parse(CATALOG).map(|c| c.protected_origins).unwrap_or_default())
});
static DEFAULT: LazyLock<Protected> = LazyLock::new(|| {
    Protected::configured(CATALOG_RULES.clone(), Engine::embedded().ok(), &[])
});
static SEVEN_LABELS: LazyLock<(slicc_browsers::Seven, Vec<String>)> = LazyLock::new(|| {
    let catalog = slicc_browsers::catalog();
    let domain = catalog.seven.site_pattern.trim_start_matches("[*.]").to_ascii_lowercase();
    let credential = catalog.protected_origins.zones.iter()
        .filter(|zone| zone.domain.eq_ignore_ascii_case(&domain))
        .flat_map(|zone| zone.credential_labels.iter().cloned())
        .collect();
    (catalog.seven, credential)
});
const INVALID_RULES: &str = "slicc: refused: invalid protection rules";

pub(crate) const SEALED_NETWORK_REFUSED: [&str; 4] = [
    "Network.setCacheDisabled",
    "Network.emulateNetworkConditions",
    "Network.overrideNetworkState",
    "Network.emulateNetworkConditionsByRule",
];

pub fn refusal() -> &'static str {
    DEFAULT.refusal()
}

pub fn seven_ui_label(label: &str) -> bool {
    let (seven, credential) = &*SEVEN_LABELS;
    seven.is_seven_label(label) || credential.iter().any(|item| item == label)
}

impl Default for Protected {
    fn default() -> Self {
        Self::new(&[])
    }
}

impl Protected {
    pub fn new(extra_origins: &[&str]) -> Self {
        if extra_origins.is_empty() {
            return DEFAULT.clone();
        }
        Self::configured(CATALOG_RULES.clone(), Engine::embedded().ok(), extra_origins)
    }

    pub fn with_rules(rules: ProtectedOrigins, extra_origins: &[&str]) -> Self {
        let engine = Catalog::parse(CATALOG).ok().and_then(|mut catalog| {
            catalog.protected_origins = rules.clone();
            Engine::from_catalog(&serde_json::to_string(&catalog).ok()?).ok()
        });
        Self::configured(Arc::new(rules), engine.as_ref(), extra_origins)
    }

    fn configured(rules: Arc<ProtectedOrigins>, engine: Option<&Engine>, origins: &[&str]) -> Self {
        let parsed: Vec<_> = origins.iter().filter_map(|text| parse(text)).collect();
        let extra: Vec<_> = parsed.iter().filter_map(origin_of).collect();
        let extra_hosts = parsed.iter().map(host_of).collect();
        let engine = engine.filter(|_| rules.unparseable == "protected").ok_or_else(|| INVALID_RULES.to_string()).and_then(|engine| {
            let origins = origins.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            engine.try_with_extra_origins(&origins).map(Arc::new).map_err(|err| format!("slicc: refused: {err}"))
        });
        let configuration_error = engine.as_ref().err().cloned();
        Self { engine: engine.ok(), rules, extra, extra_hosts, configuration_error }
    }

    fn guards(&self, classify: impl FnOnce(&Engine) -> bool) -> bool {
        self.engine.as_deref().is_none_or(classify)
    }

    pub fn kept_origin(&self, text: &str) -> bool {
        self.guards(|e| e.kept(text) && e.url(text))
    }

    pub fn kept_target(&self, url: &str, context_origin: Option<&str>) -> bool {
        self.guards(|e| {
            let facts = TargetFacts {
                url: url.into(), context_origin: context_origin.map(str::to_owned), ..TargetFacts::default()
            };
            e.kept_target(&facts) && e.url(if self.inheriting(url) { context_origin.unwrap_or_default() } else { url })
        })
    }

    pub fn refusal(&self) -> &str {
        self.configuration_error.as_deref().unwrap_or(&self.rules.refusal)
    }

    pub fn configuration_error(&self) -> Option<&str> {
        self.configuration_error.as_deref()
    }

    pub(crate) fn event_projection(&self, facts: &slicc_browsers::engine::DispatchFacts) -> Option<serde_json::Value> {
        match self.engine.as_ref()?.event(facts).ok()? {
            slicc_browsers::engine::Event::Rewrite { params } => Some(params),
            _ => None,
        }
    }

    pub fn refusal_for_url(&self, text: &str) -> &str {
        if self.engine.is_some() && self.unparseable(text) {
            &self.rules.unparseable_refusal
        } else {
            self.refusal()
        }
    }

    pub fn unparseable(&self, text: &str) -> bool {
        self.guards(|e| e.unparseable(text))
    }

    pub fn url(&self, text: &str) -> bool {
        self.guards(|e| e.url(text))
    }

    pub fn sheet_withheld(&self, text: &str) -> bool {
        self.guards(|e| {
            let class = e.url_class(text);
            class.protected && !matches!(class.role, Role::Seven | Role::Slicc | Role::Extra)
        })
    }

    pub fn resource_key(&self, text: &str) -> Option<String> {
        let mut url = self.unwrap(parse(text)).map(|url| self.rewrite_about(url))?;
        url.set_username("").ok()?;
        url.set_password(None).ok()?;
        url.set_query(None);
        url.set_fragment(None);
        let path = url.path().trim_end_matches('/').to_string();
        url.set_path(if path.is_empty() { "/" } else { &path });
        Some(url.to_string())
    }

    pub fn redaction_schemes(&self) -> impl Iterator<Item = &str> {
        self.rules.schemes.iter()
            .chain(&self.rules.protected_schemes)
            .chain(&self.rules.any_schemes)
            .chain(&self.rules.inner_schemes)
            .map(String::as_str)
            .chain(self.extra.iter().filter_map(|origin| origin.split_once(':').map(|(scheme, _)| scheme)))
    }

    pub(crate) fn redaction_host(&self, host: &str) -> bool {
        let canonical = if host.is_ascii() { None } else { url::Host::parse(host).ok().map(|h| h.to_string()) };
        let host = canonical.as_deref().unwrap_or(host).trim_end_matches('.').to_ascii_lowercase();
        self.engine.is_none() || self.rules.protects_host(&host) || self.extra_hosts.contains(&host)
    }

    pub fn url_read_only(&self, text: &str) -> bool {
        self.guards(|e| e.url_read_only(text))
    }

    pub(crate) fn own_origin(&self, text: &str) -> bool {
        self.engine.is_some() && parse(text).and_then(|url| origin_of(&url)).is_some_and(|origin| self.extra.contains(&origin))
    }

    pub(crate) fn confirmed_extension_frame(&self, text: &str) -> bool {
        self.engine.as_ref().is_some_and(|engine| engine.extension_frame(text))
    }

    pub fn extension_frame(&self, text: &str) -> bool {
        self.guards(|e| e.extension_frame(text))
    }

    pub fn extension_shown_method(&self, method: &str) -> bool {
        self.engine.is_none() || self.rules.extension_frames.when_shown.iter().any(|item| item == method)
    }

    pub fn extension_present_method(&self, method: &str) -> bool {
        self.engine.is_none() || self.rules.extension_frames.while_present.iter().any(|item| item == method)
    }

    pub fn extension_shown_refusal(&self) -> &str {
        self.configuration_error.as_deref().unwrap_or(&self.rules.extension_frames.shown_refusal)
    }

    pub fn extension_present_refusal(&self) -> &str {
        self.configuration_error.as_deref().unwrap_or(&self.rules.extension_frames.present_refusal)
    }

    pub(crate) fn document_class(&self, facts: &ReadFrameFacts) -> DocumentClass {
        self.engine.as_ref().map(|engine| engine.frame_document_class(facts)).unwrap_or_else(|| {
            let mut class = DocumentClass::default();
            class.class.protected = true;
            class
        })
    }

    pub(crate) fn redaction_origin(&self, url: &str) -> String {
        self.engine.as_ref().and_then(|e| e.url_class(url).origin).unwrap_or_else(|| "about:blank".into())
    }

    pub(crate) fn engine(&self) -> Option<&Engine> {
        self.engine.as_deref()
    }

    pub(crate) fn projected_tree_read(&self, method: &str) -> bool {
        self.rules.document_lock.as_ref().and_then(|lock| lock.projected_tree_reads.as_ref())
            .is_some_and(|reads| reads.iter().any(|read| read == method))
    }

    pub(crate) fn sealed_allowed(&self, method: &str) -> bool {
        self.engine.is_some() && !SEALED_NETWORK_REFUSED.contains(&method)
            && self.rules.sealed_allowed.iter().flatten().any(|allowed| method == allowed)
    }

    pub(crate) fn lock_setup(&self, method: &str) -> bool {
        (method.ends_with(".enable") || method.starts_with("Emulation.") || matches!(method, "Target.setAutoAttach" | "Debugger.disable")) && self.sealed_allowed(method)
    }

    pub(crate) fn sealed_event(&self, method: &str) -> bool {
        self.engine.is_none() || matches!(method, "Profiler.consoleProfileStarted" | "Profiler.consoleProfileFinished")
            || self.rules.sealed_events.iter().flatten().any(|rule| {
                rule == method || rule.strip_suffix('*').is_some_and(|prefix| method.starts_with(prefix))
            })
    }

    pub fn target_type(&self, kind: &str) -> bool {
        self.guards(|e| e.target(&TargetFacts { kind: Some(kind.into()), ..TargetFacts::default() }))
    }

    pub fn error_page_url(&self, document_url: &str) -> bool {
        self.engine.is_some() && !self.rules.error_page.url.is_empty()
            && document_url == self.rules.error_page.url
    }

    pub(crate) fn opaque_document(&self, text: &str, root: bool) -> bool {
        root && (self.inheriting(text) || self.error_page_url(text))
            || self.unwrap(parse(text)).map(|url| self.rewrite_about(url)).is_some_and(|url| {
                self.rules.scheme_exceptions.contains(&format!("{}://{}", url.scheme(), host_of(&url)))
            })
    }

    pub(crate) fn data_document(&self, text: &str) -> bool {
        self.engine.is_some() && parse(text).is_some_and(|url| url.scheme() == "data")
    }

    pub fn error_document(&self, document_url: &str, origin: &str) -> bool {
        self.error_page_url(document_url) && origin == "://"
    }

    pub fn error_redaction(&self) -> bool {
        self.engine.is_none() || self.rules.error_page.redact == "origin"
    }

    pub fn target(&self, text: &str, previous: bool, opener: Opener) -> bool {
        self.target_with_document(text, previous, opener, None, None, false, None)
    }

    pub fn target_judged(inheriting: bool, url: impl FnOnce() -> bool, previous: bool, opener: Opener) -> bool {
        if inheriting {
            return DEFAULT.target("", previous, opener);
        }
        url()
    }

    pub fn target_with_document(&self, text: &str, previous: bool, opener: Opener, document_url: Option<&str>, unreachable_url: Option<&str>, navigating: bool, context_origin: Option<&str>) -> bool {
        let opener = match opener {
            Opener::None => None,
            Opener::Protected => Some("protected"),
            Opener::Unprotected => Some("unprotected"),
            Opener::Unknown => Some("unknown"),
        };
        self.guards(|e| e.target(&TargetFacts {
            url: text.into(), kind: None, previous, navigating,
            document_url: document_url.map(str::to_owned),
            unreachable_url: unreachable_url.map(str::to_owned), opener: opener.map(str::to_owned),
            context_origin: context_origin.map(str::to_owned),
        }))
    }

    pub fn cookie_domain(&self, domain: &str) -> bool {
        self.guards(|e| e.cookie_domain(domain))
    }

    pub fn cookie_scope(&self, domain: &str) -> bool {
        canonical_cookie_domain(domain).is_none_or(|host| self.cookie_domain(&host))
    }

    pub fn cookie_url(&self, text: &str) -> bool {
        let Some(url) = self.unwrap(parse(text)) else {
            return true;
        };
        let host = host_of(&url);
        if host.is_empty() || self.url(text) {
            return true;
        }
        if !matches!(url.host(), Some(url::Host::Domain(_))) {
            return self.cookie_domain(&host);
        }
        let labels: Vec<&str> = host.split('.').collect();
        (0..labels.len()).any(|at| {
            let suffix = labels[at..].join(".");
            canonical_cookie_domain(&suffix).is_none_or(|name| self.cookie_domain(&name))
        })
    }

    pub fn storage_key(&self, key: &str) -> bool {
        self.guards(|e| e.storage_key(key).protected)
    }

    pub(crate) fn fetch_pattern(&self, pattern: &str) -> bool {
        let mut chars = pattern.chars();
        let mut glob = String::new();
        while let Some(ch) = chars.next() {
            match ch {
                '#' => break,
                '\\' => match chars.next() {
                    Some('?' | '#') => break,
                    Some(literal) => {
                        if matches!(literal, '*' | '\\' | '{') { glob.push('\\'); }
                        glob.push(literal);
                    }
                    None => break,
                },
                other => glob.push(other),
            }
        }
        self.named_pattern(&glob, true)
    }

    pub fn pattern(&self, pattern: &str) -> bool {
        self.named_pattern(pattern, false)
    }

    fn named_pattern(&self, pattern: &str, fetch: bool) -> bool {
        let lowered = pattern.to_ascii_lowercase();
        if self.engine.is_none() || self
            .rules
            .any_schemes
            .iter()
            .any(|scheme| lowered.starts_with(&format!("{scheme}:")))
        {
            return true;
        }
        let names: Vec<&String> = self
            .rules
            .domains
            .iter()
            .chain(self.rules.hosts.iter())
            .chain(self.extra_hosts.iter())
            .collect();
        if pattern_authorities(&lowered, fetch).any(|authority| {
            if fetch && authority.contains('?') && authority.chars().any(|ch| ch.is_alphanumeric() || ch == '.') {
                return true;
            }
            authority_host(authority).is_some_and(|host| {
                names.iter().any(|name| host_reaches(&host, name))
                    || self.rules.zones.iter().any(|zone| zone_reaches(&host, zone))
            })
        }) {
            return true;
        }
        let literal: String = pattern
            .chars()
            .take_while(|ch| !matches!(ch, '*' | '?' | '{' | '}' | '[' | ']' | '\\'))
            .collect();
        literal.contains("://") && self.url_read_only(&literal)
    }

    pub(crate) fn inheriting(&self, text: &str) -> bool {
        if self.engine.is_none() { return false; }
        if text.is_empty() {
            return true;
        }
        let Some(url) = parse(text) else {
            return false;
        };
        url.scheme() == "about"
            && self
                .rules
                .inheriting
                .iter()
                .any(|item| *item == format!("about:{}", url.path().to_ascii_lowercase()))
    }

    fn rewrite_about(&self, url: Url) -> Url {
        if url.scheme() != "about"
            || self.rules.about_scheme.is_empty()
            || self.inheriting(url.as_str())
        {
            return url;
        }
        let rest = &url.as_str()[url.scheme().len() + 1..];
        parse(&format!("{}://{rest}", self.rules.about_scheme)).unwrap_or(url)
    }

    pub(crate) fn bare_inner_origin(&self, text: &str) -> Option<String> {
        match self.peel(text)?.origin() {
            tuple @ url::Origin::Tuple(..) => Some(tuple.ascii_serialization()),
            _ => None,
        }
    }

    pub(crate) fn peel(&self, text: &str) -> Option<Url> {
        self.unwrap(parse(text))
    }

    fn unwrap(&self, mut url: Option<Url>) -> Option<Url> {
        self.engine.as_ref()?;
        let mut depth = 0;
        while let Some(current) = url.as_ref() {
            if !self
                .rules
                .inner_schemes
                .iter()
                .any(|item| item == current.scheme())
            {
                break;
            }
            if depth >= 8 {
                return None;
            }
            let rest = current.as_str()[current.scheme().len() + 1..].to_string();
            url = parse(&rest);
            depth += 1;
        }
        url
    }
}

fn pattern_authorities(pattern: &str, fetch: bool) -> impl Iterator<Item = &str> {
    let prefix = if fetch { pattern } else { pattern.split(['#', '?']).next().unwrap_or("") };
    let authority = prefix.split_once("://").filter(|(scheme, _)| {
        !scheme.is_empty() && scheme.chars().all(|ch| {
            ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.' | '*' | '{' | '}' | ',') || fetch && ch == '?'
        })
    }).map(|(_, rest)| rest.split('/').next().unwrap_or(""));
    authority.unwrap_or(prefix).split('/').filter(move |part| {
        authority.is_some() || part.contains('.') || fetch && part.contains('?')
    })
}

fn authority_host(authority: &str) -> Option<String> {
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = match host.rfind(':') {
        Some(index)
            if !host.starts_with('[')
                && host[index + 1..]
                    .chars()
                    .all(|ch| ch.is_ascii_digit() || ch == '*') =>
        {
            &host[..index]
        }
        _ => host,
    };
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_empty()
        || host
            .chars()
            .all(|ch| matches!(ch, '*' | '?' | '{' | '}' | ','))
    {
        return None;
    }
    Some(host.to_string())
}

fn host_reaches(glob: &str, name: &str) -> bool {
    let first: String = glob
        .split('.')
        .next()
        .unwrap_or("")
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-')
        .collect();
    let label = if first.is_empty() {
        "x".to_string()
    } else {
        first
    };
    [
        name.to_string(),
        format!("x.{name}"),
        format!("{label}.{name}"),
    ]
    .iter()
    .any(|candidate| host_glob(glob.as_bytes(), candidate.as_bytes()))
}

fn host_glob(glob: &[u8], text: &[u8]) -> bool {
    let Some((&first, rest)) = glob.split_first() else {
        return text.is_empty();
    };
    match first {
        b'*' => (0..=text.len()).any(|taken| host_glob(rest, &text[taken..])),
        b'{' => match rest.iter().position(|ch| *ch == b'}') {
            Some(close) => {
                (0..=text.len()).any(|taken| host_glob(&rest[close + 1..], &text[taken..]))
            }
            None => text.first() == Some(&b'{') && host_glob(rest, &text[1..]),
        },
        b'?' => !text.is_empty() && host_glob(rest, &text[1..]),
        b'\\' => match rest.split_first() {
            Some((&literal, after)) => {
                text.first() == Some(&literal) && host_glob(after, &text[1..])
            }
            None => text.is_empty(),
        },
        literal => text.first() == Some(&literal) && host_glob(rest, &text[1..]),
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum ZoneLabel {
    Empty,
    Listed(String),
    Free,
}

fn zone_reaches(glob: &str, zone: &ProtectedZone) -> bool {
    let suffix = zone.domain.to_ascii_lowercase().into_bytes();
    let listed: Vec<String> = zone.unprotected_labels.iter().map(|label| label.to_ascii_lowercase()).collect();
    let push = |label: &ZoneLabel, ch: u8| {
        let text = match label {
            ZoneLabel::Free => return ZoneLabel::Free,
            ZoneLabel::Empty => (ch as char).to_string(),
            ZoneLabel::Listed(text) => format!("{text}{}", ch as char),
        };
        if listed.iter().any(|item| item.starts_with(&text)) { ZoneLabel::Listed(text) } else { ZoneLabel::Free }
    };
    let step = |label: &ZoneLabel, done: Option<usize>, ch: Option<u8>| -> Vec<(ZoneLabel, Option<usize>)> {
        match (done, ch) {
            (None, Some(b'.')) if *label != ZoneLabel::Empty => vec![(label.clone(), Some(0))],
            (None, Some(b'.')) => Vec::new(),
            (None, Some(ch)) => vec![(push(label, ch), None)],
            (None, None) if *label == ZoneLabel::Empty => vec![(ZoneLabel::Free, None)],
            (None, None) => vec![(ZoneLabel::Free, None), (label.clone(), Some(0))],
            (Some(at), Some(ch)) if suffix.get(at) == Some(&ch) => vec![(label.clone(), Some(at + 1))],
            (Some(at), None) if at < suffix.len() => vec![(label.clone(), Some(at + 1))],
            _ => Vec::new(),
        }
    };
    let glob = glob.as_bytes();
    let mut seen = HashSet::new();
    let mut stack = vec![(0, ZoneLabel::Empty, None)];
    while let Some(state) = stack.pop() {
        if !seen.insert(state.clone()) {
            continue;
        }
        let (at, label, done): (usize, ZoneLabel, Option<usize>) = state;
        let Some(&token) = glob.get(at) else {
            let free = match &label {
                ZoneLabel::Free => true,
                ZoneLabel::Listed(text) => !listed.contains(text),
                ZoneLabel::Empty => false,
            };
            if free && done == Some(suffix.len()) {
                return true;
            }
            continue;
        };
        let close = (token == b'{').then(|| glob[at + 1..].iter().position(|ch| *ch == b'}')).flatten();
        match token {
            b'*' | b'{' if token == b'*' || close.is_some() => {
                let after = close.map_or(at + 1, |close| at + close + 2);
                stack.push((after, label.clone(), done));
                stack.extend(step(&label, done, None).into_iter().map(|(label, done)| (at, label, done)));
            }
            b'?' => stack.extend(step(&label, done, None).into_iter().map(|(label, done)| (at + 1, label, done))),
            b'\\' => match glob.get(at + 1) {
                Some(&ch) => stack.extend(step(&label, done, Some(ch)).into_iter().map(|(label, done)| (at + 2, label, done))),
                None => stack.push((glob.len(), label, done)),
            },
            ch => stack.extend(step(&label, done, Some(ch)).into_iter().map(|(label, done)| (at + 1, label, done))),
        }
    }
    false
}

pub fn canonical_cookie_domain(domain: &str) -> Option<String> {
    if domain.is_empty() || domain.chars().any(|ch| ch.is_whitespace() || matches!(ch, '/' | '\\' | '@' | '?' | '#')) {
        return None;
    }
    let normalized = domain.replace(['。', '．', '｡'], ".");
    let normalized = normalized.trim_start_matches('.');
    let url = parse(&format!("http://{normalized}/"))?;
    let host = host_of(&url).trim_matches('.').to_string();
    if matches!(url.host(), Some(url::Host::Domain(_))) && host.split('.').any(|label| {
        label.is_empty() || label.starts_with('-') || label.ends_with('-')
            || !label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    }) {
        return None;
    }
    Some(host)
}

pub(crate) fn about_lookalike(origin: &str) -> bool {
    origin.get(..6).is_some_and(|prefix| prefix.eq_ignore_ascii_case("about:")) && origin != "about://"
}

fn parse(text: &str) -> Option<Url> {
    Url::parse(text).ok()
}

fn host_of(url: &Url) -> String {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    match host.strip_suffix('.') {
        Some(stripped) => stripped.to_string(),
        None => host,
    }
}

fn origin_of(url: &Url) -> Option<String> {
    url.host_str().filter(|host| !host.is_empty())?;
    let host = host_of(url);
    Some(match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}

#[cfg(test)]
#[allow(deprecated)]
pub(crate) fn blanket_rules() -> ProtectedOrigins {
    let mut rules = slicc_browsers::catalog().protected_origins;
    rules.domains = vec!["sliccy.ai".into()];
    rules.zones.clear();
    rules.kept_origins = vec!["https://lease-pilot.sliccy.ai".into()];
    rules
}

#[cfg(test)]
#[allow(deprecated)]
mod tests {
    use super::{Opener, Protected};
    use slicc_browsers::protected::vectors;

    fn guard() -> Protected {
        let vectors = vectors();
        let origins: Vec<&str> = vectors.origins.iter().map(String::as_str).collect();
        Protected::new(&origins)
    }

    #[test]
    fn extension_frames_are_foreign_extension_scheme_urls() {
        let own = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
        let guard = Protected::new(&[own]);
        assert!(guard.extension_frame("chrome-extension://pejdijmoenmkgeppbflobdenhhabjlaj/completion_list.html?username=a"));
        assert!(!guard.extension_frame(&format!("{own}/frame.html")));
        assert!(!guard.extension_frame("https://vault.sliccy.ai/"));
        assert!(!guard.extension_frame("chrome://settings/"));
        assert!(!guard.extension_frame("not a url"));
        assert!(guard.url("chrome-extension://pejdijmoenmkgeppbflobdenhhabjlaj/completion_list.html"));
        assert!(guard.extension_shown_method("Page.captureScreenshot"));
        assert!(guard.extension_shown_method("Input.dispatchMouseEvent"));
        assert!(guard.extension_shown_method("Input.dispatchKeyEvent"));
        assert!(guard.extension_shown_method("Input.insertText"));
        assert!(guard.extension_shown_method("Input.imeSetComposition"));
        assert!(!guard.extension_shown_method("Runtime.evaluate"));
        assert!(guard.extension_present_method("Page.startScreencast"));
        assert!(guard.extension_shown_refusal().contains("chrome-extension://"));
        assert!(guard.extension_present_refusal().contains("chrome-extension://"));
    }

    #[test]
    fn unparseable_policy_and_refusal_are_catalog_driven() {
        let mut rules = slicc_browsers::catalog().protected_origins;
        rules.unparseable_refusal = "custom unparseable refusal".into();
        let guard = Protected::with_rules(rules.clone(), &[]);
        for text in ["https://exa%20mple.example/", "blob:invalid", "view-source:invalid"] {
            assert!(guard.unparseable(text));
            assert!(guard.url(text));
            assert!(!guard.url_read_only(text));
            assert!(guard.storage_key(text));
            assert_eq!(guard.refusal_for_url(text), "custom unparseable refusal");
        }
        for text in ["", "null", "://"] {
            assert!(!guard.unparseable(text));
            assert!(!guard.url(text));
        }
        let at_limit = format!("{}https://example.test/", "view-source:".repeat(8));
        assert!(!guard.unparseable(&at_limit));
        assert!(!guard.url(&at_limit));
        let over_limit = format!("view-source:{at_limit}");
        assert!(guard.unparseable(&over_limit));
        assert!(guard.url(&over_limit));
        rules.unparseable = "not protected".into();
        let guard = Protected::with_rules(rules, &[]);
        assert!(guard.url("https://exa%20mple.example/"));
        assert_eq!(guard.refusal_for_url("https://exa%20mple.example/"), super::INVALID_RULES);
        let guard = Protected::default();
        for url in ["http://xn--1ug.sliccy.ai/", "http://xn--a.sliccy.ai/", "https://xn--4db870i.sliccy.ai/", "https://xn--a-lld.sliccy.ai/", "wss://xn--4db870i.sliccy.ai/", "view-source:https://xn--a-4on.sliccy.ai/", "http://\u{200d}.sliccy.ai/", "https://\u{5d0}\u{1b3a}.sliccy.ai/"] {
            assert!(guard.url(url), "{url}");
            assert!(guard.url_read_only(url), "{url}");
            assert!(!guard.unparseable(url), "{url}");
            assert_eq!(guard.refusal_for_url(url), guard.refusal(), "{url}");
        }
        for url in ["https://xn--4db870i.b.sliccy.ai/", "http://\u{200d}.b.sliccy.ai/", "https://\u{5d0}\u{1b3a}.example/"] {
            assert!(guard.url(url), "{url}");
            assert!(guard.unparseable(url), "{url}");
            assert_eq!(guard.refusal_for_url(url), slicc_browsers::catalog().protected_origins.unparseable_refusal, "{url}");
        }
    }

    #[test]
    fn privileged_rules_are_catalog_driven() {
        let mut rules = slicc_browsers::catalog().protected_origins;
        rules.protected_schemes = vec!["privileged".into()];
        rules.scheme_exceptions = vec!["privileged://newtab".into()];
        rules.about_scheme = "privileged".into();
        rules.target_types = vec!["custom_ui".into()];
        let guard = Protected::with_rules(rules.clone(), &[]);
        for url in ["privileged://settings", "about:settings", "view-source:about:settings", "blob:privileged://settings/id", "filesystem:privileged://settings/temporary/x"] {
            assert!(guard.url(url), "{url}");
        }
        for url in ["privileged://newtab/path", "about:newtab/path", "about:blank", "about:srcdoc", "chrome://settings"] {
            assert!(!guard.url(url), "{url}");
        }
        assert!(guard.target_type("custom_ui"));
        assert!(!guard.target_type("browser_ui"));
        rules.about_scheme.clear();
        let invalid = Protected::with_rules(rules, &[]);
        assert!(invalid.url("about:settings"));
        assert_eq!(invalid.refusal(), super::INVALID_RULES);
    }

    #[test]
    fn every_url_vector_matches_slicc_browsers() {
        let guard = guard();
        for vector in vectors().urls {
            assert_eq!(guard.url(&vector.url), vector.protected, "{:?}", vector.url);
        }
    }

    #[test]
    fn every_target_vector_matches_slicc_browsers() {
        let guard = guard();
        let rows = vectors();
        for vector in rows.targets.into_iter().chain(rows.frames) {
            let facts = serde_json::from_value(serde_json::to_value(&vector).unwrap()).unwrap();
            let class = guard.document_class(&facts);
            assert_eq!(class.protected, vector.protected, "{vector:?}");
            assert_eq!(class.sealed, vector.sealed.unwrap_or(false), "{vector:?}");
            if let Some(role) = &vector.role { assert_eq!(serde_json::to_value(class.role).unwrap(), role.as_str(), "{vector:?}"); }
            if vector.origin.is_some() { assert_eq!(class.origin, vector.origin, "{vector:?}"); }
        }
    }

    fn listed(kept: &[&str]) -> Protected {
        let mut rules = slicc_browsers::catalog().protected_origins;
        rules.hosts.push("kept.example.test".into());
        rules.kept_origins = kept.iter().map(|origin| origin.to_string()).collect();
        Protected::with_rules(rules, &[])
    }

    #[test]
    fn every_kept_vector_matches_slicc_browsers() {
        let guard = guard();
        let all = vectors().kept;
        assert!(all.is_empty());
        for vector in all {
            assert_eq!(guard.kept_origin(&vector.url), vector.kept, "{vector:?}");
        }
    }

    #[test]
    fn every_kept_target_vector_matches_slicc_browsers() {
        let guard = guard();
        let all = vectors().kept_targets;
        assert!(all.is_empty());
        for vector in all {
            assert_eq!(guard.kept_target(&vector.url, vector.context_origin.as_deref()), vector.kept, "{vector:?}");
        }
    }

    #[test]
    fn the_kept_vectors_and_the_kept_list_are_retired_and_lease_pilot_is_ordinary() {
        let all = vectors();
        assert!(all.kept.is_empty() && all.kept_targets.is_empty());
        assert!(slicc_browsers::catalog().protected_origins.kept_origins.is_empty());
        let guard = guard();
        let blanket = Protected::with_rules(super::blanket_rules(), &[]);
        for url in ["https://lease-pilot.sliccy.ai/", "https://lease-pilot.sliccy.ai/os/x", "https://lease-pilot.sliccy.ai/auth/callback", "HTTPS://LEASE-PILOT.SLICCY.AI./"] {
            assert!(!guard.url(url) && !guard.kept_origin(url) && !guard.kept_target(url, None), "{url}");
            assert!(blanket.url(url) && blanket.kept_origin(url) && blanket.kept_target(url, None), "{url}");
        }
        assert!(!guard.kept_target("about:blank", Some("https://lease-pilot.sliccy.ai")));
        assert!(blanket.kept_target("about:blank", Some("https://lease-pilot.sliccy.ai")));
    }

    #[test]
    fn kept_target_holds_for_every_inheriting_url_with_the_exact_context_origin() {
        let guard = listed(&["https://kept.example.test"]);
        for url in ["about:blank", "about:srcdoc", ""] {
            assert!(guard.kept_target(url, Some("https://kept.example.test")), "{url:?}");
            assert!(!guard.kept_target(url, None), "{url:?}");
            assert!(!guard.kept_target(url, Some("https://seven.sliccy.ai")), "{url:?}");
            assert!(!Protected::default().kept_target(url, Some("https://lease-pilot.sliccy.ai")), "{url:?}");
        }
    }

    #[test]
    fn every_kept_vector_is_protected_and_no_unprotected_vector_is_kept() {
        let guard = guard();
        let all = vectors();
        for vector in &all.kept {
            if vector.kept {
                assert!(guard.url(&vector.url), "{vector:?}");
            }
        }
        for vector in &all.urls {
            if !vector.protected {
                assert!(!guard.kept_origin(&vector.url), "{vector:?}");
            }
        }
        for vector in &all.kept {
            if !guard.url(&vector.url) {
                assert!(!guard.kept_origin(&vector.url), "{vector:?}");
            }
        }
    }

    #[test]
    fn kept_origins_are_catalog_driven() {
        assert!(slicc_browsers::catalog().protected_origins.kept_origins.is_empty());
        let listed_guard = listed(&["https://kept.example.test"]);
        let cleared = listed(&[]);
        for url in ["https://kept.example.test/", "https://kept.example.test", "https://kept.example.test/os/x", "HTTPS://KEPT.EXAMPLE.TEST./", "https://user:secret@kept.example.test/", "https://kept.example.test:443/"] {
            assert!(listed_guard.kept_origin(url), "{url}");
            assert!(!cleared.kept_origin(url), "{url}");
            assert!(!cleared.kept_target(url, None), "{url}");
        }
        assert!(listed_guard.kept_target("about:blank", Some("https://kept.example.test")));
        assert!(!cleared.kept_target("about:blank", Some("https://kept.example.test")));
        let invalid = listed(&["http://kept.example.test", "https://kept.example.test:8443", "wss://kept.example.test", "not an origin", "", "https://"]);
        assert_eq!(invalid.refusal(), super::INVALID_RULES);
        for url in ["https://kept.example.test/", "http://kept.example.test/", "https://kept.example.test:8443/", "wss://kept.example.test/"] {
            assert!(invalid.kept_origin(url), "{url}");
        }
        for origin in ["https://kept.example.test", "http://kept.example.test", "https://kept.example.test:8443", "not an origin", ""] {
            assert!(invalid.kept_target("about:blank", Some(origin)), "{origin}");
        }
        let written = listed(&["https://kept.example.test", "https://vault.sliccy.ai", "https://main--seven.sliccy.ai"]);
        assert!(written.kept_origin("https://kept.example.test/"));
        assert!(written.kept_origin("https://vault.sliccy.ai/x"));
        assert!(written.kept_origin("https://main--seven.sliccy.ai/"));
        assert!(written.kept_target("about:blank", Some("https://kept.example.test")));
        assert!(written.kept_target("about:srcdoc", Some("https://vault.sliccy.ai")));
        assert!(written.kept_target("about:srcdoc", Some("https://main--seven.sliccy.ai")));
    }

    #[test]
    fn a_listed_origin_outside_the_protected_rules_is_not_kept() {
        let mut rules = slicc_browsers::catalog().protected_origins;
        rules.kept_origins = ["https://kept.example.test", "https://lease-pilot.sliccy.ai", "https://echo.sliccy.ai", "https://a.b.sliccy.ai", "https://sliccy.ai", "https://main--seven.sliccy.ai"].map(String::from).to_vec();
        let guard = Protected::with_rules(rules, &[]);
        for origin in ["https://kept.example.test", "https://lease-pilot.sliccy.ai", "https://echo.sliccy.ai", "https://a.b.sliccy.ai", "https://sliccy.ai"] {
            let url = format!("{origin}/");
            assert!(!guard.url(&url), "{url}");
            assert!(!guard.kept_origin(&url), "{url}");
            assert!(!guard.kept_target(&url, None), "{url}");
            assert!(!guard.kept_target("about:blank", Some(origin)), "{origin}");
        }
        assert!(guard.kept_origin("https://main--seven.sliccy.ai/"));
        assert!(guard.kept_target("about:blank", Some("https://main--seven.sliccy.ai")));
        let own = Protected::with_rules(
            {
                let mut rules = slicc_browsers::catalog().protected_origins;
                rules.kept_origins = vec!["https://kept.example.test".into()];
                rules
            },
            &["https://kept.example.test"],
        );
        assert!(own.url("https://kept.example.test/"));
        assert!(own.kept_origin("https://kept.example.test/"));
    }

    #[test]
    fn every_cookie_and_storage_vector_matches_slicc_browsers() {
        let guard = guard();
        let all = vectors();
        for vector in all.cookie_domains {
            assert_eq!(
                guard.cookie_domain(&vector.domain),
                vector.protected,
                "{vector:?}"
            );
        }
        for vector in all.storage_keys {
            assert_eq!(
                guard.storage_key(&vector.key),
                vector.protected,
                "{vector:?}"
            );
        }
    }

    #[test]
    fn page_urls_with_multiple_trailing_dots_stay_unprotected_for_seven_and_the_vault() {
        let guard = Protected::default();
        for url in [
            "https://sliccy.ai../app",
            "https://seven.sliccy.ai../",
            "https://vault.sliccy.ai../",
            "https://sliccy.ai.../",
            "https://seven.sliccy.ai.../x",
            "https://vault.sliccy.ai.../app",
        ] {
            assert!(!guard.url(url), "{url}");
            assert!(!guard.url_read_only(url), "{url}");
            assert!(!guard.target(url, false, Opener::None), "{url}");
        }
    }

    #[test]
    fn sign_in_hosts_are_ordinary_for_every_predicate() {
        let guard = Protected::default();
        for url in [
            "https://ims-na1.adobelogin.com",
            "https://ims-na1.adobelogin.com/ims/authorize?x=1#f",
            "https://ims-na1-stg1.adobelogin.com/",
            "https://adobelogin.com/",
            "https://idp.example.test/",
            "blob:https://ims-na1.adobelogin.com/id",
        ] {
            assert!(!guard.url(url) && !guard.url_read_only(url) && !guard.unparseable(url), "{url}");
            assert!(!guard.target(url, false, Opener::None), "{url}");
            assert!(!guard.pattern(&format!("{url}*")), "{url}");
            let key = format!("{}/", url::Url::parse(url).unwrap().origin().ascii_serialization());
            assert!(!guard.storage_key(&key) && !guard.storage_key(&format!("{key}^31")), "{key}");
            assert!(!guard.cookie_url(url), "{url}");
        }
        for key in ["https://widget.example.test/^0https://adobelogin.com", "https://ims-na1.adobelogin.com/^31", "https://idp.example.test/^0https://example.test"] {
            assert!(!guard.storage_key(key), "{key}");
        }
        for domain in [".adobelogin.com", "adobelogin.com", "ims-na1.adobelogin.com", ".ims-na1.adobelogin.com", "IMS-NA1-STG1.ADOBELOGIN.COM.", "idp.example.test"] {
            assert!(!guard.cookie_domain(domain) && !guard.cookie_scope(domain), "{domain}");
        }
        for domain in ["sliccy.ai", ".sliccy.ai", "seven.sliccy.ai", "vault.sliccy.ai"] {
            assert!(guard.cookie_domain(domain) && guard.cookie_scope(domain), "{domain}");
        }
        assert!(guard.storage_key("https://widget.example.test/^0https://sliccy.ai"));
        assert!(!guard.redaction_host("ims-na1.adobelogin.com"));
    }

    #[test]
    fn patterns_that_name_seven_or_the_vault_are_protected() {
        let guard = Protected::default();
        for pattern in [
            "https://vault.sliccy.ai/*",
            "**://*.sliccy.ai/**",
            "*sliccy.ai*",
            "https://SEVEN.SLICCY.AI/api/*",
            "https://www.sliccy.ai/auth/callback*",
            "devtools://*",
            "https://main--seven.sliccy.ai/*",
            "https://ordinary.sliccy.ai/*",
        ] {
            assert!(guard.pattern(pattern), "{pattern}");
        }
        for pattern in [
            "**://*.sliccy.ai/**",
            "**/*.sliccy.ai/**",
            "https://seven.sliccy.*/x",
            "https://user@vault.sliccy.ai:443/x",
            "https://vault.sliccy.ai./x",
            "*://{seven,other}.sliccy.ai/*",
        ] {
            assert!(guard.pattern(pattern), "{pattern}");
        }
        for pattern in [
            "*",
            "**/*",
            "**/api/users",
            "https://*/api",
            "https://example.com/*",
            "https://vault-sliccy.example/*",
            "https://notsliccy.ai/*",
            "https://vault.sliccy.ai.example/*",
            "https://vault-sliccy.ai/*",
            "**/x?next=https://seven.sliccy.ai/",
            "https://example.com/?next=https://seven.sliccy.ai/",
            "*/blocked*",
            "**/api/*/details",
            "https://sliccy.ai/",
        ] {
            assert!(!guard.pattern(pattern), "{pattern}");
        }
        assert_eq!(
            guard.refusal(),
            "slicc: refused: target is on seven's origin"
        );
    }

    #[test]
    fn a_pattern_reaches_the_zone_only_through_a_protected_one_label_host() {
        let guard = Protected::default();
        let blanket = Protected::with_rules(super::blanket_rules(), &[]);
        for pattern in [
            "https://se*en.sliccy.ai/*",
            "https://ma*n--seven.sliccy.ai/*",
            "https://w*w.sliccy.ai/*",
            "https://main--*.sliccy.ai/*",
            "https://get*.sliccy.ai/*",
            "https://*get.sliccy.ai/*",
            "https://g*t.sliccy.ai/*",
            "https://lease-pilot*.sliccy.ai/*",
            "https://e*o.sliccy.ai/*",
            "https://xn--1ug.sliccy.ai/*",
            "https://*.ai/*",
            "https://*.*/x",
            "*.sliccy.ai/x",
            "https://{get,echo}.sliccy.ai/*",
        ] {
            assert!(guard.pattern(pattern), "{pattern}");
            assert!(blanket.pattern(pattern), "{pattern}");
        }
        for pattern in [
            "https://get.sliccy.ai/*",
            "https://GET.SLICCY.AI./x",
            "https://echo.sliccy.ai/**",
            "https://mcpcat.sliccy.ai/x",
            "https://lease-pilot.sliccy.ai/auth/*",
            "https://a.echo.sliccy.ai/*",
            "https://a.b.sliccy.ai/*",
            "https://sliccy.ai/*",
            "https://user@sliccy.ai:8443/*",
        ] {
            assert!(!guard.pattern(pattern), "{pattern}");
            assert!(blanket.pattern(pattern), "{pattern}");
        }
        for pattern in ["https://*.echo.sliccy.ai/*", "https://*.a.sliccy.ai/*", "https://*.lease-pilot.sliccy.ai/*"] {
            assert!(!guard.pattern(pattern), "{pattern}");
            assert!(!blanket.pattern(pattern), "{pattern}");
        }
        for pattern in [
            "https://sliccy.ai.evil.test/*",
            "https://seven.sliccy.ai.evil.test/*",
            "https://*.sliccy.ai.evil.test/*",
            "https://notsliccy.ai/*",
            "https://*notsliccy.ai/*",
            "https://seven.xn--slccy-0sa.ai/*",
        ] {
            assert!(!guard.pattern(pattern), "{pattern}");
            assert!(!blanket.pattern(pattern), "{pattern}");
        }
    }

    #[test]
    fn the_zone_redacts_protected_host_names_and_leaves_ordinary_ones() {
        let guard = Protected::default();
        let blanket = Protected::with_rules(super::blanket_rules(), &[]);
        for host in ["seven.sliccy.ai", "main--seven.sliccy.ai", "www.sliccy.ai", "vault.sliccy.ai", "ordinary.sliccy.ai", "LARS.SLICCY.AI.", "xn--1ug.sliccy.ai"] {
            assert!(guard.redaction_host(host), "{host}");
            assert!(blanket.redaction_host(host), "{host}");
        }
        for host in ["sliccy.ai", "get.sliccy.ai", "echo.sliccy.ai", "mcpcat.sliccy.ai", "lease-pilot.sliccy.ai", "a.echo.sliccy.ai", "a.b.sliccy.ai", "x.vault.sliccy.ai"] {
            assert!(!guard.redaction_host(host), "{host}");
            assert!(blanket.redaction_host(host), "{host}");
        }
        for host in ["sliccy.ai.evil.test", "notsliccy.ai", "seven.sliccy.ai.evil.test", "example.test"] {
            assert!(!guard.redaction_host(host), "{host}");
            assert!(!blanket.redaction_host(host), "{host}");
        }
        for host in ["seven\u{3002}sliccy.ai", "vault\u{ff0e}sliccy\u{ff61}ai", "\u{ff53}\u{ff45}\u{ff56}\u{ff45}\u{ff4e}.sliccy.ai", "seven.\u{ff53}liccy.ai", "seven.sliccy.ai\u{3002}", "seven.sli\u{ad}ccy.ai", "\u{e9}.sliccy.ai"] {
            assert!(guard.redaction_host(host), "{host}");
        }
        for host in ["get\u{3002}sliccy.ai", "a\u{ff0e}echo.sliccy.ai", "sliccy\u{3002}ai", "\u{e9}.tray.sliccy.ai", "seven\u{3002}sliccy.ai.evil.test"] {
            assert!(!guard.redaction_host(host), "{host}");
        }
    }

    struct ZoneRow {
        host: &'static str,
        url: bool,
        storage: bool,
        site: bool,
        cookie: bool,
        cookie_url: bool,
    }

    const fn zone_row(host: &'static str, url: bool, storage: bool, site: bool, cookie: bool, cookie_url: bool) -> ZoneRow {
        ZoneRow { host, url, storage, site, cookie, cookie_url }
    }

    const ZONE_ROWS: [ZoneRow; 22] = [
        zone_row("seven.sliccy.ai", true, true, true, true, true),
        zone_row("main--seven.sliccy.ai", true, true, true, true, true),
        zone_row("www.sliccy.ai", true, true, true, true, true),
        zone_row("vault.sliccy.ai", true, true, true, true, true),
        zone_row("vault-preview.sliccy.ai", true, true, true, true, true),
        zone_row("ordinary.sliccy.ai", true, true, true, true, true),
        zone_row("get.sliccy.ai", false, false, false, false, true),
        zone_row("mcpcat.sliccy.ai", false, false, false, false, true),
        zone_row("echo.sliccy.ai", false, false, false, false, true),
        zone_row("lease-pilot.sliccy.ai", false, false, false, false, true),
        zone_row("a.echo.sliccy.ai", false, false, false, false, true),
        zone_row("a.b.sliccy.ai", false, false, false, false, true),
        zone_row("x.vault.sliccy.ai", false, false, false, false, true),
        zone_row("sliccy.ai", false, false, true, true, true),
        zone_row("sliccy.ai.evil.test", false, false, false, false, false),
        zone_row("notsliccy.ai", false, false, false, false, true),
        zone_row("seven.sliccy.ai.evil.test", false, false, false, false, false),
        zone_row("seven.notsliccy.ai", false, false, false, false, true),
        zone_row("xn--slccy-0sa.ai", false, false, false, false, true),
        zone_row("seven.xn--slccy-0sa.ai", false, false, false, false, true),
        zone_row("xn--sevn-dpa.sliccy.ai", true, true, true, true, true),
        zone_row("example.test", false, false, false, false, false),
    ];

    fn zone_verdicts(guard: &Protected, host: &str) -> [bool; 7] {
        let url = format!("https://{host}/");
        [
            guard.url(&url),
            guard.target(&url, false, Opener::None),
            guard.storage_key(&url),
            guard.storage_key(&format!("https://widget.example/^0https://{host}")),
            guard.cookie_domain(&format!(".{host}")),
            guard.cookie_scope(host),
            guard.cookie_url(&url),
        ]
    }

    #[test]
    fn the_zone_table_matches_the_corpus_on_every_surface() {
        let guard = Protected::default();
        for row in ZONE_ROWS {
            let expected = [row.url, row.url, row.storage, row.site, row.cookie, row.cookie, row.cookie_url];
            assert_eq!(zone_verdicts(&guard, row.host), expected, "{}", row.host);
            let over = row.host == "x.vault.sliccy.ai";
            assert_eq!(guard.pattern(&format!("https://{}/*", row.host)), row.url || over, "{}", row.host);
            assert_eq!(guard.redaction_host(row.host), row.url, "{}", row.host);
        }
        let all = vectors();
        for row in &all.urls {
            for zone in ZONE_ROWS.iter().filter(|zone| row.url == format!("https://{}/", zone.host)) {
                assert_eq!(zone.url, row.protected, "{}", row.url);
            }
        }
        for row in &all.cookie_domains {
            for zone in ZONE_ROWS.iter().filter(|zone| row.domain == zone.host) {
                assert_eq!(zone.cookie, row.protected, "{}", row.domain);
            }
        }
    }

    #[test]
    fn the_1_45_blanket_refused_every_zone_name_that_1_46_admits() {
        let guard = Protected::default();
        let blanket = Protected::with_rules(super::blanket_rules(), &[]);
        let mut admitted = Vec::new();
        for row in ZONE_ROWS {
            let now = zone_verdicts(&guard, row.host);
            let before = zone_verdicts(&blanket, row.host);
            if row.host.ends_with(".sliccy.ai") || row.host == "sliccy.ai" {
                assert_eq!(before, [true; 7], "{}", row.host);
            } else {
                assert_eq!(before, now, "{}", row.host);
            }
            if before != now {
                admitted.push(row.host);
            }
        }
        assert_eq!(admitted, ["get.sliccy.ai", "mcpcat.sliccy.ai", "echo.sliccy.ai", "lease-pilot.sliccy.ai", "a.echo.sliccy.ai", "a.b.sliccy.ai", "x.vault.sliccy.ai", "sliccy.ai"]);
    }
}
