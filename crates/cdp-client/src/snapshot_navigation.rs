use super::*;

#[derive(Default)]
pub(super) struct SnapshotNavigation {
    page: String,
    root: String,
    documents: BTreeMap<String, (String, String)>,
    pending: BTreeSet<String>,
    moved: bool,
}

impl SnapshotNavigation {
    pub(super) fn observe(
        &mut self,
        page: &str,
        root: &str,
        frames: &BTreeMap<String, Vec<String>>,
    ) {
        if self.page != page {
            return;
        }
        if self.root != root {
            self.moved |= !self.root.is_empty();
            root.clone_into(&mut self.root);
        }
        self.documents.retain(|id, _| frames.contains_key(id));
        self.pending.retain(|id| frames.contains_key(id));
        for (id, frame) in frames {
            let document = self.documents.entry(id.clone()).or_default();
            for (previous, current) in [(&mut document.0, &frame[0]), (&mut document.1, &frame[1])]
            {
                if frame_text_known(current) && current != previous {
                    if frame_text_known(previous) {
                        self.moved = true;
                        self.pending.remove(id);
                    }
                    previous.clone_from(current);
                }
            }
        }
    }

    fn unsettled(&self) -> bool {
        self.moved || !self.pending.is_empty()
    }
}

impl Cdp {
    pub fn capture_snapshot<T>(
        &mut self,
        page: &str,
        mut capture: impl FnMut(&mut Self) -> Result<T, String>,
    ) -> Result<(T, bool), String> {
        const ATTEMPTS: usize = 3;
        self.snapshot_navigation = Some(SnapshotNavigation {
            page: page.into(),
            ..Default::default()
        });
        let mut completed = None;
        let mut attempt = capture(self);
        for _ in 1..ATTEMPTS {
            let watch = self.snapshot_navigation.as_mut().unwrap();
            if !watch.unsettled() {
                break;
            }
            if let Ok(value) = attempt {
                completed = Some(value);
            }
            watch.moved = false;
            attempt = capture(self);
        }
        let unsettled = self.snapshot_navigation.take().unwrap().unsettled();
        match attempt {
            Ok(value) => Ok((value, unsettled)),
            Err(error) => completed.map(|value| (value, true)).ok_or(error),
        }
    }

    pub(super) fn snapshot_navigation_started(&mut self, session: Option<&str>, params: &Value) {
        let Some(watch) = &self.snapshot_navigation else {
            return;
        };
        let Some(id) = params["frameId"]
            .as_str()
            .filter(|id| watch.documents.contains_key(*id))
        else {
            return;
        };
        let owner = session
            .and_then(|session| self.session_target(session))
            .and_then(|target| self.page_scope_owner(&target));
        if owner.as_ref() == Some(&watch.page) {
            let watch = self.snapshot_navigation.as_mut().unwrap();
            watch.pending.insert(id.into());
            watch.moved = true;
        }
    }
}
