//! Social domain service (`own_profile`, friends, friend requests, groups, presence, and notifications).

pub mod friends;
pub mod group_actions;
pub mod groups;
pub mod notifications;
pub mod presence;
pub mod profile;
pub mod resolve;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;
use zalo_domain::model::auth::MeProfile;
use zalo_domain::model::conversation::Thread;
use zalo_domain::model::group::{GroupInfo, GroupLinkInfo, GroupSettings};
use zalo_domain::model::social::{
    FriendItem, FriendRequest, NotificationItem, UserMini, UserProfileDetail,
};

use crate::context::EngineContext;

/// Instance-owned social, profile, group, presence, and notification service.
#[derive(Clone)]
pub struct SocialService<'a> {
    pub(crate) ctx: &'a EngineContext,
}

impl<'a> SocialService<'a> {
    pub(crate) fn new(ctx: &'a EngineContext) -> Self {
        Self { ctx }
    }

    pub async fn own_profile(&self) -> MeProfile {
        profile::own_profile(self.ctx).await.unwrap_or_default()
    }

    pub async fn update_own_profile(
        &self,
        name: &str,
        gender: i64,
        dob: &str,
    ) -> Result<(), String> {
        profile::update_own_profile(self.ctx, name, gender, dob).await
    }

    pub fn avatar_preview_data_uri(&self, path: &str) -> Result<String, String> {
        profile::avatar_preview_data_uri(path)
    }

    pub async fn upload_profile_avatar(
        &self,
        path: &str,
        zoom: f32,
        off_x: f32,
        off_y: f32,
    ) -> Result<(), String> {
        profile::upload_profile_avatar(self.ctx, Path::new(path), zoom, off_x, off_y).await
    }

    pub async fn user_profile(&self, uid: &str) -> Result<UserProfileDetail, String> {
        profile::user_profile(self.ctx, uid).await
    }

    pub fn seed_user_mini(&self, uid: &str, global: &str, name: &str, avatar: &str) {
        self.ctx
            .presence_caches
            .seed_user_mini(uid, global, name, avatar);
    }

    pub fn cached_user_mini(&self, uid: &str) -> Option<UserMini> {
        self.ctx.presence_caches.cached_user_mini(uid)
    }

    pub async fn resolve_user_profiles_batch(
        &self,
        uids: Vec<String>,
    ) -> HashMap<String, UserMini> {
        profile::resolve_user_profiles_batch(self.ctx, uids).await
    }

    pub async fn friend_last_online_checked(&self, uid: &str) -> Result<Option<String>, String> {
        profile::friend_last_online_checked(self.ctx, uid).await
    }

    pub async fn friend_last_online(&self, uid: &str) -> Option<String> {
        profile::friend_last_online(self.ctx, uid).await
    }

    pub async fn refresh_friends_presence_batch(
        &self,
        uids: Vec<String>,
    ) -> Vec<(String, Option<String>)> {
        profile::refresh_friends_presence_batch(self.ctx, uids).await
    }

    pub fn cached_friend_presence(&self, uid: &str) -> Option<Option<String>> {
        self.ctx.presence_caches.cached_friend_presence(uid)
    }

    pub fn note_friend_presence(&self, uid: &str, status: Option<String>) {
        self.ctx.presence_caches.note_friend_presence(uid, status);
    }

    pub async fn friends_list(&self) -> Result<Vec<FriendItem>, String> {
        friends::friends_list(self.ctx).await
    }

    pub async fn friends_list_refresh(&self, force: bool) -> Result<Vec<FriendItem>, String> {
        friends::friends_list_refresh(self.ctx, force).await
    }

    pub async fn friend_requests_incoming(&self) -> Result<Vec<FriendRequest>, String> {
        friends::friend_requests_incoming(self.ctx).await
    }

    pub async fn friend_requests_sent(&self) -> Result<Vec<FriendRequest>, String> {
        friends::friend_requests_sent(self.ctx).await
    }

    pub async fn find_user_by_phone(&self, phone: &str) -> Result<UserProfileDetail, String> {
        friends::find_user_by_phone(self.ctx, phone).await
    }

    pub async fn send_friend_request(&self, to_uid: &str, msg: &str) -> Result<(), String> {
        friends::send_friend_request(self.ctx, to_uid, msg).await
    }

