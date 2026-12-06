import 'dart:async';
import 'dart:typed_data';

import 'package:live_media/live_media.dart';
import 'package:meta/meta.dart';

/// What the session hands the engine for one open (3.x passed the URL,
/// headers and a private-input flag through separate adapter calls).
@immutable
final class EngineMedia {
  /// Creates the media.
  const new({
    required this.uri,
    this.headers = const {},
    this.proxyUrl = '',
    this.decoder = DecoderMode.hardware,
    this.audioOnly = false,
    this.onDemand = false,
    this.start,
    this.audio,
    this.volumeGainDb,
  });

  /// The media of [input] with the session's decoder and audio mode, and
  /// the external [audio] of a split stream.
  factory of(
    MediaInput input, {
    DecoderMode decoder = DecoderMode.hardware,
    bool audioOnly = false,
    ExternalAudio? audio,
    int? volumeGainDb,
  }) => EngineMedia(
    uri: input.uri,
    headers: input.headers,
    proxyUrl: input.proxyUrl,
    decoder: decoder,
    audioOnly: audioOnly,
    onDemand: input.onDemand,
    start: input.start,
    audio: audio,
    volumeGainDb: volumeGainDb,
  );

  /// The URL to open (a loopback URL for relayed inputs).
  final Uri uri;

  /// Request headers (User-Agent, Referer, Cookie).
  final Map<String, String> headers;

  /// mpv's `http-proxy` ('' for none; always '' for a loopback input).
  final String proxyUrl;

  /// Hardware or software decoding for this open.
  final DecoderMode decoder;

  /// Open without video output (the room's audio-only mode).
  final bool audioOnly;

  /// A recording: its end is normal and it seeks.
  final bool onDemand;

  /// Where to start an on-demand input.
  final Duration? start;

  /// The audio of a split stream (DASH video on demand, A17.6), played
  /// alongside [uri]; null when [uri] carries its own sound (live rooms).
  final ExternalAudio? audio;

  /// Per-room gain; null restores the engine's configured global default.
  final int? volumeGainDb;

  @override
  String toString() => 'EngineMedia(${uri.scheme}://${uri.host}, ${decoder.name}${audioOnly ? ', audio only' : ''})';
}

/// An external audio track: a DASH audio rendition played alongside the
/// video file (mpv `audio-files`, A17.6). It is fetched with the media's
/// headers and proxy, which the CDNs of split streams share with the video.
@immutable
final class ExternalAudio {
  /// Creates the track.
  const new(this.uri);

  /// The audio file.
  final Uri uri;

  @override
  bool operator ==(Object other) => other is ExternalAudio && other.uri == uri;

  @override
  int get hashCode => uri.hashCode;

  @override
  String toString() => 'ExternalAudio(${uri.host})';
}

/// The external audio for a [source] of the plan (the audio rendition on
/// the same CDN as the video line); null for none.
typedef ExternalAudioFor = ExternalAudio? Function(PlaybackSource source);

/// An engine that supports live signed-gain updates without reopening media.
abstract interface class VolumeGainControl {
  /// Applies a room's gain or restores the configured default.
  Future<void> setVolumeGainDb(int? decibels);
}

/// An engine that supports dynamic audio loudness normalization (loudnorm).
abstract interface class AudioLoudnormControl {
  /// Sets dynamic audio loudness normalization.
  Future<void> setAudioLoudnorm({required bool enabled, int target = -16});
}

/// An engine that supports dynamic video enhancements (sharpening, smooth motion and picture color tuning).
abstract interface class VideoEnhancementControl {
  /// Sets video sharpening (0.0 = off, 0.1..1.0) and display-resampled smooth motion.
  Future<void> setVideoEnhancements({double sharpen = 0.0, bool smoothMotion = false});

  /// Sets video picture color properties (brightness, contrast, saturation, gamma, each -50..+50).
  Future<void> setPictureColor({int brightness = 0, int contrast = 0, int saturation = 0, int gamma = 0});
}

/// An engine that supports 10-band audio equalizer and channel mode control.
abstract interface class AudioEqualizerControl {
  /// Sets 10-band equalizer gains in dB (-12 to +12).
  /// Frequencies: [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000] Hz.
  Future<void> setAudioEqualizer(Map<String, double> bandGains);

  /// Sets audio channel mode ('stereo', 'left_to_both', 'right_to_both', 'mono').
  Future<void> setAudioChannelMode(String mode);
}

