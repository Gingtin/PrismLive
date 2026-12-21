import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';

import '../models/prism_models.dart';

/// Platform-agnostic video playback engine contract.
///
/// Swap `StubPrismVideoEngine` with a `MediaKitVideoEngine` implementation
/// (using `media_kit` + `media_kit_video` + `media_kit_libs_video`) once the
/// native SDK is linked locally—without touching `PlayerScreen` or `MultiViewScreen`.
///
/// **Linux `<60fps` Render Contract (media_kit #1439)**:
/// Never synchronize Flutter raster ticks to video frame decode callbacks;
/// keep `VideoController` texture uploads decoupled so `<60fps` streams never
/// stall the 120Hz Impeller UI/danmaku thread.
abstract class PrismVideoEngine {
  Future<void> open(String loopbackStreamUrl);
  Future<void> setPlaying(bool playing);
  Future<void> setVolume(double volume01);
  Future<void> setMuted(bool muted);
  Future<void> dispose();

  /// Builds the hardware-accelerated video surface for the active stream.
  Widget buildVideoView(
    BuildContext context, {
    required LiveCardItem item,
    required String activeLineLabel,
  });
}

/// Default zero-dependency video surface used before native `media_kit`
/// binaries are linked. Preserves exact 9:16 / 16:9 framing and zero layout shift.
class StubPrismVideoEngine implements PrismVideoEngine {
  @override
  Future<void> open(String loopbackStreamUrl) async {}

  @override
  Future<void> setPlaying(bool playing) async {}

  @override
  Future<void> setVolume(double volume01) async {}

  @override
  Future<void> setMuted(bool muted) async {}

  @override
  Future<void> dispose() async {}

  @override
  Widget buildVideoView(
    BuildContext context, {
    required LiveCardItem item,
    required String activeLineLabel,
  }) {
    final isPortrait = item.aspect == AspectProfile.portrait9x16;
    return Center(
      child: AspectRatio(
        aspectRatio: isPortrait ? 9 / 16 : 16 / 9,
        child: DecoratedBox(
          decoration: const BoxDecoration(
            gradient: LinearGradient(
              begin: Alignment.topLeft,
              end: Alignment.bottomRight,
              colors: [Color(0xFF0F1722), Color(0xFF1D2B3A)],
            ),
          ),
          child: Center(
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 24),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Icon(
                    isPortrait
                        ? CupertinoIcons.device_phone_portrait
                        : CupertinoIcons.play_rectangle_fill,
                    size: 52,
                    color: Colors.white.withValues(alpha: 0.72),
                  ),
                  const SizedBox(height: 12),
                  Text(
                    item.title,
                    textAlign: TextAlign.center,
                    style: const TextStyle(
                      color: Colors.white,
                      fontSize: 17,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  const SizedBox(height: 6),
                  Text(
                    '${item.creatorName} · $activeLineLabel',
                    textAlign: TextAlign.center,
                    style: TextStyle(
                      color: Colors.white.withValues(alpha: 0.65),
                      fontSize: 12,
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}
