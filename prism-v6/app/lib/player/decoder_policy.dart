import '../models/prism_models.dart';

/// Supported native playback platforms for hardware decoder and output tuning.
enum DecoderPlatform { android, ios, windows, macos, linux }

/// Live stream buffering profile balancing first-frame latency vs stall resilience.
enum LiveBufferProfile { ultraLow, balanced, antiStall }

/// Proven libmpv / `media_kit` decoder and buffer configuration carried over
/// from v5 measurements (`1 MiB / 1s` fast probe, bounded RAM-only live cache,
/// Android `mediacodec_embed` software fallback, and Windows RTX VSR pairing).
class DecoderPolicyConfig {
  const DecoderPolicyConfig({
    this.platform = DecoderPlatform.android,
    this.hardwareDecoding = true,
    this.androidCompatMode = false,
    this.windowsRtxSuperResolution = false,
    this.bufferProfile = LiveBufferProfile.balanced,
    this.audioDelayMs = 0,
    this.audioLoudnorm = false,
    this.audioOnly = false,
    this.smoothMotion = false,
  });

  final DecoderPlatform platform;
  final bool hardwareDecoding;
  final bool androidCompatMode;
  final bool windowsRtxSuperResolution;
  final LiveBufferProfile bufferProfile;

  /// Bluetooth or speaker A/V sync offset in milliseconds (clamped to -500..+500).
  final int audioDelayMs;
  final bool audioLoudnorm;
  final bool audioOnly;
  final bool smoothMotion;

  /// Derives balanced playback defaults from content genre and device budget.
  factory DecoderPolicyConfig.forDomain(
    ContentDomainKind domain, {
    required DecoderPlatform platform,
    bool isMultiView = false,
    bool isLowMemory = false,
    bool audioOnly = false,
  }) {
    final profile = switch (domain) {
      ContentDomainKind.gamingEsports ||
      ContentDomainKind.liveTv => LiveBufferProfile.ultraLow,
      ContentDomainKind.travelOutdoor || ContentDomainKind.slowLive =>
        isLowMemory ? LiveBufferProfile.balanced : LiveBufferProfile.antiStall,
      _ => LiveBufferProfile.balanced,
    };
    return DecoderPolicyConfig(
      platform: platform,
      hardwareDecoding: !isLowMemory || !isMultiView,
      bufferProfile: profile,
      audioLoudnorm:
          domain == ContentDomainKind.talkPodcast ||
          domain == ContentDomainKind.musicPerformance,
      audioOnly: audioOnly,
    );
  }

  /// Effective mpv `hwdec` value for hardware vs software decoding.
  String hwdecFor({required bool software}) {
    if (software || !hardwareDecoding) return 'no';
    if (platform == DecoderPlatform.macos) return 'no';
    if (platform == DecoderPlatform.android && androidCompatMode) {
      return 'mediacodec';
    }
    if (platform == DecoderPlatform.windows && windowsRtxSuperResolution) {
      return 'd3d11va';
    }
    return switch (platform) {
      DecoderPlatform.windows => 'd3d11va,auto-safe',
      // Match v5's proven Android default (`auto-safe`); emulators override to `no`
      // inside `MediaKitVideoEngine.create` via `Utils.IsEmulator`.
      DecoderPlatform.android => 'auto-safe',
      DecoderPlatform.ios => 'videotoolbox',
      DecoderPlatform.linux => 'vaapi,auto-safe',
      DecoderPlatform.macos => 'no',
    };
  }

  /// Effective mpv `vo` value. Android `mediacodec_embed` cannot render CPU frames,
  /// so software fallback automatically switches back to `gpu`.
  String? voFor({required bool software}) {
    if (platform == DecoderPlatform.android && androidCompatMode) {
      return software ? 'gpu' : 'mediacodec_embed';
    }
    if (platform == DecoderPlatform.ios) {
      return 'libmpv';
    }
    return null;
  }

