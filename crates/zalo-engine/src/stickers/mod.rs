//! Sticker catalog, personal packs, recent stickers, GIF search/send, and Zalo emoji sprite/font helpers.

pub mod cache;
pub mod emoji;
pub mod gif;
pub mod local_store;
pub mod packs;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_more;

use std::time::{SystemTime, UNIX_EPOCH};

use zalo_domain::model::sticker::{
    EmojiFontSource, EmojiPack, GifItem, RecentSticker, StickerHit, StickerPack, StickerSpriteMeta,
};
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

use crate::context::EngineContext;

pub(crate) const STICKER_HOST: &str = "https://tt-sticker-wpa.chat.zalo.me";

/// Instance-owned sticker, GIF, and emoji service backed by [`EngineContext`].
#[derive(Clone)]
pub struct StickersService<'a> {
    pub(crate) ctx: &'a EngineContext,
}

impl<'a> StickersService<'a> {
    pub(crate) fn new(ctx: &'a EngineContext) -> Self {
        Self { ctx }
    }

    pub async fn search_stickers(&self, keyword: &str) -> Result<Vec<StickerHit>, String> {
        packs::search_stickers(self.ctx, keyword).await
    }

    pub async fn suggest_stickers(&self, keyword: &str) -> Vec<StickerHit> {
        packs::suggest_stickers(self.ctx, keyword).await
    }

    pub async fn pack_stickers(&self, cat_id: i64) -> Result<Vec<StickerHit>, String> {
        packs::pack_stickers(self.ctx, cat_id).await
    }

    pub async fn greeting_stickers(&self) -> Vec<StickerHit> {
        packs::greeting_stickers(self.ctx).await
    }

    pub async fn sticker_store(&self) -> Vec<StickerPack> {
        packs::sticker_store(self.ctx).await
    }

    pub async fn my_sticker_packs(&self) -> Vec<i64> {
        packs::my_sticker_packs(self.ctx).await
    }

    pub async fn sticker_pack_detail(&self, cat_id: i64) -> Option<StickerPack> {
        packs::sticker_pack_detail(self.ctx, cat_id).await
    }

    pub async fn sync_personalized_pack(&self, cat_id: i64, add: bool) -> Result<(), String> {
        packs::update_personalized_stickers(self.ctx, cat_id, add).await
    }

    pub async fn sync_personalized_order(&self, cat_ids: Vec<i64>) -> Result<(), String> {
        packs::set_personalized_stickers_order(self.ctx, &cat_ids).await
    }

    pub fn saved_packs(&self) -> Vec<StickerPack> {
        local_store::saved_packs(self.ctx)
    }

    pub fn recent_stickers(&self) -> Vec<RecentSticker> {
        local_store::recent_stickers(self.ctx)
    }

    pub fn save_pack(&self, pack: &StickerPack) -> Result<(), String> {
        local_store::save_pack(self.ctx, pack)
    }

    pub fn unsave_pack(&self, id: i64) -> Result<(), String> {
        local_store::unsave_pack(self.ctx, id)
    }

    pub fn reorder_saved_packs(&self, ordered: &[StickerPack]) -> Result<(), String> {
        local_store::reorder_saved_packs(self.ctx, ordered)
    }

    pub fn note_recent(&self, id: i64, cat_id: i64, kind: i64) -> Vec<RecentSticker> {
        local_store::note_recent(self.ctx, id, cat_id, kind)
    }

    pub async fn import_local_packs(
        &self,
    ) -> Result<zalo_domain::model::sticker::PacksFile, String> {
        local_store::import_local_packs(self.ctx).await
    }

    pub async fn send_sticker(
        &self,
        thread_id: &str,
        sticker_id: i64,
        cat_id: i64,
        kind: i64,
    ) -> Result<(), String> {
        packs::send_sticker(self.ctx, thread_id, sticker_id, cat_id, Some(kind)).await
    }

    pub async fn sticker_sprite_raw_bytes(&self, id: i64) -> Option<(Vec<u8>, u32)> {
        packs::sticker_sprite_raw_bytes(self.ctx, id).await
    }

    pub async fn sticker_sprite_meta(&self, id: i64) -> Option<StickerSpriteMeta> {
        packs::sticker_sprite_meta(self.ctx, id).await
    }

    pub async fn gif_trending(&self) -> Result<Vec<GifItem>, String> {
        gif::gif_trending(self.ctx).await
    }

    pub async fn gif_search(&self, query: &str) -> Result<Vec<GifItem>, String> {
        gif::gif_search(self.ctx, query).await
    }

    pub async fn send_gif(&self, thread_id: &str, item: &GifItem) -> Result<(), String> {
        gif::send_gif(
            self.ctx,
            thread_id,
            &item.url,
            &item.preview,
            item.width,
            item.height,
        )
        .await
    }

    pub async fn emoji_pack(&self) -> EmojiPack {
        emoji::emoji_pack(self.ctx).await
    }

    pub fn emoji_loaded(&self) -> bool {
        emoji::emoji_loaded(self.ctx)
    }

    pub fn emoji_sprite_bytes(&self) -> Option<(&'static str, Vec<u8>)> {
        emoji::emoji_sprite_bytes(self.ctx)
    }

    pub fn emoji_cell_png(&self, col: u32, row: u32) -> Option<Vec<u8>> {
        emoji::emoji_cell_png(self.ctx, col, row)
    }

    pub fn emoji_cell_png_for_pos(&self, pos: &str) -> Option<Vec<u8>> {
        emoji::emoji_cell_png_for_pos(self.ctx, pos)
    }

    pub fn emoji_cell_url(&self, pos: &str) -> Option<String> {
        emoji::emoji_cell_url(self.ctx, pos)
    }

    pub fn emoji_pos(&self, code: &str) -> Option<String> {
        emoji::emoji_pos(self.ctx, code)
    }

    pub fn emoji_unicode_for_pos(&self, pos: &str) -> Option<String> {
        emoji::emoji_unicode_for_pos(self.ctx, pos)
    }

    pub fn tokenize_emoji(&self, text: &str) -> Vec<zalo_domain::model::sticker::EmojiPart> {
        emoji::tokenize_emoji(self.ctx, text)
    }

    pub fn emoji_only_count(&self, text: &str) -> Option<usize> {
        emoji::emoji_only_count(self.ctx, text)
    }

    pub fn zalo_emoji_font_source(&self) -> Option<EmojiFontSource> {
        emoji::zalo_emoji_font_source(self.ctx)
    }

    pub fn merge_packs(
        &self,
        saved: &[StickerPack],
        owned: &[i64],
        store: &[StickerPack],
    ) -> Vec<StickerPack> {
        crate::wire_mappers::sticker::merge_packs(saved, owned, store)
    }

    pub fn is_placeholder_pack_name(&self, id: i64, name: &str) -> bool {
        crate::wire_mappers::sticker::is_placeholder_name(id, name)
    }
}

pub fn merge_packs_list(
    saved: &[StickerPack],
    owned: &[i64],
    store: &[StickerPack],
) -> Vec<StickerPack> {
    crate::wire_mappers::sticker::merge_packs(saved, owned, store)
}

pub(crate) fn sticker_session(
    ctx: &EngineContext,
) -> Result<(Context, String, String, String), String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    Ok((proto_ctx, parts.secret, parts.cookies, parts.imei))
}

pub(crate) fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
