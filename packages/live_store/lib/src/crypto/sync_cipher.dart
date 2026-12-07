import 'dart:convert';
import 'dart:isolate';
import 'dart:math' as math;
import 'dart:typed_data';

import 'package:crypto/crypto.dart';
import 'package:live_core/live_core.dart';

/// Key derivation algorithm identifier embedded in `PLSYNC2` packet headers.
enum SyncKdfAlgorithm {
  /// PBKDF2-HMAC-SHA256 (RFC 8018).
  pbkdf2Sha256(0x01),

  /// Argon2id (RFC 9106) provided via a registered native/FFI deriver.
  argon2id(0x02);

  const SyncKdfAlgorithm(this.id);

  /// Single-byte wire identifier stored in the authenticated `PLSYNC2` header.
  final int id;

  /// Resolves a wire byte back to [SyncKdfAlgorithm], or throws [FormatException].
  static SyncKdfAlgorithm fromId(int id) {
    for (final value in SyncKdfAlgorithm.values) {
      if (value.id == id) return value;
    }
    throw FormatException('Unsupported sync KDF algorithm id: $id');
  }
}

/// Parameters controlling key derivation for `PLSYNC2` encrypted sync packets.
final class SyncKdfConfig {
  /// Creates a PBKDF2-HMAC-SHA256 configuration.
  const SyncKdfConfig.pbkdf2({
    this.iterations = SyncCipher.defaultPbkdf2Iterations,
  })  : algorithm = SyncKdfAlgorithm.pbkdf2Sha256,
        memoryKiB = 0,
        parallelism = 0;

  /// Creates an Argon2id configuration (requires [SyncCipher.registerArgon2idDeriver]).
  const SyncKdfConfig.argon2id({
    this.memoryKiB = SyncCipher.defaultArgon2MemoryKiB,
    this.iterations = SyncCipher.defaultArgon2Iterations,
    this.parallelism = SyncCipher.defaultArgon2Parallelism,
  }) : algorithm = SyncKdfAlgorithm.argon2id;

  /// Selected key derivation algorithm.
  final SyncKdfAlgorithm algorithm;

  /// Iteration count (PBKDF2 rounds or Argon2id time cost).
  final int iterations;

  /// Memory cost in KiB (Argon2id only; `0` for PBKDF2).
  final int memoryKiB;

  /// Degree of parallelism (Argon2id only; `0` for PBKDF2).
  final int parallelism;
}

/// Pluggable Argon2id key derivation callback (for native Rust FFI integration).
typedef Argon2idKeyDeriver = Uint8List Function({
  required String passphrase,
  required Uint8List salt,
  required int memoryKiB,
  required int iterations,
  required int parallelism,
  required int keyLength,
});

/// Cryptographic services for Local-First sync and secure backups.
///
/// Implements:
/// - `PLSYNC2` envelope with authenticated KDF metadata (PBKDF2-HMAC-SHA256
///   high-iteration default or pluggable Argon2id) + AES-256-GCM.
/// - Legacy `PLSYNC1` decryption for seamless backward compatibility.
abstract final class SyncCipher {
  /// Legacy magic header identifier (`PLSYNC1`, 7 bytes).
  static final Uint8List magicHeader = Uint8List.fromList(utf8.encode('PLSYNC1'));

  /// Current magic header identifier (`PLSYNC2`, 7 bytes).
  static final Uint8List magicHeaderV2 = Uint8List.fromList(utf8.encode('PLSYNC2'));

  /// Default PBKDF2-HMAC-SHA256 iteration count for `PLSYNC2` packets.
  static const int defaultPbkdf2Iterations = 210000;

  /// Legacy PBKDF2 iteration count used by `PLSYNC1` packets.
  static const int legacyPbkdf2Iterations = 10000;

  /// Minimum accepted PBKDF2 iterations on unpack to block downgrade attacks.
  static const int minPbkdf2Iterations = 10000;

  /// Default Argon2id memory cost in KiB (64 MiB).
  static const int defaultArgon2MemoryKiB = 65536;

  /// Default Argon2id time cost (iterations).
  static const int defaultArgon2Iterations = 3;

