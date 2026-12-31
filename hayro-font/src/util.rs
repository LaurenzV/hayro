use rustc_hash::FxHashMap;
use siphasher::sip128::{Hasher128, SipHasher13};
use std::cell::RefCell;
use std::hash::Hash;

pub(crate) fn hash128<T: Hash + ?Sized>(value: &T) -> u128 {
    let mut state = SipHasher13::new();
    value.hash(&mut state);
    state.finish128().as_u128()
}

pub(crate) struct Memo<K, V>(RefCell<FxHashMap<K, Option<V>>>);

impl<K: Hash + Eq, V: Clone> Memo<K, V> {
    // `f` runs outside the borrow, since loading a font can recurse into the same cache.
    pub(crate) fn get_or_insert_with(&self, key: K, f: impl FnOnce() -> Option<V>) -> Option<V> {
        if let Some(value) = self.0.borrow().get(&key) {
            return value.clone();
        }

        let value = f();
        self.0.borrow_mut().insert(key, value.clone());

        value
    }
}

impl<K, V> Default for Memo<K, V> {
    fn default() -> Self {
        Self(RefCell::new(FxHashMap::default()))
    }
}
