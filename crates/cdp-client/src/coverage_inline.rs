use super::*;

const LIMIT: usize = 65_536;
type Document = (String, String);

#[derive(Default)]
pub(super) struct Watch {
    enabled: bool,
    sequence: u64,
    documents: BTreeMap<Document, String>,
    commits: BTreeMap<Document, Option<(u64, String)>>,
    scripts: BTreeSet<(Document, String)>,
}

#[derive(PartialEq)]
pub(super) struct Inline {
    observer: String,
    sequence: u64,
}

fn without_fragment(url: &str) -> &str {
    url.split_once('#').map_or(url, |(u, _)| u)
}

impl Watch {
    pub(super) fn enable(&mut self) {
        self.enabled = true;
    }

    pub(super) fn stop(&mut self) {
        self.enabled = false;
        self.documents.clear();
        self.commits.clear();
        self.scripts.clear();
    }

    pub(super) fn network(&mut self, method: &str, p: &Value) {
        if !self.enabled || method != "Network.requestWillBeSent" {
            return;
        }
        let kind = p["type"].as_str();
        if !matches!(kind, Some("Script" | "Document") | None) {
            return;
        }
        let (Some(frame), Some(loader), Some(url)) = (
            p["frameId"].as_str().filter(|s| frame_text_known(s)),
            p["loaderId"].as_str().filter(|s| frame_text_known(s)),
            p["request"]["url"].as_str().filter(|s| !s.is_empty()),
        ) else {
            self.stop();
            return;
        };
        let key = (frame.to_owned(), loader.to_owned());
        if kind == Some("Document") {
            if p["requestId"].as_str() == Some(loader) && !self.commits.contains_key(&key) {
                self.documents.insert(key, without_fragment(url).into());
            }
        } else {
            if let Some(redirect) = p.get("redirectResponse") {
                let Some(previous) = redirect["url"].as_str().filter(|s| !s.is_empty()) else {
                    self.stop();
                    return;
                };
                self.scripts
                    .insert((key.clone(), without_fragment(previous).into()));
            }
            self.scripts.insert((key, without_fragment(url).into()));
        }
        if self.documents.len() + self.commits.len() + self.scripts.len() > LIMIT {
            self.stop();
        }
    }

    pub(super) fn retire(&mut self, frame: &str, keep: Option<&str>) {
        let current = |(f, l): &Document| f != frame || Some(l.as_str()) == keep;
        self.documents.retain(|d, _| current(d));
        self.commits.retain(|d, _| current(d));
        self.scripts.retain(|(d, _)| current(d));
    }

    pub(super) fn commit(&mut self, frame: &Value) {
        if !self.enabled {
            return;
        }
        let (Some(id), Some(loader), Some(url)) = (
            frame["id"].as_str(),
            frame["loaderId"].as_str(),
            frame["url"].as_str(),
        ) else {
            self.stop();
            return;
        };
        let key = (id.to_owned(), loader.to_owned());
        let original = url;
        let url = without_fragment(original);
        if let Some(previous) = self.commits.get_mut(&key) {
            if previous
                .as_ref()
                .is_some_and(|(_, u)| without_fragment(u) != url)
            {
                *previous = None;
            }
            return;
        }
        if self.commits.len() >= LIMIT {
            self.stop();
            return;
        }
        self.commits.insert(key.clone(), None);
        if self.documents.remove(&key).as_deref() != Some(url)
            || url.is_empty()
            || frame.get("unreachableUrl").is_some_and(|u| u != "")
        {
            return;
        }
        let Some(next) = self.sequence.checked_add(1) else {
            self.stop();
            return;
        };
        self.sequence = next;
        let original = if original.contains('#') {
            original.to_owned()
        } else {
            format!("{original}{}", frame["urlFragment"].as_str().unwrap_or(""))
        };
        self.commits.insert(key, Some((next, original)));
    }

    fn sample(&self, frame: &str, loader: &str) -> Option<(u64, &str, bool)> {
        let key = (frame.to_owned(), loader.to_owned());
        let (sequence, url) = self.commits.get(&key)?.as_ref()?;
        let matching = self.scripts.contains(&(key, without_fragment(url).into()));
        self.enabled.then_some((*sequence, url.as_str(), matching))
    }

    fn original(&self, frame: &str, loader: &str, resource: &str) -> Option<&(u64, String)> {
        let key = (frame.into(), loader.into());
        let commit = self.commits.get(&key)?.as_ref()?;
        (self.enabled
            && without_fragment(&commit.1) == resource
            && !self.scripts.contains(&(key, resource.into())))
        .then_some(commit)
    }
}

impl Cdp {
    pub(super) fn coverage_inline(
        &self,
        session: &str,
        frame: &str,
        loader: &str,
        url: &str,
    ) -> Option<Inline> {
        let observer = self.guards.get(&self.session_target(session)?)?;
        let traces = self.coverage_responses.get(observer)?;
        let commit = traces.inline.original(frame, loader, url)?;
        Some(Inline {
            observer: observer.clone(),
            sequence: commit.0,
        })
    }

    pub(super) fn coverage_watch(&self, session: &str, frame: &str, loader: &str) -> Option<(String, u64, String, bool)> {
        let observer = self.guards.get(&self.session_target(session)?)?;
        let (sequence, url, matching) = self.coverage_responses.get(observer)?.inline.sample(frame, loader)?;
        Some((observer.clone(), sequence, url.to_owned(), matching))
    }

    pub(super) fn coverage_commit_url(
        &self,
        session: &str,
        frame: &str,
        loader: &str,
        url: &str,
        inline: &Inline,
    ) -> Option<&str> {
        let observer = self.guards.get(&self.session_target(session)?)?;
        let commit = self
            .coverage_responses
            .get(observer)?
            .inline
            .original(frame, loader, url)?;
        (observer == &inline.observer && commit.0 == inline.sequence).then_some(&commit.1)
    }
}
