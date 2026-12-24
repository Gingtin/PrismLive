//! High-throughput frame-batched danmaku pipeline:
//! Binary packet -> Protocol decoder -> SimHash dedup -> Priority RingBuffer -> 16ms frame batch.
//! Designed to keep Flutter/UI FFI crossings to at most 1 call per frame (60/120Hz).

use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};
use serde::{Deserialize, Serialize};

use crate::buffer::DanmakuRingBuffer;
use crate::protocol::{
    acfun, bigo, bilibili, cc, chzzk, douyin, douyu, fc2live, huya, jdlive, kick, kilakila,
    kugoulive, looklive, missevan, pandalive, picarto, seventeenlive, showroom, sixroom, soop,
    twitcasting, twitch, xiaohongshu,
};
use crate::simhash::DanmakuDedupFilter;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineStats {
    pub total_ingested: u64,
    pub total_deduped: u64,
    pub total_dropped_chat: u64,
    pub queued_len: usize,
}

pub struct DanmakuPipeline {
    dedup: DanmakuDedupFilter,
    buffer: DanmakuRingBuffer,
    total_ingested: u64,
    total_deduped: u64,
}

/// Decodes a raw protocol packet directly into normalized [`DanmakuEvent`] items
/// without applying pipeline deduplication or ring-buffer queuing.
pub fn decode_raw_packet(platform: &str, packet: &[u8]) -> PrismResult<Vec<DanmakuEvent>> {
    match platform.trim().to_ascii_lowercase().as_str() {
        "bilibili" => Ok(bilibili::decode_frames(packet)?
            .into_iter()
            .filter_map(|f| match f {
                bilibili::BilibiliFrame::Event(ev) => Some(ev),
                _ => None,
            })
            .collect()),
        "douyu" => douyu::decode_frames(packet),
        "huya" => huya::decode_frames(packet),
        "douyin" => Ok(douyin::decode_frame(packet)?.1),
        "twitch" => Ok(twitch::decode_events(packet)),
        "fc2live" => Ok(fc2live::decode_events(packet)),
        "picarto" => Ok(picarto::decode_events(packet)),
        "chzzk" => Ok(chzzk::decode_events(packet)),
        "pandalive" => Ok(pandalive::decode_events(packet)),
        "soop" => Ok(soop::decode_events(packet)),
        "kick" => Ok(kick::decode_events(packet)),
        "showroom" => Ok(showroom::decode_events(packet)),
        "twitcasting" => Ok(twitcasting::decode_events(packet)),
        "xiaohongshu" => Ok(xiaohongshu::decode_events(packet)),
        "jdlive" => Ok(jdlive::decode_events(packet)),
        "kilakila" => Ok(kilakila::decode_events(packet)),
        "sixroom" => Ok(sixroom::decode_events(packet)),
        "bigo" => Ok(bigo::decode_events(packet)),
        "seventeenlive" => Ok(seventeenlive::decode_events(packet)),
        "looklive" => Ok(looklive::decode_events(packet)),
        "cc" => Ok(cc::decode_events(packet)),
        "kugoulive" => Ok(kugoulive::decode_events(packet)),
        "acfun" => Ok(acfun::decode_push(packet).events),
        "missevan" => {
            if let Ok(text) = std::str::from_utf8(packet) {
                Ok(missevan::decode_json_text(text))
            } else {
                missevan::decode_binary_frame(packet).map_err(|message| PrismError::Parse {
                    platform: "missevan".to_string(),
                    message,
                })
            }
        }
        other => Err(PrismError::InvalidArgument(format!(
            "unsupported danmaku protocol `{other}`"
        ))),
    }
}

impl DanmakuPipeline {
    pub fn new(chat_cap: usize, priority_cap: usize, dedup_window: usize) -> Self {
        Self {
            dedup: DanmakuDedupFilter::new(dedup_window, 3),
            buffer: DanmakuRingBuffer::new(chat_cap, priority_cap),
            total_ingested: 0,
            total_deduped: 0,
        }
    }

    /// Ingests a single normalized event, applying SimHash deduplication to regular chat
    /// while preserving every SuperChat/Gift/Highlight/System event untouched.
    pub fn push_event(&mut self, event: DanmakuEvent) {
        self.total_ingested = self.total_ingested.saturating_add(1);
        if event.kind == DanmakuKind::Chat && self.dedup.is_duplicate(&event.text) {
            self.total_deduped = self.total_deduped.saturating_add(1);
            return;
        }
        self.buffer.push(event);
    }

