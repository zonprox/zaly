//! Message reactions, burst animations, personal quick-react bar configuration, and reaction profile lookups.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AsyncApp};
use zalo_content::reaction::{
    ReactionEvent, apply_reaction_active_with_lang, can_send_reaction, canonical_reaction_icon,
};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;

use crate::AppRegistry;
use crate::actions::chat_helpers::msg_key;
use crate::actions::{now_ms, toast_async_if_guard};
use crate::runtime::spawn_bg;
use crate::stores::picker::QUICK_REACTION_CODES;
use crate::stores::types::ReactionBurst;

pub fn trigger_reaction_burst(key: String, icon: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let seq = reg.chat.update(cx, |c, cx| {
        c.burst_seq = c.burst_seq.wrapping_add(1);
        let seq = c.burst_seq;
        c.heart_bursts.push(ReactionBurst {
            seq,
            msg_key: key,
            icon,
        });
        if c.heart_bursts.len() > 24 {
            let extra = c.heart_bursts.len() - 24;
            c.heart_bursts.drain(..extra);
        }
        cx.notify();
        seq
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        cx.background_executor()
            .timer(Duration::from_millis(750))
            .await;
        reg.chat.update(cx, |c, cx| {
            let before = c.heart_bursts.len();
            c.heart_bursts.retain(|b| b.seq != seq);
            if c.heart_bursts.len() != before {
                cx.notify();
            }
        });
    })
    .detach();
}

