//! List-toggle text edits and send-time serialization for [`super::composer_fmt::ComposerFmt`].

use std::ops::Range;

use zalo_content::rtf::{
    MAX_LIST_LEVEL, format_ordered_marker, format_unordered_marker, indent_from_list_level,
};
use zalo_domain::model::message::RtfStyleSpan;

use super::composer_fmt::{ComposerFmt, RichSpan, clamp_char_boundary, strip_visual_list_prefix};

impl ComposerFmt {
    /// Remap `self.spans` across monotonic non-overlapping `(old_s, old_e, new_s, new_e)` replacements.
    pub(crate) fn apply_replacements_to_spans(
        &mut self,
        replacements: &[(usize, usize, usize, usize)],
        new_len: usize,
    ) {
        if replacements.is_empty() || self.spans.is_empty() {
            self.normalize_spans(new_len);
            return;
        }
        let mut deltas: Vec<isize> = Vec::with_capacity(replacements.len());
        let mut cum: isize = 0;
        for &(os, oe, ns, ne) in replacements {
            cum += (ne as isize - ns as isize) - (oe as isize - os as isize);
            deltas.push(cum);
        }
        let map_start = |pos: usize| -> usize {
            let idx = replacements.partition_point(|&(os, _, _, _)| os <= pos);
            if idx == 0 {
                return pos;
            }
            let (_os, oe, ns, _ne) = replacements[idx - 1];
            if pos >= oe {
                (pos as isize + deltas[idx - 1]).max(0) as usize
            } else {
                ns
            }
        };
        let map_end = |pos: usize| -> usize {
            let idx = replacements.partition_point(|&(os, _, _, _)| os < pos);
            if idx == 0 {
                return pos;
            }
            let (_os, oe, _ns, ne) = replacements[idx - 1];
            if pos > oe {
                (pos as isize + deltas[idx - 1]).max(0) as usize
            } else {
                ne
            }
        };
        let old_spans = std::mem::take(&mut self.spans);
        self.spans = old_spans
            .into_iter()
            .filter_map(|sp| {
                let ns = map_start(sp.start);
                let ne = map_end(sp.end);
                (ns < ne).then_some(RichSpan {
                    start: ns,
                    end: ne,
                    style: sp.style,
                })
            })
            .collect();
        self.normalize_spans(new_len);
    }

