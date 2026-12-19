//! Unified segmented OTP / PIN code input primitive (`OtpCodeState` & `OtpCodeInput`).
//!
//! Used consistently across all numeric passcode and verification code inputs
//! (screen lock unlock, screen lock setup/change/disable, and hidden-chat PIN setup).

use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    App, BoxShadow, Context, Empty, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    KeyDownEvent, MouseButton, Render, RenderOnce, Subscription, Window, div, point, px,
};

use crate::design::theme::Palette;

/// Semantic events emitted by [`OtpCodeState`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OtpCodeEvent {
    /// Digits were added, removed, cleared, or pasted.
    Change,
    /// The final slot was filled by typing or pasting.
    Complete,
    /// The user pressed `Enter`.
    Submit,
    /// The user typed a non-digit printable character.
    InvalidInput,
    /// The OTP input gained keyboard focus.
    Focus,
    /// The OTP input lost keyboard focus.
    Blur,
}

/// Visual density preset for [`OtpCodeInput`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum OtpCodeSize {
    /// Compact slots (`32×34px`) for inline settings rows.
    Compact,
    /// Balanced slots (`40×46px`) for secondary modal forms.
    #[default]
    Regular,
    /// Prominent slots (`48×56px`) for full-screen lock & PIN modals.
    Large,
}

impl OtpCodeSize {
    fn metrics(self, slot_count: usize) -> (f32, f32, f32, f32, f32, f32, f32) {
        // (width, height, radius, gap, dot_size, caret_height, font_size)
        match self {
            Self::Compact => {
                if slot_count >= 8 {
                    (24.0, 30.0, 6.0, 3.5, 6.5, 13.0, 13.0)
                } else if slot_count >= 6 {
                    (27.0, 31.0, 7.0, 4.0, 7.0, 13.0, 13.5)
                } else {
                    (30.0, 32.0, 8.0, 5.0, 7.5, 14.0, 14.0)
                }
            }
            Self::Regular => {
                if slot_count >= 8 {
                    (30.0, 40.0, 8.0, 5.0, 8.0, 16.0, 15.0)
                } else if slot_count >= 6 {
                    (35.0, 42.0, 9.0, 6.0, 9.0, 17.0, 15.5)
                } else {
                    (40.0, 46.0, 10.0, 8.0, 9.5, 18.0, 16.0)
                }
            }
            Self::Large => {
                if slot_count >= 8 {
                    (32.0, 46.0, 9.0, 5.0, 8.5, 18.0, 17.0)
                } else if slot_count >= 6 {
                    (40.0, 50.0, 10.0, 7.0, 9.5, 20.0, 18.0)
                } else {
                    (48.0, 56.0, 12.0, 10.0, 11.0, 22.0, 20.0)
                }
            }
        }
    }
}

/// Compute visible OTP slot count for fixed-length (`4 | 6 | 8`) or auto-expanding lock PIN mode.
#[inline]
pub fn visible_slot_count(digit_count: usize, base_len: usize, auto_expand: bool) -> usize {
    if !auto_expand {
        return base_len.max(1);
    }
    if digit_count <= 4 {
        4
    } else if digit_count <= 6 {
        6
    } else {
        8
    }
}

/// Compute horizontal damped-sine shake offset (px) for invalid PIN / max-attempt feedback.
#[inline]
pub fn shake_offset_px(elapsed_ms: f32, reduce_motion: bool) -> f32 {
    if reduce_motion || !elapsed_ms.is_finite() || elapsed_ms < 0.0 || elapsed_ms >= 360.0 {
        return 0.0;
    }
    let decay = (-elapsed_ms / 135.0).exp();
    9.0 * decay * (elapsed_ms * 0.058).sin()
}

/// Compute dot scale-pop multiplier (`1.0..=1.35`) right after entering a digit.
#[inline]
pub fn dot_pop_scale(elapsed_ms: f32, reduce_motion: bool) -> f32 {
    if reduce_motion || !elapsed_ms.is_finite() || elapsed_ms < 0.0 || elapsed_ms >= 140.0 {
        return 1.0;
    }
    let t = 1.0 - (elapsed_ms / 140.0);
    1.0 + 0.34 * t * t
}

