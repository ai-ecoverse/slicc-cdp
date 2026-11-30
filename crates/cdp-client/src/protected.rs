use slicc_browsers::{CredentialOrigins, ProtectedOrigins};
use std::sync::OnceLock;
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opener {
    None,
    Protected,
    Unprotected,
    Unknown,
}

#[derive(Clone, Debug)]
pub struct Protected {
    rules: ProtectedOrigins,
    extra: Vec<String>,
    extra_hosts: Vec<String>,
    kept: Vec<String>,
    credential: Vec<String>,
    credential_unopened: Vec<String>,
    credential_refusal: String,
}

const CREDENTIAL_ORIGIN_FLOOR: &[&str] = &[
    "https://ims-na1.adobelogin.com",
    "https://ims-na1-stg1.adobelogin.com",
];

fn effective_credential_origins(catalog: &CredentialOrigins) -> CredentialOrigins {
    let mut origins = Vec::new();
    for origin in CREDENTIAL_ORIGIN_FLOOR
        .iter()
        .copied()
        .chain(catalog.origins.iter().map(String::as_str))
    {
        if !origins.iter().any(|existing| existing == origin) {
            origins.push(origin.to_string());
        }
    }
    CredentialOrigins {
        origins,
        refusal: catalog.refusal.clone(),
    }
}

fn credential_rules() -> &'static CredentialOrigins {
    static RULES: OnceLock<CredentialOrigins> = OnceLock::new();
    RULES.get_or_init(|| effective_credential_origins(&slicc_browsers::catalog().credential_origins))
}

fn credential_hosts(origins: &[String]) -> Vec<String> {
    origins.iter().filter_map(|text| parse(text)).map(|url| credential_host_of(&url)).filter(|host| !host.is_empty()).collect()
}

fn catalog_rules() -> &'static ProtectedOrigins {
    static RULES: OnceLock<ProtectedOrigins> = OnceLock::new();
    RULES.get_or_init(|| slicc_browsers::catalog().protected_origins)
}

pub fn refusal() -> &'static str {
    &catalog_rules().refusal
}

impl Default for Protected {
    fn default() -> Self {
        Self::new(&[])
    }
}

impl Protected {
    pub fn new(extra_origins: &[&str]) -> Self {
        Self::with_rules(catalog_rules().clone(), extra_origins)
    }

    pub fn with_rules(rules: ProtectedOrigins, extra_origins: &[&str]) -> Self {
        let parsed: Vec<Url> = extra_origins
            .iter()
            .filter_map(|text| parse(text))
            .collect();
        let extra = parsed.iter().filter_map(origin_of).collect();
        let extra_hosts = parsed
            .iter()
            .filter(|url| url.host_str().is_some_and(|host| !host.is_empty()))
            .map(host_of)
            .collect();
        let credential = credential_rules();
        let kept: Vec<String> = rules
            .kept_origins
            .iter()
            .filter_map(|text| parse(text))
            .filter(|url| url.scheme() == "https" && url.port().is_none() && url.host_str().is_some_and(|host| !host.is_empty()))
            .map(|url| format!("https://{}", host_of(&url)))
            .collect();
        let mut guard = Self {
            rules,
            extra,
            extra_hosts,
            kept: Vec::new(),
            credential: Vec::new(),
            credential_unopened: Vec::new(),
            credential_refusal: credential.refusal.clone(),
        };
        guard.set_credential(credential_hosts(&credential.origins));
        guard.kept = kept.into_iter().filter(|origin| guard.url(origin)).collect();
        guard
    }

    fn set_credential(&mut self, hosts: Vec<String>) {
        self.credential_unopened = hosts.iter().filter(|host| !self.opening_host(host)).cloned().collect();
        self.credential = hosts;
    }

    fn opening_host(&self, host: &str) -> bool {
        canonical_cookie_domain(host).as_deref() == Some(host) && !self.protected_overlap(host)
    }

    fn protected_overlap(&self, host: &str) -> bool {
        self.url(&format!("https://{host}/"))
            || self.url(&format!("http://{host}/"))
            || self.protected_cookie_domain(host)
            || self.rules.domains.iter().chain(self.rules.hosts.iter()).chain(self.extra_hosts.iter()).any(|name| under(host, name) || under(name, host))
    }