    fn rebuild_list_text_and_selection(
        &mut self,
        text: &str,
        range: Range<usize>,
    ) -> (String, Range<usize>) {
        struct LineRemap {
            old_line_start: usize,
            old_prefix_end: usize,
            old_end_incl_nl: usize,
            new_body_start: usize,
        }

        let lines: Vec<&str> = text.split('\n').collect();
        let mut out = String::with_capacity(text.len() + 32);
        let mut num_counters = [0usize; (MAX_LIST_LEVEL as usize) + 1];
        let mut remaps = Vec::with_capacity(lines.len());
        let mut old_off = 0usize;

        for (i, line) in lines.iter().enumerate() {
            if i > 0 {
                out.push('\n');
                old_off += 1;
            }
            let line_start = old_off;
            let stripped = strip_visual_list_prefix(line);
            let old_prefix_len = line.len() - stripped.len();
            let old_prefix_end = line_start + old_prefix_len;
            let target_mode = self.line_lists.get(&i).copied();
            let level = self.line_list_level(i);

            let new_prefix = match target_mode {
                Some(1) => {
                    num_counters.fill(0);
                    let indent = "  ".repeat(level as usize);
                    let bullet = format_unordered_marker(level);
                    format!("{indent}{bullet} ")
                }
                Some(2) => {
                    let lvl_idx = level as usize;
                    for slot in &mut num_counters[lvl_idx + 1..] {
                        *slot = 0;
                    }
                    num_counters[lvl_idx] += 1;
                    let indent = "  ".repeat(lvl_idx);
                    let marker = format_ordered_marker(level, num_counters[lvl_idx]);
                    format!("{indent}{marker} ")
                }
                _ => {
                    num_counters.fill(0);
                    String::new()
                }
            };

            let new_line_start = out.len();
            out.push_str(&new_prefix);
            let new_body_start = out.len();
            out.push_str(stripped);
            let old_end_incl_nl = line_start + line.len() + usize::from(i + 1 < lines.len());

            remaps.push(LineRemap {
                old_line_start: line_start,
                old_prefix_end,
                old_end_incl_nl,
                new_body_start,
            });
            let _ = new_line_start;
            old_off += line.len();
        }

        // Remap every rich span across preserved line bodies + trailing '\n' without ever styling prefixes.
        let old_spans = std::mem::take(&mut self.spans);
        let mut next_spans = Vec::with_capacity(old_spans.len() + 2);
        for sp in old_spans {
            let mut idx = remaps.partition_point(|r| r.old_end_incl_nl <= sp.start);
            while idx < remaps.len() {
                let r = &remaps[idx];
                if r.old_line_start >= sp.end {
                    break;
                }
                let seg_s = sp.start.max(r.old_prefix_end);
                let seg_e = sp.end.min(r.old_end_incl_nl);
                if seg_s < seg_e {
                    let ns = r.new_body_start + (seg_s - r.old_prefix_end);
                    let ne = r.new_body_start + (seg_e - r.old_prefix_end);
                    next_spans.push(RichSpan {
                        start: ns,
                        end: ne,
                        style: sp.style.clone(),
                    });
                }
                idx += 1;
            }
        }
        self.spans = next_spans;
        self.normalize_spans(out.len());

        let map_cursor = |pos: usize| -> usize {
            if remaps.is_empty() {
                return 0;
            }
            let idx = remaps
                .partition_point(|r| r.old_end_incl_nl <= pos)
                .min(remaps.len() - 1);
            let r = &remaps[idx];
            if pos <= r.old_prefix_end {
                r.new_body_start
            } else {
                r.new_body_start + (pos.min(r.old_end_incl_nl) - r.old_prefix_end)
            }
        };

        let new_sel_start = map_cursor(clamp_char_boundary(text, range.start));
        let new_sel_end = map_cursor(clamp_char_boundary(text, range.end));
        let clamped_s = clamp_char_boundary(&out, new_sel_start);
        let clamped_e = clamp_char_boundary(&out, new_sel_end.max(clamped_s));
        (out, clamped_s..clamped_e)
    }

    /// Toggle list formatting directly in text (`• ` / `1. `, nested `a.` / `i.` / `A.` / `I.`)
    /// while keeping spans and nested levels synced.
    pub fn toggle_line_list_in_text(
        &mut self,
        text: &str,
        range: Range<usize>,
        mode: u8,
    ) -> (String, Range<usize>) {
        let (l0, l1) = Self::lines_for_range(text, range.clone());
        let all_on = (l0..=l1).all(|l| self.line_lists.get(&l) == Some(&mode));

        for l in l0..=l1 {
            if all_on {
                self.line_lists.remove(&l);
                self.line_list_levels.remove(&l);
            } else {
                self.line_lists.insert(l, mode);
                self.line_list_levels.entry(l).or_insert(0);
            }
        }

        self.list_mode = if all_on { None } else { Some(mode) };
        self.list_level = if all_on { 0 } else { self.line_list_level(l0) };
        self.rebuild_list_text_and_selection(text, range)
    }

    /// Adjust nested list indentation level (`delta` = `+1` for Tab, `-1` for Shift+Tab)
    /// across lines in `range`, preserving spans and renumbering nested ordered lists.
    pub fn indent_list_in_text(
        &mut self,
        text: &str,
        range: Range<usize>,
        delta: i8,
    ) -> (String, Range<usize>) {
        let (l0, l1) = Self::lines_for_range(text, range.clone());
        let mut any_list = false;
        for l in l0..=l1 {
            if self.line_lists.contains_key(&l) {
                any_list = true;
                let cur = self.line_list_level(l) as i16;
                let next = (cur + delta as i16).clamp(0, MAX_LIST_LEVEL as i16) as u8;
                if next == 0 {
                    self.line_list_levels.remove(&l);
                } else {
                    self.line_list_levels.insert(l, next);
                }
            }
        }
        if !any_list {
            return (text.to_string(), range);
        }
        self.list_level = self.line_list_level(l0);
        self.rebuild_list_text_and_selection(text, range)
    }

