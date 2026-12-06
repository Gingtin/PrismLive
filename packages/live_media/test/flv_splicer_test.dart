import 'dart:async';
import 'dart:collection';
import 'dart:typed_data';

import 'package:clock/clock.dart';
import 'package:fake_async/fake_async.dart';
import 'package:live_core/live_core.dart';
import 'package:live_media/live_media.dart';
import 'package:test/test.dart';

import 'support/synthetic_flv.dart';

/// A Douyu-like line: issued now, `expire=300`, refreshed 45 s early.
LivePlayLine _line(int serial, {Duration refreshIn = const Duration(seconds: 255)}) {
  final issued = clock.now();
  return LivePlayLine(
    'https://cdn.test/live/$serial.flv?expire=300',
    format: StreamFormat.flv,
    lineId: 'hw',
    lease: PlayLease(
      refreshAt: issued.add(refreshIn),
      expiresAt: issued.add(refreshIn + const Duration(seconds: 45)),
      cutsConnection: true,
    ),
  );
}

final class _Run {
  new(FakeCdn cdn, {LineRenewer? renew, Duration refreshIn = const Duration(seconds: 255)}) {
    splicer = FlvSplicer(
      line: _line(0, refreshIn: refreshIn),
      open: cdn.open,
      renew: renew ?? (current) async => _line(++renewals, refreshIn: refreshIn),
      emit: output.add,
      onEvent: events.add,
    );
    done = splicer.run().then((_) => finished = true);
  }

  late final FlvSplicer splicer;
  late final Future<void> done;
  final output = OutputCheck();
  final events = <SpliceEvent>[];
  int renewals = 0;
  bool finished = false;

  List<SpliceSwitched> get switches => events.whereType<SpliceSwitched>().toList();
}

