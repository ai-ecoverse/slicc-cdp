use cdp_client::protected::{canonical_cookie_domain, Opener};
use slicc_browsers::ProtectedOrigins;
use url::Url;

#[derive(Clone, Debug)]
pub struct Protected {
    rules: ProtectedOrigins,
    extra: Vec<String>,
    extra_hosts: Vec<String>,
    kept: Vec<String>,
}

impl Protected {
    pub fn new(extra_origins: &[&str]) -> Self {
        let rules = slicc_browsers::catalog().protected_origins;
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
        };
        guard.kept = kept.into_iter().filter(|origin| guard.url(origin)).collect();
        guard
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

    pub fn unparseable(&self, text: &str) -> bool {
        !matches!(text, "" | "null" | "://") && self.unwrap(parse(text)).is_none()
    }

    pub fn url(&self, text: &str) -> bool {
        self.judge_url(text, false)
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

    pub fn extension_frame(&self, text: &str) -> bool {
        let Some(url) = parse(text) else { return false };
        self.rules.extension_frames.schemes.iter().any(|item| item == url.scheme())
            && origin_of(&url).is_none_or(|origin| !self.extra.contains(&origin))
    }

    pub fn target_type(&self, kind: &str) -> bool {
        self.rules.target_types.iter().any(|item| item == kind)
    }

    pub fn error_page_url(&self, document_url: &str) -> bool {
        self.rules.error_page.target == "previous"
            && !self.rules.error_page.url.is_empty()
            && document_url == self.rules.error_page.url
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

    pub fn cookie_domain(&self, domain: &str) -> bool {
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
        let mut parts = key.split('^');
        let first = parts.next().unwrap_or("");
        if self.url_read_only(first) {
            return true;
        }
        parts
            .filter_map(|part| part.strip_prefix('0'))
            .any(|site| self.url_read_only(site))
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

fn under(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}
