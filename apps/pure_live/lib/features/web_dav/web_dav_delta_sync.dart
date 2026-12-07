import 'dart:developer';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:live_net/live_net.dart';
import 'package:live_store/live_store.dart';
import 'package:pure_live/app/services.dart';
import 'package:pure_live/features/web_dav/web_dav_client.dart';
import 'package:pure_live/shared/backup/backup_data.dart';

/// Outcome of a WebDAV Local-First encrypted delta push or pull operation.
final class WebDavDeltaSyncResult {
  /// Creates a delta sync result.
  const new({
    this.pushedFileName,
    this.pulledFiles = 0,
    this.appliedChanges = 0,
    this.watermarkHlc = 0,
    this.skipped = false,
  });

  /// Remote filename written when a local delta was uploaded.
  final String? pushedFileName;

  /// Number of remote delta packets downloaded and decrypted.
  final int pulledFiles;

  /// Number of local records modified via LWW merge.
  final int appliedChanges;

  /// Latest Hybrid Logical Clock watermark observed after this operation.
  final int watermarkHlc;

  /// Whether the operation had no new changes to transfer.
  final bool skipped;
}

/// Riverpod provider wiring [WebDavDeltaSyncService] to app-wide storage,
/// HTTP proxy layer, and private-content-aware [LocalFirstSyncManager].
final Provider<WebDavDeltaSyncService> webDavDeltaSyncServiceProvider = Provider<WebDavDeltaSyncService>((ref) {
  final services = ref.watch(appServicesProvider);
  final syncManager = ref.watch(localFirstSyncManagerProvider);
  return WebDavDeltaSyncService(services.store, services.http, syncManager);
});

/// End-to-end encrypted (`PLSYNC2`) Local-First delta synchronization over WebDAV.
///
/// Combines:
/// - [LocalFirstSyncManager] for HLC watermarked delta export, LWW merge, and
///   strict private-content exclusion.
/// - [SyncCipher] for asynchronous `PLSYNC2` (210k PBKDF2 / pluggable Argon2id)
///   + AES-256-GCM authenticated encryption and legacy `PLSYNC1` decryption.
/// - [WebDavClient] over the app's [LiveHttp] transport so proxy rules apply.
final class WebDavDeltaSyncService {
  /// Creates the delta sync service.
  new(this._store, this._http, this._syncManager);

  final LiveStore _store;
  final LiveHttp _http;
  final LocalFirstSyncManager _syncManager;

  /// Default WebDAV subfolder storing encrypted incremental delta packets.
  static const List<String> defaultFolder = ['PrismLive', 'sync_deltas'];

  /// Meta key storing this device's persistent UUIDv7 sync identifier.
  static const String deviceIdKey = 'webdav.delta.deviceId';

  /// Meta key storing the last uploaded HLC watermark.
  static const String lastPushHlcKey = 'webdav.delta.lastPushHlc';

  /// Meta key storing the last applied remote HLC watermark.
  static const String lastPullHlcKey = 'webdav.delta.lastPullHlc';

  static final RegExp _deltaFilePattern = RegExp(r'^delta_(\d+)_([A-Za-z0-9-]+)\.plsync$');

  /// Returns or initializes this device's persistent UUIDv7 sync identifier.
  Future<String> deviceId() async {
    final existing = await _store.meta.get(deviceIdKey);
    if (existing != null && existing.isNotEmpty) return existing;
    final generated = generateUuidV7();
    await _store.meta.set(deviceIdKey, generated);
    return generated;
  }

  /// Exports local changes since the last push watermark, encrypts them as
  /// `PLSYNC2` off the UI thread, and uploads the packet to WebDAV.
  Future<WebDavDeltaSyncResult> pushDelta({
    required String passphrase,
    List<String> folder = defaultFolder,
    SyncKdfConfig? kdfConfig,
  }) async {
    _requirePassphrase(passphrase);
    final config = await _requireWebDavConfig();
    final sinceHlc = await _readHlc(lastPushHlcKey);
    final localDeviceId = await deviceId();

    final delta = await _syncManager.exportDelta(sinceHlc: sinceHlc, deviceId: localDeviceId);
    if (!_hasChanges(delta)) {
      return WebDavDeltaSyncResult(watermarkHlc: sinceHlc, skipped: true);
    }

    final watermarkHlc = delta['watermarkHlc'] as int? ?? hybridLogicalClock(sinceHlc);
    final packet = await SyncCipher.packEncryptedPayloadAsync(
      delta,
      passphrase,
      kdfConfig: kdfConfig,
    );

    final fileName = 'delta_${watermarkHlc}_$localDeviceId.plsync';
    final client = WebDavClient(_http, config);
    await client.ensureFolder(folder);
    await client.write([...folder, fileName], packet);
    await _store.meta.set(lastPushHlcKey, '$watermarkHlc');

    return WebDavDeltaSyncResult(
      pushedFileName: fileName,
      watermarkHlc: watermarkHlc,
    );
  }