  /// Default Argon2id parallelism factor.
  static const int defaultArgon2Parallelism = 1;

  /// Minimum accepted Argon2id memory cost in KiB (8 MiB).
  static const int minArgon2MemoryKiB = 8192;

  static const int _saltLength = 16;
  static const int _ivLength = 12;
  static const int _tagLength = 16;
  static const int _v2KdfParamsLength = 12;
  static const int _v2PrefixLength = 7 + 1 + _v2KdfParamsLength + _saltLength + _ivLength;

  static Argon2idKeyDeriver? _argon2idDeriver;

  /// Whether an Argon2id key deriver has been registered.
  static bool get hasArgon2idDeriver => _argon2idDeriver != null;

  /// Registers (or clears when `null`) a native/FFI Argon2id key deriver.
  static void registerArgon2idDeriver(Argon2idKeyDeriver? deriver) {
    _argon2idDeriver = deriver;
  }

  /// Derives a key from [passphrase] and [salt] using PBKDF2-HMAC-SHA256.
  static Uint8List deriveKey(
    String passphrase,
    List<int> salt, {
    int iterations = defaultPbkdf2Iterations,
    int keyLength = 32,
  }) {
    if (salt.length < 8) {
      throw ArgumentError.value(salt.length, 'salt', 'Salt must be at least 8 bytes');
    }
    if (iterations < 1) {
      throw ArgumentError.value(iterations, 'iterations', 'Iterations must be positive');
    }
    final passBytes = utf8.encode(passphrase);
    final hmac = Hmac(sha256, passBytes);
    final blocksNeeded = (keyLength + 31) ~/ 32;
    final derived = BytesBuilder();

    for (var blockIndex = 1; blockIndex <= blocksNeeded; blockIndex++) {
      // U1 = HMAC(pass, salt || INT_32_BE(blockIndex))
      final saltWithBlock = Uint8List(salt.length + 4)
        ..setRange(0, salt.length, salt);
      ByteData.sublistView(saltWithBlock, salt.length).setUint32(0, blockIndex);

      var u = Uint8List.fromList(hmac.convert(saltWithBlock).bytes);
      final xorSum = Uint8List.fromList(u);

      for (var iter = 1; iter < iterations; iter++) {
        u = Uint8List.fromList(hmac.convert(u).bytes);
        for (var i = 0; i < 32; i++) {
          xorSum[i] ^= u[i];
        }
      }
      derived.add(xorSum);
    }

    return Uint8List.sublistView(derived.takeBytes(), 0, keyLength);
  }

  /// Derives a 32-byte key according to [config].
  static Uint8List deriveKeyWithConfig(
    String passphrase,
    Uint8List salt,
    SyncKdfConfig config, {
    int keyLength = 32,
  }) {
    _validateKdfConfig(config);
    switch (config.algorithm) {
      case SyncKdfAlgorithm.pbkdf2Sha256:
        return deriveKey(
          passphrase,
          salt,
          iterations: config.iterations,
          keyLength: keyLength,
        );
      case SyncKdfAlgorithm.argon2id:
        final deriver = _argon2idDeriver;
        if (deriver == null) {
          throw StateError(
            'Argon2id key derivation requested, but no Argon2idKeyDeriver is registered.',
          );
        }
        final key = deriver(
          passphrase: passphrase,
          salt: salt,
          memoryKiB: config.memoryKiB,
          iterations: config.iterations,
          parallelism: config.parallelism,
          keyLength: keyLength,
        );
        if (key.length != keyLength) {
          throw StateError(
            'Argon2idKeyDeriver returned ${key.length} bytes; expected $keyLength.',
          );
        }
        return key;
    }
  }