    pub async fn accept_friend(&self, fid: &str) -> Result<(), String> {
        friends::accept_friend_request(self.ctx, fid).await
    }

    pub async fn reject_friend(&self, fid: &str) -> Result<(), String> {
        friends::reject_friend_request(self.ctx, fid).await
    }

    pub async fn undo_friend_request(&self, fid: &str) -> Result<(), String> {
        friends::undo_friend_request(self.ctx, fid).await
    }

    pub async fn remove_friend(&self, fid: &str) -> Result<(), String> {
        friends::remove_friend(self.ctx, fid).await
    }

    pub async fn set_block_friend(&self, fid: &str, block: bool) -> Result<(), String> {
        friends::set_block_friend(self.ctx, fid, block).await
    }

    pub async fn blocked_list(&self) -> Result<Vec<FriendItem>, String> {
        friends::blocked_list(self.ctx).await
    }

    pub async fn set_block_feed(&self, fid: &str, block: bool) -> Result<(), String> {
        friends::set_block_feed(self.ctx, fid, block).await
    }

    pub async fn related_groups(&self, fid: &str) -> Result<Vec<String>, String> {
        friends::related_groups(self.ctx, fid).await
    }

    pub async fn group_info(&self, tid: &str) -> GroupInfo {
        groups::group_info(self.ctx, tid).await
    }

    pub async fn rename_group(&self, tid: &str, name: &str) -> Result<(), String> {
        group_actions::rename_group(self.ctx, tid, name).await
    }

    pub async fn create_group(&self, name: &str, members: &[String]) -> Result<String, String> {
        group_actions::create_group(self.ctx, name, members).await
    }

    pub async fn group_invite_members(&self, gid: &str, members: &[String]) -> Result<(), String> {
        group_actions::group_invite_members(self.ctx, gid, members).await
    }

    pub async fn group_remove_members(&self, gid: &str, members: &[String]) -> Result<(), String> {
        group_actions::group_remove_members(self.ctx, gid, members).await
    }

    pub async fn group_leave(&self, gid: &str, silent: bool) -> Result<(), String> {
        group_actions::group_leave(self.ctx, gid, silent).await
    }

    pub async fn group_disperse(&self, gid: &str) -> Result<(), String> {
        group_actions::group_disperse(self.ctx, gid).await
    }

    pub async fn group_link(&self, gid: &str, action: &str) -> Result<String, String> {
        group_actions::group_link(self.ctx, gid, action).await
    }

    pub async fn group_link_info(&self, link: &str) -> Result<GroupLinkInfo, String> {
        group_actions::group_link_info(self.ctx, link).await
    }

    pub async fn join_group_by_link(&self, link: &str) -> Result<String, String> {
        group_actions::join_group_by_link(self.ctx, link).await
    }

    pub async fn update_group_settings(
        &self,
        gid: &str,
        settings: &GroupSettings,
    ) -> Result<(), String> {
        group_actions::update_group_settings_patch(
            self.ctx,
            gid,
            &group_actions::group_settings_to_patch(settings),
        )
        .await
    }

    pub async fn set_group_link_enabled(&self, gid: &str, enabled: bool) -> Result<(), String> {
        group_actions::update_group_settings_patch(self.ctx, gid, &json!({ "enableLink": enabled }))
            .await
    }

    pub async fn upload_group_avatar(&self, gid: &str, path: &str) -> Result<String, String> {
        group_actions::upload_group_avatar(self.ctx, gid, path).await
    }

    pub fn load_notif_read_state(&self) -> (i64, HashSet<String>) {
        notifications::load_notif_read_state(self.ctx)
    }

    pub fn save_notif_read_state(&self, seen_ts: i64, read_ids: &HashSet<String>) {
        notifications::save_notif_read_state(self.ctx, seen_ts, read_ids);
    }

    pub async fn load_notifications(
        &self,
        my_name: &str,
        threads: &[Thread],
        incoming_reqs: &[FriendRequest],
    ) -> Vec<NotificationItem> {
        notifications::load_notifications(self.ctx, my_name, threads, incoming_reqs).await
    }
}

pub fn looks_unresolved_uid_name(name: &str, uid: &str) -> bool {
    crate::wire_mappers::group::looks_unresolved_uid_name(name, uid)
}

pub(crate) fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