/// An engine that supports dynamic live buffer profile adjustments.
abstract interface class LiveBufferControl {
  /// Sets the live buffer profile ('ultra_low', 'balanced', 'anti_stall').
  Future<void> setLiveBufferProfile(String profile);
}

/// An engine that reports playback progress ([EnginePosition] or
/// [EngineVideoSize]) after opening, allowing the session to detect an
/// initial black-screen stall when [PlayerEngine.reportsFrames] is false.
abstract interface class StartupProgressReporting {
  /// Whether the engine emits [EnginePosition] and/or [EngineVideoSize]
  /// once decoding produces output.
  bool get reportsStartupProgress;
}

/// One event of the engine, in arrival order.
@immutable
sealed class EngineEvent {
  const new();
}

/// The engine started or stopped advancing playback.
final class EnginePlaying extends EngineEvent {
  /// Creates the event.
  const new({required this.playing});

  /// Whether it plays.
  final bool playing;

  @override
  String toString() => 'EnginePlaying($playing)';
}

/// The engine waits for data (or stopped waiting).
final class EngineBuffering extends EngineEvent {
  /// Creates the event.
  const new({required this.buffering});

  /// Whether it waits.
  final bool buffering;

  @override
  String toString() => 'EngineBuffering($buffering)';
}

/// The source ended (mpv end-of-file).
final class EngineCompleted extends EngineEvent {
  /// Creates the event.
  const new();

  @override
  String toString() => 'EngineCompleted()';
}

/// The displayed video size changed (rotation applied).
final class EngineVideoSize extends EngineEvent {
  /// Creates the event.
  const new(this.width, this.height);

  /// Display width in pixels.
  final int width;

  /// Display height in pixels.
  final int height;

  @override
  String toString() => 'EngineVideoSize($width x $height)';
}

/// The frame rate of the video (mpv's `container-fps`, else a settled
/// `estimated-vf-fps`; U.2i matches the display's refresh rate to it).
final class EngineFrameRate extends EngineEvent {
  /// Creates the event.
  const new(this.fps);

  /// Frames a second.
  final double fps;

  @override
  String toString() => 'EngineFrameRate($fps)';
}

/// The playback position of an on-demand source.
final class EnginePosition extends EngineEvent {
  /// Creates the event.
  const new(this.position);

  /// The position.
  final Duration position;
}

/// The duration of an on-demand source.
final class EngineDuration extends EngineEvent {
  /// Creates the event.
  const new(this.duration);

  /// The duration.
  final Duration duration;
}

/// A presented video frame (Windows: the fork's `frameRevision`). Only a
/// heartbeat: it says nothing about the frame rate.
final class EngineFrame extends EngineEvent {
  /// Creates the event.
  const new();
}

/// A confirmed failure of the current source (the engine already gave
/// recoverable diagnostics their grace window).
final class EngineError extends EngineEvent {
  /// Creates the event.
  const new(this.error);

  /// The failure.
  final PlayerException error;

  @override
  String toString() => 'EngineError($error)';
}

/// The engine contract the session drives (3.x's `UnifiedPlayer`, reduced to
/// what the one mpv engine needs). Implementations: `MpvEngine`, and fakes in
/// tests.
abstract interface class PlayerEngine {
  /// Events of every source, in arrival order.
  Stream<EngineEvent> get events;

  /// Whether [EngineFrame]s are reported, so a frame watchdog applies.
  bool get reportsFrames;

  /// Opens [media] and starts playing. Throws when the open fails.
  Future<void> open(EngineMedia media);

  /// Resumes playback.
  Future<void> play();

  /// Pauses playback.
  Future<void> pause();

  /// Unloads the media but keeps the engine.
  Future<void> stop();

  /// Seeks an on-demand source.
  Future<void> seek(Duration position);

  /// Sets the volume, 0 to 1.
  Future<void> setVolume(double volume);

  /// Turns video output off or on without reopening the source.
  Future<void> setAudioOnly({required bool enabled});

  /// Releases the engine.
  Future<void> dispose();
}

/// An engine that can play an on-demand source faster or slower (V01.8:
/// recordings). Not every engine can; the session asks with `is`.
abstract interface class PlaybackRate {
  /// Sets the speed, 1 = normal.
  Future<void> setRate(double rate);
}

/// An engine that supports capturing a video frame / screenshot.
abstract interface class FrameCaptureControl {
  /// Captures the current video frame as image bytes (e.g. JPEG), or null if not available.
  Future<Uint8List?> captureFrame({String format = 'image/jpeg'});
}

/// Creates an engine on first need.
typedef EngineFactory = Future<PlayerEngine> Function();
