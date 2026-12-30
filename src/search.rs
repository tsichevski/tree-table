//! Pure, GTK-independent search matching and highlight range calculation.
//!
//! [`SearchQuery`] normalizes a caller query once by trimming surrounding
//! whitespace and folding it for case-insensitive matching. An empty normalized
//! query is the inactive-search sentinel: [`matches`] returns `false` and
//! [`highlight_ranges`] returns an empty vector.
//!
//! Matching is Unicode-aware. Case folding can expand a source character into
//! multiple lowercase characters (for example, `İ` or `ß`), so matching keeps a
//! map from folded byte offsets back to source byte offsets. The ranges
//! returned by [`highlight_ranges`] always refer to the original `text` and lie
//! on valid UTF-8 character boundaries.

use std::ops::Range;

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

/// One source character's folded span in the folded string and its original
/// source byte span.
#[derive(Clone, Copy, Debug)]
struct FoldedChar {
    folded_start: usize,
    folded_end: usize,
    source_start: usize,
    source_end: usize,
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

        let ranges = highlight_ranges(text, &query("日本"));
        assert_eq!(ranges.len(), 1);
        assert_eq!(&text[ranges[0].clone()], "日本");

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
