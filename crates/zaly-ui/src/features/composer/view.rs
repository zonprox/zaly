//! Pure GPUI message composer (`ComposerView`) with IME safety, paste, drop, and suggestions.

use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, ExternalPaths, Focusable as _, KeyDownEvent, MouseButton,
    Render, Subscription, Window, div, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{InputEvent, InputState, RopeExt as _, Textarea, TextareaState};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppEvent, AppRegistry, FmtOp, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::privacy::{AntiPeekFlags, mask_content_area_full};
use crate::design::theme::palette_from_app;
use crate::design::tokens::{Elevation, Radius};
use crate::features::chat::wallpaper::has_active_wallpaper;

use super::autocomplete::{
    ShortcodeSuggestItem, compute_emoji_suggestions, sticker_suggest_keyword,
    trailing_mention_query,
};
use super::formatting::{handle_composer_paste, sync_editor_decorations};
use super::is_composer_send_locked_with_cache;
use super::suggestions::ActionRowProps;

fn move_cursor_to_end(
    state: &mut TextareaState,
    window: &mut Window,
    cx: &mut Context<TextareaState>,
) {
    let end_off = state.text().len();
    let pos = state.text().offset_to_position(end_off);
    state.set_cursor_position(pos, window, cx);
}

/// GPUI composer component (owns multi-line `TextareaState` with inline `TextDecoration` support).
pub struct ComposerView {
    pub(super) draft_input: Entity<TextareaState>,
    pub(super) dismissed_picker_tab: Option<(usize, Instant)>,
    pub(super) attach_menu_open: bool,
    pub(super) screenshot_menu_open: bool,
    pub(super) show_symbols: bool,
    pub(super) contact_card_open: bool,
    pub(super) contact_card_search: Entity<InputState>,
    pub(super) contact_card_label_id: Option<i64>,
    pub(super) contact_card_selected_uid: Option<String>,
    pub(super) contact_card_include_phone: bool,
    pub(super) emoji_suggest_start: Option<usize>,
    pub(super) emoji_suggestions: Vec<ShortcodeSuggestItem>,
    pub(super) suggested_stickers: Vec<domain::StickerHit>,
    pub(super) suggest_kw_last: Option<String>,
    pub(super) suggest_dismissed_kw: Option<String>,
    pub(super) suggest_gen: u64,
    pub(super) mention_sel_idx: usize,
    pub(super) mention_dismissed_at: Option<usize>,
    last_typing_ping: Option<Instant>,
    last_input_change_at: Option<Instant>,
    has_editor_decorations: bool,
    last_send_on_enter: bool,
    last_placeholder_key: (bool, bool, bool),
    pub(super) suppress_change: bool,
    _subs: Vec<Subscription>,
}

