import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:live_net/live_net.dart';
import 'package:live_plugin_runtime/src/crypto/ed25519.dart';
import 'package:live_plugin_runtime/src/installer/plugin_installer.dart';
import 'package:live_plugin_runtime/src/live_plugin.dart';
import 'package:live_plugin_runtime/src/manifest/plugin_manifest.dart';
import 'package:live_plugin_runtime/src/sandbox/plugin_host_api.dart';
import 'package:live_plugin_runtime/src/sandbox/plugin_sandbox.dart';
import 'package:live_plugin_runtime/src/sandbox/plugin_security.dart';

/// Callback returning an isolated auth cookie/token for [pluginId].
typedef PluginCookieProvider = String? Function(String pluginId);

/// Central manager for loading, verifying, installing, and maintaining live plugins.
class LivePluginManager {
  /// Creates a [LivePluginManager].
  new({
    LiveHttp? http,
    PluginStore? store,
    PluginCookieProvider? cookieProvider,
    Set<String>? trustedPublicKeys,
    void Function(String message)? onLog,
  }) : _http = http ?? IoLiveHttp(),
       // Public named parameter binds private field.
       // ignore: prefer_initializing_formals
       _store = store,
       // Public named parameter binds private field.
       // ignore: prefer_initializing_formals
       _cookieProvider = cookieProvider,
       // Public named parameter binds private field.
       // ignore: prefer_initializing_formals
       _trustedPublicKeys = trustedPublicKeys,
       _onLog = onLog ?? ((_) {});

  final LiveHttp _http;
  final PluginStore? _store;
  final PluginCookieProvider? _cookieProvider;
  final Set<String>? _trustedPublicKeys;
  final void Function(String message) _onLog;

  final Map<String, LivePluginSite> _installedPlugins = {};
  final Map<String, LivePluginSite> _fallbackCache = {};
  final Map<String, PluginBundle> _bundles = {};

  /// Installed bundles metadata keyed by lowercase plugin ID.
  List<PluginBundle> get installedBundles => _bundles.values.toList();

  /// All currently active and verified plugin platform adapters.
  List<LivePluginSite> get installedSites => _installedPlugins.values.toList();

  /// Gets a verified plugin site by platform ID, or null if not installed.
  LivePluginSite? getSite(String id) => _installedPlugins[id.toLowerCase()];

  /// Loads, verifies, and activates a plugin from manifest and script source.
  ///
  /// If verification fails and an older verified version exists in cache,
  /// this method logs a security warning and safely retains the cached version.
  LivePluginSite loadPlugin({required PluginManifest manifest, required String script, bool verifySignature = true}) {
    final pluginId = manifest.id.trim().toLowerCase();
    final hostApi = PluginHostApi(
      pluginId: pluginId,
      allowedDomains: manifest.allowedDomains,
      authDomains: manifest.authDomains,
      cookieProvider: _cookieProvider == null ? null : () => _cookieProvider(pluginId),
      http: _http,
      onLog: _onLog,
    );

    try {
      final sandbox = PluginSandbox(
        manifest: manifest,
        script: script,
        hostApi: hostApi,
        verifySignature: verifySignature,
        trustedPublicKeys: _trustedPublicKeys,
      );

      final site = LivePluginSite(sandbox);
      _installedPlugins[manifest.id.toLowerCase()] = site;
      _fallbackCache[manifest.id.toLowerCase()] = site;
      _onLog('Plugin "${manifest.id}" (v${manifest.version}) loaded & verified successfully.');
      return site;
    } on PluginSecurityException catch (e) {
      _onLog('SECURITY WARNING: Plugin "${manifest.id}" rejected: ${e.message}');
      final fallback = _fallbackCache[manifest.id.toLowerCase()];
      if (fallback != null) {
        _onLog('Falling back to previously verified version of "${manifest.id}".');
        _installedPlugins[manifest.id.toLowerCase()] = fallback;
        return fallback;
      }
      rethrow;
    }
  }

  /// Installs and persists a [bundle].
  Future<LivePluginSite> installBundle(PluginBundle bundle, {bool verifySignature = true}) async {
    final effectiveVerify = verifySignature && !bundle.allowUntrusted;
    final site = loadPlugin(manifest: bundle.manifest, script: bundle.script, verifySignature: effectiveVerify);
    _bundles[bundle.manifest.id.trim().toLowerCase()] = bundle;
    await _store?.saveBundle(bundle);
    return site;
  }

  /// Installs a plugin from raw JSON bundle text.
  Future<LivePluginSite> installFromJson(
    String rawJson, {
    bool verifySignature = true,
    bool? userMarkedPrivate,
    bool allowUntrusted = false,
  }) {
    final bundle = PluginInstaller.loadFromJson(
      rawJson,
      userMarkedPrivate: userMarkedPrivate,
      allowUntrusted: allowUntrusted,
    );
    return installBundle(bundle, verifySignature: verifySignature);
  }

  /// Installs a plugin from a local file path.
  Future<LivePluginSite> installFromFile(
    String filePath, {
    bool verifySignature = true,
    bool? userMarkedPrivate,
    bool allowUntrusted = false,
  }) async {
    final bundle = await PluginInstaller.loadFromFile(
      File(filePath),
      userMarkedPrivate: userMarkedPrivate,
      allowUntrusted: allowUntrusted,
    );
    return await installBundle(bundle, verifySignature: verifySignature);
  }

  /// Downloads and installs a plugin from an HTTPS [url].
  Future<LivePluginSite> installFromUrl(
    Uri url, {
    bool verifySignature = true,
    bool allowHttp = false,
    bool? userMarkedPrivate,
    bool allowUntrusted = false,
  }) async {
    final bundle = await PluginInstaller.fetchFromUrl(
      url,
      http: _http,
      allowHttp: allowHttp,
      userMarkedPrivate: userMarkedPrivate,
      allowUntrusted: allowUntrusted,
    );
    return await installBundle(bundle, verifySignature: verifySignature);
  }

  /// Unloads an active plugin from memory without deleting persisted bundle.
  bool unloadPlugin(String id) {
    final key = id.trim().toLowerCase();
    _fallbackCache.remove(key);
    return _installedPlugins.remove(key) != null;
  }

  /// Uninstalls a plugin from memory and deletes its persisted bundle.
  Future<bool> uninstallPlugin(String id) async {
    final key = id.trim().toLowerCase();
    unloadPlugin(key);
    _bundles.remove(key);
    return await _store?.deleteBundle(key) ?? false;
  }

  /// Restores persisted bundles on startup; skips private bundles when [includePrivate] is false.
  Future<List<LivePluginSite>> restoreInstalledPlugins({bool includePrivate = false}) async {
    final store = _store;
    if (store == null) return const [];
    final bundles = await store.loadAllBundles();
    final loaded = <LivePluginSite>[];
    for (final bundle in bundles) {
      _bundles[bundle.manifest.id.trim().toLowerCase()] = bundle;
      if (bundle.effectivePrivate && !includePrivate) continue;
      try {
        final site = loadPlugin(
          manifest: bundle.manifest,
          script: bundle.script,
          verifySignature: !bundle.allowUntrusted,
        );
        loaded.add(site);
      } on Object catch (e) {
        _onLog('Failed to restore plugin "${bundle.manifest.id}": $e');
      }
    }
    return loaded;
  }

  /// Utility to sign a plugin script with a 64-byte secret key.
  static String signScript(String script, Uint8List secretKey) {
    final bytes = Uint8List.fromList(utf8.encode(script));
    final signature = Ed25519.sign(bytes, secretKey);
    return Ed25519.bytesToHex(signature);
  }
}
