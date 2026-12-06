import 'dart:io' show GZipCodec;
import 'dart:typed_data';

/// Maximum inflated payload accepted from a gzip-compressed danmaku frame (16 MiB).
const int defaultMaxGzipBytes = 16 * 1024 * 1024;

/// Decodes gzip [input] up to [maxBytes] inflated bytes.
///
/// Throws a [FormatException] when the decompressed stream exceeds [maxBytes]
/// or when [input] is corrupt, preventing OOM from gzip bombs.
Uint8List boundedGzipDecode(List<int> input, {int maxBytes = defaultMaxGzipBytes}) {
  final sink = _BoundedGzipSink(maxBytes);
  try {
    GZipCodec().decoder.startChunkedConversion(sink)
      ..add(input)
      ..close();
  } on FormatException {
    rethrow;
  } on Object catch (error) {
    throw FormatException('Gzip decode failed: $error');
  }
  return sink.bytes.takeBytes();
}

final class _BoundedGzipSink implements Sink<List<int>> {
  new(this.maxBytes);

  final int maxBytes;
  final BytesBuilder bytes = BytesBuilder(copy: false);

  @override
  void add(List<int> data) {
    if (bytes.length + data.length > maxBytes) {
      throw FormatException('Gzip payload exceeded $maxBytes bytes');
    }
    bytes.add(data);
  }

  @override
  void close() {}
}
