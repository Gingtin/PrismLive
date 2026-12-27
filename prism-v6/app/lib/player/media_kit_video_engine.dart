import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:media_kit/media_kit.dart';
import 'package:media_kit_video/media_kit_video.dart';

import '../models/prism_models.dart';
import 'decoder_policy.dart';
import 'prism_video_engine.dart';

/// Maps Flutter's [TargetPlatform] to [DecoderPlatform].
DecoderPlatform decoderPlatformOf(TargetPlatform platform) =>
    switch (platform) {
      TargetPlatform.android => DecoderPlatform.android,
      TargetPlatform.iOS => DecoderPlatform.ios,
      TargetPlatform.windows => DecoderPlatform.windows,
      TargetPlatform.linux => DecoderPlatform.linux,
      TargetPlatform.macOS => DecoderPlatform.macos,
      TargetPlatform.fuchsia => DecoderPlatform.linux,
    };

/// Rotation-aware display dimensions from an mpv [VideoParams] event.
({int width, int height})? displaySizeOfVideoParams(VideoParams params) {
  var width = params.dw ?? params.w ?? 0;
  var height = params.dh ?? params.h ?? 0;
  if (width <= 0 || height <= 0) return null;
  final rotate = (params.rotate ?? 0) % 180;
  if (rotate == 90) {
    (width, height) = (height, width);
  }
  return (width: width, height: height);
}

/// Production `libmpv` playback engine backed by the vendored `media_kit` fork.
///
/// Consumes [DecoderPolicyConfig] for fast live probing (`1 MiB / 1s`), bounded
/// RAM-only caching, emulator detection (via `Utils.IsEmulator` so Android
/// emulators use software decode instead of crashing `c2.goldfish`), runtime
/// hardware → software fallback, and clean `stop()`-before-`dispose()` teardown
/// so EGL/Surface buffers are never abandoned mid-frame.
class MediaKitVideoEngine implements PrismVideoEngine {
  MediaKitVideoEngine._({
    required this.player,
    required this.controller,
    required DecoderPolicyConfig policy,
    required Map<String, String> defaultHeaders,
    required bool softwareActive,
  }) : _policy = policy,
       _defaultHeaders = Map.unmodifiable(defaultHeaders),
       _audioOnly = policy.audioOnly,
       _softwareActive = softwareActive {
    _bindStreams();
  }

  static const _mediaKitVideoChannel = MethodChannel(
    'com.alexmercerind/media_kit_video',
  );

  static Future<bool> _detectAndroidEmulator() async {
    try {
      return await _mediaKitVideoChannel.invokeMethod<bool>(
            'Utils.IsEmulator',
          ) ??
          false;
    } on Object {
      return false;
    }
  }

  /// Creates and configures a [MediaKitVideoEngine]. Must be called after Flutter
  /// bindings are initialized. Disposes the underlying [Player] if setup fails.
  static Future<MediaKitVideoEngine> create({
    DecoderPolicyConfig? policy,
    Map<String, String> defaultHeaders = const {},
    @visibleForTesting FutureOr<Player> Function()? createPlayer,
  }) async {
    final resolved =
        policy ??
        DecoderPolicyConfig(platform: decoderPlatformOf(defaultTargetPlatform));

    final isAndroidEmulator =
        createPlayer == null && resolved.platform == DecoderPlatform.android
        ? await _detectAndroidEmulator()
        : false;
    final startSoftware = !resolved.hardwareDecoding || isAndroidEmulator;
    if (isAndroidEmulator) {
      debugPrint(
        'MediaKitVideoEngine: Android emulator detected, enforcing hwdec=no',
      );
    }

    MediaKit.ensureInitialized();
    final player =
        await (createPlayer?.call() ??
            Player(
              configuration: const PlayerConfiguration(
                title: 'PrismLive',
                logLevel: MPVLogLevel.warn,
              ),
            ));
    try {
      final native = player.platform;
      if (native is NativePlayer) {
        await native.waitForPlayerInitialization;
        final initialProps = resolved.buildMpvProperties(
          softwareFallback: startSoftware,
        );
        await Future.wait([
          for (final entry in initialProps.entries)
            native.setPropertyAsync(entry.key, entry.value),
        ]);
      }

      final macos = resolved.platform == DecoderPlatform.macos;
      final hwdec = resolved.hwdecFor(software: startSoftware);
      final controller = VideoController(
        player,
        configuration: VideoControllerConfiguration(
          vo: resolved.voFor(software: startSoftware),
          hwdec: hwdec,
          enableHardwareAcceleration: !macos && hwdec != 'no',
          androidAttachSurfaceAfterVideoParameters:
              resolved.androidCompatMode && !startSoftware ? null : false,
        ),
      );

      return MediaKitVideoEngine._(
        player: player,
        controller: controller,
        policy: resolved,
        defaultHeaders: defaultHeaders,
        softwareActive: startSoftware,
      );
    } on Object {
      try {
        await player.dispose();
      } on Object {
        // Best-effort cleanup so failed initialization does not leak native memory.
      }
      rethrow;
    }
  }