  /// Encrypts [plaintext] using AES-256-GCM.
  ///
  /// Returns `[ciphertext (N bytes) | authentication tag (16 bytes)]`.
  static Uint8List encryptAesGcm(
    List<int> plaintext, {
    required List<int> key,
    required List<int> iv,
    List<int>? additionalData,
  }) {
    if (key.length != 32) {
      throw ArgumentError.value(key.length, 'key', 'AES-256-GCM requires a 32-byte key');
    }
    if (iv.length != _ivLength) {
      throw ArgumentError.value(iv.length, 'iv', 'Standard GCM requires a 12-byte (96-bit) IV');
    }

    final aad = additionalData != null ? Uint8List.fromList(additionalData) : Uint8List(0);
    final pData = Uint8List.fromList(plaintext);

    // Hash subkey H = AES_K(0^128)
    final h = AesCbc.encryptBlock(Uint8List(16), key: key);

    // Initial counter J0 = IV || 00000001
    final j0 = Uint8List(16)
      ..setRange(0, _ivLength, iv)
      ..[15] = 1;

    // GCTR encrypt plaintext starting at J0 + 1
    final ciphertext = _gctr(pData, key: key, initialCounter: _inc32(j0));

    // Calculate GHASH tag
    final s = _ghash(h, aad: aad, ciphertext: ciphertext);

    // T = MSB_128(S ^ GCTR(J0, 0^128)) = S ^ AES_K(J0)
    final tagMask = AesCbc.encryptBlock(j0, key: key);
    final tag = Uint8List(_tagLength);
    for (var i = 0; i < _tagLength; i++) {
      tag[i] = s[i] ^ tagMask[i];
    }

    return Uint8List(ciphertext.length + _tagLength)
      ..setRange(0, ciphertext.length, ciphertext)
      ..setRange(ciphertext.length, ciphertext.length + _tagLength, tag);
  }

  /// Decrypts [ciphertextAndTag] using AES-256-GCM.
  ///
  /// Expects `[ciphertext (N bytes) | authentication tag (16 bytes)]`.
  /// Throws [FormatException] if tag verification fails or length is invalid.
  static Uint8List decryptAesGcm(
    List<int> ciphertextAndTag, {
    required List<int> key,
    required List<int> iv,
    List<int>? additionalData,
  }) {
    if (key.length != 32) {
      throw ArgumentError.value(key.length, 'key', 'AES-256-GCM requires a 32-byte key');
    }
    if (iv.length != _ivLength) {
      throw ArgumentError.value(iv.length, 'iv', 'Standard GCM requires a 12-byte (96-bit) IV');
    }
    if (ciphertextAndTag.length < _tagLength) {
      throw const FormatException('Ciphertext is too short (must include 16-byte auth tag)');
    }

    final raw = Uint8List.fromList(ciphertextAndTag);
    final cipherLen = raw.length - _tagLength;
    final ciphertext = Uint8List.sublistView(raw, 0, cipherLen);
    final expectedTag = Uint8List.sublistView(raw, cipherLen, cipherLen + _tagLength);
    final aad = additionalData != null ? Uint8List.fromList(additionalData) : Uint8List(0);

    final h = AesCbc.encryptBlock(Uint8List(16), key: key);
    final j0 = Uint8List(16)
      ..setRange(0, _ivLength, iv)
      ..[15] = 1;

    final s = _ghash(h, aad: aad, ciphertext: ciphertext);
    final tagMask = AesCbc.encryptBlock(j0, key: key);
    final calculatedTag = Uint8List(_tagLength);
    var diff = 0;
    for (var i = 0; i < _tagLength; i++) {
      calculatedTag[i] = s[i] ^ tagMask[i];
      diff |= calculatedTag[i] ^ expectedTag[i];
    }

    if (diff != 0) {
      throw const FormatException(
        'AES-GCM authentication failed: data tampered or invalid passphrase',
      );
    }

    return _gctr(ciphertext, key: key, initialCounter: _inc32(j0));
  }

  /// Packs and encrypts a sync delta map into a `PLSYNC2` authenticated packet.
  ///
  /// Defaults to [SyncKdfConfig.argon2id] when an Argon2id deriver is registered,
  /// otherwise falls back to [SyncKdfConfig.pbkdf2] with [defaultPbkdf2Iterations].
  static Uint8List packEncryptedPayload(
    Map<String, Object?> delta,
    String passphrase, {
    SyncKdfConfig? kdfConfig,
  }) {
    final config = kdfConfig ??
        (hasArgon2idDeriver ? const SyncKdfConfig.argon2id() : const SyncKdfConfig.pbkdf2());
    _validateKdfConfig(config);

    final salt = _randomBytes(_saltLength);
    final iv = _randomBytes(_ivLength);
    final prefix = _encodeV2Prefix(config: config, salt: salt, iv: iv);
    final key = deriveKeyWithConfig(passphrase, salt, config);
    final jsonBytes = utf8.encode(jsonEncode(delta));
    final encrypted = encryptAesGcm(jsonBytes, key: key, iv: iv, additionalData: prefix);

    final builder = BytesBuilder()
      ..add(prefix)
      ..add(encrypted);
    return builder.takeBytes();
  }

