//! Scoped GPUI entity store for modals, popovers, lightbox, image rotation, toast, hover, and layout navigation.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, EventEmitter, RenderImage};
use zalo_domain::events::SecurityWarningKind;
use zalo_domain::model as domain;

use super::doc_preview::DocumentPreviewSession;
use super::types::{
    ActiveMenu, ActiveModal, AppEvent, ContactsTab, GroupInvitePreviewState, LightboxState,
    MainTab, MediaRotation, SidebarFilter, ToastState,
};

pub const POLL_RESOLVED_PROFILES_CAP: usize = 512;

#[derive(Debug)]
pub struct OverlayStore {
    pub active_modal: Option<ActiveModal>,
    pub active_menu: Option<ActiveMenu>,
    pub lightbox: Option<LightboxState>,
    pub lightbox_gen: u64,
    pub video_cache_dirs: (PathBuf, PathBuf),
    pub media_rot: MediaRotation,
    pub hovered_msg_idx: Option<usize>,
    pub hovered_msg_gen: u64,
    pub toast: ToastState,
    pub viewport: (f64, f64),
    pub compact_layout: bool,
    pub compact_sidebar_open: bool,
    /// Desktop focus mode (`Cmd+B` / `Ctrl+B`): collapses rail & sidebar so chat expands edge-to-edge.
    pub sidebar_collapsed: bool,
    pub dock_reveal_mode: domain::settings::DockRevealMode,
    pub dock_pill_y_ratio: f32,
    pub dock_peek_open: bool,
    pub toggle_main_window_pending: bool,
    pub security_warning: Option<(SecurityWarningKind, String)>,
    pub sidebar_drawer_gen: u64,
    pub info_drawer_gen: u64,
    pub rail_tab: MainTab,
    pub side_tab: SidebarFilter,
    pub contacts_tab: ContactsTab,
    pub poll_copy_detail: String,
    pub media_cache_rev: u64,

    // Reaction detail cache moved out of `ui/menu.rs` global statics:
    pub react_filter: Option<(usize, String)>,
    pub react_profiles: HashMap<String, domain::UserMini>,
    pub react_last_fetch: String,
    pub react_uid_cooldowns: HashMap<String, std::time::Instant>,

    // Poll detail caches guarded by session snapshot and request sequence:
    pub poll_events_key: (String, i64, u64),
    pub poll_events_seq: u64,
    pub poll_events_cache: Vec<domain::PollEvent>,
    pub poll_profile_fetch_key: String,
    pub poll_profiles_seq: u64,
    pub poll_resolved_profiles: HashMap<String, domain::UserMini>,

    // Forward modal message snapshot so thread changes cannot hijack batch sends:
    pub forward_snapshot: Option<(String, Vec<domain::Message>)>,

    // Scoped document preview modal state & session-only LRU cache:
    pub doc_preview: DocumentPreviewSession,

    // In-app group invite link preview & join modal state:
    pub group_invite_preview: GroupInvitePreviewState,

    // Deferred group invite URL awaiting login / unlock before opening preview:
    pub pending_invite_link: Option<String>,

    // Timestamp of first macOS Cmd+Q press when double-press confirmation is armed:
    pub macos_quit_armed_at: Option<std::time::Instant>,
}

impl Default for OverlayStore {
    fn default() -> Self {
        Self::new()
    }
}

impl EventEmitter<AppEvent> for OverlayStore {}

impl OverlayStore {
    pub fn new() -> Self {
        Self {
            active_modal: None,
            active_menu: None,
            lightbox: None,
            lightbox_gen: 0,
            video_cache_dirs: (PathBuf::new(), PathBuf::new()),
            media_rot: MediaRotation::default(),
            hovered_msg_idx: None,
            hovered_msg_gen: 0,
            toast: ToastState::default(),
            viewport: (1180.0, 780.0),
            compact_layout: false,
            compact_sidebar_open: false,
            sidebar_collapsed: false,
            dock_reveal_mode: domain::settings::DockRevealMode::Click,
            dock_pill_y_ratio: 0.45,
            dock_peek_open: false,
            toggle_main_window_pending: false,
            security_warning: None,
            sidebar_drawer_gen: 0,
            info_drawer_gen: 0,
            rail_tab: MainTab::Messages,
            side_tab: SidebarFilter::All,
            contacts_tab: ContactsTab::Friends,
            poll_copy_detail: String::new(),
            media_cache_rev: 0,
            react_filter: None,
            react_profiles: HashMap::new(),
            react_last_fetch: String::new(),
            react_uid_cooldowns: HashMap::new(),
            poll_events_key: (String::new(), 0, 0),
            poll_events_seq: 0,
            poll_events_cache: Vec::new(),
            poll_profile_fetch_key: String::new(),
            poll_profiles_seq: 0,
            poll_resolved_profiles: HashMap::new(),
            forward_snapshot: None,
            doc_preview: DocumentPreviewSession::new(),
            group_invite_preview: GroupInvitePreviewState::default(),
            pending_invite_link: None,
            macos_quit_armed_at: None,
        }
    }

