//! Search query normalization, Unicode-aware matching, highlight ranges, and
//! the shared transient search state used by [`crate::TreeTable`].
//!
//! [`SearchQuery`] normalizes a caller query once by trimming surrounding
//! whitespace and folding it for case-insensitive matching. An empty normalized
//! query is the inactive-search sentinel: [`matches()`] returns `false` and
//! [`highlight_ranges`] returns an empty vector.
//!
//! The crate-internal `SearchState` holds the non-GTK-specific transient state
//! for an active search: the registered cell binders, filters, watched models,
//! and the subtree-match cache. [`TableMode::LazyFlat`](crate::spec::TableMode::LazyFlat)
//! filters its virtual rows directly in [`crate::TreeTable`] by scanning the
//! paged items through the state's row matcher. [`TableMode::LazyTree`](crate::spec::TableMode::LazyTree)
//! traverses unexpanded children through the `search_children` callback the
//! caller supplies (see the crate-internal `LazyTreeHooks`); without one, only
//! root and currently loaded rows are matched.
//!
//! Matching is Unicode-aware. Case folding can expand a source character into
//! multiple lowercase characters (for example, `İ` or `ß`), so matching keeps a
//! map from folded byte offsets back to source byte offsets. The ranges
//! returned by [`highlight_ranges`] always refer to the original `text` and lie
//! on valid UTF-8 character boundaries.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gtk::{gio, glib, prelude::*};

/// One searchable column's extractor adapted to untyped `glib::Object` rows.
pub(crate) type SearchExtractor = Box<dyn Fn(&glib::Object) -> String + 'static>;
/// Tree-mode children callback operating on untyped `glib::Object` rows.
pub(crate) type ChildrenCallback = Rc<dyn Fn(&glib::Object) -> Option<gio::ListModel> + 'static>;
/// Refresh callback stored for a live bound cell.
pub(crate) type CellRefreshFn = Rc<dyn Fn(&gtk::ColumnViewCell, &SearchQuery) + 'static>;

/// Cached result of a subtree match.
struct CachedSubtree {
    object: glib::WeakRef<glib::Object>,
    result: bool,
}

/// Metadata for a registered cell in the search state.
struct RegisteredCell {
    key: usize,
    cell: glib::WeakRef<gtk::ColumnViewCell>,
    refresh: CellRefreshFn,
}

/// Normalized search query used by both filtering and label highlighting.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchQuery {
    normalized: String,
    folded: String,
}

impl SearchQuery {
    /// Normalizes `raw` by trimming surrounding whitespace and case-folding it
    /// for matching. Whitespace-only input produces the inactive empty query.
    pub fn new(raw: &str) -> Self {
        let normalized = raw.trim().to_owned();
        let folded = normalized.chars().flat_map(char::to_lowercase).collect();
        Self { normalized, folded }
    }

    /// Returns `true` when the query is empty and search is inactive.
    pub fn is_empty(&self) -> bool {
        self.normalized.is_empty()
    }

    /// Returns the normalized query text (trimmed, original case).
    pub fn as_str(&self) -> &str {
        &self.normalized
    }

    pub(crate) fn folded(&self) -> &str {
        &self.folded
    }
}

fn fold_with_map(text: &str) -> (String, Vec<FoldedChar>) {
    let mut folded = String::with_capacity(text.len());
    let mut map = Vec::with_capacity(text.chars().count());

    for (source_start, ch) in text.char_indices() {
        let source_end = source_start + ch.len_utf8();
        let folded_start = folded.len();
        for lower in ch.to_lowercase() {
            folded.push(lower);
        }
        let folded_end = folded.len();
        if folded_end > folded_start {
            map.push(FoldedChar {
                folded_start,
                folded_end,
                source_start,
                source_end,
            });
        }
    }

    (folded, map)
}

#[derive(Clone, Copy, Debug)]
struct FoldedChar {
    folded_start: usize,
    folded_end: usize,
    source_start: usize,
    source_end: usize,
}

/// Returns `true` when `text` contains `query` using case-insensitive
/// substring matching. An inactive (empty) query matches nothing.
pub fn matches(text: &str, query: &SearchQuery) -> bool {
    if query.is_empty() || text.is_empty() {
        return false;
    }
    let (folded_text, _) = fold_with_map(text);
    folded_text.contains(query.folded())
}

