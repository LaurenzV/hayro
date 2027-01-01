#[cfg(feature = "std")]
pub(crate) use std::collections::HashMap;

#[cfg(not(feature = "std"))]
pub(crate) use alloc::collections::BTreeMap as HashMap;

#[cfg(feature = "std")]
pub(crate) use rustc_hash::{FxHashMap, FxHashSet};

#[cfg(not(feature = "std"))]
pub(crate) use alloc::collections::BTreeMap as FxHashMap;

#[cfg(not(feature = "std"))]
pub(crate) use alloc::collections::BTreeSet as FxHashSet;

// Keep in sync with the implementation in `page`.
#[cfg(feature = "std")]
pub(crate) use std::sync::Arc;

#[cfg(not(feature = "std"))]
pub(crate) use alloc::rc::Rc as Arc;

#[cfg(feature = "std")]
pub(crate) use std::sync::OnceLock;

#[cfg(not(feature = "std"))]
pub(crate) use core::cell::OnceCell as OnceLock;

#[cfg(feature = "std")]
#[derive(Debug, Default)]
pub(crate) struct Counter(core::sync::atomic::AtomicUsize);

#[cfg(not(feature = "std"))]
#[derive(Debug, Default)]
pub(crate) struct Counter(core::cell::Cell<usize>);

impl Counter {
    #[cfg(feature = "std")]
    pub(crate) fn get(&self) -> usize {
        self.0.load(core::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(not(feature = "std"))]
    pub(crate) fn get(&self) -> usize {
        self.0.get()
    }

    #[cfg(feature = "std")]
    pub(crate) fn add(&self, value: usize) {
        self.0
            .fetch_add(value, core::sync::atomic::Ordering::Relaxed);
    }

    #[cfg(not(feature = "std"))]
    pub(crate) fn add(&self, value: usize) {
        self.0.set(self.0.get() + value);
    }
}