    pub fn bump_lightbox_gen(&mut self) -> u64 {
        self.lightbox_gen = self.lightbox_gen.wrapping_add(1);
        self.lightbox_gen
    }

    pub fn close_popovers(&mut self) {
        self.active_menu = None;
    }

    pub fn close_overlay_modals(&mut self) {
        self.close_popovers();
        if self.lightbox.take().is_some() {
            self.bump_lightbox_gen();
        }
        self.active_modal = None;
        self.forward_snapshot = None;
        self.clear_poll_detail_caches();
        self.doc_preview.close_active();
        self.reset_group_invite_preview();
    }

    pub fn has_any_overlay(&self) -> bool {
        self.lightbox.is_some() || self.active_menu.is_some() || self.active_modal.is_some()
    }

    pub fn open_modal(&mut self, modal: ActiveModal) {
        if !matches!(modal, ActiveModal::DocumentPreview) {
            self.doc_preview.close_active();
        }
        if !matches!(modal, ActiveModal::Forward { .. }) {
            self.forward_snapshot = None;
        }
        if !matches!(modal, ActiveModal::PollDetail { .. }) {
            self.clear_poll_detail_caches();
        }
        if !matches!(modal, ActiveModal::GroupInvitePreview) {
            self.reset_group_invite_preview();
        }
        self.active_modal = Some(modal);
    }

    pub fn close_modal(&mut self) {
        self.active_modal = None;
        self.forward_snapshot = None;
        self.clear_poll_detail_caches();
        self.doc_preview.close_active();
        self.reset_group_invite_preview();
    }

    pub fn reset_group_invite_preview(&mut self) {
        let next_seq = self.group_invite_preview.seq.wrapping_add(1);
        self.group_invite_preview = GroupInvitePreviewState {
            seq: next_seq,
            ..Default::default()
        };
    }

    pub fn set_media_rot(&mut self, key: &str, deg: u32) {
        self.media_rot.set(key, deg);
    }

    pub fn media_rot_of(&self, key: &str) -> u32 {
        self.media_rot.get(key)
    }

    pub fn clear_reaction_detail_caches(&mut self) {
        self.react_filter = None;
        self.react_profiles.clear();
        self.react_last_fetch.clear();
        self.react_uid_cooldowns.clear();
    }

    pub fn clear_poll_detail_caches(&mut self) {
        self.poll_events_key = (String::new(), 0, 0);
        self.poll_events_seq = self.poll_events_seq.wrapping_add(1);
        self.poll_events_cache.clear();
        self.poll_profile_fetch_key.clear();
        self.poll_profiles_seq = self.poll_profiles_seq.wrapping_add(1);
        self.poll_resolved_profiles.clear();
    }

    /// Cache a resolved poll voter profile up to `POLL_RESOLVED_PROFILES_CAP`.
    pub fn cache_poll_resolved_profile(&mut self, uid: String, profile: domain::UserMini) -> bool {
        if uid.is_empty()
            || (!self.poll_resolved_profiles.contains_key(&uid)
                && self.poll_resolved_profiles.len() >= POLL_RESOLVED_PROFILES_CAP)
        {
            return false;
        }
        self.poll_resolved_profiles.insert(uid, profile);
        true
    }

    pub fn sync_dock_from_settings(&mut self, settings: &domain::settings::ShellSettings) {
        self.sidebar_collapsed = settings.sidebar_collapsed;
        self.dock_reveal_mode = settings.dock_reveal_mode;
        self.dock_pill_y_ratio = if settings.dock_pill_y_ratio.is_finite() {
            settings.dock_pill_y_ratio.clamp(0.05, 0.95)
        } else {
            0.45
        };
        if !self.sidebar_collapsed && !self.compact_layout {
            self.dock_peek_open = false;
        }
    }

    pub fn request_toggle_main_window(&mut self, cx: &mut Context<Self>) {
        self.toggle_main_window_pending = true;
        cx.emit(AppEvent::StateChanged);
        cx.notify();
    }

    pub fn take_toggle_main_window_request(&mut self) -> bool {
        std::mem::take(&mut self.toggle_main_window_pending)
    }

    pub fn set_security_warning(
        &mut self,
        kind: SecurityWarningKind,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.security_warning = Some((kind, message.into()));
        cx.notify();
    }