/// Returns non-overlapping byte ranges into `text` for every occurrence of
/// `query`, suitable for Pango attributes. An inactive (empty) query returns an
/// empty vector.
pub fn highlight_ranges(text: &str, query: &SearchQuery) -> Vec<Range<usize>> {
    if query.is_empty() || text.is_empty() {
        return Vec::new();
    }

    let (folded_text, map) = fold_with_map(text);
    if folded_text.len() < query.folded.len() || map.is_empty() {
        return Vec::new();
    }

    let needle = query.folded();
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut search_from = 0;

    while search_from <= folded_text.len() {
        let Some(relative) = folded_text[search_from..].find(needle) else {
            break;
        };
        let folded_start = search_from + relative;
        let folded_end = folded_start + needle.len();

        // First source char overlapping the folded start.
        let first_idx = map.partition_point(|entry| entry.folded_end <= folded_start);
        // Last source char overlapping the folded end.
        let last_idx = map.partition_point(|entry| entry.folded_start < folded_end);

        if first_idx < map.len() && last_idx > first_idx {
            let source_start = map[first_idx].source_start;
            let source_end = map[last_idx - 1].source_end;
            if source_start < source_end {
                match ranges.last_mut() {
                    // Folding can map two adjacent folded matches onto the same
                    // source character; merge overlapping ranges while keeping
                    // genuinely adjacent matches separate.
                    Some(last) if source_start < last.end => {
                        last.end = last.end.max(source_end);
                    }
                    _ => ranges.push(source_start..source_end),
                }
            }
        }

        search_from = folded_end;
    }

    ranges
}

/// Shared transient search state captured by filters, cell binders, and
/// [`crate::TreeTable`].
pub(crate) struct SearchState {
    query: RefCell<SearchQuery>,
    extractors: Vec<SearchExtractor>,
    children: Option<ChildrenCallback>,
    subtree_cache: RefCell<HashMap<usize, CachedSubtree>>,
    filters: RefCell<Vec<glib::WeakRef<gtk::CustomFilter>>>,
    cells: RefCell<Vec<RegisteredCell>>,
    watched_models: RefCell<HashMap<usize, glib::WeakRef<gio::ListModel>>>,
    root: RefCell<Option<gio::ListStore>>,
    match_count: Cell<usize>,
    /// When `true`, search matching is a no-op on the in-memory filter model:
    /// every object is accepted verbatim and match counting reports zero.
    search_noop: bool,
}

impl SearchState {
    pub(crate) fn new(
        extractors: Vec<SearchExtractor>,
        children: Option<ChildrenCallback>,
    ) -> Self {
        Self {
            query: RefCell::new(SearchQuery::default()),
            extractors,
            children,
            subtree_cache: RefCell::new(HashMap::new()),
            filters: RefCell::new(Vec::new()),
            cells: RefCell::new(Vec::new()),
            watched_models: RefCell::new(HashMap::new()),
            root: RefCell::new(None),
            match_count: Cell::new(0),
            search_noop: false,
        }
    }

    /// Enables the `LazyFlat` no-op mode where search matching never rejects
    /// any in-memory row (virtual pages are backend-driven).
    #[allow(dead_code)]
    pub(crate) fn with_search_noop(mut self, noop: bool) -> Self {
        self.search_noop = noop;
        self
    }

    /// Retains `root` for match counting and live mutation updates.
    pub(crate) fn attach_root(self: &Rc<Self>, root: &gio::ListStore) {
        *self.root.borrow_mut() = Some(root.clone());
        let weak_state = Rc::downgrade(self);
        root.connect_items_changed(move |_, _, _, _| {
            if let Some(state) = weak_state.upgrade() {
                state.subtree_cache.borrow_mut().clear();
                state.update_match_count();
            }
        });
    }

    pub(crate) fn query(&self) -> SearchQuery {
        self.query.borrow().clone()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.query.borrow().is_empty()
    }

    /// Replaces the active query and invalidates all cached subtree matches.
    pub(crate) fn replace_query(&self, query: SearchQuery) {
        *self.query.borrow_mut() = query;
        self.subtree_cache.borrow_mut().clear();
    }

    pub(crate) fn match_count(&self) -> usize {
        self.match_count.get()
    }

    pub(crate) fn set_match_count(&self, count: usize) {
        self.match_count.set(count);
    }

    /// Registers a filter so future query changes notify it. Dead weak
    /// references are pruned whenever filters are notified or added.
    pub(crate) fn register_filter(&self, filter: &gtk::CustomFilter) {
        let mut filters = self.filters.borrow_mut();
        filters.retain(|weak| weak.upgrade().is_some());
        filters.push(filter.downgrade());
    }

    /// Notifies every live filter that the search predicate may have changed.
    pub(crate) fn notify_filters(&self) {
        let live: Vec<gtk::CustomFilter> = {
            let mut filters = self.filters.borrow_mut();
            let mut live = Vec::with_capacity(filters.len());
            filters.retain(|weak| match weak.upgrade() {
                Some(filter) => {
                    live.push(filter);
                    true
                }
                None => false,
            });
            live
        };
        for filter in live {
            filter.changed(gtk::FilterChange::Different);
        }
    }