  /// Asynchronous variant of [packEncryptedPayload] that offloads PBKDF2
  /// key derivation to a background isolate to avoid blocking UI frames.
  static Future<Uint8List> packEncryptedPayloadAsync(
    Map<String, Object?> delta,
    String passphrase, {
    SyncKdfConfig? kdfConfig,
  }) async {
    final config = kdfConfig ??
        (hasArgon2idDeriver ? const SyncKdfConfig.argon2id() : const SyncKdfConfig.pbkdf2());
    _validateKdfConfig(config);

    if (config.algorithm == SyncKdfAlgorithm.argon2id) {
      return packEncryptedPayload(delta, passphrase, kdfConfig: config);
    }

    final jsonBytes = utf8.encode(jsonEncode(delta));
    final salt = _randomBytes(_saltLength);
    final iv = _randomBytes(_ivLength);
    final prefix = _encodeV2Prefix(config: config, salt: salt, iv: iv);
    final iterations = config.iterations;

    return Isolate.run(() {
      final key = deriveKey(passphrase, salt, iterations: iterations);
      final encrypted = encryptAesGcm(jsonBytes, key: key, iv: iv, additionalData: prefix);
      final builder = BytesBuilder()
        ..add(prefix)
        ..add(encrypted);
      return builder.takeBytes();
    });
  }

  /// Packs a legacy `PLSYNC1` packet (for backward-compatibility testing only).
  static Uint8List packLegacyV1Payload(Map<String, Object?> delta, String passphrase) {
    final salt = _randomBytes(_saltLength);
    final iv = _randomBytes(_ivLength);
    final key = deriveKey(passphrase, salt, iterations: legacyPbkdf2Iterations);
    final jsonBytes = utf8.encode(jsonEncode(delta));
    final encrypted = encryptAesGcm(jsonBytes, key: key, iv: iv, additionalData: magicHeader);

    final builder = BytesBuilder()
      ..add(magicHeader)
      ..add(salt)
      ..add(iv)
      ..add(encrypted);
    return builder.takeBytes();
  }

  /// Unpacks and decrypts a `PLSYNC2` or legacy `PLSYNC1` sync packet.
  static Map<String, Object?> unpackEncryptedPayload(List<int> packetBytes, String passphrase) {
    final bytes = Uint8List.fromList(packetBytes);
    if (_matchesPrefix(bytes, magicHeaderV2)) {
      return _unpackV2(bytes, passphrase);
    }
    if (_matchesPrefix(bytes, magicHeader)) {
      return _unpackLegacyV1(bytes, passphrase);
    }
    throw const FormatException('Invalid sync packet header');
  }

  /// Asynchronous variant of [unpackEncryptedPayload] that offloads PBKDF2
  /// key derivation to a background isolate.
  static Future<Map<String, Object?>> unpackEncryptedPayloadAsync(
    List<int> packetBytes,
    String passphrase,
  ) async {
    final bytes = Uint8List.fromList(packetBytes);
    if (_matchesPrefix(bytes, magicHeaderV2)) {
      if (bytes.length < _v2PrefixLength + _tagLength) {
        throw const FormatException('Sync packet is truncated');
      }
      final algorithm = SyncKdfAlgorithm.fromId(bytes[magicHeaderV2.length]);
      if (algorithm == SyncKdfAlgorithm.argon2id) {
        return _unpackV2(bytes, passphrase);
      }
      return Isolate.run(() => _unpackV2(bytes, passphrase));
    }
    if (_matchesPrefix(bytes, magicHeader)) {
      return Isolate.run(() => _unpackLegacyV1(bytes, passphrase));
    }
    throw const FormatException('Invalid sync packet header');
  }

