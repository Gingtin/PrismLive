use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::sync::broadcast;
use tracing::{error, info, warn};

use crate::hls_remuxer::{HlsRecordConfig, HlsSliceRecorder};
use crate::remuxer::{FlvParser, FlvTag, TAG_TYPE_SCRIPT, TAG_TYPE_VIDEO};

const WRITE_BUFFER_BYTES: usize = 64 * 1024;
const KEYFRAME_WAIT_GRACE: Duration = Duration::from_secs(4);

/// Optional observer invoked when a background recorder aborts due to disk/I/O error.
pub type RecordErrorHook = Arc<dyn Fn(String) + Send + Sync>;

/// Cached FLV stream bootstrap tags injected at the head of every rotated slice.
#[derive(Clone, Debug, Default)]
pub struct FlvBootstrapHeaders {
    pub header: Option<Bytes>,
    pub metadata: Option<Bytes>,
    pub video_seq: Option<Bytes>,
}

/// Pre-parsed FLV chunk annotated with IDR keyframe boundary metadata for GOP-aligned slicing.
#[derive(Debug, Clone)]
pub struct FlvRecordChunk {
    pub bytes: Bytes,
    pub starts_with_keyframe: bool,
    pub has_video: bool,
}

/// Broadcast item pushed through [`StreamTee`] so recorders can consume pre-parsed FLV
/// bytes without a second parse/serialize pass, or HLS segments directly into [`HlsSliceRecorder`].
#[derive(Debug, Clone)]
pub enum TeeEvent {
    FlvBytes(Bytes),
    HlsSegment {
        bytes: Bytes,
        duration_ms: u64,
        discontinuity: bool,
    },
}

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

/// Recording Configuration
#[derive(Debug, Clone)]
pub struct RecordConfig {
    pub output_dir: PathBuf,
    pub file_prefix: String,
    pub max_slice_duration_secs: u64, // e.g. 3600 (1 hour)
    pub max_slice_bytes: u64,         // e.g. 2GB
}

/// Active Recording Sink
struct RecordSink {
    config: RecordConfig,
    current_file: Option<BufWriter<File>>,
    current_path: PathBuf,
    slice_index: usize,
    slice_started_at: Instant,
    bytes_written: u64,
    flv_header: Option<Bytes>,
    metadata_tag: Option<Bytes>,
    video_seq_header: Option<Bytes>,
}

impl RecordSink {
    fn new(config: RecordConfig) -> Self {
        Self {
            config,
            current_file: None,
            current_path: PathBuf::new(),
            slice_index: 0,
            slice_started_at: Instant::now(),
            bytes_written: 0,
            flv_header: None,
            metadata_tag: None,
            video_seq_header: None,
        }
    }