    pub(crate) fn register_cell(&self, cell: &gtk::ColumnViewCell, refresh: CellRefreshFn) {
        let key = cell.as_ptr() as usize;
        let weak = cell.downgrade();
        let mut cells = self.cells.borrow_mut();
        if let Some(existing) = cells.iter_mut().find(|entry| entry.key == key) {
            existing.cell = weak;
            existing.refresh = refresh;
        } else {
            cells.push(RegisteredCell {
                key,
                cell: weak,
                refresh,
            });
        }
    }

    pub(crate) fn unregister_cell(&self, cell: &gtk::ColumnViewCell) {
        let key = cell.as_ptr() as usize;
        self.cells.borrow_mut().retain(|entry| entry.key != key);
    }

    /// Re-binds/highlights every live registered cell for the current query.
    pub(crate) fn refresh_cells(&self) {
        let query = self.query();
        let entries: Vec<(glib::WeakRef<gtk::ColumnViewCell>, CellRefreshFn)> = {
            let mut cells = self.cells.borrow_mut();
            cells.retain(|entry| entry.cell.upgrade().is_some());
            cells
                .iter()
                .map(|entry| (entry.cell.clone(), Rc::clone(&entry.refresh)))
                .collect()
        };
        for (weak, refresh) in entries {
            if let Some(cell) = weak.upgrade() {
                refresh(&cell, &query);
            }
        }
    }

    pub(crate) fn row_matches(&self, obj: &glib::Object, query: &SearchQuery) -> bool {
        if self.search_noop || query.is_empty() {
            return false;
        }
        self.extractors
            .iter()
            .any(|extractor| matches(&extractor(obj), query))
    }

    fn subtree_matches(self: &Rc<Self>, obj: &glib::Object, query: &SearchQuery) -> bool {
        if self.search_noop {
            return true;
        }
        if query.is_empty() {
            return true;
        }
        let key = obj.as_ptr() as usize;
        if let Some(cached) = self.subtree_cache.borrow().get(&key)
            && let Some(upgraded) = cached.object.upgrade()
            && upgraded.as_ptr() as usize == key
        {
            return cached.result;
        }

        let result = if self.row_matches(obj, query) {
            true
        } else if let Some(children) = &self.children {
            if let Some(model) = children(obj) {
                self.watch_model(&model);
                let n = gio::prelude::ListModelExt::n_items(&model);
                let mut any = false;
                for pos in 0..n {
                    if let Some(child) = gio::prelude::ListModelExt::item(&model, pos)
                        && self.subtree_matches(&child, query)
                    {
                        any = true;
                        break;
                    }
                }
                any
            } else {
                false
            }
        } else {
            false
        };

        self.subtree_cache.borrow_mut().insert(
            key,
            CachedSubtree {
                object: obj.downgrade(),
                result,
            },
        );
        result
    }

    pub(crate) fn filter_accepts(self: &Rc<Self>, obj: &glib::Object, subtree: bool) -> bool {
        if self.search_noop {
            return true;
        }
        let query = self.query.borrow().clone();
        if query.is_empty() {
            return true;
        }
        if subtree {
            self.subtree_matches(obj, &query)
        } else {
            self.row_matches(obj, &query)
        }
    }

    /// Returns `true` when `obj` has at least one child whose subtree matches
    /// the active query. Used to expand only ancestors that actually reveal
    /// matching descendants.
    pub(crate) fn has_matching_child(self: &Rc<Self>, obj: &glib::Object) -> bool {
        if self.search_noop {
            return false;
        }
        let query = self.query.borrow().clone();
        if query.is_empty() {
            return false;
        }
        let Some(children) = &self.children else {
            return false;
        };
        let Some(model) = children(obj) else {
            return false;
        };
        self.watch_model(&model);
        let n = gio::prelude::ListModelExt::n_items(&model);
        for pos in 0..n {
            if let Some(child) = gio::prelude::ListModelExt::item(&model, pos)
                && self.subtree_matches(&child, &query)
            {
                return true;
            }
        }
        false
    }

    /// Re-evaluates search state after a tree branch expands or collapses.
    ///
    /// Lazy-tree branches load children only when expanded and drop them on
    /// collapse, so both the cached subtree visibility and the direct match
    /// count can change even though the root store itself did not mutate.
    pub(crate) fn refresh_after_structure_change(self: &Rc<Self>) {
        if self.is_empty() {
            return;
        }
        self.subtree_cache.borrow_mut().clear();
        self.update_match_count();
        self.notify_filters();
    }

    /// Recomputes [`Self::match_count`] from the retained root model.
    pub(crate) fn update_match_count(self: &Rc<Self>) {
        let query = self.query.borrow().clone();
        let count = if query.is_empty() {
            0
        } else if let Some(root) = self.root.borrow().clone() {
            self.count_in_model(root.upcast_ref::<gio::ListModel>(), &query)
        } else {
            0
        };
        self.match_count.set(count);
    }

