import 'dart:async';
import 'dart:convert';
import 'dart:developer';
import 'dart:io';
import 'dart:math' show Random;

import 'package:live_store/live_store.dart';
import 'package:path/path.dart' as p;
import 'package:pure_live/features/privacy/private_mode_manager.dart';

/// Keeps this window's view of the shared data current
/// (docs/A-界面设计/A16-桌面界面/A16.1-桌面窗口): every desktop window opens the same database, and when
/// another window writes to it, this one takes the change in (settings,
/// sign-ins, follows, history; [LiveStore.syncExternal]).
///
/// Nothing polls: the data folder's change events wake it (the database
/// file and its journal change on every write), and the window coming to
/// the front checks once more. Its own writes cost one small query.
final class SharedDataWatch {
  /// Creates the watch over [_folder], the folder of [_store]'s database.
  new(this._store, this._folder);

  final LiveStore _store;
  final Directory _folder;
  StreamSubscription<FileSystemEvent>? _events;
  Timer? _timer;
  String? _lastLockNonce;
  bool _started = false;
  bool _applyingRemoteLock = false;

  /// How long a burst of file events settles before the check.
  static const Duration settle = Duration(milliseconds: 200);

  /// A runtime-only, content-free lock signal shared by desktop processes.
  static const String privateModeLockFileName = 'private-mode.lock';

  /// Starts watching; nothing when the system cannot watch the folder.
  void start() {
    if (_started) return;
    _started = true;
    PrivateModeManager.instance.addListener(_privateModeChanged);
    _lastLockNonce = _readLockNonce();
    try {
      _events = _folder.watch().listen(
        (event) {
          if (isDatabaseFile(event.path) || isPrivateModeLockFile(event.path)) _schedule(settle);
        },
        onError: (Object error, StackTrace stack) =>
            log('Shared data watch failed', name: 'Desktop', error: error, stackTrace: stack),
      );
    } on Object catch (error, stack) {
      log('Shared data watch unavailable', name: 'Desktop', error: error, stackTrace: stack);
    }
    _readLockNonce();
  }

  /// Checks now (the window came to the front).
  void check() => _schedule(Duration.zero);

  void _schedule(Duration delay) {
    _timer?.cancel();
    _timer = Timer(delay, () {
      _readLockNonce();
      unawaited(
        _store.syncExternal().then<void>(
          (_) {},
          onError: (Object error, StackTrace stack) =>
              log('Shared data sync failed', name: 'Desktop', error: error, stackTrace: stack),
        ),
      );
    });
  }

  void _privateModeChanged() {
    if (_applyingRemoteLock || PrivateModeManager.instance.isUnlocked) return;
    unawaited(_publishLock());
  }

  Future<void> _publishLock() async {
    final nonce = base64Url.encode(List<int>.generate(32, (_) => Random.secure().nextInt(256)));
    _lastLockNonce = nonce;
    final target = File(p.join(_folder.path, privateModeLockFileName));
    final temporary = File('${target.path}.$pid.${DateTime.now().microsecondsSinceEpoch}.tmp');
    try {
      await temporary.writeAsString(nonce, flush: true);
      await temporary.rename(target.path);
    } on Object catch (error, stack) {
      log('Private mode lock signal failed', name: 'Desktop', error: error, stackTrace: stack);
      try {
        if (temporary.existsSync()) await temporary.delete();
      } on Object catch (error, stack) {
        log('Private mode lock signal cleanup failed', name: 'Desktop', error: error, stackTrace: stack);
      }
    }
  }

  String? _readLockNonce() {
    String? nonce;
    try {
      final file = File(p.join(_folder.path, privateModeLockFileName));
      if (file.existsSync()) {
        final value = file.readAsStringSync().trim();
        if (value.isNotEmpty) nonce = value;
      }
    } on Object catch (error, stack) {
      log('Private mode lock signal read failed', name: 'Desktop', error: error, stackTrace: stack);
    }
    if (nonce == null || nonce == _lastLockNonce) return nonce;
    _lastLockNonce = nonce;
    _applyingRemoteLock = true;
    try {
      PrivateModeManager.instance.lock();
    } finally {
      _applyingRemoteLock = false;
    }
    return nonce;
  }

  /// Stops watching.
  Future<void> dispose() async {
    PrivateModeManager.instance.removeListener(_privateModeChanged);
    _timer?.cancel();
    await _events?.cancel();
  }
}

/// Whether [path] is the store's database or its journal.
bool isDatabaseFile(String path) => p.basename(path).startsWith(LiveStore.fileName);

/// Whether [path] is the runtime privacy lock signal.
bool isPrivateModeLockFile(String path) => p.basename(path) == SharedDataWatch.privateModeLockFileName;
