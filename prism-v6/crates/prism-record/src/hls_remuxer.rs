//! Zero-copy HLS (MPEG-TS & fMP4/CMAF) slicer and monotonic timeline aligner.
//!
//! Designed for `StreamTee` and DVR timeshift recording without FFmpeg re-encoding:
//! - Auto-detects MPEG-TS (188-byte sync `0x47`) vs ISO-BMFF fMP4 (`ftyp`/`moov`/`moof`).
//! - Aligns 33-bit 90 kHz MPEG-TS PES PTS/DTS across `#EXT-X-DISCONTINUITY` and CDN clock resets.
//! - Caches fMP4 initialization segments (`ftyp` + `moov`) and aligns `moof/traf/tfdt`
//!   `baseMediaDecodeTime` monotonically so every output slice is independently playable.
//! - Zero `.unwrap()` / `.expect()` in production paths (safe under `panic = "abort"`).

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::ops::Range;
use std::path::PathBuf;

use bytes::{Bytes, BytesMut};
use thiserror::Error;

const WRITE_BUFFER_BYTES: usize = 64 * 1024;

fn sanitize_file_prefix(prefix: &str) -> String {
    let cleaned: String = prefix
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '\0' => '_',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "recording".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Standard MPEG-TS packet size in bytes.
pub const TS_PACKET_SIZE: usize = 188;
/// MPEG-TS sync byte (`'G'`).
pub const TS_SYNC_BYTE: u8 = 0x47;
/// 33-bit MPEG-TS 90 kHz timestamp mask (`2^33 - 1`).
pub const TS_PTS_MASK: u64 = (1u64 << 33) - 1;
/// MPEG-TS clock frequency (90 kHz).
pub const TS_CLOCK_HZ: u64 = 90_000;

/// Errors returned by the HLS zero-copy slicer and timeline aligner.
#[derive(Error, Debug)]
pub enum HlsRemuxError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Unrecognized or empty HLS segment payload")]
    UnknownContainer,
    #[error("Malformed ISO-BMFF box at offset {0}")]
    MalformedBox(usize),
}

/// Detected container format of an HLS media segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HlsContainerKind {
    MpegTs,
    Fmp4,
}

impl HlsContainerKind {
    /// File extension used when writing standalone sliced recordings.
    pub fn file_extension(self) -> &'static str {
        match self {
            Self::MpegTs => "ts",
            Self::Fmp4 => "mp4",
        }
    }
}

/// Detects whether `data` is an MPEG-TS stream or an ISO-BMFF fMP4 segment.
pub fn detect_container(data: &[u8]) -> Option<HlsContainerKind> {
    if data.len() >= TS_PACKET_SIZE
        && data[0] == TS_SYNC_BYTE
        && (data.len() < TS_PACKET_SIZE * 2 || data[TS_PACKET_SIZE] == TS_SYNC_BYTE)
    {
        return Some(HlsContainerKind::MpegTs);
    }
    if data.len() >= 8 {
        let fourcc = &data[4..8];
        if matches!(
            fourcc,
            b"ftyp" | b"moov" | b"styp" | b"sidx" | b"moof" | b"mdat" | b"free"
        ) {
            return Some(HlsContainerKind::Fmp4);
        }
    }
    None
}

/// Decodes a 33-bit MPEG-TS PES PTS/DTS field from 5 bytes.
pub fn decode_ts_timestamp(bytes: &[u8]) -> Option<u64> {
    if bytes.len() < 5 {
        return None;
    }
    // Check marker bits (bit 0 of bytes[0], bytes[2], bytes[4] must be 1)
    if (bytes[0] & 0x01) == 0 || (bytes[2] & 0x01) == 0 || (bytes[4] & 0x01) == 0 {
        return None;
    }
    let b0 = ((bytes[0] as u64) >> 1) & 0x07;
    let b1 = (bytes[1] as u64) << 22;
    let b2 = (((bytes[2] as u64) >> 1) & 0x7F) << 15;
    let b3 = (bytes[3] as u64) << 7;
    let b4 = ((bytes[4] as u64) >> 1) & 0x7F;
    Some((b0 << 30) | b1 | b2 | b3 | b4)
}

