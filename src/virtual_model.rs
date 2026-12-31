//! Paged, LRU-cached [`gio::ListModel`] implementation backing
//! [`TableMode::LazyFlat`](crate::spec::TableMode::LazyFlat).
//!
//! [`VirtualListModel`] reports `total_items` upfront and loads pages of
//! `chunk_size` items on demand via a user-supplied `load_chunk(offset,
//! limit)` callback. At most `max_cached_chunks` pages are retained in memory;
//! the least-recently used page is evicted (dropping its `GObject`s) once the
//! cache overflows.

use gtk::{gio, glib, prelude::*};
use gtk::subclass::prelude::*;

use std::cell::{Cell, RefCell};

use crate::spec::LoadChunkFn;

mod imp {
    use super::*;

    pub struct VirtualListModel {
        pub item_type: Cell<glib::Type>,
        pub total_items: Cell<u32>,
        pub chunk_size: Cell<u32>,
        pub max_cached_chunks: Cell<usize>,
        pub load_chunk: RefCell<Option<Box<dyn Fn(u32, u32) -> Vec<glib::Object>>>>,
        /// Ordered from least-recently used (index `0`) to most-recently used (back).
        pub cache: RefCell<Vec<(u32, Vec<glib::Object>)>>,
    }

    impl Default for VirtualListModel {
        fn default() -> Self {
            Self {
                item_type: Cell::new(glib::Object::static_type()),
                total_items: Cell::new(0),
                chunk_size: Cell::new(1),
                max_cached_chunks: Cell::new(1),
                load_chunk: RefCell::new(None),
                cache: RefCell::new(Vec::new()),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for VirtualListModel {
        const NAME: &'static str = "TreeTableVirtualListModel";
        type Type = super::VirtualListModel;
        type Interfaces = (gio::ListModel,);
    }

    impl ObjectImpl for VirtualListModel {}

    impl ListModelImpl for VirtualListModel {
        fn item_type(&self) -> glib::Type {
            self.item_type.get()
        }

        fn n_items(&self) -> u32 {
            self.total_items.get()
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            let total = self.total_items.get();
            if position >= total {
                return None;
            }
            let chunk_size = self.chunk_size.get();
            let chunk_idx = position / chunk_size;
            let in_chunk = (position % chunk_size) as usize;

            // Cache hit: move the chunk to the back (MRU) and return the item.
            {
                let mut cache = self.cache.borrow_mut();
                if let Some(pos) = cache.iter().position(|(idx, _)| *idx == chunk_idx) {
                    let entry = cache.remove(pos);
                    let result = entry.1.get(in_chunk).cloned();
                    cache.push(entry);
                    return result;
                }
            }

            // Cache miss: compute the page bounds and invoke the loader outside
            // of any `cache` borrow so re-entrant `item()` calls cannot hit a
            // `BorrowMutError`.
            let offset = chunk_idx.saturating_mul(chunk_size);
            let limit = chunk_size.min(total - offset);
            let loaded = self
                .load_chunk
                .borrow()
                .as_ref()
                .map(|load| load(offset, limit))
                .unwrap_or_default();
            let result = loaded.get(in_chunk).cloned();

            let mut cache = self.cache.borrow_mut();
            cache.push((chunk_idx, loaded));
            if cache.len() > self.max_cached_chunks.get() {
                cache.remove(0);
            }
            result
        }
    }
}

glib::wrapper! {
    /// Paged [`gio::ListModel`] with an LRU chunk cache.
    ///
    /// See the module docs for the caching strategy. Construct via
    /// [`VirtualListModel::new`].
    pub struct VirtualListModel(ObjectSubclass<imp::VirtualListModel>)
        @implements gio::ListModel;
}

impl VirtualListModel {
    /// Create a virtual list model reporting `total_items` items, loading pages
    /// of `chunk_size` via `load_chunk` and retaining at most
    /// `max_cached_chunks` pages in memory.
    pub fn new<T: glib::object::IsA<glib::Object>>(
        total_items: u32,
        chunk_size: u32,
        max_cached_chunks: usize,
        load_chunk: LoadChunkFn<T>,
    ) -> Self {
        let model: Self = glib::Object::builder().build();
        let imp = model.imp();
        imp.item_type.set(T::static_type());
        imp.total_items.set(total_items);
        imp.chunk_size.set(chunk_size.max(1));
        imp.max_cached_chunks.set(max_cached_chunks.max(1));
        *imp.load_chunk.borrow_mut() = Some(Box::new(move |offset, limit| {
            load_chunk(offset, limit)
                .into_iter()
                .map(|item| item.upcast())
                .collect()
        }));
        model
    }

    /// Drop all cached chunks and notify listeners that the whole range changed.
    // Consumed by the `TreeTable` controls wired up in Stage 4.
    #[allow(dead_code)]
    pub fn invalidate_cache(&self) {
        self.imp().cache.borrow_mut().clear();
        let total = self.imp().total_items.get();
        if total > 0 {
            gio::prelude::ListModelExt::items_changed(self, 0, total, total);
        }
    }

    /// Update the reported total item count, dropping all cached chunks and
    /// notifying listeners of the change.
    // Consumed by the `TreeTable` controls wired up in Stage 4.
    #[allow(dead_code)]
    pub fn set_total_items(&self, new_total: u32) {
        self.imp().cache.borrow_mut().clear();
        let old_total = self.imp().total_items.replace(new_total);
        gio::prelude::ListModelExt::items_changed(self, 0, old_total, new_total);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn virtual_model_loads_pages_on_demand_and_evicts_lru() {
        let load_calls = Rc::new(Cell::new(0u32));
        let counter = Rc::clone(&load_calls);
        let model = VirtualListModel::new::<gio::Cancellable>(
            1_000,
            10,
            2,
            Box::new(move |offset, limit| {
                let _ = offset;
                counter.set(counter.get() + 1);
                (0..limit).map(|_| gio::Cancellable::new()).collect()
            }),
        );

        let item_at = |pos: u32| gio::prelude::ListModelExt::item(&model, pos);

        // First read of chunk 0 loads it once.
        assert!(item_at(0).is_some());
        assert_eq!(load_calls.get(), 1);

        // Same chunk, no reload.
        assert!(item_at(5).is_some());
        assert_eq!(load_calls.get(), 1);

        // New chunk 1.
        assert!(item_at(10).is_some());
        assert_eq!(load_calls.get(), 2);

        // New chunk 2 evicts the LRU chunk 0.
        assert!(item_at(20).is_some());
        assert_eq!(load_calls.get(), 3);

        // Chunk 0 was evicted, so reading it reloads.
        assert!(item_at(0).is_some());
        assert_eq!(load_calls.get(), 4);
    }
}
