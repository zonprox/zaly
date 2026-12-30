//! Internal mappers for own profile, user profiles, friends, and friend requests.

use serde_json::Value;
use zalo_domain::model::MeProfile;
use zalo_domain::model::social::{FriendItem, FriendRequest, UserProfileDetail};

use super::{bool_of, num_of, str_of};

pub(crate) fn me_profile_from(v: &Value) -> MeProfile {
    MeProfile {
        uid: str_of(v, "uid"),
        global: str_of(v, "global"),
        name: str_of(v, "name"),
        avatar: str_of(v, "avatar"),
        status: str_of(v, "status"),
        cover: str_of(v, "cover"),
        gender: num_of(v, "gender"),
        sdob: str_of(v, "sdob"),
        phone: str_of(v, "phone"),
    }
}

pub(crate) fn user_profile_from(v: &Value) -> UserProfileDetail {
    UserProfileDetail {
        uid: str_of(v, "uid"),
        name: str_of(v, "name"),
        zalo_name: str_of(v, "zalo_name"),
        avatar: str_of(v, "avatar"),
        cover: str_of(v, "cover"),
        status: str_of(v, "status"),
        sdob: str_of(v, "sdob"),
        phone: str_of(v, "phone"),
        gender: v.get("gender").and_then(|x| x.as_i64()).unwrap_or(-1),
        is_friend: bool_of(v, "is_friend"),
        online: bool_of(v, "online"),
        oa: bool_of(v, "oa"),
        cloud: bool_of(v, "cloud"),
    }
}

pub(crate) fn friend_item_from(v: &Value) -> FriendItem {
    FriendItem {
        uid: str_of(v, "uid"),
        name: str_of(v, "name"),
        zalo_name: str_of(v, "zalo_name"),
        avatar: str_of(v, "avatar"),
        status: str_of(v, "status"),
        online: bool_of(v, "online"),
        gender: num_of(v, "gender"),
        sdob: str_of(v, "sdob"),
    }
}

pub(crate) fn friend_request_from(v: &Value, force_incoming: Option<bool>) -> FriendRequest {
    FriendRequest {
        uid: str_of(v, "uid"),
        name: str_of(v, "name"),
        avatar: str_of(v, "avatar"),
        msg: str_of(v, "msg"),
        ts: num_of(v, "ts"),
        incoming: force_incoming.unwrap_or_else(|| bool_of(v, "incoming")),
    }
}