/// Encodes a 33-bit MPEG-TS PES PTS/DTS value back into 5 bytes, preserving the 4-bit prefix.
pub fn encode_ts_timestamp(ts: u64, prefix_nibble: u8) -> [u8; 5] {
    let v = ts & TS_PTS_MASK;
    [
        ((prefix_nibble & 0x0F) << 4) | ((((v >> 30) & 0x07) as u8) << 1) | 0x01,
        ((v >> 22) & 0xFF) as u8,
        ((((v >> 15) & 0x7F) as u8) << 1) | 0x01,
        ((v >> 7) & 0xFF) as u8,
        (((v & 0x7F) as u8) << 1) | 0x01,
    ]
}

/// Monotonic 90 kHz timeline aligner for MPEG-TS segments across discontinuities and CDN switches.
#[derive(Debug, Default, Clone)]
pub struct TsTimelineAligner {
    base_pts: Option<u64>,
    offset_pts: i64,
    last_out_pts: u64,
    pending_discontinuity: bool,
}

impl TsTimelineAligner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks that the next incoming segment follows an `#EXT-X-DISCONTINUITY` or CDN failover.
    pub fn mark_discontinuity(&mut self) {
        self.pending_discontinuity = true;
    }

    /// Returns the last emitted 90 kHz PTS watermark.
    pub fn last_pts(&self) -> u64 {
        self.last_out_pts
    }

    /// Rewrites PES PTS/DTS fields in-place inside an MPEG-TS segment buffer so timestamps
    /// remain continuous and monotonic. Returns `(has_random_access_keyframe, rewritten_packets)`.
    pub fn align_segment(&mut self, buf: &mut [u8], segment_duration_ms: u64) -> (bool, usize) {
        let mut has_keyframe = false;
        let mut rewritten = 0usize;
        let mut segment_first_raw_pts: Option<u64> = None;
        let mut segment_max_out_pts = self.last_out_pts;

        for packet in buf.as_chunks_mut::<TS_PACKET_SIZE>().0 {
            if packet[0] != TS_SYNC_BYTE {
                continue;
            }
            let pusi = (packet[1] & 0x40) != 0;
            let pid = (((packet[1] & 0x1F) as u16) << 8) | (packet[2] as u16);
            let afc = (packet[3] >> 4) & 0x03;

            let mut payload_offset = 4usize;
            if (afc & 0x02) != 0 {
                let af_len = packet[4] as usize;
                if af_len >= 1 && 5 < TS_PACKET_SIZE {
                    let flags = packet[5];
                    // Random Access Indicator (bit 6) signals a clean keyframe splice point.
                    if (flags & 0x40) != 0 {
                        has_keyframe = true;
                    }
                }
                payload_offset = 5usize.saturating_add(af_len);
            }
            if pid == 0x0000 {
                // PAT presence is also a strong segment start indicator.
                has_keyframe = true;
            }
            if (afc & 0x01) == 0 || !pusi || payload_offset + 9 >= TS_PACKET_SIZE {
                continue;
            }

            let pes = &mut packet[payload_offset..];
            // PES start code prefix: 0x00 0x00 0x01
            if pes.len() < 14 || pes[0] != 0x00 || pes[1] != 0x00 || pes[2] != 0x01 {
                continue;
            }
            let pts_dts_flags = (pes[7] >> 6) & 0x03;
            if pts_dts_flags != 0x02 && pts_dts_flags != 0x03 {
                continue;
            }

            let Some(raw_pts) = decode_ts_timestamp(&pes[9..14]) else {
                continue;
            };

            if segment_first_raw_pts.is_none() {
                segment_first_raw_pts = Some(raw_pts);
                self.recalibrate_if_needed(raw_pts);
            }

            let out_pts = self.map_timestamp(raw_pts);
            let pts_prefix = (pes[9] >> 4) & 0x0F;
            let encoded_pts = encode_ts_timestamp(out_pts, pts_prefix);
            pes[9..14].copy_from_slice(&encoded_pts);
            if out_pts > segment_max_out_pts {
                segment_max_out_pts = out_pts;
            }

            if pts_dts_flags == 0x03 && pes.len() >= 19 {
                if let Some(raw_dts) = decode_ts_timestamp(&pes[14..19]) {
                    let out_dts = self.map_timestamp(raw_dts);
                    let dts_prefix = (pes[14] >> 4) & 0x0F;
                    let encoded_dts = encode_ts_timestamp(out_dts, dts_prefix);
                    pes[14..19].copy_from_slice(&encoded_dts);
                }
            }
            rewritten += 1;
        }

        // Advance watermark by at least the declared segment duration if PES timestamps were sparse.
        let duration_ticks = segment_duration_ms.saturating_mul(TS_CLOCK_HZ / 1000);
        let floor_end = self.last_out_pts.saturating_add(duration_ticks);
        self.last_out_pts = segment_max_out_pts.max(floor_end) & TS_PTS_MASK;
        (has_keyframe, rewritten)
    }

    fn recalibrate_if_needed(&mut self, raw_pts: u64) {
        let base = *self.base_pts.get_or_insert(raw_pts);
        let projected = (raw_pts as i64)
            .wrapping_sub(base as i64)
            .wrapping_add(self.offset_pts);
        // Trigger offset recalibration on explicit discontinuity or backward jump > 1s.
        let backward_jump =
            projected < (self.last_out_pts as i64).saturating_sub(TS_CLOCK_HZ as i64);
        if self.pending_discontinuity || backward_jump {
            // Keep a small 1-frame (~33ms = 3000 ticks) monotonic step past last_out_pts.
            let target = self.last_out_pts.saturating_add(3000) as i64;
            self.offset_pts = target.wrapping_sub((raw_pts as i64).wrapping_sub(base as i64));
            self.pending_discontinuity = false;
        }
    }

    fn map_timestamp(&self, raw_ts: u64) -> u64 {
        let base = self.base_pts.unwrap_or(raw_ts);
        let shifted = (raw_ts as i64)
            .wrapping_sub(base as i64)
            .wrapping_add(self.offset_pts);
        let clamped = if shifted < 0 { 0u64 } else { shifted as u64 };
        clamped & TS_PTS_MASK
    }
}

