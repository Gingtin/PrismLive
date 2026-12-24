use bytes::{Buf, BufMut, Bytes, BytesMut};

/// FLV Tag Types
pub const TAG_TYPE_AUDIO: u8 = 0x08;
pub const TAG_TYPE_VIDEO: u8 = 0x09;
pub const TAG_TYPE_SCRIPT: u8 = 0x12;

/// Frame Types
pub const FRAME_TYPE_KEYFRAME: u8 = 0x01;
pub const FRAME_TYPE_INTER: u8 = 0x02;

/// Parsed FLV Tag Header
#[derive(Debug, Clone)]
pub struct FlvTagHeader {
    pub tag_type: u8,
    pub data_size: u32,
    pub timestamp: u32,
    pub stream_id: u32,
}

/// A parsed FLV Tag containing header and raw payload
#[derive(Debug, Clone)]
pub struct FlvTag {
    pub header: FlvTagHeader,
    pub data: Bytes,
}

impl FlvTag {
    /// Whether this tag uses Enhanced FLV (HEVC/AV1/VP9 `IsExHeader` bit 7).
    pub fn is_enhanced_video(&self) -> bool {
        self.header.tag_type == TAG_TYPE_VIDEO
            && !self.data.is_empty()
            && (self.data[0] & 0x80) != 0
    }

    /// Whether this tag is an IDR keyframe (safe for splitting / slicing),
    /// supporting both legacy FLV and Enhanced FLV (HEVC/AV1/VP9).
    pub fn is_keyframe(&self) -> bool {
        if self.header.tag_type != TAG_TYPE_VIDEO || self.data.is_empty() {
            return false;
        }
        let frame_type = if self.is_enhanced_video() {
            (self.data[0] >> 4) & 0x07
        } else {
            (self.data[0] >> 4) & 0x0F
        };
        frame_type == FRAME_TYPE_KEYFRAME
    }

    /// Whether this tag is a codec sequence header (legacy AVC/HEVC or Enhanced FLV SequenceStart).
    pub fn is_sequence_header(&self) -> bool {
        if self.header.tag_type != TAG_TYPE_VIDEO || self.data.is_empty() {
            return false;
        }
        if self.is_enhanced_video() {
            let packet_type = self.data[0] & 0x0F;
            return packet_type == 0; // Enhanced FLV PacketTypeSequenceStart
        }
        self.data.len() >= 2 && self.data[1] == 0
    }
}

/// Monotonic timestamp transformer for FLV streams
#[derive(Default)]
pub struct TimestampFixer {
    base_ts: Option<u32>,
    continuity_offset: u32,
    last_in_ts: u32,
    last_out_ts: u32,
}

impl TimestampFixer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Re-anchors incoming timestamps after switching to a backup stream while keeping
    /// emitted timestamps strictly monotonic across the splice boundary.
    pub fn on_stream_switch(&mut self) {
        self.base_ts = None;
        self.continuity_offset = self.last_out_ts.saturating_add(1);
    }

    pub fn fix(&mut self, in_ts: u32) -> u32 {
        let base = *self.base_ts.get_or_insert(in_ts);

        let mut out_ts = if in_ts >= base {
            self.continuity_offset.saturating_add(in_ts - base)
        } else {
            // Clock reset or wrap-around, clamp monotonically without u32 overflow
            self.last_out_ts.saturating_add(1)
        };

        if out_ts < self.last_out_ts {
            out_ts = self.last_out_ts.saturating_add(1);
        }

        self.last_in_ts = in_ts;
        self.last_out_ts = out_ts;
        out_ts
    }
}

/// Maximum internal buffer retained by [`FlvParser`] (caps malformed oversized tags).
pub const MAX_FLV_BUFFER_BYTES: usize = 8 * 1024 * 1024;

/// FLV Stream Splicer and Tag Parser
pub struct FlvParser {
    buffer: BytesMut,
    header_parsed: bool,
    suppress_next_header: bool,
    timestamp_fixer: TimestampFixer,
}

impl FlvParser {
    pub fn new() -> Self {
        Self {
            buffer: BytesMut::with_capacity(64 * 1024),
            header_parsed: false,
            suppress_next_header: false,
            timestamp_fixer: TimestampFixer::new(),
        }
    }

    /// Prepares the parser for a seamless upstream failover: drops any partial tag bytes,
    /// suppresses the backup stream's duplicate 13-byte FLV header, and re-anchors timestamps.
    pub fn reset_for_failover(&mut self) {
        self.buffer.clear();
        self.header_parsed = false;
        self.suppress_next_header = true;
        self.timestamp_fixer.on_stream_switch();
    }

    /// Appends incoming bytes from upstream.
    pub fn push(&mut self, chunk: &[u8]) {
        self.buffer.extend_from_slice(chunk);
    }

