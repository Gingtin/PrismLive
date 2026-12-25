import 'dart:convert';
import 'dart:io';

import '../theme/prism_theme.dart';

/// Persisted UI and network preferences stored locally in `$appFilesDir/prism_ui_prefs.json`.
class PrismUiPreferences {
  const PrismUiPreferences({
    this.aesthetic = PrismAesthetic.obsidianCinema,
    this.proxyPreset = 'transparent',
    this.customProxyUrl = '',
    this.isTvMode = false,
  });

  final PrismAesthetic aesthetic;
  final String proxyPreset;
  final String customProxyUrl;
  final bool isTvMode;

  static const String _fileName = 'prism_ui_prefs.json';

  PrismUiPreferences copyWith({
    PrismAesthetic? aesthetic,
    String? proxyPreset,
    String? customProxyUrl,
    bool? isTvMode,
  }) {
    return PrismUiPreferences(
      aesthetic: aesthetic ?? this.aesthetic,
      proxyPreset: proxyPreset ?? this.proxyPreset,
      customProxyUrl: customProxyUrl ?? this.customProxyUrl,
      isTvMode: isTvMode ?? this.isTvMode,
    );
  }

  /// Resolves the effective proxy URL passed into Rust `setProxy`.
  String? effectiveProxyUrl() {
    if (proxyPreset == 'direct') return null;
    final custom = customProxyUrl.trim();
    if (custom.isNotEmpty) return custom;
    if (proxyPreset == 'system') {
      final env = Platform.environment;
      final candidate =
          env['HTTPS_PROXY'] ??
          env['https_proxy'] ??
          env['HTTP_PROXY'] ??
          env['http_proxy'] ??
          env['ALL_PROXY'];
      final trimmed = candidate?.trim();
      if (trimmed != null && trimmed.isNotEmpty) {
        return trimmed;
      }
    }
    return null;
  }

  /// True when the `system` preset is selected but no OS proxy env var is present.
  bool get isSystemProxyMissingEnv =>
      proxyPreset == 'system' &&
      customProxyUrl.trim().isEmpty &&
      effectiveProxyUrl() == null;

  Map<String, Object?> toJson() => {
    'aesthetic': aesthetic.name,
    'proxyPreset': proxyPreset,
    'customProxyUrl': customProxyUrl,
    'isTvMode': isTvMode,
  };

  factory PrismUiPreferences.fromJson(Map<String, Object?> json) {
    final rawAesthetic = json['aesthetic']?.toString();
    final aesthetic = PrismAesthetic.values.firstWhere(
      (a) => a.name == rawAesthetic,
      orElse: () => PrismAesthetic.obsidianCinema,
    );
    final rawPreset = json['proxyPreset']?.toString() ?? 'transparent';
    final proxyPreset =
        const {'transparent', 'system', 'direct'}.contains(rawPreset)
        ? rawPreset
        : 'transparent';
    final customProxyUrl = json['customProxyUrl']?.toString() ?? '';
    final isTvMode = json['isTvMode'] == true;
    return PrismUiPreferences(
      aesthetic: aesthetic,
      proxyPreset: proxyPreset,
      customProxyUrl: customProxyUrl,
      isTvMode: isTvMode,
    );
  }

  static Future<PrismUiPreferences> load(String? appFilesDir) async {
    if (appFilesDir == null || appFilesDir.trim().isEmpty) {
      return const PrismUiPreferences();
    }
    final file = File('$appFilesDir${Platform.pathSeparator}$_fileName');
    try {
      if (!await file.exists()) return const PrismUiPreferences();
      final text = await file.readAsString();
      final decoded = jsonDecode(text);
      if (decoded is Map) {
        return PrismUiPreferences.fromJson(
          decoded.map((k, v) => MapEntry(k.toString(), v)),
        );
      }
    } on Object {
      // Fall back to defaults if prefs file is corrupted or unreadable.
    }
    return const PrismUiPreferences();
  }

  Future<void> save(String? appFilesDir) async {
    if (appFilesDir == null || appFilesDir.trim().isEmpty) return;
    final dir = Directory(appFilesDir);
    if (!await dir.exists()) {
      await dir.create(recursive: true);
    }
    final targetPath = '$appFilesDir${Platform.pathSeparator}$_fileName';
    final tmpFile = File('$targetPath.tmp');
    final payload = jsonEncode(toJson());
    await tmpFile.writeAsString(payload, flush: true);
    final targetFile = File(targetPath);
    try {
      if (await targetFile.exists()) {
        await targetFile.delete();
      }
      await tmpFile.rename(targetPath);
    } on Object {
      await tmpFile.copy(targetPath);
      if (await tmpFile.exists()) {
        await tmpFile.delete();
      }
    }
  }
}
