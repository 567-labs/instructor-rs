//! Optional extractions and quotations grounded in request context.
use std::ops::Range;

use serde_json::Value;

use crate::model;

/// A successful request can report that there is too little evidence to
/// extract a value. Request failures still use the client's Result.
#[model]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Maybe<T> {
    /// The extracted value, if one was found.
    pub result: Option<T>,
    /// Whether the model encountered an extraction problem.
    #[serde(default)]
    pub error: bool,
    /// A short explanation if no value was found.
    pub message: Option<String>,
}

impl<T> Maybe<T> {
    /// Corresponds to the truth value of Python's Maybe instance.
    pub fn has_result(&self) -> bool {
        self.result.is_some()
    }
}

/// Quotes describing the evidence for a response. Embed with
/// `#[serde(flatten)]` for Python CitationMixin's flat wire format.
#[model]
#[derive(Debug, Clone, PartialEq, Eq)]
#[validate(context = "Citations::validate_sources")]
pub struct Citations {
    /// List of unique, specific substrings from the source used to answer the question.
    pub substring_quotes: Vec<String>,
}

impl Citations {
    /// Find one best matching range for each quote in the source. The
    /// returned half-open UTF-8 byte ranges can index the original string.
    pub fn get_spans<'a>(&'a self, source: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        self.substring_quotes
            .iter()
            .filter_map(move |quote| span(quote, source))
    }

    /// Search each source separately and replace proposed quotes with exact
    /// source substrings. Without a context entry, keep the proposed text.
    pub fn validate_sources(&mut self, context: &Value) -> Result<(), String> {
        const INVALID: &str = "Citation context must be text or a list of text chunks";
        let sources = match context.get("context") {
            None | Some(Value::Null) => return Ok(()),
            Some(Value::String(s)) => vec![s.as_str()],
            Some(Value::Array(chunks)) => chunks
                .iter()
                .map(|s| s.as_str().ok_or(INVALID))
                .collect::<Result<Vec<_>, _>>()?,
            _ => return Err(INVALID.to_owned()),
        };
        self.substring_quotes = sources
            .into_iter()
            .flat_map(|source| self.get_spans(source).map(move |i| source[i].to_owned()))
            .collect();
        Ok(())
    }
}

fn span(quote: &str, source: &str) -> Option<Range<usize>> {
    if quote.is_empty() || source.is_empty() {
        return None;
    }
    if source.starts_with(quote) {
        return Some(0..quote.len());
    }
    // A nonempty UTF-8 needle cannot start on a continuation byte.
    if let Some(start) = memchr::memmem::find(source.as_bytes(), quote.as_bytes()) {
        return Some(start..start + quote.len());
    }
    let pattern: Vec<_> = quote.chars().collect();
    let limit = 5.min(pattern.len() / 3);
    if limit == 0 || pattern.len() > source.len() + limit {
        return None;
    }

    // At most k edits can damage k disjoint pieces. Every match contains
    // one intact piece and spans at most quote.len() + 4*k UTF-8 bytes.
    let radius = quote.len() + 4 * limit;
    let mut window = 0..source.len();
    if pattern.len() >= 12 && source.len() / 2 > radius {
        let (mut left, mut right) = (source.len(), 0);
        let mut pieces = quote.chars();
        for _ in 0..=limit {
            let tail = pieces.as_str();
            pieces.nth(pattern.len() / (limit + 1) - 1);
            let piece = &tail.as_bytes()[..tail.len() - pieces.as_str().len()];
            if let Some(i) = memchr::memmem::find(source.as_bytes(), piece) {
                left = left.min(i);
                right = right.max(memchr::memmem::rfind(source.as_bytes(), piece)? + piece.len());
                if left <= radius && source.len() - right <= radius {
                    break;
                }
            }
        }
        if right == 0 {
            return None;
        }
        window = left.saturating_sub(radius)..right.saturating_add(radius).min(source.len());
        while !source.is_char_boundary(window.start) {
            window.start -= 1;
        }
        while !source.is_char_boundary(window.end) {
            window.end += 1;
        }
    }

    // Repeated passages can spread the seeds over the whole document.
    // Exact search already failed: one edit is optimal. Accept a prefix
    // result only if every earlier or tied one-edit span fits inside it.
    if window.len() / 8 > radius {
        let mut end = window.start + 2 * radius;
        while !source.is_char_boundary(end) {
            end += 1;
        }
        if let Some(hit) = align(&pattern, source, window.start..end, 1) {
            if end - hit.start >= quote.len() + 4 {
                return Some(hit);
            }
        }
    }
    align(&pattern, source, window, limit)
}

fn align(
    pattern: &[char],
    source: &str,
    window: Range<usize>,
    mut limit: usize,
) -> Option<Range<usize>> {
    // Align suffixes backwards. On ties prefer the leftmost start,
    // then substitution, insertion, deletion in that order.
    let mut row: Vec<_> = (0..=pattern.len()).rev().map(|n| (n, window.end)).collect();
    let mut best = None;
    let mut first = pattern.len().saturating_sub(limit);
    for (offset, ch) in source[window.clone()].char_indices().rev() {
        let start = window.start + offset;
        let mut diagonal = std::mem::replace(&mut row[pattern.len()], (0, start));
        // Advancing one source scalar extends a reachable suffix by at
        // most one. Cells farther left cannot contribute within the budget.
        if first > 0 {
            first -= 1;
            row[first].0 = limit + 1;
        }
        for i in (first..pattern.len()).rev() {
            let insert = row[i];
            let delete = row[i + 1];
            let gap = if insert.0 <= delete.0 { insert } else { delete };
            diagonal.0 += usize::from(pattern[i] != ch);
            row[i] = if diagonal.0 <= gap.0 + 1 {
                diagonal
            } else {
                (gap.0 + 1, gap.1)
            };
            diagonal = insert;
        }
        while row[first].0 > limit {
            first += 1;
        }
        if first == 0 {
            best = Some(start..row[0].1);
            limit = row[0].0;
        }
    }
    best
}