    pub fn kept_origin(&self, text: &str) -> bool {
        parse(text).is_some_and(|url| {
            url.scheme() == "https" && url.port().is_none() && self.kept.contains(&format!("https://{}", host_of(&url)))
        })
    }

    pub fn kept_target(&self, url: &str, context_origin: Option<&str>) -> bool {
        if self.inheriting(url) {
            return context_origin.is_some_and(|origin| self.kept.iter().any(|kept| kept == origin));
        }
        self.kept_origin(url)
    }

    pub fn with_credential_origins(mut self, origins: &[&str], refusal: &str) -> Self {
        self.set_credential(credential_hosts(&origins.iter().map(|origin| origin.to_string()).collect::<Vec<_>>()));
        self.credential_refusal = refusal.to_string();
        self
    }

    pub fn credential_refusal(&self) -> &str {
        &self.credential_refusal
    }

    pub fn credential_url(&self, text: &str) -> bool {
        self.unwrap(parse(text)).is_some_and(|url| matches!(url.scheme(), "http" | "https") && self.credential.contains(&credential_host_of(&url)))
    }

    pub fn credential_read_url(&self, text: &str) -> bool {
        self.unwrap(parse(text)).is_some_and(|url| matches!(url.scheme(), "http" | "https") && self.credential_unopened.contains(&credential_host_of(&url)))
    }

    fn covers_credential(&self, domain: &str) -> bool {
        covers(&self.credential, domain)
    }

    pub fn credential_cookie_domain(&self, domain: &str) -> bool {
        covers(&self.credential, &bare_cookie_domain(domain))
    }

    pub fn credential_read_cookie_domain(&self, domain: &str) -> bool {
        covers(&self.credential_unopened, &bare_cookie_domain(domain))
    }

    pub fn credential_site(&self, text: &str) -> bool {
        parse(text).is_some_and(|url| self.covers_credential(&credential_host_of(&url)))
    }

    pub fn credential_read_site(&self, text: &str) -> bool {
        parse(text).is_some_and(|url| covers(&self.credential_unopened, &credential_host_of(&url)))
    }

    pub fn credential_cookie_url(&self, text: &str) -> bool {
        self.cookie_url_covered(text, &self.credential)
    }

    pub fn credential_read_cookie_url(&self, text: &str) -> bool {
        self.cookie_url_covered(text, &self.credential_unopened)
    }

    fn cookie_url_covered(&self, text: &str, hosts: &[String]) -> bool {
        let Some(url) = self.unwrap(parse(text)) else { return false };
        let host = credential_host_of(&url);
        if !matches!(url.host(), Some(url::Host::Domain(_))) {
            return false;
        }
        let labels: Vec<&str> = host.split('.').collect();
        (0..labels.len().saturating_sub(1)).any(|at| covers(hosts, &labels[at..].join(".")))
    }

    pub fn credential_storage_key(&self, key: &str) -> bool {
        let mut parts = key.split('^');
        self.credential_url(parts.next().unwrap_or(""))
            || parts.filter_map(|part| part.strip_prefix('0')).any(|site| self.credential_site(site))
    }

    pub fn refusal(&self) -> &str {
        &self.rules.refusal
    }

    pub fn refusal_for_url(&self, text: &str) -> &str {
        if self.rules.unparseable == "protected" && self.unparseable(text) {
            &self.rules.unparseable_refusal
        } else {
            self.refusal()
        }
    }

    pub fn unparseable(&self, text: &str) -> bool {
        !matches!(text, "" | "null" | "://") && self.unwrap(parse(text)).is_none()
    }

    pub fn url(&self, text: &str) -> bool {
        self.judge_url(text, false)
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
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.rules.hosts.contains(&host) || self.extra_hosts.contains(&host)
            || self.rules.domains.iter().any(|domain| under(&host, domain))
    }

    pub fn url_read_only(&self, text: &str) -> bool {
        self.judge_url(text, true)
    }