    fn count_in_model(self: &Rc<Self>, model: &gio::ListModel, query: &SearchQuery) -> usize {
        if self.search_noop {
            return 0;
        }
        let n = gio::prelude::ListModelExt::n_items(model);
        let mut count = 0;
        for pos in 0..n {
            let Some(obj) = gio::prelude::ListModelExt::item(model, pos) else {
                continue;
            };
            if self.row_matches(&obj, query) {
                count += 1;
            }
            if let Some(children) = &self.children
                && let Some(child_model) = children(&obj)
            {
                count += self.count_in_model(&child_model, query);
            }
        }
        count
    }

    /// Watches a lazily created child model for mutations so cached subtree
    /// results and ancestor visibility are re-evaluated.
    pub(crate) fn watch_model(self: &Rc<Self>, model: &gio::ListModel) {
        let key = model.as_ptr() as usize;
        {
            let mut watched = self.watched_models.borrow_mut();
            if let Some(weak) = watched.get(&key)
                && let Some(existing) = weak.upgrade()
                && existing.as_ptr() as usize == key
            {
                return;
            }
            watched.retain(|_, weak| weak.upgrade().is_some());
            watched.insert(key, model.downgrade());
        }

        let weak_state = Rc::downgrade(self);
        model.connect_items_changed(move |_, _, _, _| {
            if let Some(state) = weak_state.upgrade()
                && !state.is_empty()
            {
                state.subtree_cache.borrow_mut().clear();
                state.update_match_count();
                state.notify_filters();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(s: &str) -> SearchQuery {
        SearchQuery::new(s)
    }

    #[test]
    fn ascii_and_mixed_case_matching() {
        let q = query("AlPhA");
        assert!(!q.is_empty());
        assert_eq!(q.as_str(), "AlPhA");
        assert!(matches("alpha beta", &q));
        assert!(matches("ALPHA", &q));
        assert!(!matches("beta", &q));
        assert_eq!(highlight_ranges("alpha beta ALPHA", &q), vec![0..5, 11..16]);
    }

    #[test]
    fn trims_surrounding_whitespace() {
        let q = query("  beta \t");
        assert_eq!(q.as_str(), "beta");
        assert!(matches("alphabeta", &q));
    }

    #[test]
    fn empty_and_whitespace_only_queries_are_inactive() {
        for raw in ["", "   ", "\t\n"] {
            let q = query(raw);
            assert!(q.is_empty());
            assert_eq!(q.as_str(), "");
            assert!(!matches("anything", &q));
            assert!(highlight_ranges("anything", &q).is_empty());
        }
    }

    #[test]
    fn repeated_matches_are_non_overlapping() {
        let q = query("aa");
        assert_eq!(highlight_ranges("aaaa", &q), vec![0..2, 2..4]);
        assert_eq!(highlight_ranges("banana", &query("an")), vec![1..3, 3..5]);
        assert_eq!(highlight_ranges("aaaaa", &q), vec![0..2, 2..4]);
    }

    #[test]
    fn cyrillic_case_insensitive_matching() {
        let q = query("привет");
        assert!(matches("Сказать ПРИВЕТ всем", &q));
        let text = "Привет, мир! привет";
        assert_eq!(highlight_ranges(text, &q), vec![0..12, 22..34]);
        // Check that returned byte ranges slice clean UTF-8.
        let first = &text[0..12];
        assert_eq!(first, "Привет");
        let second = &text[22..34];
        assert_eq!(second, "привет");
    }

    #[test]
    fn multibyte_boundaries_remain_valid() {
        let text = "αβγ-ЖД-日本語";
        let ranges = highlight_ranges(text, &query("жд"));
        assert_eq!(ranges.len(), 1);
        assert_eq!(&text[ranges[0].clone()], "ЖД");
        assert!(matches(text, &query("жд")));

        let emoji = "😀😀 test 😀";
        for range in highlight_ranges(emoji, &query("test")) {
            assert!(emoji.is_char_boundary(range.start));
            assert!(emoji.is_char_boundary(range.end));
            assert_eq!(&emoji[range], "test");
        }
    }

    #[test]
    fn folded_expansion_maps_back_to_source_ranges() {
        // `İ` lowercases to `i` + combining dot under default Unicode folding.
        let text = "İstanbul";
        let ranges = highlight_ranges(text, &query("İ"));
        assert_eq!(ranges, vec![0..2]);
        assert_eq!(&text[ranges[0].clone()], "İ");
        assert!(matches(text, &query("İ")));

        // Capital sharp S folds to lowercase sharp S.
        let text = "STRAẞE";
        let ranges = highlight_ranges(text, &query("ß"));
        assert_eq!(ranges.len(), 1);
        assert_eq!(&text[ranges[0].clone()], "ẞ");
    }
}