    fn open_next_slice(&mut self) -> std::io::Result<()> {
        if let Some(mut f) = self.current_file.take() {
            let _ = f.flush();
        }

        fs::create_dir_all(&self.config.output_dir)?;
        self.slice_index += 1;
        let prefix = sanitize_file_prefix(&self.config.file_prefix);
        let filename = format!("{}_part{:03}.flv", prefix, self.slice_index);
        let path = self.config.output_dir.join(&filename);

        info!("StreamTee opening recording slice: {:?}", path);
        let mut file = BufWriter::with_capacity(WRITE_BUFFER_BYTES, File::create(&path)?);

        // Write FLV Header
        if let Some(ref hdr) = self.flv_header {
            file.write_all(hdr)?;
        } else {
            // Default 9-byte FLV header (Audio+Video) + PrevTagSize0 (4)
            file.write_all(b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00")?;
        }

        // Write Script Metadata if cached
        if let Some(ref meta) = self.metadata_tag {
            file.write_all(meta)?;
        }

        // Write Video Sequence Header (SPS/PPS) if cached
        if let Some(ref seq) = self.video_seq_header {
            file.write_all(seq)?;
        }

        self.current_file = Some(file);
        self.current_path = path;
        self.slice_started_at = Instant::now();
        self.bytes_written = 0;
        Ok(())
    }

    fn should_slice(&self) -> bool {
        if self.current_file.is_none() {
            return true;
        }
        let elapsed = self.slice_started_at.elapsed().as_secs();
        if self.config.max_slice_duration_secs > 0 && elapsed >= self.config.max_slice_duration_secs
        {
            return true;
        }
        if self.config.max_slice_bytes > 0 && self.bytes_written >= self.config.max_slice_bytes {
            return true;
        }
        false
    }

    fn write_tag(&mut self, tag: &FlvTag, raw_tag_bytes: &Bytes) -> std::io::Result<()> {
        if tag.header.tag_type == TAG_TYPE_SCRIPT {
            self.metadata_tag = Some(raw_tag_bytes.clone());
        } else if tag.header.tag_type == TAG_TYPE_VIDEO && tag.is_sequence_header() {
            self.video_seq_header = Some(raw_tag_bytes.clone());
        }

        // Check IDR keyframe boundary for slicing (or open initial slice)
        if self.current_file.is_none() || (tag.is_keyframe() && self.should_slice()) {
            self.open_next_slice()?;
        }

        if let Some(ref mut file) = self.current_file {
            file.write_all(raw_tag_bytes)?;
            self.bytes_written += raw_tag_bytes.len() as u64;
        }
        Ok(())
    }

    fn finish(&mut self) {
        if let Some(mut file) = self.current_file.take() {
            let _ = file.flush();
        }
    }
}

/// Stream Tee Channel Controller
pub struct StreamTee {
    sender: broadcast::Sender<Bytes>,
    flv_chunk_sender: broadcast::Sender<FlvRecordChunk>,
    hls_sender: broadcast::Sender<TeeEvent>,
    active_recorders: Arc<AtomicU64>,
    recording_active: Arc<AtomicBool>,
}

impl StreamTee {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(16);
        let (sender, _) = broadcast::channel(cap);
        let (flv_chunk_sender, _) = broadcast::channel(cap);
        let (hls_sender, _) = broadcast::channel(cap);
        Self {
            sender,
            flv_chunk_sender,
            hls_sender,
            active_recorders: Arc::new(AtomicU64::new(0)),
            recording_active: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Broadcasts an incoming chunk to all active consumers (player & FLV recorders)
    pub fn broadcast(&self, chunk: Bytes) {
        self.broadcast_flv_chunk(chunk, true, false);
    }

    /// Broadcasts a pre-parsed FLV chunk annotated with IDR keyframe start metadata.
    pub fn broadcast_flv_chunk(&self, chunk: Bytes, starts_with_keyframe: bool, has_video: bool) {
        if self.flv_chunk_sender.receiver_count() > 0 {
            let _ = self.flv_chunk_sender.send(FlvRecordChunk {
                bytes: chunk.clone(),
                starts_with_keyframe,
                has_video,
            });
        }
        let _ = self.sender.send(chunk);
    }

    /// Broadcasts a completed HLS media segment to active [`HlsSliceRecorder`] workers.
    pub fn broadcast_hls_segment(&self, bytes: Bytes, duration_ms: u64, discontinuity: bool) {
        if self.hls_sender.receiver_count() > 0 {
            let _ = self.hls_sender.send(TeeEvent::HlsSegment {
                bytes,
                duration_ms,
                discontinuity,
            });
        }
    }

    /// Subscribes a consumer (e.g. playback reader)
    pub fn subscribe(&self) -> broadcast::Receiver<Bytes> {
        self.sender.subscribe()
    }

    /// Starts a zero-copy FLV recording worker that writes already-normalized FLV bytes
    /// directly to disk (eliminating the redundant second `FlvParser` pass in the hot path).
    pub fn start_recording_preparsed(
        &self,
        config: RecordConfig,
        bootstrap: FlvBootstrapHeaders,
        cancel_token: tokio_util::sync::CancellationToken,
        rt_handle: &tokio::runtime::Handle,
    ) {
        self.start_recording_preparsed_with_hook(config, bootstrap, cancel_token, rt_handle, None);
    }

    /// Starts a zero-copy FLV recording worker with GOP keyframe-aligned slice rotation
    /// and an optional I/O failure callback.
    pub fn start_recording_preparsed_with_hook(
        &self,
        config: RecordConfig,
        bootstrap: FlvBootstrapHeaders,
        cancel_token: tokio_util::sync::CancellationToken,
        rt_handle: &tokio::runtime::Handle,
        on_error: Option<RecordErrorHook>,
    ) {
        let FlvBootstrapHeaders {
            header: initial_header,
            metadata: initial_metadata,
            video_seq: initial_video_seq,
        } = bootstrap;
        let mut rx = self.flv_chunk_sender.subscribe();
        let active_count = self.active_recorders.clone();
        let recording_flag = self.recording_active.clone();

        rt_handle.spawn(async move {
            active_count.fetch_add(1, Ordering::SeqCst);
            recording_flag.store(true, Ordering::SeqCst);
            info!(
                "StreamTee: preparsed FLV recorder started for {:?}",
                config.output_dir
            );

            let open_file = |idx: usize| -> std::io::Result<(BufWriter<File>, PathBuf)> {
                fs::create_dir_all(&config.output_dir)?;
                let prefix = sanitize_file_prefix(&config.file_prefix);
                let path = config
                    .output_dir
                    .join(format!("{prefix}_part{idx:03}.flv"));
                let mut w = BufWriter::with_capacity(WRITE_BUFFER_BYTES, File::create(&path)?);
                if let Some(ref hdr) = initial_header {
                    w.write_all(hdr)?;
                } else {
                    w.write_all(b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00")?;
                }
                if let Some(ref meta) = initial_metadata {
                    w.write_all(meta)?;
                }
                if let Some(ref seq) = initial_video_seq {
                    w.write_all(seq)?;
                }
                Ok((w, path))
            };

            let mut slice_index = 1usize;
            let mut slice_started = Instant::now();
            let mut bytes_written = 0u64;
            let mut seen_video_in_slice = false;
            let mut pending_rotate_since: Option<Instant> = None;
            let mut force_next_slice_on_keyframe = false;
            let mut writer: Option<BufWriter<File>> = None;
            let mut fatal_io_error: Option<String> = None;

            match open_file(slice_index) {
                Ok((w, _)) => {
                    writer = Some(w);
                    slice_started = Instant::now();
                }
                Err(e) => {
                    error!("StreamTee preparsed initial open error: {e}");
                    fatal_io_error = Some(e.to_string());
                }
            }

            if fatal_io_error.is_none() {
                'record: loop {
                    tokio::select! {
                        _ = cancel_token.cancelled() => break 'record,
                        recv_res = rx.recv() => {
                            match recv_res {
                                Ok(chunk) => {
                                    let threshold_crossed = force_next_slice_on_keyframe
                                        || (config.max_slice_duration_secs > 0
                                            && slice_started.elapsed().as_secs() >= config.max_slice_duration_secs)
                                        || (config.max_slice_bytes > 0
                                            && bytes_written > 0
                                            && bytes_written >= config.max_slice_bytes);
                                    let should_rotate = if writer.is_none() {
                                        true
                                    } else if threshold_crossed {
                                        let wait_start = *pending_rotate_since.get_or_insert_with(Instant::now);
                                        !seen_video_in_slice
                                            || chunk.starts_with_keyframe
                                            || wait_start.elapsed() >= KEYFRAME_WAIT_GRACE
                                    } else {
                                        false
                                    };
                                    if should_rotate {
                                        if let Some(mut old) = writer.take() {
                                            if let Err(e) = old.flush() {
                                                error!("StreamTee preparsed flush error: {e}");
                                                fatal_io_error = Some(e.to_string());
                                                break 'record;
                                            }
                                            slice_index += 1;
                                        }
                                        match open_file(slice_index) {
                                            Ok((w, _)) => {
                                                writer = Some(w);
                                                slice_started = Instant::now();
                                                bytes_written = 0;
                                                seen_video_in_slice = false;
                                                pending_rotate_since = None;
                                                force_next_slice_on_keyframe = false;
                                            }
                                            Err(e) => {
                                                error!("StreamTee preparsed open error: {e}");
                                                fatal_io_error = Some(e.to_string());
                                                break 'record;
                                            }
                                        }
                                    }
                                    if chunk.has_video {
                                        seen_video_in_slice = true;
                                    }
                                    if let Some(ref mut w) = writer {
                                        if let Err(e) = w.write_all(&chunk.bytes) {
                                            error!("StreamTee preparsed write error: {e}");
                                            fatal_io_error = Some(e.to_string());
                                            break 'record;
                                        }
                                        bytes_written = bytes_written.saturating_add(chunk.bytes.len() as u64);
                                    }
                                }
                                Err(broadcast::error::RecvError::Lagged(lagged)) => {
                                    warn!("StreamTee preparsed recorder lagged by {lagged} messages; rotating at next keyframe");
                                    force_next_slice_on_keyframe = true;
                                }
                                Err(broadcast::error::RecvError::Closed) => break 'record,
                            }
                        }
                    }
                }
            }

            if let Some(mut w) = writer.take() {
                if let Err(e) = w.flush() {
                    if fatal_io_error.is_none() {
                        fatal_io_error = Some(e.to_string());
                    }
                }
            }
            let remaining = active_count.fetch_sub(1, Ordering::SeqCst) - 1;
            if remaining == 0 {
                recording_flag.store(false, Ordering::SeqCst);
            }
            if let (Some(err_msg), Some(cb)) = (fatal_io_error, on_error) {
                cb(err_msg);
            }
        });
    }

    /// Starts a zero-copy HLS recording worker backed by [`HlsSliceRecorder`].
    pub fn start_hls_recording(
        &self,
        config: RecordConfig,
        cancel_token: tokio_util::sync::CancellationToken,
        rt_handle: &tokio::runtime::Handle,
    ) {
        self.start_hls_recording_with_hook(config, cancel_token, rt_handle, None);
    }

    /// Starts a zero-copy HLS recording worker with an optional disk/I/O error observer.
    pub fn start_hls_recording_with_hook(
        &self,
        config: RecordConfig,
        cancel_token: tokio_util::sync::CancellationToken,
        rt_handle: &tokio::runtime::Handle,
        on_error: Option<RecordErrorHook>,
    ) {
        let mut rx = self.hls_sender.subscribe();
        let active_count = self.active_recorders.clone();
        let recording_flag = self.recording_active.clone();

        rt_handle.spawn(async move {
            active_count.fetch_add(1, Ordering::SeqCst);
            recording_flag.store(true, Ordering::SeqCst);
            let mut fatal_io_error: Option<String> = None;
            if let Err(e) = fs::create_dir_all(&config.output_dir) {
                error!("StreamTee HLS output_dir error: {e}");
                fatal_io_error = Some(e.to_string());
            }
            let mut recorder = HlsSliceRecorder::new(HlsRecordConfig {
                output_dir: config.output_dir,
                file_prefix: config.file_prefix,
                max_slice_duration_ms: config.max_slice_duration_secs.saturating_mul(1000),
                max_slice_bytes: config.max_slice_bytes,
            });
            if fatal_io_error.is_none() {
                'record: loop {
                    tokio::select! {
                        _ = cancel_token.cancelled() => break 'record,
                        recv_res = rx.recv() => match recv_res {
                            Ok(TeeEvent::HlsSegment { bytes, duration_ms, discontinuity }) => {
                                if let Err(e) = recorder.push_segment(bytes, duration_ms, discontinuity) {
                                    error!("StreamTee HLS slice error: {e}");
                                    fatal_io_error = Some(e.to_string());
                                    break 'record;
                                }
                            }
                            Ok(TeeEvent::FlvBytes(_)) => {}
                            Err(broadcast::error::RecvError::Lagged(lagged)) => {
                                warn!("StreamTee HLS recorder lagged by {lagged} segments");
                            }
                            Err(broadcast::error::RecvError::Closed) => break 'record,
                        }
                    }
                }
            }
            if let Err(e) = recorder.finish() {
                if fatal_io_error.is_none() {
                    fatal_io_error = Some(e.to_string());
                }
            }
            let remaining = active_count.fetch_sub(1, Ordering::SeqCst) - 1;
            if remaining == 0 {
                recording_flag.store(false, Ordering::SeqCst);
            }
            if let (Some(err_msg), Some(cb)) = (fatal_io_error, on_error) {
                cb(err_msg);
            }
        });
    }

