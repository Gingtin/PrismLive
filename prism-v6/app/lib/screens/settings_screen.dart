import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../bridge/platform_bridge.dart';
import '../bridge/prism_core_client.dart';
import '../models/prism_models.dart';
import '../models/prism_preferences.dart';
import '../services/live_translation_service.dart';
import '../theme/prism_spring.dart';
import '../theme/prism_theme.dart';
import 'channels_screen.dart';

enum NetworkProxyPreset {
  transparent('兼容本地分流代理', '支持常见局域网代理工具，同时拦截异常内网地址'),
  system('跟随系统代理', '使用手动填写或系统环境变量里的代理'),
  direct('直连模式', '绕过本地代理，直接连接直播源服务器');

  const NetworkProxyPreset(this.label, this.description);
  final String label;
  final String description;
}

class _SavedRecordingFile {
  const _SavedRecordingFile({
    required this.name,
    required this.path,
    required this.sizeBytes,
    required this.modifiedAt,
  });

  final String name;
  final String path;
  final int sizeBytes;
  final DateTime modifiedAt;
}

/// Studio & Vault screen ("片库与中继") wired end-to-end to `PrismCoreClient`:
/// - Zero-copy recording telemetry, synced stop controls & saved local file playback/delete
/// - Cursor-paginated Watch History (`listHistoryPage`, `deleteHistory`, `clearHistory`)
/// - 15-platform Encrypted Passports (`listAuthSessions`, `setAuthCookie`,
///   `importNetscapeCookies`, `deleteAuthSession`, Android HTTPS WebView)
/// - IPTV & XMLTV EPG subscriptions
/// - v5 Backup transactional import -> immediate Home feed refresh
/// - QuickJS-NG Plugin Sandbox installer (text / local path / HTTPS URL), probe & direct room launch
/// - Persisted SSRF proxy presets & Stealth Private Space Vault.
class SettingsScreen extends StatefulWidget {
  const SettingsScreen({
    super.key,
    required this.policy,
    required this.isTvMode,
    required this.themeMode,
    required this.onThemeModeChanged,
    required this.onPolicyChanged,
    required this.onTvModePreviewChanged,
    this.client,
    this.coreVersion,
    this.appFilesDir,
    this.nativeConnected = false,
    this.vaultRevision = 0,
    this.aesthetic = PrismAesthetic.obsidianCinema,
    this.uiPreferences = const PrismUiPreferences(),
    this.onUiPreferencesChanged,
    this.onAestheticChanged,
    this.activeRecordings = const [],
    this.onOpenChannel,
    this.onTriggerBackupImport,
    this.onFollowsChanged,
    this.onRecordingsChanged,
    this.onNotify,
    this.onProxyPresetChanged,
    this.translationService,
  });

  final ContentFilterPolicy policy;
  final bool isTvMode;
  final ThemeMode themeMode;
  final ValueChanged<ThemeMode> onThemeModeChanged;
  final ValueChanged<ContentFilterPolicy> onPolicyChanged;
  final ValueChanged<bool> onTvModePreviewChanged;
  final PrismCoreClient? client;
  final String? coreVersion;
  final String? appFilesDir;
  final bool nativeConnected;
  final int vaultRevision;
  final PrismAesthetic aesthetic;
  final PrismUiPreferences uiPreferences;
  final ValueChanged<PrismUiPreferences>? onUiPreferencesChanged;
  final ValueChanged<PrismAesthetic>? onAestheticChanged;
  final List<String> activeRecordings;
  final ValueChanged<LiveCardItem>? onOpenChannel;
  final VoidCallback? onTriggerBackupImport;
  final VoidCallback? onFollowsChanged;
  final VoidCallback? onRecordingsChanged;
  final ValueChanged<String>? onNotify;
  final void Function(
    NetworkProxyPreset preset,
    String? proxyUrl, {
    String? routingMode,
  })?
  onProxyPresetChanged;
  final LiveTranslationService? translationService;

  @override
  State<SettingsScreen> createState() => _SettingsScreenState();
}

class _SettingsScreenState extends State<SettingsScreen> {
  late NetworkProxyPreset _proxyPreset = _presetFromName(
    widget.uiPreferences.proxyPreset,
  );
  late String _proxyRoutingMode = widget.uiPreferences.proxyRoutingMode;
  late String _customProxyUrl = widget.uiPreferences.customProxyUrl;
  late String _lastSubscriptionUrl = widget.uiPreferences.lastSubscriptionUrl;
  bool _showAllPassports = false;
  List<AccountSessionMetaDto> _authSessions = const [];
  List<PluginRecordDto> _plugins = const [];
  List<WatchHistoryEntryDto> _recentHistory = const [];
  List<_SavedRecordingFile> _savedRecordings = const [];
  bool _hasMoreHistory = false;
  int _iptvSubCount = 0;
  final Map<String, RelayStatsDto> _recordingStats = {};

  static const _requiredAuthPlatforms = {
    'xiaohongshu',
    'chzzk',
    'fc2live',
    'niconico',
  };

  /// Complete 15 built-in auth platforms matching `crates/prism-core/src/auth.rs`.
  static const _passportPlatforms = [
    ('bilibili', 'Bilibili'),
    ('douyu', '斗鱼'),
    ('huya', '虎牙'),
    ('douyin', '抖音'),
    ('kuaishou', '快手'),
    ('xiaohongshu', '小红书'),
    ('twitch', 'Twitch'),
    ('youtube', 'YouTube'),
    ('kick', 'Kick'),
    ('soop', 'SOOP'),
    ('chzzk', 'CHZZK'),
    ('niconico', 'Niconico'),
    ('pandalive', 'PandaLive'),
    ('twitcasting', 'TwitCasting'),
    ('fc2live', 'FC2 Live'),
  ];

  static NetworkProxyPreset _presetFromName(String name) => switch (name) {
    'system' => NetworkProxyPreset.system,
    'direct' => NetworkProxyPreset.direct,
    _ => NetworkProxyPreset.transparent,
  };

  static String _routingModeLabel(String mode) => switch (mode) {
    'global_proxy' => '全局代理',
    'direct' => '全部直连',
    _ => '国内直连·海外代理',
  };

  @override
  void initState() {
    super.initState();
    _refreshVaultState();
  }

