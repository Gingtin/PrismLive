import 'dart:io';
import 'dart:typed_data';

import 'package:live_danmaku/live_danmaku.dart';
import 'package:live_danmaku/src/codec/bounded_gzip.dart';
import 'package:live_danmaku/src/codec/protobuf.dart';
import 'package:test/test.dart';

void main() {
  group('P0-10 boundedGzipDecode', () {
    test('decodes valid gzip payload cleanly', () {
      final original = Uint8List.fromList(List.generate(512, (i) => i & 0xff));
      final compressed = gzip.encode(original);
      expect(boundedGzipDecode(compressed), original);
    });

    test('throws FormatException when decompressed output exceeds maxBytes', () {
      final big = Uint8List(4096);
      final compressed = gzip.encode(big);
      expect(() => boundedGzipDecode(compressed, maxBytes: 1024), throwsA(isA<FormatException>()));
    });

    test('throws FormatException on corrupt gzip stream', () {
      final corrupted = List<int>.from(gzip.encode(List<int>.filled(128, 65)));
      corrupted[10] ^= 0xff;
      corrupted[11] ^= 0xff;
      expect(() => boundedGzipDecode(corrupted), throwsA(isA<FormatException>()));
    });

    test('DouyinDanmakuProtocol.decode absorbs corrupt gzip payload without throwing', () {
      final corrupted = List<int>.from(gzip.encode(List<int>.filled(128, 65)));
      corrupted[10] ^= 0xff;
      corrupted[11] ^= 0xff;
      final frame =
          (ProtoWriter()
                ..string(6, 'gzip')
                ..bytes(8, corrupted))
              .toBytes();
      final decoded = DouyinDanmakuProtocol.decode(frame, roomId: '123');
      expect(decoded.messages, isEmpty);
      expect(decoded.errors, isNotEmpty);
    });
  });
}
