import 'dart:convert';
import 'dart:io';

import 'package:live_net/live_net.dart';
import 'package:live_plugin_runtime/src/manifest/plugin_manifest.dart';
import 'package:live_plugin_runtime/src/sandbox/plugin_security.dart';
import 'package:meta/meta.dart';

/// Parsed external plugin bundle containing a [manifest] and executable [script]
/// (either a declarative JSON rules string or a JS/mock script).
@immutable
final class PluginBundle {
  /// Creates a bundle.
  const new({
    required this.manifest,
    required this.script,
    this.userMarkedPrivate,
    this.allowUntrusted = false,
  });

  /// Parses a bundle from a raw JSON string (`{"manifest": {...}, "rules": {...}}`
  /// or `{"manifest": {...}, "script": "..."}`).
  factory fromJsonString(String rawJson, {bool? userMarkedPrivate, bool allowUntrusted = false}) {
    final decoded = jsonDecode(rawJson);
    if (decoded is! Map<String, dynamic>) {
      throw const FormatException('Plugin bundle must be a JSON object');
    }
    final manifestJson = decoded['manifest'];
    if (manifestJson is! Map<String, dynamic>) {
      throw const FormatException('Plugin bundle missing "manifest" object');
    }
    final manifest = PluginManifest.fromJson(manifestJson);
    if (manifest.id.trim().isEmpty || manifest.name.trim().isEmpty) {
      throw const FormatException('Plugin manifest must define non-empty "id" and "name"');
    }

    final String script;
    if (decoded['rules'] case final Map<String, dynamic> rules) {
      script = jsonEncode(rules);
    } else if (decoded['script'] case final String rawScript when rawScript.trim().isNotEmpty) {
      script = rawScript;
    } else {
      throw const FormatException('Plugin bundle must include "rules" object or "script" string');
    }

    return PluginBundle(
      manifest: manifest,
      script: script,
      userMarkedPrivate: userMarkedPrivate ?? (decoded['userMarkedPrivate'] as bool?),
      allowUntrusted: allowUntrusted || (decoded['allowUntrusted'] as bool? ?? false),
    );
  }

  /// Plugin manifest metadata.
  final PluginManifest manifest;

  /// Serialized declarative JSON rules or legacy script payload.
  final String script;

  /// Optional user-level privacy override (`true` forces private isolation).
  final bool? userMarkedPrivate;

  /// Whether the user explicitly accepted an unsigned/community plugin.
  final bool allowUntrusted;

  /// Effective privacy flag combining manifest declaration and user override.
  bool get effectivePrivate => (userMarkedPrivate ?? false) || manifest.isPrivate;

  /// Returns a copy with updated trust/privacy flags.
  PluginBundle copyWith({
    bool? userMarkedPrivate,
    bool? allowUntrusted,
  }) => PluginBundle(
    manifest: manifest,
    script: script,
    userMarkedPrivate: userMarkedPrivate ?? this.userMarkedPrivate,
    allowUntrusted: allowUntrusted ?? this.allowUntrusted,
  );

  /// Serializes to JSON string for local persistence.
  String toJsonString() => jsonEncode({
    'manifest': manifest.toJson(),
    'script': script,
    if (userMarkedPrivate != null) 'userMarkedPrivate': userMarkedPrivate,
    if (allowUntrusted) 'allowUntrusted': allowUntrusted,
  });
}

/// Persistence interface for installed external plugin bundles.
abstract interface class PluginStore {
  /// Saves or overwrites [bundle] on storage.
  Future<void> saveBundle(PluginBundle bundle);

  /// Loads all persisted bundles from storage.
  Future<List<PluginBundle>> loadAllBundles();

  /// Deletes bundle with [pluginId].
  Future<bool> deleteBundle(String pluginId);
}

/// In-memory [PluginStore] for unit tests.
final class MemoryPluginStore implements PluginStore {
  final Map<String, PluginBundle> _bundles = {};

  @override
  Future<void> saveBundle(PluginBundle bundle) async {
    _bundles[bundle.manifest.id.trim().toLowerCase()] = bundle;
  }