/// Convert an ASCII (`'0'..='9'`) or full-width (`'０'..='９'`) digit character to ASCII.
pub(crate) fn normalize_digit_char(c: char) -> Option<char> {
    if c.is_ascii_digit() {
        return Some(c);
    }
    let fullwidth = (c as u32).checked_sub('０' as u32)?;
    char::from_digit(fullwidth, 10)
}

/// Parse a GPUI key name or `key_char` into a single ASCII digit (`'0'..='9'`).
pub(crate) fn parse_digit_key(key: &str, key_char: Option<&str>) -> Option<char> {
    if let Some(rest) = key.strip_prefix("numpad")
        && rest.len() == 1
        && let Some(d) = rest.chars().next().and_then(normalize_digit_char)
    {
        return Some(d);
    }
    let from_key = if key.chars().count() == 1 {
        key.chars().next().and_then(normalize_digit_char)
    } else {
        None
    };
    from_key.or_else(|| {
        let kc = key_char?;
        if kc.chars().count() == 1 {
            kc.chars().next().and_then(normalize_digit_char)
        } else {
            None
        }
    })
}

/// Extract numeric digits from pasted clipboard text and merge into an OTP code buffer.
///
/// If the pasted text contains at least `max_len` digits, it replaces the buffer with the first
/// `max_len` digits; otherwise it appends pasted digits onto `existing` up to `max_len`.
pub(crate) fn sanitize_otp_paste(raw: &str, existing: &str, max_len: usize) -> Option<String> {
    let digits: String = raw.chars().filter_map(normalize_digit_char).collect();
    if digits.is_empty() || max_len == 0 {
        return None;
    }
    if digits.len() >= max_len {
        Some(digits.chars().take(max_len).collect())
    } else {
        let mut next: String = existing
            .chars()
            .filter_map(normalize_digit_char)
            .take(max_len)
            .collect();
        for ch in digits.chars() {
            if next.len() >= max_len {
                break;
            }
            next.push(ch);
        }
        if next == existing { None } else { Some(next) }
    }
}

/// Pure key-edit outcome for unit testing without requiring a GPUI window.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum OtpEditOutcome {
    Updated(String),
    InvalidChar,
    MaxLength,
    Ignored,
}

/// Apply a single non-modifier keystroke to `existing` OTP digits.
pub(crate) fn apply_otp_key(
    existing: &str,
    key: &str,
    key_char: Option<&str>,
    max_len: usize,
) -> OtpEditOutcome {
    if key == "backspace" {
        let mut next = existing.to_string();
        if next.pop().is_some() {
            return OtpEditOutcome::Updated(next);
        }
        return OtpEditOutcome::Ignored;
    }
    if key == "delete" {
        if !existing.is_empty() {
            return OtpEditOutcome::Updated(String::new());
        }
        return OtpEditOutcome::Ignored;
    }
    if let Some(digit) = parse_digit_key(key, key_char) {
        if existing.len() >= max_len {
            return OtpEditOutcome::MaxLength;
        }
        let mut next = existing.to_string();
        next.push(digit);
        return OtpEditOutcome::Updated(next);
    }
    // Detect single printable non-digit characters so callers can show digit-only feedback.
    let printable = key_char
        .and_then(|s| (s.chars().count() == 1).then(|| s.chars().next()).flatten())
        .or_else(|| {
            (key.chars().count() == 1)
                .then(|| key.chars().next())
                .flatten()
        });
    if let Some(ch) = printable
        && !ch.is_control()
        && !ch.is_whitespace()
    {
        return OtpEditOutcome::InvalidChar;
    }
    OtpEditOutcome::Ignored
}

/// Stateful entity managing a fixed-length (`4 | 6 | 8`) or auto-expanding numeric OTP / PIN input.
pub struct OtpCodeState {
    focus_handle: FocusHandle,
    value: String,
    length: usize,
    auto_expand: bool,
    masked: bool,
    cursor_visible: bool,
    blink_gen: u64,
    shake_started: Option<Instant>,
    shake_gen: u64,
    last_digit_pop: Option<(usize, Instant)>,
    pop_gen: u64,
    _subs: Vec<Subscription>,
}