    /// Decodes a raw protocol frame directly inside Rust and enqueues surviving events
    /// into the bounded ring buffer.
    pub fn ingest_raw_packet(&mut self, platform: &str, packet: &[u8]) -> PrismResult<usize> {
        let events = decode_raw_packet(platform, packet)?;
        let count = events.len();
        for ev in events {
            self.push_event(ev);
        }
        Ok(count)
    }

    /// Drains up to `max_batch` events for a single UI frame tick (priority lane first).
    pub fn drain_frame_batch(&mut self, max_batch: usize) -> Vec<DanmakuEvent> {
        self.buffer.drain_batch(max_batch)
    }

    pub fn stats(&self) -> PipelineStats {
        PipelineStats {
            total_ingested: self.total_ingested,
            total_deduped: self.total_deduped,
            total_dropped_chat: self.buffer.dropped_chat_count(),
            queued_len: self.buffer.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_spam_chat_while_prioritizing_superchat_in_frame_batch() {
        let mut pipe = DanmakuPipeline::new(64, 16, 128);

        let spam1 = r#"{"cmd":"DANMU_MSG","info":[[0,1,25,16777215,1001],"川西高原的星空真的太震撼了",[1,"观众A"]]}"#.as_bytes();
        let spam2 = r#"{"cmd":"DANMU_MSG","info":[[0,1,25,16777215,1002],"川西高原的星空真的太震撼了",[2,"观众B"]]}"#.as_bytes();
        let sc = r#"{"cmd":"SUPER_CHAT_MESSAGE","data":{"id":9,"start_time":1700,"message":"主播注意保暖","user_info":{"uname":"老粉"}}}"#.as_bytes();

        let mut blob = Vec::new();
        blob.extend_from_slice(&bilibili::encode_packet(
            bilibili::PROTO_PLAIN_JSON,
            bilibili::OP_MESSAGE,
            0,
            spam1,
        ));
        blob.extend_from_slice(&bilibili::encode_packet(
            bilibili::PROTO_PLAIN_JSON,
            bilibili::OP_MESSAGE,
            0,
            spam2,
        ));
        blob.extend_from_slice(&bilibili::encode_packet(
            bilibili::PROTO_PLAIN_JSON,
            bilibili::OP_MESSAGE,
            0,
            sc,
        ));

        let decoded = pipe.ingest_raw_packet("bilibili", &blob).unwrap();
        assert_eq!(decoded, 3);

        let batch = pipe.drain_frame_batch(10);
        // 1 spam dropped by SimHash, SuperChat drained first
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0].kind, DanmakuKind::SuperChat);
        assert_eq!(batch[1].kind, DanmakuKind::Chat);
        assert_eq!(pipe.stats().total_deduped, 1);
    }

    #[test]
    fn stress_10k_messages_preserves_all_superchats_and_caps_memory() {
        let mut pipe = DanmakuPipeline::new(256, 200, 128);
        let mut expected_priority = 0usize;

        for i in 0..10_000u64 {
            if i % 100 == 0 {
                expected_priority += 1;
                pipe.push_event(DanmakuEvent {
                    id: i,
                    kind: DanmakuKind::SuperChat,
                    sender: format!("VIP_{i}"),
                    text: "高价值醒目留言不能丢".to_string(),
                    color_rgb: 0xFFD700,
                    repeat_count: 1,
                    timestamp_ms: i,
                });
            } else {
                // Half spam, half distinct chat
                let text = if i % 2 == 0 {
                    "66666666666666666666".to_string()
                } else {
                    format!("不重复弹幕内容编号_{i}_舞台灯光真不错")
                };
                pipe.push_event(DanmakuEvent {
                    id: i,
                    kind: DanmakuKind::Chat,
                    sender: "观众".to_string(),
                    text,
                    color_rgb: 0xFFFFFF,
                    repeat_count: 1,
                    timestamp_ms: i,
                });
            }
        }

        let stats = pipe.stats();
        assert_eq!(stats.total_ingested, 10_000);
        assert!(
            stats.total_deduped >= 4_000,
            "SimHash should dedup spam storm"
        );
        assert!(
            stats.queued_len <= 256 + 200,
            "RingBuffer must remain strictly bounded"
        );

        let mut drained_priority = 0usize;
        loop {
            let batch = pipe.drain_frame_batch(32);
            if batch.is_empty() {
                break;
            }
            for ev in batch {
                if ev.kind == DanmakuKind::SuperChat {
                    drained_priority += 1;
                }
            }
        }
        assert_eq!(
            drained_priority, expected_priority,
            "100% of SuperChats must survive 10k chat flood"
        );
    }
}