  static Map<String, Object?> _unpackV2(Uint8List bytes, String passphrase) {
    if (bytes.length < _v2PrefixLength + _tagLength) {
      throw const FormatException('Sync packet is truncated');
    }
    final prefix = Uint8List.sublistView(bytes, 0, _v2PrefixLength);
    final algorithm = SyncKdfAlgorithm.fromId(bytes[7]);
    final paramsView = ByteData.sublistView(bytes, 8, 8 + _v2KdfParamsLength);
    final p0 = paramsView.getUint32(0);
    final p1 = paramsView.getUint32(4);
    final p2 = paramsView.getUint32(8);

    final config = switch (algorithm) {
      SyncKdfAlgorithm.pbkdf2Sha256 => SyncKdfConfig.pbkdf2(iterations: p0),
      SyncKdfAlgorithm.argon2id => SyncKdfConfig.argon2id(
          memoryKiB: p0,
          iterations: p1,
          parallelism: p2,
        ),
    };
    _validateKdfConfig(config, asFormatError: true);

    final salt = Uint8List.sublistView(bytes, 20, 20 + _saltLength);
    final iv = Uint8List.sublistView(bytes, 36, 36 + _ivLength);
    final encryptedWithTag = Uint8List.sublistView(bytes, _v2PrefixLength);

    final key = deriveKeyWithConfig(passphrase, salt, config);
    final decryptedJsonBytes = decryptAesGcm(
      encryptedWithTag,
      key: key,
      iv: iv,
      additionalData: prefix,
    );
    return _decodeJsonMap(decryptedJsonBytes);
  }

  static Map<String, Object?> _unpackLegacyV1(Uint8List bytes, String passphrase) {
    if (bytes.length < magicHeader.length + _saltLength + _ivLength + _tagLength) {
      throw const FormatException('Sync packet is truncated');
    }
    var offset = magicHeader.length;
    final salt = Uint8List.sublistView(bytes, offset, offset + _saltLength);
    offset += _saltLength;
    final iv = Uint8List.sublistView(bytes, offset, offset + _ivLength);
    offset += _ivLength;
    final encryptedWithTag = Uint8List.sublistView(bytes, offset);

    final key = deriveKey(passphrase, salt, iterations: legacyPbkdf2Iterations);
    final decryptedJsonBytes = decryptAesGcm(
      encryptedWithTag,
      key: key,
      iv: iv,
      additionalData: magicHeader,
    );
    return _decodeJsonMap(decryptedJsonBytes);
  }

  static Map<String, Object?> _decodeJsonMap(Uint8List decryptedJsonBytes) {
    final jsonStr = utf8.decode(decryptedJsonBytes);
    final decoded = jsonDecode(jsonStr);
    if (decoded is! Map<String, Object?>) {
      throw const FormatException('Sync packet payload is not a JSON object');
    }
    return decoded;
  }

  static Uint8List _encodeV2Prefix({
    required SyncKdfConfig config,
    required Uint8List salt,
    required Uint8List iv,
  }) {
    final prefix = Uint8List(_v2PrefixLength)
      ..setRange(0, 7, magicHeaderV2)
      ..[7] = config.algorithm.id;

    final params = ByteData.sublistView(prefix, 8, 8 + _v2KdfParamsLength);
    switch (config.algorithm) {
      case SyncKdfAlgorithm.pbkdf2Sha256:
        params
          ..setUint32(0, config.iterations)
          ..setUint32(4, 0)
          ..setUint32(8, 0);
      case SyncKdfAlgorithm.argon2id:
        params
          ..setUint32(0, config.memoryKiB)
          ..setUint32(4, config.iterations)
          ..setUint32(8, config.parallelism);
    }

    prefix
      ..setRange(20, 20 + _saltLength, salt)
      ..setRange(36, 36 + _ivLength, iv);
    return prefix;
  }