// Ported from archive v4 (packages/live_media/test/flv_splicer_test.dart);
// 3.x's flv_splice_relay_test covered the same main path.
void main() {
  test('splices each renewal at the first undelivered keyframe: one timeline, no gap, no repeat', () {
    fakeAsync((async) {
      final cdn = FakeCdn(flv: const SyntheticFlv(), cutAfter: const Duration(seconds: 300));
      final run = _Run(cdn);
      async.elapse(const Duration(seconds: 700));
      unawaited(run.splicer.cancel());
      async.flushMicrotasks();

      expect(run.switches, hasLength(2));
      expect(run.switches.every((event) => !event.shifted && !event.oldEnded), isTrue);
      expect(cdn.connections, hasLength(3));
      final out = run.output;
      expect(out.videoMonotonic, isTrue);
      expect(out.audioMonotonic, isTrue);
      expect(out.repeatedVideo, 0);
      expect(out.maxVideoGap, 40, reason: 'one frame interval across both switches');
      expect(out.scripts, 1, reason: 'script tags are not repeated after a switch');
      expect(out.videoConfigs, 1, reason: 'an unchanged configuration is not re-sent');
      expect(run.splicer.line.url, contains('/live/2.flv'));
    });
  });

  test('renews at once when the old connection ends early, skipping at most one GOP', () {
    fakeAsync((async) {
      final cdn = FakeCdn(flv: const SyntheticFlv(), cutAfter: const Duration(seconds: 30));
      final run = _Run(cdn, refreshIn: const Duration(hours: 1));
      async.elapse(const Duration(seconds: 45));
      unawaited(run.splicer.cancel());
      async.flushMicrotasks();

      expect(run.switches.single.oldEnded, isTrue);
      expect(run.output.videoMonotonic, isTrue);
      expect(run.output.repeatedVideo, 0);
      expect(run.output.maxVideoGap, lessThanOrEqualTo(1000 + 40));
    });
  });

  test('keeps the old connection when a renewal fails and retries before the cut', () {
    fakeAsync((async) {
      final cdn = FakeCdn(flv: const SyntheticFlv(), cutAfter: const Duration(seconds: 300))..failing.add(1);
      final run = _Run(cdn);
      async.elapse(const Duration(seconds: 290));
      unawaited(run.splicer.cancel());
      async.flushMicrotasks();

      expect(run.events.whereType<SpliceRenewFailed>(), hasLength(1));
      expect(run.switches, hasLength(1));
      expect(run.output.maxVideoGap, 40);
    });
  });

  test('ends the output when no successor can be opened after the old connection ends', () {
    fakeAsync((async) {
      final cdn = FakeCdn(flv: const SyntheticFlv(), cutAfter: const Duration(seconds: 300));
      final run = _Run(cdn, renew: (current) async => throw const NetworkFailure('douyu', 'offline'));
      async.elapse(const Duration(seconds: 320));

      expect(run.finished, isTrue);
      expect(run.switches, isEmpty);
      expect(run.events.last, isA<SpliceEnded>());
    });
  });

  test('P0-5: rebases mid-stream broadcaster timestamp reset to 0 and keeps codec config monotonic', () async {
    const flvA = SyntheticFlv();
    const flvB = SyntheticFlv(videoConfigPayload: [4, 5, 6]);
    final source = _ScriptedFlvSource([
      FlvTag.fileHeader(),
      SyntheticFlv.script(0),
      flvA.videoConfig(0),
      SyntheticFlv.audioConfig(0),
      ...flvA.tags(0, 2000),
      // Broadcaster restarts encoder at ts = 0 with a new SPS/PPS config.
      flvB.videoConfig(0),
      SyntheticFlv.audioConfig(0),
      ...flvB.tags(0, 2000),
    ]);
    final out = OutputCheck();
    final splicer = FlvSplicer(
      line: const LivePlayLine('https://cdn.test/live/static.flv', format: StreamFormat.flv),
      open: (_) async => source,
      renew: (current) async => current,
      emit: out.add,
    );
    await splicer.run();

    expect(out.videoMonotonic, isTrue);
    expect(out.audioMonotonic, isTrue);
    expect(out.videoConfigs, 2, reason: 'new codec config after bitrate/encoder change must be emitted');
    expect(out.repeatedVideo, 0);
    expect(out.keyframes, 4);
    expect(out.maxVideoGap, lessThanOrEqualTo(80));
    expect(out.video.last, greaterThan(3900));
  });

  test('P0-5: rebases large forward timestamp jump smoothly without freezing', () async {
    const flv = SyntheticFlv();
    final source = _ScriptedFlvSource([
      FlvTag.fileHeader(),
      SyntheticFlv.script(0),
      flv.videoConfig(0),
      SyntheticFlv.audioConfig(0),
      ...flv.tags(0, 1000),
      ...flv.tags(3600000, 3601000),
    ]);
    final out = OutputCheck();
    final splicer = FlvSplicer(
      line: const LivePlayLine('https://cdn.test/live/jump.flv', format: StreamFormat.flv),
      open: (_) async => source,
      renew: (current) async => current,
      emit: out.add,
    );
    await splicer.run();

    expect(out.videoMonotonic, isTrue);
    expect(out.audioMonotonic, isTrue);
    expect(out.keyframes, 2);
    expect(out.maxVideoGap, lessThanOrEqualTo(80));
    expect(out.video.last, lessThan(2200));
  });

  test('P0-5: ignores a single stray backward tag without rebasing the timeline', () async {
    const flv = SyntheticFlv();
    final source = _ScriptedFlvSource([
      FlvTag.fileHeader(),
      SyntheticFlv.script(0),
      flv.videoConfig(10000),
      SyntheticFlv.audioConfig(10000),
      ...flv.tags(10000, 11000),
      SyntheticFlv.audio(0),
      ...flv.tags(11000, 12000),
    ]);
    final out = OutputCheck();
    final splicer = FlvSplicer(
      line: const LivePlayLine('https://cdn.test/live/stray.flv', format: StreamFormat.flv),
      open: (_) async => source,
      renew: (current) async => current,
      emit: out.add,
    );
    await splicer.run();

    expect(out.videoMonotonic, isTrue);
    expect(out.audioMonotonic, isTrue);
    expect(out.video.last, inInclusiveRange(11900, 12000));
  });

  test('P0-5: shifted handover anchors past audio when audio leads video before switch', () async {
    const flv = SyntheticFlv();
    final connections = <FlvPacketSource>[
      _ScriptedFlvSource([
        FlvTag.fileHeader(),
        SyntheticFlv.script(0),
        flv.videoConfig(100000),
        SyntheticFlv.audioConfig(100000),
        SyntheticFlv.video(100000, key: true),
        SyntheticFlv.audio(100500),
      ]),
      _ScriptedFlvSource([
        FlvTag.fileHeader(),
        SyntheticFlv.script(0),
        flv.videoConfig(10),
        SyntheticFlv.audioConfig(10),
        SyntheticFlv.video(10, key: true),
        SyntheticFlv.audio(20),
        SyntheticFlv.video(50, key: false),
      ]),
    ];
    var opened = 0;
    final out = OutputCheck();
    final events = <SpliceEvent>[];
    final splicer = FlvSplicer(
      line: const LivePlayLine('https://cdn.test/live/0.flv', format: StreamFormat.flv),
      open: (_) async => connections[opened++],
      renew: (_) async => const LivePlayLine('https://cdn.test/live/1.flv', format: StreamFormat.flv),
      emit: out.add,
      onEvent: events.add,
    );
    await splicer.run();

    final switched = events.whereType<SpliceSwitched>().single;
    expect(switched.shifted, isTrue);
    expect(switched.switchAt, 100540);
    expect(out.videoMonotonic, isTrue);
    expect(out.audioMonotonic, isTrue);
    expect(out.video, contains(100540));
    expect(out.audio, contains(100550));
  });
}

final class _ScriptedFlvSource implements FlvPacketSource {
  new(Iterable<Uint8List> packets) : _packets = ListQueue<Uint8List>.from(packets);

  final Queue<Uint8List> _packets;

  @override
  Future<Uint8List?> next() async => _packets.isEmpty ? null : _packets.removeFirst();

  @override
  Future<void> cancel() async => _packets.clear();
}
