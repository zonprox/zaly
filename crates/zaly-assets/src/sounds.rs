//! Built-in notification sounds and call ringtones (Mixkit Free License).

/// Bundled sound pack extracted into the user sounds directory on first run.
///
/// The logical filenames (`noti-*.mp3`, `ringtone-*.mp3`) are preserved verbatim for
/// backwards compatibility with existing `shell-settings.json` configurations.
pub const BUNDLED_SOUNDS: &[(&str, &[u8])] = &[
    (
        "noti-bells.mp3",
        include_bytes!("../../../assets/sounds/notifications/noti-bells.mp3"),
    ),
    (
        "noti-bubble.mp3",
        include_bytes!("../../../assets/sounds/notifications/noti-bubble.mp3"),
    ),
    (
        "noti-chime.mp3",
        include_bytes!("../../../assets/sounds/notifications/noti-chime.mp3"),
    ),
    (
        "noti-confirm.mp3",
        include_bytes!("../../../assets/sounds/notifications/noti-confirm.mp3"),
    ),
    (
        "noti-digital.mp3",
        include_bytes!("../../../assets/sounds/notifications/noti-digital.mp3"),
    ),
    (
        "noti-doorbell.mp3",
        include_bytes!("../../../assets/sounds/notifications/noti-doorbell.mp3"),
    ),
    (
        "noti-elevator.mp3",
        include_bytes!("../../../assets/sounds/notifications/noti-elevator.mp3"),
    ),
    (
        "noti-flute.mp3",
        include_bytes!("../../../assets/sounds/notifications/noti-flute.mp3"),
    ),
    (
        "noti-interface.mp3",
        include_bytes!("../../../assets/sounds/notifications/noti-interface.mp3"),
    ),
    (
        "noti-longpop.mp3",
        include_bytes!("../../../assets/sounds/notifications/noti-longpop.mp3"),
    ),
    (
        "noti-magic.mp3",
        include_bytes!("../../../assets/sounds/notifications/noti-magic.mp3"),
    ),
    (
        "noti-pop.mp3",
        include_bytes!("../../../assets/sounds/notifications/noti-pop.mp3"),
    ),
    (
        "noti-positive.mp3",
        include_bytes!("../../../assets/sounds/notifications/noti-positive.mp3"),
    ),
    (
        "noti-scifi.mp3",
        include_bytes!("../../../assets/sounds/notifications/noti-scifi.mp3"),
    ),
    (
        "ringtone-classic.mp3",
        include_bytes!("../../../assets/sounds/ringtones/ringtone-classic.mp3"),
    ),
    (
        "ringtone-futuristic.mp3",
        include_bytes!("../../../assets/sounds/ringtones/ringtone-futuristic.mp3"),
    ),
    (
        "ringtone-hold.mp3",
        include_bytes!("../../../assets/sounds/ringtones/ringtone-hold.mp3"),
    ),
    (
        "ringtone-marimba.mp3",
        include_bytes!("../../../assets/sounds/ringtones/ringtone-marimba.mp3"),
    ),
    (
        "ringtone-marimba-waiting.mp3",
        include_bytes!("../../../assets/sounds/ringtones/ringtone-marimba-waiting.mp3"),
    ),
    (
        "ringtone-old.mp3",
        include_bytes!("../../../assets/sounds/ringtones/ringtone-old.mp3"),
    ),
    (
        "ringtone-spell.mp3",
        include_bytes!("../../../assets/sounds/ringtones/ringtone-spell.mp3"),
    ),
    (
        "ringtone-toy.mp3",
        include_bytes!("../../../assets/sounds/ringtones/ringtone-toy.mp3"),
    ),
    (
        "ringtone-urgent.mp3",
        include_bytes!("../../../assets/sounds/ringtones/ringtone-urgent.mp3"),
    ),
    (
        "ringtone-vintage.mp3",
        include_bytes!("../../../assets/sounds/ringtones/ringtone-vintage.mp3"),
    ),
    (
        "ringtone-waiting.mp3",
        include_bytes!("../../../assets/sounds/ringtones/ringtone-waiting.mp3"),
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_bundled_sounds_are_present_and_non_empty() {
        assert_eq!(BUNDLED_SOUNDS.len(), 25);
        for (name, bytes) in BUNDLED_SOUNDS {
            assert!(name.ends_with(".mp3"), "unexpected sound name: {name}");
            assert!(!bytes.is_empty(), "empty sound asset: {name}");
        }
    }
}