    fn judge_url(&self, text: &str, read_only: bool) -> bool {
        let Some(url) = self.unwrap(parse(text)).map(|url| self.rewrite_about(url)) else {
            return !read_only && self.rules.unparseable == "protected" && !matches!(text, "" | "null" | "://");
        };
        let scheme = url.scheme();
        if self
            .rules
            .protected_schemes
            .iter()
            .any(|item| item == scheme)
        {
            let pair = format!("{scheme}://{}", host_of(&url));
            return !self.rules.scheme_exceptions.contains(&pair);
        }
        if self.rules.any_schemes.iter().any(|item| item == scheme) {
            return true;
        }
        if self.rules.schemes.iter().any(|item| item == scheme) {
            let host = host_of(&url);
            if self.rules.hosts.contains(&host) {
                return true;
            }
            if self.rules.domains.iter().any(|domain| under(&host, domain)) {
                return true;
            }
        }
        origin_of(&url).is_some_and(|origin| self.extra.contains(&origin))
    }

    pub(crate) fn own_origin(&self, text: &str) -> bool {
        parse(text).and_then(|url| origin_of(&url)).is_some_and(|origin| self.extra.contains(&origin))
    }

    pub fn extension_frame(&self, text: &str) -> bool {
        let Some(url) = parse(text) else { return false };
        self.rules.extension_frames.schemes.iter().any(|item| item == url.scheme())
            && origin_of(&url).is_none_or(|origin| !self.extra.contains(&origin))
    }

    pub fn extension_shown_method(&self, method: &str) -> bool {
        self.rules.extension_frames.when_shown.iter().any(|item| item == method)
    }

    pub fn extension_present_method(&self, method: &str) -> bool {
        self.rules.extension_frames.while_present.iter().any(|item| item == method)
    }

    pub fn extension_shown_refusal(&self) -> &str {
        &self.rules.extension_frames.shown_refusal
    }

    pub fn extension_present_refusal(&self) -> &str {
        &self.rules.extension_frames.present_refusal
    }

    pub fn target_type(&self, kind: &str) -> bool {
        self.rules.target_types.iter().any(|item| item == kind)
    }

    pub fn error_page_url(&self, document_url: &str) -> bool {
        self.rules.error_page.target == "previous"
            && !self.rules.error_page.url.is_empty()
            && document_url == self.rules.error_page.url
    }

    pub(crate) fn opaque_document(&self, text: &str, root: bool) -> bool {
        root && (self.inheriting(text) || self.error_page_url(text))
            || self.unwrap(parse(text)).map(|url| self.rewrite_about(url)).is_some_and(|url| {
                self.rules.scheme_exceptions.contains(&format!("{}://{}", url.scheme(), host_of(&url)))
            })
    }

    pub(crate) fn data_document(&self, text: &str) -> bool {
        parse(text).is_some_and(|url| url.scheme() == "data")
    }

    pub fn error_document(&self, document_url: &str, origin: &str) -> bool {
        self.error_page_url(document_url) && origin == "://"
    }

    pub fn error_redaction(&self) -> bool {
        self.rules.error_page.redact == "origin"
    }

    pub fn target(&self, text: &str, previous: bool, opener: Opener) -> bool {
        Self::target_judged(self.inheriting(text), || self.url(text), previous, opener)
    }

    pub fn target_judged(inheriting: bool, url: impl FnOnce() -> bool, previous: bool, opener: Opener) -> bool {
        if inheriting {
            return previous || matches!(opener, Opener::Protected | Opener::Unknown);
        }
        url()
    }

    pub fn target_with_document(&self, text: &str, previous: bool, opener: Opener, document_url: Option<&str>, unreachable_url: Option<&str>, navigating: bool, context_origin: Option<&str>) -> bool {
        if document_url.is_some_and(|url| self.error_page_url(url))
            && unreachable_url == Some(text)
            && !navigating
        {
            return previous;
        }
        if context_origin.is_some_and(about_lookalike) && self.inheriting(text) {
            return true;
        }
        self.target(text, previous, opener)
    }

    pub fn cookie_write_domain(&self, domain: &str) -> bool {
        self.protected_cookie_domain(domain) || self.credential_cookie_domain(domain)
    }

    pub fn cookie_read_domain(&self, domain: &str) -> bool {
        self.protected_cookie_domain(domain) || self.credential_read_cookie_domain(domain)
    }

    pub fn protected_cookie_domain(&self, domain: &str) -> bool {
        let mut domain = domain.to_ascii_lowercase();
        if let Some(rest) = domain.strip_prefix('.') {
            domain = rest.to_string();
        }
        if let Some(rest) = domain.strip_suffix('.') {
            domain = rest.to_string();
        }
        if domain.is_empty() {
            return false;
        }
        if self.rules.domains.iter().any(|item| under(&domain, item)) {
            return true;
        }
        self.rules
            .domains
            .iter()
            .chain(self.rules.hosts.iter())
            .chain(self.extra_hosts.iter())
            .any(|host| under(host, &domain))
    }

