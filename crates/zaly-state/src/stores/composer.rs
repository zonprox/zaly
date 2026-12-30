//! Scoped GPUI entity store for the message composer draft, attachments, rich formatting, and reply target.

use std::collections::HashSet;
use std::path::PathBuf;

use gpui::EventEmitter;
use zalo_domain::model as domain;

use super::composer_fmt::ComposerFmt;
use super::types::{AppEvent, PendingAttachment};

#[derive(Debug, Default)]
pub struct ComposerStore {
    pub draft: String,
    pub pending_attachments: Vec<PendingAttachment>,
    pub composer_fmt_open: bool,
    pub composer_fmt: ComposerFmt,
    pub reply_to: Option<domain::Message>,
    pub focus_seq: u64,
    pub draft_thread_id: Option<String>,
    pub draft_save_seq: u64,
    pub tracked_paste_temps: HashSet<PathBuf>,
}

impl EventEmitter<AppEvent> for ComposerStore {}

impl ComposerStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_persistable_draft(&self) -> bool {
        !self.draft.trim().is_empty()
            || self.composer_fmt.has_rich_content()
            || self.reply_to.is_some()
    }

    pub fn serialize_fmt_json(&self) -> String {
        if !self.composer_fmt.has_any() {
            return String::new();
        }
        serde_json::to_string(&self.composer_fmt).unwrap_or_default()
    }

    pub fn serialize_quote_json(&self) -> String {
        self.reply_to
            .as_ref()
            .and_then(|m| serde_json::to_string(m).ok())
            .unwrap_or_default()
    }

    pub fn restore_fmt_json(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            self.composer_fmt.clear_content();
            return;
        }
        if let Ok(mut fmt) = serde_json::from_str::<ComposerFmt>(trimmed) {
            fmt.normalize_spans(self.draft.len());
            let total_lines = self.draft.split('\n').count();
            fmt.line_lists.retain(|&l, _| l < total_lines);
            fmt.line_list_levels
                .retain(|&l, _| l < total_lines && fmt.line_lists.contains_key(&l));
            self.composer_fmt = fmt;
        }
    }

    pub fn restore_quote_json(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            self.reply_to = None;
            return;
        }
        if let Ok(msg) = serde_json::from_str::<domain::Message>(trimmed) {
            self.reply_to = Some(msg);
        }
    }

    pub fn track_paste_temp(&mut self, path: impl Into<PathBuf>) {
        self.tracked_paste_temps.insert(path.into());
    }

    pub fn drain_tracked_paste_temps(&mut self) -> Vec<PathBuf> {
        self.tracked_paste_temps.drain().collect()
    }

    pub fn take_unreferenced_paste_temps(&mut self, candidates: &[PathBuf]) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for p in candidates {
            let p_str = p.to_string_lossy();
            let still_pending = self
                .pending_attachments
                .iter()
                .any(|a| a.path == p_str.as_ref());
            if !still_pending && self.tracked_paste_temps.remove(p) {
                out.push(p.clone());
            }
        }
        out
    }

    pub fn reset(&mut self) {
        self.draft.clear();
        self.pending_attachments.clear();
        self.composer_fmt_open = false;
        self.composer_fmt.clear();
        self.reply_to = None;
        self.draft_thread_id = None;
        self.draft_save_seq = self.draft_save_seq.wrapping_add(1);
    }
}
