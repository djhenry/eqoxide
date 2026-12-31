//! Requests for `charmodel/<key>` sets, and reloads of the models that a sync changed.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender};

/// The channels to the worker that syncs `charmodel/<key>` sets.
///
/// A renderer with no connected worker requests nothing.
#[derive(Default)]
pub struct ModelSync {
    request:   Option<Sender<String>>,
    changed:   Option<Receiver<String>>,
    requested: HashSet<&'static str>,
}

impl ModelSync {
    /// Sends requests on `request` and reads the keys of changed sets from `changed`.
    pub fn connect(&mut self, request: Sender<String>, changed: Receiver<String>) {
        self.request = Some(request);
        self.changed = Some(changed);
    }

    /// Requests the set of `key` once, for a playable race only.
    ///
    /// The other models ship in the `common` set.
    pub fn request(&mut self, key: &'static str) {
        if !key.starts_with("race_") || !self.requested.insert(key) { return; }
        if let Some(request) = &self.request {
            let _ = request.send(key.to_string());
        }
    }

    /// Removes the `models` and `tried` entries of every set reported as changed, so the next
    /// use loads the new file.
    pub fn drop_changed<T>(
        &mut self,
        models: &mut HashMap<(&'static str, u8), T>,
        tried: &mut HashSet<(&'static str, u8)>,
    ) {
        for key in self.changed.iter().flat_map(|changed| changed.try_iter()) {
            models.retain(|(loaded, _), _| *loaded != key);
            tried.retain(|(loaded, _)| *loaded != key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn connected() -> (ModelSync, Receiver<String>, Sender<String>) {
        let (request, requests) = channel();
        let (changed, changes) = channel();
        let mut sync = ModelSync::default();
        sync.connect(request, changes);
        (sync, requests, changed)
    }

    #[test]
    fn each_race_set_is_requested_once() {
        let (mut sync, requests, _changed) = connected();
        sync.request("race_hum");
        sync.request("race_hum");
        sync.request("skeleton");
        assert_eq!(requests.try_iter().collect::<Vec<_>>(), ["race_hum"]);
    }

    #[test]
    fn a_changed_set_drops_the_loaded_models_of_that_race() {
        let (mut sync, _requests, changed) = connected();
        let mut models = HashMap::from([(("race_hum", 0), ()), (("race_hum", 1), ()), (("race_elm", 0), ())]);
        let mut tried = HashSet::from([("race_hum", 0), ("race_elm", 0)]);
        changed.send("race_hum".to_string()).unwrap();
        sync.drop_changed(&mut models, &mut tried);
        assert_eq!(models.keys().collect::<Vec<_>>(), [&("race_elm", 0)]);
        assert_eq!(tried, HashSet::from([("race_elm", 0)]));
    }
}
