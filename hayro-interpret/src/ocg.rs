use hayro_syntax::object::dict::keys::{
    AS, BASE_STATE, CATEGORY, D, EVENT, EXPORT, EXPORT_STATE, OCGS, OCPROPERTIES, OFF, ON, P,
    PRINT, PRINT_STATE, TYPE, USAGE, VIEW, VIEW_STATE,
};
use hayro_syntax::object::dict::names::{ALL_OFF, ALL_ON, ANY_OFF, ANY_ON, OCMD};
use hayro_syntax::object::{Array, Dict, Name, ObjectIdentifier};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct OcgConfig {
    inactive_ocgs: HashSet<ObjectIdentifier>,
}

impl OcgConfig {
    pub(crate) fn from_catalog(catalog: &Dict<'_>) -> Self {
        let Some(oc_properties) = catalog.get::<Dict<'_>>(OCPROPERTIES) else {
            return Self::default();
        };

        let Some(config) = oc_properties.get::<Dict<'_>>(D) else {
            return Self::default();
        };

        let mut inactive = HashSet::new();

        if config.get::<Name<'_>>(BASE_STATE).as_deref() == Some(OFF) {
            inactive.extend(ocg_refs(&oc_properties, OCGS));
        }

        for id in ocg_refs(&config, ON) {
            inactive.remove(&id);
        }

        inactive.extend(ocg_refs(&config, OFF));

        for (id, is_active) in usage_states(&config) {
            if is_active {
                inactive.remove(&id);
            } else {
                inactive.insert(id);
            }
        }

        Self {
            inactive_ocgs: inactive,
        }
    }
}

pub(crate) struct OcgState {
    config: Arc<OcgConfig>,
    visibility_stack: Vec<bool>,
}

impl OcgState {
    pub(crate) fn new(config: Arc<OcgConfig>) -> Self {
        Self {
            config,
            visibility_stack: Vec::new(),
        }
    }

    pub(crate) fn config(&self) -> &Arc<OcgConfig> {
        &self.config
    }

    pub(crate) fn begin_ocmd(&mut self, ocmd: &Dict<'_>) {
        let policy = ocmd
            .get::<Name<'_>>(P)
            .and_then(|n| OcmdPolicy::from_name(n.as_ref()))
            .unwrap_or(OcmdPolicy::AnyOn);

        let mut ocg_ids: Vec<ObjectIdentifier> = Vec::new();

        if let Some(arr) = ocmd.get::<Array<'_>>(OCGS) {
            for item in arr.raw_iter() {
                if let Some(ref_) = item.as_obj_ref() {
                    ocg_ids.push(ref_.into());
                }
            }
        } else if let Some(ref_) = ocmd.get_ref(OCGS) {
            ocg_ids.push(ref_.into());
        }

        let inactive = &self.config.inactive_ocgs;
        let is_active = if ocg_ids.is_empty() {
            true
        } else {
            match policy {
                OcmdPolicy::AllOn => ocg_ids.iter().all(|id| !inactive.contains(id)),
                OcmdPolicy::AnyOn => ocg_ids.iter().any(|id| !inactive.contains(id)),
                OcmdPolicy::AnyOff => ocg_ids.iter().any(|id| inactive.contains(id)),
                OcmdPolicy::AllOff => ocg_ids.iter().all(|id| inactive.contains(id)),
            }
        };

        let visible = self.is_visible() && is_active;
        self.visibility_stack.push(visible);
    }

    pub(crate) fn begin_ocg(&mut self, props: &Dict<'_>, ref_id: ObjectIdentifier) {
        match props.get::<Name<'_>>(TYPE).as_deref() {
            Some(OCMD) => self.begin_ocmd(props),
            _ => self.begin_single_oc(ref_id),
        }
    }

    pub(crate) fn begin_marked_content(&mut self) {
        let visible = self.is_visible();
        self.visibility_stack.push(visible);
    }

    pub(crate) fn end_marked_content(&mut self) {
        self.visibility_stack.pop();
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.visibility_stack.last().copied().unwrap_or(true)
    }

    fn begin_single_oc(&mut self, ocg_id: ObjectIdentifier) {
        let is_active = !self.config.inactive_ocgs.contains(&ocg_id);
        let visible = self.is_visible() && is_active;
        self.visibility_stack.push(visible);
    }
}

#[derive(Debug, PartialEq, Eq, Copy, Clone)]
enum OcmdPolicy {
    AllOn,
    AnyOn,
    AnyOff,
    AllOff,
}

impl OcmdPolicy {
    fn from_name(name: &[u8]) -> Option<Self> {
        match name {
            ALL_ON => Some(Self::AllOn),
            ANY_ON => Some(Self::AnyOn),
            ANY_OFF => Some(Self::AnyOff),
            ALL_OFF => Some(Self::AllOff),
            _ => None,
        }
    }
}

/// Return the states that viewers derive from what the groups are meant for.
///
/// The categories `Zoom`, `User` and `Language` depend on the viewer and are ignored.
fn usage_states(config: &Dict<'_>) -> HashMap<ObjectIdentifier, bool> {
    let mut states = HashMap::new();

    for application in config
        .get::<Array<'_>>(AS)
        .unwrap_or_default()
        .filter_iter::<Dict<'_>>()
        .filter(|application| application.get::<Name<'_>>(EVENT).as_deref() == Some(VIEW))
    {
        let categories = application.get::<Array<'_>>(CATEGORY).unwrap_or_default();
        let groups = application.get::<Array<'_>>(OCGS).unwrap_or_default();

        for group in groups.filter_iter::<Dict<'_>>() {
            let (Some(id), Some(usage)) = (group.obj_id(), group.get::<Dict<'_>>(USAGE)) else {
                continue;
            };

            for category in categories.filter_iter::<Name<'_>>() {
                let state_key = match category.as_ref() {
                    VIEW => VIEW_STATE,
                    PRINT => PRINT_STATE,
                    EXPORT => EXPORT_STATE,
                    _ => continue,
                };
                let state = usage
                    .get::<Dict<'_>>(category.as_ref())
                    .and_then(|entry| entry.get::<Name<'_>>(state_key));

                // A group is only on if all of its categories in all dictionaries are.
                if let Some(state) = state {
                    *states.entry(id).or_insert(true) &= state.as_ref() != OFF;
                }
            }
        }
    }

    states
}

fn ocg_refs(dict: &Dict<'_>, key: &[u8]) -> Vec<ObjectIdentifier> {
    let Some(array) = dict.get::<Array<'_>>(key) else {
        return Vec::new();
    };

    array
        .raw_iter()
        .filter_map(|item| item.as_obj_ref().map(ObjectIdentifier::from))
        .collect()
}
