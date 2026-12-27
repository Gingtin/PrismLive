import 'dart:async';
import 'dart:collection';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../models/prism_preferences.dart';

/// Live telemetry displayed in the player translation badge & Settings test bench.
class TranslationTelemetry {
  const TranslationTelemetry({
    this.engineLabel = '待命',
    this.lastLatencyMs = 0,
    this.cacheHits = 0,
    this.lastError,
  });

  final String engineLabel;
  final int lastLatencyMs;
  final int cacheHits;
  final String? lastError;
}

/// Output produced by [LiveTranslationService.translate].
class LiveTranslationResult {
  const LiveTranslationResult({
    required this.translated,
    required this.latencyMs,
    required this.engineLabel,
    this.fromCache = false,
    this.fromSlangFastPath = false,
  });

  final String translated;
  final int latencyMs;
  final String engineLabel;
  final bool fromCache;
  final bool fromSlangFastPath;
}

/// Platform abstraction for Android on-device ML Kit offline neural translation.
abstract class OfflineTranslateBackend {
  Future<bool> isSupported();
  Future<List<String>> listInstalled();
  Future<bool> downloadModel(String lang, {bool requireWifi = false});
  Future<bool> deleteModel(String lang);
  Future<bool> warmUp(String from, String to);
  Future<({String translated, int latencyMs})> translate(
    String text, {
    required String from,
    required String to,
    bool autoDownload = false,
  });
}

class MethodChannelOfflineTranslateBackend implements OfflineTranslateBackend {
  static const _channel = MethodChannel('com.mystyle.prism/translate');

  @override
  Future<bool> isSupported() async {
    if (!Platform.isAndroid) return false;
    try {
      return await _channel.invokeMethod<bool>('isSupported') ?? false;
    } on Object {
      return false;
    }
  }

  @override
  Future<List<String>> listInstalled() async {
    if (!Platform.isAndroid) return const [];
    try {
      final raw = await _channel.invokeMethod<List<Object?>>('listInstalled');
      return raw?.map((e) => e.toString()).toList() ?? const [];
    } on Object {
      return const [];
    }
  }

  @override
  Future<bool> downloadModel(String lang, {bool requireWifi = false}) async {
    if (!Platform.isAndroid) return false;
    final ok = await _channel.invokeMethod<bool>('downloadModel', {
      'lang': lang,
      'requireWifi': requireWifi,
    });
    return ok ?? false;
  }

  @override
  Future<bool> deleteModel(String lang) async {
    if (!Platform.isAndroid) return false;
    final ok = await _channel.invokeMethod<bool>('deleteModel', {'lang': lang});
    return ok ?? false;
  }

  @override
  Future<bool> warmUp(String from, String to) async {
    if (!Platform.isAndroid) return false;
    try {
      return await _channel.invokeMethod<bool>('warmUp', {
            'from': from,
            'to': to,
          }) ??
          false;
    } on Object {
      return false;
    }
  }

  @override
  Future<({String translated, int latencyMs})> translate(
    String text, {
    required String from,
    required String to,
    bool autoDownload = false,
  }) async {
    final res = await _channel.invokeMethod<Map<Object?, Object?>>(
      'translate',
      {'text': text, 'from': from, 'to': to, 'autoDownload': autoDownload},
    );
    final translated = res?['translated']?.toString() ?? '';
    final latency = (res?['latencyMs'] as num?)?.toInt() ?? 0;
    return (translated: translated, latencyMs: latency);
  }
}

/// Low-latency live danmaku/chat/SuperChat translation engine combining:
/// 1. 0ms livestream slang fast-path (50+ EN/JA/KO terms)
/// 2. 4,096-entry LRU cache
/// 3. `!command`, URL, pure-number, and same-language skip rules
/// 4. Android on-device ML Kit offline neural engine (~20ms warm inference)
/// 5. Cloud BYOK fallback (DeepSeek / OpenAI / DeepL / local llama-server)
class LiveTranslationService {
  LiveTranslationService({OfflineTranslateBackend? offlineBackend})
    : offline = offlineBackend ?? MethodChannelOfflineTranslateBackend();

  final OfflineTranslateBackend offline;
  final ValueNotifier<TranslationTelemetry> telemetry =
      ValueNotifier<TranslationTelemetry>(const TranslationTelemetry());