  /// Creates an engine tuned for a specific content genre and device budget.
  static Future<MediaKitVideoEngine> forDomain(
    ContentDomainKind domain, {
    DecoderPlatform? platform,
    bool isMultiView = false,
    bool isLowMemory = false,
    bool audioOnly = false,
    Map<String, String> defaultHeaders = const {},
  }) => create(
    policy: DecoderPolicyConfig.forDomain(
      domain,
      platform: platform ?? decoderPlatformOf(defaultTargetPlatform),
      isMultiView: isMultiView,
      isLowMemory: isLowMemory,
      audioOnly: audioOnly,
    ),
    defaultHeaders: defaultHeaders,
  );

  final Player player;
  final VideoController controller;
  final Map<String, String> _defaultHeaders;
  final Map<String, String> _appliedProps = {};
  final List<StreamSubscription<Object?>> _subscriptions = [];

  /// Non-null once decoded video dimensions are reported by `libmpv`.
  final ValueNotifier<({int width, int height})?> videoSize =
      ValueNotifier<({int width, int height})?>(null);

  /// True once audio output parameters have been negotiated for the current open.
  final ValueNotifier<bool> hasAudio = ValueNotifier<bool>(false);

  /// Latest fatal/stream error text reported by `libmpv`.
  final ValueNotifier<String?> lastError = ValueNotifier<String?>(null);

  /// Latest hardware decoder or EGL/Surface failure log warranting fallback.
  final ValueNotifier<String?> decoderFailure = ValueNotifier<String?>(null);

  DecoderPolicyConfig _policy;
  double _volume01 = 1.0;
  bool _muted = false;
  bool _audioOnly;
  bool _softwareActive;
  bool _disposed = false;
  String? _lastUrl;
  bool _lastIsHls = false;

  DecoderPolicyConfig get policy => _policy;
  bool get isAudioOnly => _audioOnly;
  bool get isUsingSoftwareDecoder => _softwareActive;

  bool get _isAndroid => _policy.platform == DecoderPlatform.android;

  /// Clears the last observed playback/transport error before initiating recovery.
  void clearLastError() {
    if (!_disposed) {
      lastError.value = null;
    }
  }

  void _bindStreams() {
    final s = player.stream;
    _subscriptions
      ..add(
        s.videoParams.listen((params) {
          if (_disposed) return;
          final size = displaySizeOfVideoParams(params);
          if (size == null) return;
          lastError.value = null;
          videoSize.value = size;
        }),
      )
      ..add(
        s.audioParams.listen((params) {
          if (_disposed) return;
          if ((params.format?.isNotEmpty ?? false) ||
              (params.sampleRate ?? 0) > 0) {
            hasAudio.value = true;
          }
        }),
      )
      ..add(
        s.error.listen((err) {
          if (_disposed || err.trim().isEmpty) return;
          debugPrint('[MediaKitVideoEngine] error: $err');
          lastError.value = err.trim();
        }),
      )
      ..add(
        s.log.listen((log) {
          if (_disposed) return;
          final lvl = log.level.toLowerCase();
          if (lvl == 'fatal' || lvl == 'error' || lvl == 'warn') {
            final msg = '[mpv $lvl/${log.prefix}] ${log.text.trim()}';
            debugPrint(msg);
            if (isHardwareDecoderFailureLog(log.text) && !_softwareActive) {
              decoderFailure.value = log.text.trim();
            } else if ((lvl == 'fatal' || lvl == 'error') &&
                isTransportOrHttpErrorLog(log.text)) {
              lastError.value = log.text.trim();
            } else if (lvl == 'fatal' && videoSize.value == null) {
              lastError.value = log.text.trim();
            }
          }
        }),
      );
  }