  /// Platform default audio driver fallback chain.
  String? get audioOutput => switch (platform) {
    DecoderPlatform.android => 'audiotrack,aaudio,opensles,',
    DecoderPlatform.linux => 'alsa',
    _ => null,
  };

  /// Returns `(cacheSecs, readaheadSecs, maxBytes)` bounded RAM-only cache values.
  static ({String cacheSecs, String readaheadSecs, String maxBytes})
  bufferValues(LiveBufferProfile profile) => switch (profile) {
    LiveBufferProfile.ultraLow => (
      cacheSecs: '3',
      readaheadSecs: '1.5',
      maxBytes: '${16 * 1024 * 1024}',
    ),
    LiveBufferProfile.antiStall => (
      cacheSecs: '24',
      readaheadSecs: '10',
      maxBytes: '${64 * 1024 * 1024}',
    ),
    LiveBufferProfile.balanced => (
      cacheSecs: '12',
      readaheadSecs: '5',
      maxBytes: '${48 * 1024 * 1024}',
    ),
  };

  /// Generates ready-to-apply `libmpv` properties for `MediaKitVideoEngine`.
  Map<String, String> buildMpvProperties({bool softwareFallback = false}) {
    final buf = bufferValues(bufferProfile);
    final hwdec = hwdecFor(software: softwareFallback);
    final vo = voFor(software: softwareFallback);
    final ao = audioOutput;
    final clampedDelayMs = audioDelayMs.clamp(-500, 500);

    final props = <String, String>{
      // Suppress live-stream `Cannot seek in this stream` errors from libmpv.
      'force-seekable': 'yes',
      // Fast live probe (1 MiB / 1s) cuts cold first-frame wait vs 2 MiB / 2s.
      'demuxer-lavf-probesize': '1048576',
      'demuxer-lavf-analyzeduration': '1',
      // Bounded memory-only live cache (prevents runaway RAM usage on 24/7 streams).
      'cache': 'yes',
      'cache-on-disk': 'no',
      'cache-secs': buf.cacheSecs,
      'demuxer-readahead-secs': buf.readaheadSecs,
      'demuxer-max-bytes': buf.maxBytes,
      'demuxer-max-back-bytes': '${4 * 1024 * 1024}',
      'demuxer-donate-buffer': 'no',
      'framedrop': 'vo',
      'hwdec': hwdec,
      // Tolerate transient non-IDR splice frames before falling back to CPU decode.
      'hwdec-software-fallback': '5',
      'network-timeout': '15',
      'tcp-fastopen': 'yes',
      'stream-lavf-o':
          'reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_delay_max=2,rw_timeout=15000000',
      'demuxer-lavf-o':
          'reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_delay_max=2,rw_timeout=15000000',
    };

    if (vo != null) {
      props['vo'] = vo;
    }
    if (ao != null) {
      props['ao'] = ao;
    }
    if (audioOnly) {
      props['vid'] = 'no';
    }
    if (clampedDelayMs != 0) {
      props['audio-delay'] = (clampedDelayMs / 1000.0).toStringAsFixed(3);
    }
    if (audioLoudnorm) {
      props['af'] = 'loudnorm=I=-16:TP=-1.5:LRA=11';
    }
    if (platform == DecoderPlatform.windows &&
        windowsRtxSuperResolution &&
        !audioOnly) {
      props['vf'] = 'd3d11vpp=scale=2:scaling-mode=nvidia';
    }
    if (smoothMotion && !audioOnly) {
      props['video-sync'] = 'display-resample';
      props['interpolation'] = 'yes';
      props['tscale'] = 'oversample';
    }
    return props;
  }
}

