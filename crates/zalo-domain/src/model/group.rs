//! Group metadata, member roster index, and group permission settings.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Member entry within a group conversation.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct GroupMember {
    pub uid: String,
    pub name: String,
    pub avatar: String,
    pub global: String,
    pub admin: bool,
}

/// `O(1)` group member lookup index shared via `Arc<GroupMemberIndex>`
/// to avoid cloning the full `Vec<GroupMember>` per message row at 120Hz.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct GroupMemberIndex {
    pub by_uid: HashMap<String, GroupMember>,
    pub by_name_unique: HashMap<String, Option<GroupMember>>,
}

impl GroupMemberIndex {
    /// Build an `O(1)` lookup index from a member slice.
    pub fn from_members(members: &[GroupMember]) -> Self {
        let mut by_uid = HashMap::with_capacity(members.len().saturating_mul(2));
        let mut by_name_unique: HashMap<String, Option<GroupMember>> =
            HashMap::with_capacity(members.len());

        for m in members {
            let uid = m.uid.trim();
            let global = m.global.trim();
            if !uid.is_empty() && uid != "0" {
                by_uid.insert(uid.to_string(), m.clone());
            }
            if !global.is_empty() && global != "0" {
                by_uid.insert(global.to_string(), m.clone());
            }
            let name = m.name.trim();
            if !name.is_empty() {
                match by_name_unique.get(name) {
                    None => {
                        by_name_unique.insert(name.to_string(), Some(m.clone()));
                    }
                    Some(Some(existing)) => {
                        let ex_uid = existing.uid.trim();
                        let ex_global = existing.global.trim();
                        let same_member =
                            (!uid.is_empty() && uid != "0" && (ex_uid == uid || ex_global == uid))
                                || (!global.is_empty()
                                    && global != "0"
                                    && (ex_global == global || ex_uid == global));
                        if !same_member {
                            by_name_unique.insert(name.to_string(), None);
                        }
                    }
                    Some(None) => {}
                }
            }
        }

        Self {
            by_uid,
            by_name_unique,
        }
    }

    /// Resolve a member directly by `uid` or `global` ID.
    pub fn get_by_uid(&self, uid: &str) -> Option<&GroupMember> {
        let key = uid.trim();
        if key.is_empty() || key == "0" {
            return None;
        }
        self.by_uid.get(key)
    }

    /// Resolve a member by `sender_uid` first, falling back to a unique display name.
    pub fn resolve(&self, sender_uid: &str, sender_name: &str) -> Option<&GroupMember> {
        let suid = sender_uid.trim();
        if !suid.is_empty() && suid != "0" {
            return self.get_by_uid(suid);
        }
        let sname = sender_name.trim();
        if sname.is_empty() {
            return None;
        }
        self.by_name_unique.get(sname).and_then(|x| x.as_ref())
    }
}

/// Group permission and moderation flags.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct GroupSettings {
    /// `true` = block regular members from changing group name & avatar (`blockName == 1`).
    pub block_name: bool,
    /// Mark messages from group owner/admins (`signAdminMsg == 1`).
    pub sign_admin_msg: bool,
    /// Only group owner/admins can pin messages, notes, and polls (`setTopicOnly == 1`).
    pub set_topic_only: bool,
    /// Allow new members to read recent messages (`enableMsgHistory == 1`).
    pub enable_msg_history: bool,
    /// Lock creating notes and reminders for regular members (`lockCreatePost == 1`).
    pub lock_create_post: bool,
    /// Lock creating polls for regular members (`lockCreatePoll == 1`).
    pub lock_create_poll: bool,
    /// Lock sending messages for regular members (`lockSendMsg == 1`).
    pub lock_send_msg: bool,
    /// New-member approval mode (`joinAppr == 1`).
    pub join_appr: bool,
    /// Only group owners/admins can add members (`addMemberOnly == 1`).
    pub add_member_only: bool,
    /// Allow joining the group via invite link (`enableLink == 1`).
    pub enable_link: bool,
}

/// Typed wire-ready settings update payload for `/api/group/setting/update`.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupSettingsPatch {
    pub block_name: bool,
    pub sign_admin_msg: bool,
    pub set_topic_only: bool,
    pub enable_msg_history: bool,
    pub lock_create_post: bool,
    pub lock_create_poll: bool,
    pub lock_send_msg: bool,
    pub join_appr: bool,
    pub add_member_only: bool,
}

impl GroupSettings {
    /// Build a typed wire patch struct matching Zalo's camelCase setting keys.
    pub fn to_patch(&self) -> GroupSettingsPatch {
        GroupSettingsPatch {
            block_name: self.block_name,
            sign_admin_msg: self.sign_admin_msg,
            set_topic_only: self.set_topic_only,
            enable_msg_history: self.enable_msg_history,
            lock_create_post: self.lock_create_post,
            lock_create_poll: self.lock_create_poll,
            lock_send_msg: self.lock_send_msg,
            join_appr: self.join_appr,
            add_member_only: self.add_member_only,
        }
    }
}

/// Detailed group info including settings and member roster.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct GroupInfo {
    pub id: String,
    pub name: String,
    pub avatar: String,
    pub total: i64,
    pub creator_id: String,
    pub admin_ids: Vec<String>,
    pub member_avatars: Vec<String>,
    pub settings: GroupSettings,
    pub members: Vec<GroupMember>,
}

/// Preview metadata fetched from a Zalo group invite link (`https://zalo.me/g/<code>`).
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct GroupLinkInfo {
    pub group_id: String,
    pub name: String,
    pub desc: String,
    pub avatar: String,
    pub total_member: i64,
    pub creator_id: String,
    pub link: String,
    pub already_member: bool,
    pub require_approval: bool,
    pub member_avatars: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_member_index_resolves_uid_and_skips_duplicate_names() {
        let members = vec![
            GroupMember {
                uid: "100".into(),
                name: "Alex".into(),
                avatar: "a1".into(),
                global: "g100".into(),
                admin: true,
            },
            GroupMember {
                uid: "200".into(),
                name: "Alex".into(),
                avatar: "a2".into(),
                global: "g200".into(),
                admin: false,
            },
            GroupMember {
                uid: "300".into(),
                name: "Minh".into(),
                avatar: "a3".into(),
                global: String::new(),
                admin: false,
            },
        ];
        let idx = GroupMemberIndex::from_members(&members);
        assert_eq!(
            idx.resolve("g100", "Alex").map(|m| m.uid.as_str()),
            Some("100")
        );
        assert!(idx.resolve("", "Alex").is_none());
        assert_eq!(idx.resolve("", "Minh").map(|m| m.uid.as_str()), Some("300"));
    }
}