/// Zero-copy reference to a single ISO-BMFF box inside a byte slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fmp4BoxRef {
    pub fourcc: [u8; 4],
    pub range: Range<usize>,
    pub header_len: usize,
}

/// Parses top-level ISO-BMFF boxes within `data` without allocating payload copies.
pub fn parse_fmp4_boxes(data: &[u8]) -> Result<Vec<Fmp4BoxRef>, HlsRemuxError> {
    let mut boxes = Vec::new();
    let mut offset = 0usize;

    while offset < data.len() {
        if offset + 8 > data.len() {
            return Err(HlsRemuxError::MalformedBox(offset));
        }
        let size32 = u32::from_be_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]) as usize;
        let fourcc = [
            data[offset + 4],
            data[offset + 5],
            data[offset + 6],
            data[offset + 7],
        ];

        let (box_len, header_len) = if size32 == 1 {
            if offset + 16 > data.len() {
                return Err(HlsRemuxError::MalformedBox(offset));
            }
            let size64 = u64::from_be_bytes([
                data[offset + 8],
                data[offset + 9],
                data[offset + 10],
                data[offset + 11],
                data[offset + 12],
                data[offset + 13],
                data[offset + 14],
                data[offset + 15],
            ]);
            let len = usize::try_from(size64).map_err(|_| HlsRemuxError::MalformedBox(offset))?;
            (len, 16usize)
        } else if size32 == 0 {
            (data.len() - offset, 8usize)
        } else {
            (size32, 8usize)
        };

        if box_len < header_len || offset.saturating_add(box_len) > data.len() {
            return Err(HlsRemuxError::MalformedBox(offset));
        }

        boxes.push(Fmp4BoxRef {
            fourcc,
            range: offset..(offset + box_len),
            header_len,
        });
        offset += box_len;
    }

    Ok(boxes)
}

