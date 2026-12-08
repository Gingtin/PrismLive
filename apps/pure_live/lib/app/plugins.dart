import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:live_core/live_core.dart';
import 'package:live_net/live_net.dart';
import 'package:live_plugin_runtime/live_plugin_runtime.dart';
import 'package:live_store/live_store.dart';
import 'package:pure_live/app/app_log.dart';
import 'package:pure_live/features/privacy/private_mode_manager.dart';
import 'package:pure_live/features/privacy/room_visibility.dart';

/// Coordinates external plugins across [LivePluginManager], [SiteRegistry],
/// isolated cookies, and [PrivateModeManager].
///
/// - Public plugins are restored on startup and registered into [SiteRegistry].
/// - Private plugins are loaded and registered **only** while [PrivateModeManager]
///   is unlocked, and immediately unloaded + unregistered on `lock()`.
/// - Private plugin cookies live strictly in volatile RAM (`PrivateModeManager`),
///   never touching the public account database or disk secrets.
final class PluginHostController extends ChangeNotifier {
  /// Creates the controller.
  new({required LiveHttp http, required SiteRegistry sites, required SecretStore secrets, required Directory dataRoot})
    : _store = DirectoryPluginStore(Directory('${dataRoot.path}${Platform.pathSeparator}plugins')),
      // Public named parameter binds private field.
      // ignore: prefer_initializing_formals
      _sites = sites,
      // Public named parameter binds private field.
      // ignore: prefer_initializing_formals
      _secrets = secrets {
    _manager = LivePluginManager(
      http: http,
      store: _store,
      cookieProvider: cookieFor,
      onLog: (msg) => AppLog.instance.info('plugin', msg),
    );
    PrivateModeManager.instance.addListener(_onPrivacyChanged);
  }

  final SiteRegistry _sites;
  final SecretStore _secrets;
  final DirectoryPluginStore _store;
  late final LivePluginManager _manager;

  final Map<String, String> _publicCookies = {};
  bool _initialized = false;
  bool _lastUnlocked = PrivateModeManager.instance.isUnlocked;

  static String _cookieKey(String pluginId) => 'plugin:${pluginId.trim().toLowerCase()}';

  /// Whether private mode is currently unlocked.
  bool get privacyUnlocked => PrivateModeManager.instance.isUnlocked;

  /// All installed bundles visible under the current privacy lock state.
  List<PluginBundle> get visibleBundles {
    final unlocked = PrivateModeManager.instance.isUnlocked;
    return [
      for (final bundle in _manager.installedBundles)
        if (unlocked || !bundle.effectivePrivate) bundle,
    ];
  }

  /// Whether [pluginId] is currently active in [SiteRegistry].
  bool isLoaded(String pluginId) => _manager.getSite(pluginId) != null;

  /// Returns the isolated cookie for [pluginId], respecting privacy state.
  String? cookieFor(String pluginId) {
    final key = _cookieKey(pluginId);
    final bundle = _manager.installedBundles
        .where((b) => b.manifest.id.trim().toLowerCase() == pluginId.trim().toLowerCase())
        .firstOrNull;
    if (bundle?.effectivePrivate ?? false) {
      return PrivateModeManager.instance.getSandboxedToken(key);
    }
    return _publicCookies[key];
  }

  /// Saves an isolated cookie for [pluginId].
  ///
  /// Private plugin cookies stay in volatile RAM only; public plugin cookies are
  /// stored in [SecretStore] under `plugin:<id>` without touching public accounts.
  Future<void> saveCookie(String pluginId, String cookie) async {
    final id = pluginId.trim().toLowerCase();
    final key = _cookieKey(id);
    final clean = cookie.trim();
    final bundle = _manager.installedBundles.where((b) => b.manifest.id.trim().toLowerCase() == id).firstOrNull;
    if (bundle?.effectivePrivate ?? false) {
      if (clean.isEmpty) {
        PrivateModeManager.instance.storeSandboxedToken(key, '');
      } else {
        PrivateModeManager.instance.storeSandboxedToken(key, clean);
      }
    } else {
      if (clean.isEmpty) {
        _publicCookies.remove(key);
        await _secrets.write(key, null);
      } else {
        _publicCookies[key] = clean;
        await _secrets.write(key, clean);
      }
    }
    notifyListeners();
  }

  /// Restores persisted plugins on startup (private plugins skipped while locked).
  Future<void> initialize() async {
    if (_initialized) return;
    _initialized = true;
    await _syncPlugins(includePrivate: PrivateModeManager.instance.isUnlocked);
  }

  Future<void> _syncPlugins({required bool includePrivate}) async {
    final loaded = await _manager.restoreInstalledPlugins(includePrivate: includePrivate);
    for (final site in loaded) {
      _sites.registerDynamic(site.id, () => site);
      final bundle = _manager.installedBundles
          .where((b) => b.manifest.id.trim().toLowerCase() == site.id.trim().toLowerCase())
          .firstOrNull;
      if (bundle != null && bundle.effectivePrivate) {
        DynamicPrivateRegistry.register(site.id);
      } else {
        final saved = _secrets.read(_cookieKey(site.id));
        if (saved != null && saved.isNotEmpty) {
          _publicCookies[_cookieKey(site.id)] = saved;
        }
      }
    }
    notifyListeners();
  }

  void _onPrivacyChanged() {
    final nowUnlocked = PrivateModeManager.instance.isUnlocked;
    if (nowUnlocked == _lastUnlocked) {
      notifyListeners();
      return;
    }
    _lastUnlocked = nowUnlocked;
    if (nowUnlocked) {
      unawaited(_syncPlugins(includePrivate: true));
    } else {
      for (final bundle in _manager.installedBundles) {
        if (bundle.effectivePrivate) {
          final id = bundle.manifest.id;
          _manager.unloadPlugin(id);
          _sites.unregisterDynamic(id);
        }
      }
      DynamicPrivateRegistry.clear();
      notifyListeners();
    }
  }

  /// Parses a local plugin file without activating it yet (for trust inspection).
  Future<PluginBundle> inspectFile(String filePath, {bool? userMarkedPrivate}) =>
      PluginInstaller.loadFromFile(File(filePath), userMarkedPrivate: userMarkedPrivate);

  /// Downloads and parses a remote HTTPS plugin bundle without activating it yet.
  Future<PluginBundle> inspectUrl(Uri url, {required LiveHttp http, bool? userMarkedPrivate}) =>
      PluginInstaller.fetchFromUrl(url, http: http, userMarkedPrivate: userMarkedPrivate);

  /// Installs, activates, and mounts [bundle] into [SiteRegistry].
  Future<LivePluginSite> installBundle(PluginBundle bundle) async {
    final site = await _manager.installBundle(bundle, verifySignature: !bundle.allowUntrusted);
    _sites.registerDynamic(site.id, () => site);
    if (bundle.effectivePrivate) {
      DynamicPrivateRegistry.register(site.id);
    }
    notifyListeners();
    return site;
  }

  /// Uninstalls [pluginId], removes it from [SiteRegistry], and clears credentials.
  Future<void> uninstall(String pluginId) async {
    final id = pluginId.trim().toLowerCase();
    _sites.unregisterDynamic(id);
    _publicCookies.remove(_cookieKey(id));
    await _secrets.write(_cookieKey(id), null);
    await _manager.uninstallPlugin(id);
    notifyListeners();
  }

  @override
  void dispose() {
    PrivateModeManager.instance.removeListener(_onPrivacyChanged);
    super.dispose();
  }
}