    /// Spawns a background worker that records the stream to disk without extra network requests
    pub fn start_recording(
        &self,
        config: RecordConfig,
        cancel_token: tokio_util::sync::CancellationToken,
        rt_handle: &tokio::runtime::Handle,
    ) {
        let mut rx = self.sender.subscribe();
        let active_count = self.active_recorders.clone();
        let recording_flag = self.recording_active.clone();

        rt_handle.spawn(async move {
            active_count.fetch_add(1, Ordering::SeqCst);
            recording_flag.store(true, Ordering::SeqCst);
            info!(
                "StreamTee: recording worker started for {:?}",
                config.output_dir
            );

            let mut sink = RecordSink::new(config);
            let mut parser = FlvParser::new();

            'record: loop {
                tokio::select! {
                    _ = cancel_token.cancelled() => {
                        info!("StreamTee: recording worker cancellation received");
                        break 'record;
                    }
                    recv_res = rx.recv() => {
                        match recv_res {
                            Ok(bytes) => {
                                parser.push(&bytes);

                                if sink.flv_header.is_none() {
                                    if let Some(hdr) = parser.parse_header() {
                                        sink.flv_header = Some(hdr);
                                    }
                                }

                                while let Some(tag) = parser.next_tag() {
                                    let serialized = FlvParser::serialize_tag(&tag);
                                    if let Err(e) = sink.write_tag(&tag, &serialized) {
                                        error!("StreamTee write error: {}", e);
                                        break 'record;
                                    }
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(lagged)) => {
                                warn!("StreamTee recorder lagged behind by {} messages", lagged);
                            }
                            Err(broadcast::error::RecvError::Closed) => {
                                info!("StreamTee stream ended");
                                break 'record;
                            }
                        }
                    }
                }
            }

            sink.finish();
            let remaining = active_count.fetch_sub(1, Ordering::SeqCst) - 1;
            if remaining == 0 {
                recording_flag.store(false, Ordering::SeqCst);
            }
            info!(
                "StreamTee: recording worker finished, remaining active: {}",
                remaining
            );
        });
    }