  /// Downloads encrypted remote delta packets newer than the last pull watermark,
  /// decrypts them off the UI thread (`PLSYNC2` or legacy `PLSYNC1`), and merges
  /// them via Last-Write-Wins (LWW).
  Future<WebDavDeltaSyncResult> pullDeltas({
    required String passphrase,
    List<String> folder = defaultFolder,
  }) async {
    _requirePassphrase(passphrase);
    final config = await _requireWebDavConfig();
    final sinceHlc = await _readHlc(lastPullHlcKey);
    final localDeviceId = await deviceId();

    final client = WebDavClient(_http, config);
    final List<WebDavEntry> entries;
    try {
      entries = await client.list(folder);
    } on WebDavFailure catch (error) {
      if (error.problem == WebDavProblem.notFound) {
        return WebDavDeltaSyncResult(watermarkHlc: sinceHlc, skipped: true);
      }
      rethrow;
    }

    final candidates = <_RemoteDelta>[];
    for (final entry in entries) {
      if (entry.isDir) continue;
      final match = _deltaFilePattern.firstMatch(entry.name);
      if (match == null) continue;
      final hlc = int.tryParse(match.group(1)!);
      final sourceDevice = match.group(2)!;
      if (hlc == null || hlc <= sinceHlc || sourceDevice == localDeviceId) continue;
      candidates.add(_RemoteDelta(entry: entry, hlc: hlc));
    }

    if (candidates.isEmpty) {
      return WebDavDeltaSyncResult(watermarkHlc: sinceHlc, skipped: true);
    }
    candidates.sort((a, b) => a.hlc.compareTo(b.hlc));

    var pulledFiles = 0;
    var appliedChanges = 0;
    var latestHlc = sinceHlc;

    for (final remote in candidates) {
      final bytes = await client.read(remote.entry.path);
      final delta = await SyncCipher.unpackEncryptedPayloadAsync(bytes, passphrase);
      appliedChanges += await _syncManager.applyDelta(delta);
      pulledFiles++;
      if (remote.hlc > latestHlc) latestHlc = remote.hlc;
      await _store.meta.set(lastPullHlcKey, '$latestHlc');
    }

    return WebDavDeltaSyncResult(
      pulledFiles: pulledFiles,
      appliedChanges: appliedChanges,
      watermarkHlc: latestHlc,
    );
  }

  /// Runs a full two-way sync: pulls and merges remote deltas first, then
  /// uploads any local changes newer than the push watermark.
  Future<WebDavDeltaSyncResult> sync({
    required String passphrase,
    List<String> folder = defaultFolder,
    SyncKdfConfig? kdfConfig,
  }) async {
    final pulled = await pullDeltas(passphrase: passphrase, folder: folder);
    final pushed = await pushDelta(passphrase: passphrase, folder: folder, kdfConfig: kdfConfig);
    final watermark = pushed.watermarkHlc > pulled.watermarkHlc ? pushed.watermarkHlc : pulled.watermarkHlc;
    log(
      'WebDAV delta sync complete: pulled=${pulled.pulledFiles}, '
      'applied=${pulled.appliedChanges}, pushed=${pushed.pushedFileName ?? "none"}',
      name: 'WebDavDeltaSync',
    );
    return WebDavDeltaSyncResult(
      pushedFileName: pushed.pushedFileName,
      pulledFiles: pulled.pulledFiles,
      appliedChanges: pulled.appliedChanges,
      watermarkHlc: watermark,
      skipped: pulled.skipped && pushed.skipped,
    );
  }

  Future<WebDavConfig> _requireWebDavConfig() async {
    final config = await _store.webdav.current();
    if (config == null || !WebDavConfig.isValidAddress(config.address)) {
      throw StateError('No valid WebDAV server configured for delta sync.');
    }
    return config;
  }

  Future<int> _readHlc(String key) async => int.tryParse(await _store.meta.get(key) ?? '') ?? 0;

  static void _requirePassphrase(String passphrase) {
    if (passphrase.isEmpty) {
      throw ArgumentError.value(passphrase, 'passphrase', 'Sync passphrase must not be empty');
    }
  }

  static bool _hasChanges(Map<String, Object?> delta) {
    const sections = ['follows', 'history', 'followAreas', 'tags', 'roomTags', 'blockRules'];
    for (final section in sections) {
      if (delta[section] case final List<dynamic> list when list.isNotEmpty) return true;
    }
    return false;
  }
}

final class _RemoteDelta {
  const new({required this.entry, required this.hlc});

  final WebDavEntry entry;
  final int hlc;
}
