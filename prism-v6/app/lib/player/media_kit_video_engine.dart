import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:media_kit/media_kit.dart';
import 'package:media_kit_video/media_kit_video.dart';

import '../models/prism_models.dart';
import 'decoder_policy.dart';
import 'prism_video_engine.dart';

/// Maps Flutter's [TargetPlatform] to [DecoderPlatform].
DecoderPlatform decoderPlatformOf(TargetPlatform platform) => switch (platform) {
      TargetPlatform.android => DecoderPlatform.android,
      TargetPlatform.iOS => DecoderPlatform.ios,
      TargetPlatform.windows => DecoderPlatform.windows,
      TargetPlatform.linux => DecoderPlatform.linux,
      TargetPlatform.macOS => DecoderPlatform.macos,
      TargetPlatform.fuchsia => DecoderPlatform.linux,
    };

/// Production `libmpv` playback engine backed by the vendored `media_kit` fork.
///
/// Consumes [DecoderPolicyConfig] for fast live probing (`1 MiB / 1s`), bounded
/// RAM-only caching, hardware-decoder fallback (including Android
/// `mediacodec_embed` → `gpu` when dropping to software), and integrates with
/// [DecoderBudgetScheduler] for multi-view hardware slot eviction.
class MediaKitVideoEngine implements PrismVideoEngine {
  MediaKitVideoEngine._({
    required this.player,
    required this.controller,
    required DecoderPolicyConfig policy,
    required Map<String, String> defaultHeaders,
  })  : _policy = policy,
        _defaultHeaders = Map.unmodifiable(defaultHeaders),
        _audioOnly = policy.audioOnly;

  /// Creates and configures a [MediaKitVideoEngine]. Must be called after Flutter
  /// bindings are initialized. Disposes the underlying [Player] if setup fails.
  static Future<MediaKitVideoEngine> create({
    DecoderPolicyConfig? policy,
    Map<String, String> defaultHeaders = const {},
    @visibleForTesting FutureOr<Player> Function()? createPlayer,
  }) async {
    final resolved = policy ??
        DecoderPolicyConfig(
          platform: decoderPlatformOf(defaultTargetPlatform),
        );

    MediaKit.ensureInitialized();
    final player = await (createPlayer?.call() ??
        Player(configuration: const PlayerConfiguration(title: 'PrismLive')));
    try {
      final native = player.platform;
      if (native is NativePlayer) {
        await native.waitForPlayerInitialization;
        final initialProps = resolved.buildMpvProperties();
        await Future.wait([
          for (final entry in initialProps.entries)
            native.setPropertyAsync(entry.key, entry.value),
        ]);
      }

      final macos = resolved.platform == DecoderPlatform.macos;
      final hwdec = resolved.hwdecFor(software: false);
      final controller = VideoController(
        player,
        configuration: VideoControllerConfiguration(
          vo: resolved.voFor(software: false),
          hwdec: hwdec,
          enableHardwareAcceleration: !macos && hwdec != 'no',
          androidAttachSurfaceAfterVideoParameters:
              resolved.androidCompatMode ? null : false,
        ),
      );

      return MediaKitVideoEngine._(
        player: player,
        controller: controller,
        policy: resolved,
        defaultHeaders: defaultHeaders,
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
  }) =>
      create(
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

  DecoderPolicyConfig _policy;
  double _volume01 = 1.0;
  bool _muted = false;
  bool _audioOnly;
  bool _disposed = false;

  DecoderPolicyConfig get policy => _policy;
  bool get isAudioOnly => _audioOnly;

  bool get _isAndroid => _policy.platform == DecoderPlatform.android;

  Future<void> _setProp(String key, String value) async {
    if (_disposed || _appliedProps[key] == value) return;
    final native = player.platform;
    if (native is NativePlayer) {
      await native.setPropertyAsync(key, value);
      _appliedProps[key] = value;
    }
  }

  @override
  Future<void> open(String loopbackStreamUrl) async {
    if (_disposed) return;
    final uri = Uri.tryParse(loopbackStreamUrl);
    if (uri != null &&
        (uri.host == '127.0.0.1' || uri.host == 'localhost' || uri.host == '::1')) {
      await _setProp('http-proxy', '');
    }
    await player.open(
      Media(loopbackStreamUrl, httpHeaders: _defaultHeaders),
    );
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
    final hwdec = _policy.hwdecFor(software: software);
    final vo = _policy.voFor(software: software);
    await _setProp('hwdec', hwdec);
    if (vo != null) {
      await _setProp('vo', vo);
    }
  }

  @override
  Future<void> dispose() async {
    if (_disposed) return;
    _disposed = true;
    await player.dispose();
  }

  @override
  Widget buildVideoView(
    BuildContext context, {
    required LiveCardItem item,
    required String activeLineLabel,
  }) {
    // Keep VideoController texture uploads decoupled from Flutter raster ticks
    // so <60fps streams never stall 120Hz UI/danmaku overlays (Linux media_kit #1439).
    return ColoredBox(
      color: Colors.black,
      child: Center(
        child: Video(
          controller: controller,
          controls: NoVideoControls,
          fill: Colors.black,
          fit: BoxFit.contain,
        ),
      ),
    );
  }
}