  static const int _maxCacheEntries = 4096;
  final LinkedHashMap<String, String> _lruCache =
      LinkedHashMap<String, String>();

  static const Map<String, String> _zhSlangFastPath = {
    'gg': '打得好',
    'ggwp': '打得好，精彩对局',
    'kekw': '笑死',
    'lul': '哈哈',
    'lulw': '笑死',
    'pog': '太神了',
    'pogchamp': '太神了',
    'poggers': '太神了',
    'w': '赢麻了',
    'l': '寄了',
    'clutch': '极限翻盘',
    'nt': '打得不错',
    'wp': '漂亮',
    'glhf': '祝玩得开心',
    'afk': '暂离',
    'brb': '马上回来',
    'rip': '可惜了',
    'goat': '历史最佳',
    'ez': '轻松拿下',
    'diff': '实力差距',
    'f': '致敬',
    '草': '笑死',
    'www': '哈哈哈',
    'wwww': '哈哈哈',
    '8888': '鼓掌',
    '88888': '鼓掌',
    '初見': '第一次来看',
    '初見です': '第一次来看',
    'ナイス': '漂亮',
    'お疲れ': '辛苦了',
    'おつかれ': '辛苦了',
    'おつかれさま': '辛苦了',
    'かわいい': '好可爱',
    '可愛い': '好可爱',
    'すごい': '好厉害',
    'ありがとう': '谢谢',
    'こんにちは': '你好',
    'こんばんは': '晚上好',
    'おはよう': '早上好',
    '草生える': '笑死我了',
    '神回': '神级直播',
    'ㅋㅋ': '哈哈',
    'ㅋㅋㅋ': '哈哈哈',
    'ㅎㅎ': '嘿嘿',
    'ㅎㅎㅎ': '嘿嘿嘿',
    'ㄱㅅ': '谢谢',
    '감사합니다': '谢谢',
    '나이스': '漂亮',
    '레전드': '传奇名场面',
    '대박': '太厉害了',
    '화이팅': '加油',
    '안녕하세요': '你好',
  };

  static const Set<String> _jaPlatforms = {
    'niconico',
    'twitcasting',
    'showroom',
    'fc2live',
    'mildom',
  };

  static const Set<String> _koPlatforms = {'soop', 'chzzk', 'pandalive'};

  static const Set<String> _domesticSites = {
    'bilibili',
    'douyu',
    'huya',
    'douyin',
    'kuaishou',
    'xiaohongshu',
    'weibo',
    'yy',
    'cc',
    'acfun',
    'inke',
    'kilakila',
    'missevan',
    'jdlive',
    'kugoulive',
    'baidulive',
    'sixroom',
    'looklive',
    'iptv',
  };

  static bool isDomesticSite(String platformId) =>
      _domesticSites.contains(platformId.trim().toLowerCase());

  static final RegExp _urlRe = RegExp(r'^https?://\S+$', caseSensitive: false);
  static final RegExp _punctOrDigitsRe = RegExp(
    r'^[\s\d\p{P}\p{S}]+$',
    unicode: true,
  );
  static final RegExp _kanaRe = RegExp(r'[\u3040-\u30ff]');
  static final RegExp _hangulRe = RegExp(r'[\uac00-\ud7af\u1100-\u11ff]');
  static final RegExp _cyrillicRe = RegExp(r'[\u0400-\u04ff]');
  static final RegExp _hanRe = RegExp(r'[\u4e00-\u9fff]');

  static bool shouldSkipTranslation(String raw, String targetLang) {
    final t = raw.trim();
    if (t.isEmpty || t.startsWith('!') || t.startsWith('/')) return true;
    if (_urlRe.hasMatch(t)) return true;
    if (_punctOrDigitsRe.hasMatch(t)) {
      if (t == '8888' || t == '88888') return false;
      return true;
    }
    if (targetLang == 'zh') {
      final hanCount = _hanRe.allMatches(t).length;
      final hasKana = _kanaRe.hasMatch(t);
      final hasHangul = _hangulRe.hasMatch(t);
      if (!hasKana &&
          !hasHangul &&
          hanCount > 0 &&
          hanCount * 2 >= t.runes.length) {
        return true;
      }
    }
    return false;
  }