  static void _validateKdfConfig(SyncKdfConfig config, {bool asFormatError = false}) {
    void fail(String message) {
      if (asFormatError) {
        throw FormatException(message);
      }
      throw ArgumentError(message);
    }

    switch (config.algorithm) {
      case SyncKdfAlgorithm.pbkdf2Sha256:
        if (config.iterations < minPbkdf2Iterations) {
          fail('PBKDF2 iterations must be at least $minPbkdf2Iterations');
        }
      case SyncKdfAlgorithm.argon2id:
        if (config.memoryKiB < minArgon2MemoryKiB) {
          fail('Argon2id memoryKiB must be at least $minArgon2MemoryKiB');
        }
        if (config.iterations < 1) {
          fail('Argon2id iterations must be at least 1');
        }
        if (config.parallelism < 1) {
          fail('Argon2id parallelism must be at least 1');
        }
    }
  }

  static bool _matchesPrefix(Uint8List bytes, Uint8List prefix) {
    if (bytes.length < prefix.length) return false;
    for (var i = 0; i < prefix.length; i++) {
      if (bytes[i] != prefix[i]) return false;
    }
    return true;
  }

  static Uint8List _randomBytes(int length) {
    final rand = math.Random.secure();
    final out = Uint8List(length);
    for (var i = 0; i < length; i++) {
      out[i] = rand.nextInt(256);
    }
    return out;
  }

  static Uint8List _inc32(Uint8List counter) {
    final copy = Uint8List.fromList(counter);
    for (var i = 15; i >= 12; i--) {
      copy[i] = (copy[i] + 1) & 0xff;
      if (copy[i] != 0) break;
    }
    return copy;
  }

  static Uint8List _gctr(
    Uint8List data, {
    required List<int> key,
    required Uint8List initialCounter,
  }) {
    if (data.isEmpty) return Uint8List(0);
    final out = Uint8List(data.length);
    final counter = Uint8List.fromList(initialCounter);
    final numBlocks = (data.length + 15) ~/ 16;

    for (var b = 0; b < numBlocks; b++) {
      final keystream = AesCbc.encryptBlock(counter, key: key);
      final offset = b * 16;
      final len = math.min(16, data.length - offset);
      for (var i = 0; i < len; i++) {
        out[offset + i] = data[offset + i] ^ keystream[i];
      }
      // Increment counter lowest 32 bits
      for (var i = 15; i >= 12; i--) {
        counter[i] = (counter[i] + 1) & 0xff;
        if (counter[i] != 0) break;
      }
    }
    return out;
  }

  static Uint8List _ghash(
    Uint8List h, {
    required Uint8List aad,
    required Uint8List ciphertext,
  }) {
    var y = Uint8List(16);

    void processBlocks(Uint8List data) {
      for (var offset = 0; offset < data.length; offset += 16) {
        final block = Uint8List(16);
        final len = math.min(16, data.length - offset);
        for (var i = 0; i < len; i++) {
          block[i] = data[offset + i];
        }
        for (var i = 0; i < 16; i++) {
          y[i] ^= block[i];
        }
        y = _gfMultiply(y, h);
      }
    }

    processBlocks(aad);
    processBlocks(ciphertext);

    // Final block: 64-bit len(A) in bits || 64-bit len(C) in bits
    final lenBlock = Uint8List(16);
    ByteData.sublistView(lenBlock)
      ..setUint64(0, aad.length * 8)
      ..setUint64(8, ciphertext.length * 8);

    for (var i = 0; i < 16; i++) {
      y[i] ^= lenBlock[i];
    }
    return _gfMultiply(y, h);
  }

  /// NIST SP 800-38D Algorithm 1: Multiplication in GF(2^128).
  static Uint8List _gfMultiply(Uint8List x, Uint8List y) {
    final z = Uint8List(16);
    final v = Uint8List.fromList(y);
    const rLsb = 0xe1;

    for (var i = 0; i < 128; i++) {
      final bit = (x[i >> 3] >> (7 - (i & 7))) & 1;
      if (bit != 0) {
        for (var j = 0; j < 16; j++) {
          z[j] ^= v[j];
        }
      }
      final lsb = v[15] & 1;
      var carry = 0;
      for (var j = 0; j < 16; j++) {
        final nextCarry = (v[j] & 1) << 7;
        v[j] = (v[j] >> 1) | carry;
        carry = nextCarry;
      }
      if (lsb != 0) {
        v[0] ^= rLsb;
      }
    }
    return z;
  }
}
