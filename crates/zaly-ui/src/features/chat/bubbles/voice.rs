//! Voice message bubble with real waveform rendering and live playback progress.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use gpui::prelude::*;
use gpui::{AnyElement, App, ElementId, FontWeight, Global, MouseButton, SharedString, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::format::hash_text_seed;
use crate::design::icons::{IconKind, icon};
use crate::design::json_light::JsonVal;
use crate::design::theme::Palette;

use super::meta::{mmss, voice_duration};

const WAVEFORM_BAR_COUNT: usize = 22;
const MAX_WAVEFORM_RAW_BYTES: usize = 32 * 1024;
const MAX_WAVEFORM_SAMPLES: usize = 1024;
const WAVEFORM_CACHE_CAP: usize = 512;

#[derive(Default)]
struct VoiceWaveformCacheGlobal {
    entries: HashMap<u64, [f32; WAVEFORM_BAR_COUNT]>,
}

impl Global for VoiceWaveformCacheGlobal {}

fn extract_waveform_from_val(val: &JsonVal) -> Option<Vec<f32>> {
    for key in [
        "waveformSamples",
        "waveform",
        "waveForm",
        "peaks",
        "samples",
    ] {
        let Some(field) = val.get(key) else {
            continue;
        };
        if let Some(arr) = field.as_array() {
            let nums: Vec<f32> = arr
                .iter()
                .take(MAX_WAVEFORM_SAMPLES)
                .filter_map(|item| match item {
                    JsonVal::Int(n) => Some((*n).max(0) as f32),
                    JsonVal::Float(f) if f.is_finite() => Some((*f).max(0.0) as f32),
                    JsonVal::Str(s) => s.trim().parse::<f32>().ok().map(|v| v.max(0.0)),
                    _ => None,
                })
                .collect();
            if !nums.is_empty() {
                return Some(nums);
            }
        } else if let Some(s) = field.as_str() {
            let trimmed = s.trim();
            if trimmed.len() > MAX_WAVEFORM_RAW_BYTES {
                continue;
            }
            if trimmed.starts_with('[')
                && let Some(parsed) = JsonVal::parse(trimmed)
                && let Some(arr) = parsed.as_array()
            {
                let nums: Vec<f32> = arr
                    .iter()
                    .take(MAX_WAVEFORM_SAMPLES)
                    .filter_map(|item| match item {
                        JsonVal::Int(n) => Some((*n).max(0) as f32),
                        JsonVal::Float(f) if f.is_finite() => Some((*f).max(0.0) as f32),
                        _ => None,
                    })
                    .collect();
                if !nums.is_empty() {
                    return Some(nums);
                }
            } else {
                let nums: Vec<f32> = trimmed
                    .split([',', ';', ' ', '|'])
                    .take(MAX_WAVEFORM_SAMPLES)
                    .filter_map(|tok| tok.trim().parse::<f32>().ok().map(|v| v.max(0.0)))
                    .collect();
                if !nums.is_empty() {
                    return Some(nums);
                }
            }
        }
    }
    None
}

/// Extract normalized `0.0..=1.0` waveform amplitudes from `m.raw` (`waveformSamples` / `waveform`),
/// resampled into `bar_count` visual bars (bounded to 32 KiB raw JSON and 1,024 samples).
pub(super) fn voice_waveform_samples(m: &domain::Message, bar_count: usize) -> Option<Vec<f32>> {
    let raw = m.raw.trim_start();
    if !raw.starts_with('{') || raw.len() > MAX_WAVEFORM_RAW_BYTES || bar_count == 0 {
        return None;
    }
    let root = JsonVal::parse(raw)?;
    let samples = root
        .nested_json("params")
        .and_then(|p| extract_waveform_from_val(&p))
        .or_else(|| {
            root.nested_json("content").and_then(|c| {
                c.nested_json("params")
                    .and_then(|p| extract_waveform_from_val(&p))
                    .or_else(|| extract_waveform_from_val(&c))
            })
        })
        .or_else(|| extract_waveform_from_val(&root))?;

    let max_val = samples.iter().copied().fold(0.0f32, f32::max);
    let scale = if max_val > 1.0 { max_val } else { 1.0 };
    let n = samples.len();
    let mut bars = Vec::with_capacity(bar_count);
    for i in 0..bar_count {
        let start = (i * n) / bar_count;
        let end = (((i + 1) * n) / bar_count).max(start + 1).min(n);
        let peak = samples[start..end].iter().copied().fold(0.0f32, f32::max);
        bars.push((peak / scale).clamp(0.0, 1.0));
    }
    Some(bars)
}

fn cached_voice_waveform_bars(msg: &domain::Message, cx: &mut App) -> [f32; WAVEFORM_BAR_COUNT] {
    let mut h = DefaultHasher::new();
    msg.id.hash(&mut h);
    msg.cli_id.hash(&mut h);
    msg.ts.hash(&mut h);
    msg.raw.hash(&mut h);
    let key = h.finish();
    if let Some(hit) = cx
        .try_global::<VoiceWaveformCacheGlobal>()
        .and_then(|g| g.entries.get(&key).copied())
    {
        return hit;
    }
    let vec_bars = voice_waveform_samples(msg, WAVEFORM_BAR_COUNT).unwrap_or_else(|| {
        let seed = hash_text_seed(&format!("{}-{}", msg.id, msg.ts));
        (0..WAVEFORM_BAR_COUNT)
            .map(|i| {
                let v = ((seed.wrapping_mul(31).wrapping_add((i as u64) * 17)) % 16) as f32;
                v / 15.0
            })
            .collect()
    });
    let mut arr = [0.2f32; WAVEFORM_BAR_COUNT];
    for (dst, src) in arr.iter_mut().zip(vec_bars) {
        *dst = src;
    }
    let g = cx.default_global::<VoiceWaveformCacheGlobal>();
    if g.entries.len() >= WAVEFORM_CACHE_CAP {
        g.entries.clear();
    }
    g.entries.insert(key, arr);
    arr
}

fn normalized_voice_duration_secs(msg: &domain::Message, att: &domain::Attachment) -> i64 {
    let mut raw_dur = voice_duration(msg);
    if raw_dur <= 0 {
        let t = msg.raw.trim_start();
        if t.starts_with('{')
            && let Some(v) = JsonVal::parse(t)
            && let Some(params) = v.nested_json("params")
        {
            for k in ["duration", "length", "msgTime", "voiceDuration"] {
                let n = params.num_field(k);
                if n > 0 {
                    raw_dur = n;
                    break;
                }
            }
        }
    }
    if raw_dur <= 0 && att.size > 0 {
        raw_dur = att.size;
    }
    // Zalo voice messages are capped at 5 minutes (300s); values > 600 are milliseconds.
    if raw_dur > 600 {
        raw_dur.min(86_400_000).saturating_add(500) / 1000
    } else {
        raw_dur.max(0)
    }
}

pub(super) fn render_voice_bubble(
    idx: usize,
    msg: &domain::Message,
    att: &domain::Attachment,
    pal: Palette,
    lang: Lang,
    cx: &mut App,
) -> AnyElement {
    let url = if !att.href.trim().is_empty() {
        att.href.trim().to_string()
    } else {
        att.url.trim().to_string()
    };
    let meta_dur = normalized_voice_duration_secs(msg, att);
    let (is_playing, elapsed_secs, live_dur_secs) = {
        let chat = AppRegistry::get(cx).chat.read(cx);
        let active = !url.is_empty() && chat.playing_voice_url.as_deref() == Some(url.as_str());
        if active {
            (true, chat.voice_elapsed_secs, chat.voice_duration_secs)
        } else {
            (false, 0.0, 0.0)
        }
    };
    let total_secs_f = if live_dur_secs > 0.0 {
        live_dur_secs
    } else {
        meta_dur as f32
    };
    let total_secs_i = total_secs_f.round() as i64;
    let dur_label = if is_playing {
        let el = elapsed_secs.floor() as i64;
        if total_secs_i > 0 {
            format!("{} / {}", mmss(el.min(total_secs_i)), mmss(total_secs_i))
        } else {
            mmss(el)
        }
    } else if meta_dur > 0 {
        mmss(meta_dur)
    } else {
        t(lang, "Thoại", "Voice").to_string()
    };

    let play_url = url.clone();
    let play_raw = msg.raw.clone();

    let bars = cached_voice_waveform_bars(msg, cx);

    let filled_bars = if is_playing {
        if total_secs_f > 0.0 {
            let ratio = (elapsed_secs / total_secs_f).clamp(0.0, 1.0);
            ((ratio * bars.len() as f32).ceil() as usize).clamp(1, bars.len())
        } else {
            ((elapsed_secs * 4.0) as usize % bars.len()) + 1
        }
    } else {
        0
    };

    let mut wave = div().flex().items_center().gap(px(2.5)).h(px(24.0));
    for (i, amp) in bars.iter().enumerate() {
        let h = 5.0 + (amp.clamp(0.0, 1.0) * 17.0);
        wave = wave.child(div().w(px(3.0)).h(px(h)).rounded_full().bg(
            if is_playing && i < filled_bars {
                pal.accent2
            } else {
                pal.faint
            },
        ));
    }

    div()
        .id(ElementId::Name(SharedString::from(format!("voice-{idx}"))))
        .flex()
        .items_center()
        .gap(px(10.0))
        .min_w(px(216.0))
        .py(px(2.0))
        .child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "voice-btn-{idx}"
                ))))
                .size(px(34.0))
                .rounded_full()
                .bg(pal.accent)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.accent2))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    if play_url.is_empty() {
                        AppRegistry::cloned(cx).show_toast(
                            t(
                                lang,
                                "Không tìm thấy tệp âm thanh",
                                "Voice audio URL unavailable",
                            ),
                            true,
                            cx,
                        );
                        return;
                    }
                    actions::media::toggle_voice_playback(
                        play_url.clone(),
                        play_raw.clone(),
                        meta_dur,
                        cx,
                    );
                })
                .child(icon(
                    if is_playing {
                        IconKind::Pause
                    } else {
                        IconKind::Play
                    },
                    15.0,
                    pal.accent_ink,
                )),
        )
        .child(wave)
        .child(
            div()
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.text2)
                .child(dur_label),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_waveform_samples_parses_json_array_and_csv_from_params() {
        let msg_arr = domain::Message {
            raw: r#"{"params":"{\"duration\":4500,\"waveformSamples\":[0,25,50,100]}"}"#.into(),
            ..Default::default()
        };
        let bars = voice_waveform_samples(&msg_arr, 4).expect("waveform parsed");
        assert_eq!(bars.len(), 4);
        assert!((bars[0] - 0.0).abs() < 1e-5);
        assert!((bars[1] - 0.25).abs() < 1e-5);
        assert!((bars[2] - 0.5).abs() < 1e-5);
        assert!((bars[3] - 1.0).abs() < 1e-5);

        let att = domain::Attachment::default();
        assert_eq!(normalized_voice_duration_secs(&msg_arr, &att), 5);

        let msg_csv = domain::Message {
            raw: r#"{"waveform":"10,20,40,80"}"#.into(),
            ..Default::default()
        };
        let csv_bars = voice_waveform_samples(&msg_csv, 4).expect("csv waveform parsed");
        assert!((csv_bars[3] - 1.0).abs() < 1e-5);
        assert!((csv_bars[0] - 0.125).abs() < 1e-5);
    }
}