  static String detectSourceLang(
    String text, {
    String platformId = '',
    String configuredSource = 'auto',
  }) {
    if (configuredSource != 'auto' && configuredSource.trim().isNotEmpty) {
      return configuredSource.trim().toLowerCase();
    }
    if (_kanaRe.hasMatch(text)) return 'ja';
    if (_hangulRe.hasMatch(text)) return 'ko';
    if (_cyrillicRe.hasMatch(text)) return 'ru';
    if (_hanRe.hasMatch(text)) return 'zh';
    final p = platformId.trim().toLowerCase();
    if (_jaPlatforms.contains(p)) return 'ja';
    if (_koPlatforms.contains(p)) return 'ko';
    return 'en';
  }

  String _cacheKey(String text, String targetLang) => '$targetLang\u0000$text';

  String? _cacheGet(String key) {
    final hit = _lruCache.remove(key);
    if (hit != null) {
      _lruCache[key] = hit;
    }
    return hit;
  }

  void _cachePut(String key, String value) {
    _lruCache.remove(key);
    _lruCache[key] = value;
    while (_lruCache.length > _maxCacheEntries) {
      _lruCache.remove(_lruCache.keys.first);
    }
  }

  /// Synchronous 0ms lookup against LRU cache and livestream slang fast-path.
  String? translateSyncIfCached(String raw, TranslationPreferences prefs) {
    final t = raw.trim();
    if (t.isEmpty || shouldSkipTranslation(t, prefs.targetLang)) return null;
    final cached = _cacheGet(_cacheKey(t, prefs.targetLang));
    if (cached != null) return cached;
    if (prefs.targetLang == 'zh') {
      final slang = _zhSlangFastPath[t.toLowerCase()];
      if (slang != null) return slang;
    }
    return null;
  }

  Future<void> warmUpForPlatform(
    String platformId,
    TranslationPreferences prefs,
  ) async {
    if (!prefs.enabled || prefs.engine == 'cloud_byok') return;
    final src = detectSourceLang(
      '',
      platformId: platformId,
      configuredSource: prefs.sourceLang,
    );
    if (src == prefs.targetLang) return;
    await offline.warmUp(src, prefs.targetLang);
  }

  Future<LiveTranslationResult?> translate(
    String raw, {
    required TranslationPreferences prefs,
    String platformId = '',
  }) async {
    final text = raw.trim();
    if (shouldSkipTranslation(text, prefs.targetLang)) return null;

    final cKey = _cacheKey(text, prefs.targetLang);
    final cached = _cacheGet(cKey);
    if (cached != null) {
      telemetry.value = TranslationTelemetry(
        engineLabel: telemetry.value.engineLabel == '待命'
            ? 'LRU 缓存'
            : telemetry.value.engineLabel,
        lastLatencyMs: 0,
        cacheHits: telemetry.value.cacheHits + 1,
      );
      return LiveTranslationResult(
        translated: cached,
        latencyMs: 0,
        engineLabel: 'LRU 缓存',
        fromCache: true,
      );
    }

    if (prefs.targetLang == 'zh') {
      final slang = _zhSlangFastPath[text.toLowerCase()];
      if (slang != null) {
        _cachePut(cKey, slang);
        telemetry.value = TranslationTelemetry(
          engineLabel: '俚语快路径',
          lastLatencyMs: 0,
          cacheHits: telemetry.value.cacheHits + 1,
        );
        return LiveTranslationResult(
          translated: slang,
          latencyMs: 0,
          engineLabel: '俚语快路径',
          fromSlangFastPath: true,
        );
      }
    }

    final src = detectSourceLang(
      text,
      platformId: platformId,
      configuredSource: prefs.sourceLang,
    );
    if (src == prefs.targetLang) return null;

    final tryOffline =
        prefs.engine == 'offline_mlkit' || prefs.engine == 'auto';
    final tryCloud = prefs.engine == 'cloud_byok' || prefs.engine == 'auto';

    String? lastError;
    if (tryOffline) {
      try {
        if (await offline.isSupported()) {
          final out = await offline.translate(
            text,
            from: src,
            to: prefs.targetLang,
          );
          if (out.translated.trim().isNotEmpty) {
            final clean = out.translated.trim();
            _cachePut(cKey, clean);
            telemetry.value = TranslationTelemetry(
              engineLabel: 'ML Kit 离线',
              lastLatencyMs: out.latencyMs,
              cacheHits: telemetry.value.cacheHits,
            );
            return LiveTranslationResult(
              translated: clean,
              latencyMs: out.latencyMs,
              engineLabel: 'ML Kit 离线',
            );
          }
        } else if (prefs.engine == 'offline_mlkit') {
          lastError = '当前系统不支持 Android ML Kit 离线引擎，请切换云端 BYOK';
        }
      } on Object catch (e) {
        lastError = '离线翻译不可用（请先下载 $src/${prefs.targetLang} 语言包）：$e';
      }
    }

    final canUseCloud =
        prefs.cloudEndpoint.trim().isNotEmpty &&
        (prefs.cloudPreset == 'local_llama' ||
            prefs.cloudApiKey.trim().isNotEmpty);
    if (tryCloud && canUseCloud) {
      final sw = Stopwatch()..start();
      try {
        final out = await _translateViaCloudByok(text, src, prefs);
        sw.stop();
        if (out.isNotEmpty) {
          _cachePut(cKey, out);
          telemetry.value = TranslationTelemetry(
            engineLabel: prefs.cloudPreset == 'local_llama'
                ? '本机 llama'
                : prefs.cloudPreset.toUpperCase(),
            lastLatencyMs: sw.elapsedMilliseconds,
            cacheHits: telemetry.value.cacheHits,
          );
          return LiveTranslationResult(
            translated: out,
            latencyMs: sw.elapsedMilliseconds,
            engineLabel: telemetry.value.engineLabel,
          );
        }
      } on Object catch (e) {
        lastError = '云端翻译失败：$e';
      }
    } else if (prefs.engine == 'cloud_byok') {
      lastError = '请先填写云端翻译 API Key 或选择本机 llama-server';
    }

    if (lastError != null) {
      telemetry.value = TranslationTelemetry(
        engineLabel: '不可用',
        lastLatencyMs: 0,
        cacheHits: telemetry.value.cacheHits,
        lastError: lastError,
      );
    }
    return null;
  }

