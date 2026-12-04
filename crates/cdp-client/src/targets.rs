use crate::protected::{Opener, Protected};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::{btree_map, BTreeMap, BTreeSet};
use std::rc::Rc;

fn id_of(info: &Value) -> Option<&str> {
    info.get("targetId").and_then(Value::as_str)
}

fn iframe(info: &Value) -> bool {
    info.get("type").and_then(Value::as_str) == Some("iframe")
}

#[derive(Clone, Copy)]
pub(super) struct Verdicts {
    pub(super) protected: bool,
    pub(super) inheriting: bool,
    pub(super) unparseable: bool,
}

impl Verdicts {
    fn of(guard: &Protected, url: &str) -> Self {
        Self {
            protected: guard.url(url),
            inheriting: guard.inheriting(url),
            unparseable: guard.unparseable(url),
        }
    }

    pub(super) fn target(&self, previous: bool, opener: Opener) -> bool {
        Protected::target_judged(self.inheriting, || self.protected, previous, opener)
    }
}

struct AbsenceCheck {
    page: String,
    target: String,
    confirmed: Rc<Cell<bool>>,
}

#[derive(Default)]
struct Revision { info: u64, action: u64, location: u64 }

#[derive(Default)]
pub(super) struct Targets {
    infos: BTreeMap<String, Value>,
    absence_checks: BTreeMap<String, AbsenceCheck>,
    changed: BTreeSet<String>,
    lifetimes: BTreeMap<String, u64>,
    next_lifetime: u64,
    revisions: BTreeMap<String, Revision>,
    verdicts: RefCell<BTreeMap<String, (String, Verdicts)>>,
}

impl Targets {
    pub(super) fn get(&self, key: &str) -> Option<&Value> {
        self.infos.get(key)
    }

    #[cfg(test)]
    pub(super) fn values(&self) -> btree_map::Values<'_, String, Value> {
        self.infos.values()
    }

    pub(super) fn check_absence(&mut self, id: &str, target: &str, page: &str) -> Rc<Cell<bool>> {
        let new = || AbsenceCheck { page:page.into(), target:target.into(), confirmed:Rc::default() };
        let check = self.absence_checks.entry(id.into()).or_insert_with(new);
        if check.page != page || check.target != target { *check = new(); }
        check.confirmed.clone()
    }

    pub(super) fn absent_from(&self, id: &str, page: &str) -> bool {
        let confirmed = |id: &str| self.absence_checks.get(id).filter(|check| check.page == page && check.confirmed.get());
        confirmed(id).is_some_and(|check| check.target == id || confirmed(&check.target).is_some())
    }

    pub(super) fn seen(&mut self, id: &str) {
        if let Some(check) = self.absence_checks.remove(id) {
            if check.target != id { self.absence_checks.remove(&check.target); }
        }
    }

    pub(super) fn insert(&mut self, key: String, info: Value) -> Option<Value> {
        self.seen(&key);
        if !self.lifetimes.contains_key(&key) {
            self.next_lifetime += 1;
            self.lifetimes.insert(key.clone(), self.next_lifetime);
        }
        let old = self.infos.get(&key);
        let identity_changed = old.is_none_or(|record| ["type", "parentFrameId", "openerId", "openerFrameId", "browserContextId"].iter().any(|k| record.get(k) != info.get(k)));
        let url_changed = old.is_none_or(|record| record.get("url") != info.get("url"));
        if identity_changed || url_changed || old.is_some_and(|record| record.get("title") != info.get("title")) {
            let revision = self.revisions.entry(key.clone()).or_default();
            revision.info += 1;
            if identity_changed { revision.action += 1; }
            if url_changed { revision.location += 1; }
        }
        self.changed.insert(key.clone());
        self.infos.insert(key, info)
    }

    pub(super) fn remove(&mut self, key: &str) -> Option<Value> {
        self.absence_checks.retain(|id, check| id != key && check.page != key && check.target != key);
        self.lifetimes.remove(key);
        self.revisions.remove(key);
        self.verdicts.get_mut().remove(key);
        let previous = self.infos.remove(key);
        if previous.is_some() {
            self.changed.insert(key.to_string());
        }
        previous
    }

    pub(super) fn revision(&self, key: &str) -> u64 { self.revisions.get(key).map_or(0, |r| r.info) }

    pub(super) fn note_action_boundary(&mut self, target: &str) {
        if let Some(revision) = self.revisions.get_mut(target) { revision.action += 1; }
    }

    pub(super) fn action_revision(&self, key: &str) -> u64 { self.revisions.get(key).map_or(0, |r| r.action) }

    pub(super) fn location_revision(&self, key: &str) -> u64 { self.revisions.get(key).map_or(0, |r| r.location) }

    pub(super) fn lifetime(&self, key: &str) -> Option<u64> {
        self.lifetimes.get(key).copied()
    }

    pub(super) fn verdicts(&self, info: &Value, guard: &Protected) -> Verdicts {
        let url = info.get("url").and_then(Value::as_str).unwrap_or("");
        let Some(id) = id_of(info).filter(|id| self.infos.contains_key(*id)) else {
            return Verdicts::of(guard, url);
        };
        if let Some((seen, verdicts)) = self.verdicts.borrow().get(id) {
            if seen == url {
                return *verdicts;
            }
        }
        let verdicts = Verdicts::of(guard, url);
        self.verdicts.borrow_mut().insert(id.to_string(), (url.to_string(), verdicts));
        verdicts
    }

    pub(super) fn forget_verdicts(&mut self) {
        self.verdicts.get_mut().clear();
    }

    pub(super) fn take_changed(&mut self) -> BTreeSet<String> {
        std::mem::take(&mut self.changed)
    }
}