  @override
  void didUpdateWidget(covariant SettingsScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.uiPreferences.proxyPreset !=
            widget.uiPreferences.proxyPreset ||
        oldWidget.uiPreferences.proxyRoutingMode !=
            widget.uiPreferences.proxyRoutingMode ||
        oldWidget.uiPreferences.customProxyUrl !=
            widget.uiPreferences.customProxyUrl ||
        oldWidget.uiPreferences.lastSubscriptionUrl !=
            widget.uiPreferences.lastSubscriptionUrl) {
      _proxyPreset = _presetFromName(widget.uiPreferences.proxyPreset);
      _proxyRoutingMode = widget.uiPreferences.proxyRoutingMode;
      _customProxyUrl = widget.uiPreferences.customProxyUrl;
      _lastSubscriptionUrl = widget.uiPreferences.lastSubscriptionUrl;
    }
    if (oldWidget.client != widget.client ||
        oldWidget.appFilesDir != widget.appFilesDir ||
        oldWidget.vaultRevision != widget.vaultRevision ||
        oldWidget.policy.allowNsfw != widget.policy.allowNsfw ||
        oldWidget.isTvMode != widget.isTvMode ||
        oldWidget.activeRecordings.length != widget.activeRecordings.length) {
      _refreshVaultState();
    }
  }

  Future<List<_SavedRecordingFile>> _scanSavedRecordings() async {
    final filesDir = widget.appFilesDir;
    if (filesDir == null || filesDir.trim().isEmpty) return const [];
    final recDir = Directory('$filesDir${Platform.pathSeparator}recordings');
    try {
      if (!await recDir.exists()) return const [];
      const exts = {'.flv', '.ts', '.mp4', '.m4s', '.mkv'};
      final items = <_SavedRecordingFile>[];
      final entities = await recDir.list(followLinks: false).toList();
      for (final entity in entities) {
        if (entity is! File) continue;
        final lower = entity.path.toLowerCase();
        if (!exts.any(lower.endsWith)) continue;
        final stat = await entity.stat();
        final name = entity.path.split(Platform.pathSeparator).last;
        items.add(
          _SavedRecordingFile(
            name: name,
            path: entity.path,
            sizeBytes: stat.size,
            modifiedAt: stat.modified,
          ),
        );
      }
      items.sort((a, b) => b.modifiedAt.compareTo(a.modifiedAt));
      return items;
    } on Object {
      return const [];
    }
  }

  Future<void> _refreshVaultState() async {
    final c = widget.client;
    final savedFiles = await _scanSavedRecordings();
    if (c == null) {
      if (!mounted) return;
      setState(() => _savedRecordings = savedFiles);
      return;
    }
    try {
      List<AccountSessionMetaDto> sessions = const [];
      try {
        sessions = await c.listAuthSessions();
      } on Object {
        // Vault may be unconfigured on preview targets.
      }
      final plugins = await c.listPlugins(
        includePrivate: widget.policy.allowNsfw,
        isTvMode: widget.isTvMode,
      );
      final subs = await c.listIptvSubscriptions(
        policy: widget.policy,
        isTvMode: widget.isTvMode,
      );
      final histPage = await c.listHistoryPage(limit: 5);
      final stats = <String, RelayStatsDto>{};
      for (final sid in widget.activeRecordings) {
        final s = await c.getRelayStats(sid);
        if (s != null) stats[sid] = s;
      }
      if (!mounted) return;
      setState(() {
        _authSessions = sessions;
        _plugins = plugins;
        _iptvSubCount = subs.length;
        _recentHistory = histPage.items;
        _hasMoreHistory = histPage.hasMore;
        _savedRecordings = savedFiles;
        _recordingStats
          ..clear()
          ..addAll(stats);
      });
    } on Object {
      if (mounted) {
        setState(() => _savedRecordings = savedFiles);
      }
    }
  }

  Future<void> _openPassportSheet(String platformId, String displayName) async {
    final c = widget.client;
    AuthLoginSpecDto? spec;
    if (c != null) {
      try {
        spec = await c.getAuthLoginSpec(platformId);
      } on Object {
        spec = null;
      }
    }
    if (!mounted) return;
    final hasStoredSession = _authSessions.any(
      (s) => s.platformId.toLowerCase() == platformId.toLowerCase(),
    );

    await showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (_) => _PassportSheet(
        client: c,
        platformId: platformId,
        displayName: displayName,
        spec: spec,
        hasStoredSession: hasStoredSession,
        onChanged: _refreshVaultState,
        onNotify: widget.onNotify,
      ),
    );
  }

  void _openWatchHistorySheet() {
    final c = widget.client;
    if (c == null) return;
    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (ctx) => _WatchHistorySheet(
        client: c,
        onOpenRoom: (entry) {
          Navigator.of(ctx).pop();
          widget.onOpenChannel?.call(
            LiveCardItem(
              platformId: entry.platformId,
              roomId: entry.roomId,
              platformLabel: entry.platformId.toUpperCase(),
              title: entry.title.isEmpty
                  ? '${entry.platformId}:${entry.roomId}'
                  : entry.title,
              creatorName: entry.creatorName.isEmpty
                  ? entry.roomId
                  : entry.creatorName,
              domain: ContentDomainKind.custom,
              aspect: AspectProfile.landscape16x9,
              isFollowed: false,
            ),
          );
        },
        onNotify: widget.onNotify,
      ),
    ).whenComplete(_refreshVaultState);
  }

  Future<void> _openPluginProbeDialog(PluginRecordDto plugin) async {
    await showDialog<void>(
      context: context,
      builder: (_) => _PluginProbeDialog(
        plugin: plugin,
        client: widget.client,
        policy: widget.policy,
        isTvMode: widget.isTvMode,
      ),
    );
  }

  static String _translationEngineLabel(String engine) => switch (engine) {
    'offline_mlkit' => '本机离线',
    'cloud_byok' => '云端接口',
    _ => '自动混合',
  };

  void _openNetworkSheet() {
    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (_) => _NetworkProxySheet(
        client: widget.client,
        initialPreset: _proxyPreset,
        initialRoutingMode: _proxyRoutingMode,
        initialCustomUrl: _customProxyUrl,
        initialSubscriptionUrl: _lastSubscriptionUrl,
        onNotify: widget.onNotify,
        onApply: (preset, entered, routingMode, subUrl) {
          final persistedSub =
              subUrl.startsWith('https://') || subUrl.startsWith('http://')
              ? subUrl
              : _lastSubscriptionUrl;
          final effectiveRouting = preset == NetworkProxyPreset.direct
              ? 'direct'
              : routingMode;
          final nextPrefs = widget.uiPreferences.copyWith(
            proxyPreset: preset.name,
            proxyRoutingMode: effectiveRouting,
            customProxyUrl: entered,
            lastSubscriptionUrl: persistedSub,
          );
          setState(() {
            _proxyPreset = preset;
            _proxyRoutingMode = effectiveRouting;
            _customProxyUrl = entered;
            _lastSubscriptionUrl = persistedSub;
          });
          widget.onUiPreferencesChanged?.call(nextPrefs);
          widget.onProxyPresetChanged?.call(
            preset,
            nextPrefs.effectiveProxyUrl(),
            routingMode: effectiveRouting,
          );
          widget.onNotify?.call(
            '网络策略已切换：${_routingModeLabel(effectiveRouting)} · ${preset.label}',
          );
        },
      ),
    );
  }

  void _openTranslationSheet() {
    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (_) => _TranslationSettingsSheet(
        initialPrefs: widget.uiPreferences.translation,
        client: widget.client,
        proxyUrl: widget.uiPreferences.effectiveProxyUrl(),
        service: widget.translationService,
        onNotify: widget.onNotify,
        onChanged: (next) {
          widget.onUiPreferencesChanged?.call(
            widget.uiPreferences.copyWith(translation: next),
          );
        },
      ),
    );
  }

  void _openChannelsSheet() {
    final p = PrismPalette.of(context);
    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (ctx) => SafeArea(
        child: Padding(
          padding: const EdgeInsets.fromLTRB(10, 0, 10, 10),
          child: SizedBox(
            height:
                MediaQuery.sizeOf(ctx).height *
                (_iptvSubCount == 0 ? 0.50 : 0.84),
            child: PrismOpticalSurface(
              color: p.canvas,
              radius: PrismTheme.sheetRadius,
              elevatedShadow: true,
              child: Column(
                children: [
                  Padding(
                    padding: const EdgeInsets.fromLTRB(16, 10, 8, 2),
                    child: Row(
                      children: [
                        const Spacer(),
                        _SheetHandle(color: p.textMuted),
                        const Spacer(),
                        IconButton(
                          visualDensity: VisualDensity.compact,
                          tooltip: '关闭',
                          icon: Icon(
                            Icons.close_rounded,
                            size: 19,
                            color: p.textMuted,
                          ),
                          onPressed: () => Navigator.of(ctx).pop(),
                        ),
                      ],
                    ),
                  ),
                  Expanded(
                    child: ClipRRect(
                      borderRadius: const BorderRadius.vertical(
                        bottom: Radius.circular(PrismTheme.sheetRadius),
                      ),
                      child: ChannelsScreen(
                        client: widget.client,
                        policy: widget.policy,
                        isTvMode: widget.isTvMode,
                        onNotify: widget.onNotify,
                        favoriteUrls: widget.uiPreferences.favoriteIptvUrls,
                        onToggleFavoriteUrl: (streamUrl) {
                          final cur = [...widget.uiPreferences.favoriteIptvUrls];
                          final removed = cur.remove(streamUrl);
                          if (!removed) cur.insert(0, streamUrl);
                          widget.onUiPreferencesChanged?.call(
                            widget.uiPreferences.copyWith(favoriteIptvUrls: cur),
                          );
                        },
                        onOpenChannel: (item) {
                          Navigator.of(ctx).pop();
                          widget.onOpenChannel?.call(item);
                        },
                        onOpenSettings: () => Navigator.of(ctx).pop(),
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    ).whenComplete(_refreshVaultState);
  }

  static const _pluginManifestTemplate = '''{
  "id": "custom_site",
  "name": "自定义扩展站点",
  "version": "0.1.0",
  "author": "local",
  "domains": [{ "kind": "custom", "value": "general" }],
  "content_rating": "general",
  "allowed_hosts": ["example.com"],
  "auth_spec": {
    "platform_id": "custom_site",
    "login_url": "https://example.com/login",
    "cookie_domains": ["example.com"],
    "required_cookie_names": ["sessionid"],
    "success_url_hints": ["https://example.com/"],
    "user_agent": "Mozilla/5.0",
    "private_mode_required": false
  },
  "script_sha256_hex": "<填入 script.js 的 SHA-256>",
  "signature_hex": ""
}''';

  static const _pluginScriptTemplate = '''globalThis.getRoomInfo = (roomId) => {
  return { room_id: roomId, title: roomId, creator_name: roomId, is_live: true, content_rating: "general" };
};
globalThis.getPlayResolution = (roomId) => {
  return {
    applied_quality_id: "auto",
    qualities: [{ id: "auto", label: "原画", sort_order: 100 }],
    lines: [{ line_id: "main", url: "https://example.com/" + roomId + ".m3u8", format: "hls", headers: {} }]
  };
};''';

  static String _sha256Hex(List<int> input) {
    const k = <int>[
      0x428a2f98,
      0x71374491,
      0xb5c0fbcf,
      0xe9b5dba5,
      0x3956c25b,
      0x59f111f1,
      0x923f82a4,
      0xab1c5ed5,
      0xd807aa98,
      0x12835b01,
      0x243185be,
      0x550c7dc3,
      0x72be5d74,
      0x80deb1fe,
      0x9bdc06a7,
      0xc19bf174,
      0xe49b69c1,
      0xefbe4786,
      0x0fc19dc6,
      0x240ca1cc,
      0x2de92c6f,
      0x4a7484aa,
      0x5cb0a9dc,
      0x76f988da,
      0x983e5152,
      0xa831c66d,
      0xb00327c8,
      0xbf597fc7,
      0xc6e00bf3,
      0xd5a79147,
      0x06ca6351,
      0x14292967,
      0x27b70a85,
      0x2e1b2138,
      0x4d2c6dfc,
      0x53380d13,
      0x650a7354,
      0x766a0abb,
      0x81c2c92e,
      0x92722c85,
      0xa2bfe8a1,
      0xa81a664b,
      0xc24b8b70,
      0xc76c51a3,
      0xd192e819,
      0xd6990624,
      0xf40e3585,
      0x106aa070,
      0x19a4c116,
      0x1e376c08,
      0x2748774c,
      0x34b0bcb5,
      0x391c0cb3,
      0x4ed8aa4a,
      0x5b9cca4f,
      0x682e6ff3,
      0x748f82ee,
      0x78a5636f,
      0x84c87814,
      0x8cc70208,
      0x90befffa,
      0xa4506ceb,
      0xbef9a3f7,
      0xc67178f2,
    ];
    int rotr(int x, int n) => ((x >> n) | (x << (32 - n))) & 0xffffffff;

    var h0 = 0x6a09e667;
    var h1 = 0xbb67ae85;
    var h2 = 0x3c6ef372;
    var h3 = 0xa54ff53a;
    var h4 = 0x510e527f;
    var h5 = 0x9b05688c;
    var h6 = 0x1f83d9ab;
    var h7 = 0x5be0cd19;

    final bitLen = input.length * 8;
    final msg = List<int>.from(input)..add(0x80);
    while ((msg.length % 64) != 56) {
      msg.add(0);
    }
    for (var i = 7; i >= 0; i--) {
      msg.add((bitLen >> (i * 8)) & 0xff);
    }
    final w = List<int>.filled(64, 0);
    for (var off = 0; off < msg.length; off += 64) {
      for (var i = 0; i < 16; i++) {
        w[i] =
            ((msg[off + i * 4] << 24) |
                (msg[off + i * 4 + 1] << 16) |
                (msg[off + i * 4 + 2] << 8) |
                msg[off + i * 4 + 3]) &
            0xffffffff;
      }
      for (var i = 16; i < 64; i++) {
        final s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >> 3);
        final s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >> 10);
        w[i] = (w[i - 16] + s0 + w[i - 7] + s1) & 0xffffffff;
      }
      var a = h0, b = h1, c = h2, d = h3, e = h4, f = h5, g = h6, h = h7;
      for (var i = 0; i < 64; i++) {
        final s1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
        final ch = (e & f) ^ ((~e & 0xffffffff) & g);
        final temp1 = (h + s1 + ch + k[i] + w[i]) & 0xffffffff;
        final s0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
        final maj = (a & b) ^ (a & c) ^ (b & c);
        final temp2 = (s0 + maj) & 0xffffffff;
        h = g;
        g = f;
        f = e;
        e = (d + temp1) & 0xffffffff;
        d = c;
        c = b;
        b = a;
        a = (temp1 + temp2) & 0xffffffff;
      }
      h0 = (h0 + a) & 0xffffffff;
      h1 = (h1 + b) & 0xffffffff;
      h2 = (h2 + c) & 0xffffffff;
      h3 = (h3 + d) & 0xffffffff;
      h4 = (h4 + e) & 0xffffffff;
      h5 = (h5 + f) & 0xffffffff;
      h6 = (h6 + g) & 0xffffffff;
      h7 = (h7 + h) & 0xffffffff;
    }
    return [
      h0,
      h1,
      h2,
      h3,
      h4,
      h5,
      h6,
      h7,
    ].map((v) => v.toRadixString(16).padLeft(8, '0')).join();
  }

  String _prepareManifestSha(
    String manifestRaw,
    Uint8List scriptBytes,
    bool allowUnsigned,
  ) {
    if (!allowUnsigned) return manifestRaw;
    final decoded = jsonDecode(manifestRaw);
    if (decoded is Map<String, Object?>) {
      final existing = decoded['script_sha256_hex']?.toString().trim() ?? '';
      if (existing.isEmpty || existing.startsWith('<') || existing == 'auto') {
        decoded['script_sha256_hex'] = _sha256Hex(scriptBytes);
        return jsonEncode(decoded);
      }
    }
    return manifestRaw;
  }

  Future<void> _openPluginDirectOpenDialog(PluginRecordDto plugin) async {
    final target = await showDialog<String>(
      context: context,
      builder: (_) => _PluginDirectOpenDialog(pluginName: plugin.name),
    );
    final raw = target?.trim() ?? '';
    if (raw.isEmpty || !mounted) return;
    final resolved = await widget.client?.resolveLiveInput(raw);
    final roomId = resolved?.roomId ?? raw;
    final platformId = resolved?.platformId ?? plugin.id;
    widget.onOpenChannel?.call(
      LiveCardItem(
        platformId: platformId,
        roomId: roomId,
        platformLabel: plugin.name.toUpperCase(),
        title: '${plugin.name} · $roomId',
        creatorName: plugin.name,
        domain: ContentDomainKind.custom,
        aspect: AspectProfile.landscape16x9,
        contentRating: plugin.contentRating,
        isFollowed: false,
      ),
    );
  }

  void _openImportPluginSheet() {
    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (_) => _ImportPluginSheet(
        client: widget.client,
        policy: widget.policy,
        isTvMode: widget.isTvMode,
        manifestTemplate: _pluginManifestTemplate,
        scriptTemplate: _pluginScriptTemplate,
        prepareManifestSha: _prepareManifestSha,
        onInstalled: (name) async {
          await _refreshVaultState();
          widget.onFollowsChanged?.call();
          widget.onNotify?.call('已安装并启用插件：$name');
        },
        onNotify: widget.onNotify,
      ),
    );
  }

  List<(String, String)> get _mergedPassportPlatforms {
    final seen = <String>{};
    final out = <(String, String)>[];
    for (final plat in _passportPlatforms) {
      if (seen.add(plat.$1)) out.add(plat);
    }
    for (final pl in _plugins) {
      if (pl.authSpec != null && seen.add(pl.id)) {
        out.add((pl.id, '${pl.name}（插件）'));
      }
    }
    return out;
  }

  void _openBackupImportSheet() {
    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (_) => _BackupImportSheet(
        client: widget.client,
        policy: widget.policy,
        isTvMode: widget.isTvMode,
        appFilesDir: widget.appFilesDir,
        uiPreferences: widget.uiPreferences,
        onUiPreferencesChanged: widget.onUiPreferencesChanged,
        onTriggerBackupImport: widget.onTriggerBackupImport,
        onFollowsChanged: widget.onFollowsChanged,
        onNotify: widget.onNotify,
      ),
    );
  }

  static String _shortCoreVersion(String? raw) {
    final v = (raw ?? 'v6').trim();
    if (v.isEmpty) return 'v6';
    final noPre = v.split('-').first;
    return noPre.startsWith('v') ? noPre : 'v$noPre';
  }

  Future<bool> _promptInAppPinDialog({required bool isSetup}) async {
    final storedHash = isSetup
        ? null
        : await widget.client?.getAppSecret('private_space_pin_hash');
    if (!mounted) return false;

    final verified = await showDialog<bool>(
      context: context,
      builder: (_) => _PrivateSpacePinDialog(
        isSetup: isSetup,
        storedHash: storedHash,
        client: widget.client,
      ),
    );
    return verified == true;
  }

  Future<void> _togglePrivateSpace() async {
    HapticFeedback.mediumImpact();
    if (widget.policy.allowNsfw) {
      widget.onPolicyChanged(widget.policy.copyWith(allowNsfw: false));
      widget.onNotify?.call('私密空间已清屏锁定');
      return;
    }

    final authStatus = await PrismPlatformBridge.authenticatePrivateSpace();
    if (!mounted) return;
    if (authStatus == 'cancelled') {
      widget.onNotify?.call('已取消身份验证');
      return;
    }
    var unlocked = authStatus == 'authenticated';
    if (!unlocked) {
      final existingHash = await widget.client?.getAppSecret(
        'private_space_pin_hash',
      );
      if (!mounted) return;
      unlocked = await _promptInAppPinDialog(
        isSetup: existingHash == null || existingHash.isEmpty,
      );
    }
    if (!mounted || !unlocked) return;
    widget.onPolicyChanged(widget.policy.copyWith(allowNsfw: true));
    widget.onNotify?.call('私密空间已解锁 · 顶栏可一键隐身');
  }

  String _formatBytes(int bytes) {
    if (bytes >= 1024 * 1024) {
      return '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MB';
    }
    if (bytes >= 1024) {
      return '${(bytes / 1024).toStringAsFixed(0)} KB';
    }
    return '$bytes B';
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    final topPad = MediaQuery.paddingOf(context).top;
    final recList = widget.activeRecordings;
    final shortVer = _shortCoreVersion(widget.coreVersion);
    final statusBadge = widget.nativeConnected
        ? '核心已就绪 · $shortVer'
        : '离线预览 · $shortVer';
    final allPassports = _mergedPassportPlatforms;
    final displayedPassports = _showAllPassports
        ? allPassports
        : allPassports.take(6).toList();

    return Stack(
      children: [
        ListView(
      key: const PageStorageKey<String>('vault_v3_scroll'),
      padding: EdgeInsets.fromLTRB(16, topPad + 16, 16, 168),
      children: [
        // Editorial header + live Rust core status pill
        Row(
          mainAxisAlignment: MainAxisAlignment.spaceBetween,
          crossAxisAlignment: CrossAxisAlignment.end,
          children: [
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    'STUDIO & VAULT',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: p.textMuted,
                      fontSize: 11,
                      fontWeight: FontWeight.w700,
                      letterSpacing: 1.6,
                    ),
                  ),
                  const SizedBox(height: 2),
                  Text(
                    '片库与中继',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: Theme.of(context).textTheme.headlineMedium,
                  ),
                ],
              ),
            ),
            const SizedBox(width: 8),
            Flexible(
              child: Container(
                padding: const EdgeInsets.symmetric(
                  horizontal: 10,
                  vertical: 5,
                ),
                decoration: BoxDecoration(
                  color: p.pillIdleBg,
                  borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
                  border: Border.all(color: p.specularBorder),
                ),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Container(
                      width: 6.5,
                      height: 6.5,
                      decoration: BoxDecoration(
                        shape: BoxShape.circle,
                        color: widget.nativeConnected ? p.okGreen : p.warnAmber,
                      ),
                    ),
                    const SizedBox(width: 6),
                    Flexible(
                      child: Text(
                        statusBadge,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 11,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ],
        ),
        const SizedBox(height: 18),

        // 1. Flagship Aesthetic Switcher Card
        PrismOpticalSurface(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Icon(Icons.palette_outlined, size: 17, color: p.textPrimary),
                  const SizedBox(width: 8),
                  Text(
                    '视觉基调',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 14.5,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              Row(
                children: [
                  for (final item in PrismAesthetic.values) ...[
                    Expanded(
                      child: ExpressivePressable(
                        pressedScale: 0.94,
                        onTap: () => widget.onAestheticChanged?.call(item),
                        child: AnimatedContainer(
                          duration: const Duration(milliseconds: 180),
                          height: 40,
                          alignment: Alignment.center,
                          decoration: BoxDecoration(
                            color: widget.aesthetic == item
                                ? p.pillActiveBg
                                : p.pillIdleBg,
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                          ),
                          child: Text(
                            item.label,
                            style: TextStyle(
                              color: widget.aesthetic == item
                                  ? p.pillActiveFg
                                  : p.pillIdleFg,
                              fontSize: 12.5,
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                        ),
                      ),
                    ),
                    if (item != PrismAesthetic.values.last)
                      const SizedBox(width: 8),
                  ],
                ],
              ),
            ],
          ),
        ),
        const SizedBox(height: 12),

        // 2. Zero-Copy Recording Telemetry Card (live relay stats)
        PrismOpticalSurface(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Row(
                    children: [
                      Container(
                        width: 8,
                        height: 8,
                        decoration: BoxDecoration(
                          color: recList.isEmpty ? p.textMuted : p.liveRed,
                          shape: BoxShape.circle,
                        ),
                      ),
                      const SizedBox(width: 8),
                      Text(
                        '零拷贝录制舱',
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 14.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                    ],
                  ),
                  Text(
                    '${recList.length} 路录制中 · 0% 重编码',
                    style: TextStyle(
                      color: p.textMuted,
                      fontSize: 11.5,
                      fontFeatures: PrismTheme.tabularFeatures,
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              if (recList.isEmpty && _savedRecordings.isEmpty)
                Container(
                  width: double.infinity,
                  padding: const EdgeInsets.all(12),
                  decoration: BoxDecoration(
                    color: p.pillIdleBg,
                    borderRadius: BorderRadius.circular(18),
                  ),
                  child: Text(
                    '当前无活跃或已存录制；在首页卡片展开「••• → 直录」或进入直播舞台点击「直录」即可启动零拷贝落盘。',
                    style: TextStyle(color: p.textMuted, fontSize: 12),
                  ),
                ),
              for (final sid in recList) ...[
                Container(
                  margin: const EdgeInsets.only(bottom: 8),
                  padding: const EdgeInsets.all(12),
                  decoration: BoxDecoration(
                    color: p.pillIdleBg,
                    borderRadius: BorderRadius.circular(18),
                  ),
                  child: Row(
                    children: [
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(
                              sid,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                color: p.textPrimary,
                                fontSize: 13,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                            const SizedBox(height: 3),
                            Text(
                              _recordingStats[sid] != null
                                  ? '${_recordingStats[sid]!.activeLineId} · ${_formatBytes(_recordingStats[sid]!.bytesTransferred)} · 切线 ${_recordingStats[sid]!.failoverCount}'
                                  : 'Rust StreamTee 直写中',
                              style: TextStyle(
                                color: p.textMuted,
                                fontSize: 11.5,
                                fontFeatures: PrismTheme.tabularFeatures,
                              ),
                            ),
                          ],
                        ),
                      ),
                      const SizedBox(width: 8),
                      ExpressivePressable(
                        pressedScale: 0.92,
                        onTap: () async {
                          await widget.client?.stopZeroCopyRecord(sid);
                          widget.onRecordingsChanged?.call();
                          widget.onNotify?.call('已停止录制：$sid');
                          await _refreshVaultState();
                        },
                        child: Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 12,
                            vertical: 7,
                          ),
                          decoration: BoxDecoration(
                            color: p.cardElevated,
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                            border: Border.all(color: p.specularBorder),
                          ),
                          child: Text(
                            '停止',
                            style: TextStyle(
                              color: p.textPrimary,
                              fontSize: 12,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                        ),
                      ),
                    ],
                  ),
                ),
              ],
              if (_savedRecordings.isNotEmpty) ...[
                Padding(
                  padding: const EdgeInsets.only(top: 6, bottom: 8),
                  child: Text(
                    '已落盘文件（${_savedRecordings.length}）',
                    style: TextStyle(
                      color: p.textMuted,
                      fontSize: 11.5,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                ),
                for (final file in _savedRecordings) ...[
                  Container(
                    margin: const EdgeInsets.only(bottom: 8),
                    padding: const EdgeInsets.all(12),
                    decoration: BoxDecoration(
                      color: p.pillIdleBg,
                      borderRadius: BorderRadius.circular(18),
                    ),
                    child: Row(
                      children: [
                        Expanded(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              Text(
                                file.name,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: TextStyle(
                                  color: p.textPrimary,
                                  fontSize: 12.5,
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                              const SizedBox(height: 2),
                              Text(
                                '${_formatBytes(file.sizeBytes)} · ${file.modifiedAt.month}/${file.modifiedAt.day} ${file.modifiedAt.hour.toString().padLeft(2, '0')}:${file.modifiedAt.minute.toString().padLeft(2, '0')}',
                                style: TextStyle(
                                  color: p.textMuted,
                                  fontSize: 11,
                                  fontFeatures: PrismTheme.tabularFeatures,
                                ),
                              ),
                            ],
                          ),
                        ),
                        TextButton(
                          onPressed: () {
                            widget.onOpenChannel?.call(
                              LiveCardItem(
                                platformId: 'local_recording',
                                roomId: file.name,
                                platformLabel: '本地录制',
                                title: file.name,
                                creatorName: '本地零拷贝录制',
                                domain: ContentDomainKind.custom,
                                aspect: AspectProfile.landscape16x9,
                                isLive: false,
                                streamUrl: file.path,
                                specBadge: 'LOCAL',
                                isFollowed: false,
                              ),
                            );
                          },
                          child: const Text('回放'),
                        ),
                        TextButton(
                          onPressed: () async {
                            try {
                              await File(file.path).delete();
                              await _refreshVaultState();
                              widget.onNotify?.call('已删除录制文件：${file.name}');
                            } on Object catch (e) {
                              widget.onNotify?.call('删除失败：$e');
                            }
                          },
                          child: Text('删除', style: TextStyle(color: p.liveRed)),
                        ),
                      ],
                    ),
                  ),
                ],
              ],
            ],
          ),
        ),
        const SizedBox(height: 12),

        // 3. Watch History Entry Card
        ExpressivePressable(
          onTap: _openWatchHistorySheet,
          child: PrismOpticalSurface(
            padding: const EdgeInsets.all(16),
            child: Row(
              children: [
                Icon(Icons.history_rounded, size: 21, color: p.textPrimary),
                const SizedBox(width: 12),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        '观看足迹',
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 14.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        _recentHistory.isEmpty
                            ? '暂无观看记录 · 进入直播间自动记录时长'
                            : '最近观看：${_recentHistory.first.creatorName} · ${_recentHistory.first.title}',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(color: p.textMuted, fontSize: 12),
                      ),
                    ],
                  ),
                ),
                const SizedBox(width: 8),
                Text(
                  _recentHistory.isEmpty
                      ? '查看'
                      : '${_recentHistory.length}${_hasMoreHistory ? '+' : ''} 条',
                  style: TextStyle(
                    color: p.textMuted,
                    fontSize: 12,
                    fontWeight: FontWeight.w600,
                    fontFeatures: PrismTheme.tabularFeatures,
                  ),
                ),
                const SizedBox(width: 4),
                Icon(Icons.chevron_right_rounded, color: p.textMuted),
              ],
            ),
          ),
        ),
        const SizedBox(height: 12),

        // 4. Encrypted Passports Card (All 13 Built-in Auth Platforms + Plugins)
        PrismOpticalSurface(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Text(
                    '站点通行证（本机加密）',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 14.5,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  Text(
                    '已存 ${_authSessions.length} 个',
                    style: TextStyle(color: p.textMuted, fontSize: 12),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              for (final plat in displayedPassports) ...[
                Builder(
                  builder: (_) {
                    final match = _authSessions
                        .where((s) => s.platformId == plat.$1)
                        .toList();
                    final status = match.isNotEmpty
                        ? match.first.status
                        : AuthSessionStatus.missing;
                    final authRequired = _requiredAuthPlatforms.contains(
                      plat.$1.toLowerCase(),
                    );
                    final (dotColor, trailing, highlight) = switch (status) {
                      AuthSessionStatus.valid => (p.okGreen, '会话有效', null),
                      AuthSessionStatus.expiringSoon => (
                        p.warnAmber,
                        '即将过期',
                        p.warnAmber,
                      ),
                      AuthSessionStatus.expired => (
                        p.liveRed,
                        '已过期 · 重新验证',
                        p.liveRed,
                      ),
                      AuthSessionStatus.missing =>
                        authRequired
                            ? (p.warnAmber, '建议验证 →', p.warnAmber)
                            : (p.textMuted, '免登可用 · 登录 →', null),
                    };
                    return Padding(
                      padding: const EdgeInsets.only(bottom: 8),
                      child: _PassportRow(
                        dotColor: dotColor,
                        title: plat.$2,
                        trailing: trailing,
                        highlightColor: highlight,
                        onTap: () => _openPassportSheet(plat.$1, plat.$2),
                      ),
                    );
                  },
                ),
              ],
              if (allPassports.length > 6)
                Center(
                  child: TextButton(
                    onPressed: () =>
                        setState(() => _showAllPassports = !_showAllPassports),
                    child: Text(
                      _showAllPassports
                          ? '收起其余站点'
                          : '展开全部 ${allPassports.length} 站通行证',
                      style: TextStyle(
                        color: p.textMuted,
                        fontSize: 12,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                  ),
                ),
            ],
          ),
        ),
        const SizedBox(height: 12),

        // 5. Quick Utility Grid: IPTV EPG + v5 Migration
        Row(
          children: [
            Expanded(
              child: ExpressivePressable(
                onTap: _openChannelsSheet,
                child: PrismOpticalSurface(
                  padding: const EdgeInsets.all(14),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Icon(
                        Icons.live_tv_rounded,
                        size: 20,
                        color: p.textPrimary,
                      ),
                      const SizedBox(height: 10),
                      Text(
                        'IPTV 与节目单',
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 13.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        '$_iptvSubCount 个订阅源 · EPG',
                        style: TextStyle(color: p.textMuted, fontSize: 12),
                      ),
                    ],
                  ),
                ),
              ),
            ),
            const SizedBox(width: 12),
            Expanded(
              child: ExpressivePressable(
                onTap: _openBackupImportSheet,
                child: PrismOpticalSurface(
                  padding: const EdgeInsets.all(14),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Icon(Icons.bolt_rounded, size: 20, color: p.textPrimary),
                      const SizedBox(height: 10),
                      Text(
                        'v5 备份迁移',
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 13.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        '导入与导出本机记录',
                        style: TextStyle(color: p.textMuted, fontSize: 12),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ],
        ),
        const SizedBox(height: 12),

        // 6. Installed Plugins & Local Importer (QuickJS-NG Sandbox)
        PrismOpticalSurface(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Expanded(
                    child: Text(
                      '扩展站点插件',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: p.textPrimary,
                        fontSize: 14.5,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ),
                  const SizedBox(width: 8),
                  ExpressivePressable(
                    pressedScale: 0.94,
                    onTap: _openImportPluginSheet,
                    child: Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 11,
                        vertical: 5,
                      ),
                      decoration: BoxDecoration(
                        color: p.pillActiveBg,
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
                      ),
                      child: Text(
                        '+ 导入插件',
                        style: TextStyle(
                          color: p.pillActiveFg,
                          fontSize: 11.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 8),
              if (_plugins.isEmpty)
                Text(
                  '暂未安装扩展插件，可导入本地扩展脚本以支持更多站点（私密插件仅在解锁「私密空间」后显示）。',
                  style: TextStyle(
                    color: p.textMuted,
                    fontSize: 12,
                    height: 1.45,
                  ),
                )
              else
                for (final pl in _plugins)
                  Padding(
                    padding: const EdgeInsets.only(top: 6),
                    child: Row(
                      children: [
                        Expanded(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              Text(
                                '${pl.name} · v${pl.version}',
                                style: TextStyle(
                                  color: p.textPrimary,
                                  fontSize: 13,
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                              Text(
                                pl.contentRating == ContentRating.nsfw
                                    ? '私密隔离 · ${pl.id}'
                                    : pl.id,
                                style: TextStyle(
                                  color: p.textMuted,
                                  fontSize: 11.5,
                                ),
                              ),
                            ],
                          ),
                        ),
                        if (pl.enabled)
                          TextButton(
                            onPressed: () =>
                                unawaited(_openPluginDirectOpenDialog(pl)),
                            child: const Text('直达'),
                          ),
                        IconButton(
                          tooltip: '沙盒探针测试',
                          icon: Icon(
                            Icons.science_outlined,
                            size: 18,
                            color: p.textPrimary,
                          ),
                          onPressed: () =>
                              unawaited(_openPluginProbeDialog(pl)),
                        ),
                        if (pl.authSpec != null)
                          IconButton(
                            tooltip: '配置通行证',
                            icon: Icon(
                              Icons.key_rounded,
                              size: 18,
                              color: p.warnAmber,
                            ),
                            onPressed: () => _openPassportSheet(pl.id, pl.name),
                          ),
                        IconButton(
                          tooltip: '删除插件',
                          icon: Icon(
                            Icons.delete_outline_rounded,
                            size: 18,
                            color: p.textMuted,
                          ),
                          onPressed: () async {
                            await widget.client?.deletePlugin(pl.id);
                            await widget.client?.loadPluginsFromStore(
                              policy: widget.policy,
                              isTvMode: widget.isTvMode,
                            );
                            await _refreshVaultState();
                            widget.onNotify?.call('已删除插件 ${pl.name}');
                          },
                        ),
                        Switch(
                          value: pl.enabled,
                          onChanged: (v) async {
                            await widget.client?.setPluginEnabled(
                              pl.id,
                              v,
                              policy: widget.policy,
                              isTvMode: widget.isTvMode,
                            );
                            await widget.client?.loadPluginsFromStore(
                              policy: widget.policy,
                              isTvMode: widget.isTvMode,
                            );
                            await _refreshVaultState();
                          },
                        ),
                      ],
                    ),
                  ),
            ],
          ),
        ),
        const SizedBox(height: 12),

        // 7. Network & SSRF Preset Row
        ExpressivePressable(
          onTap: _openNetworkSheet,
          child: PrismOpticalSurface(
            padding: const EdgeInsets.all(16),
            child: Row(
              children: [
                Icon(Icons.shield_outlined, size: 20, color: p.textPrimary),
                const SizedBox(width: 12),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        '网络防护 · ${_routingModeLabel(_proxyRoutingMode)}',
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 14,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        _customProxyUrl.isNotEmpty &&
                                _proxyPreset != NetworkProxyPreset.direct &&
                                _proxyRoutingMode != 'direct'
                            ? '${_proxyPreset.label} · 代理：$_customProxyUrl'
                            : (widget.uiPreferences.isSystemProxyMissingEnv
                                  ? '系统代理（当前未检测到环境变量，走直连）'
                                  : _proxyPreset.description),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(color: p.textMuted, fontSize: 12),
                      ),
                    ],
                  ),
                ),
                Icon(Icons.chevron_right_rounded, color: p.textMuted),
              ],
            ),
          ),
        ),
        const SizedBox(height: 12),

        // 7b. Live Subtitle & Danmaku Translation Card
        ExpressivePressable(
          pressedScale: 0.985,
          onTap: _openTranslationSheet,
          child: PrismOpticalSurface(
            padding: const EdgeInsets.all(16),
            child: Row(
              children: [
                Icon(Icons.translate_rounded, size: 20, color: p.textPrimary),
                const SizedBox(width: 12),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        '实时字幕与弹幕翻译',
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 14,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        widget.uiPreferences.translation.enabled
                            ? '已启用 · ${_translationEngineLabel(widget.uiPreferences.translation.engine)} · ${widget.uiPreferences.translation.displayMode == 'target_only' ? '仅译文' : (widget.uiPreferences.translation.targetOnTop ? '双语（译文在上）' : '双语（原文在上）')}'
                            : '未开启 · 支持本机离线与云端翻译',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(color: p.textMuted, fontSize: 12),
                      ),
                    ],
                  ),
                ),
                Icon(Icons.chevron_right_rounded, color: p.textMuted),
              ],
            ),
          ),
        ),
        const SizedBox(height: 12),

        // 8. Stealth Private Space Vault Card
        PrismOpticalSurface(
          padding: const EdgeInsets.all(16),
          child: Column(
            children: [
              Row(
                children: [
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          '私密空间（生物识别保护）',
                          style: TextStyle(
                            color: p.textPrimary,
                            fontSize: 14.5,
                            fontWeight: FontWeight.w700,
                          ),
                        ),
                        const SizedBox(height: 3),
                        Text(
                          widget.policy.allowNsfw
                              ? '已解锁 · 顶栏支持一键隐身，切后台自动锁定'
                              : '默认隐藏 · 支持系统生物识别 / 应用内 PIN 锁',
                          style: TextStyle(color: p.textMuted, fontSize: 12),
                        ),
                      ],
                    ),
                  ),
                  const SizedBox(width: 12),
                  ExpressivePressable(
                    pressedScale: 0.92,
                    onTap: _togglePrivateSpace,
                    child: Container(
                      height: 36,
                      padding: const EdgeInsets.symmetric(horizontal: 16),
                      alignment: Alignment.center,
                      decoration: BoxDecoration(
                        color: widget.policy.allowNsfw
                            ? p.liveRed
                            : p.pillActiveBg,
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
                      ),
                      child: Text(
                        widget.policy.allowNsfw ? '立即隐身' : '解锁',
                        style: TextStyle(
                          color: widget.policy.allowNsfw
                              ? Colors.white
                              : p.pillActiveFg,
                          fontSize: 12.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              Divider(color: p.divider, height: 1),
              if (widget.policy.allowNsfw)
                SwitchListTile(
                  contentPadding: EdgeInsets.zero,
                  title: Text(
                    '像素晶格防窥遮罩',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 13.5,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  subtitle: Text(
                    '仅遮罩私密频道封面，轻点后才揭开',
                    style: TextStyle(color: p.textMuted, fontSize: 12),
                  ),
                  value: widget.policy.blurNsfwThumbnails,
                  onChanged: (v) => widget.onPolicyChanged(
                    widget.policy.copyWith(blurNsfwThumbnails: v),
                  ),
                ),
              SwitchListTile(
                contentPadding: EdgeInsets.zero,
                title: Text(
                  '客厅大屏与电视安全锁 (TV 模式)',
                  style: TextStyle(
                    color: p.textPrimary,
                    fontSize: 13.5,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                subtitle: Text(
                  '放大焦点排版并强制隐藏所有私密频道与扩展源',
                  style: TextStyle(color: p.textMuted, fontSize: 12),
                ),
                value: widget.isTvMode,
                onChanged: widget.onTvModePreviewChanged,
              ),
            ],
          ),
        ),
      ],
    ),
        Positioned(
          top: 0,
          left: 0,
          right: 0,
          height: topPad + 18,
          child: IgnorePointer(
            child: DecoratedBox(
              decoration: BoxDecoration(
                gradient: LinearGradient(
                  begin: Alignment.topCenter,
                  end: Alignment.bottomCenter,
                  colors: [
                    p.canvas.withValues(alpha: 0.96),
                    p.canvas.withValues(alpha: 0.0),
                  ],
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }
}

/// Cursor-paginated Watch History Bottom Sheet.
class _WatchHistorySheet extends StatefulWidget {
  const _WatchHistorySheet({
    required this.client,
    required this.onOpenRoom,
    this.onNotify,
  });

  final PrismCoreClient client;
  final ValueChanged<WatchHistoryEntryDto> onOpenRoom;
  final ValueChanged<String>? onNotify;

  @override
  State<_WatchHistorySheet> createState() => _WatchHistorySheetState();
}

class _WatchHistorySheetState extends State<_WatchHistorySheet> {
  List<WatchHistoryEntryDto> _entries = const [];
  PageCursorDto? _nextCursor;
  bool _hasMore = false;
  bool _loading = true;
  bool _loadingMore = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    unawaited(_loadFirstPage());
  }

  Future<void> _loadFirstPage() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final page = await widget.client.listHistoryPage(limit: 20);
      if (!mounted) return;
      setState(() {
        _entries = page.items;
        _nextCursor = page.nextCursor;
        _hasMore = page.hasMore;
        _loading = false;
      });
    } on Object catch (e) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _error = e is AppErrorDto ? e.detail : e.toString();
      });
    }
  }

  Future<void> _loadMore() async {
    if (_loadingMore || !_hasMore || _nextCursor == null) return;
    setState(() => _loadingMore = true);
    try {
      final page = await widget.client.listHistoryPage(
        cursor: _nextCursor,
        limit: 20,
      );
      if (!mounted) return;
      setState(() {
        _entries = [..._entries, ...page.items];
        _nextCursor = page.nextCursor;
        _hasMore = page.hasMore && page.items.isNotEmpty;
        _loadingMore = false;
      });
    } on Object catch (e) {
      if (!mounted) return;
      setState(() => _loadingMore = false);
      widget.onNotify?.call('加载更多历史失败：$e');
    }
  }

  String _formatDuration(int secs) {
    if (secs <= 0) return '刚进入';
    final mins = secs ~/ 60;
    final rem = secs % 60;
    if (mins >= 60) {
      return '观看 ${mins ~/ 60}h ${mins % 60}m';
    }
    if (mins > 0) {
      return '观看 ${mins}m ${rem}s';
    }
    return '观看 ${rem}s';
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    return SafeArea(
      child: Padding(
        padding: const EdgeInsets.fromLTRB(10, 0, 10, 10),
        child: PrismOpticalSurface(
          color: p.sheet,
          radius: PrismTheme.sheetRadius,
          elevatedShadow: true,
          padding: const EdgeInsets.fromLTRB(20, 12, 20, 20),
          child: ConstrainedBox(
            constraints: BoxConstraints(
              maxHeight: MediaQuery.sizeOf(context).height * 0.75,
            ),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                _SheetHandle(color: p.textMuted),
                const SizedBox(height: 14),
                Row(
                  mainAxisAlignment: MainAxisAlignment.spaceBetween,
                  children: [
                    Text(
                      '观看足迹',
                      style: TextStyle(
                        color: p.textPrimary,
                        fontSize: 17,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                    if (_entries.isNotEmpty)
                      TextButton(
                        onPressed: () async {
                          await widget.client.clearHistory();
                          if (!mounted) return;
                          setState(() {
                            _entries = const [];
                            _nextCursor = null;
                            _hasMore = false;
                          });
                          widget.onNotify?.call('已清空观看足迹');
                        },
                        child: Text(
                          '清空足迹',
                          style: TextStyle(
                            color: p.liveRed,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                      ),
                  ],
                ),
                const SizedBox(height: 8),
                if (_loading)
                  const Padding(
                    padding: EdgeInsets.symmetric(vertical: 32),
                    child: Center(
                      child: SizedBox(
                        width: 22,
                        height: 22,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      ),
                    ),
                  )
                else if (_error != null)
                  Padding(
                    padding: const EdgeInsets.symmetric(vertical: 20),
                    child: Column(
                      children: [
                        Text(
                          _error!,
                          style: TextStyle(color: p.textMuted, fontSize: 12.5),
                        ),
                        const SizedBox(height: 8),
                        TextButton(
                          onPressed: _loadFirstPage,
                          child: const Text('重试'),
                        ),
                      ],
                    ),
                  )
                else if (_entries.isEmpty)
                  Padding(
                    padding: const EdgeInsets.symmetric(vertical: 32),
                    child: Center(
                      child: Text(
                        '暂无观看足迹',
                        style: TextStyle(color: p.textMuted, fontSize: 13),
                      ),
                    ),
                  )
                else
                  Flexible(
                    child: ListView.separated(
                      shrinkWrap: true,
                      itemCount: _entries.length + (_hasMore ? 1 : 0),
                      separatorBuilder: (_, __) => const SizedBox(height: 8),
                      itemBuilder: (_, idx) {
                        if (idx == _entries.length) {
                          return Center(
                            child: TextButton(
                              onPressed: _loadingMore ? null : _loadMore,
                              child: Text(
                                _loadingMore ? '加载中…' : '加载更早足迹',
                                style: TextStyle(color: p.textPrimary),
                              ),
                            ),
                          );
                        }
                        final item = _entries[idx];
                        return ExpressivePressable(
                          pressedScale: 0.98,
                          onTap: () => widget.onOpenRoom(item),
                          child: Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 12,
                              vertical: 10,
                            ),
                            decoration: BoxDecoration(
                              color: p.pillIdleBg,
                              borderRadius: BorderRadius.circular(16),
                            ),
                            child: Row(
                              children: [
                                Expanded(
                                  child: Column(
                                    crossAxisAlignment:
                                        CrossAxisAlignment.start,
                                    children: [
                                      Text(
                                        item.title.isEmpty
                                            ? '${item.platformId}:${item.roomId}'
                                            : item.title,
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: TextStyle(
                                          color: p.textPrimary,
                                          fontSize: 13.5,
                                          fontWeight: FontWeight.w700,
                                        ),
                                      ),
                                      const SizedBox(height: 2),
                                      Text(
                                        '${item.creatorName} · ${item.platformId.toUpperCase()} · ${_formatDuration(item.durationSecs)}',
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: TextStyle(
                                          color: p.textMuted,
                                          fontSize: 11.5,
                                          fontFeatures:
                                              PrismTheme.tabularFeatures,
                                        ),
                                      ),
                                    ],
                                  ),
                                ),
                                IconButton(
                                  visualDensity: VisualDensity.compact,
                                  tooltip: '删除此条记录',
                                  icon: Icon(
                                    Icons.close_rounded,
                                    size: 16,
                                    color: p.textMuted,
                                  ),
                                  onPressed: () async {
                                    await widget.client.deleteHistory(item.id);
                                    if (!mounted) return;
                                    setState(() {
                                      _entries = _entries
                                          .where((e) => e.id != item.id)
                                          .toList();
                                    });
                                  },
                                ),
                              ],
                            ),
                          ),
                        );
                      },
                    ),
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _PassportSheet extends StatefulWidget {
  const _PassportSheet({
    required this.client,
    required this.platformId,
    required this.displayName,
    required this.spec,
    required this.hasStoredSession,
    required this.onChanged,
    this.onNotify,
  });

  final PrismCoreClient? client;
  final String platformId;
  final String displayName;
  final AuthLoginSpecDto? spec;
  final bool hasStoredSession;
  final Future<void> Function() onChanged;
  final ValueChanged<String>? onNotify;

  @override
  State<_PassportSheet> createState() => _PassportSheetState();
}

class _PassportSheetState extends State<_PassportSheet> {
  final _cookieCtrl = TextEditingController();

  @override
  void dispose() {
    _cookieCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    final spec = widget.spec;
    return SafeArea(
      child: Padding(
        padding: EdgeInsets.fromLTRB(
          10,
          0,
          10,
          MediaQuery.viewInsetsOf(context).bottom + 10,
        ),
        child: PrismOpticalSurface(
          color: p.sheet,
          radius: PrismTheme.sheetRadius,
          elevatedShadow: true,
          padding: const EdgeInsets.fromLTRB(20, 12, 20, 20),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              _SheetHandle(color: p.textMuted),
              const SizedBox(height: 14),
              Text(
                '${widget.displayName} 官方通行证验证',
                style: TextStyle(
                  color: p.textPrimary,
                  fontSize: 17,
                  fontWeight: FontWeight.w700,
                ),
              ),
              const SizedBox(height: 6),
              Text(
                spec != null
                    ? [
                        '登录页：${spec.loginUrl}',
                        if (spec.cookieDomains.isNotEmpty)
                          '适用域名：${spec.cookieDomains.join(", ")}',
                        if (spec.requiredCookieNames.isNotEmpty)
                          '核心必备字段：${spec.requiredCookieNames.join(" / ")}',
                        '登录状态仅加密保存在本机，绝不上传云端。',
                      ].join('\n')
                    : '该站点支持手动粘贴登录信息或导入 Cookie 文件，仅加密保存在本机。',
                style: TextStyle(
                  color: p.textMuted,
                  fontSize: 12.5,
                  height: 1.45,
                ),
              ),
              const SizedBox(height: 12),
              TextField(
                controller: _cookieCtrl,
                maxLines: 2,
                style: TextStyle(color: p.textPrimary, fontSize: 12),
                decoration: InputDecoration(
                  hintText: '可选：粘贴 Cookie 文本或导入文件内容',
                  hintStyle: TextStyle(color: p.textMuted, fontSize: 12),
                  filled: true,
                  fillColor: p.pillIdleBg,
                  border: OutlineInputBorder(
                    borderRadius: BorderRadius.circular(16),
                    borderSide: BorderSide.none,
                  ),
                ),
              ),
              const SizedBox(height: 12),
              if (spec != null) ...[
                ExpressivePressable(
                  onTap: () async {
                    Navigator.of(context).pop();
                    final captured = await PrismPlatformBridge.openWebViewLogin(
                      loginUrl: spec.loginUrl,
                      cookieDomains: spec.cookieDomains,
                      requiredCookieNames: spec.requiredCookieNames,
                      successUrlHints: spec.successUrlHints,
                      userAgent: spec.userAgent,
                    );
                    if (captured == null || captured.isEmpty) {
                      widget.onNotify?.call('未获取到登录会话，可重试或粘贴 Cookie');
                      return;
                    }
                    try {
                      await widget.client?.setAuthCookie(
                        widget.platformId,
                        captured,
                      );
                      await widget.onChanged();
                      widget.onNotify?.call('已加密保存 ${widget.displayName} 通行证');
                    } on Object catch (e) {
                      widget.onNotify?.call('保存通行证失败：$e');
                    }
                  },
                  child: Container(
                    height: 44,
                    alignment: Alignment.center,
                    decoration: BoxDecoration(
                      color: p.pillActiveBg,
                      borderRadius: BorderRadius.circular(
                        PrismTheme.pillRadius,
                      ),
                    ),
                    child: Text(
                      '打开官方 HTTPS WebView 登录',
                      style: TextStyle(
                        color: p.pillActiveFg,
                        fontSize: 13.5,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ),
                ),
                const SizedBox(height: 8),
              ],
              ExpressivePressable(
                onTap: () async {
                  final raw = _cookieCtrl.text.trim();
                  if (raw.isEmpty) {
                    widget.onNotify?.call('请先粘贴 Cookie 或 cookies.txt 内容');
                    return;
                  }
                  Navigator.of(context).pop();
                  try {
                    if (raw.contains('\t')) {
                      final count =
                          await widget.client?.importNetscapeCookies(
                            widget.platformId,
                            raw,
                          ) ??
                          0;
                      widget.onNotify?.call(
                        '已导入 $count 条 ${widget.displayName} Cookie',
                      );
                    } else {
                      await widget.client?.setAuthCookie(
                        widget.platformId,
                        raw,
                      );
                      widget.onNotify?.call(
                        '已加密保存 ${widget.displayName} Cookie',
                      );
                    }
                    await widget.onChanged();
                  } on Object catch (e) {
                    widget.onNotify?.call('保存失败：$e');
                  }
                },
                child: Container(
                  height: 42,
                  alignment: Alignment.center,
                  decoration: BoxDecoration(
                    color: p.pillIdleBg,
                    borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
                    border: Border.all(color: p.specularBorder),
                  ),
                  child: Text(
                    '保存粘贴的凭据',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 13,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ),
              ),
              if (widget.hasStoredSession) ...[
                const SizedBox(height: 8),
                ExpressivePressable(
                  onTap: () async {
                    final c = widget.client;
                    if (c == null) return;
                    try {
                      final st = await c.getAuthStatus(widget.platformId);
                      final label = switch (st) {
                        AuthSessionStatus.valid => '有效（凭据格式与加密校验通过）',
                        AuthSessionStatus.expiringSoon => '即将过期（建议重新登录刷新）',
                        AuthSessionStatus.expired => '已过期（请更新凭据）',
                        AuthSessionStatus.missing => '未找到有效会话',
                      };
                      widget.onNotify?.call(
                        '${widget.displayName} 通行证状态：$label',
                      );
                    } on Object catch (e) {
                      widget.onNotify?.call('核验失败：$e');
                    }
                  },
                  child: Container(
                    height: 40,
                    alignment: Alignment.center,
                    decoration: BoxDecoration(
                      color: p.pillIdleBg,
                      borderRadius: BorderRadius.circular(
                        PrismTheme.pillRadius,
                      ),
                    ),
                    child: Text(
                      '核验本机通行证状态',
                      style: TextStyle(
                        color: p.textPrimary,
                        fontSize: 12.5,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                  ),
                ),
                const SizedBox(height: 8),
                ExpressivePressable(
                  onTap: () async {
                    Navigator.of(context).pop();
                    try {
                      await widget.client?.deleteAuthSession(widget.platformId);
                      await widget.onChanged();
                      widget.onNotify?.call('已清除 ${widget.displayName} 本机通行证');
                    } on Object catch (e) {
                      widget.onNotify?.call('清除通行证失败：$e');
                    }
                  },
                  child: Container(
                    height: 40,
                    alignment: Alignment.center,
                    decoration: BoxDecoration(
                      color: p.liveRed.withValues(alpha: 0.12),
                      borderRadius: BorderRadius.circular(
                        PrismTheme.pillRadius,
                      ),
                    ),
                    child: Text(
                      '清除本机通行证',
                      style: TextStyle(
                        color: p.liveRed,
                        fontSize: 12.5,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

class _NetworkProxySheet extends StatefulWidget {
  const _NetworkProxySheet({
    this.client,
    required this.initialPreset,
    required this.initialRoutingMode,
    required this.initialCustomUrl,
    required this.initialSubscriptionUrl,
    required this.onApply,
    this.onNotify,
  });

  final PrismCoreClient? client;
  final NetworkProxyPreset initialPreset;
  final String initialRoutingMode;
  final String initialCustomUrl;
  final String initialSubscriptionUrl;
  final void Function(
    NetworkProxyPreset preset,
    String customUrl,
    String routingMode,
    String subscriptionUrl,
  )
  onApply;
  final ValueChanged<String>? onNotify;

  @override
  State<_NetworkProxySheet> createState() => _NetworkProxySheetState();
}

class _NetworkProxySheetState extends State<_NetworkProxySheet> {
  late final TextEditingController _proxyCtrl = TextEditingController(
    text: widget.initialCustomUrl,
  );
  late final TextEditingController _subCtrl = TextEditingController(
    text: widget.initialSubscriptionUrl,
  );
  late String _routingMode = widget.initialRoutingMode;
  bool _probingLocal = false;
  String? _localProbeMessage;
  List<LocalProxyCandidateDto> _localCandidates = const [];

  bool _parsingSub = false;
  bool _probingNodes = false;
  String? _subMessage;
  List<ProxySubscriptionNodeDto> _parsedNodes = const [];

  @override
  void dispose() {
    _proxyCtrl.dispose();
    _subCtrl.dispose();
    super.dispose();
  }

  Future<void> _probeLocalProxies() async {
    final c = widget.client;
    if (c == null) {
      setState(() => _localProbeMessage = '当前核心未连接，无法探测本机端口');
      return;
    }
    setState(() {
      _probingLocal = true;
      _localProbeMessage = null;
    });
    try {
      final hits = await c.probeLocalProxies();
      if (!mounted) return;
      setState(() {
        _localCandidates = hits;
        _localProbeMessage = hits.isEmpty
            ? '未发现活跃本机代理端口（已扫描 10808/10809/7897/7890/7891/2080）'
            : '发现 ${hits.length} 个本机代理，点按即可填入并立即应用';
      });
    } on Object catch (e) {
      if (!mounted) return;
      setState(() => _localProbeMessage = '探测失败：$e');
    } finally {
      if (mounted) setState(() => _probingLocal = false);
    }
  }

  Future<void> _parseSubscription() async {
    final c = widget.client;
    if (c == null) {
      setState(() => _subMessage = '当前核心未连接，无法解析订阅');
      return;
    }
    final rawInput = _subCtrl.text.trim();
    if (rawInput.isEmpty) {
      setState(() => _subMessage = '请先粘贴订阅链接（HTTPS）或 Base64 / YAML / JSON 内容');
      return;
    }
    setState(() {
      _parsingSub = true;
      _subMessage = null;
    });
    try {
      final List<ProxySubscriptionNodeDto> nodes;
      if (rawInput.startsWith('https://') || rawInput.startsWith('http://')) {
        nodes = await c.fetchProxySubscription(rawInput);
      } else {
        nodes = await c.parseProxySubscription(rawInput);
      }
      if (!mounted) return;
      setState(() {
        _parsedNodes = nodes;
        _subMessage = nodes.isEmpty
            ? '未解析出有效节点（支持 URI / Base64 / Clash YAML / sing-box JSON）'
            : '已解析 ${nodes.length} 个节点，可一键测速或复制链接';
      });
    } on Object catch (e) {
      if (!mounted) return;
      setState(() => _subMessage = '订阅解析失败：$e');
    } finally {
      if (mounted) setState(() => _parsingSub = false);
    }
  }

  Future<void> _probeNodes() async {
    final c = widget.client;
    if (c == null || _parsedNodes.isEmpty) return;
    setState(() {
      _probingNodes = true;
      _subMessage = '正在并发探测 ${_parsedNodes.length} 个节点延迟…';
    });
    try {
      final results = await c.probeProxyNodes(_parsedNodes, timeoutMs: 1800);
      if (!mounted) return;
      final reachable = results.where((n) => n.rttMs != null).length;
      setState(() {
        _parsedNodes = results;
        _subMessage = '测速完成：$reachable / ${results.length} 个节点可达';
      });
    } on Object catch (e) {
      if (!mounted) return;
      setState(() => _subMessage = '节点测速失败：$e');
    } finally {
      if (mounted) setState(() => _probingNodes = false);
    }
  }

  Color _rttColor(int? rttMs) {
    if (rttMs == null) return const Color(0xFFFF453A);
    if (rttMs < 150) return const Color(0xFF34C759);
    if (rttMs < 400) return const Color(0xFFFF9F0A);
    return const Color(0xFFFF453A);
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    return SafeArea(
      child: Padding(
        padding: EdgeInsets.fromLTRB(
          10,
          0,
          10,
          MediaQuery.viewInsetsOf(context).bottom + 10,
        ),
        child: ConstrainedBox(
          constraints: BoxConstraints(
            maxHeight: MediaQuery.sizeOf(context).height * 0.86,
          ),
          child: PrismOpticalSurface(
            color: p.sheet,
            radius: PrismTheme.sheetRadius,
            elevatedShadow: true,
            padding: const EdgeInsets.fromLTRB(20, 12, 20, 26),
            child: SingleChildScrollView(
              padding: const EdgeInsets.only(bottom: 10),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  _SheetHandle(color: p.textMuted),
                  const SizedBox(height: 14),
                  Text(
                    '网络与智能分流策略',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 17,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  const SizedBox(height: 6),
                  Text(
                    '自动拦截异常内网跳转并支持国内外分流，保存后立即生效。',
                    style: TextStyle(color: p.textMuted, fontSize: 12.5),
                  ),
                  const SizedBox(height: 12),
                  Text(
                    '分流模式',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 12.5,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  const SizedBox(height: 8),
                  Wrap(
                    spacing: 8,
                    runSpacing: 8,
                    children: [
                      for (final mode in const [
                        ('smart_split', '国内直连·海外代理'),
                        ('global_proxy', '全局代理'),
                        ('direct', '全部直连'),
                      ])
                        ExpressivePressable(
                          pressedScale: 0.94,
                          onTap: () => setState(() => _routingMode = mode.$1),
                          child: Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 12,
                              vertical: 7,
                            ),
                            decoration: BoxDecoration(
                              color: _routingMode == mode.$1
                                  ? p.pillActiveBg
                                  : p.pillIdleBg,
                              borderRadius: BorderRadius.circular(
                                PrismTheme.pillRadius,
                              ),
                              border: Border.all(
                                color: _routingMode == mode.$1
                                    ? p.pillActiveBg
                                    : p.specularBorder,
                              ),
                            ),
                            child: Text(
                              mode.$2,
                              style: TextStyle(
                                color: _routingMode == mode.$1
                                    ? p.pillActiveFg
                                    : p.textPrimary,
                                fontSize: 12,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                          ),
                        ),
                    ],
                  ),
                  const SizedBox(height: 12),
                  TextField(
                    controller: _proxyCtrl,
                    style: TextStyle(color: p.textPrimary, fontSize: 12.5),
                    decoration: InputDecoration(
                      hintText: '可选代理地址，如 http://127.0.0.1:7890 或 socks5://...',
                      hintStyle: TextStyle(color: p.textMuted, fontSize: 12),
                      filled: true,
                      fillColor: p.pillIdleBg,
                      border: OutlineInputBorder(
                        borderRadius: BorderRadius.circular(14),
                        borderSide: BorderSide.none,
                      ),
                    ),
                  ),
                  const SizedBox(height: 8),
                  Row(
                    children: [
                      ExpressivePressable(
                        pressedScale: 0.95,
                        onTap: _probingLocal ? null : _probeLocalProxies,
                        child: Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 12,
                            vertical: 7,
                          ),
                          decoration: BoxDecoration(
                            color: p.cardElevated,
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                            border: Border.all(color: p.specularBorder),
                          ),
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              Icon(
                                Icons.wifi_find_rounded,
                                size: 15,
                                color: p.textPrimary,
                              ),
                              const SizedBox(width: 6),
                              Text(
                                _probingLocal ? '正在探测…' : '一键探测本机代理',
                                style: TextStyle(
                                  color: p.textPrimary,
                                  fontSize: 12,
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                      const SizedBox(width: 8),
                      ExpressivePressable(
                        pressedScale: 0.95,
                        onTap: () {
                          final entered = _proxyCtrl.text.trim();
                          final effectivePreset = _routingMode == 'direct'
                              ? NetworkProxyPreset.direct
                              : (widget.initialPreset ==
                                        NetworkProxyPreset.direct
                                    ? NetworkProxyPreset.system
                                    : widget.initialPreset);
                          Navigator.of(context).pop();
                          widget.onApply(
                            effectivePreset,
                            entered,
                            _routingMode,
                            _subCtrl.text.trim(),
                          );
                        },
                        child: Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 14,
                            vertical: 7,
                          ),
                          decoration: BoxDecoration(
                            color: p.pillActiveBg,
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                          ),
                          child: Text(
                            '应用网络策略',
                            style: TextStyle(
                              color: p.pillActiveFg,
                              fontSize: 12,
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                        ),
                      ),
                    ],
                  ),
                  if (_localProbeMessage != null) ...[
                    const SizedBox(height: 6),
                    Text(
                      _localProbeMessage!,
                      style: TextStyle(color: p.textMuted, fontSize: 11.5),
                    ),
                  ],
                  if (_localCandidates.isNotEmpty) ...[
                    const SizedBox(height: 8),
                    Wrap(
                      spacing: 8,
                      runSpacing: 6,
                      children: [
                        for (final hit in _localCandidates)
                          ExpressivePressable(
                            pressedScale: 0.94,
                            onTap: () {
                              _proxyCtrl.text = hit.proxyUrl;
                              final nextPreset =
                                  widget.initialPreset ==
                                      NetworkProxyPreset.direct
                                  ? NetworkProxyPreset.system
                                  : widget.initialPreset;
                              final nextRouting = _routingMode == 'direct'
                                  ? 'smart_split'
                                  : _routingMode;
                              Navigator.of(context).pop();
                              widget.onApply(
                                nextPreset,
                                hit.proxyUrl,
                                nextRouting,
                                _subCtrl.text.trim(),
                              );
                            },
                            child: Container(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 10,
                                vertical: 6,
                              ),
                              decoration: BoxDecoration(
                                color: p.pillActiveBg,
                                borderRadius: BorderRadius.circular(
                                  PrismTheme.pillRadius,
                                ),
                              ),
                              child: Text(
                                '${hit.name} · ${hit.rttMs} ms',
                                style: TextStyle(
                                  color: p.pillActiveFg,
                                  fontSize: 11.5,
                                  fontWeight: FontWeight.w600,
                                  fontFeatures: PrismTheme.tabularFeatures,
                                ),
                              ),
                            ),
                          ),
                      ],
                    ),
                  ],
                  const SizedBox(height: 14),
                  for (final preset in NetworkProxyPreset.values) ...[
                    ExpressivePressable(
                      pressedScale: 0.98,
                      onTap: () {
                        final entered = _proxyCtrl.text.trim();
                        final effectiveRouting =
                            preset == NetworkProxyPreset.direct
                            ? 'direct'
                            : _routingMode;
                        Navigator.of(context).pop();
                        widget.onApply(
                          preset,
                          entered,
                          effectiveRouting,
                          _subCtrl.text.trim(),
                        );
                      },
                      child: Container(
                        margin: const EdgeInsets.only(bottom: 8),
                        padding: const EdgeInsets.all(12),
                        decoration: BoxDecoration(
                          color: preset == widget.initialPreset
                              ? p.cardElevated
                              : p.pillIdleBg,
                          borderRadius: BorderRadius.circular(18),
                          border: Border.all(
                            color: preset == widget.initialPreset
                                ? p.specularTop
                                : p.specularBorder,
                          ),
                        ),
                        child: Row(
                          children: [
                            Expanded(
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: [
                                  Text(
                                    preset.label,
                                    style: TextStyle(
                                      color: p.textPrimary,
                                      fontSize: 13.5,
                                      fontWeight: FontWeight.w600,
                                    ),
                                  ),
                                  const SizedBox(height: 2),
                                  Text(
                                    preset.description,
                                    style: TextStyle(
                                      color: p.textMuted,
                                      fontSize: 12,
                                    ),
                                  ),
                                ],
                              ),
                            ),
                            if (preset == widget.initialPreset)
                              Icon(
                                Icons.check_circle_rounded,
                                size: 18,
                                color: p.pillActiveBg,
                              ),
                          ],
                        ),
                      ),
                    ),
                  ],
                  const SizedBox(height: 10),
                  Divider(color: p.specularBorder, height: 1),
                  const SizedBox(height: 12),
                  Text(
                    '代理订阅导入与节点测速',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 13.5,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  const SizedBox(height: 6),
                  TextField(
                    controller: _subCtrl,
                    minLines: 1,
                    maxLines: 3,
                    style: TextStyle(color: p.textPrimary, fontSize: 12),
                    decoration: InputDecoration(
                      hintText:
                          '粘贴 HTTPS 订阅链接、Base64、URI、Clash YAML 或 sing-box JSON',
                      hintStyle: TextStyle(color: p.textMuted, fontSize: 11.5),
                      filled: true,
                      fillColor: p.pillIdleBg,
                      border: OutlineInputBorder(
                        borderRadius: BorderRadius.circular(14),
                        borderSide: BorderSide.none,
                      ),
                    ),
                  ),
                  const SizedBox(height: 8),
                  Wrap(
                    spacing: 8,
                    runSpacing: 8,
                    children: [
                      ExpressivePressable(
                        pressedScale: 0.95,
                        onTap: _parsingSub ? null : _parseSubscription,
                        child: Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 12,
                            vertical: 7,
                          ),
                          decoration: BoxDecoration(
                            color: p.pillActiveBg,
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                          ),
                          child: Text(
                            _parsingSub ? '解析中…' : '解析订阅',
                            style: TextStyle(
                              color: p.pillActiveFg,
                              fontSize: 12,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                        ),
                      ),
                      if (_parsedNodes.isNotEmpty)
                        ExpressivePressable(
                          pressedScale: 0.95,
                          onTap: _probingNodes ? null : _probeNodes,
                          child: Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 12,
                              vertical: 7,
                            ),
                            decoration: BoxDecoration(
                              color: p.cardElevated,
                              borderRadius: BorderRadius.circular(
                                PrismTheme.pillRadius,
                              ),
                              border: Border.all(color: p.specularBorder),
                            ),
                            child: Text(
                              _probingNodes ? '测速中…' : '一键测速',
                              style: TextStyle(
                                color: p.textPrimary,
                                fontSize: 12,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                          ),
                        ),
                    ],
                  ),
                  if (_subMessage != null) ...[
                    const SizedBox(height: 6),
                    Text(
                      _subMessage!,
                      style: TextStyle(color: p.textMuted, fontSize: 11.5),
                    ),
                  ],
                  if (_parsedNodes.isNotEmpty) ...[
                    const SizedBox(height: 8),
                    for (final node in _parsedNodes.take(24))
                      Container(
                        margin: const EdgeInsets.only(bottom: 6),
                        padding: const EdgeInsets.symmetric(
                          horizontal: 10,
                          vertical: 8,
                        ),
                        decoration: BoxDecoration(
                          color: p.pillIdleBg,
                          borderRadius: BorderRadius.circular(12),
                          border: Border.all(color: p.specularBorder),
                        ),
                        child: Row(
                          children: [
                            Expanded(
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: [
                                  Text(
                                    '${node.protocol.toUpperCase()} · ${node.name}',
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: TextStyle(
                                      color: p.textPrimary,
                                      fontSize: 12,
                                      fontWeight: FontWeight.w600,
                                    ),
                                  ),
                                  Text(
                                    '${node.host}:${node.port}',
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: TextStyle(
                                      color: p.textMuted,
                                      fontSize: 11,
                                      fontFeatures: PrismTheme.tabularFeatures,
                                    ),
                                  ),
                                ],
                              ),
                            ),
                            const SizedBox(width: 6),
                            Container(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 7,
                                vertical: 3,
                              ),
                              decoration: BoxDecoration(
                                color: _rttColor(
                                  node.rttMs,
                                ).withValues(alpha: 0.16),
                                borderRadius: BorderRadius.circular(99),
                              ),
                              child: Text(
                                node.rttMs == null
                                    ? '待测/超时'
                                    : '${node.rttMs} ms',
                                style: TextStyle(
                                  color: _rttColor(node.rttMs),
                                  fontSize: 10.5,
                                  fontWeight: FontWeight.w700,
                                  fontFeatures: PrismTheme.tabularFeatures,
                                ),
                              ),
                            ),
                            const SizedBox(width: 6),
                            ExpressivePressable(
                              pressedScale: 0.92,
                              onTap: () {
                                unawaited(
                                  Clipboard.setData(
                                    ClipboardData(text: node.rawUri),
                                  ),
                                );
                                widget.onNotify?.call('已复制节点：${node.name}');
                              },
                              child: Container(
                                padding: const EdgeInsets.symmetric(
                                  horizontal: 8,
                                  vertical: 4,
                                ),
                                decoration: BoxDecoration(
                                  color: p.cardElevated,
                                  borderRadius: BorderRadius.circular(8),
                                ),
                                child: Text(
                                  '复制',
                                  style: TextStyle(
                                    color: p.textPrimary,
                                    fontSize: 11,
                                    fontWeight: FontWeight.w600,
                                  ),
                                ),
                              ),
                            ),
                          ],
                        ),
                      ),
                  ],
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _TranslationSettingsSheet extends StatefulWidget {
  const _TranslationSettingsSheet({
    required this.initialPrefs,
    required this.onChanged,
    this.client,
    this.proxyUrl,
    this.service,
    this.onNotify,
  });

  final TranslationPreferences initialPrefs;
  final ValueChanged<TranslationPreferences> onChanged;
  final PrismCoreClient? client;
  final String? proxyUrl;
  final LiveTranslationService? service;
  final ValueChanged<String>? onNotify;

  @override
  State<_TranslationSettingsSheet> createState() =>
      _TranslationSettingsSheetState();
}

class _TranslationSettingsSheetState extends State<_TranslationSettingsSheet> {
  static const _modelLangs = [
    ('en', '英语'),
    ('ja', '日语'),
    ('ko', '韩语'),
    ('ru', '俄语'),
    ('es', '西语'),
    ('fr', '法语'),
    ('zh', '中文'),
  ];

  late TranslationPreferences _prefs = widget.initialPrefs;
  late final LiveTranslationService _service =
      widget.service ?? LiveTranslationService();
  late final bool _ownsService = widget.service == null;

  late final TextEditingController _endpointCtrl = TextEditingController(
    text: widget.initialPrefs.cloudEndpoint,
  );
  late final TextEditingController _modelCtrl = TextEditingController(
    text: widget.initialPrefs.cloudModel,
  );
  late final TextEditingController _apiKeyCtrl = TextEditingController(
    text: widget.initialPrefs.cloudApiKey,
  );
  final TextEditingController _testInputCtrl = TextEditingController(
    text: 'PogChamp nice clutch!',
  );

  bool _mlKitSupported = false;
  bool _checkingModels = true;
  Set<String> _installedModels = const {};
  final Set<String> _busyLangs = <String>{};
  String? _modelStatusMessage;
  bool _testing = false;
  String? _testResult;

  @override
  void initState() {
    super.initState();
    unawaited(_refreshModels());
  }

  @override
  void dispose() {
    _endpointCtrl.dispose();
    _modelCtrl.dispose();
    _apiKeyCtrl.dispose();
    _testInputCtrl.dispose();
    if (_ownsService) _service.dispose();
    super.dispose();
  }

  void _updatePrefs(TranslationPreferences next) {
    setState(() => _prefs = next);
    widget.onChanged(next);
  }

  Future<void> _refreshModels() async {
    final supported = await _service.offline.isSupported();
    final installed = supported
        ? await _service.offline.listInstalled()
        : const <String>[];
    if (!mounted) return;
    setState(() {
      _mlKitSupported = supported;
      _installedModels = installed.toSet();
      _checkingModels = false;
    });
  }

  Future<void> _toggleModelPack(String lang, bool installed) async {
    if (_busyLangs.contains(lang)) return;
    setState(() {
      _busyLangs.add(lang);
      _modelStatusMessage = null;
    });
    try {
      final ok = installed
          ? await _service.offline
                .deleteModel(lang)
                .timeout(const Duration(seconds: 30))
          : await _service.offline
                .downloadModel(lang)
                .timeout(const Duration(seconds: 90));
      await _refreshModels();
      if (!mounted) return;
      final msg = ok
          ? (installed ? '已删除 $lang 语言包' : '已下载 $lang 离线语言包')
          : '$lang 操作未成功，请检查网络或存储空间后重试';
      setState(() => _modelStatusMessage = msg);
      widget.onNotify?.call(msg);
    } on TimeoutException {
      if (!mounted) return;
      final msg = '$lang ${installed ? '删除' : '下载'}超时，请检查代理或网络后重试';
      setState(() => _modelStatusMessage = msg);
      widget.onNotify?.call(msg);
    } on Object catch (e) {
      if (!mounted) return;
      final msg = '$lang 语言包操作失败：$e';
      setState(() => _modelStatusMessage = msg);
      widget.onNotify?.call(msg);
    } finally {
      if (mounted) setState(() => _busyLangs.remove(lang));
    }
  }

  Future<void> _runTestTranslation() async {
    final input = _testInputCtrl.text.trim();
    if (input.isEmpty) return;
    setState(() {
      _testing = true;
      _testResult = null;
    });
    final res = await _service.translate(
      input,
      prefs: _prefs,
      proxyUrl: widget.proxyUrl,
    );
    if (!mounted) return;
    setState(() {
      _testing = false;
      if (res != null) {
        _testResult =
            '${res.translated}  (${res.engineLabel} · ${res.latencyMs} ms)';
      } else {
        _testResult =
            _service.telemetry.value.lastError ?? '无需翻译或当前引擎不可用，请检查语言包/API Key';
      }
    });
  }

  Widget _pill({
    required PrismPalette p,
    required String label,
    required bool selected,
    required VoidCallback onTap,
  }) {
    return ExpressivePressable(
      pressedScale: 0.94,
      onTap: onTap,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 6),
        decoration: BoxDecoration(
          color: selected ? p.pillActiveBg : p.pillIdleBg,
          borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
          border: Border.all(
            color: selected ? p.pillActiveBg : p.specularBorder,
          ),
        ),
        child: Text(
          label,
          style: TextStyle(
            color: selected ? p.pillActiveFg : p.textPrimary,
            fontSize: 12,
            fontWeight: FontWeight.w600,
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    return SafeArea(
      child: Padding(
        padding: EdgeInsets.fromLTRB(
          10,
          0,
          10,
          MediaQuery.viewInsetsOf(context).bottom + 10,
        ),
        child: ConstrainedBox(
          constraints: BoxConstraints(
            maxHeight: MediaQuery.sizeOf(context).height * 0.88,
          ),
          child: PrismOpticalSurface(
            color: p.sheet,
            radius: PrismTheme.sheetRadius,
            elevatedShadow: true,
            padding: const EdgeInsets.fromLTRB(20, 12, 20, 26),
            child: SingleChildScrollView(
              padding: const EdgeInsets.only(bottom: 10),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  _SheetHandle(color: p.textMuted),
                  const SizedBox(height: 12),
                  Row(
                    children: [
                      Expanded(
                        child: Text(
                          '实时字幕与弹幕翻译',
                          style: TextStyle(
                            color: p.textPrimary,
                            fontSize: 17,
                            fontWeight: FontWeight.w700,
                          ),
                        ),
                      ),
                      Switch(
                        value: _prefs.enabled,
                        onChanged: (v) =>
                            _updatePrefs(_prefs.copyWith(enabled: v)),
                      ),
                    ],
                  ),
                  Text(
                    '优先识别常用弹幕词并缓存结果，再调用本机离线或云端翻译服务，导出备份时自动移除密钥。',
                    style: TextStyle(color: p.textMuted, fontSize: 12),
                  ),
                  const SizedBox(height: 12),
                  Text(
                    '翻译引擎',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 12.5,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  const SizedBox(height: 6),
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      for (final e in const [
                        ('auto', '自动'),
                        ('offline_mlkit', '本机离线'),
                        ('cloud_byok', '自定义云端接口'),
                      ])
                        _pill(
                          p: p,
                          label: e.$2,
                          selected: _prefs.engine == e.$1,
                          onTap: () =>
                              _updatePrefs(_prefs.copyWith(engine: e.$1)),
                        ),
                    ],
                  ),
                  const SizedBox(height: 12),
                  Text(
                    '显示方式与双语顺序',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 12.5,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  const SizedBox(height: 6),
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      _pill(
                        p: p,
                        label: '双语对照',
                        selected: _prefs.displayMode == 'bilingual',
                        onTap: () => _updatePrefs(
                          _prefs.copyWith(displayMode: 'bilingual'),
                        ),
                      ),
                      _pill(
                        p: p,
                        label: '仅译文',
                        selected: _prefs.displayMode == 'target_only',
                        onTap: () => _updatePrefs(
                          _prefs.copyWith(displayMode: 'target_only'),
                        ),
                      ),
                      _pill(
                        p: p,
                        label: _prefs.targetOnTop ? '译文在上' : '原文在上',
                        selected: _prefs.targetOnTop,
                        onTap: () => _updatePrefs(
                          _prefs.copyWith(targetOnTop: !_prefs.targetOnTop),
                        ),
                      ),
                    ],
                  ),
                  const SizedBox(height: 12),
                  Text(
                    '目标语言',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 12.5,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  const SizedBox(height: 6),
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      for (final lang in const [
                        ('zh', '中文'),
                        ('en', 'English'),
                        ('ja', '日本語'),
                      ])
                        _pill(
                          p: p,
                          label: lang.$2,
                          selected: _prefs.targetLang == lang.$1,
                          onTap: () => _updatePrefs(
                            _prefs.copyWith(targetLang: lang.$1),
                          ),
                        ),
                    ],
                  ),
                  const SizedBox(height: 14),
                  Divider(color: p.specularBorder, height: 1),
                  const SizedBox(height: 12),
                  Text(
                    '离线语言包（按需下载）',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 13,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  const SizedBox(height: 6),
                  if (_checkingModels)
                    Text(
                      '正在检测离线语言包状态…',
                      style: TextStyle(color: p.textMuted, fontSize: 11.5),
                    )
                  else if (!_mlKitSupported)
                    Text(
                      '当前设备暂不支持离线翻译，桌面端可直接使用自定义云端接口或本地服务。',
                      style: TextStyle(color: p.textMuted, fontSize: 11.5),
                    )
                  else
                    Wrap(
                      spacing: 8,
                      runSpacing: 8,
                      children: [
                        for (final entry in _modelLangs)
                          Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 10,
                              vertical: 6,
                            ),
                            decoration: BoxDecoration(
                              color: p.pillIdleBg,
                              borderRadius: BorderRadius.circular(12),
                              border: Border.all(color: p.specularBorder),
                            ),
                            child: Row(
                              mainAxisSize: MainAxisSize.min,
                              children: [
                                Text(
                                  entry.$2,
                                  style: TextStyle(
                                    color: p.textPrimary,
                                    fontSize: 12,
                                    fontWeight: FontWeight.w600,
                                  ),
                                ),
                                const SizedBox(width: 6),
                                Text(
                                  _installedModels.contains(entry.$1)
                                      ? '已下载'
                                      : '未安装',
                                  style: TextStyle(
                                    color: _installedModels.contains(entry.$1)
                                        ? const Color(0xFF34C759)
                                        : p.textMuted,
                                    fontSize: 10.5,
                                  ),
                                ),
                                const SizedBox(width: 6),
                                ExpressivePressable(
                                  pressedScale: 0.92,
                                  onTap: _busyLangs.contains(entry.$1)
                                      ? null
                                      : () => _toggleModelPack(
                                          entry.$1,
                                          _installedModels.contains(entry.$1),
                                        ),
                                  child: Text(
                                    _busyLangs.contains(entry.$1)
                                        ? '处理中'
                                        : (_installedModels.contains(entry.$1)
                                              ? '删除'
                                              : '下载'),
                                    style: TextStyle(
                                      color: p.pillActiveBg,
                                      fontSize: 11,
                                      fontWeight: FontWeight.w700,
                                    ),
                                  ),
                                ),
                              ],
                            ),
                          ),
                      ],
                    ),
                  if (_modelStatusMessage != null) ...[
                    const SizedBox(height: 6),
                    Text(
                      _modelStatusMessage!,
                      style: TextStyle(color: p.textMuted, fontSize: 11.5),
                    ),
                  ],
                  const SizedBox(height: 14),
                  Divider(color: p.specularBorder, height: 1),
                  const SizedBox(height: 12),
                  Text(
                    '自定义云端翻译接口（可选）',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 13,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  const SizedBox(height: 6),
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      for (final preset in const [
                        (
                          'deepseek',
                          'DeepSeek',
                          'https://api.deepseek.com/v1/chat/completions',
                          'deepseek-chat',
                        ),
                        (
                          'openai',
                          'OpenAI',
                          'https://api.openai.com/v1/chat/completions',
                          'gpt-4o-mini',
                        ),
                        (
                          'deepl',
                          'DeepL',
                          'https://api-free.deepl.com/v2/translate',
                          '',
                        ),
                        (
                          'local_llama',
                          '本机 llama-server',
                          'http://127.0.0.1:8080/v1/chat/completions',
                          'local-model',
                        ),
                      ])
                        _pill(
                          p: p,
                          label: preset.$2,
                          selected: _prefs.cloudPreset == preset.$1,
                          onTap: () {
                            _endpointCtrl.text = preset.$3;
                            _modelCtrl.text = preset.$4;
                            _updatePrefs(
                              _prefs.copyWith(
                                cloudPreset: preset.$1,
                                cloudEndpoint: preset.$3,
                                cloudModel: preset.$4,
                              ),
                            );
                          },
                        ),
                    ],
                  ),
                  const SizedBox(height: 10),
                  Text(
                    '接口地址 (Endpoint)',
                    style: TextStyle(
                      color: p.textMuted,
                      fontSize: 11.5,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  const SizedBox(height: 4),
                  TextField(
                    controller: _endpointCtrl,
                    style: TextStyle(color: p.textPrimary, fontSize: 12),
                    decoration: InputDecoration(
                      hintText: 'https://api.deepseek.com/v1/chat/completions',
                      hintStyle: TextStyle(color: p.textMuted, fontSize: 12),
                      filled: true,
                      fillColor: p.pillIdleBg,
                      contentPadding: const EdgeInsets.symmetric(
                        horizontal: 12,
                        vertical: 11,
                      ),
                      border: OutlineInputBorder(
                        borderRadius: BorderRadius.circular(12),
                        borderSide: BorderSide.none,
                      ),
                    ),
                    onChanged: (v) =>
                        _updatePrefs(_prefs.copyWith(cloudEndpoint: v.trim())),
                  ),
                  const SizedBox(height: 10),
                  Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(
                              '模型名称 (Model)',
                              style: TextStyle(
                                color: p.textMuted,
                                fontSize: 11.5,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                            const SizedBox(height: 4),
                            TextField(
                              controller: _modelCtrl,
                              style: TextStyle(
                                color: p.textPrimary,
                                fontSize: 12,
                              ),
                              decoration: InputDecoration(
                                hintText: 'deepseek-chat',
                                hintStyle: TextStyle(
                                  color: p.textMuted,
                                  fontSize: 12,
                                ),
                                filled: true,
                                fillColor: p.pillIdleBg,
                                contentPadding: const EdgeInsets.symmetric(
                                  horizontal: 12,
                                  vertical: 11,
                                ),
                                border: OutlineInputBorder(
                                  borderRadius: BorderRadius.circular(12),
                                  borderSide: BorderSide.none,
                                ),
                              ),
                              onChanged: (v) => _updatePrefs(
                                _prefs.copyWith(cloudModel: v.trim()),
                              ),
                            ),
                          ],
                        ),
                      ),
                      const SizedBox(width: 8),
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(
                              '访问密钥 (API Key)',
                              style: TextStyle(
                                color: p.textMuted,
                                fontSize: 11.5,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                            const SizedBox(height: 4),
                            TextField(
                              controller: _apiKeyCtrl,
                              obscureText: true,
                              style: TextStyle(
                                color: p.textPrimary,
                                fontSize: 12,
                              ),
                              decoration: InputDecoration(
                                hintText: '留空仅使用离线词包',
                                hintStyle: TextStyle(
                                  color: p.textMuted,
                                  fontSize: 12,
                                ),
                                filled: true,
                                fillColor: p.pillIdleBg,
                                contentPadding: const EdgeInsets.symmetric(
                                  horizontal: 12,
                                  vertical: 11,
                                ),
                                border: OutlineInputBorder(
                                  borderRadius: BorderRadius.circular(12),
                                  borderSide: BorderSide.none,
                                ),
                              ),
                              onChanged: (v) {
                                final trimmed = v.trim();
                                _updatePrefs(
                                  _prefs.copyWith(cloudApiKey: trimmed),
                                );
                                final c = widget.client;
                                if (c != null) {
                                  unawaited(
                                    c
                                        .setAppSecret(
                                          'translate_cloud_api_key',
                                          trimmed,
                                        )
                                        .then<void>((_) {}, onError: (_) {}),
                                  );
                                }
                              },
                            ),
                          ],
                        ),
                      ),
                    ],
                  ),
                  if (widget.client != null &&
                      _prefs.cloudApiKey.trim().isNotEmpty) ...[
                    const SizedBox(height: 6),
                    const Text(
                      '已使用系统安全密钥加密保存（导出备份时自动移除）',
                      style: TextStyle(
                        color: Color(0xFF34C759),
                        fontSize: 11,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                  ],
                  const SizedBox(height: 14),
                  Divider(color: p.specularBorder, height: 1),
                  const SizedBox(height: 12),
                  Text(
                    '真机试译台',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 13,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  const SizedBox(height: 6),
                  Row(
                    children: [
                      Expanded(
                        child: TextField(
                          controller: _testInputCtrl,
                          style: TextStyle(color: p.textPrimary, fontSize: 12),
                          decoration: InputDecoration(
                            hintText: '输入英文/日文/韩文弹幕测试',
                            filled: true,
                            fillColor: p.pillIdleBg,
                            border: OutlineInputBorder(
                              borderRadius: BorderRadius.circular(12),
                              borderSide: BorderSide.none,
                            ),
                          ),
                        ),
                      ),
                      const SizedBox(width: 8),
                      ExpressivePressable(
                        pressedScale: 0.94,
                        onTap: _testing ? null : _runTestTranslation,
                        child: Container(
                          height: 44,
                          padding: const EdgeInsets.symmetric(horizontal: 14),
                          alignment: Alignment.center,
                          decoration: BoxDecoration(
                            color: p.pillActiveBg,
                            borderRadius: BorderRadius.circular(12),
                          ),
                          child: Text(
                            _testing ? '翻译中…' : '立即试译',
                            style: TextStyle(
                              color: p.pillActiveFg,
                              fontSize: 12,
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                        ),
                      ),
                    ],
                  ),
                  if (_testResult != null) ...[
                    const SizedBox(height: 8),
                    Container(
                      width: double.infinity,
                      padding: const EdgeInsets.all(10),
                      decoration: BoxDecoration(
                        color: p.cardElevated,
                        borderRadius: BorderRadius.circular(12),
                        border: Border.all(color: p.specularBorder),
                      ),
                      child: Text(
                        _testResult!,
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 12.5,
                          fontFeatures: PrismTheme.tabularFeatures,
                        ),
                      ),
                    ),
                  ],
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _PluginDirectOpenDialog extends StatefulWidget {
  const _PluginDirectOpenDialog({required this.pluginName});

  final String pluginName;

  @override
  State<_PluginDirectOpenDialog> createState() =>
      _PluginDirectOpenDialogState();
}

class _PluginDirectOpenDialogState extends State<_PluginDirectOpenDialog> {
  final _roomCtrl = TextEditingController();

  @override
  void dispose() {
    _roomCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    return AlertDialog(
      backgroundColor: p.sheet,
      title: Text(
        '直达房间 · ${widget.pluginName}',
        style: TextStyle(color: p.textPrimary, fontSize: 16),
      ),
      content: TextField(
        controller: _roomCtrl,
        autofocus: true,
        style: TextStyle(color: p.textPrimary, fontSize: 13),
        decoration: InputDecoration(
          labelText: '房间号或房间链接',
          labelStyle: TextStyle(color: p.textMuted, fontSize: 12),
        ),
        onSubmitted: (v) => Navigator.of(context).pop(v),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: Text('取消', style: TextStyle(color: p.textMuted)),
        ),
        TextButton(
          onPressed: () => Navigator.of(context).pop(_roomCtrl.text),
          child: Text('进入舞台', style: TextStyle(color: p.textPrimary)),
        ),
      ],
    );
  }
}

class _ImportPluginSheet extends StatefulWidget {
  const _ImportPluginSheet({
    required this.client,
    required this.policy,
    required this.isTvMode,
    required this.manifestTemplate,
    required this.scriptTemplate,
    required this.prepareManifestSha,
    required this.onInstalled,
    this.onNotify,
  });

  final PrismCoreClient? client;
  final ContentFilterPolicy policy;
  final bool isTvMode;
  final String manifestTemplate;
  final String scriptTemplate;
  final String Function(String manifestRaw, Uint8List scriptBytes, bool allow)
  prepareManifestSha;
  final Future<void> Function(String name) onInstalled;
  final ValueChanged<String>? onNotify;

  @override
  State<_ImportPluginSheet> createState() => _ImportPluginSheetState();
}

class _ImportPluginSheetState extends State<_ImportPluginSheet> {
  final _manifestCtrl = TextEditingController();
  final _scriptCtrl = TextEditingController();
  final _bundleLocationCtrl = TextEditingController();
  final _probeRoomCtrl = TextEditingController(text: 'test_room');
  bool _allowUnsigned = true;
  bool _loadingBundle = false;
  String? _probePreview;

  @override
  void dispose() {
    _manifestCtrl.dispose();
    _scriptCtrl.dispose();
    _bundleLocationCtrl.dispose();
    _probeRoomCtrl.dispose();
    super.dispose();
  }

  Future<String> _readHttpsText(Uri uri) async {
    final httpClient = HttpClient()
      ..connectionTimeout = const Duration(seconds: 12);
    try {
      final req = await httpClient.getUrl(uri);
      req.headers.set(HttpHeaders.userAgentHeader, 'PrismLive-v6');
      final res = await req.close();
      if (res.statusCode < 200 || res.statusCode >= 300) {
        throw HttpException('HTTP ${res.statusCode}', uri: uri);
      }
      return await res.transform(utf8.decoder).join();
    } finally {
      httpClient.close(force: true);
    }
  }

  Future<void> _loadBundleFromLocation() async {
    final raw = _bundleLocationCtrl.text.trim();
    if (raw.isEmpty) {
      setState(() => _probePreview = '请先输入本地目录/文件或 https:// 插件地址');
      return;
    }
    setState(() {
      _loadingBundle = true;
      _probePreview = null;
    });
    try {
      String manifestText;
      String scriptText;
      if (raw.startsWith('https://')) {
        final uri = Uri.parse(raw);
        final Uri manifestUri;
        final Uri scriptUri;
        if (uri.path.toLowerCase().endsWith('.json')) {
          manifestUri = uri;
          final basePath = uri.path.substring(0, uri.path.lastIndexOf('/') + 1);
          scriptUri = uri.replace(path: '${basePath}plugin.js');
        } else {
          final normPath = uri.path.endsWith('/') ? uri.path : '${uri.path}/';
          manifestUri = uri.replace(path: '${normPath}manifest.json');
          scriptUri = uri.replace(path: '${normPath}plugin.js');
        }
        manifestText = await _readHttpsText(manifestUri);
        scriptText = await _readHttpsText(scriptUri);
      } else {
        final File manifestFile;
        final File scriptFile;
        if (raw.toLowerCase().endsWith('.json')) {
          manifestFile = File(raw);
          scriptFile = File(
            '${manifestFile.parent.path}${Platform.pathSeparator}plugin.js',
          );
        } else {
          final dir = Directory(raw);
          manifestFile = File(
            '${dir.path}${Platform.pathSeparator}manifest.json',
          );
          scriptFile = File('${dir.path}${Platform.pathSeparator}plugin.js');
        }
        if (!await manifestFile.exists()) {
          throw FileSystemException('未找到 manifest.json', manifestFile.path);
        }
        if (!await scriptFile.exists()) {
          throw FileSystemException('未找到 plugin.js', scriptFile.path);
        }
        manifestText = await manifestFile.readAsString();
        scriptText = await scriptFile.readAsString();
      }
      if (!mounted) return;
      setState(() {
        _manifestCtrl.text = manifestText;
        _scriptCtrl.text = scriptText;
        _loadingBundle = false;
        _probePreview = '已加载 manifest.json 与 plugin.js，请点击试跑探针或安装。';
      });
    } on Object catch (e) {
      if (!mounted) return;
      setState(() {
        _loadingBundle = false;
        _probePreview = '加载插件包失败：$e';
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    return SafeArea(
      child: Padding(
        padding: EdgeInsets.fromLTRB(
          10,
          0,
          10,
          MediaQuery.viewInsetsOf(context).bottom + 10,
        ),
        child: PrismOpticalSurface(
          color: p.sheet,
          radius: PrismTheme.sheetRadius,
          elevatedShadow: true,
          padding: const EdgeInsets.fromLTRB(20, 12, 20, 20),
          child: SingleChildScrollView(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                _SheetHandle(color: p.textMuted),
                const SizedBox(height: 14),
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        '导入扩展站点插件包',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 16.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                    ),
                    TextButton(
                      onPressed: () {
                        _manifestCtrl.text = widget.manifestTemplate;
                        _scriptCtrl.text = widget.scriptTemplate;
                      },
                      child: const Text('填入模板'),
                    ),
                  ],
                ),
                Text(
                  '支持从本地目录/manifest.json、HTTPS 地址加载，或直接粘贴；所有外链均受 allowed_hosts 与 SSRF 守卫保护。',
                  style: TextStyle(
                    color: p.textMuted,
                    fontSize: 12,
                    height: 1.4,
                  ),
                ),
                const SizedBox(height: 10),
                Row(
                  children: [
                    Expanded(
                      child: TextField(
                        controller: _bundleLocationCtrl,
                        style: TextStyle(color: p.textPrimary, fontSize: 11.5),
                        decoration: InputDecoration(
                          hintText: '本地目录路径或 https://.../manifest.json',
                          hintStyle: TextStyle(
                            color: p.textMuted,
                            fontSize: 11.5,
                          ),
                          filled: true,
                          fillColor: p.pillIdleBg,
                          border: OutlineInputBorder(
                            borderRadius: BorderRadius.circular(14),
                            borderSide: BorderSide.none,
                          ),
                        ),
                      ),
                    ),
                    const SizedBox(width: 8),
                    ExpressivePressable(
                      onTap: _loadingBundle ? null : _loadBundleFromLocation,
                      child: Container(
                        height: 44,
                        padding: const EdgeInsets.symmetric(horizontal: 14),
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          color: p.pillIdleBg,
                          borderRadius: BorderRadius.circular(14),
                          border: Border.all(color: p.specularBorder),
                        ),
                        child: _loadingBundle
                            ? const SizedBox(
                                width: 16,
                                height: 16,
                                child: CircularProgressIndicator(
                                  strokeWidth: 2,
                                ),
                              )
                            : Text(
                                '加载',
                                style: TextStyle(
                                  color: p.textPrimary,
                                  fontSize: 12.5,
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 8),
                TextField(
                  controller: _manifestCtrl,
                  maxLines: 5,
                  style: TextStyle(color: p.textPrimary, fontSize: 11.5),
                  decoration: InputDecoration(
                    hintText: '粘贴 manifest.json（含 script_sha256_hex）',
                    hintStyle: TextStyle(color: p.textMuted, fontSize: 11.5),
                    filled: true,
                    fillColor: p.pillIdleBg,
                    border: OutlineInputBorder(
                      borderRadius: BorderRadius.circular(14),
                      borderSide: BorderSide.none,
                    ),
                  ),
                ),
                const SizedBox(height: 8),
                TextField(
                  controller: _scriptCtrl,
                  maxLines: 5,
                  style: TextStyle(color: p.textPrimary, fontSize: 11.5),
                  decoration: InputDecoration(
                    hintText: '粘贴 plugin.js / script.js 内容',
                    hintStyle: TextStyle(color: p.textMuted, fontSize: 11.5),
                    filled: true,
                    fillColor: p.pillIdleBg,
                    border: OutlineInputBorder(
                      borderRadius: BorderRadius.circular(14),
                      borderSide: BorderSide.none,
                    ),
                  ),
                ),
                const SizedBox(height: 8),
                TextField(
                  controller: _probeRoomCtrl,
                  style: TextStyle(color: p.textPrimary, fontSize: 12),
                  decoration: InputDecoration(
                    hintText: '试跑探针房间号（默认 test_room）',
                    hintStyle: TextStyle(color: p.textMuted, fontSize: 11.5),
                    filled: true,
                    fillColor: p.pillIdleBg,
                    border: OutlineInputBorder(
                      borderRadius: BorderRadius.circular(14),
                      borderSide: BorderSide.none,
                    ),
                  ),
                ),
                CheckboxListTile(
                  contentPadding: EdgeInsets.zero,
                  title: Text(
                    '允许本地未签名调试插件',
                    style: TextStyle(color: p.textPrimary, fontSize: 12.5),
                  ),
                  value: _allowUnsigned,
                  onChanged: (v) => setState(() => _allowUnsigned = v ?? false),
                ),
                if (_probePreview != null) ...[
                  Container(
                    width: double.infinity,
                    margin: const EdgeInsets.only(bottom: 10),
                    padding: const EdgeInsets.all(10),
                    decoration: BoxDecoration(
                      color: p.pillIdleBg,
                      borderRadius: BorderRadius.circular(12),
                    ),
                    child: Text(
                      _probePreview!,
                      maxLines: 5,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: p.textPrimary,
                        fontSize: 11.5,
                        fontFamily: 'monospace',
                      ),
                    ),
                  ),
                ],
                Row(
                  children: [
                    ExpressivePressable(
                      onTap: () async {
                        final manifestRaw = _manifestCtrl.text.trim();
                        final scriptRaw = _scriptCtrl.text;
                        if (manifestRaw.isEmpty || scriptRaw.trim().isEmpty) {
                          widget.onNotify?.call(
                            '请先填写 manifest.json 与 script.js',
                          );
                          return;
                        }
                        try {
                          final scriptBytes = Uint8List.fromList(
                            utf8.encode(scriptRaw),
                          );
                          final effectiveManifest = widget.prepareManifestSha(
                            manifestRaw,
                            scriptBytes,
                            _allowUnsigned,
                          );
                          final out = await widget.client?.probePlugin(
                            effectiveManifest,
                            scriptBytes,
                            _probeRoomCtrl.text.trim().isEmpty
                                ? 'test_room'
                                : _probeRoomCtrl.text.trim(),
                            allowUnsignedLocalDev: _allowUnsigned,
                            policy: widget.policy,
                            isTvMode: widget.isTvMode,
                          );
                          if (!mounted) return;
                          setState(() => _probePreview = '探针通过：$out');
                        } on Object catch (e) {
                          if (!mounted) return;
                          setState(
                            () => _probePreview =
                                '探针报错：${e is AppErrorDto ? e.detail : e}',
                          );
                        }
                      },
                      child: Container(
                        height: 44,
                        padding: const EdgeInsets.symmetric(horizontal: 14),
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          color: p.pillIdleBg,
                          borderRadius: BorderRadius.circular(
                            PrismTheme.pillRadius,
                          ),
                          border: Border.all(color: p.specularBorder),
                        ),
                        child: Text(
                          '试跑探针',
                          style: TextStyle(
                            color: p.textPrimary,
                            fontSize: 13,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                      ),
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: ExpressivePressable(
                        onTap: () async {
                          final manifestRaw = _manifestCtrl.text.trim();
                          final scriptRaw = _scriptCtrl.text;
                          if (manifestRaw.isEmpty || scriptRaw.trim().isEmpty) {
                            widget.onNotify?.call(
                              '请先填写 manifest.json 与 script.js',
                            );
                            return;
                          }
                          try {
                            final scriptBytes = Uint8List.fromList(
                              utf8.encode(scriptRaw),
                            );
                            final effectiveManifest = widget.prepareManifestSha(
                              manifestRaw,
                              scriptBytes,
                              _allowUnsigned,
                            );
                            final rec = await widget.client
                                ?.installPluginBundle(
                                  effectiveManifest,
                                  scriptBytes,
                                  allowUnsignedLocalDev: _allowUnsigned,
                                  policy: widget.policy,
                                  isTvMode: widget.isTvMode,
                                );
                            await widget.client?.loadPluginsFromStore(
                              policy: widget.policy,
                              isTvMode: widget.isTvMode,
                            );
                            if (!context.mounted) return;
                            Navigator.of(context).pop();
                            await widget.onInstalled(rec?.name ?? 'OK');
                          } on Object catch (e) {
                            widget.onNotify?.call('插件校验/安装失败：$e');
                          }
                        },
                        child: Container(
                          height: 44,
                          alignment: Alignment.center,
                          decoration: BoxDecoration(
                            color: p.pillActiveBg,
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                          ),
                          child: Text(
                            '校验并安装插件',
                            style: TextStyle(
                              color: p.pillActiveFg,
                              fontSize: 13.5,
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _BackupImportSheet extends StatefulWidget {
  const _BackupImportSheet({
    required this.client,
    required this.policy,
    required this.isTvMode,
    this.appFilesDir,
    this.uiPreferences = const PrismUiPreferences(),
    this.onUiPreferencesChanged,
    this.onTriggerBackupImport,
    this.onFollowsChanged,
    this.onNotify,
  });

  final PrismCoreClient? client;
  final ContentFilterPolicy policy;
  final bool isTvMode;
  final String? appFilesDir;
  final PrismUiPreferences uiPreferences;
  final ValueChanged<PrismUiPreferences>? onUiPreferencesChanged;
  final VoidCallback? onTriggerBackupImport;
  final VoidCallback? onFollowsChanged;
  final ValueChanged<String>? onNotify;

  @override
  State<_BackupImportSheet> createState() => _BackupImportSheetState();
}

class _BackupImportSheetState extends State<_BackupImportSheet> {
  final _ctrl = TextEditingController();

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    return SafeArea(
      child: Padding(
        padding: EdgeInsets.fromLTRB(
          10,
          0,
          10,
          MediaQuery.viewInsetsOf(context).bottom + 10,
        ),
        child: PrismOpticalSurface(
          color: p.sheet,
          radius: PrismTheme.sheetRadius,
          elevatedShadow: true,
          padding: const EdgeInsets.fromLTRB(20, 12, 20, 20),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              _SheetHandle(color: p.textMuted),
              const SizedBox(height: 14),
              Text(
                '全量数据备份与 v5/v6 迁移',
                style: TextStyle(
                  color: p.textPrimary,
                  fontSize: 17,
                  fontWeight: FontWeight.w700,
                ),
              ),
              const SizedBox(height: 6),
              Text(
                '支持一键导出全量 v6 备份包（关注 + 自定义分组 + IPTV 订阅 + 弹幕/导播预设），同时完全向后兼容导入 PureLive v5 备份 JSON。',
                style: TextStyle(color: p.textMuted, fontSize: 12.5),
              ),
              const SizedBox(height: 12),
              TextField(
                controller: _ctrl,
                maxLines: 3,
                style: TextStyle(color: p.textPrimary, fontSize: 12.5),
                decoration: InputDecoration(
                  hintText: '粘贴 v5 或 v6 导出的 JSON 备份内容',
                  hintStyle: TextStyle(color: p.textMuted),
                  filled: true,
                  fillColor: p.pillIdleBg,
                  border: OutlineInputBorder(
                    borderRadius: BorderRadius.circular(16),
                    borderSide: BorderSide.none,
                  ),
                ),
              ),
              const SizedBox(height: 12),
              Row(
                children: [
                  Expanded(
                    child: ExpressivePressable(
                      onTap: () async {
                        final raw = _ctrl.text.trim();
                        if (raw.isEmpty) {
                          widget.onNotify?.call('请先粘贴 JSON 备份内容');
                          return;
                        }
                        final Object? parsed;
                        try {
                          parsed = jsonDecode(raw);
                        } on FormatException {
                          widget.onNotify?.call('JSON 格式有误，请检查后重试');
                          return;
                        }
                        Navigator.of(context).pop();
                        final c = widget.client;
                        if (c == null) return;
                        try {
                          final isFullBundle =
                              parsed is Map &&
                              (parsed.containsKey('bundle_version') ||
                                  parsed.containsKey('spaces') ||
                                  parsed.containsKey('iptv_subscriptions') ||
                                  parsed.containsKey('client_preferences'));
                          if (isFullBundle) {
                            final summary = await c.importBackupBundleJson(
                              raw,
                              policy: widget.policy,
                              isTvMode: widget.isTvMode,
                            );
                            if (summary.clientPreferences != null) {
                              final restoredPrefs = PrismUiPreferences.fromJson(
                                summary.clientPreferences!,
                              );
                              widget.onUiPreferencesChanged?.call(
                                restoredPrefs,
                              );
                            }
                            widget.onFollowsChanged?.call();
                            widget.onNotify?.call(
                              '全量恢复完成：关注 ${summary.followsImported} · 分组 ${summary.spacesImported} · IPTV ${summary.iptvImported}',
                            );
                          } else {
                            final rep = await c.importV5FollowsChannel(
                              raw,
                              taskId:
                                  'import_${DateTime.now().millisecondsSinceEpoch}',
                            );
                            widget.onFollowsChanged?.call();
                            widget.onNotify?.call(
                              '导入完成：新增 ${rep.imported}，跳过 ${rep.skipped}',
                            );
                          }
                        } on Object catch (e) {
                          widget.onNotify?.call('导入失败：$e');
                        }
                      },
                      child: Container(
                        height: 44,
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          color: p.pillActiveBg,
                          borderRadius: BorderRadius.circular(
                            PrismTheme.pillRadius,
                          ),
                        ),
                        child: Text(
                          '开始流式导入',
                          style: TextStyle(
                            color: p.pillActiveFg,
                            fontSize: 13.5,
                            fontWeight: FontWeight.w700,
                          ),
                        ),
                      ),
                    ),
                  ),
                  const SizedBox(width: 8),
                  ExpressivePressable(
                    onTap: () async {
                      final c = widget.client;
                      if (c == null) return;
                      try {
                        final jsonStr = await c.exportBackupBundleJson(
                          policy: widget.policy,
                          isTvMode: widget.isTvMode,
                          clientPreferences: widget.uiPreferences
                              .toPortableBackupJson(),
                        );
                        await Clipboard.setData(ClipboardData(text: jsonStr));
                        String savedHint = '';
                        final dir = widget.appFilesDir;
                        if (dir != null && dir.trim().isNotEmpty) {
                          try {
                            final outFile = File(
                              '$dir${Platform.pathSeparator}prism_backup_v6.json',
                            );
                            await outFile.writeAsString(jsonStr, flush: true);
                            savedHint = '（并已写入本机 prism_backup_v6.json）';
                          } on Object {
                            // Clipboard copy already succeeded.
                          }
                        }
                        if (!context.mounted) return;
                        Navigator.of(context).pop();
                        widget.onNotify?.call(
                          '已导出全量 v6 备份 JSON 到剪贴板$savedHint',
                        );
                      } on Object catch (e) {
                        widget.onNotify?.call('导出失败：$e');
                      }
                    },
                    child: Container(
                      height: 44,
                      padding: const EdgeInsets.symmetric(horizontal: 16),
                      alignment: Alignment.center,
                      decoration: BoxDecoration(
                        color: p.pillIdleBg,
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
                      ),
                      child: Text(
                        '导出',
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 13,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                  ),
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _SheetHandle extends StatelessWidget {
  const _SheetHandle({required this.color});
  final Color color;

  @override
  Widget build(BuildContext context) {
    return Center(
      child: Container(
        width: 38,
        height: 4,
        decoration: BoxDecoration(
          color: color.withValues(alpha: 0.35),
          borderRadius: BorderRadius.circular(99),
        ),
      ),
    );
  }
}

class _PassportRow extends StatelessWidget {
  const _PassportRow({
    required this.dotColor,
    required this.title,
    required this.trailing,
    required this.onTap,
    this.highlightColor,
  });

  final Color dotColor;
  final String title;
  final String trailing;
  final VoidCallback onTap;
  final Color? highlightColor;

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    return ExpressivePressable(
      pressedScale: 0.98,
      onTap: onTap,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 11),
        decoration: BoxDecoration(
          color: highlightColor != null
              ? highlightColor!.withValues(alpha: 0.12)
              : p.pillIdleBg,
          borderRadius: BorderRadius.circular(16),
        ),
        child: Row(
          children: [
            Container(
              width: 7,
              height: 7,
              decoration: BoxDecoration(
                color: dotColor,
                shape: BoxShape.circle,
              ),
            ),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                title,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  color: highlightColor ?? p.textPrimary,
                  fontSize: 12.5,
                  fontWeight: FontWeight.w600,
                ),
              ),
            ),
            const SizedBox(width: 8),
            Text(
              trailing,
              style: TextStyle(
                color: highlightColor ?? p.textMuted,
                fontSize: 12,
                fontWeight: FontWeight.w600,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _PluginProbeDialog extends StatefulWidget {
  const _PluginProbeDialog({
    required this.plugin,
    required this.client,
    required this.policy,
    required this.isTvMode,
  });

  final PluginRecordDto plugin;
  final PrismCoreClient? client;
  final ContentFilterPolicy policy;
  final bool isTvMode;

  @override
  State<_PluginProbeDialog> createState() => _PluginProbeDialogState();
}

class _PluginProbeDialogState extends State<_PluginProbeDialog> {
  final TextEditingController _roomCtrl = TextEditingController(
    text: 'demo_room_1',
  );
  String? _probeOutput;
  bool _probing = false;

  @override
  void dispose() {
    _roomCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    return AlertDialog(
      backgroundColor: p.sheet,
      title: Text(
        '沙盒探针 · ${widget.plugin.name}',
        style: TextStyle(color: p.textPrimary, fontSize: 16),
      ),
      content: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            TextField(
              controller: _roomCtrl,
              style: TextStyle(color: p.textPrimary, fontSize: 13),
              decoration: InputDecoration(
                labelText: '测试房间号',
                labelStyle: TextStyle(color: p.textMuted, fontSize: 12),
              ),
            ),
            if (_probeOutput != null) ...[
              const SizedBox(height: 12),
              SelectableText(
                _probeOutput!,
                style: TextStyle(
                  color: p.textMuted,
                  fontSize: 11.5,
                  fontFamily: 'monospace',
                ),
              ),
            ],
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: Text('关闭', style: TextStyle(color: p.textMuted)),
        ),
        TextButton(
          onPressed: _probing
              ? null
              : () async {
                  final rid = _roomCtrl.text.trim();
                  if (rid.isEmpty) return;
                  setState(() {
                    _probing = true;
                    _probeOutput = null;
                  });
                  try {
                    final res = await widget.client?.probePlugin(
                      widget.plugin.manifestJson,
                      Uint8List.fromList(
                        utf8.encode(widget.plugin.scriptSource),
                      ),
                      rid,
                      allowUnsignedLocalDev: true,
                      policy: widget.policy,
                      isTvMode: widget.isTvMode,
                      requestId: 'probe_${widget.plugin.id}',
                    );
                    if (!mounted) return;
                    setState(() {
                      _probing = false;
                      _probeOutput = res ?? '{}';
                    });
                  } on Object catch (e) {
                    if (!mounted) return;
                    setState(() {
                      _probing = false;
                      _probeOutput = '探针错误：${e is AppErrorDto ? e.detail : e}';
                    });
                  }
                },
          child: Text('运行探针', style: TextStyle(color: p.textPrimary)),
        ),
      ],
    );
  }
}

class _PrivateSpacePinDialog extends StatefulWidget {
  const _PrivateSpacePinDialog({
    required this.isSetup,
    required this.storedHash,
    required this.client,
  });

  final bool isSetup;
  final String? storedHash;
  final PrismCoreClient? client;

  @override
  State<_PrivateSpacePinDialog> createState() => _PrivateSpacePinDialogState();
}

class _PrivateSpacePinDialogState extends State<_PrivateSpacePinDialog> {
  final TextEditingController _pinCtrl = TextEditingController();
  final TextEditingController _confirmCtrl = TextEditingController();
  String? _errorText;
  bool _submitting = false;

  @override
  void dispose() {
    _pinCtrl.dispose();
    _confirmCtrl.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    if (_submitting) return;
    final pin = _pinCtrl.text.trim();
    if (!RegExp(r'^\d{4,6}$').hasMatch(pin)) {
      setState(() => _errorText = '请输入 4–6 位纯数字');
      return;
    }
    final hash = _SettingsScreenState._sha256Hex(
      utf8.encode('prism_pin_v1:$pin'),
    );
    if (widget.isSetup) {
      if (_confirmCtrl.text.trim() != pin) {
        setState(() => _errorText = '两次输入的 PIN 码不一致');
        return;
      }
      setState(() {
        _submitting = true;
        _errorText = null;
      });
      try {
        await widget.client?.setAppSecret('private_space_pin_hash', hash);
      } on Object {
        if (!mounted) return;
        setState(() {
          _submitting = false;
          _errorText = '安全保存失败，请重试';
        });
        return;
      }
      if (!mounted) return;
      Navigator.of(context).pop(true);
    } else {
      if (hash != widget.storedHash) {
        setState(() => _errorText = 'PIN 码错误');
        return;
      }
      Navigator.of(context).pop(true);
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    return AlertDialog(
      backgroundColor: p.sheet,
      title: Text(
        widget.isSetup ? '设置私密空间 PIN 码' : '输入 PIN 码解锁私密空间',
        style: TextStyle(color: p.textPrimary, fontSize: 16),
      ),
      content: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              widget.isSetup
                  ? '当前设备未设置系统锁屏密码/指纹，请先设置 4–6 位数字 PIN 码作为保护。'
                  : '请输入 4–6 位数字 PIN 码以解锁。',
              style: TextStyle(color: p.textMuted, fontSize: 12.5),
            ),
            const SizedBox(height: 12),
            TextField(
              controller: _pinCtrl,
              autofocus: true,
              obscureText: true,
              keyboardType: TextInputType.number,
              maxLength: 6,
              style: TextStyle(color: p.textPrimary, fontSize: 15),
              decoration: InputDecoration(
                hintText: '4–6 位数字 PIN 码',
                hintStyle: TextStyle(color: p.textMuted),
                errorText: _errorText,
                counterText: '',
                filled: true,
                fillColor: p.pillIdleBg,
                border: OutlineInputBorder(
                  borderRadius: BorderRadius.circular(12),
                  borderSide: BorderSide.none,
                ),
              ),
            ),
            if (widget.isSetup) ...[
              const SizedBox(height: 8),
              TextField(
                controller: _confirmCtrl,
                obscureText: true,
                keyboardType: TextInputType.number,
                maxLength: 6,
                style: TextStyle(color: p.textPrimary, fontSize: 15),
                decoration: InputDecoration(
                  hintText: '再次输入确认 PIN 码',
                  hintStyle: TextStyle(color: p.textMuted),
                  counterText: '',
                  filled: true,
                  fillColor: p.pillIdleBg,
                  border: OutlineInputBorder(
                    borderRadius: BorderRadius.circular(12),
                    borderSide: BorderSide.none,
                  ),
                ),
              ),
            ],
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: _submitting ? null : () => Navigator.of(context).pop(false),
          child: Text('取消', style: TextStyle(color: p.textMuted)),
        ),
        TextButton(
          onPressed: _submitting ? null : _submit,
          child: Text(
            widget.isSetup ? '保存并解锁' : '解锁',
            style: TextStyle(
              color: p.textPrimary,
              fontWeight: FontWeight.w700,
            ),
          ),
        ),
      ],
    );
  }
}
