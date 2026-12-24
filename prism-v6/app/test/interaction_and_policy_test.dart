import 'package:flutter_test/flutter_test.dart';
import 'package:prism_live_app/models/prism_models.dart';
import 'package:prism_live_app/state/multiview_controller.dart';
import 'package:prism_live_app/state/player_interaction_controller.dart';
import 'package:prism_live_app/widgets/danmaku_canvas_overlay.dart';

void main() {
  test(
    'PlayerInteractionController blocks gestures while locked and emits HUD feedback',
    () {
      final ctrl = PlayerInteractionController(
        autoHideDuration: const Duration(milliseconds: 50),
        autoHideOnStart: false,
      );
      expect(ctrl.overlayState, PlayerOverlayState.visible);

      ctrl.dispatch(PlayerAction.adjustVolume, delta: -0.3);
      expect(ctrl.gestureFeedback?.kind, GestureFeedbackKind.volume);
      expect(ctrl.volume, closeTo(0.5, 0.001));

      ctrl.dispatch(PlayerAction.toggleLock);
      expect(ctrl.overlayState, PlayerOverlayState.locked);

      final lockedVol = ctrl.volume;
      ctrl.dispatch(PlayerAction.adjustVolume, delta: -0.5);
      ctrl.dispatch(PlayerAction.doubleTapCanvas);
      ctrl.dispatch(PlayerAction.toggleRecording);
      expect(ctrl.volume, lockedVol);
      expect(ctrl.isPlaying, isTrue);
      expect(ctrl.isRecording, isFalse);

      ctrl.dispatch(PlayerAction.toggleLock);
      expect(ctrl.overlayState, PlayerOverlayState.visible);

      // Double-tap pauses cleanly and shows toast feedback
      ctrl.dispatch(PlayerAction.doubleTapCanvas);
      expect(ctrl.isPlaying, isFalse);
      expect(ctrl.gestureFeedback?.label, '已暂停');

      // Pointer hover reveals hidden HUD
      ctrl.dispatch(PlayerAction.tapCanvas);
      expect(ctrl.overlayState, PlayerOverlayState.hidden);
      ctrl.dispatch(PlayerAction.pointerHover);
      expect(ctrl.overlayState, PlayerOverlayState.visible);

      ctrl.dispose();
    },
  );

  test(
    'PlayerInteractionController manages recording format, split, and timer',
    () {
      final ctrl = PlayerInteractionController(autoHideOnStart: false);
      expect(ctrl.isRecording, isFalse);
      expect(ctrl.recordingFormat, RecordingFormat.flv);
      expect(ctrl.recordingSplitMinutes, 60);

      ctrl.configureRecording(format: RecordingFormat.fmp4, splitMinutes: 30);
      expect(ctrl.recordingFormat, RecordingFormat.fmp4);
      expect(ctrl.recordingSplitMinutes, 30);

      ctrl.dispatch(PlayerAction.toggleRecording);
      expect(ctrl.isRecording, isTrue);
      expect(ctrl.formattedRecordingElapsed, '00:00');
      expect(ctrl.gestureFeedback?.label, contains('fMP4'));

      ctrl.dispatch(PlayerAction.toggleRecording);
      expect(ctrl.isRecording, isFalse);
      expect(ctrl.gestureFeedback?.label, contains('已封装录制'));

      ctrl.dispose();
    },
  );

  test('PlayerInteractionController auto-hides HUD on start', () async {
    final ctrl = PlayerInteractionController(
      autoHideDuration: const Duration(milliseconds: 25),
      autoHideOnStart: true,
    );
    expect(ctrl.overlayState, PlayerOverlayState.visible);
    await Future<void>.delayed(const Duration(milliseconds: 60));
    expect(ctrl.overlayState, PlayerOverlayState.hidden);
    ctrl.dispose();
  });

  test(
    'MultiViewController enforces exclusive audio focus, dedup, and max-4 cap',
    () {
      LiveCardItem mkRoom(String id) => LiveCardItem(
        platformId: 'bilibili',
        roomId: id,
        title: 'Room $id',
        creatorName: 'Host $id',
        domain: ContentDomainKind.musicPerformance,
        aspect: AspectProfile.landscape16x9,
      );

      final mv = MultiViewController(initialSlots: [mkRoom('1'), mkRoom('2')]);
      expect(mv.slots.length, 2);
      expect(mv.isSlotAudioActive(0), isTrue);
      expect(mv.isSlotAudioActive(1), isFalse);

      // Duplicate room is rejected
      expect(mv.addSlot(mkRoom('1')), isFalse);

      // Switch audio focus exclusively to slot 1
      mv.selectAudioFocus(1);
      expect(mv.isSlotAudioActive(0), isFalse);
      expect(mv.isSlotAudioActive(1), isTrue);

      // Add up to 4 slots, 5th is rejected
      expect(mv.addSlot(mkRoom('3')), isTrue);
      expect(mv.layout, MultiViewLayout.quad);
      expect(mv.addSlot(mkRoom('4')), isTrue);
      expect(mv.addSlot(mkRoom('5')), isFalse);
      expect(mv.slots.length, 4);

      // Promote slot 2 to primary makes it index 0 with audio focus
      mv.promoteToPrimary(2);
      expect(mv.slots.first.roomId, '3');
      expect(mv.activeAudioIndex, 0);

      // Removing active slot clamps audio index safely
      mv.selectAudioFocus(3);
      mv.removeSlot(3);
      expect(mv.activeAudioIndex, 2);

      mv.dispose();
    },
  );

  test('ContentFilterPolicy enforces NSFW opt-in and TV safe lock', () {
    const defaultPolicy = ContentFilterPolicy();
    expect(defaultPolicy.allows(ContentRating.nsfw, isTvMode: false), isFalse);

    final optIn = defaultPolicy.copyWith(allowNsfw: true, tvSafeLock: true);
    expect(optIn.allows(ContentRating.nsfw, isTvMode: false), isTrue);
    expect(optIn.allows(ContentRating.nsfw, isTvMode: true), isFalse);
  });

  test('DanmakuTrackScheduler prevents overlap and sweeps off-screen items', () {
    final scheduler = DanmakuTrackScheduler(maxActive: 10, minGapPx: 24);
    final t0 = scheduler.allocateTrack(
      viewportWidth: 800,
      trackCount: 3,
      itemWidth: 160,
      speedPxPerSec: 120,
      isPriority: false,
    );
    expect(t0, 0);
    scheduler.active.add(
      ActiveDanmaku(
        item: const DanmakuItem(id: 1, text: 'hello'),
        trackIndex: 0,
        x: 780,
        speedPxPerSec: 120,
        width: 160,
        height: 22,
      ),
    );

    // Track 0 is occupied at right edge; next bullet must spill cleanly onto track 1
    final t1 = scheduler.allocateTrack(
      viewportWidth: 800,
      trackCount: 3,
      itemWidth: 120,
      speedPxPerSec: 120,
      isPriority: false,
    );
    expect(t1, 1);

    // Advance enough frames for bullet 0 to exit left edge
    for (var i = 0; i < 100; i++) {
      scheduler.step(0.1);
    }
    expect(scheduler.active, isEmpty);
  });
}