  @override
  Future<List<PluginBundle>> loadAllBundles() async => _bundles.values.toList();

  @override
  Future<bool> deleteBundle(String pluginId) async =>
      _bundles.remove(pluginId.trim().toLowerCase()) != null;
}

/// Filesystem-backed [PluginStore] saving each plugin as `<id>.prismplugin.json`.
final class DirectoryPluginStore implements PluginStore {
  /// Creates a store rooted at [directory].
  new(this.directory);

  /// Root directory for installed plugin bundles.
  final Directory directory;

  File _fileFor(String id) {
    final safeId = id.trim().toLowerCase().replaceAll(RegExp(r'[^a-z0-9_\-]'), '_');
    return File('${directory.path}${Platform.pathSeparator}$safeId.prismplugin.json');
  }

  @override
  Future<void> saveBundle(PluginBundle bundle) async {
    await directory.create(recursive: true);
    await _fileFor(bundle.manifest.id).writeAsString(bundle.toJsonString(), flush: true);
  }

  @override
  Future<List<PluginBundle>> loadAllBundles() async {
    if (!await directory.exists()) return const [];
    final out = <PluginBundle>[];
    await for (final entity in directory.list()) {
      if (entity is! File || !entity.path.endsWith('.prismplugin.json')) continue;
      try {
        final raw = await entity.readAsString();
        out.add(PluginBundle.fromJsonString(raw));
      } on Object {
        // Ignore corrupted plugin files rather than crashing startup.
      }
    }
    return out;
  }

  @override
  Future<bool> deleteBundle(String pluginId) async {
    final file = _fileFor(pluginId);
    if (!await file.exists()) return false;
    await file.delete();
    return true;
  }
}

/// Loads and validates external plugin bundles from local files, raw JSON, or URLs.
abstract final class PluginInstaller {
  /// Maximum bundle payload size (1 MiB).
  static const int defaultMaxBytes = 1024 * 1024;

  /// Parses a bundle from raw JSON text.
  static PluginBundle loadFromJson(String rawJson, {bool? userMarkedPrivate, bool allowUntrusted = false}) =>
      PluginBundle.fromJsonString(
        rawJson,
        userMarkedPrivate: userMarkedPrivate,
        allowUntrusted: allowUntrusted,
      );

  /// Loads a bundle from a local `.json` / `.prismplugin` file.
  static Future<PluginBundle> loadFromFile(
    File file, {
    int maxBytes = defaultMaxBytes,
    bool? userMarkedPrivate,
    bool allowUntrusted = false,
  }) async {
    final length = await file.length();
    if (length > maxBytes) {
      throw PluginSecurityException('Plugin bundle exceeds max size ($length > $maxBytes bytes)');
    }
    final raw = await file.readAsString();
    return loadFromJson(raw, userMarkedPrivate: userMarkedPrivate, allowUntrusted: allowUntrusted);
  }

  /// Downloads and parses a bundle from an HTTPS (or explicit HTTP) [url].
  static Future<PluginBundle> fetchFromUrl(
    Uri url, {
    required LiveHttp http,
    int maxBytes = defaultMaxBytes,
    bool allowHttp = false,
    bool? userMarkedPrivate,
    bool allowUntrusted = false,
  }) async {
    final scheme = url.scheme.toLowerCase();
    if (scheme != 'https' && !(allowHttp && scheme == 'http')) {
      throw PluginSecurityException('Plugin URL must use HTTPS: $url');
    }
    final response = await http.send(
      LiveRequest(
        site: 'plugin_installer',
        url: url,
        timeout: const Duration(seconds: 20),
      ),
    );
    if (!response.isSuccess) {
      throw HttpException('Failed to fetch plugin bundle (HTTP ${response.status})', uri: url);
    }
    if (response.bodyBytes.length > maxBytes) {
      throw PluginSecurityException(
        'Remote plugin bundle exceeds max size (${response.bodyBytes.length} > $maxBytes bytes)',
      );
    }
    return loadFromJson(
      response.text,
      userMarkedPrivate: userMarkedPrivate,
      allowUntrusted: allowUntrusted,
    );
  }
}