    /// Appends incoming bytes while enforcing [`MAX_FLV_BUFFER_BYTES`] to stop malformed
    /// oversized tag headers from growing memory without bound.
    pub fn push_checked(&mut self, chunk: &[u8]) -> Result<(), &'static str> {
        if self.buffer.len().saturating_add(chunk.len()) > MAX_FLV_BUFFER_BYTES {
            self.buffer.clear();
            return Err("FLV parser buffer limit exceeded");
        }
        self.buffer.extend_from_slice(chunk);
        Ok(())
    }

    /// Extracts standard 9-byte FLV Header + 4-byte PreviousTagSize0 if present.
    /// After [`Self::reset_for_failover`], the next header is consumed silently and `None` is returned.
    pub fn parse_header(&mut self) -> Option<Bytes> {
        if self.header_parsed {
            return None;
        }
        // FLV header (9) + PreviousTagSize0 (4) = 13 bytes
        while self.buffer.len() >= 13 {
            if &self.buffer[0..3] == b"FLV" {
                self.header_parsed = true;
                let hdr = self.buffer.split_to(13).freeze();
                if self.suppress_next_header {
                    self.suppress_next_header = false;
                    return None;
                }
                return Some(hdr);
            }
            // Invalid signature: advance to the next candidate "FLV" magic (or keep
            // at most the final 2 bytes in case a header spans chunk boundaries) so
            // non-FLV garbage cannot grow the buffer without bound.
            if let Some(pos) = self.buffer[1..].windows(3).position(|w| w == b"FLV") {
                self.buffer.advance(pos + 1);
            } else {
                let drop_len = self.buffer.len().saturating_sub(2);
                self.buffer.advance(drop_len);
                return None;
            }
        }
        None
    }

    /// Tries to parse the next complete tag
    pub fn next_tag(&mut self) -> Option<FlvTag> {
        if !self.header_parsed && self.parse_header().is_none() {
            return None;
        }

        // Tag Header is 11 bytes
        if self.buffer.len() < 11 {
            return None;
        }

        let tag_type = self.buffer[0];
        let data_size = ((self.buffer[1] as u32) << 16)
            | ((self.buffer[2] as u32) << 8)
            | (self.buffer[3] as u32);

        // 24-bit timestamp + 8-bit timestamp extended
        let ts_lower = ((self.buffer[4] as u32) << 16)
            | ((self.buffer[5] as u32) << 8)
            | (self.buffer[6] as u32);
        let ts_upper = self.buffer[7] as u32;
        let raw_timestamp = (ts_upper << 24) | ts_lower;

        let stream_id = ((self.buffer[8] as u32) << 16)
            | ((self.buffer[9] as u32) << 8)
            | (self.buffer[10] as u32);

        let total_tag_len = 11usize.saturating_add(data_size as usize).saturating_add(4); // 11 hdr + data + 4 PrevTagSize
        if self.buffer.len() < total_tag_len {
            return None;
        }

        // Advance 11 bytes
        self.buffer.advance(11);
        let data = self.buffer.split_to(data_size as usize).freeze();
        // Skip PreviousTagSize (4 bytes)
        self.buffer.advance(4);

        let fixed_ts = self.timestamp_fixer.fix(raw_timestamp);

        Some(FlvTag {
            header: FlvTagHeader {
                tag_type,
                data_size,
                timestamp: fixed_ts,
                stream_id,
            },
            data,
        })
    }

    /// Serializes a tag into bytes with updated monotonic timestamps
    pub fn serialize_tag(tag: &FlvTag) -> Bytes {
        let actual_len = u32::try_from(tag.data.len()).unwrap_or(u32::MAX);
        let ds = tag.header.data_size.min(actual_len);
        let mut buf = BytesMut::with_capacity(11 + ds as usize + 4);

        // TagType (1)
        buf.put_u8(tag.header.tag_type);

        // DataSize (3)
        buf.put_u8(((ds >> 16) & 0xFF) as u8);
        buf.put_u8(((ds >> 8) & 0xFF) as u8);
        buf.put_u8((ds & 0xFF) as u8);

        // Timestamp (3) + TimestampExtended (1)
        let ts = tag.header.timestamp;
        buf.put_u8(((ts >> 16) & 0xFF) as u8);
        buf.put_u8(((ts >> 8) & 0xFF) as u8);
        buf.put_u8((ts & 0xFF) as u8);
        buf.put_u8(((ts >> 24) & 0xFF) as u8);

        // StreamID (3)
        let sid = tag.header.stream_id;
        buf.put_u8(((sid >> 16) & 0xFF) as u8);
        buf.put_u8(((sid >> 8) & 0xFF) as u8);
        buf.put_u8((sid & 0xFF) as u8);

        // Data
        buf.extend_from_slice(&tag.data[..ds as usize]);

        // PreviousTagSize (4) = 11 + DataSize
        let prev_size = 11u32.saturating_add(ds);
        buf.put_u32(prev_size);

        buf.freeze()
    }
}

impl Default for FlvParser {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_header_discards_invalid_prefix_and_recovers() {
        let mut parser = FlvParser::new();
        parser.push(&[0x00; 1024]);
        assert!(parser.parse_header().is_none());
        assert!(parser.buffer.len() <= 2);

