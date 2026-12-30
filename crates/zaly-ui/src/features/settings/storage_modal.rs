//! Per-account Data & Storage Management modal (`StorageModalView`).

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{AnyElement, AsyncApp, Context, Entity, Render, Subscription, Window, div, px};
use gpui_component::input::{InputEvent, InputState};
use zalo_domain::i18n::t;
use zalo_domain::model::settings::ShellSettingsPatch;
use zalo_domain::model::{AccountStorageSummary, ThreadStorageRow};
use zaly_state::{ActiveModal, AppEvent, AppRegistry, actions, runtime};

use crate::design::primitives::modal_frame::modal_backdrop;
use crate::design::theme::palette_of;
use crate::design::tokens::Radius;

use super::apply_shell_patch;
use super::storage_cards::fmt_bytes_nonempty;

/// Modal dialog inspecting and cleaning per-account cached media, thumbnails, and downloads.
pub struct StorageModalView {
    pub(super) search_input: Entity<InputState>,
    pub(super) summary: Option<AccountStorageSummary>,
    pub(super) loading: bool,
    pub(super) cleaning: bool,
    was_open: bool,
    pub(super) scope: usize,
    pub(super) selected_threads: HashSet<String>,
    pub(super) select_thumbs: bool,
    pub(super) select_legacy: bool,
    load_req_seq: u64,
    last_session_gen: u64,
    _subs: Vec<Subscription>,
}

