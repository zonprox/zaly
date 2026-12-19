//! Hexagonal port traits implemented by infrastructure crates (`zalo-storage`, `zalo-media`, `zaly-platform`).

pub mod media;
pub mod platform;
pub mod storage;
pub mod vault;

pub use media::{
    AudioDevicePort, ImageCodecPort, MediaPipelinePort, VideoDevicePort, VideoFrameSinkPort,
};
pub use platform::{
    DiskSpacePort, DiskSpaceStats, IncomingNotification, MemoryTrimPort, NotificationPort,
    NotificationRequest, PlatformShell, SoundItem, SoundPort, UpdaterPort,
};
pub use storage::{
    ConversationLastPatch, ConversationRepository, LocalFileRepository, MessageRepository,
    SearchRepository, SettingsRepository, StorageLifecyclePort, StoredMessageRow,
    SyncStateRepository, TodoRepository,
};
pub use vault::SecretVaultPort;