    pub fn cookie_write_scope(&self, domain: &str) -> bool {
        canonical_cookie_domain(domain).is_none_or(|host| self.cookie_write_domain(&host))
    }

    pub fn cookie_read_scope(&self, domain: &str) -> bool {
        canonical_cookie_domain(domain).is_none_or(|host| self.cookie_read_domain(&host))
    }

    pub fn cookie_write_url(&self, text: &str) -> bool {
        self.cookie_url_guarded(text, &self.credential)
    }

    pub fn cookie_read_url(&self, text: &str) -> bool {
        self.cookie_url_guarded(text, &self.credential_unopened)
    }

    fn cookie_url_guarded(&self, text: &str, credential: &[String]) -> bool {
        let Some(url) = self.unwrap(parse(text)) else {
            return true;
        };
        let host = host_of(&url);
        if host.is_empty() || self.url(text) {
            return true;
        }
        if !matches!(url.host(), Some(url::Host::Domain(_))) {
            return self.protected_cookie_domain(&host) || covers(credential, &bare_cookie_domain(&host));
        }
        let labels: Vec<&str> = host.split('.').collect();
        (0..labels.len()).any(|at| {
            let suffix = labels[at..].join(".");
            canonical_cookie_domain(&suffix).is_none_or(|name| self.protected_cookie_domain(&name))
                || at + 1 < labels.len() && covers(credential, &bare_cookie_domain(&suffix))
        })
    }

    pub fn storage_key(&self, key: &str) -> bool {
        let mut parts = key.split('^');
        let first = parts.next().unwrap_or("");
        if self.url_read_only(first) || self.credential_storage_key(key) {
            return true;
        }
        parts
            .filter_map(|part| part.strip_prefix('0'))
            .any(|site| self.url_read_only(site))
    }

    pub fn pattern(&self, pattern: &str) -> bool {
        let lowered = pattern.to_ascii_lowercase();
        if self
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
        if pattern_hosts(&lowered)
            .iter()
            .any(|host| names.iter().any(|name| host_reaches(host, name)))
        {
            return true;
        }
        let literal: String = pattern
            .chars()
            .take_while(|ch| !matches!(ch, '*' | '?' | '{' | '}' | '[' | ']' | '\\'))
            .collect();
        literal.contains("://") && self.url_read_only(&literal)
    }