impl OtpCodeState {
    pub fn new(length: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let subs = vec![
            cx.on_focus(&focus_handle, window, Self::on_focus),
            cx.on_blur(&focus_handle, window, Self::on_blur),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() && this.focus_handle.is_focused(window) {
                    this.start_blink(cx);
                } else {
                    this.stop_blink(cx);
                }
            }),
        ];
        Self {
            focus_handle,
            value: String::new(),
            length: length.max(1),
            auto_expand: false,
            masked: true,
            cursor_visible: true,
            blink_gen: 0,
            shake_started: None,
            shake_gen: 0,
            last_digit_pop: None,
            pop_gen: 0,
            _subs: subs,
        }
    }

    /// Enable dynamic `4 -> 6 -> 8` auto-expanding dots (for variable-length PIN unlock).
    pub fn auto_expand(mut self, enabled: bool) -> Self {
        self.auto_expand = enabled;
        if enabled {
            self.length = 8;
        }
        self
    }

    pub fn masked(mut self, masked: bool) -> Self {
        self.masked = masked;
        self
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn len(&self) -> usize {
        self.length
    }

    pub fn visible_len(&self) -> usize {
        visible_slot_count(self.value.len(), self.length, self.auto_expand)
    }

    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    pub fn is_complete(&self) -> bool {
        if self.auto_expand {
            matches!(self.value.len(), 4 | 6 | 8)
        } else {
            self.value.len() == self.length
        }
    }

    pub fn is_masked(&self) -> bool {
        self.masked
    }

    /// Dynamically update the target passcode length (e.g. `4 | 6 | 8`), truncating excess digits.
    pub fn set_length(&mut self, length: usize, cx: &mut Context<Self>) {
        let next_len = length.max(1);
        if self.length == next_len && !self.auto_expand {
            return;
        }
        self.auto_expand = false;
        self.length = next_len;
        if self.value.len() > next_len {
            self.value.truncate(next_len);
        }
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if !self.value.is_empty() || self.last_digit_pop.is_some() {
            self.value.clear();
            self.last_digit_pop = None;
            cx.notify();
        }
    }

    pub fn set_value(&mut self, value: &str, cx: &mut Context<Self>) {
        let cleaned: String = value
            .chars()
            .filter_map(normalize_digit_char)
            .take(self.length)
            .collect();
        if self.value != cleaned {
            self.value = cleaned;
            cx.notify();
        }
    }

    /// Append a single ASCII digit (`'0'..='9'`) from an on-screen keypad button.
    pub fn push_digit(&mut self, digit: char, cx: &mut Context<Self>) {
        let Some(d) = normalize_digit_char(digit) else {
            return;
        };
        if self.value.len() >= self.length {
            self.trigger_shake(cx);
            cx.emit(OtpCodeEvent::InvalidInput);
            return;
        }
        let ix = self.value.len();
        self.value.push(d);
        self.trigger_pop(ix, cx);
        self.start_blink(cx);
        cx.emit(OtpCodeEvent::Change);
        if self.value.len() == self.length {
            cx.emit(OtpCodeEvent::Complete);
        }
        cx.notify();
    }

    /// Delete the last entered digit from an on-screen keypad backspace button.
    pub fn pop_digit(&mut self, cx: &mut Context<Self>) {
        if self.value.pop().is_some() {
            self.last_digit_pop = None;
            self.start_blink(cx);
            cx.emit(OtpCodeEvent::Change);
            cx.notify();
        }
    }

    /// Trigger a smooth 360ms horizontal shake animation (wrong PIN / lockout).
    pub fn trigger_shake(&mut self, cx: &mut Context<Self>) {
        self.shake_gen = self.shake_gen.wrapping_add(1);
        let shake_g = self.shake_gen;
        self.shake_started = Some(Instant::now());
        cx.notify();
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep_going = weak
                    .update(cx, |this, cx| {
                        if this.shake_gen != shake_g {
                            return false;
                        }
                        let elapsed = this
                            .shake_started
                            .map(|t| t.elapsed().as_secs_f32() * 1000.0)
                            .unwrap_or(999.0);
                        if elapsed >= 360.0 {
                            this.shake_started = None;
                            cx.notify();
                            false
                        } else {
                            cx.notify();
                            true
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn trigger_pop(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.pop_gen = self.pop_gen.wrapping_add(1);
        let pop_g = self.pop_gen;
        self.last_digit_pop = Some((idx, Instant::now()));
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let keep_going = weak
                    .update(cx, |this, cx| {
                        if this.pop_gen != pop_g {
                            return false;
                        }
                        let elapsed = this
                            .last_digit_pop
                            .map(|(_, t)| t.elapsed().as_secs_f32() * 1000.0)
                            .unwrap_or(999.0);
                        if elapsed >= 140.0 {
                            this.last_digit_pop = None;
                            cx.notify();
                            false
                        } else {
                            cx.notify();
                            true
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    fn start_blink(&mut self, cx: &mut Context<Self>) {
        self.blink_gen = self.blink_gen.wrapping_add(1);
        let blink_epoch = self.blink_gen;
        self.cursor_visible = true;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(530))
                    .await;
                let keep_going = weak
                    .update(cx, |this, cx| {
                        if this.blink_gen != blink_epoch {
                            return false;
                        }
                        this.cursor_visible = !this.cursor_visible;
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn stop_blink(&mut self, cx: &mut Context<Self>) {
        self.blink_gen = self.blink_gen.wrapping_add(1);
        if !self.cursor_visible {
            self.cursor_visible = true;
            cx.notify();
        }
    }

    fn on_focus(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.start_blink(cx);
        cx.emit(OtpCodeEvent::Focus);
    }

    fn on_blur(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.stop_blink(cx);
        cx.emit(OtpCodeEvent::Blur);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let ctrl_or_cmd = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        let alt = event.keystroke.modifiers.alt;

        if ctrl_or_cmd && !alt {
            if key.eq_ignore_ascii_case("v") {
                if let Some(clip) = cx.read_from_clipboard().and_then(|c| c.text())
                    && let Some(next) = sanitize_otp_paste(&clip, &self.value, self.length)
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    self.value = next;
                    self.start_blink(cx);
                    cx.emit(OtpCodeEvent::Change);
                    if self.value.len() == self.length {
                        cx.emit(OtpCodeEvent::Complete);
                    }
                    cx.notify();
                } else {
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.emit(OtpCodeEvent::InvalidInput);
                }
                return;
            }
            if key == "backspace" {
                window.prevent_default();
                cx.stop_propagation();
                if !self.value.is_empty() {
                    self.value.clear();
                    self.start_blink(cx);
                    cx.emit(OtpCodeEvent::Change);
                    cx.notify();
                }
                return;
            }
            // Let global shortcuts (Ctrl/Cmd+Q, Ctrl/Cmd+L, etc.) propagate normally.
            return;
        }

        if alt || key == "escape" || key == "tab" {
            return;
        }

        if key == "enter" {
            window.prevent_default();
            cx.stop_propagation();
            cx.emit(OtpCodeEvent::Submit);
            return;
        }

        match apply_otp_key(
            &self.value,
            key,
            event.keystroke.key_char.as_deref(),
            self.length,
        ) {
            OtpEditOutcome::Updated(next) => {
                window.prevent_default();
                cx.stop_propagation();
                let grew = next.len() > self.value.len();
                let became_complete = next.len() == self.length && self.value.len() < self.length;
                self.value = next;
                if grew {
                    self.trigger_pop(self.value.len().saturating_sub(1), cx);
                } else {
                    self.last_digit_pop = None;
                }
                self.start_blink(cx);
                cx.emit(OtpCodeEvent::Change);
                if became_complete {
                    cx.emit(OtpCodeEvent::Complete);
                }
                cx.notify();
            }
            OtpEditOutcome::InvalidChar => {
                window.prevent_default();
                cx.stop_propagation();
                cx.emit(OtpCodeEvent::InvalidInput);
            }
            OtpEditOutcome::MaxLength => {
                window.prevent_default();
                cx.stop_propagation();
                self.trigger_shake(cx);
                cx.emit(OtpCodeEvent::InvalidInput);
            }
            OtpEditOutcome::Ignored => {}
        }
    }
}

impl Focusable for OtpCodeState {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<OtpCodeEvent> for OtpCodeState {}

impl Render for OtpCodeState {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// Segmented OTP / PIN code input element styled with the active Muối (`muoi.net`) blue [`Palette`].
#[derive(IntoElement)]
pub struct OtpCodeInput {
    state: Entity<OtpCodeState>,
    pal: Palette,
    size: OtpCodeSize,
    disabled: bool,
    has_error: bool,
}

impl OtpCodeInput {
    pub fn new(state: &Entity<OtpCodeState>, pal: Palette) -> Self {
        Self {
            state: state.clone(),
            pal,
            size: OtpCodeSize::Regular,
            disabled: false,
            has_error: false,
        }
    }

    pub fn size(mut self, size: OtpCodeSize) -> Self {
        self.size = size;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn error(mut self, has_error: bool) -> Self {
        self.has_error = has_error;
        self
    }
}

impl RenderOnce for OtpCodeInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pal = self.pal;
        let state_ref = self.state.read(cx);
        let len = state_ref.visible_len();
        let (slot_w, slot_h, radius, gap, dot_sz, caret_h, font_sz) = self.size.metrics(len);
        let digits: Vec<char> = state_ref.value().chars().collect();
        let masked = state_ref.is_masked();
        let blink_show = state_ref.cursor_visible;
        let focus_handle = state_ref.focus_handle.clone();
        let is_focused = focus_handle.is_focused(window) && !self.disabled;
        let active_ix = digits.len().min(len.saturating_sub(1));
        let shake_dx = state_ref
            .shake_started
            .map(|t| shake_offset_px(t.elapsed().as_secs_f32() * 1000.0, pal.reduce_motion))
            .unwrap_or(0.0);
        let pop_info = state_ref.last_digit_pop;
        let ring_color = if self.has_error {
            pal.danger
        } else if pal.is_dark {
            pal.accent_fg
        } else {
            pal.accent
        };
        let glow_color = if self.has_error {
            pal.danger_alpha(if pal.is_dark { 0.30 } else { 0.22 })
        } else {
            pal.accent_alpha(if pal.is_dark { 0.32 } else { 0.22 })
        };

        let mut row = div()
            .id(("zaly-otp-input", self.state.entity_id()))
            .track_focus(&focus_handle)
            .relative()
            .left(px(shake_dx))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(gap))
            .when(self.disabled, |d| d.opacity(0.5))
            .when(!self.disabled, |d| {
                let st_click = self.state.clone();
                d.cursor_text()
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        st_click.read(cx).focus_handle(cx).focus(window, cx);
                    })
                    .on_key_down(window.listener_for(&self.state, OtpCodeState::on_key_down))
            });

        for ix in 0..len {
            let ch = digits.get(ix).copied();
            let is_active = is_focused && ix == active_ix;
            let slot_bg = if is_active {
                pal.accent_soft
            } else if ch.is_some() {
                if pal.is_dark {
                    pal.surface2
                } else {
                    pal.surface
                }
            } else {
                pal.surface2
            };
            let border_color = if self.has_error {
                pal.danger
            } else if is_active {
                ring_color
            } else if ch.is_some() {
                pal.accent_border_strong()
            } else {
                pal.border_strong
            };

            let mut slot = div()
                .w(px(slot_w))
                .h(px(slot_h))
                .rounded(px(radius))
                .bg(slot_bg)
                .border_1()
                .border_color(border_color)
                .flex()
                .items_center()
                .justify_center()
                .when(is_active, |d| {
                    d.shadow(vec![BoxShadow {
                        color: glow_color,
                        offset: point(px(0.0), px(0.0)),
                        blur_radius: px(0.0),
                        spread_radius: px(2.0),
                        inset: false,
                    }])
                });

            if let Some(digit) = ch {
                if masked {
                    let scale = pop_info
                        .filter(|(p_ix, _)| *p_ix == ix)
                        .map(|(_, t)| {
                            dot_pop_scale(t.elapsed().as_secs_f32() * 1000.0, pal.reduce_motion)
                        })
                        .unwrap_or(1.0);
                    slot = slot.child(div().size(px(dot_sz * scale)).rounded_full().bg(pal.text));
                } else {
                    slot = slot.child(
                        div()
                            .text_size(px(font_sz))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .child(digit.to_string()),
                    );
                }
            } else if is_active && blink_show {
                slot = slot.child(
                    div()
                        .w(px(2.0))
                        .h(px(caret_h))
                        .rounded_full()
                        .bg(ring_color),
                );
            }

            row = row.child(slot);
        }

        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digit_parsing_supports_ascii_numpad_and_fullwidth() {
        assert_eq!(parse_digit_key("0", None), Some('0'));
        assert_eq!(parse_digit_key("9", Some("9")), Some('9'));
        assert_eq!(parse_digit_key("numpad5", None), Some('5'));
        assert_eq!(parse_digit_key("３", None), Some('3'));
        assert_eq!(parse_digit_key("dead", Some("7")), Some('7'));
        assert_eq!(parse_digit_key("a", Some("a")), None);
        assert_eq!(parse_digit_key("backspace", None), None);
        assert_eq!(parse_digit_key("enter", None), None);
    }

    #[test]
    fn paste_sanitizes_separators_and_fullwidth_digits() {
        assert_eq!(sanitize_otp_paste("12-34", "", 4).as_deref(), Some("1234"));
        assert_eq!(
            sanitize_otp_paste("Code: １２ ３４５６", "", 4).as_deref(),
            Some("1234")
        );
        assert_eq!(sanitize_otp_paste("56", "12", 4).as_deref(), Some("1256"));
        assert_eq!(sanitize_otp_paste("9876", "12", 4).as_deref(), Some("9876"));
        assert_eq!(sanitize_otp_paste("abcd", "12", 4), None);
        assert_eq!(sanitize_otp_paste("   ", "12", 4), None);
        assert_eq!(sanitize_otp_paste("1234", "", 0), None);
        // Partial paste onto an already-full buffer is a no-op; full-length paste replaces it.
        assert_eq!(sanitize_otp_paste("9", "1234", 4), None);
        assert_eq!(
            sanitize_otp_paste("5678", "1234", 4).as_deref(),
            Some("5678")
        );
    }

    #[test]
    fn key_editing_handles_digits_backspace_delete_and_invalid_chars() {
        assert_eq!(
            apply_otp_key("12", "3", Some("3"), 4),
            OtpEditOutcome::Updated("123".into())
        );
        assert_eq!(
            apply_otp_key("1234", "5", Some("5"), 4),
            OtpEditOutcome::MaxLength
        );
        assert_eq!(
            apply_otp_key("12345678", "9", Some("9"), 8),
            OtpEditOutcome::MaxLength
        );
        assert_eq!(
            apply_otp_key("123", "backspace", None, 4),
            OtpEditOutcome::Updated("12".into())
        );
        assert_eq!(
            apply_otp_key("", "backspace", None, 4),
            OtpEditOutcome::Ignored
        );
        assert_eq!(
            apply_otp_key("123", "delete", None, 4),
            OtpEditOutcome::Updated(String::new())
        );
        assert_eq!(
            apply_otp_key("12", "x", Some("x"), 4),
            OtpEditOutcome::InvalidChar
        );
        assert_eq!(
            apply_otp_key("12", "left", None, 4),
            OtpEditOutcome::Ignored
        );
    }

    #[test]
    fn visible_slots_auto_expand_4_6_8_and_shake_decays_to_zero() {
        assert_eq!(visible_slot_count(0, 4, true), 4);
        assert_eq!(visible_slot_count(4, 4, true), 4);
        assert_eq!(visible_slot_count(5, 4, true), 6);
        assert_eq!(visible_slot_count(6, 4, true), 6);
        assert_eq!(visible_slot_count(7, 4, true), 8);
        assert_eq!(visible_slot_count(8, 4, true), 8);
        assert_eq!(visible_slot_count(2, 6, false), 6);
        assert_eq!(visible_slot_count(2, 8, false), 8);

        assert_eq!(shake_offset_px(50.0, true), 0.0);
        assert_eq!(shake_offset_px(-1.0, false), 0.0);
        assert_eq!(shake_offset_px(360.0, false), 0.0);
        assert!(shake_offset_px(25.0, false).abs() > 1.0);
        assert!(shake_offset_px(25.0, false).abs() > shake_offset_px(300.0, false).abs());

        assert_eq!(dot_pop_scale(50.0, true), 1.0);
        assert_eq!(dot_pop_scale(140.0, false), 1.0);
        assert!(dot_pop_scale(0.0, false) > 1.3);
        assert!(dot_pop_scale(70.0, false) > 1.0 && dot_pop_scale(70.0, false) < 1.3);
    }
}
