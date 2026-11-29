//! Caret/selection marker notation and text-placement resolution.

use serde::{Deserialize, Serialize};

use crate::tree::SelectionRange;

/// Where typed text lands in an editable value.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct TypePlacement {
    /// Marker-notation view of the current value; the caret goes at `^`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// Place the caret before this text occurrence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// Place the caret after this text occurrence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// One-based occurrence for `before`/`after` (default 1).
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::protocol::integers::optional_positive_usize"
    )]
    pub nth: Option<usize>,
    /// Place the caret at the start.
    #[serde(skip_serializing_if = "is_false")]
    pub start: bool,
    /// Place the caret at the end (also the default).
    #[serde(skip_serializing_if = "is_false")]
    pub end: bool,
    /// Select the whole value before typing.
    #[serde(skip_serializing_if = "is_false")]
    pub replace_all: bool,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a &T signature"
)]
fn is_false(value: &bool) -> bool {
    !*value
}

impl TypePlacement {
    /// `true` when no placement was requested (`end` semantics).
    pub fn is_default(&self) -> bool {
        !self.has_placement() && !self.replace_all
    }

    /// `true` when a caret placement was requested.
    pub fn has_placement(&self) -> bool {
        self.at.is_some() || self.before.is_some() || self.after.is_some() || self.start || self.end
    }

    /// Validate mutually exclusive fields.
    ///
    /// # Errors
    /// Conflicting placements, `nth` without `before`/`after`, or `nth` zero.
    pub fn validate(&self) -> Result<(), String> {
        let count = usize::from(self.at.is_some())
            + usize::from(self.before.is_some())
            + usize::from(self.after.is_some())
            + usize::from(self.start)
            + usize::from(self.end);
        if count > 1 {
            return Err("choose only one of --at, --before, --after, --start and --end".into());
        }
        if self.nth.is_some() && self.before.is_none() && self.after.is_none() {
            return Err("--nth requires --before or --after".into());
        }
        if matches!(self.nth, Some(0)) {
            return Err("--nth is 1-based".into());
        }
        if self.replace_all && self.has_placement() {
            return Err("--replace-all cannot be combined with a caret placement".into());
        }
        Ok(())
    }
}

/// Parsed marker notation: plain value, caret and optional selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkerValue {
    /// Value with markers removed.
    pub value: String,
    /// Caret character offset.
    pub caret: usize,
    /// Selection character range when present.
    pub selection: Option<SelectionRange>,
}

/// Parse marker notation. `^^`, `[[` and `]]` are literal characters.
///
/// # Errors
///
/// Unbalanced or repeated markers.
pub fn parse_marker_value(marked: &str) -> Result<MarkerValue, String> {
    let mut value = String::new();
    let mut caret = None;
    let mut sel_start = None;
    let mut sel_end = None;
    let mut chars = marked.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '^' if chars.peek() == Some(&'^') => {
                chars.next();
                value.push('^');
            }
            '[' if chars.peek() == Some(&'[') => {
                chars.next();
                value.push('[');
            }
            ']' if chars.peek() == Some(&']') => {
                chars.next();
                value.push(']');
            }
            '^' => {
                if caret.is_some() {
                    return Err("marker view has more than one caret `^`".into());
                }
                caret = Some(value.chars().count());
            }
            '[' => {
                if sel_start.is_some() {
                    return Err("marker view has more than one selection start `[`".into());
                }
                sel_start = Some(value.chars().count());
            }
            ']' => {
                if sel_end.is_some() {
                    return Err("marker view has more than one selection end `]`".into());
                }
                sel_end = Some(value.chars().count());
            }
            _ => value.push(ch),
        }
    }
    if sel_start.is_some() != sel_end.is_some() {
        return Err("marker view selection needs both `[` and `]`".into());
    }
    let selection = match (sel_start, sel_end) {
        (Some(start), Some(end)) if start <= end => Some(SelectionRange::new(start, end)),
        (Some(_), Some(_)) => return Err("marker view selection end precedes its start".into()),
        _ => None,
    };
    let caret = caret.unwrap_or_else(|| selection.map_or(value.chars().count(), |s| s.end));
    Ok(MarkerValue {
        value,
        caret,
        selection,
    })
}

/// Marker notation for `value`, `caret` and optional selection.
pub fn marker_view(value: &str, caret: usize, selection: Option<SelectionRange>) -> String {
    let mut out = String::new();
    for (index, ch) in value.chars().enumerate() {
        if caret == index {
            out.push('^');
        }
        if selection.is_some_and(|s| s.start == index) {
            out.push('[');
        }
        if selection.is_some_and(|s| s.end == index) {
            out.push(']');
        }
        match ch {
            '^' => out.push_str("^^"),
            '[' => out.push_str("[["),
            ']' => out.push_str("]]"),
            _ => out.push(ch),
        }
    }
    let len = value.chars().count();
    if caret == len {
        out.push('^');
    }
    if selection.is_some_and(|s| s.start == len) {
        out.push('[');
    }
    if selection.is_some_and(|s| s.end == len) {
        out.push(']');
    }
    out
}

fn char_to_byte(value: &str, offset: usize) -> usize {
    value
        .char_indices()
        .nth(offset)
        .map_or(value.len(), |(i, _)| i)
}