impl StorageModalView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let initial_session_gen = reg.session_gen(cx);
        let ph = t(
            lang,
            "Tìm hội thoại hoặc tên tệp…",
            "Search conversation or filename…",
        );
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub_in = cx.subscribe(&search_input, |_this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        let sub_ov = cx.observe(&reg.overlay, |_, _, cx| cx.notify());
        let sub_set = cx.observe(&reg.settings, |_, _, cx| cx.notify());
        let sub_conv = cx.observe(&reg.conversation, |_, _, cx| cx.notify());
        let sub_sess_obs = cx.observe_in(&reg.session, window, |this, sess, window, cx| {
            let s = sess.read(cx);
            if !s.logged_in || s.session_gen != this.last_session_gen {
                let cur_gen = s.session_gen;
                this.reset_for_session(cur_gen, window, cx);
                cx.notify();
            }
        });
        let sub_sess_ev = cx.subscribe_in(
            &reg.session,
            window,
            |this, sess, ev: &AppEvent, window, cx| {
                if let AppEvent::LoggedInChanged(logged_in) = ev {
                    let cur_gen = sess.read(cx).session_gen;
                    if !*logged_in || cur_gen != this.last_session_gen {
                        this.reset_for_session(cur_gen, window, cx);
                        cx.notify();
                    }
                }
            },
        );
        Self {
            search_input,
            summary: None,
            loading: false,
            cleaning: false,
            was_open: false,
            scope: 0,
            selected_threads: HashSet::new(),
            select_thumbs: false,
            select_legacy: false,
            load_req_seq: 0,
            last_session_gen: initial_session_gen,
            _subs: vec![sub_in, sub_ov, sub_set, sub_conv, sub_sess_obs, sub_sess_ev],
        }
    }

    fn reset_for_session(
        &mut self,
        next_session_gen: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_session_gen = next_session_gen;
        self.load_req_seq = self.load_req_seq.wrapping_add(1);
        self.summary = None;
        self.loading = false;
        self.cleaning = false;
        self.was_open = false;
        self.scope = 0;
        self.selected_threads.clear();
        self.select_thumbs = false;
        self.select_legacy = false;
        self.search_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
    }

    pub(super) fn locked_hidden_ids(cx: &gpui::App) -> HashSet<String> {
        let conv = AppRegistry::get(cx).conversation.read(cx);
        conv.threads
            .iter()
            .filter(|th| th.hidden && !conv.unlocked_hidden.contains(&th.id))
            .map(|th| th.id.clone())
            .collect()
    }

    pub(super) fn reload_summary(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let reg = AppRegistry::cloned(cx);
        if !reg.logged_in(cx) {
            return;
        }
        self.summary = None;
        self.selected_threads.clear();
        self.select_thumbs = false;
        self.select_legacy = false;
        self.loading = true;
        self.load_req_seq = self.load_req_seq.wrapping_add(1);
        let req_seq = self.load_req_seq;
        let guard = reg.session_guard(cx);
        cx.notify();
        let this = cx.weak_entity();
        actions::media::load_storage_summary(
            move |res_opt, cx| {
                let (valid_session, effective_uid, hidden_ids) = {
                    let s = reg.session.read(cx);
                    (
                        guard.is_valid(s),
                        s.effective_uid().to_string(),
                        Self::locked_hidden_ids(cx),
                    )
                };
                let _ = this.update(cx, |view, cx| {
                    if !valid_session || view.load_req_seq != req_seq {
                        return;
                    }
                    view.loading = false;
                    if let Some(res) = res_opt
                        && (res.account_uid.is_empty() || res.account_uid == effective_uid)
                    {
                        let valid: HashSet<String> = res
                            .threads
                            .iter()
                            .filter(|r| !hidden_ids.contains(&r.thread_id))
                            .map(|r| r.thread_id.clone())
                            .collect();
                        view.selected_threads.retain(|id| valid.contains(id));
                        if res.thumbs_bytes == 0 {
                            view.select_thumbs = false;
                        }
                        if res.legacy_bytes == 0 {
                            view.select_legacy = false;
                        }
                        view.summary = Some(res);
                    }
                    cx.notify();
                });
            },
            cx,
        );
    }

    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        self.was_open = false;
        AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
            o.close_modal();
            cx.notify();
        });
    }

    fn scope_str(&self) -> &'static str {
        match self.scope {
            1 => "images",
            2 => "files",
            _ => "all",
        }
    }

    pub(super) fn thread_bytes_for_scope(&self, row: &ThreadStorageRow) -> u64 {
        match self.scope {
            1 => row.image_bytes,
            2 => row.file_bytes,
            _ => row.total_bytes,
        }
    }

    pub(super) fn selected_total_bytes(&self, hidden_ids: &HashSet<String>) -> u64 {
        let Some(ref sum) = self.summary else {
            return 0;
        };
        let mut total: u64 = 0;
        for row in &sum.threads {
            if !hidden_ids.contains(&row.thread_id)
                && self.selected_threads.contains(&row.thread_id)
            {
                total = total.saturating_add(self.thread_bytes_for_scope(row));
            }
        }
        if self.select_thumbs {
            total = total.saturating_add(sum.thumbs_bytes);
        }
        if self.select_legacy {
            total = total.saturating_add(sum.legacy_bytes);
        }
        total
    }

    pub(super) fn selected_item_count(&self, hidden_ids: &HashSet<String>) -> usize {
        let mut n = self
            .selected_threads
            .iter()
            .filter(|id| !hidden_ids.contains(*id))
            .count();
        if self.select_thumbs {
            n += 1;
        }
        if self.select_legacy {
            n += 1;
        }
        n
    }

    pub(super) fn all_selected(&self, hidden_ids: &HashSet<String>) -> bool {
        let Some(ref sum) = self.summary else {
            return false;
        };
        let visible_tids: Vec<&String> = sum
            .threads
            .iter()
            .filter(|r| !hidden_ids.contains(&r.thread_id) && self.thread_bytes_for_scope(r) > 0)
            .map(|r| &r.thread_id)
            .collect();
        let has_any = !visible_tids.is_empty() || sum.thumbs_bytes > 0 || sum.legacy_bytes > 0;
        if !has_any {
            return false;
        }
        let all_t = visible_tids
            .iter()
            .all(|tid| self.selected_threads.contains(*tid));
        let ok_th = sum.thumbs_bytes == 0 || self.select_thumbs;
        let ok_lg = sum.legacy_bytes == 0 || self.select_legacy;
        all_t && ok_th && ok_lg
    }

    pub(super) fn toggle_select_all(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let hidden_ids = Self::locked_hidden_ids(cx);
        let all_sel = self.all_selected(&hidden_ids);
        let Some(ref sum) = self.summary else {
            return;
        };
        if all_sel {
            self.selected_threads.clear();
            self.select_thumbs = false;
            self.select_legacy = false;
        } else {
            self.selected_threads.clear();
            for row in &sum.threads {
                if !hidden_ids.contains(&row.thread_id) && self.thread_bytes_for_scope(row) > 0 {
                    self.selected_threads.insert(row.thread_id.clone());
                }
            }
            if sum.thumbs_bytes > 0 {
                self.select_thumbs = true;
            }
            if sum.legacy_bytes > 0 {
                self.select_legacy = true;
            }
        }
        cx.notify();
    }

    pub(super) fn clear_selected(&mut self, cx: &mut Context<Self>) {
        if self.cleaning || self.loading {
            return;
        }
        let reg = AppRegistry::cloned(cx);
        let (logged_in, app_locked, effective_uid) = {
            let s = reg.session.read(cx);
            (s.logged_in, s.app_locked, s.effective_uid().to_string())
        };
        if !logged_in || app_locked {
            return;
        }
        if let Some(ref sum) = self.summary
            && !sum.account_uid.is_empty()
            && sum.account_uid != effective_uid
        {
            return;
        }
        let hidden_ids = Self::locked_hidden_ids(cx);
        let tids: Vec<String> = self
            .selected_threads
            .iter()
            .filter(|id| !hidden_ids.contains(*id))
            .cloned()
            .collect();
        let clear_thumbs = self.select_thumbs;
        let clear_legacy = self.select_legacy;
        if tids.is_empty() && !clear_thumbs && !clear_legacy {
            return;
        }
        let scope = self.scope_str().to_string();
        self.cleaning = true;
        cx.notify();

        let this = cx.weak_entity();
        actions::media::clear_account_storage(
            tids,
            scope,
            clear_thumbs,
            clear_legacy,
            move |res_opt, cx| {
                if let Some((removed, freed)) = res_opt {
                    let reg = AppRegistry::cloned(cx);
                    let lang = reg.lang(cx);
                    let sz = fmt_bytes_nonempty(freed);
                    let msg = if lang.is_en() {
                        format!("Freed {sz} ({removed} files)")
                    } else {
                        format!("Đã giải phóng {sz} ({removed} tệp)")
                    };
                    reg.show_toast(msg, false, cx);
                }
                let _ = this.update(cx, |view, cx| {
                    view.cleaning = false;
                    view.selected_threads.clear();
                    view.select_thumbs = false;
                    view.select_legacy = false;
                    view.reload_summary(cx);
                });
            },
            cx,
        );
    }

    pub(super) fn pick_download_folder(&mut self, cx: &mut Context<Self>) {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let title = t(
            lang,
            "Chọn thư mục tải xuống mặc định",
            "Choose default download folder",
        )
        .to_string();
        let cur_dir = reg.effective_download_dir();
        cx.spawn(async move |_this, cx: &mut AsyncApp| {
            let picked = runtime::spawn_bg(async move {
                runtime::pick_folder_native(&title, Some(&cur_dir)).await
            })
            .await
            .ok()
            .flatten();
            if let Some(dir) = picked {
                cx.update(|cx| {
                    apply_shell_patch(
                        ShellSettingsPatch {
                            download_dir: Some(dir),
                            ..Default::default()
                        },
                        None,
                        cx,
                    );
                    let l = reg.lang(cx);
                    reg.show_toast(
                        t(
                            l,
                            "Đã cập nhật thư mục tải xuống mặc định",
                            "Default download folder updated",
                        ),
                        false,
                        cx,
                    );
                });
            }
        })
        .detach();
    }
}

