import 'dart:async';

import 'package:audio_session/audio_session.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:live_player/live_player.dart';
import 'package:pure_live/features/multiview/logic/multiview_audio_focus.dart';
import 'package:pure_live/features/multiview/logic/multiview_controller.dart';
import 'package:pure_live/shared/audio/audio_focus.dart';

import 'multiview_support.dart';

final class _FakePort implements AudioFocusPort, AudioMixingPort {
  final interruptionEvents = StreamController<AudioInterruptionEvent>.broadcast(sync: true);
  final noisyEvents = StreamController<void>.broadcast(sync: true);
  final activations = <bool>[];
  final policies = <bool>[];

  @override
  Future<void> configureMixing({required bool enabled}) async => policies.add(enabled);

  @override
  Future<bool> activate({required bool active}) async {
    activations.add(active);
    return true;
  }

  @override
  Stream<AudioInterruptionEvent> get interruptions => interruptionEvents.stream;

  @override
  Stream<void> get becomingNoisy => noisyEvents.stream;

  void begin(AudioInterruptionType type) => interruptionEvents.add(AudioInterruptionEvent(true, type));

  void end(AudioInterruptionType type) => interruptionEvents.add(AudioInterruptionEvent(false, type));
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  late MultiviewController controller;
  late _FakePort port;
  late MultiviewAudioFocus focus;
  var mayPlay = true;

  Future<void> settle() => pumpEventQueue();

  setUp(() async {
    final store = await memoryStore();
    addTearDown(store.close);
    controller = multiviewController(store, RoomsSite(), mobile: true);
    port = _FakePort();
    mayPlay = true;
    focus = MultiviewAudioFocus(controller: controller, port: port, mayPlayNow: () => mayPlay)..start();
    await controller.start();
    await controller.assign(0, pickRoom('1'));
    await controller.assign(1, pickRoom('2'));
    await controller.setAudioFocus(0);
    await controller.setVolume(0, 0.8);
    await settle();
  });

  tearDown(() async {
    await focus.dispose();
    controller.dispose();
  });

  test('acquires audio focus on active playback and releases on dispose', () async {
    expect(port.activations, [true]);
    await focus.dispose();
    expect(port.activations, [true, false]);
  });

  test('becomingNoisy permanently pauses all active cells without auto-resuming', () async {
    expect(controller.cells[0].session!.state.status, PlaybackStatus.playing);
    expect(controller.cells[1].session!.state.status, PlaybackStatus.playing);

    port.noisyEvents.add(null);
    await settle();
    expect(controller.cells[0].session!.state.status, PlaybackStatus.paused);
    expect(controller.cells[1].session!.state.status, PlaybackStatus.paused);

    // A later interruption end does not resume what noisy paused.
    port.end(AudioInterruptionType.pause);
    await settle();
    expect(controller.cells[0].session!.state.status, PlaybackStatus.paused);
  });

  test(
    'transient interruption pauses cells and defers resume until foreground when background play is disallowed',
    () async {
      mayPlay = false;
      port.begin(AudioInterruptionType.pause);
      await settle();
      expect(controller.cells[0].session!.state.status, PlaybackStatus.paused);
      expect(controller.cells[1].session!.state.status, PlaybackStatus.paused);

      port.end(AudioInterruptionType.pause);
      await settle();
      expect(controller.cells[0].session!.state.status, PlaybackStatus.paused);

      mayPlay = true;
      focus.onAppResumed();
      await settle();
      expect(controller.cells[0].session!.state.status, PlaybackStatus.playing);
      expect(controller.cells[1].session!.state.status, PlaybackStatus.playing);
    },
  );

  test('duck lowers audible cell volume and restores cleanly without mutating user volume', () async {
    expect(controller.cells[0].playback.volume, closeTo(0.8, 1e-6));
    port.begin(AudioInterruptionType.duck);
    await settle();
    expect(controller.cells[0].playback.volume, closeTo(0.16, 1e-6));
    expect(controller.cells[0].volume, closeTo(0.8, 1e-6));

    port.end(AudioInterruptionType.duck);
    await settle();
    expect(controller.cells[0].playback.volume, closeTo(0.8, 1e-6));
  });

  test('permanent focus loss honors mixWithOthers policy', () async {
    focus.setMixing(enabled: true);
    await settle();
    expect(port.policies.last, isTrue);

    port.begin(AudioInterruptionType.unknown);
    await settle();
    expect(controller.cells[0].session!.state.status, PlaybackStatus.playing);

    focus.setMixing(enabled: false);
    await settle();
    port.begin(AudioInterruptionType.unknown);
    await settle();
    expect(controller.cells[0].session!.state.status, PlaybackStatus.paused);
    expect(controller.cells[1].session!.state.status, PlaybackStatus.paused);
  });
}