    pub(crate) fn inheriting(&self, text: &str) -> bool {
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

    pub(crate) fn peel(&self, text: &str) -> Option<Url> {
        self.unwrap(parse(text))
    }

    fn unwrap(&self, mut url: Option<Url>) -> Option<Url> {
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

fn pattern_hosts(pattern: &str) -> Vec<String> {
    if let Some(index) = pattern.find("://") {
        let scheme = &pattern[..index];
        if !scheme.is_empty()
            && scheme.chars().all(|ch| {
                ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.' | '*' | '{' | '}' | ',')
            })
        {
            let rest = &pattern[index + 3..];
            let end = rest.find(['/', '#', '?']).unwrap_or(rest.len());
            return authority_host(&rest[..end]).into_iter().collect();
        }
    }
    let end = pattern.find(['#', '?']).unwrap_or(pattern.len());
    pattern[..end]
        .split('/')
        .filter_map(authority_host)
        .filter(|host| host.contains('.'))
        .collect()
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

fn credential_host_of(url: &Url) -> String {
    url.host_str().unwrap_or("").to_ascii_lowercase().trim_end_matches('.').to_string()
}

fn origin_of(url: &Url) -> Option<String> {
    url.host_str().filter(|host| !host.is_empty())?;
    let host = host_of(url);
    Some(match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}

fn under(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}

fn bare_cookie_domain(domain: &str) -> String {
    let domain = domain.to_ascii_lowercase();
    domain.strip_prefix('.').unwrap_or(&domain).trim_end_matches('.').to_string()
}

fn covers(hosts: &[String], domain: &str) -> bool {
    !domain.is_empty() && hosts.iter().any(|host| under(host, domain))
}

#[cfg(test)]
mod tests {
    use super::{Opener, Protected};
    use slicc_browsers::protected::{
        vectors, OPENER_PROTECTED, OPENER_UNKNOWN, OPENER_UNPROTECTED,
    };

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
            assert!(!guard.storage_key(text));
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
        assert!(!guard.url("https://exa%20mple.example/"));
        assert_eq!(guard.refusal_for_url("https://exa%20mple.example/"), guard.refusal());
        for url in ["http://xn--1ug.sliccy.ai/", "http://xn--a.sliccy.ai/"] {
            let guard = Protected::default();
            assert!(guard.url(url));
            assert!(guard.unparseable(url));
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
        assert!(!Protected::with_rules(rules, &[]).url("about:settings"));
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
        for vector in vectors().targets {
            let opener = match vector.opener.as_deref() {
                None => Opener::None,
                Some(OPENER_PROTECTED) => Opener::Protected,
                Some(OPENER_UNPROTECTED) => Opener::Unprotected,
                Some(OPENER_UNKNOWN) => Opener::Unknown,
                Some(other) => panic!("unknown opener {other}"),
            };
            assert_eq!(
                guard.target_type(vector.kind.as_deref().unwrap_or(""))
                    || guard.target_with_document(&vector.url, vector.previous, opener, vector.document_url.as_deref(), vector.unreachable_url.as_deref(), vector.navigating, vector.context_origin.as_deref()),
                vector.protected,
                "{vector:?}"
            );
        }
    }

    #[test]
    fn every_kept_vector_matches_slicc_browsers() {
        let guard = guard();
        let all = vectors().kept;
        assert_eq!(all.len(), 33);
        for vector in all {
            assert_eq!(guard.kept_origin(&vector.url), vector.kept, "{vector:?}");
        }
    }

    #[test]
    fn every_kept_target_vector_matches_slicc_browsers() {
        let guard = guard();
        let all = vectors().kept_targets;
        assert_eq!(all.len(), 21);
        for vector in all {
            assert_eq!(guard.kept_target(&vector.url, vector.context_origin.as_deref()), vector.kept, "{vector:?}");
        }
    }

    #[test]
    fn kept_target_holds_for_every_inheriting_url_with_the_exact_context_origin() {
        let guard = guard();
        for url in ["about:blank", "about:srcdoc", ""] {
            assert!(guard.kept_target(url, Some("https://lease-pilot.sliccy.ai")), "{url:?}");
            assert!(!guard.kept_target(url, None), "{url:?}");
            assert!(!guard.kept_target(url, Some("https://seven.sliccy.ai")), "{url:?}");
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
        let rules = slicc_browsers::catalog().protected_origins;
        assert_eq!(rules.kept_origins, vec!["https://lease-pilot.sliccy.ai".to_string()]);
        let pilot: Vec<String> = vectors().kept.into_iter().filter(|vector| vector.kept).map(|vector| vector.url).collect();
        assert!(!pilot.is_empty());
        let listed = Protected::with_rules(rules.clone(), &[]);
        let mut cleared = rules.clone();
        cleared.kept_origins.clear();
        let cleared = Protected::with_rules(cleared, &[]);
        for url in &pilot {
            assert!(listed.kept_origin(url), "{url}");
            assert!(!cleared.kept_origin(url), "{url}");
            assert!(!cleared.kept_target(url, None), "{url}");
        }
        assert!(listed.kept_target("about:blank", Some("https://lease-pilot.sliccy.ai")));
        assert!(!cleared.kept_target("about:blank", Some("https://lease-pilot.sliccy.ai")));
        let mut invalid = rules.clone();
        invalid.kept_origins = vec![
            "http://lease-pilot.sliccy.ai".into(),
            "https://lease-pilot.sliccy.ai:8443".into(),
            "wss://lease-pilot.sliccy.ai".into(),
            "not an origin".into(),
            "".into(),
            "https://".into(),
        ];
        let invalid = Protected::with_rules(invalid, &[]);
        for url in ["https://lease-pilot.sliccy.ai/", "http://lease-pilot.sliccy.ai/", "https://lease-pilot.sliccy.ai:8443/", "wss://lease-pilot.sliccy.ai/"] {
            assert!(!invalid.kept_origin(url), "{url}");
        }
        for origin in ["https://lease-pilot.sliccy.ai", "http://lease-pilot.sliccy.ai", "https://lease-pilot.sliccy.ai:8443", "not an origin", ""] {
            assert!(!invalid.kept_target("about:blank", Some(origin)), "{origin}");
        }
        let mut written = rules.clone();
        written.kept_origins = vec!["HTTPS://Lease-Pilot.SLICCY.AI./".into(), "https://vault.sliccy.ai:443".into()];
        let written = Protected::with_rules(written, &[]);
        assert!(written.kept_origin("https://lease-pilot.sliccy.ai/"));
        assert!(written.kept_origin("https://vault.sliccy.ai/x"));
        assert!(written.kept_target("about:blank", Some("https://lease-pilot.sliccy.ai")));
        assert!(written.kept_target("about:srcdoc", Some("https://vault.sliccy.ai")));
    }

    #[test]
    fn a_listed_origin_outside_the_protected_rules_is_not_kept() {
        let mut rules = slicc_browsers::catalog().protected_origins;
        rules.kept_origins = vec!["https://kept.example.test".into(), "https://lease-pilot.sliccy.ai".into()];
        let guard = Protected::with_rules(rules, &[]);
        assert!(!guard.url("https://kept.example.test/"));
        assert!(!guard.kept_origin("https://kept.example.test/"));
        assert!(!guard.kept_target("https://kept.example.test/", None));
        assert!(!guard.kept_target("about:blank", Some("https://kept.example.test")));
        assert!(guard.kept_origin("https://lease-pilot.sliccy.ai/"));
        assert!(guard.kept_target("about:blank", Some("https://lease-pilot.sliccy.ai")));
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
            assert_eq!(guard.protected_cookie_domain(&vector.domain), vector.protected, "{vector:?}");
            assert_eq!(guard.cookie_read_domain(&vector.domain), vector.protected, "{vector:?}");
            assert_eq!(guard.cookie_write_domain(&vector.domain), vector.protected, "{vector:?}");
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
    fn catalog_credential_origins_are_the_two_ims_hosts() {
        let catalog = &slicc_browsers::catalog().credential_origins;
        let floor: Vec<String> = super::CREDENTIAL_ORIGIN_FLOOR
            .iter()
            .map(|origin| (*origin).to_string())
            .collect();
        assert_eq!(catalog.origins, floor, "1.27.1 catalog list must equal the IMS floor today");
        assert_eq!(catalog.refusal, "slicc: refused: this origin holds sign-in credentials");
        let rules = super::credential_rules();
        assert_eq!(rules.refusal, catalog.refusal);
        assert_eq!(rules.origins, floor);
        for origin in super::CREDENTIAL_ORIGIN_FLOOR {
            assert!(
                rules.origins.iter().any(|entry| entry == origin),
                "union lost floor host {origin}"
            );
        }
        let guard = Protected::default();
        assert_eq!(guard.credential_refusal(), catalog.refusal.as_str());
        for origin in &rules.origins {
            assert!(guard.credential_url(origin), "{origin}");
        }
        assert!(!guard.credential_url("https://third.example.test/"));
    }

    #[test]
    fn credential_origin_union_keeps_the_floor_when_catalog_adds_or_drops_hosts() {
        let with_extra = super::effective_credential_origins(&slicc_browsers::CredentialOrigins {
            origins: vec![
                "https://ims-na1.adobelogin.com".into(),
                "https://extra.idp.test".into(),
            ],
            refusal: "slicc: refused: catalog text".into(),
        });
        assert_eq!(
            with_extra.origins,
            vec![
                "https://ims-na1.adobelogin.com".to_string(),
                "https://ims-na1-stg1.adobelogin.com".to_string(),
                "https://extra.idp.test".to_string(),
            ]
        );
        assert_eq!(with_extra.refusal, "slicc: refused: catalog text");
        let empty = super::effective_credential_origins(&slicc_browsers::CredentialOrigins {
            origins: vec![],
            refusal: "slicc: refused: empty catalog".into(),
        });
        assert_eq!(
            empty.origins,
            super::CREDENTIAL_ORIGIN_FLOOR
                .iter()
                .map(|origin| (*origin).to_string())
                .collect::<Vec<_>>()
        );
        assert_eq!(empty.refusal, "slicc: refused: empty catalog");
    }

    #[test]
    fn credential_origins_follow_the_catalog_rule_exactly() {
        let guard = Protected::default();
        for url in [
            "https://ims-na1.adobelogin.com",
            "https://ims-na1.adobelogin.com/ims/authorize?x=1#f",
            "http://ims-na1.adobelogin.com:8443/",
            "https://IMS-NA1.ADOBELOGIN.COM./",
            "https://ims-na1.adobelogin.com../",
            "https://ims-na1.adobelogin.com.../",
            "https://ims-na1-stg1.adobelogin.com/",
            "blob:https://ims-na1.adobelogin.com/id",
        ] {
            assert!(guard.credential_url(url), "{url}");
            assert!(guard.credential_storage_key(&format!("{url}^31")), "{url}");
            assert!(guard.storage_key(url), "{url}");
        }
        for origin in [
            "https://ims-na1.adobelogin.com../",
            "https://ims-na1.adobelogin.com.../",
        ] {
            assert!(guard.credential_url(origin), "{origin}");
            assert!(guard.credential_site(origin), "{origin}");
            assert!(guard.credential_storage_key(origin), "{origin}");
            assert!(guard.credential_storage_key(&format!("https://widget.example.test/^0{origin}")), "{origin}");
            assert!(guard.credential_site(&origin.replace("https://ims-na1.adobelogin.com", "https://adobelogin.com")), "{origin}");
        }
        for url in [
            "https://x.ims-na1.adobelogin.com/",
            "https://adobelogin.com/",
            "https://evil-adobelogin.com/",
            "https://adobelogin.com.evil.test/",
            "https://example.test/",
            "https://www.adobe.com/",
            "https://auth.services.adobe.com/",
            "https://adobeid-na1.services.adobe.com/",
            "https://notadobe.com/",
            "wss://ims-na1.adobelogin.com/",
            "ftp://ims-na1.adobelogin.com/",
            "not a url",
        ] {
            assert!(!guard.credential_url(url), "{url}");
            assert!(!guard.credential_storage_key(url), "{url}");
            assert!(!guard.storage_key(url), "{url}");
        }
        assert!(guard.storage_key("https://example.test/^0https://adobelogin.com"));
        assert!(guard.credential_storage_key("https://widget.example.test/^0https://ims-na1.adobelogin.com^31"));
        assert!(!guard.credential_storage_key("https://example.test/^0https://adobe.com"));
        assert!(!guard.credential_storage_key("https://example.test/^0https://evil-adobelogin.com"));
        assert!(!guard.storage_key("https://example.test/^0https://adobe.com"));
        for domain in [".adobelogin.com", "adobelogin.com", "ims-na1.adobelogin.com", ".ims-na1.adobelogin.com", "IMS-NA1-STG1.ADOBELOGIN.COM."] {
            assert!(guard.credential_cookie_domain(domain), "{domain}");
            assert!(guard.cookie_write_domain(domain) && guard.cookie_write_scope(domain), "{domain}");
            assert!(!guard.credential_read_cookie_domain(domain) && !guard.cookie_read_domain(domain) && !guard.cookie_read_scope(domain), "{domain}");
        }
        for domain in ["x.ims-na1.adobelogin.com", "evil-adobelogin.com", "adobelogin.com.evil.test", "example.test", ".adobe.com", "adobe.com", "auth.services.adobe.com", ".adobeid-na1.services.adobe.com", "www.adobe.com", "notadobe.com", "", "."] {
            assert!(!guard.credential_cookie_domain(domain), "{domain}");
            assert!(!guard.cookie_write_domain(domain) && !guard.cookie_read_domain(domain), "{domain}");
        }
        assert!(guard.credential_site("https://adobelogin.com"));
        assert!(guard.credential_site("https://ims-na1.adobelogin.com"));
        assert!(!guard.credential_site("https://adobe.com"));
        assert!(!guard.credential_site("https://example.test"));
        assert!(!guard.credential_site("https://evil-adobelogin.com"));
        for url in ["https://auth.adobelogin.com/", "https://x.ims-na1.adobelogin.com/", "https://ims-na1.adobelogin.com/", "https://adobelogin.com/"] {
            assert!(guard.credential_cookie_url(url) && guard.cookie_write_url(url), "{url}");
            assert!(!guard.credential_read_cookie_url(url) && !guard.cookie_read_url(url), "{url}");
        }
        for url in ["https://example.com/", "https://shop.example.test/", "https://evil-adobelogin.com/", "https://adobelogin.com.evil.test/", "https://www.adobe.com/", "https://auth.services.adobe.com/", "https://127.0.0.1/"] {
            assert!(!guard.credential_cookie_url(url), "{url}");
            assert!(!guard.cookie_write_url(url) && !guard.cookie_read_url(url), "{url}");
        }
        assert!(guard.cookie_write_scope("com") && !guard.cookie_read_scope("com"));
        assert!(guard.cookie_write_scope("ai") && guard.cookie_read_scope("ai"));
        assert!(!guard.cookie_write_url("https://www.example.com/") && !guard.cookie_read_url("https://www.example.com/"));
        for url in ["https://ims-na1.adobelogin.com/ims/authorize", "https://ims-na1-stg1.adobelogin.com/", "https://auth.services.adobe.com/", "https://adobeid-na1.services.adobe.com/"] {
            assert!(!guard.url(url) && !guard.url_read_only(url) && !guard.unparseable(url), "{url}");
            assert!(!guard.target(url, false, Opener::None), "{url}");
            assert!(!guard.pattern(&format!("{url}*")), "{url}");
        }
        assert!(!guard.redaction_host("ims-na1.adobelogin.com") && !guard.redaction_host("auth.services.adobe.com"));
        let custom = Protected::default().with_credential_origins(&["https://idp.example.test"], "custom refusal");
        assert_eq!(custom.credential_refusal(), "custom refusal");
        assert!(custom.credential_url("https://idp.example.test/"));
        assert!(!custom.credential_url("https://ims-na1.adobelogin.com/"));
    }

    #[test]
    fn opening_set_is_the_signin_list_minus_protected_overlap_and_unparseable_hosts() {
        let listing = [
            "https://ims-na1.adobelogin.com", "https://ims-na1-stg1.adobelogin.com", "https://seven.sliccy.ai", "https://vault.sliccy.ai",
            "https://bios.sliccy.ai", "https://x.seven.sliccy.ai", "https://sliccy.ai", "https://ai", "https://localhost", "https://127.0.0.1",
            "https://bad_host.unlisted.test", "not a url",
        ];
        for guard in [Protected::new(&["https://localhost"]).with_credential_origins(&listing, "r"), Protected::with_rules(slicc_browsers::catalog().protected_origins, &["https://localhost"]).with_credential_origins(&listing, "r")] {
            let opened: Vec<&String> = guard.credential.iter().filter(|host| !guard.credential_unopened.contains(host)).collect();
            assert_eq!(opened, ["ims-na1.adobelogin.com", "ims-na1-stg1.adobelogin.com", "127.0.0.1"]);
            assert_eq!(guard.credential.len(), 11);
            for host in &guard.credential {
                assert!(guard.credential_url(&format!("https://{host}/")), "{host}");
            }
            for host in ["seven.sliccy.ai", "vault.sliccy.ai", "bios.sliccy.ai", "x.seven.sliccy.ai", "sliccy.ai", "ai", "localhost", "bad_host.unlisted.test"] {
                assert!(guard.credential_unopened.iter().any(|item| item == host), "{host}");
                assert!(guard.credential_read_url(&format!("https://{host}/")), "{host}");
                assert!(guard.cookie_read_scope(host) && guard.cookie_write_scope(host), "{host}");
            }
            assert!(guard.cookie_read_scope("unlisted.test") && guard.cookie_read_scope(".unlisted.test"));
            assert!(!guard.cookie_read_scope("other.unlisted.test"));
            for domain in [".adobelogin.com", "ims-na1.adobelogin.com", "ims-na1-stg1.adobelogin.com"] {
                assert!(!guard.cookie_read_scope(domain) && guard.cookie_write_scope(domain), "{domain}");
            }
        }
        let catalog = Protected::default();
        let opened: Vec<&String> = catalog.credential.iter().filter(|host| !catalog.credential_unopened.contains(host)).collect();
        assert_eq!(opened, catalog.credential.iter().collect::<Vec<_>>());
        assert!(!catalog.credential.is_empty());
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
            "https://sliccy.ai/",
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
        ] {
            assert!(!guard.pattern(pattern), "{pattern}");
        }
        assert_eq!(
            guard.refusal(),
            "slicc: refused: target is on seven's origin"
        );
    }
}