        parser.push(b"GARBAGEFLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00");
        let hdr = parser.parse_header();
        assert!(hdr.is_some());
        assert_eq!(&hdr.as_ref().unwrap()[0..3], b"FLV");
        assert_eq!(hdr.unwrap().len(), 13);
    }

    #[test]
    fn test_enhanced_flv_hevc_av1_keyframe_and_sequence_start() {
        // Enhanced FLV PacketTypeSequenceStart (0) + KeyFrame (1) + IsExHeader (1) => 0x90, FourCC "hvc1"
        let seq_tag = FlvTag {
            header: FlvTagHeader {
                tag_type: TAG_TYPE_VIDEO,
                data_size: 5,
                timestamp: 0,
                stream_id: 0,
            },
            data: Bytes::from_static(&[0x90, b'h', b'v', b'c', b'1']),
        };
        assert!(seq_tag.is_enhanced_video());
        assert!(seq_tag.is_keyframe());
        assert!(seq_tag.is_sequence_header());

        // Enhanced FLV PacketTypeCodedFrames (1) + InterFrame (2) + IsExHeader (1) => 0xA1, FourCC "av01"
        let inter_tag = FlvTag {
            header: FlvTagHeader {
                tag_type: TAG_TYPE_VIDEO,
                data_size: 5,
                timestamp: 33,
                stream_id: 0,
            },
            data: Bytes::from_static(&[0xA1, b'a', b'v', b'0', b'1']),
        };
        assert!(inter_tag.is_enhanced_video());
        assert!(!inter_tag.is_keyframe());
        assert!(!inter_tag.is_sequence_header());
    }

    #[test]
    fn test_timestamp_fixer_saturates_at_u32_max_without_overflow_panic() {
        let mut fixer = TimestampFixer::new();
        assert_eq!(fixer.fix(0), 0);
        assert_eq!(fixer.fix(u32::MAX), u32::MAX);
        // Clock reset after u32::MAX must saturate rather than overflow/panic
        assert_eq!(fixer.fix(100), u32::MAX);
        assert_eq!(fixer.fix(0), u32::MAX);
    }

    #[test]
    fn test_flv_parser_fuzz_truncated_and_max_size_headers_never_panic() {
        let mut parser = FlvParser::new();
        parser.push(b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00");
        assert!(parser.parse_header().is_some());

        // Tag claiming 0xFFFFFF (16 MiB) payload with only 11 header bytes present
        parser.push(&[
            0x09, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00,
        ]);
        assert!(parser.next_tag().is_none());

        // Serialize mismatched header.data_size > data.len() safely without overflow/panic
        let weird = FlvTag {
            header: FlvTagHeader {
                tag_type: TAG_TYPE_VIDEO,
                data_size: u32::MAX,
                timestamp: u32::MAX,
                stream_id: 0,
            },
            data: Bytes::from_static(&[0x17, 0x00]),
        };
        let serialized = FlvParser::serialize_tag(&weird);
        assert_eq!(serialized.len(), 11 + 2 + 4);

        // Oversized chunk exceeding MAX_FLV_BUFFER_BYTES must be rejected cleanly
        let mut bounded = FlvParser::new();
        let huge = vec![0u8; MAX_FLV_BUFFER_BYTES + 1];
        assert!(bounded.push_checked(&huge).is_err());
    }

    #[test]
    fn test_reset_for_failover_suppresses_duplicate_header_and_keeps_timestamps_monotonic() {
        let mut parser = FlvParser::new();
        let hdr = b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00";
        let tag_with_ts = |ts: u32| -> Vec<u8> {
            vec![
                0x09,
                0x00,
                0x00,
                0x02,
                ((ts >> 16) & 0xFF) as u8,
                ((ts >> 8) & 0xFF) as u8,
                (ts & 0xFF) as u8,
                ((ts >> 24) & 0xFF) as u8,
                0x00,
                0x00,
                0x00,
                0x17,
                0x01,
                0x00,
                0x00,
                0x00,
                0x0D,
            ]
        };

        parser.push(hdr);
        parser.push(&tag_with_ts(1000));
        parser.push(&tag_with_ts(1040));
        assert!(parser.parse_header().is_some());
        assert_eq!(parser.next_tag().unwrap().header.timestamp, 0);
        assert_eq!(parser.next_tag().unwrap().header.timestamp, 40);

        // Simulate abrupt failover with partial trailing bytes and a backup starting at ts=0.
        parser.push(&[0x09, 0x00, 0x01]);
        parser.reset_for_failover();
        parser.push(hdr);
        parser.push(&tag_with_ts(0));
        parser.push(&tag_with_ts(33));

        assert!(
            parser.parse_header().is_none(),
            "duplicate FLV header must be suppressed"
        );
        let switched_1 = parser.next_tag().unwrap();
        let switched_2 = parser.next_tag().unwrap();
        assert_eq!(switched_1.header.timestamp, 41);
        assert_eq!(switched_2.header.timestamp, 74);
    }
}