  Future<void> _setProp(String key, String value) async {
    if (_disposed || _appliedProps[key] == value) return;
    final native = player.platform;
    if (native is NativePlayer) {
      await native.setPropertyAsync(key, value);
      _appliedProps[key] = value;
    }
  }

  @override
  Future<void> open(String loopbackStreamUrl, {bool isHls = false}) async {
    if (_disposed) return;
    _lastUrl = loopbackStreamUrl;
    _lastIsHls = isHls;
    videoSize.value = null;
    hasAudio.value = false;
    lastError.value = null;
    decoderFailure.value = null;

    final native = player.platform;
    if (native is NativePlayer) {
      await native.waitForPlayerInitialization;
      await native.waitForVideoControllerInitializationIfAttached.timeout(
        const Duration(seconds: 3),
        onTimeout: () {},
      );
    }

    // Segmented HLS emits normal HTTP EOFs between segments; omit
    // `reconnect_streamed=1` for HLS so FFmpeg doesn't spam reconnect loops.
    final lavfOpts = isHls
        ? 'reconnect=1,reconnect_on_network_error=1,reconnect_delay_max=2,rw_timeout=15000000'
        : 'reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_delay_max=2,rw_timeout=15000000';
    await Future.wait([
      _setProp('stream-lavf-o', lavfOpts),
      _setProp('demuxer-lavf-o', lavfOpts),
    ]);

    final uri = Uri.tryParse(loopbackStreamUrl);
    if (uri != null &&
        (uri.host == '127.0.0.1' ||
            uri.host == 'localhost' ||
            uri.host == '::1')) {
      await _setProp('http-proxy', '');
    }
    if (_softwareActive) {
      await _setProp('hwdec', 'no');
    }
    await player.open(Media(loopbackStreamUrl, httpHeaders: _defaultHeaders));
  }

  /// Downgrades from hardware decode to CPU software decode (`hwdec=no`, plus
  /// `vo=gpu` when leaving `mediacodec_embed`) and reopens the current stream.
  /// Returns `false` if already running software decode, disposed, or no URL is open.
  Future<bool> fallbackToSoftwareAndReopen() async {
    final url = _lastUrl;
    if (_disposed || _softwareActive || url == null) return false;
    _softwareActive = true;
    debugPrint(
      'MediaKitVideoEngine: falling back to software decode (hwdec=no)',
    );
    try {
      await player.stop().timeout(const Duration(milliseconds: 1200));
    } on Object {
      // Best-effort stop before switching decoder properties.
    }
    if (_disposed) return false;
    await _setProp('hwdec', 'no');
    if (_isAndroid && _policy.androidCompatMode) {
      await controller.setVideoOutput('gpu');
      await _setProp('vo', 'gpu');
    }
    final lavfOpts = _lastIsHls
        ? 'reconnect=1,reconnect_on_network_error=1,reconnect_delay_max=2,rw_timeout=15000000'
        : 'reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_delay_max=2,rw_timeout=15000000';
    await Future.wait([
      _setProp('stream-lavf-o', lavfOpts),
      _setProp('demuxer-lavf-o', lavfOpts),
    ]);
    videoSize.value = null;
    hasAudio.value = false;
    lastError.value = null;
    decoderFailure.value = null;
    await player.open(Media(url, httpHeaders: _defaultHeaders));
    return true;
  }

  @override
  Future<void> setPlaying(bool playing) async {
    if (_disposed) return;
    if (playing) {
      await player.play();
    } else {
      await player.pause();
    }
  }