/// Detects native `mpv` / Android decoder / EGL log messages that indicate a
/// hardware decode or surface failure warranting automatic software fallback.
bool isHardwareDecoderFailureLog(String message) {
  final lower = message.toLowerCase();
  return lower.contains('egl_bad_') ||
      lower.contains('bufferqueue has been abandoned') ||
      lower.contains('error opening decoder') ||
      lower.contains('could not open codec') ||
      lower.contains('failed to initialize decoder') ||
      lower.contains('hwdec') && lower.contains('fail') ||
      lower.contains('mediacodec') &&
          (lower.contains('fail') ||
              lower.contains('error') ||
              lower.contains('unsupported'));
}

/// Picks the safest initial play line index, preferring H.264/AVC lines over
/// HEVC/AV1 when available so devices without HEVC hardware decode start cleanly.
int selectPreferredLineIndex(List<({String format, String codec})> lines) {
  if (lines.isEmpty) return 0;
  final avcIdx = lines.indexWhere((l) {
    final c = l.codec.toLowerCase();
    return c.contains('avc') || c.contains('264');
  });
  return avcIdx >= 0 ? avcIdx : 0;
}

/// LRU hardware decoder budget scheduler protecting focused/audible multi-view cells
/// from exhausting physical `MediaCodec` instances on Android phones and TV boxes.
class DecoderBudgetScheduler {
  DecoderBudgetScheduler({required this.maxHardwareDecoders});

  final int maxHardwareDecoders;
  final List<int> _activeHardware = <int>[];
  int? focusedCellId;

  List<int> get activeHardwareCells => List.unmodifiable(_activeHardware);

  static int recommendedBudget({
    required DecoderPlatform platform,
    bool isTv = false,
    bool lowMemory = false,
  }) {
    if (platform == DecoderPlatform.android ||
        platform == DecoderPlatform.ios) {
      if (lowMemory) return 2;
      if (isTv) return 3;
      return 4;
    }
    return lowMemory ? 4 : 8;
  }

  /// Allocates hardware decoding for [cellId] and returns evicted cell IDs that must
  /// immediately drop to software decoding.
  ({bool useHardware, List<int> demoted}) allocate(
    int cellId, {
    bool isAudible = false,
  }) {
    if (maxHardwareDecoders <= 0) {
      return (useHardware: false, demoted: const []);
    }
    if (_activeHardware.contains(cellId)) {
      if (isAudible) {
        focusedCellId = cellId;
      }
      _activeHardware
        ..remove(cellId)
        ..add(cellId);
      return (useHardware: true, demoted: const []);
    }
    if (_activeHardware.length < maxHardwareDecoders) {
      if (isAudible) {
        focusedCellId = cellId;
      }
      _activeHardware.add(cellId);
      return (useHardware: true, demoted: const []);
    }
    if (isAudible || cellId == focusedCellId) {
      final victimIdx = _activeHardware.indexWhere((id) => id != focusedCellId);
      final victim = _activeHardware.removeAt(victimIdx >= 0 ? victimIdx : 0);
      if (isAudible) {
        focusedCellId = cellId;
      }
      _activeHardware.add(cellId);
      return (useHardware: true, demoted: [victim]);
    }
    return (useHardware: false, demoted: const []);
  }

  void release(int cellId) {
    _activeHardware.remove(cellId);
    if (focusedCellId == cellId) {
      focusedCellId = null;
    }
  }
}

/// Returns `true` when an error/log line from `libmpv` indicates a transport, HTTP,
/// TLS, or expired-URL open failure rather than a hardware decoder/EGL crash.
bool isTransportOrHttpErrorLog(String msg) {
  final low = msg.toLowerCase();
  const patterns = [
    'http error',
    'server returned',
    '403 forbidden',
    '404 not found',
    '410 gone',
    '451 unavailable',
    '500 internal',
    '502 bad gateway',
    '503 service',
    'failed to open',
    'connection reset',
    'connection refused',
    'timed out',
    'timeout',
    'broken pipe',
    'end of file',
    'network is unreachable',
    'tls',
    'ssl',
    'error reading',
  ];
  return patterns.any(low.contains);
}
