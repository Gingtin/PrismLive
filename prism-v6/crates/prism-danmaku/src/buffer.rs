//! Bounded drop-oldest danmaku ring buffer with a guaranteed priority lane
//! for SuperChat, Gift, Highlight, and System events.

use std::collections::VecDeque;

use prism_core_types::{DanmakuEvent, DanmakuKind};

pub struct DanmakuRingBuffer {
    chat_cap: usize,
    priority_cap: usize,
    chat_lane: VecDeque<DanmakuEvent>,
    priority_lane: VecDeque<DanmakuEvent>,
    dropped_chat: u64,
}

impl DanmakuRingBuffer {
    pub fn new(chat_cap: usize, priority_cap: usize) -> Self {
        Self {
            chat_cap: chat_cap.max(1),
            priority_cap: priority_cap.max(1),
            chat_lane: VecDeque::with_capacity(chat_cap.max(1)),
            priority_lane: VecDeque::with_capacity(priority_cap.max(1)),
            dropped_chat: 0,
        }
    }

    pub fn push(&mut self, event: DanmakuEvent) {
        match event.kind {
            DanmakuKind::Chat => {
                if self.chat_lane.len() >= self.chat_cap {
                    let _ = self.chat_lane.pop_front();
                    self.dropped_chat = self.dropped_chat.saturating_add(1);
                }
                self.chat_lane.push_back(event);
            }
            DanmakuKind::Highlight
            | DanmakuKind::SuperChat
            | DanmakuKind::Gift
            | DanmakuKind::System => {
                if self.priority_lane.len() >= self.priority_cap {
                    let _ = self.priority_lane.pop_front();
                }
                self.priority_lane.push_back(event);
            }
        }
    }

    /// Drains up to `max_batch` events for a single UI frame tick (priority lane first).
    pub fn drain_batch(&mut self, max_batch: usize) -> Vec<DanmakuEvent> {
        let mut out = Vec::with_capacity(max_batch.min(self.len()));
        while out.len() < max_batch {
            if let Some(ev) = self.priority_lane.pop_front() {
                out.push(ev);
            } else if let Some(ev) = self.chat_lane.pop_front() {
                out.push(ev);
            } else {
                break;
            }
        }
        out
    }

    pub fn len(&self) -> usize {
        self.priority_lane.len() + self.chat_lane.len()
    }

    pub fn is_empty(&self) -> bool {
        self.priority_lane.is_empty() && self.chat_lane.is_empty()
    }

    pub fn dropped_chat_count(&self) -> u64 {
        self.dropped_chat
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(id: u64, kind: DanmakuKind) -> DanmakuEvent {
        DanmakuEvent {
            id,
            kind,
            sender: "u".to_string(),
            text: format!("msg-{id}"),
            color_rgb: 0xFFFFFF,
            repeat_count: 1,
            timestamp_ms: id,
        }
    }

    #[test]
    fn drops_oldest_chat_while_preserving_priority_lane() {
        let mut buf = DanmakuRingBuffer::new(2, 2);
        buf.push(mk(1, DanmakuKind::Chat));
        buf.push(mk(2, DanmakuKind::Chat));
        buf.push(mk(3, DanmakuKind::Chat));
        buf.push(mk(99, DanmakuKind::SuperChat));

        assert_eq!(buf.dropped_chat_count(), 1);
        let batch = buf.drain_batch(10);
        assert_eq!(batch.len(), 3);
        assert_eq!(batch[0].id, 99);
        assert_eq!(batch[1].id, 2);
        assert_eq!(batch[2].id, 3);
    }
}