impl ComposerView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let (send_on_enter, hide_names, lang, init_draft, fmt_open) = {
            let sett = reg.settings.read(cx);
            let comp = reg.composer.read(cx);
            (
                sett.shell_settings.send_on_enter,
                sett.shell_settings.privacy_hide_names,
                reg.lang(cx),
                comp.draft.clone(),
                comp.composer_fmt_open,
            )
        };
        let init_ph = Self::draft_placeholder(fmt_open, hide_names, lang);
        let draft_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .soft_wrap(true)
                .submit_on_enter(send_on_enter)
                .placeholder(init_ph)
        });
        let contact_card_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Tìm theo tên hoặc ghi chú...",
                "Search by name or alias...",
            ))
        });
        if !init_draft.is_empty() {
            draft_input.update(cx, |inp, cx| {
                inp.set_value(init_draft, window, cx);
            });
        }

        let mut subs = Vec::new();
        subs.push(cx.observe(&reg.composer, |_, _, cx| cx.notify()));
        subs.push(cx.observe(&reg.picker, |_, _, cx| cx.notify()));
        subs.push(cx.observe(&reg.conversation, |_, _, cx| cx.notify()));
        subs.push(cx.observe(&reg.settings, |_, _, cx| cx.notify()));
        subs.push(cx.observe(&reg.info, |_, _, cx| cx.notify()));
        subs.push(cx.observe(&reg.overlay, |this, _, cx| {
            if !this.suggested_stickers.is_empty() {
                cx.notify();
            }
        }));

        subs.push(cx.subscribe_in(
            &draft_input,
            window,
            move |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.suppress_change {
                        return;
                    }
                    let reg = AppRegistry::cloned(cx);
                    let send_locked = {
                        let conv = reg.conversation.read(cx);
                        let info = reg.info.read(cx);
                        let sess = reg.session.read(cx);
                        let tid = conv.active.as_deref();
                        is_composer_send_locked_with_cache(
                            conv.active_thread().is_some_and(|t| t.group),
                            tid,
                            &info.group_info,
                            tid.and_then(|t| info.group_info_cache.get(t)),
                            sess.effective_uid(),
                        )
                    };
                    if send_locked {
                        return;
                    }
                    reg.touch_user_activity();
                    let now = Instant::now();
                    let rapid_ime_burst = this
                        .last_input_change_at
                        .is_some_and(|t0| now.duration_since(t0) < Duration::from_millis(35));
                    this.last_input_change_at = Some(now);

                    let is_composing = input.read(cx).is_composing();
                    let sel_range = input.read(cx).selected_range();
                    let mut val = input.read(cx).value().to_string();

                    let fmt_open_now = reg.composer.read(cx).composer_fmt_open;
                    let at_text_end =
                        sel_range.start == sel_range.end && sel_range.end == val.len();
                    let trailing_allows_shortcode = val
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_ascii() && !c.is_ascii_alphabetic());
                    if !is_composing
                        && !rapid_ime_burst
                        && !fmt_open_now
                        && at_text_end
                        && trailing_allows_shortcode
                        && let Some(converted) = reg.convert_instant_shortcode(&val)
                        && converted != val
                    {
                        val = converted.clone();
                        this.suppress_change = true;
                        input.update(cx, |s, cx| {
                            s.set_value(converted, window, cx);
                            move_cursor_to_end(s, window, cx);
                        });
                        this.suppress_change = false;
                    }

                    let emo_sugg = {
                        let entries = &reg.picker.read(cx).emoji_entries;
                        if val.contains(':') {
                            compute_emoji_suggestions(&val, entries, Some(&reg))
                        } else {
                            (None, Vec::new())
                        }
                    };
                    let (picker_open, pick_tab) = {
                        let p = reg.picker.read(cx);
                        (p.sticker_open, p.pick_tab)
                    };
                    let has_spans = reg.composer.update(cx, |c, _cx| {
                        let prev = std::mem::replace(&mut c.draft, val.clone());
                        if !is_composing {
                            c.composer_fmt.sync_text_edit(&prev, &c.draft);
                        }
                        !c.composer_fmt.spans.is_empty()
                    });
                    // Avoid mutating `TextareaState` decorations on every unformatted keystroke
                    // so macOS synthetic-Backspace Vietnamese IMEs (OpenKey/EVKey) never drop or
                    // truncate accented sequences mid-burst.
                    if !is_composing && (has_spans || this.has_editor_decorations) {
                        sync_editor_decorations(input, cx);
                        this.has_editor_decorations = has_spans;
                    }
                    actions::chat_draft::schedule_save_thread_draft(cx);

                    if !val.trim().is_empty() {
                        let should_ping = this
                            .last_typing_ping
                            .map(|t0| t0.elapsed() >= Duration::from_millis(2500))
                            .unwrap_or(true);
                        if should_ping {
                            this.last_typing_ping = Some(Instant::now());
                            actions::chat_search::typing_ping(cx);
                        }
                    }

                    let (start, items) = emo_sugg;
                    this.emoji_suggest_start = start;
                    this.emoji_suggestions = items;
                    this.mention_sel_idx = 0;
                    if trailing_mention_query(&val).map(|(at, _)| at) != this.mention_dismissed_at {
                        this.mention_dismissed_at = None;
                    }

                    this.refresh_sticker_suggestions(&val, picker_open && pick_tab != 1, cx);
                    cx.notify();
                }
                InputEvent::PressEnter { secondary, shift } => {
                    let is_composing = input.read(cx).is_composing();
                    if is_composing {
                        return;
                    }
                    let reg = AppRegistry::cloned(cx);
                    let send_locked = {
                        let conv = reg.conversation.read(cx);
                        let info = reg.info.read(cx);
                        let sess = reg.session.read(cx);
                        let tid = conv.active.as_deref();
                        is_composer_send_locked_with_cache(
                            conv.active_thread().is_some_and(|t| t.group),
                            tid,
                            &info.group_info,
                            tid.and_then(|t| info.group_info_cache.get(t)),
                            sess.effective_uid(),
                        )
                    };
                    if send_locked {
                        return;
                    }
                    if !*secondary && !*shift {
                        let (draft_now, is_group_now, members_now, aliases_now) = {
                            let conv = reg.conversation.read(cx);
                            let info = reg.info.read(cx);
                            let soc = reg.social.read(cx);
                            (
                                input.read(cx).value().to_string(),
                                conv.active_thread().is_some_and(|t| t.group),
                                info.group_info.members.clone(),
                                soc.aliases.clone(),
                            )
                        };
                        if let Some((at_pos, cands)) = this.resolve_mention_candidates(
                            is_group_now,
                            &draft_now,
                            &members_now,
                            &aliases_now,
                        ) && let Some(chosen) =
                            cands.get(this.mention_sel_idx.min(cands.len() - 1))
                        {
                            let base = if at_pos <= draft_now.len()
                                && draft_now.is_char_boundary(at_pos)
                            {
                                &draft_now[..at_pos]
                            } else {
                                draft_now.as_str()
                            };
                            let next = format!("{base}@{} ", chosen.name);
                            this.set_draft_and_focus(next, window, cx);
                            return;
                        }
                    }
                    let send_on_enter = reg.settings.read(cx).shell_settings.send_on_enter;
                    let should_send = *secondary || (send_on_enter && !*shift);
                    if should_send {
                        let latest = input.read(cx).value().to_string();
                        reg.composer.update(cx, |c, _| {
                            let prev = std::mem::replace(&mut c.draft, latest);
                            c.composer_fmt.sync_text_edit(&prev, &c.draft);
                        });
                        actions::chat_send::send_text_now(cx);
                    }
                }
                InputEvent::Focus | InputEvent::Blur => {
                    cx.notify();
                }
            },
        ));

        subs.push(cx.subscribe_in(
            &reg.composer,
            window,
            move |this, comp, ev: &AppEvent, window, cx| match ev {
                AppEvent::ComposerInsertText(text) => {
                    let ins = text.clone();
                    this.suppress_change = true;
                    let updated = this.draft_input.update(cx, |s, cx| {
                        s.insert(ins, window, cx);
                        s.focus(window, cx);
                        s.value().to_string()
                    });
                    this.suppress_change = false;
                    let draft_after = updated.clone();
                    comp.update(cx, |c, cx| {
                        let prev = std::mem::replace(&mut c.draft, updated);
                        c.composer_fmt.sync_text_edit(&prev, &c.draft);
                        cx.notify();
                    });
                    sync_editor_decorations(&this.draft_input, cx);
                    actions::chat_draft::schedule_save_thread_draft(cx);
                    this.refresh_sticker_suggestions(&draft_after, false, cx);
                    cx.notify();
                }
                AppEvent::ComposerSetDraft(text) => {
                    let next = text.clone();
                    this.suppress_change = true;
                    this.draft_input.update(cx, |s, cx| {
                        if next.is_empty() {
                            s.clean(window, cx);
                            s.set_decorations(Vec::new(), cx);
                        } else {
                            s.set_value(next.clone(), window, cx);
                            move_cursor_to_end(s, window, cx);
                        }
                    });
                    this.suppress_change = false;
                    if !next.is_empty() {
                        sync_editor_decorations(&this.draft_input, cx);
                    }
                    this.emoji_suggest_start = None;
                    this.emoji_suggestions.clear();
                    this.suggested_stickers.clear();
                    this.suggest_kw_last = None;
                    cx.notify();
                }
                AppEvent::FocusComposer => {
                    this.focus_draft(window, cx);
                }
                _ => {}
            },
        ));

        Self {
            draft_input,
            dismissed_picker_tab: None,
            attach_menu_open: false,
            screenshot_menu_open: false,
            show_symbols: false,
            contact_card_open: false,
            contact_card_search,
            contact_card_label_id: None,
            contact_card_selected_uid: None,
            contact_card_include_phone: true,
            emoji_suggest_start: None,
            emoji_suggestions: Vec::new(),
            suggested_stickers: Vec::new(),
            suggest_kw_last: None,
            suggest_dismissed_kw: None,
            suggest_gen: 0,
            mention_sel_idx: 0,
            mention_dismissed_at: None,
            last_typing_ping: None,
            last_input_change_at: None,
            has_editor_decorations: false,
            last_send_on_enter: send_on_enter,
            last_placeholder_key: (fmt_open, hide_names, lang.is_en()),
            suppress_change: false,
            _subs: subs,
        }
    }

    pub fn focus_draft(&self, window: &mut Window, cx: &mut App) {
        self.draft_input.update(cx, |s, cx| s.focus(window, cx));
    }

    fn refresh_sticker_suggestions(&mut self, draft: &str, suppress: bool, cx: &mut Context<Self>) {
        let next_kw = if !suppress {
            sticker_suggest_keyword(draft)
        } else {
            None
        };
        if next_kw != self.suggest_kw_last {
            self.suggest_kw_last = next_kw.clone();
            self.suggest_dismissed_kw = None;
            self.suggest_gen = self.suggest_gen.wrapping_add(1);
            let generation = self.suggest_gen;
            if let Some(kw) = next_kw {
                self.suggested_stickers.clear();
                let weak = cx.weak_entity();
                actions::picker::suggest_stickers_debounced(
                    kw,
                    210,
                    move |mut hits, cx| {
                        let reg = AppRegistry::cloned(cx);
                        let send_locked = {
                            let conv = reg.conversation.read(cx);
                            let info = reg.info.read(cx);
                            let sess = reg.session.read(cx);
                            let tid = conv.active.as_deref();
                            is_composer_send_locked_with_cache(
                                conv.active_thread().is_some_and(|t| t.group),
                                tid,
                                &info.group_info,
                                tid.and_then(|t| info.group_info_cache.get(t)),
                                sess.effective_uid(),
                            )
                        };
                        if send_locked {
                            return;
                        }
                        let _ = weak.update(cx, |this, cx| {
                            if this.suggest_gen == generation {
                                let (owned_packs, recent_ids): (Vec<i64>, Vec<i64>) = {
                                    let p = reg.picker.read(cx);
                                    let packs = p
                                        .saved_packs
                                        .iter()
                                        .map(|pk| pk.id)
                                        .chain(p.owned_packs.iter().copied())
                                        .collect();
                                    let rec = p.sticker_recent.iter().map(|r| r.id).collect();
                                    (packs, rec)
                                };
                                hits.sort_by_key(|h| {
                                    if recent_ids.contains(&h.id) {
                                        0u8
                                    } else if owned_packs.contains(&h.cat_id) {
                                        1u8
                                    } else {
                                        2u8
                                    }
                                });
                                hits.truncate(8);
                                this.suggested_stickers = hits;
                                cx.notify();
                            }
                        });
                    },
                    cx,
                );
            } else {
                self.suggested_stickers.clear();
            }
        }
    }

    fn draft_placeholder(fmt_open: bool, hide_names: bool, lang: Lang) -> &'static str {
        if hide_names {
            t(lang, "Nhắn tin tới ••••••", "Message ••••••")
        } else if fmt_open {
            t(
                lang,
                "Nhập tin nhắn định dạng…",
                "Type a formatted message…",
            )
        } else {
            t(lang, "Nhập tin nhắn…", "Type a message…")
        }
    }

    pub(super) fn sync_textarea_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reg = AppRegistry::cloned(cx);
        let (send_on_enter, hide_names) = {
            let sett = &reg.settings.read(cx).shell_settings;
            (sett.send_on_enter, sett.privacy_hide_names)
        };
        let fmt_open = reg.composer.read(cx).composer_fmt_open;
        let lang = reg.lang(cx);

        if self.last_send_on_enter != send_on_enter {
            self.last_send_on_enter = send_on_enter;
            self.draft_input
                .update(cx, |s, cx| s.set_submit_on_enter(send_on_enter, cx));
        }
        let ph_key = (fmt_open, hide_names, lang.is_en());
        if self.last_placeholder_key != ph_key {
            self.last_placeholder_key = ph_key;
            let ph = Self::draft_placeholder(fmt_open, hide_names, lang);
            self.draft_input
                .update(cx, |s, cx| s.set_placeholder(ph, window, cx));
        }
    }

    pub(super) fn set_draft_and_focus(
        &mut self,
        next: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.suppress_change = true;
        self.draft_input.update(cx, |s, cx| {
            if next.is_empty() {
                s.clean(window, cx);
            } else {
                s.set_value(next.clone(), window, cx);
                move_cursor_to_end(s, window, cx);
            }
            s.focus(window, cx);
        });
        self.suppress_change = false;
        self.emoji_suggest_start = None;
        self.emoji_suggestions.clear();
        AppRegistry::cloned(cx).composer.update(cx, |c, cx| {
            let prev = std::mem::replace(&mut c.draft, next);
            c.composer_fmt.sync_text_edit(&prev, &c.draft);
            cx.notify();
        });
        cx.notify();
    }

    fn handle_capture_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.draft_input.read(cx).is_composing() {
            return;
        }
        let mods = &ev.keystroke.modifiers;
        let ctrl = mods.control || mods.platform;
        let key = ev.keystroke.key.as_str();

        if key.eq_ignore_ascii_case("escape") {
            if self.contact_card_open {
                self.close_contact_card_modal(cx);
                cx.stop_propagation();
                return;
            }
            if self.attach_menu_open || self.screenshot_menu_open {
                self.attach_menu_open = false;
                self.screenshot_menu_open = false;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            let reg = AppRegistry::cloned(cx);
            if reg.picker.read(cx).sticker_open {
                reg.picker.update(cx, |p, cx| {
                    p.sticker_open = false;
                    cx.notify();
                });
                cx.stop_propagation();
                return;
            }
            if !self.emoji_suggestions.is_empty() {
                self.emoji_suggest_start = None;
                self.emoji_suggestions.clear();
                cx.notify();
                cx.stop_propagation();
                return;
            }
        }

        let (send_locked, send_on_enter, is_group_now, fmt_open_now) = {
            let reg = AppRegistry::get(cx);
            let conv = reg.conversation.read(cx);
            let info = reg.info.read(cx);
            let sess = reg.session.read(cx);
            let sett = reg.settings.read(cx);
            let grp = conv.active_thread().is_some_and(|t| t.group);
            let tid = conv.active.as_deref();
            (
                is_composer_send_locked_with_cache(
                    grp,
                    tid,
                    &info.group_info,
                    tid.and_then(|t| info.group_info_cache.get(t)),
                    sess.effective_uid(),
                ),
                sett.shell_settings.send_on_enter,
                grp,
                reg.composer.read(cx).composer_fmt_open,
            )
        };
        if send_locked {
            cx.stop_propagation();
            return;
        }

        if !ctrl && !mods.alt {
            let mut mention_open = false;
            if is_group_now {
                let reg = AppRegistry::get(cx);
                let draft = self.draft_input.read(cx).value().to_string();
                let members = reg.info.read(cx).group_info.members.clone();
                let aliases = reg.social.read(cx).aliases.clone();
                if let Some((at_pos, cands)) =
                    self.resolve_mention_candidates(is_group_now, &draft, &members, &aliases)
                {
                    mention_open = true;
                    let len = cands.len();
                    if key.eq_ignore_ascii_case("down") {
                        self.mention_sel_idx = (self.mention_sel_idx + 1) % len;
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                    if key.eq_ignore_ascii_case("up") {
                        self.mention_sel_idx = if self.mention_sel_idx == 0 {
                            len - 1
                        } else {
                            self.mention_sel_idx - 1
                        };
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                    if key.eq_ignore_ascii_case("tab") {
                        let chosen = &cands[self.mention_sel_idx.min(len - 1)];
                        let base = if at_pos <= draft.len() && draft.is_char_boundary(at_pos) {
                            &draft[..at_pos]
                        } else {
                            draft.as_str()
                        };
                        let next = format!("{base}@{} ", chosen.name);
                        self.set_draft_and_focus(next, window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if key.eq_ignore_ascii_case("escape") {
                        self.mention_dismissed_at = Some(at_pos);
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                }
            }
            if key.eq_ignore_ascii_case("tab")
                && self.indent_fmt_list(if mods.shift { -1 } else { 1 }, window, cx)
            {
                cx.stop_propagation();
                return;
            }
            if (key.eq_ignore_ascii_case("enter") || key.eq_ignore_ascii_case("return"))
                && (mods.shift || (!send_on_enter && !mention_open))
                && self.continue_fmt_list_newline(window, cx)
            {
                cx.stop_propagation();
                return;
            }
        }

        if ctrl && !mods.alt && !mods.shift {
            if key.eq_ignore_ascii_case("b") {
                cx.stop_propagation();
                actions::chat_draft::set_composer_fmt_open(true, cx);
                Self::apply_fmt_op(&self.draft_input, FmtOp::ToggleBold, cx);
            } else if key.eq_ignore_ascii_case("i") {
                cx.stop_propagation();
                actions::chat_draft::set_composer_fmt_open(true, cx);
                Self::apply_fmt_op(&self.draft_input, FmtOp::ToggleItalic, cx);
            } else if key.eq_ignore_ascii_case("u") {
                cx.stop_propagation();
                actions::chat_draft::set_composer_fmt_open(true, cx);
                Self::apply_fmt_op(&self.draft_input, FmtOp::ToggleUnderline, cx);
            }
        }
        if fmt_open_now
            && !ctrl
            && !mods.alt
            && matches!(
                key.to_ascii_lowercase().as_str(),
                "left" | "right" | "up" | "down" | "home" | "end"
            )
        {
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        let _ = window;
    }
}

impl Render for ComposerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_textarea_settings(window, cx);
        let reg = AppRegistry::cloned(cx);

        let (
            lang,
            draft,
            pending_att,
            picker_open,
            pick_tab,
            fmt_open,
            fmt,
            send_on_enter,
            is_group,
            active_tid,
            group_info,
            cached_group,
            my_uid,
            wallpaper_cfg,
            reply_to,
        ) = {
            let comp = reg.composer.read(cx);
            let pck = reg.picker.read(cx);
            let conv = reg.conversation.read(cx);
            let sett = reg.settings.read(cx);
            let info = reg.info.read(cx);
            let sess = reg.session.read(cx);
            let grp = conv.active_thread().is_some_and(|t| t.group);
            let tid = conv.active.clone();
            let cached = tid
                .as_deref()
                .and_then(|t| info.group_info_cache.get(t).cloned());
            (
                reg.lang(cx),
                comp.draft.clone(),
                comp.pending_attachments.clone(),
                pck.sticker_open,
                pck.pick_tab,
                comp.composer_fmt_open,
                comp.composer_fmt.clone(),
                sett.shell_settings.send_on_enter,
                grp,
                tid,
                info.group_info.clone(),
                cached,
                sess.effective_uid().to_string(),
                sett.shell_settings.wallpaper.clone(),
                comp.reply_to.clone(),
            )
        };

        let flags = AntiPeekFlags::from_app(cx);
        let pal = palette_from_app(cx);
        let wp_active = active_tid
            .as_deref()
            .is_some_and(|tid| has_active_wallpaper(&wallpaper_cfg, tid));
        let send_locked = is_composer_send_locked_with_cache(
            is_group,
            active_tid.as_deref(),
            &group_info,
            cached_group.as_ref(),
            &my_uid,
        );
        let can_send = !draft.trim().is_empty() || !pending_att.is_empty();

        let aliases = reg.social.read(cx).aliases.clone();
        let mention_ctx =
            self.resolve_mention_candidates(is_group, &draft, &group_info.members, &aliases);

        let input_paste = self.draft_input.clone();
        let view_paste = cx.entity().downgrade();
        let is_focused = self.draft_input.focus_handle(cx).is_focused(window);

        let mut root = div()
            .id("composer-wrap")
            .group("prv-composer")
            .hover(|s| s)
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .flex_shrink_0()
            .px(px(16.0))
            .pt(px(4.0))
            .pb(px(12.0))
            .bg(if wp_active {
                gpui::transparent_black()
            } else {
                pal.chat_bg
            })
            .capture_key_down(cx.listener(Self::handle_capture_key_down));

        if send_locked {
            self.contact_card_open = false;
            self.attach_menu_open = false;
            self.screenshot_menu_open = false;
            return root
                .child(self.render_send_locked_banner(wp_active, lang, pal))
                .into_any_element();
        }

        root = root
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style
                    .bg(pal.accent_soft)
                    .border_2()
                    .border_color(pal.accent)
            })
            .on_drop::<ExternalPaths>(move |paths, _window, cx| {
                let list: Vec<String> = paths
                    .paths()
                    .iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if !list.is_empty() {
                    actions::chat_send::handle_dropped_or_pasted_paths(list, cx);
                }
            });

        if let Some((at_pos, members)) = mention_ctx {
            root = root.child(self.render_mention_popup(&draft, at_pos, &members, lang, pal, cx));
        }

        if let Some(start_idx) = self.emoji_suggest_start
            && !self.emoji_suggestions.is_empty()
        {
            root = root.child(self.render_shortcode_bar(&draft, start_idx, pal, cx));
        }

        let beside_emoji_picker = picker_open && pick_tab == 1;
        if (!picker_open || beside_emoji_picker)
            && !self.suggested_stickers.is_empty()
            && self.suggest_kw_last.is_some()
            && self.suggest_dismissed_kw != self.suggest_kw_last
        {
            root = root.child(self.render_sticker_suggest_bar(
                beside_emoji_picker,
                lang,
                pal,
                window,
                cx,
            ));
        }

        if let Some(ref reply) = reply_to {
            root = root.child(self.render_reply_bar(reply, lang, pal, cx));
        }

        if !pending_att.is_empty() {
            root = root.child(self.render_attachments_strip(&pending_att, lang, pal, cx));
        }

        let mut shell = div()
            .id("composer-shell")
            .w_full()
            .flex()
            .flex_col()
            .rounded(px(if fmt_open { Radius::PANEL } else { 22.0 }))
            .bg(if wp_active {
                pal.glass
            } else {
                pal.composer_bg
            })
            .border_1()
            .border_color(if is_focused { pal.accent } else { pal.border })
            .shadow(if is_focused {
                Elevation::focus_halo(pal.accent_ring())
            } else {
                Elevation::floating_panel(pal.is_dark)
            });

        if fmt_open {
            shell = shell.child(self.render_fmt_toolbar(&draft, &fmt, lang, pal, cx));
        }

        let uniform_font_px = if !draft.is_empty()
            && fmt.spans.len() == 1
            && fmt.spans[0].start == 0
            && fmt.spans[0].end == draft.len()
        {
            fmt.spans[0]
                .style
                .font_size
                .map(|v| v as f32)
                .unwrap_or(14.0)
        } else {
            14.0
        };
        let ta = Textarea::new(&self.draft_input)
            .font_family(cx.theme().font_family.clone())
            .text_size(px(uniform_font_px))
            .line_height(px((uniform_font_px * 1.42).round()))
            .appearance(false)
            .bordered(false)
            .on_paste(move |clipboard, window, cx| {
                handle_composer_paste(clipboard, &input_paste, &view_paste, window, cx)
            });

        let textarea_wrap = div()
            .flex_1()
            .min_w_0()
            .px(px(4.0))
            .py(px(4.0))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| {
                    if AppRegistry::get(cx).composer.read(cx).composer_fmt_open {
                        cx.notify();
                    }
                }),
            )
            .child(mask_content_area_full(
                ta.into_any_element(),
                flags.hide_chat,
                "prv-composer",
                0.08,
                None,
            ))
            .into_any_element();

        let right_btn: AnyElement = if can_send {
            div()
                .id("composer-send-btn")
                .size(px(32.0))
                .rounded_full()
                .bg(pal.accent)
                .shadow(Elevation::control(pal.is_dark))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.accent2))
                .active(|s| s.opacity(0.84))
                .tooltip(move |window, cx| {
                    Tooltip::new(t(lang, "Gửi tin nhắn", "Send message")).build(window, cx)
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::chat_send::send_text_now(cx);
                })
                .child(icon(IconKind::Send, 15.0, pal.accent_ink))
                .into_any_element()
        } else {
            div()
                .id("composer-like-btn")
                .size(px(32.0))
                .rounded_full()
                .bg(pal.accent_soft)
                .border_1()
                .border_color(pal.accent_border())
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.accent_hover()))
                .active(move |s| s.bg(pal.active_subtle))
                .tooltip(move |window, cx| {
                    Tooltip::new(t(lang, "Gửi nhanh lượt thích", "Send quick like"))
                        .build(window, cx)
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::chat_send::send_quick_like(cx);
                })
                .child(icon(IconKind::Like, 15.0, pal.accent_fg))
                .into_any_element()
        };

        let _ = send_on_enter;
        shell = shell.child(self.render_action_row(
            ActionRowProps {
                picker_open,
                pick_tab,
                fmt_open,
                textarea_wrap,
                right_btn,
                lang,
                pal,
            },
            cx,
        ));

        root = root.child(shell);
        if self.contact_card_open {
            root = root.child(self.render_contact_card_modal(lang, pal, window, cx));
        }
        root.into_any_element()
    }
}