  Future<String> _translateViaCloudByok(
    String text,
    String srcLang,
    TranslationPreferences prefs,
  ) async {
    final uri = Uri.parse(prefs.cloudEndpoint.trim());
    final client = HttpClient()..connectionTimeout = const Duration(seconds: 6);
    try {
      final req = await client.postUrl(uri);
      req.headers.contentType = ContentType.json;
      final apiKey = prefs.cloudApiKey.trim();
      if (prefs.cloudPreset == 'deepl') {
        if (apiKey.isNotEmpty) {
          req.headers.set('Authorization', 'DeepL-Auth-Key $apiKey');
        }
        req.write(
          jsonEncode({
            'text': [text],
            'target_lang': prefs.targetLang.toUpperCase(),
          }),
        );
      } else {
        if (apiKey.isNotEmpty) {
          req.headers.set('Authorization', 'Bearer $apiKey');
        }
        final targetLabel = switch (prefs.targetLang) {
          'zh' => 'Simplified Chinese',
          'ja' => 'Japanese',
          'en' => 'English',
          _ => prefs.targetLang,
        };
        req.write(
          jsonEncode({
            'model': prefs.cloudModel.trim().isEmpty
                ? 'deepseek-chat'
                : prefs.cloudModel.trim(),
            'temperature': 0.1,
            'messages': [
              {
                'role': 'system',
                'content':
                    'Translate live stream chat from $srcLang to $targetLabel. Output ONLY the concise translation.',
              },
              {'role': 'user', 'content': text},
            ],
          }),
        );
      }
      final resp = await req.close().timeout(const Duration(seconds: 8));
      final body = await resp.transform(utf8.decoder).join();
      if (resp.statusCode < 200 || resp.statusCode >= 300) {
        throw HttpException('HTTP ${resp.statusCode}: $body');
      }
      final decoded = jsonDecode(body);
      if (prefs.cloudPreset == 'deepl' && decoded is Map) {
        final list = decoded['translations'];
        if (list is List && list.isNotEmpty && list.first is Map) {
          return (list.first as Map)['text']?.toString().trim() ?? '';
        }
      } else if (decoded is Map) {
        final choices = decoded['choices'];
        if (choices is List && choices.isNotEmpty && choices.first is Map) {
          final msg = (choices.first as Map)['message'];
          if (msg is Map) {
            return msg['content']?.toString().trim() ?? '';
          }
        }
      }
      return '';
    } finally {
      client.close(force: true);
    }
  }

  void dispose() {
    telemetry.dispose();
  }
}