/// Monotonic timeline aligner for fMP4/CMAF fragments (`moof -> traf -> tfdt`).
#[derive(Debug, Default, Clone)]
pub struct Fmp4TimelineAligner {
    base_decode_time: Option<u64>,
    offset: i128,
    last_decode_time: u64,
    pending_discontinuity: bool,
}

impl Fmp4TimelineAligner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mark_discontinuity(&mut self) {
        self.pending_discontinuity = true;
    }

    pub fn last_decode_time(&self) -> u64 {
        self.last_decode_time
    }

    /// Rewrites `tfdt.baseMediaDecodeTime` inside any `moof` box in `buf` in-place.
    /// Returns the number of aligned `tfdt` boxes.
    pub fn align_fragment(
        &mut self,
        buf: &mut [u8],
        duration_ticks: u64,
    ) -> Result<usize, HlsRemuxError> {
        let top_boxes = parse_fmp4_boxes(buf)?;
        let mut aligned = 0usize;

        for b in top_boxes {
            if &b.fourcc != b"moof" {
                continue;
            }
            let moof_payload_start = b.range.start + b.header_len;
            let moof_children = parse_fmp4_boxes(&buf[moof_payload_start..b.range.end])?;
            for child in moof_children {
                if &child.fourcc != b"traf" {
                    continue;
                }
                let traf_start = moof_payload_start + child.range.start + child.header_len;
                let traf_end = moof_payload_start + child.range.end;
                let traf_children = parse_fmp4_boxes(&buf[traf_start..traf_end])?;
                for leaf in traf_children {
                    if &leaf.fourcc != b"tfdt" {
                        continue;
                    }
                    let tfdt_payload_start = traf_start + leaf.range.start + leaf.header_len;
                    let tfdt_payload_end = traf_start + leaf.range.end;
                    if tfdt_payload_start + 8 > tfdt_payload_end {
                        return Err(HlsRemuxError::MalformedBox(tfdt_payload_start));
                    }
                    let version = buf[tfdt_payload_start];
                    let raw_time = if version == 1 {
                        if tfdt_payload_start + 12 > tfdt_payload_end {
                            return Err(HlsRemuxError::MalformedBox(tfdt_payload_start));
                        }
                        u64::from_be_bytes([
                            buf[tfdt_payload_start + 4],
                            buf[tfdt_payload_start + 5],
                            buf[tfdt_payload_start + 6],
                            buf[tfdt_payload_start + 7],
                            buf[tfdt_payload_start + 8],
                            buf[tfdt_payload_start + 9],
                            buf[tfdt_payload_start + 10],
                            buf[tfdt_payload_start + 11],
                        ])
                    } else {
                        u32::from_be_bytes([
                            buf[tfdt_payload_start + 4],
                            buf[tfdt_payload_start + 5],
                            buf[tfdt_payload_start + 6],
                            buf[tfdt_payload_start + 7],
                        ]) as u64
                    };

                    let out_time = self.align_value(raw_time);
                    if version == 1 {
                        buf[tfdt_payload_start + 4..tfdt_payload_start + 12]
                            .copy_from_slice(&out_time.to_be_bytes());
                    } else {
                        let out32 = u32::try_from(out_time).unwrap_or(u32::MAX);
                        buf[tfdt_payload_start + 4..tfdt_payload_start + 8]
                            .copy_from_slice(&out32.to_be_bytes());
                    }
                    self.last_decode_time = out_time.saturating_add(duration_ticks.max(1));
                    aligned += 1;
                }
            }
        }

        Ok(aligned)
    }

    fn align_value(&mut self, raw_time: u64) -> u64 {
        let base = *self.base_decode_time.get_or_insert(raw_time);
        let projected = (raw_time as i128) - (base as i128) + self.offset;
        if self.pending_discontinuity || projected < (self.last_decode_time as i128) {
            let target = self.last_decode_time as i128;
            self.offset = target - ((raw_time as i128) - (base as i128));
            self.pending_discontinuity = false;
        }
        let shifted = (raw_time as i128) - (base as i128) + self.offset;
        if shifted <= 0 {
            0
        } else {
            u64::try_from(shifted).unwrap_or(u64::MAX)
        }
    }
}