    pub fn dismiss_security_warning(&mut self, cx: &mut Context<Self>) {
        if self.security_warning.take().is_some() {
            cx.notify();
        }
    }

    pub fn show_toast(&mut self, msg: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.toast.message = msg.into();
        self.toast.error = error;
        self.toast.seq = self.toast.seq.wrapping_add(1);
        let started = self.toast.seq;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(3200))
                .await;
            let _ = this.update(cx, |store, cx| {
                if store.toast.seq == started {
                    store.toast.message.clear();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn reset(&mut self) -> Vec<Arc<RenderImage>> {
        self.close_overlay_modals();
        self.bump_lightbox_gen();
        self.hovered_msg_idx = None;
        self.hovered_msg_gen = self.hovered_msg_gen.wrapping_add(1);
        self.rail_tab = MainTab::Messages;
        self.side_tab = SidebarFilter::All;
        self.contacts_tab = ContactsTab::Friends;
        self.poll_copy_detail.clear();
        self.compact_sidebar_open = false;
        self.sidebar_collapsed = false;
        self.dock_peek_open = false;
        self.toggle_main_window_pending = false;
        self.security_warning = None;
        self.clear_reaction_detail_caches();
        self.clear_poll_detail_caches();
        self.forward_snapshot = None;
        self.media_rot.clear();
        self.toast.message.clear();
        self.toast.error = false;
        self.toast.seq = self.toast.seq.wrapping_add(1);
        self.macos_quit_armed_at = None;
        self.pending_invite_link = None;
        self.reset_group_invite_preview();
        self.doc_preview.drain_cache_and_pending()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_decode::render_image_from_rgba;
    use crate::stores::doc_preview::{CachedDocumentPreview, CachedPdfPage, DocumentPreviewPhase};

    fn test_image(w: u32, h: u32) -> Arc<RenderImage> {
        let rgba = vec![180u8; (w as usize) * (h as usize) * 4];
        render_image_from_rgba(w, h, rgba).expect("valid rgba")
    }

    #[test]
    fn overlay_reset_clears_modals_menus_lightbox_and_tabs() {
        let mut o = OverlayStore::new();
        o.open_modal(ActiveModal::Sync);
        o.active_menu = Some(ActiveMenu::ChatHeader);
        o.lightbox = Some(LightboxState::default());
        o.rail_tab = MainTab::Contacts;
        o.side_tab = SidebarFilter::Groups;
        o.contacts_tab = ContactsTab::Requests;
        o.hovered_msg_idx = Some(4);
        o.react_last_fetch = "m1".into();
        assert!(o.has_any_overlay());

        let drops = o.reset();
        assert!(drops.is_empty());
        assert!(!o.has_any_overlay());
        assert_eq!(o.rail_tab, MainTab::Messages);
        assert_eq!(o.side_tab, SidebarFilter::All);
        assert_eq!(o.contacts_tab, ContactsTab::Friends);
        assert!(o.hovered_msg_idx.is_none());
        assert!(o.react_last_fetch.is_empty());
    }

    #[test]
    fn overlay_doc_preview_lifecycle_invalidates_seq_and_drains_images() {
        let mut o = OverlayStore::new();
        let doc = Arc::new(CachedDocumentPreview::Pdf {
            total_pages: 2,
            pages: vec![
                CachedPdfPage {
                    width: 16,
                    height: 16,
                    image: test_image(16, 16),
                },
                CachedPdfPage {
                    width: 16,
                    height: 16,
                    image: test_image(16, 16),
                },
            ],
            page_texts: vec!["p1".into(), "p2".into()],
            truncated_pages: false,
        });
        assert!(
            o.doc_preview
                .cache
                .insert("k1".into(), Arc::clone(&doc))
                .is_empty()
        );
        o.doc_preview.req_seq = 3;
        o.doc_preview.source = Some(domain::DocumentSource {
            cache_key: "k1".into(),
            title: "spec.pdf".into(),
            url: "https://cdn.zdn.vn/spec.pdf".into(),
            local_path: None,
            declared_size: Some(1024),
            kind: domain::DocumentKind::Pdf,
        });
        o.doc_preview.phase = DocumentPreviewPhase::Ready(doc);
        o.open_modal(ActiveModal::DocumentPreview);

        // `has_any_overlay` must cover DocumentPreview for Escape handling.
        assert!(o.has_any_overlay());
        // Opening DocumentPreview keeps req_seq intact.
        assert_eq!(o.doc_preview.req_seq, 3);

        // Opening another modal closes active doc preview and increments req_seq.
        o.open_modal(ActiveModal::Sync);
        assert_eq!(o.doc_preview.req_seq, 4);
        assert!(o.doc_preview.source.is_none());
        assert!(matches!(o.doc_preview.phase, DocumentPreviewPhase::Idle));

        // Re-open and test close_modal().
        o.open_modal(ActiveModal::DocumentPreview);
        assert!(o.has_any_overlay());
        o.close_modal();
        assert_eq!(o.doc_preview.req_seq, 5);
        assert!(!o.has_any_overlay());

        // Reset advances req_seq and drains cached RenderImages for GPU cleanup.
        let drops = o.reset();
        assert_eq!(o.doc_preview.req_seq, 6);
        assert_eq!(drops.len(), 2);
        assert!(o.doc_preview.cache.is_empty());

        // close_overlay_modals clears menus, lightbox, active modal, and advances req_seq.
        o.active_menu = Some(ActiveMenu::ChatHeader);
        o.lightbox = Some(LightboxState::default());
        o.open_modal(ActiveModal::DocumentPreview);
        o.close_overlay_modals();
        assert!(!o.has_any_overlay());
        assert_eq!(o.doc_preview.req_seq, 7);
    }

    #[test]
    fn non_action_close_paths_queue_uncached_oversized_render_images() {
        let mut o = OverlayStore::new();
        let make_oversized = || {
            Arc::new(CachedDocumentPreview::Pdf {
                total_pages: 4,
                pages: (0..4)
                    .map(|_| CachedPdfPage {
                        width: 2048,
                        height: 2048,
                        image: test_image(2048, 2048),
                    })
                    .collect(),
                page_texts: vec!["p".into(); 4],
                truncated_pages: false,
            })
        };

        // 1. close_overlay_modals() populates pending_drops for uncached > 48 MiB preview.
        let doc1 = make_oversized();
        assert!(
            o.doc_preview
                .cache
                .insert("over1".into(), Arc::clone(&doc1))
                .is_empty()
        );
        o.doc_preview.phase = DocumentPreviewPhase::Ready(doc1);
        o.open_modal(ActiveModal::DocumentPreview);
        assert!(!o.doc_preview.has_pending_drops());
        o.close_overlay_modals();
        assert!(o.doc_preview.has_pending_drops());
        let drained1 = o.doc_preview.take_pending_drops();
        assert_eq!(drained1.len(), 4);
        assert!(!o.doc_preview.has_pending_drops());

        // 2. open_modal(ActiveModal::Profile) populates pending_drops.
        let doc2 = make_oversized();
        o.doc_preview.phase = DocumentPreviewPhase::Ready(doc2);
        o.open_modal(ActiveModal::DocumentPreview);
        o.open_modal(ActiveModal::Profile);
        assert!(o.doc_preview.has_pending_drops());
        let drained2 = o.doc_preview.take_pending_drops();
        assert_eq!(drained2.len(), 4);
        assert!(!o.doc_preview.has_pending_drops());

        // 3. close_modal() populates pending_drops.
        let doc3 = make_oversized();
        o.doc_preview.phase = DocumentPreviewPhase::Ready(doc3);
        o.open_modal(ActiveModal::DocumentPreview);
        o.close_modal();
        assert!(o.doc_preview.has_pending_drops());
        let drained3 = o.doc_preview.take_pending_drops();
        assert!(drained3.len() == 4);
        assert!(!o.doc_preview.has_pending_drops());
    }

    #[test]
    fn overlay_reset_and_modal_close_scrub_forward_snapshot_toast_rot_and_poll_profiles() {
        let mut o = OverlayStore::new();
        o.forward_snapshot = Some(("t1".into(), vec![domain::Message::default()]));
        o.set_media_rot("img:1", 90);
        o.toast.message = "sensitive toast".into();
        o.toast.error = true;
        for idx in 0..=POLL_RESOLVED_PROFILES_CAP {
            o.cache_poll_resolved_profile(
                format!("u{idx}"),
                domain::UserMini {
                    name: format!("u{idx}"),
                    ..Default::default()
                },
            );
        }
        assert_eq!(o.poll_resolved_profiles.len(), POLL_RESOLVED_PROFILES_CAP);

        o.open_modal(ActiveModal::Sync);
        assert!(o.forward_snapshot.is_none());
        assert!(o.poll_resolved_profiles.is_empty());

        o.forward_snapshot = Some(("t2".into(), vec![domain::Message::default()]));
        let _ = o.reset();
        assert!(o.forward_snapshot.is_none());
        assert_eq!(o.media_rot_of("img:1"), 0);
        assert!(o.toast.message.is_empty());
        assert!(!o.toast.error);
    }
}