impl Render for StorageModalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::cloned(cx);
        let open = matches!(
            reg.overlay.read(cx).active_modal,
            Some(ActiveModal::Storage)
        );
        if !open {
            self.was_open = false;
            return div().into_any_element();
        }
        if !self.was_open {
            self.was_open = true;
            self.reload_summary(cx);
        }

        let (lang, pal, me_name, effective_uid, threads, custom_dl_dir, effective_dl) = {
            let s = reg.settings.read(cx);
            let sess = reg.session.read(cx);
            let conv = reg.conversation.read(cx);
            (
                s.lang(),
                palette_of(s),
                sess.me.name.clone(),
                sess.effective_uid().to_string(),
                conv.threads.clone(),
                s.shell_settings.download_dir.clone(),
                reg.effective_download_dir(),
            )
        };
        let hidden_ids = Self::locked_hidden_ids(cx);

        let vp = window.viewport_size();
        let max_w = (f32::from(vp.width) - 28.0).clamp(360.0, 580.0);
        let max_h = (f32::from(vp.height) - 48.0).clamp(440.0, 700.0);
        let effective_dl_str = effective_dl.to_string_lossy().to_string();
        let is_custom_dl = !custom_dl_dir.trim().is_empty();

        let view_close_bg = cx.entity().clone();
        let sum = self
            .summary
            .as_ref()
            .filter(|s| s.account_uid.is_empty() || s.account_uid == effective_uid)
            .cloned()
            .unwrap_or_default();
        let selected_bytes = self.selected_total_bytes(&hidden_ids);
        let col_thumbs = pal.purple_fg();

        let header = self.render_storage_header(col_thumbs, lang, pal, cx);
        let overview_card = self.render_overview_card(&sum, &me_name, col_thumbs, lang, pal, cx);
        let download_dir_card =
            self.render_download_dir_card(&effective_dl_str, is_custom_dl, lang, pal, cx);
        let controls_row = self.render_controls_row(&hidden_ids, col_thumbs, lang, pal, cx);
        let list_col =
            self.render_storage_list(&sum, &threads, &hidden_ids, col_thumbs, lang, pal, cx);
        let footer = self.render_storage_footer(selected_bytes, lang, pal, cx);

        let card = div()
            .w(px(max_w))
            .max_w(px(max_w))
            .max_h(px(max_h))
            .rounded(px(Radius::SHEET))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .id("storage-modal-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(overview_card)
                    .child(download_dir_card)
                    .child(controls_row)
                    .child(list_col),
            )
            .child(footer);

        modal_backdrop(
            "storage-modal-backdrop",
            pal,
            move |_, cx| {
                view_close_bg.update(cx, |this, cx| this.close(cx));
            },
            card,
        )
    }
}

/// Render [`StorageModalView`] inside the root overlay layer.
pub fn render_storage_modal(view: &Entity<StorageModalView>) -> AnyElement {
    view.clone().into_any_element()
}