/// Configuration for zero-copy HLS slice recording.
#[derive(Debug, Clone)]
pub struct HlsRecordConfig {
    pub output_dir: PathBuf,
    pub file_prefix: String,
    pub max_slice_duration_ms: u64,
    pub max_slice_bytes: u64,
}

/// Metadata entry for one emitted HLS recording slice.
#[derive(Debug, Clone)]
pub struct HlsSliceSummary {
    pub slice_index: usize,
    pub path: PathBuf,
    pub container: HlsContainerKind,
    pub duration_ms: u64,
    pub bytes_written: u64,
}

/// Zero-copy HLS recording slicer supporting both MPEG-TS and fMP4/CMAF streams.
pub struct HlsSliceRecorder {
    config: HlsRecordConfig,
    container: Option<HlsContainerKind>,
    fmp4_init_segment: Option<Bytes>,
    ts_aligner: TsTimelineAligner,
    fmp4_aligner: Fmp4TimelineAligner,
    current_file: Option<BufWriter<File>>,
    current_path: PathBuf,
    slice_index: usize,
    slice_duration_ms: u64,
    slice_bytes: u64,
    completed_slices: Vec<HlsSliceSummary>,
}

impl HlsSliceRecorder {
    pub fn new(config: HlsRecordConfig) -> Self {
        Self {
            config,
            container: None,
            fmp4_init_segment: None,
            ts_aligner: TsTimelineAligner::new(),
            fmp4_aligner: Fmp4TimelineAligner::new(),
            current_file: None,
            current_path: PathBuf::new(),
            slice_index: 0,
            slice_duration_ms: 0,
            slice_bytes: 0,
            completed_slices: Vec::new(),
        }
    }

    /// Caches an explicit fMP4 initialization segment (`#EXT-X-MAP`, `ftyp` + `moov`).
    pub fn set_fmp4_init_segment(&mut self, init_bytes: Bytes) {
        self.container = Some(HlsContainerKind::Fmp4);
        self.fmp4_init_segment = Some(init_bytes);
    }

    /// Returns summaries of all finalized recording slices so far.
    pub fn completed_slices(&self) -> &[HlsSliceSummary] {
        &self.completed_slices
    }

    /// Pushes one HLS media segment into the zero-copy slicer.
    ///
    /// - Aligns timestamps monotonically across discontinuities.
    /// - Automatically rotates to a new standalone slice when duration/byte limits are reached.
    pub fn push_segment(
        &mut self,
        segment: Bytes,
        duration_ms: u64,
        discontinuity: bool,
    ) -> Result<(), HlsRemuxError> {
        let detected = match self.container {
            Some(kind) => kind,
            None => {
                let kind = detect_container(&segment).ok_or(HlsRemuxError::UnknownContainer)?;
                self.container = Some(kind);
                kind
            }
        };

        if discontinuity {
            self.ts_aligner.mark_discontinuity();
            self.fmp4_aligner.mark_discontinuity();
        }

        let mut mutable = BytesMut::from(segment.as_ref());
        let can_rotate = match detected {
            HlsContainerKind::MpegTs => {
                let (has_keyframe, _) = self.ts_aligner.align_segment(&mut mutable, duration_ms);
                has_keyframe || self.current_file.is_none()
            }
            HlsContainerKind::Fmp4 => {
                self.extract_inline_init_if_present(&segment)?;
                let duration_ticks = duration_ms.saturating_mul(TS_CLOCK_HZ / 1000);
                self.fmp4_aligner
                    .align_fragment(&mut mutable, duration_ticks)?;
                true
            }
        };

        if self.current_file.is_none() || (self.should_rotate() && can_rotate) {
            self.open_next_slice(detected)?;
        }

        if let Some(ref mut file) = self.current_file {
            file.write_all(&mutable)?;
            self.slice_bytes = self.slice_bytes.saturating_add(mutable.len() as u64);
            self.slice_duration_ms = self.slice_duration_ms.saturating_add(duration_ms);
        }

        Ok(())
    }