    /// Continue or exit a list item when inserting a newline (`Shift+Enter` / `Enter` in list mode).
    /// Returns `Some((new_text, new_cursor))` if `cursor` was on a list line, or `None` otherwise.
    pub fn continue_list_on_newline(
        &mut self,
        text: &str,
        cursor: usize,
    ) -> Option<(String, usize)> {
        let cur = clamp_char_boundary(text, cursor);
        let (line_idx, _) = Self::lines_for_range(text, cur..cur);
        let mode = self.line_lists.get(&line_idx).copied()?;
        let level = self.line_list_level(line_idx);

        let line_start = text[..cur].rfind('\n').map_or(0, |p| p + 1);
        let line_end = text[cur..].find('\n').map_or(text.len(), |p| cur + p);
        let line = &text[line_start..line_end];
        let body = strip_visual_list_prefix(line);

        if body.trim().is_empty() {
            // Empty list item: exit list mode cleanly on this line.
            self.line_lists.remove(&line_idx);
            self.line_list_levels.remove(&line_idx);
            self.list_mode = None;
            self.list_level = 0;
            let (out, nsel) = self.rebuild_list_text_and_selection(text, line_start..line_start);
            return Some((out, nsel.start));
        }

        let mut split_text = String::with_capacity(text.len() + 16);
        split_text.push_str(&text[..cur]);
        split_text.push('\n');
        split_text.push_str(&text[cur..]);

        // Shift existing lines below `line_idx` down by 1 and duplicate `(mode, level)` onto `line_idx + 1`.
        let old_lists = std::mem::take(&mut self.line_lists);
        let old_levels = std::mem::take(&mut self.line_list_levels);
        for (l, m) in old_lists {
            let lvl = old_levels.get(&l).copied().unwrap_or(0);
            let target_l = if l > line_idx { l + 1 } else { l };
            self.line_lists.insert(target_l, m);
            if lvl > 0 {
                self.line_list_levels.insert(target_l, lvl);
            }
        }
        self.line_lists.insert(line_idx + 1, mode);
        if level > 0 {
            self.line_list_levels.insert(line_idx + 1, level);
        }
        self.list_mode = Some(mode);
        self.list_level = level;

        let new_line_start = cur + 1;
        let (out, _) =
            self.rebuild_list_text_and_selection(&split_text, new_line_start..new_line_start);
        // Position cursor right after the newly inserted list prefix on `line_idx + 1`.
        let next_line_start = out
            .match_indices('\n')
            .nth(line_idx)
            .map_or(0, |(idx, _)| idx + 1);
        let next_line_end = out[next_line_start..]
            .find('\n')
            .map_or(out.len(), |p| next_line_start + p);
        let next_line = &out[next_line_start..next_line_end];
        let next_body = strip_visual_list_prefix(next_line);
        let prefix_len = next_line.len() - next_body.len();
        Some((out, next_line_start + prefix_len))
    }