  @override
  Future<void> setVolume(double volume01) async {
    if (_disposed) return;
    _volume01 = volume01.clamp(0.0, 1.0);
    final effective = _muted ? 0.0 : _volume01 * 100.0;
    await player.setVolume(effective);
  }

  @override
  Future<void> setMuted(bool muted) async {
    if (_disposed) return;
    _muted = muted;
    final effective = _muted ? 0.0 : _volume01 * 100.0;
    await player.setVolume(effective);
  }

  /// Switches live buffering profile without reopening the stream.
  Future<void> setBufferProfile(LiveBufferProfile profile) async {
    if (_disposed) return;
    _policy = DecoderPolicyConfig(
      platform: _policy.platform,
      hardwareDecoding: _policy.hardwareDecoding,
      androidCompatMode: _policy.androidCompatMode,
      windowsRtxSuperResolution: _policy.windowsRtxSuperResolution,
      bufferProfile: profile,
      audioDelayMs: _policy.audioDelayMs,
      audioLoudnorm: _policy.audioLoudnorm,
      audioOnly: _audioOnly,
      smoothMotion: _policy.smoothMotion,
    );
    final buf = DecoderPolicyConfig.bufferValues(profile);
    await Future.wait([
      _setProp('cache-secs', buf.cacheSecs),
      _setProp('demuxer-readahead-secs', buf.readaheadSecs),
      _setProp('demuxer-max-bytes', buf.maxBytes),
    ]);
  }

  /// Toggles power-saving audio-only mode without reopening:
  /// Android disables the video output surface; desktop sets `vid=no` / `vid=auto`.
  Future<void> setAudioOnly(bool enabled) async {
    if (_disposed || _audioOnly == enabled) return;
    _audioOnly = enabled;
    if (_isAndroid) {
      await controller.setVideoOutputEnabled(!enabled);
    } else {
      await _setProp('vid', enabled ? 'no' : 'auto');
    }
  }

  /// Adjusts live A/V sync offset (e.g. Bluetooth earbuds), clamped to -500..+500ms.
  Future<void> setAudioDelayMs(int delayMs) async {
    if (_disposed) return;
    final clamped = delayMs.clamp(-500, 500);
    await _setProp('audio-delay', (clamped / 1000.0).toStringAsFixed(3));
  }

  /// Dynamically enables or downgrades hardware decoding (for [DecoderBudgetScheduler]
  /// eviction in multi-view grids or error recovery). Automatically moves Android
  /// `mediacodec_embed` back to `gpu` when switching to software decoding.
  Future<void> setHardwareDecoding(bool enabled) async {
    if (_disposed) return;
    final software = !enabled;
    _softwareActive = software;
    final hwdec = _policy.hwdecFor(software: software);
    final vo = _policy.voFor(software: software);
    await _setProp('hwdec', hwdec);
    if (vo != null) {
      if (_isAndroid && _policy.androidCompatMode) {
        await controller.setVideoOutput(vo);
      }
      await _setProp('vo', vo);
    }
  }

  @override
  Future<void> dispose() async {
    if (_disposed) return;
    _disposed = true;
    for (final sub in _subscriptions) {
      await sub.cancel();
    }
    _subscriptions.clear();
    // Stop playback before destroying the video output Surface to avoid
    // `BufferQueue has been abandoned` / `EGL_BAD_SURFACE` races.
    try {
      await player.stop().timeout(const Duration(milliseconds: 1200));
    } on Object {
      // Already stopped or never opened.
    }
    try {
      await player.dispose().timeout(const Duration(milliseconds: 2500));
    } on Object {
      // Native teardown already finished or timed out.
    }
    videoSize.dispose();
    hasAudio.dispose();
    lastError.dispose();
    decoderFailure.dispose();
  }

  @override
  Widget buildVideoView(
    BuildContext context, {
    required LiveCardItem item,
    required String activeLineLabel,
  }) {
    // Keep VideoController texture uploads decoupled from Flutter raster ticks
    // so <60fps streams never stall 120Hz UI/danmaku overlays (Linux media_kit #1439).
    return Video(
      controller: controller,
      controls: NoVideoControls,
      fill: Colors.black,
      fit: BoxFit.contain,
    );
  }
}