    /// Flushes and finalizes the active slice.
    pub fn finish(&mut self) -> Result<(), HlsRemuxError> {
        if let Some(mut file) = self.current_file.take() {
            file.flush()?;
            if let Some(container) = self.container {
                self.completed_slices.push(HlsSliceSummary {
                    slice_index: self.slice_index,
                    path: self.current_path.clone(),
                    container,
                    duration_ms: self.slice_duration_ms,
                    bytes_written: self.slice_bytes,
                });
            }
        }
        Ok(())
    }

    fn should_rotate(&self) -> bool {
        if self.current_file.is_none() {
            return true;
        }
        if self.config.max_slice_duration_ms > 0
            && self.slice_duration_ms >= self.config.max_slice_duration_ms
        {
            return true;
        }
        if self.config.max_slice_bytes > 0 && self.slice_bytes >= self.config.max_slice_bytes {
            return true;
        }
        false
    }

    fn open_next_slice(&mut self, container: HlsContainerKind) -> Result<(), HlsRemuxError> {
        self.finish()?;
        fs::create_dir_all(&self.config.output_dir)?;
        self.slice_index += 1;
        let prefix = sanitize_file_prefix(&self.config.file_prefix);
        let filename = format!(
            "{}_part{:03}.{}",
            prefix,
            self.slice_index,
            container.file_extension()
        );
        let path = self.config.output_dir.join(filename);
        let mut file = BufWriter::with_capacity(WRITE_BUFFER_BYTES, File::create(&path)?);
        let mut initial_bytes = 0u64;

        if container == HlsContainerKind::Fmp4 {
            if let Some(ref init_seg) = self.fmp4_init_segment {
                file.write_all(init_seg)?;
                initial_bytes = init_seg.len() as u64;
            }
        }

        self.current_file = Some(file);
        self.current_path = path;
        self.slice_duration_ms = 0;
        self.slice_bytes = initial_bytes;
        Ok(())
    }