pub fn react_to(idx: usize, icon: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let Some(msg) = reg.chat.read(cx).messages.get(idx).cloned() else {
        return;
    };
    if !can_send_reaction(&msg) {
        return;
    }

    let clean_icon = canonical_reaction_icon(&icon).into_owned();
    let my_uid = reg.session.read(cx).effective_uid().to_string();
    let guard = reg.session_guard(cx);
    let msg_id = msg.id.clone();
    let cli_id = msg.cli_id.clone();
    let key = msg_key(&msg);
    let react_key = (tid.clone(), key.clone(), clean_icon.clone());
    let ts = now_ms();
    let lang = reg.lang(cx);

    let inserted = reg.chat.update(cx, |c, cx| {
        if !c.inflight_reacts.insert(react_key.clone()) {
            return false;
        }
        let ev = ReactionEvent {
            thread_id: &tid,
            msg_id: &key,
            icon: &clean_icon,
            uid: &my_uid,
            removed: clean_icon.is_empty(),
        };
        if let Some(m) = c.messages.get_mut(idx) {
            apply_reaction_active_with_lang(Some(&tid), std::slice::from_mut(m), &ev, lang);
        }
        if !clean_icon.is_empty() {
            c.pending_own_reacts
                .push((key.clone(), clean_icon.clone(), ts));
            if c.pending_own_reacts.len() > 64 {
                let extra = c.pending_own_reacts.len() - 64;
                c.pending_own_reacts.drain(..extra);
            }
        }
        cx.notify();
        true
    });
    if !inserted {
        return;
    }
    reg.overlay.update(cx, |o, cx| {
        o.close_popovers();
        cx.notify();
    });
    trigger_reaction_burst(key, clean_icon.clone(), cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let res = spawn_bg(async move {
            engine
                .messaging()
                .react(&tid_bg, &msg_id, &cli_id, &clean_icon)
                .await
        })
        .await;
        cx.update(|cx| {
            if guard.is_valid(reg.session.read(cx)) {
                reg.chat.update(cx, |c, _| {
                    c.inflight_reacts.remove(&react_key);
                });
            }
        });
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn send_quick_reaction(idx: usize, icon: String, cx: &mut App) {
    react_to(idx, icon, cx);
}

pub fn pick_reaction(idx: usize, icon: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let clean_icon = canonical_reaction_icon(&icon).into_owned();
    reg.settings.update(cx, |s, cx| {
        s.quick_react_code = clean_icon.clone();
        cx.notify();
    });
    react_to(idx, clean_icon, cx);
}

pub fn set_quick_react_default_only(code: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let clean = canonical_reaction_icon(&code).into_owned();
    let patch = domain::ShellSettingsPatch {
        quick_react_default: Some(clean),
        ..Default::default()
    };
    let _ = reg.update_shell_settings(&patch, cx);
}

pub fn toggle_personal_quick_react(code: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let clean = canonical_reaction_icon(&code).into_owned();
    if clean.is_empty() {
        return;
    }
    let mut bar = reg.settings.read(cx).shell_settings.quick_react_bar.clone();
    if let Some(pos) = bar
        .iter()
        .position(|c| canonical_reaction_icon(c) == clean.as_str())
    {
        if bar.len() <= 1 {
            let lang = reg.lang(cx);
            reg.show_toast(
                t(
                    lang,
                    "Phải giữ lại ít nhất 1 biểu tượng",
                    "Keep at least 1 quick reaction",
                ),
                true,
                cx,
            );
            return;
        }
        bar.remove(pos);
    } else {
        if bar.len() >= 8 {
            let lang = reg.lang(cx);
            reg.show_toast(
                t(
                    lang,
                    "Thanh cảm xúc tối đa 8 biểu tượng",
                    "Quick reaction bar supports up to 8 reactions",
                ),
                true,
                cx,
            );
            return;
        }
        bar.push(clean);
    }
    let default = bar
        .first()
        .cloned()
        .unwrap_or_else(|| "/-heart".to_string());
    let patch = domain::ShellSettingsPatch {
        quick_react_bar: Some(bar),
        quick_react_default: Some(default),
        ..Default::default()
    };
    let _ = reg.update_shell_settings(&patch, cx);
}

pub fn reorder_personal_quick_react(from_idx: usize, to_idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let mut bar = reg.settings.read(cx).shell_settings.quick_react_bar.clone();
    if from_idx >= bar.len() || to_idx >= bar.len() || from_idx == to_idx {
        return;
    }
    let item = bar.remove(from_idx);
    bar.insert(to_idx, item);
    let default = bar
        .first()
        .cloned()
        .unwrap_or_else(|| "/-heart".to_string());
    let patch = domain::ShellSettingsPatch {
        quick_react_bar: Some(bar),
        quick_react_default: Some(default),
        ..Default::default()
    };
    let _ = reg.update_shell_settings(&patch, cx);
}

pub fn reset_personal_quick_react(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let bar: Vec<String> = QUICK_REACTION_CODES.iter().map(|s| s.to_string()).collect();
    let patch = domain::ShellSettingsPatch {
        quick_react_bar: Some(bar),
        quick_react_default: Some("/-heart".to_string()),
        ..Default::default()
    };
    let _ = reg.update_shell_settings(&patch, cx);
    let lang = reg.lang(cx);
    reg.show_toast(
        t(
            lang,
            "Đã đặt lại thanh cảm xúc mặc định",
            "Reset quick reaction bar to defaults",
        ),
        false,
        cx,
    );
}

/// Seed a live reaction sender's display name into `OverlayStore.react_profiles` when valid.
pub(crate) fn seed_reaction_sender_name(
    reg: &AppRegistry,
    uid: &str,
    sender_name: &str,
    cx: &mut App,
) {
    let uid = uid.trim();
    let name = sender_name.trim();
    if uid.is_empty() || uid == "0" || zalo_engine::social::looks_unresolved_uid_name(name, uid) {
        return;
    }
    reg.overlay.update(cx, |o, cx| {
        let needs_update = o
            .react_profiles
            .get(uid)
            .map(|p| zalo_engine::social::looks_unresolved_uid_name(&p.name, uid))
            .unwrap_or(true);
        if !needs_update {
            return;
        }
        if !o.react_profiles.contains_key(uid) && o.react_profiles.len() >= 512 {
            o.react_profiles.clear();
        }
        let entry = o.react_profiles.entry(uid.to_string()).or_default();
        entry.name = name.to_string();
        cx.notify();
    });
}

/// Returns `true` when any in-memory store already knows a real display name for `uid`.
pub(crate) fn has_known_reactor_name(
    reg: &AppRegistry,
    thread_id: &str,
    uid: &str,
    cx: &App,
) -> bool {
    let key = uid.trim();
    if key.is_empty() || key == "0" {
        return true;
    }
    let valid = |cand: &str| !zalo_engine::social::looks_unresolved_uid_name(cand, key);
    let sess = reg.session.read(cx);
    if key == sess.effective_uid() {
        return true;
    }
    if reg
        .social
        .read(cx)
        .aliases
        .get(key)
        .is_some_and(|a| valid(a))
    {
        return true;
    }
    if reg
        .overlay
        .read(cx)
        .react_profiles
        .get(key)
        .is_some_and(|p| valid(&p.name))
    {
        return true;
    }
    if reg.cached_user_mini(key).is_some_and(|m| valid(&m.name)) {
        return true;
    }
    {
        let info = reg.info.read(cx);
        if info
            .group_info
            .members
            .iter()
            .any(|m| (m.uid == key || m.global == key) && valid(&m.name))
        {
            return true;
        }
        if let Some(g) = info.group_info_cache.get(thread_id)
            && g.members
                .iter()
                .any(|m| (m.uid == key || m.global == key) && valid(&m.name))
        {
            return true;
        }
    }
    if reg
        .conversation
        .read(cx)
        .threads
        .iter()
        .any(|t| t.id == key && !t.group && valid(&t.name))
    {
        return true;
    }
    reg.social
        .read(cx)
        .friends
        .iter()
        .any(|f| f.uid == key && valid(&f.name))
}

const REACT_UID_COOLDOWN_SECS: u64 = 30;
const MAX_REACT_UID_COOLDOWNS: usize = 512;

fn select_reaction_uids_with_cooldown(
    uids: Vec<String>,
    react_profiles: &HashMap<String, domain::UserMini>,
    cooldowns: &mut HashMap<String, Instant>,
    now: Instant,
) -> Vec<String> {
    if cooldowns.len() >= MAX_REACT_UID_COOLDOWNS {
        cooldowns.retain(|_, ts| now.duration_since(*ts).as_secs() < REACT_UID_COOLDOWN_SECS);
        if cooldowns.len() >= MAX_REACT_UID_COOLDOWNS {
            cooldowns.clear();
        }
    }
    let mut seen = HashSet::new();
    let mut missing = Vec::new();
    for raw in uids {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "0" {
            continue;
        }
        let uid = trimmed.to_string();
        if !seen.insert(uid.clone()) {
            continue;
        }
        let needs_fetch = react_profiles
            .get(&uid)
            .map(|p| {
                zalo_engine::social::looks_unresolved_uid_name(&p.name, &uid)
                    || p.avatar.trim().is_empty()
            })
            .unwrap_or(true);
        if !needs_fetch {
            continue;
        }
        let cooled_down = cooldowns
            .get(&uid)
            .is_some_and(|ts| now.duration_since(*ts).as_secs() < REACT_UID_COOLDOWN_SECS);
        if cooled_down {
            continue;
        }
        if cooldowns.len() < MAX_REACT_UID_COOLDOWNS {
            cooldowns.insert(uid.clone(), now);
        }
        missing.push(uid);
        if missing.len() >= 64 {
            break;
        }
    }
    missing
}

/// Fetch `UserMini` profiles for reaction senders missing a resolved name or avatar.
pub fn load_reaction_profiles(key: String, uids: Vec<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || uids.is_empty() {
        return;
    }
    let now = Instant::now();
    let missing: Vec<String> = reg.overlay.update(cx, |o, _| {
        if o.react_last_fetch == key {
            return Vec::new();
        }
        let batch = select_reaction_uids_with_cooldown(
            uids,
            &o.react_profiles,
            &mut o.react_uid_cooldowns,
            now,
        );
        if !batch.is_empty() {
            o.react_last_fetch = key.clone();
        }
        batch
    });
    if missing.is_empty() {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let fetched =
            spawn_bg(async move { engine.social().resolve_user_profiles_batch(missing).await })
                .await
                .unwrap_or_default();
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            if fetched.is_empty() {
                reg.overlay.update(cx, |o, _| {
                    if o.react_last_fetch == key {
                        o.react_last_fetch.clear();
                    }
                });
                return;
            }
            reg.overlay.update(cx, |o, cx| {
                for (uid, profile) in fetched {
                    if !o.react_profiles.contains_key(&uid) && o.react_profiles.len() >= 512 {
                        o.react_profiles.clear();
                    }
                    let entry = o.react_profiles.entry(uid.clone()).or_default();
                    if !zalo_engine::social::looks_unresolved_uid_name(&profile.name, &uid) {
                        entry.name = profile.name;
                    }
                    if !profile.avatar.trim().is_empty() {
                        entry.avatar = profile.avatar;
                    }
                }
                cx.notify();
            });
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaction_uid_cooldown_throttles_alternating_unresolved_uids_and_caps_map() {
        let profiles = HashMap::new();
        let mut cooldowns = HashMap::new();
        let t0 = Instant::now();

        let b1 = select_reaction_uids_with_cooldown(
            vec!["100001".into(), "100002".into(), "100001".into()],
            &profiles,
            &mut cooldowns,
            t0,
        );
        assert_eq!(b1, vec!["100001".to_string(), "100002".to_string()]);

        // Repeated / alternating reaction events within the 30s cooldown must not re-fetch.
        let b2 = select_reaction_uids_with_cooldown(
            vec!["100002".into(), "100001".into()],
            &profiles,
            &mut cooldowns,
            t0 + Duration::from_secs(5),
        );
        assert!(b2.is_empty());

        // After cooldown elapses, retry is permitted.
        let b3 = select_reaction_uids_with_cooldown(
            vec!["100001".into()],
            &profiles,
            &mut cooldowns,
            t0 + Duration::from_secs(REACT_UID_COOLDOWN_SECS + 1),
        );
        assert_eq!(b3, vec!["100001".to_string()]);
    }
}