impl std::ops::Index<&str> for Targets {
    type Output = Value;

    fn index(&self, key: &str) -> &Value {
        &self.infos[key]
    }
}

impl<'a> IntoIterator for &'a Targets {
    type Item = (&'a String, &'a Value);
    type IntoIter = btree_map::Iter<'a, String, Value>;

    fn into_iter(self) -> Self::IntoIter {
        self.infos.iter()
    }
}

#[derive(Default)]
pub(super) struct FrameOwners {
    owners: BTreeMap<String, String>,
    touched: BTreeSet<String>,
    bound: BTreeMap<String, String>,
}

impl FrameOwners {
    pub(super) fn get(&self, frame: &str) -> Option<&String> {
        self.owners.get(frame)
    }

    pub(super) fn frames_of<'a>(&'a self, owner: &'a str) -> impl Iterator<Item = &'a String> + 'a {
        self.owners.iter().filter(move |(_, have)| have.as_str() == owner).map(|(frame, _)| frame)
    }

    pub(super) fn insert(&mut self, frame: String, owner: String) -> Option<String> {
        self.touched.insert(frame.clone());
        self.owners.insert(frame, owner)
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&String, &mut String) -> bool) {
        let touched = &mut self.touched;
        self.owners.retain(|frame, owner| {
            let kept = keep(frame, owner);
            if !kept {
                touched.insert(frame.clone());
            }
            kept
        });
    }

    pub(super) fn bind(&mut self, targets: &mut Targets, documents: BTreeMap<String, String>) {
        let mut frames = targets.take_changed();
        frames.append(&mut self.touched);
        frames.extend(self.bound.values().cloned());
        let mut writers: BTreeMap<&str, &str> = BTreeMap::new();
        for (target, frame) in &documents {
            frames.insert(frame.clone());
            let best = writers.entry(frame.as_str()).or_insert(target.as_str());
            if *best < target.as_str() {
                *best = target.as_str();
            }
        }
        for frame in &frames {
            if frame.is_empty() {
                continue;
            }
            let own = targets.get(frame).is_some_and(iframe).then_some(frame.as_str());
            let Some(owner) = writers.get(frame.as_str()).copied().or(own) else {
                continue;
            };
            if self.owners.get(frame).map(String::as_str) != Some(owner) {
                self.owners.insert(frame.clone(), owner.to_string());
            }
        }
        self.bound = documents;
    }
}

#[cfg(test)]
mod tests {
    use super::Targets;

    #[test]
    fn a_new_frame_or_target_observation_invalidates_even_an_in_flight_absence_check() {
        for seen in ["IFRAME", "FRAME"] {
            let mut targets = Targets::default();
            let target = targets.check_absence("IFRAME", "IFRAME", "PAGE");
            let alias = targets.check_absence("FRAME", "IFRAME", "PAGE");
            alias.set(true);
            assert!(!targets.absent_from("FRAME", "PAGE"));
            target.set(true);
            assert!(targets.absent_from("FRAME", "PAGE"));
            assert!(!targets.absent_from("FRAME", "OTHER"));
            targets.seen(seen);
            target.set(true);
            alias.set(true);
            assert!(!targets.absent_from("FRAME", "PAGE"));
            assert!(!targets.absent_from("IFRAME", "PAGE"));
        }
    }
}

impl<'a> IntoIterator for &'a FrameOwners {
    type Item = (&'a String, &'a String);
    type IntoIter = btree_map::Iter<'a, String, String>;

    fn into_iter(self) -> Self::IntoIter {
        self.owners.iter()
    }
}
