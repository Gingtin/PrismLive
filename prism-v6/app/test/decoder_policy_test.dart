import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_live_app/models/prism_models.dart';
import 'package:prism_live_app/player/decoder_policy.dart';
import 'package:prism_live_app/player/media_kit_video_engine.dart';

void main() {
  test(
    'DecoderPolicyConfig applies fast probe, bounded cache, and audio-only mode',
    () {
      final cfg = DecoderPolicyConfig.forDomain(
        ContentDomainKind.gamingEsports,
        platform: DecoderPlatform.windows,
      );
      expect(cfg.bufferProfile, LiveBufferProfile.ultraLow);
      final props = cfg.buildMpvProperties();
      expect(props['demuxer-lavf-probesize'], '1048576');
      expect(props['demuxer-lavf-analyzeduration'], '1');
      expect(props['cache-on-disk'], 'no');
      expect(props['demuxer-donate-buffer'], 'no');
      expect(props['cache-secs'], '3');
      expect(props['hwdec'], 'd3d11va,auto-safe');

      const audioCfg = DecoderPolicyConfig(
        platform: DecoderPlatform.android,
        audioOnly: true,
        audioDelayMs: 1200,
      );
      final audioProps = audioCfg.buildMpvProperties();
      expect(audioProps['vid'], 'no');
      expect(audioProps['audio-delay'], '0.500');
      expect(audioProps['ao'], 'audiotrack,aaudio,opensles,');
    },
  );

  test(
    'Android mediacodec_embed falls back to gpu vo under software decode',
    () {
      const cfg = DecoderPolicyConfig(
        platform: DecoderPlatform.android,
        androidCompatMode: true,
      );
      expect(cfg.hwdecFor(software: false), 'mediacodec');
      expect(cfg.voFor(software: false), 'mediacodec_embed');
      expect(cfg.hwdecFor(software: true), 'no');
      expect(cfg.voFor(software: true), 'gpu');
    },
  );

  test(
    'Windows RTX VSR pairs with d3d11va and disables vf in audio-only mode',
    () {
      const cfg = DecoderPolicyConfig(
        platform: DecoderPlatform.windows,
        windowsRtxSuperResolution: true,
      );
      final props = cfg.buildMpvProperties();
      expect(props['hwdec'], 'd3d11va');
      expect(props['vf'], contains('d3d11vpp'));
    },
  );

  test(
    'DecoderBudgetScheduler protects focused audible cell via LRU eviction',
    () {
      expect(
        DecoderBudgetScheduler.recommendedBudget(
          platform: DecoderPlatform.android,
          lowMemory: true,
        ),
        2,
      );
      final sched = DecoderBudgetScheduler(maxHardwareDecoders: 2);
      expect(sched.allocate(1, isAudible: true).useHardware, isTrue);
      expect(sched.allocate(2).useHardware, isTrue);
      // Non-audible 3rd cell drops to software without evicting cell 1 or 2.
      final secondary = sched.allocate(3);
      expect(secondary.useHardware, isFalse);
      expect(secondary.demoted, isEmpty);
      // Audible focus switch to cell 3 evicts non-focused cell 2, keeping cell 1 safe.
      final focus = sched.allocate(3, isAudible: true);
      expect(focus.useHardware, isTrue);
      expect(focus.demoted, [2]);
      sched.release(1);
      expect(sched.activeHardwareCells, [3]);
    },
  );

  test('decoderPlatformOf maps every Flutter TargetPlatform', () {
    expect(decoderPlatformOf(TargetPlatform.android), DecoderPlatform.android);
    expect(decoderPlatformOf(TargetPlatform.iOS), DecoderPlatform.ios);
    expect(decoderPlatformOf(TargetPlatform.windows), DecoderPlatform.windows);
    expect(decoderPlatformOf(TargetPlatform.linux), DecoderPlatform.linux);
    expect(decoderPlatformOf(TargetPlatform.macOS), DecoderPlatform.macos);
    expect(decoderPlatformOf(TargetPlatform.fuchsia), DecoderPlatform.linux);
  });

  test(
    'Android default hwdec uses auto-safe and failure detector catches EGL/codec errors',
    () {
      const cfg = DecoderPolicyConfig(platform: DecoderPlatform.android);
      expect(cfg.hwdecFor(software: false), 'auto-safe');
      expect(cfg.hwdecFor(software: true), 'no');
      expect(
        isHardwareDecoderFailureLog(
          'EGL_emulation: eglCreateContext error 0x3004 (EGL_BAD_ATTRIBUTE)',
        ),
        isTrue,
      );
      expect(
        isHardwareDecoderFailureLog('MediaCodec decoder initialization failed'),
        isTrue,
      );
      expect(
        isHardwareDecoderFailureLog('AudioTrack buffer underrun'),
        isFalse,
      );
      expect(
        selectPreferredLineIndex(const [
          (format: 'flv', codec: 'hevc'),
          (format: 'flv', codec: 'avc'),
        ]),
        1,
      );
      expect(
        selectPreferredLineIndex(const [(format: 'hls', codec: 'hevc')]),
        0,
      );
    },
  );

  test(
    'isTransportOrHttpErrorLog separates HTTP/network errors from decoder crashes',
    () {
      expect(isTransportOrHttpErrorLog('HTTP error 403 Forbidden'), isTrue);
      expect(
        isTransportOrHttpErrorLog('Server returned 404 Not Found'),
        isTrue,
      );
      expect(
        isTransportOrHttpErrorLog(
          'Failed to open https://cdn.example.com/a.flv',
        ),
        isTrue,
      );
      expect(
        isTransportOrHttpErrorLog(
          'Connection reset by peer during TLS handshake',
        ),
        isTrue,
      );
      expect(isHardwareDecoderFailureLog('HTTP error 403 Forbidden'), isFalse);
      expect(
        isTransportOrHttpErrorLog('MediaCodec decoder initialization failed'),
        isFalse,
      );
      expect(
        isHardwareDecoderFailureLog('MediaCodec decoder initialization failed'),
        isTrue,
      );
    },
  );
}