    /// Generate typed UTF-16 [`RtfStyleSpan`] items from spans and per-line lists in `O(N + S log S)`.
    pub fn to_rtf_style_spans(&self, text: &str) -> Vec<RtfStyleSpan> {
        if text.is_empty() {
            return Vec::new();
        }
        let mut styles = Vec::new();

        let mut resolved: Vec<(usize, usize, String)> = Vec::with_capacity(self.spans.len());
        for sp in &self.spans {
            let s = clamp_char_boundary(text, sp.start);
            let e = clamp_char_boundary(text, sp.end);
            if s >= e {
                continue;
            }
            let tok = sp.style.to_zalo_token_string();
            if tok.is_empty() {
                continue;
            }
            resolved.push((s, e, tok));
        }

        if !resolved.is_empty() {
            resolved.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let has_overlap = resolved.windows(2).any(|w| w[0].1 > w[1].0);
            if !has_overlap {
                let mut cursor_byte = 0usize;
                let mut cursor_u16 = 0usize;
                for (s, e, tok) in resolved {
                    cursor_u16 += text[cursor_byte..s].encode_utf16().count();
                    let u16_len = text[s..e].encode_utf16().count();
                    cursor_byte = e;
                    let u16_start = cursor_u16;
                    cursor_u16 += u16_len;
                    if u16_len > 0 {
                        styles.push(RtfStyleSpan {
                            start: u16_start,
                            len: u16_len,
                            st: tok,
                        });
                    }
                }
            } else {
                // Build O(N) byte-to-UTF-16 prefix offsets once for overlapping span sets.
                let mut u16_at = vec![0usize; text.len() + 1];
                let mut acc = 0usize;
                let mut prev = 0usize;
                for (idx, ch) in text.char_indices() {
                    for slot in &mut u16_at[prev..=idx] {
                        *slot = acc;
                    }
                    acc += ch.len_utf16();
                    prev = idx + ch.len_utf8();
                }
                for slot in &mut u16_at[prev..] {
                    *slot = acc;
                }
                for (s, e, tok) in resolved {
                    let u16_start = u16_at[s];
                    let u16_len = u16_at[e].saturating_sub(u16_start);
                    if u16_len > 0 {
                        styles.push(RtfStyleSpan {
                            start: u16_start,
                            len: u16_len,
                            st: tok,
                        });
                    }
                }
            }
        }

        if !self.line_lists.is_empty() {
            let mut off = 0usize;
            for (line_idx, line) in text.split('\n').enumerate() {
                let l16 = line.encode_utf16().count();
                if l16 > 0
                    && let Some(&lm) = self.line_lists.get(&line_idx)
                {
                    let lvl = self.line_list_level(line_idx);
                    let st = if lvl > 0 {
                        let ind = indent_from_list_level(lvl);
                        format!("lst_{lm},ind_{ind}")
                    } else {
                        format!("lst_{lm}")
                    };
                    styles.push(RtfStyleSpan {
                        start: off,
                        len: l16,
                        st,
                    });
                }
                off += l16 + 1;
            }
        }

        styles
    }

    /// Compile input text into `(clean_text, adjusted_fmt)` with visual list prefixes stripped
    /// and byte-offset rich spans remapped onto `clean_text`.
    pub(crate) fn compile_for_send_parts(&self, raw: &str) -> (String, ComposerFmt) {
        if self.line_lists.is_empty() {
            return (raw.to_string(), self.clone());
        }
        let mut clean = String::with_capacity(raw.len());
        let mut removals: Vec<(usize, usize)> = Vec::new();
        let mut old_off = 0usize;
        for (i, line) in raw.split('\n').enumerate() {
            if i > 0 {
                clean.push('\n');
                old_off += 1;
            }
            if self.line_lists.contains_key(&i) {
                let stripped = strip_visual_list_prefix(line);
                let rem_len = line.len() - stripped.len();
                if rem_len > 0 {
                    removals.push((old_off, old_off + rem_len));
                }
                clean.push_str(stripped);
            } else {
                clean.push_str(line);
            }
            old_off += line.len();
        }

        let mut cum_removed = Vec::with_capacity(removals.len());
        let mut total_removed = 0usize;
        for &(rs, re) in &removals {
            total_removed += re - rs;
            cum_removed.push(total_removed);
        }

        let map_pos = |pos: usize| -> usize {
            let idx = removals.partition_point(|&(rs, _)| rs < pos);
            if idx == 0 {
                return pos;
            }
            let (rs, re) = removals[idx - 1];
            let prior = if idx >= 2 { cum_removed[idx - 2] } else { 0 };
            let shift = if pos >= re {
                cum_removed[idx - 1]
            } else {
                prior + (pos - rs)
            };
            pos.saturating_sub(shift)
        };

        let mut adjusted = self.clone();
        adjusted.spans = self
            .spans
            .iter()
            .filter_map(|sp| {
                let ns = map_pos(sp.start);
                let ne = map_pos(sp.end);
                if ns < ne {
                    Some(RichSpan {
                        start: ns,
                        end: ne,
                        style: sp.style.clone(),
                    })
                } else {
                    None
                }
            })
            .collect();
        adjusted.normalize_spans(clean.len());
        (clean, adjusted)
    }

