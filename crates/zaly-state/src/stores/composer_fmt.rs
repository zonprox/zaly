//! Rich-text formatting state (`ComposerFmt`) for the message composer (`Aa` mode).

use std::collections::BTreeMap;
use std::ops::Range;

use serde::{Deserialize, Serialize};
use zalo_content::rtf::{MAX_LIST_LEVEL, strip_list_prefix_safe};

/// Character formatting attribute set for each selection (`RichSpan`) or active typing style.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RichTextStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// `None` = default (14px), `Some(13)` = Small text (`f_13`), `Some(18)` = Large text (`f_18`).
    pub font_size: Option<u8>,
    /// Hex code without `#` (e.g., `"db342e"`, `"f27806"`, `"f7b503"`, `"15a85f"`).
    pub color: Option<String>,
}

impl RichTextStyle {
    pub fn is_empty(&self) -> bool {
        !self.bold
            && !self.italic
            && !self.underline
            && !self.strike
            && self.font_size.is_none()
            && self.color.as_deref().unwrap_or("").is_empty()
    }

    pub fn to_zalo_token_string(&self) -> String {
        let mut tokens = Vec::new();
        if self.bold {
            tokens.push("b".to_string());
        }
        if self.italic {
            tokens.push("i".to_string());
        }
        if self.underline {
            tokens.push("u".to_string());
        }
        if self.strike {
            tokens.push("s".to_string());
        }
        if let Some(sz) = self.font_size {
            tokens.push(format!("f_{sz}"));
        }
        if let Some(hex) = self.color.as_deref().filter(|s| !s.is_empty()) {
            tokens.push(format!("c_{hex}"));
        }
        tokens.join(",")
    }
}

/// A contiguous formatted span in `draft` indexed by UTF-8 byte offsets (`start < end`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RichSpan {
    pub start: usize,
    pub end: usize,
    pub style: RichTextStyle,
}

/// Formatting action applied to the current selection (or upcoming typing style if nothing is selected).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FmtOp {
    ToggleBold,
    ToggleItalic,
    ToggleUnderline,
    ToggleStrike,
    ToggleFontSize(u8),
    SetColor(Option<String>),
}

/// Parsed rich content from clipboard HTML or Markdown for pasting into Rich Text (`Aa`) mode.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedRichPaste {
    pub text: String,
    pub spans: Vec<RichSpan>,
    pub line_lists: BTreeMap<usize, u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComposerFmt {
    /// Active style for the next character typed at the cursor (when there is no selection).
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// `None` = default (14px), `Some(13)` = Small text (`f_13`), `Some(18)` = Large text (`f_18`).
    pub font_size: Option<u8>,
    /// Hex code without `#` (e.g., `"db342e"`, `"f27806"`, `"f7b503"`, `"15a85f"`).
    pub color: Option<String>,
    /// List style for the current line: `None`, `Some(1)` = bullet (`lst_1`), `Some(2)` = numbered (`lst_2`).
    pub list_mode: Option<u8>,
    /// Nested list depth for the current line (`0..=4`).
    pub list_level: u8,
    /// Disjoint formatted spans in the text (sorted ascending, non-overlapping, adjacent equal spans merged).
    pub spans: Vec<RichSpan>,
    /// Per-line list styles (0-based `line_idx` -> `1` = `lst_1` bullet, `2` = `lst_2` numbered).
    pub line_lists: BTreeMap<usize, u8>,
    /// Per-line nested list levels (`0..=4`).
    pub line_list_levels: BTreeMap<usize, u8>,
}

pub(crate) fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Strip visual list prefixes (`• `, `◦ `, `1. `, `a. `, `iv. `, etc.) safely at UTF-8 boundaries.
pub(crate) fn strip_visual_list_prefix(line: &str) -> &str {
    strip_list_prefix_safe(line)
}

impl ComposerFmt {
    pub fn typing_style(&self) -> RichTextStyle {
        RichTextStyle {
            bold: self.bold,
            italic: self.italic,
            underline: self.underline,
            strike: self.strike,
            font_size: self.font_size,
            color: self.color.clone().filter(|c| !c.is_empty()),
        }
    }