    pub fn is_recording(&self) -> bool {
        self.recording_active.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn test_sanitize_file_prefix_blocks_path_separators() {
        assert_eq!(
            sanitize_file_prefix("../foo/bar:baz"),
            ".._foo_bar_baz".trim_matches('.')
        );
        assert_eq!(sanitize_file_prefix("  ...  "), "recording");
        assert_eq!(sanitize_file_prefix("live_2026"), "live_2026");
    }

    #[tokio::test]
    async fn test_recording_aborts_cleanly_on_io_error() {
        let tmp_dir =
            std::env::temp_dir().join(format!("purelive_tee_io_err_{}", std::process::id()));
        let blocker_file = tmp_dir.join("not_a_dir");
        fs::create_dir_all(&tmp_dir).unwrap();
        fs::write(&blocker_file, b"blocker").unwrap();

        let tee = StreamTee::new(8);
        let cancel = tokio_util::sync::CancellationToken::new();
        let config = RecordConfig {
            output_dir: blocker_file.clone(),
            file_prefix: "test".to_string(),
            max_slice_duration_secs: 60,
            max_slice_bytes: 0,
        };

        tee.start_recording(config, cancel.clone(), &tokio::runtime::Handle::current());
        tokio::time::sleep(Duration::from_millis(20)).await;

        let mut payload = Vec::new();
        payload.extend_from_slice(b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00");
        payload.extend_from_slice(&[
            0x09, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x17, 0x01, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x10,
        ]);
        tee.broadcast(Bytes::from(payload));

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !tee.is_recording(),
            "worker must stop and clear recording flag after I/O error"
        );
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn test_preparsed_flv_rotates_strictly_on_keyframe_and_invokes_error_hook() {
        use std::sync::Mutex;

        // 1. Verify invalid output path triggers RecordErrorHook immediately and resets is_recording
        let err_dir =
            std::env::temp_dir().join(format!("prism_tee_hook_err_{}", std::process::id()));
        let blocker = err_dir.join("file_blocker");
        fs::create_dir_all(&err_dir).unwrap();
        fs::write(&blocker, b"not-a-dir").unwrap();

        let observed_err = Arc::new(Mutex::new(None::<String>));
        let observed_err_cb = Arc::clone(&observed_err);
        let hook: RecordErrorHook = Arc::new(move |msg| {
            *observed_err_cb.lock().unwrap() = Some(msg);
        });

        let tee_err = StreamTee::new(16);
        let cancel_err = tokio_util::sync::CancellationToken::new();
        tee_err.start_recording_preparsed_with_hook(
            RecordConfig {
                output_dir: blocker,
                file_prefix: "fail_fast".to_string(),
                max_slice_duration_secs: 0,
                max_slice_bytes: 0,
            },
            FlvBootstrapHeaders::default(),
            cancel_err,
            &tokio::runtime::Handle::current(),
            Some(hook),
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!tee_err.is_recording());
        assert!(
            observed_err
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(|s| !s.is_empty()),
            "RecordErrorHook must capture slice-1 open/create failure"
        );
        let _ = fs::remove_dir_all(&err_dir);

        // 2. Verify keyframe-aligned slice rotation preserves FLV header + CodecConfig on slice 2
        let ok_dir = std::env::temp_dir().join(format!("prism_tee_kf_rot_{}", std::process::id()));
        let _ = fs::remove_dir_all(&ok_dir);
        fs::create_dir_all(&ok_dir).unwrap();

        let flv_hdr = Bytes::from_static(b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00");
        let seq_hdr = Bytes::from_static(b"AVC_SEQ_HEADER_TAG");
        let tee = StreamTee::new(16);
        let cancel = tokio_util::sync::CancellationToken::new();
        tee.start_recording_preparsed_with_hook(
            RecordConfig {
                output_dir: ok_dir.clone(),
                file_prefix: "kf_live".to_string(),
                max_slice_duration_secs: 0,
                max_slice_bytes: 48,
            },
            FlvBootstrapHeaders {
                header: Some(flv_hdr.clone()),
                metadata: None,
                video_seq: Some(seq_hdr.clone()),
            },
            cancel.clone(),
            &tokio::runtime::Handle::current(),
            None,
        );
        tokio::time::sleep(Duration::from_millis(20)).await;

        // First IDR keyframe + non-keyframe P-frame push bytes_written well above 48 bytes
        tee.broadcast_flv_chunk(Bytes::from(vec![0x11; 32]), true, true);
        tee.broadcast_flv_chunk(Bytes::from(vec![0x22; 40]), false, true);
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(ok_dir.join("kf_live_part001.flv").exists());
        assert!(
            !ok_dir.join("kf_live_part002.flv").exists(),
            "must wait for next IDR keyframe before opening part002"
        );

        // Next IDR keyframe triggers clean GOP-aligned rotation to kf_live_part002.flv!
        tee.broadcast_flv_chunk(Bytes::from(vec![0x33; 24]), true, true);
        tokio::time::sleep(Duration::from_millis(30)).await;
        cancel.cancel();
        tokio::time::sleep(Duration::from_millis(30)).await;

        let slice2 = fs::read(ok_dir.join("kf_live_part002.flv")).unwrap();
        assert!(
            slice2.starts_with(&flv_hdr),
            "slice 2 must begin with FLV header"
        );
        assert!(
            slice2[flv_hdr.len()..].starts_with(&seq_hdr),
            "slice 2 must inject cached AVC sequence header before IDR frame"
        );
        assert!(
            slice2.ends_with(&[0x33; 24]),
            "slice 2 must start video payload at the new IDR keyframe"
        );
        let _ = fs::remove_dir_all(&ok_dir);
    }
}