fn byte_to_char(value: &str, byte: usize) -> usize {
    value[..byte.min(value.len())].chars().count()
}

fn insert_at_char(value: &mut String, offset: usize, text: &str) {
    value.insert_str(char_to_byte(value, offset), text);
}

fn replace_char_range(value: &mut String, range: SelectionRange, text: &str) {
    let start = char_to_byte(value, range.start);
    let end = char_to_byte(value, range.end);
    value.replace_range(start..end, text);
}

/// Find `needle` occurrences as character offsets.
pub fn occurrence_offsets(value: &str, needle: &str) -> Vec<usize> {
    if needle.is_empty() {
        return Vec::new();
    }
    value
        .match_indices(needle)
        .map(|(byte, _)| byte_to_char(value, byte))
        .collect()
}

/// Resolve an occurrence with a one-based `nth`; missing/ambiguous is an error.
///
/// # Errors
/// Missing, ambiguous, or out-of-range occurrence, with the count in the message.
pub fn resolve_occurrence(value: &str, needle: &str, nth: Option<usize>) -> Result<usize, String> {
    let offsets = occurrence_offsets(value, needle);
    if let Some(n) = nth {
        return offsets.get(n.saturating_sub(1)).copied().ok_or_else(|| {
            format!(
                "`{needle}` is in the box {} time(s); --nth {n} is past the last occurrence",
                offsets.len()
            )
        });
    }
    match offsets.len() {
        0 => Err(format!("`{needle}` is in the box 0 times")),
        1 => Ok(offsets[0]),
        n => Err(format!("`{needle}` is in the box {n} times; add --nth")),
    }
}

/// Resolve `placement` against `value` to `(caret, selection)`.
///
/// # Errors
///
/// Exact-view mismatches and missing/ambiguous occurrence placement.
pub fn resolve_placement(
    value: &str,
    placement: &TypePlacement,
) -> Result<(usize, Option<SelectionRange>), String> {
    placement.validate()?;
    if placement.replace_all {
        let len = value.chars().count();
        return Ok((len, Some(SelectionRange::new(0, len))));
    }
    if placement.start {
        return Ok((0, None));
    }
    if placement.end || placement.is_default() {
        return Ok((value.chars().count(), None));
    }
    if let Some(marked) = placement.at.as_deref() {
        let parsed = parse_marker_value(marked)?;
        if parsed.value != value {
            return Err(format!(
                "--at with the marker removed must equal the field's current value exactly (at was {:?}, current is {value:?})",
                parsed.value
            ));
        }
        return Ok((parsed.caret, parsed.selection));
    }
    let len = value.chars().count();
    if let Some(needle) = placement.before.as_deref() {
        return resolve_occurrence(value, needle, placement.nth).map(|pos| (pos, None));
    }
    if let Some(needle) = placement.after.as_deref() {
        return resolve_occurrence(value, needle, placement.nth)
            .map(|pos| (pos + needle.chars().count(), None));
    }
    Ok((len, None))
}

/// Insert `text` in `value` at `(caret, selection)`; returns the new caret.
pub fn apply_insert(
    value: &mut String,
    caret: usize,
    selection: Option<SelectionRange>,
    text: &str,
) -> usize {
    if let Some(range) = selection.filter(|range| !range.is_empty()) {
        replace_char_range(value, range, text);
        range.start + text.chars().count()
    } else {
        insert_at_char(value, caret, text);
        caret + text.chars().count()
    }
}

/// Apply semantic editing keys to `(caret, selection)` over character offsets.
pub fn apply_key(
    value: &mut String,
    caret: &mut usize,
    selection: &mut Option<SelectionRange>,
    key: &str,
) -> bool {
    let len = value.chars().count();
    match key {
        "Left" => {
            if let Some(range) = selection.take() {
                *caret = range.start;
            } else {
                *caret = caret.saturating_sub(1);
            }
        }
        "Right" => {
            if let Some(range) = selection.take() {
                *caret = range.end;
            } else {
                *caret = (*caret + 1).min(len);
            }
        }
        "Home" => {
            selection.take();
            *caret = 0;
        }
        "End" => {
            selection.take();
            *caret = len;
        }
        "Backspace" => {
            if let Some(range) = selection.take().filter(|r| !r.is_empty()) {
                replace_char_range(value, range, "");
                *caret = range.start;
            } else if *caret > 0 {
                let start = *caret - 1;
                replace_char_range(value, SelectionRange::new(start, *caret), "");
                *caret = start;
            }
        }
        "Delete" => {
            if let Some(range) = selection.take().filter(|r| !r.is_empty()) {
                replace_char_range(value, range, "");
                *caret = range.start;
            } else if *caret < len {
                replace_char_range(value, SelectionRange::new(*caret, *caret + 1), "");
            }
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_round_trip_and_escapes() {
        let parsed = parse_marker_value("this [is] te^xt").unwrap();
        assert_eq!(parsed.value, "this is text");
        assert_eq!(parsed.caret, 10);
        assert_eq!(parsed.selection, Some(SelectionRange::new(5, 7)));
        assert_eq!(
            marker_view(&parsed.value, parsed.caret, parsed.selection),
            "this [is] te^xt"
        );
        let escaped = parse_marker_value("^^a[[b]]^").unwrap();
        assert_eq!(escaped.value, "^a[b]");
    }
}