    /// Serialize typing defaults (`b`, `i`, `u`, `s`, `f_13`, `f_18`, `c_<hex>`) without list mode.
    pub fn to_default_style_tokens(&self) -> Option<String> {
        let tok = self.typing_style().to_zalo_token_string();
        (!tok.is_empty()).then_some(tok)
    }

    /// Restore typing defaults from a serialized token string without touching spans or list state.
    pub fn apply_default_style_tokens(&mut self, raw: Option<&str>) {
        self.bold = false;
        self.italic = false;
        self.underline = false;
        self.strike = false;
        self.font_size = None;
        self.color = None;

        let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return;
        };
        for tok in s.split(',').map(str::trim).filter(|t| !t.is_empty()) {
            match tok {
                "b" => self.bold = true,
                "i" => self.italic = true,
                "u" => self.underline = true,
                "s" => self.strike = true,
                "f_13" => self.font_size = Some(13),
                "f_18" => self.font_size = Some(18),
                other => {
                    if let Some(hex) = other.strip_prefix("c_")
                        && (3..=8).contains(&hex.len())
                        && hex.bytes().all(|b| b.is_ascii_hexdigit())
                    {
                        self.color = Some(hex.to_ascii_lowercase());
                    }
                }
            }
        }
    }

    pub fn has_any(&self) -> bool {
        !self.spans.is_empty()
            || !self.line_lists.is_empty()
            || self.bold
            || self.italic
            || self.underline
            || self.strike
            || self.font_size.is_some()
            || self.color.as_deref().is_some_and(|c| !c.is_empty())
            || self.list_mode.is_some()
    }

    /// Whether any text span or line in `draft` currently has formatting.
    pub fn has_rich_content(&self) -> bool {
        !self.spans.is_empty() || !self.line_lists.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Clear spans and line lists after sending or when clearing the composer.
    pub fn clear_content(&mut self) {
        self.spans.clear();
        self.line_lists.clear();
        self.line_list_levels.clear();
        self.list_mode = None;
        self.list_level = 0;
    }

    pub fn line_list_level(&self, line_idx: usize) -> u8 {
        self.line_list_levels
            .get(&line_idx)
            .copied()
            .unwrap_or(0)
            .min(MAX_LIST_LEVEL)
    }

    pub fn active_list_level_for_range(&self, text: &str, range: Range<usize>) -> u8 {
        let start = clamp_char_boundary(text, range.start.min(range.end));
        let end = clamp_char_boundary(text, range.start.max(range.end));
        let (l0, _) = Self::lines_for_range(text, start..end);
        self.line_list_level(l0)
    }

    pub(crate) fn normalize_spans(&mut self, text_len: usize) {
        let mut cleaned: Vec<RichSpan> = self
            .spans
            .drain(..)
            .filter_map(|mut sp| {
                sp.start = sp.start.min(text_len);
                sp.end = sp.end.min(text_len);
                if sp.start < sp.end && !sp.style.is_empty() {
                    Some(sp)
                } else {
                    None
                }
            })
            .collect();
        cleaned.sort_by_key(|s| (s.start, s.end));
        let mut merged: Vec<RichSpan> = Vec::with_capacity(cleaned.len());
        for sp in cleaned {
            if let Some(last) = merged.last_mut()
                && last.end == sp.start
                && last.style == sp.style
            {
                last.end = sp.end;
                continue;
            }
            merged.push(sp);
        }
        self.spans = merged;
    }

    fn range_fully_matches(
        &self,
        start: usize,
        end: usize,
        pred: impl Fn(&RichTextStyle) -> bool,
    ) -> bool {
        if start >= end {
            return false;
        }
        let mut covered = start;
        for sp in &self.spans {
            if sp.end <= covered {
                continue;
            }
            if sp.start > covered {
                return false;
            }
            if !pred(&sp.style) {
                return false;
            }
            covered = sp.end.min(end);
            if covered >= end {
                return true;
            }
        }
        covered >= end
    }

    /// Apply formatting action to `[range)` if non-empty, or toggle upcoming typing style.
    pub fn apply_op_to_range(&mut self, text: &str, range: Range<usize>, op: FmtOp) {
        let start = clamp_char_boundary(text, range.start.min(range.end));
        let end = clamp_char_boundary(text, range.start.max(range.end));

        if start == end {
            match op {
                FmtOp::ToggleBold => self.bold = !self.bold,
                FmtOp::ToggleItalic => self.italic = !self.italic,
                FmtOp::ToggleUnderline => self.underline = !self.underline,
                FmtOp::ToggleStrike => self.strike = !self.strike,
                FmtOp::ToggleFontSize(sz) => {
                    self.font_size = if self.font_size == Some(sz) {
                        None
                    } else {
                        Some(sz)
                    };
                }
                FmtOp::SetColor(c) => {
                    self.color = c.filter(|s| !s.is_empty());
                }
            }
            return;
        }

        enum ResolvedOp {
            Bold(bool),
            Italic(bool),
            Underline(bool),
            Strike(bool),
            FontSize(Option<u8>),
            Color(Option<String>),
        }
        let resolved = match op {
            FmtOp::ToggleBold => {
                let on = !self.range_fully_matches(start, end, |s| s.bold);
                self.bold = on;
                ResolvedOp::Bold(on)
            }
            FmtOp::ToggleItalic => {
                let on = !self.range_fully_matches(start, end, |s| s.italic);
                self.italic = on;
                ResolvedOp::Italic(on)
            }
            FmtOp::ToggleUnderline => {
                let on = !self.range_fully_matches(start, end, |s| s.underline);
                self.underline = on;
                ResolvedOp::Underline(on)
            }
            FmtOp::ToggleStrike => {
                let on = !self.range_fully_matches(start, end, |s| s.strike);
                self.strike = on;
                ResolvedOp::Strike(on)
            }
            FmtOp::ToggleFontSize(sz) => {
                let next = if self.range_fully_matches(start, end, |s| s.font_size == Some(sz)) {
                    None
                } else {
                    Some(sz)
                };
                self.font_size = next;
                ResolvedOp::FontSize(next)
            }
            FmtOp::SetColor(c) => {
                let next = c.filter(|s| !s.is_empty());
                self.color = next.clone();
                ResolvedOp::Color(next)
            }
        };

        let apply_resolved = |st: &mut RichTextStyle| match &resolved {
            ResolvedOp::Bold(v) => st.bold = *v,
            ResolvedOp::Italic(v) => st.italic = *v,
            ResolvedOp::Underline(v) => st.underline = *v,
            ResolvedOp::Strike(v) => st.strike = *v,
            ResolvedOp::FontSize(v) => st.font_size = *v,
            ResolvedOp::Color(v) => st.color = v.clone(),
        };

        let old_spans = std::mem::take(&mut self.spans);
        let mut out: Vec<RichSpan> = Vec::with_capacity(old_spans.len() + 3);
        let mut cursor = start;

        for sp in old_spans {
            if sp.end <= start {
                out.push(sp);
                continue;
            }
            if sp.start >= end {
                if cursor < end {
                    let mut st = RichTextStyle::default();
                    apply_resolved(&mut st);
                    if !st.is_empty() {
                        out.push(RichSpan {
                            start: cursor,
                            end,
                            style: st,
                        });
                    }
                    cursor = end;
                }
                out.push(sp);
                continue;
            }
            if sp.start < start {
                out.push(RichSpan {
                    start: sp.start,
                    end: start,
                    style: sp.style.clone(),
                });
            }
            let ov_start = sp.start.max(start);
            let ov_end = sp.end.min(end);
            if cursor < ov_start {
                let mut st = RichTextStyle::default();
                apply_resolved(&mut st);
                if !st.is_empty() {
                    out.push(RichSpan {
                        start: cursor,
                        end: ov_start,
                        style: st,
                    });
                }
            }
            if ov_start < ov_end {
                let mut st = sp.style.clone();
                apply_resolved(&mut st);
                if !st.is_empty() {
                    out.push(RichSpan {
                        start: ov_start,
                        end: ov_end,
                        style: st,
                    });
                }
                cursor = ov_end;
            }
            if sp.end > end {
                out.push(RichSpan {
                    start: end,
                    end: sp.end,
                    style: sp.style,
                });
            }
        }
        if cursor < end {
            let mut st = RichTextStyle::default();
            apply_resolved(&mut st);
            if !st.is_empty() {
                out.push(RichSpan {
                    start: cursor,
                    end,
                    style: st,
                });
            }
        }

        self.spans = out;
        self.normalize_spans(text.len());
    }

    pub(crate) fn lines_for_range(text: &str, range: Range<usize>) -> (usize, usize) {
        let start = clamp_char_boundary(text, range.start.min(range.end));
        let end = clamp_char_boundary(text, range.start.max(range.end));
        let start_line = text[..start].bytes().filter(|&b| b == b'\n').count();
        let end_eff = if end > start && text.as_bytes().get(end - 1) == Some(&b'\n') {
            end - 1
        } else {
            end
        };
        let end_line = text[..end_eff].bytes().filter(|&b| b == b'\n').count();
        (start_line, end_line)
    }

    /// Toggle list style (`1` = bullet `lst_1`, `2` = numbered `lst_2`) on lines within `range`.
    pub fn toggle_line_list(&mut self, text: &str, range: Range<usize>, mode: u8) {
        let (l0, l1) = Self::lines_for_range(text, range);
        let all_on = (l0..=l1).all(|l| self.line_lists.get(&l) == Some(&mode));
        if all_on {
            for l in l0..=l1 {
                self.line_lists.remove(&l);
                self.line_list_levels.remove(&l);
            }
            self.list_mode = None;
            self.list_level = 0;
        } else {
            for l in l0..=l1 {
                self.line_lists.insert(l, mode);
                self.line_list_levels.entry(l).or_insert(0);
            }
            self.list_mode = Some(mode);
            self.list_level = self.line_list_level(l0);
        }
    }

    /// Clear formatting on `range`, or all formatting when `range` is empty.
    pub fn clear_range_or_all(&mut self, text: &str, range: Range<usize>) {
        let start = clamp_char_boundary(text, range.start.min(range.end));
        let end = clamp_char_boundary(text, range.start.max(range.end));
        if start == end {
            self.clear();
            return;
        }
        let old_spans = std::mem::take(&mut self.spans);
        let mut out = Vec::with_capacity(old_spans.len());
        for sp in old_spans {
            if sp.end <= start || sp.start >= end {
                out.push(sp);
            } else {
                if sp.start < start {
                    out.push(RichSpan {
                        start: sp.start,
                        end: start,
                        style: sp.style.clone(),
                    });
                }
                if sp.end > end {
                    out.push(RichSpan {
                        start: end,
                        end: sp.end,
                        style: sp.style,
                    });
                }
            }
        }
        self.spans = out;
        self.normalize_spans(text.len());
        let (l0, l1) = Self::lines_for_range(text, start..end);
        for l in l0..=l1 {
            self.line_lists.remove(&l);
            self.line_list_levels.remove(&l);
        }
        self.bold = false;
        self.italic = false;
        self.underline = false;
        self.strike = false;
        self.font_size = None;
        self.color = None;
        self.list_mode = None;
        self.list_level = 0;
    }

    /// Update all `spans` & `line_lists` when text changes from `old_text` to `new_text`.
    pub fn sync_text_edit(&mut self, old_text: &str, new_text: &str) {
        if old_text == new_text {
            return;
        }
        if new_text.is_empty() {
            self.clear_content();
            return;
        }

        let mut prefix = 0usize;
        for (a, b) in old_text.chars().zip(new_text.chars()) {
            if a == b {
                prefix += a.len_utf8();
            } else {
                break;
            }
        }
        let old_rem = &old_text[prefix..];
        let new_rem = &new_text[prefix..];
        let mut suffix = 0usize;
        for (a, b) in old_rem.chars().rev().zip(new_rem.chars().rev()) {
            if a == b {
                suffix += a.len_utf8();
            } else {
                break;
            }
        }

        let old_start = prefix;
        let old_end = old_text.len() - suffix;
        let new_start = prefix;
        let new_end = new_text.len() - suffix;
        let delta = (new_end as isize) - (old_end as isize);

        let old_spans = std::mem::take(&mut self.spans);
        let mut next_spans: Vec<RichSpan> = Vec::with_capacity(old_spans.len() + 1);
        for sp in old_spans {
            if sp.end <= old_start {
                next_spans.push(sp);
            } else if sp.start >= old_end {
                let ns = (sp.start as isize + delta).max(0) as usize;
                let ne = (sp.end as isize + delta).max(ns as isize) as usize;
                if ns < ne {
                    next_spans.push(RichSpan {
                        start: ns,
                        end: ne,
                        style: sp.style,
                    });
                }
            } else {
                if sp.start < old_start {
                    next_spans.push(RichSpan {
                        start: sp.start,
                        end: old_start,
                        style: sp.style.clone(),
                    });
                }
                if sp.end > old_end {
                    let ne = (sp.end as isize + delta).max(new_end as isize) as usize;
                    if new_end < ne {
                        next_spans.push(RichSpan {
                            start: new_end,
                            end: ne,
                            style: sp.style,
                        });
                    }
                }
            }
        }

        if new_end > new_start {
            let tstyle = self.typing_style();
            if !tstyle.is_empty() {
                next_spans.push(RichSpan {
                    start: new_start,
                    end: new_end,
                    style: tstyle,
                });
            }
        }
        self.spans = next_spans;
        self.normalize_spans(new_text.len());

        let start_line = old_text[..old_start]
            .bytes()
            .filter(|&b| b == b'\n')
            .count();
        let old_nl = old_text[old_start..old_end]
            .bytes()
            .filter(|&b| b == b'\n')
            .count();
        let new_nl = new_text[new_start..new_end]
            .bytes()
            .filter(|&b| b == b'\n')
            .count();
        if old_nl != new_nl {
            let line_delta = (new_nl as isize) - (old_nl as isize);
            let old_lists = std::mem::take(&mut self.line_lists);
            let old_levels = std::mem::take(&mut self.line_list_levels);
            let mut next_lists = BTreeMap::new();
            let mut next_levels = BTreeMap::new();
            let start_mode = old_lists.get(&start_line).copied();
            let start_level = old_levels.get(&start_line).copied().unwrap_or(0);
            for (l, mode) in old_lists {
                let lvl = old_levels.get(&l).copied().unwrap_or(0);
                if l <= start_line {
                    next_lists.insert(l, mode);
                    if lvl > 0 {
                        next_levels.insert(l, lvl);
                    }
                } else if l > start_line + old_nl {
                    let nl = (l as isize + line_delta).max(0) as usize;
                    next_lists.insert(nl, mode);
                    if lvl > 0 {
                        next_levels.insert(nl, lvl);
                    }
                }
            }
            if old_nl == 0
                && new_nl > 0
                && let Some(m) = start_mode
            {
                for k in 1..=new_nl {
                    next_lists.insert(start_line + k, m);
                    if start_level > 0 {
                        next_levels.insert(start_line + k, start_level);
                    }
                }
            }
            self.line_lists = next_lists;
            self.line_list_levels = next_levels;
        }
        let total_lines = new_text.split('\n').count();
        self.line_lists.retain(|&l, _| l < total_lines);
        self.line_list_levels
            .retain(|&l, _| l < total_lines && self.line_lists.contains_key(&l));
    }

    /// Insert parsed rich content at `range` in `old_text`. Returns `(new_text, new_cursor_offset)`.
    pub fn insert_rich_paste(
        &mut self,
        old_text: &str,
        range: Range<usize>,
        paste: &ParsedRichPaste,
    ) -> (String, usize) {
        let old_start = clamp_char_boundary(old_text, range.start.min(range.end));
        let old_end = clamp_char_boundary(old_text, range.start.max(range.end));
        let mut new_text =
            String::with_capacity(old_text.len() - (old_end - old_start) + paste.text.len());
        new_text.push_str(&old_text[..old_start]);
        new_text.push_str(&paste.text);
        new_text.push_str(&old_text[old_end..]);

        let new_start = old_start;
        let new_end = old_start + paste.text.len();
        let delta = (new_end as isize) - (old_end as isize);

        let old_spans = std::mem::take(&mut self.spans);
        let mut next_spans: Vec<RichSpan> = Vec::with_capacity(old_spans.len() + paste.spans.len());
        for sp in old_spans {
            if sp.end <= old_start {
                next_spans.push(sp);
            } else if sp.start >= old_end {
                let ns = (sp.start as isize + delta).max(0) as usize;
                let ne = (sp.end as isize + delta).max(ns as isize) as usize;
                if ns < ne {
                    next_spans.push(RichSpan {
                        start: ns,
                        end: ne,
                        style: sp.style,
                    });
                }
            } else {
                if sp.start < old_start {
                    next_spans.push(RichSpan {
                        start: sp.start,
                        end: old_start,
                        style: sp.style.clone(),
                    });
                }
                if sp.end > old_end {
                    let ne = (sp.end as isize + delta).max(new_end as isize) as usize;
                    if new_end < ne {
                        next_spans.push(RichSpan {
                            start: new_end,
                            end: ne,
                            style: sp.style,
                        });
                    }
                }
            }
        }
        for sp in &paste.spans {
            let s = new_start + sp.start;
            let e = (new_start + sp.end).min(new_end);
            if s < e && !sp.style.is_empty() {
                next_spans.push(RichSpan {
                    start: s,
                    end: e,
                    style: sp.style.clone(),
                });
            }
        }
        self.spans = next_spans;
        self.normalize_spans(new_text.len());

        let start_line = old_text[..old_start]
            .bytes()
            .filter(|&b| b == b'\n')
            .count();
        let old_nl = old_text[old_start..old_end]
            .bytes()
            .filter(|&b| b == b'\n')
            .count();
        let new_nl = paste.text.bytes().filter(|&b| b == b'\n').count();
        let line_delta = (new_nl as isize) - (old_nl as isize);
        let old_lists = std::mem::take(&mut self.line_lists);
        let old_levels = std::mem::take(&mut self.line_list_levels);
        let mut next_lists = BTreeMap::new();
        let mut next_levels = BTreeMap::new();
        for (l, mode) in old_lists {
            let lvl = old_levels.get(&l).copied().unwrap_or(0);
            if l < start_line {
                next_lists.insert(l, mode);
                if lvl > 0 {
                    next_levels.insert(l, lvl);
                }
            } else if l > start_line + old_nl {
                let nl = (l as isize + line_delta).max(0) as usize;
                next_lists.insert(nl, mode);
                if lvl > 0 {
                    next_levels.insert(nl, lvl);
                }
            } else if l == start_line && !paste.line_lists.contains_key(&0) {
                next_lists.insert(l, mode);
                if lvl > 0 {
                    next_levels.insert(l, lvl);
                }
            }
        }
        for (&rel_l, &mode) in &paste.line_lists {
            next_lists.insert(start_line + rel_l, mode);
        }
        let total_lines = new_text.split('\n').count();
        next_lists.retain(|&l, _| l < total_lines);
        next_levels.retain(|&l, _| l < total_lines && next_lists.contains_key(&l));
        self.line_lists = next_lists;
        self.line_list_levels = next_levels;
        (new_text, new_end)
    }

    /// Return toolbar active style and list mode for the current selection or cursor.
    pub fn active_style_for_range(
        &self,
        text: &str,
        range: Range<usize>,
    ) -> (RichTextStyle, Option<u8>) {
        let start = clamp_char_boundary(text, range.start.min(range.end));
        let end = clamp_char_boundary(text, range.start.max(range.end));
        let (l0, l1) = Self::lines_for_range(text, start..end);
        let list_mode = if l0 == l1 {
            self.line_lists.get(&l0).copied()
        } else {
            let first = self.line_lists.get(&l0).copied();
            if first.is_some() && (l0..=l1).all(|l| self.line_lists.get(&l).copied() == first) {
                first
            } else {
                None
            }
        };

        if start == end {
            return (self.typing_style(), list_mode);
        }

        let bold = self.range_fully_matches(start, end, |s| s.bold);
        let italic = self.range_fully_matches(start, end, |s| s.italic);
        let underline = self.range_fully_matches(start, end, |s| s.underline);
        let strike = self.range_fully_matches(start, end, |s| s.strike);
        let first_style = self
            .spans
            .iter()
            .find(|sp| sp.start <= start && sp.end > start)
            .map(|sp| &sp.style);
        let font_size = first_style
            .and_then(|s| s.font_size)
            .filter(|&sz| self.range_fully_matches(start, end, |s| s.font_size == Some(sz)));
        let color = first_style.and_then(|s| s.color.clone()).filter(|c| {
            self.range_fully_matches(start, end, |s| s.color.as_deref() == Some(c.as_str()))
        });

        (
            RichTextStyle {
                bold,
                italic,
                underline,
                strike,
                font_size,
                color,
            },
            list_mode,
        )
    }

    /// Split a line slice `[line_start..line_end)` into styled segments for live preview.
    pub fn line_segments<'a>(
        &self,
        text: &'a str,
        line_start: usize,
        line_end: usize,
    ) -> Vec<(&'a str, RichTextStyle)> {
        if line_start >= line_end || line_end > text.len() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut cursor = line_start;
        for sp in &self.spans {
            if sp.end <= line_start {
                continue;
            }
            if sp.start >= line_end {
                break;
            }
            let s = sp.start.max(line_start);
            let e = sp.end.min(line_end);
            if cursor < s {
                let cs = clamp_char_boundary(text, cursor);
                let ce = clamp_char_boundary(text, s);
                if cs < ce {
                    out.push((&text[cs..ce], RichTextStyle::default()));
                }
            }
            if s < e {
                let cs = clamp_char_boundary(text, s);
                let ce = clamp_char_boundary(text, e);
                if cs < ce {
                    out.push((&text[cs..ce], sp.style.clone()));
                }
                cursor = e;
            }
        }
        if cursor < line_end {
            let cs = clamp_char_boundary(text, cursor);
            let ce = clamp_char_boundary(text, line_end);
            if cs < ce {
                out.push((&text[cs..ce], RichTextStyle::default()));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_style_tokens_roundtrip_preserves_typing_style_only() {
        let fmt = ComposerFmt {
            bold: true,
            italic: true,
            underline: false,
            strike: true,
            font_size: Some(18),
            color: Some("db342e".into()),
            list_mode: Some(2),
            list_level: 1,
            ..Default::default()
        };
        let tok = fmt.to_default_style_tokens().expect("non-empty tokens");
        assert_eq!(tok, "b,i,s,f_18,c_db342e");

        let mut restored = ComposerFmt::default();
        restored.spans.push(RichSpan {
            start: 0,
            end: 3,
            style: RichTextStyle {
                bold: true,
                ..Default::default()
            },
        });
        restored.line_lists.insert(0, 1);
        restored.apply_default_style_tokens(Some(&tok));
        assert!(restored.bold && restored.italic && !restored.underline && restored.strike);
        assert_eq!(restored.font_size, Some(18));
        assert_eq!(restored.color.as_deref(), Some("db342e"));
        assert!(restored.list_mode.is_none());
        assert_eq!(restored.list_level, 0);
        assert_eq!(restored.spans.len(), 1);
        assert_eq!(restored.line_lists.get(&0), Some(&1));

        restored.apply_default_style_tokens(None);
        assert!(restored.to_default_style_tokens().is_none());
    }
}
