use crate::args::Invocation;
use crate::route::Glob;
use serde_json::Value;
use std::cell::OnceCell;
use std::collections::BTreeSet;
use url::{Origin, Url};

const INVALID: &str = "HAR filters accept only a URL glob, not arbitrary JavaScript; use --url-filter '**/api/**' (record: --filter)\n";

enum Pattern {
    Origin(Origin),
    Glob(Glob),
}

fn bare_origin(pattern: &str) -> Option<Origin> {
    let (scheme, authority) = pattern.split_once("://")?;
    if authority.is_empty()
        || authority.contains(['/', '?', '#', '@', '*', '{', '}', '\\'])
        || pattern.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let url = Url::parse(pattern).ok()?;
    if !scheme.eq_ignore_ascii_case(url.scheme()) || !url.has_host() {
        return None;
    }
    match url.origin() {
        origin @ Origin::Tuple(..) => Some(origin),
        _ => None,
    }
}

impl Pattern {
    fn parse(pattern: &str) -> Result<Self, &'static str> {
        if pattern.is_empty()
            || pattern.contains("=>")
            || pattern.contains("function")
            || pattern.contains(';')
        {
            return Err(INVALID);
        }
        let glob = Glob::parse(pattern).map_err(|_| INVALID)?;
        Ok(bare_origin(pattern).map_or(Self::Glob(glob), Self::Origin))
    }
}

#[derive(Default)]
pub(super) struct FilterSet {
    includes: Vec<Pattern>,
    excludes: Vec<Pattern>,
    headers: BTreeSet<String>,
}

impl FilterSet {
    pub(super) fn parse(invocation: &Invocation) -> Result<Self, &'static str> {
        let mut set = Self::default();
        for name in ["filter", "url-filter"] {
            for raw in invocation.repeated(name) {
                if raw.len() > 1024 || set.includes.len() + set.excludes.len() >= 64 {
                    return Err(
                        "HAR filters accept at most 64 URL patterns of at most 1,024 bytes each\n",
                    );
                }
                if let Some(pattern) = raw.strip_prefix('!').filter(|_| name == "filter") {
                    set.excludes.push(Pattern::parse(pattern)?);
                } else {
                    set.includes.push(Pattern::parse(raw)?);
                }
            }
        }
        for (i, name) in invocation.repeated("filter-header").into_iter().enumerate() {
            if i >= 64 || name.len() > 256 {
                return Err(
                    "HAR filters accept at most 64 header names of at most 256 bytes each\n",
                );
            }
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
            {
                return Err("har-start: --filter-header requires an HTTP token\n");
            }
            set.headers.insert(name.to_ascii_lowercase());
        }
        Ok(set)
    }

    pub(super) fn matches(&self, url: &str) -> bool {
        let origin = OnceCell::new();
        let matches = |pattern: &Pattern| match pattern {
            Pattern::Origin(wanted) => {
                origin
                    .get_or_init(|| Url::parse(url).ok().map(|u| u.origin()))
                    .as_ref()
                    == Some(wanted)
            }
            Pattern::Glob(glob) => glob.matches(url),
        };
        !self.excludes.iter().any(matches)
            && (self.includes.is_empty() || self.includes.iter().any(matches))
    }

    pub(super) fn remove_headers(&self, mut entry: Value) -> Value {
        if !self.headers.is_empty() {
            for pointer in ["/request/headers", "/response/headers"] {
                if let Some(headers) = entry.pointer_mut(pointer).and_then(Value::as_array_mut) {
                    headers.retain(|pair| {
                        !self
                            .headers
                            .contains(&super::text(pair, "name").to_ascii_lowercase())
                    });
                }
            }
        }
        entry
    }
}