    fn extract_inline_init_if_present(&mut self, segment: &Bytes) -> Result<(), HlsRemuxError> {
        if self.fmp4_init_segment.is_some() {
            return Ok(());
        }
        let boxes = parse_fmp4_boxes(segment)?;
        let mut init_end = 0usize;
        let mut saw_moov = false;
        for b in boxes {
            if (&b.fourcc == b"ftyp" || &b.fourcc == b"moov") && b.range.start == init_end {
                init_end = b.range.end;
                if &b.fourcc == b"moov" {
                    saw_moov = true;
                }
            } else {
                break;
            }
        }
        if saw_moov && init_end > 0 {
            self.fmp4_init_segment = Some(segment.slice(0..init_end));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_ts_pes_packet(pts: u64, random_access: bool) -> [u8; TS_PACKET_SIZE] {
        let mut pkt = [0u8; TS_PACKET_SIZE];
        pkt[0] = TS_SYNC_BYTE;
        pkt[1] = 0x41; // PUSI=1, PID=0x0100
        pkt[2] = 0x00;
        // AFC=3 (adaptation + payload)
        pkt[3] = 0x30;
        pkt[4] = 1; // adaptation field length
        pkt[5] = if random_access { 0x40 } else { 0x00 };
        // PES header at offset 6
        pkt[6] = 0x00;
        pkt[7] = 0x00;
        pkt[8] = 0x01;
        pkt[9] = 0xE0; // video stream
        pkt[13] = 0x80; // PTS only (0b10 << 6)
        pkt[14] = 0x05; // PES header data length
        let encoded = encode_ts_timestamp(pts, 0x02);
        pkt[15..20].copy_from_slice(&encoded);
        pkt
    }

    fn build_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let total = (8 + payload.len()) as u32;
        let mut out = Vec::with_capacity(total as usize);
        out.extend_from_slice(&total.to_be_bytes());
        out.extend_from_slice(fourcc);
        out.extend_from_slice(payload);
        out
    }

    fn build_fmp4_fragment(base_decode_time: u64) -> Bytes {
        let mut tfdt_payload = Vec::with_capacity(12);
        tfdt_payload.extend_from_slice(&[1, 0, 0, 0]); // version 1
        tfdt_payload.extend_from_slice(&base_decode_time.to_be_bytes());
        let tfdt = build_box(b"tfdt", &tfdt_payload);
        let traf = build_box(b"traf", &tfdt);
        let moof = build_box(b"moof", &traf);
        let mdat = build_box(b"mdat", &[0xAA, 0xBB, 0xCC, 0xDD]);
        let mut out = Vec::new();
        out.extend_from_slice(&moof);
        out.extend_from_slice(&mdat);
        Bytes::from(out)
    }

    #[test]
    fn test_ts_timestamp_roundtrip_and_discontinuity_alignment() {
        let encoded = encode_ts_timestamp(180_000, 0x02);
        assert_eq!(decode_ts_timestamp(&encoded), Some(180_000));

        let mut aligner = TsTimelineAligner::new();
        let mut seg1 = build_ts_pes_packet(900_000, true);
        let (kf1, count1) = aligner.align_segment(&mut seg1, 2000);
        assert!(kf1);
        assert_eq!(count1, 1);
        assert_eq!(decode_ts_timestamp(&seg1[15..20]), Some(0));

        // Simulate CDN switch / clock reset back to 10_000 with discontinuity flag
        aligner.mark_discontinuity();
        let mut seg2 = build_ts_pes_packet(10_000, true);
        let (kf2, count2) = aligner.align_segment(&mut seg2, 2000);
        assert!(kf2);
        assert_eq!(count2, 1);
        let pts2 = decode_ts_timestamp(&seg2[15..20]).unwrap();
        assert!(
            pts2 >= 180_000,
            "Expected monotonic PTS after discontinuity, got {}",
            pts2
        );
    }

    #[test]
    fn test_fmp4_init_caching_and_multi_slice_rotation() {
        let temp_dir =
            std::env::temp_dir().join(format!("prismlive_hls_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&temp_dir);

        let ftyp = build_box(b"ftyp", b"isom\x00\x00\x02\x00isom");
        let moov = build_box(b"moov", b"mock_moov_payload");
        let mut init_seg = Vec::new();
        init_seg.extend_from_slice(&ftyp);
        init_seg.extend_from_slice(&moov);
        let init_bytes = Bytes::from(init_seg);

        let mut recorder = HlsSliceRecorder::new(HlsRecordConfig {
            output_dir: temp_dir.clone(),
            file_prefix: "hls_fmp4".to_string(),
            max_slice_duration_ms: 4000,
            max_slice_bytes: 0,
        });
        recorder.set_fmp4_init_segment(init_bytes.clone());

        recorder
            .push_segment(build_fmp4_fragment(100_000), 2000, false)
            .unwrap();
        recorder
            .push_segment(build_fmp4_fragment(280_000), 2000, false)
            .unwrap();
        // Next segment triggers slice rotation + discontinuity reset
        recorder
            .push_segment(build_fmp4_fragment(5_000), 2000, true)
            .unwrap();
        recorder.finish().unwrap();

        assert_eq!(recorder.completed_slices().len(), 2);
        for slice in recorder.completed_slices() {
            let content = std::fs::read(&slice.path).unwrap();
            assert!(
                content.starts_with(&init_bytes),
                "Every fMP4 slice must start with ftyp+moov"
            );
            let _ = std::fs::remove_file(&slice.path);
        }
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_malformed_box_returns_error_without_panic() {
        let bad = [0x00, 0x00, 0x00, 0x04, b'm', b'o', b'o', b'f']; // size < header_len
        assert!(parse_fmp4_boxes(&bad).is_err());
    }
}