    /// Compile input text into `(clean_text, Vec<RtfStyleSpan>)`.
    pub fn compile_for_send_typed(&self, raw: &str) -> (String, Vec<RtfStyleSpan>) {
        let (clean, adjusted) = self.compile_for_send_parts(raw);
        let styles = adjusted.to_rtf_style_spans(&clean);
        (clean, styles)
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::stores::composer_fmt::FmtOp;

    #[test]
    fn per_selection_colors_and_styles_do_not_overwrite_other_words() {
        let mut fmt = ComposerFmt::default();
        let text = "Hello Rust World";
        fmt.apply_op_to_range(text, 0..5, FmtOp::SetColor(Some("db342e".into())));
        let r_start = text.find("Rust").unwrap();
        let r_end = r_start + "Rust".len();
        fmt.apply_op_to_range(text, r_start..r_end, FmtOp::ToggleBold);
        fmt.apply_op_to_range(text, r_start..r_end, FmtOp::SetColor(Some("15a85f".into())));

        let spans = fmt.to_rtf_style_spans(text);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].start, 0);
        assert_eq!(spans[0].len, 5);
        assert_eq!(spans[0].st, "c_db342e");
        assert_eq!(spans[1].start, 6);
        assert_eq!(spans[1].len, 4);
        assert_eq!(spans[1].st, "b,c_15a85f");
    }

    #[test]
    fn typing_style_only_applies_to_newly_typed_text_and_per_line_lists_are_independent() {
        let mut fmt = ComposerFmt::default();
        fmt.sync_text_edit("", "Line 1");
        assert!(fmt.to_rtf_style_spans("Line 1").is_empty());

        fmt.apply_op_to_range("Line 1", 6..6, FmtOp::ToggleBold);
        assert!(fmt.to_rtf_style_spans("Line 1").is_empty());

        fmt.sync_text_edit("Line 1", "Line 1\nLine 2");
        let l2_start = "Line 1\n".len();
        fmt.toggle_line_list("Line 1\nLine 2", 0..0, 1);
        fmt.toggle_line_list("Line 1\nLine 2", l2_start..l2_start, 2);

        let spans = fmt.to_rtf_style_spans("Line 1\nLine 2");
        assert!(
            spans
                .iter()
                .any(|s| s.start == 0 && s.len == 6 && s.st == "lst_1")
        );
        assert!(
            spans
                .iter()
                .any(|s| s.start == 7 && s.len == 6 && s.st == "lst_2")
        );
        assert!(
            spans
                .iter()
                .any(|s| s.start == 6 && s.len == 7 && s.st == "b")
        );
    }

    #[test]
    fn compile_for_send_typed_strips_visual_list_prefixes_and_shifts_spans() {
        let mut fmt = ComposerFmt::default();
        let raw = "• Item one";
        fmt.line_lists.insert(0, 1);
        let item_start = raw.find("Item").unwrap();
        fmt.apply_op_to_range(raw, item_start..item_start + 4, FmtOp::ToggleBold);
        let (clean, spans) = fmt.compile_for_send_typed(raw);
        assert_eq!(clean, "Item one");
        assert!(
            spans
                .iter()
                .any(|s| s.start == 0 && s.len == 4 && s.st == "b")
        );
        assert!(
            spans
                .iter()
                .any(|s| s.start == 0 && s.len == 8 && s.st == "lst_1")
        );
    }

    #[test]
    fn compile_for_send_typed_scales_linearly_with_many_list_items_and_spans() {
        let mut fmt = ComposerFmt::default();
        let mut raw = String::new();
        let mut off = 0usize;
        for i in 0..2000usize {
            if i > 0 {
                raw.push('\n');
                off += 1;
            }
            let line = "• bold item";
            fmt.line_lists.insert(i, 1);
            fmt.spans.push(RichSpan {
                start: off + "• ".len(),
                end: off + "• bold".len(),
                style: crate::stores::composer_fmt::RichTextStyle {
                    bold: true,
                    ..Default::default()
                },
            });
            raw.push_str(line);
            off += line.len();
        }
        let (clean, spans) = fmt.compile_for_send_typed(&raw);
        assert_eq!(clean.lines().count(), 2000);
        assert_eq!(spans.len(), 4000);
        assert_eq!(spans[0].start, 0);
        assert_eq!(spans[0].len, 4);
    }

    #[test]
    fn nested_list_levels_tab_shift_tab_and_shift_enter_progress_and_compile() {
        let mut fmt = ComposerFmt::default();
        let (t1, s1) = fmt.toggle_line_list_in_text("Top", 3..3, 2);
        assert_eq!(t1, "1. Top");

        let (t2, c2) = fmt
            .continue_list_on_newline(&t1, s1.end)
            .expect("continue list");
        assert_eq!(t2, "1. Top\n2. ");
        let (t3, s3) = fmt.indent_list_in_text(&t2, c2..c2, 1);
        assert_eq!(t3, "1. Top\n  a. ");

        let (t4, c4) = fmt
            .continue_list_on_newline(&format!("{t3}Sub"), s3.end + 3)
            .expect("continue sub");
        assert_eq!(t4, "1. Top\n  a. Sub\n  b. ");
        let (t5, _) = fmt.indent_list_in_text(&t4, c4..c4, 1);
        assert_eq!(t5, "1. Top\n  a. Sub\n    i. ");

        let (clean, spans) = fmt.compile_for_send_typed(&format!("{t5}Deep"));
        assert_eq!(clean, "Top\nSub\nDeep");
        assert!(spans.iter().any(|s| s.st == "lst_2"));
        assert!(spans.iter().any(|s| s.st == "lst_2,ind_16"));
        assert!(spans.iter().any(|s| s.st == "lst_2,ind_32"));
    }

    #[test]
    fn multiline_rich_spans_survive_toggle_indent_and_newline_with_utf8() {
        let mut fmt = ComposerFmt::default();
        let raw = "Chào bạn\nThế giới";
        let line1_end = "Chào bạn".len();
        let line2_start = line1_end + 1;
        fmt.apply_op_to_range(raw, 0..line1_end, FmtOp::ToggleBold);
        fmt.apply_op_to_range(raw, line2_start..raw.len(), FmtOp::ToggleItalic);
        // Active typing style must NOT leak onto inserted list prefixes!
        fmt.underline = true;

        let (t1, sel1) = fmt.toggle_line_list_in_text(raw, 0..raw.len(), 2);
        assert_eq!(t1, "1. Chào bạn\n2. Thế giới");
        assert!(fmt.spans.iter().any(|sp| {
            &t1[sp.start..sp.end] == "Chào bạn" && sp.style.bold && !sp.style.underline
        }));
        assert!(fmt.spans.iter().any(|sp| {
            &t1[sp.start..sp.end] == "Thế giới" && sp.style.italic && !sp.style.underline
        }));
        assert!(fmt.spans.iter().all(|sp| {
            !&t1[sp.start..sp.end].contains("1. ") && !&t1[sp.start..sp.end].contains("2. ")
        }));

        // Indent line 1 to level 1 (renumbering line 2 to `1. ` or keeping level 0 at `1. `)
        let l1_cursor = t1.find("Chào").unwrap();
        let (t2, _) = fmt.indent_list_in_text(&t1, l1_cursor..l1_cursor, 1);
        assert_eq!(t2, "  a. Chào bạn\n1. Thế giới");
        assert!(
            fmt.spans
                .iter()
                .any(|sp| &t2[sp.start..sp.end] == "Chào bạn" && sp.style.bold)
        );
        assert!(
            fmt.spans
                .iter()
                .any(|sp| &t2[sp.start..sp.end] == "Thế giới" && sp.style.italic)
        );

        let (t3, _) = fmt
            .continue_list_on_newline(&t2, t2.len())
            .expect("continue list");
        assert_eq!(t3, "  a. Chào bạn\n1. Thế giới\n2. ");
        assert!(
            fmt.spans
                .iter()
                .any(|sp| &t3[sp.start..sp.end] == "Chào bạn" && sp.style.bold)
        );
        assert!(
            fmt.spans
                .iter()
                .any(|sp| &t3[sp.start..sp.end] == "Thế giới" && sp.style.italic)
        );
        let _ = sel1;
    }
}
