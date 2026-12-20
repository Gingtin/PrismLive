import 'dart:convert';

import 'package:live_plugin_runtime/src/sandbox/plugin_host_api.dart';

/// Pure-Dart declarative HTTP + JSONPath/Regex rule engine for sandboxed plugins.
///
/// Allows community or user-written plugins to be defined as safe JSON pipelines
/// without requiring a native JS runtime, while enforcing [PluginHostApi]
/// domain whitelisting and isolated cookie injection.
final class DeclarativeRuleEngine {
  /// Creates a rule engine from parsed [rulesJson].
  new fromJson(Map<String, dynamic> rulesJson)
    : defaultHeaders = _stringMap(rulesJson['headers']),
      vars = _stringMap(rulesJson['vars']),
      methods = _parseMethods(rulesJson);

  /// Tries parsing [script] as a declarative JSON rule bundle.
  static DeclarativeRuleEngine? tryParse(String script) {
    final trimmed = script.trimLeft();
    if (!trimmed.startsWith('{')) return null;
    try {
      final decoded = jsonDecode(trimmed);
      if (decoded is! Map<String, dynamic>) return null;
      if (!decoded.containsKey('getRoomInfo') &&
          !decoded.containsKey('getPlayQualities') &&
          !decoded.containsKey('getDanmakuConfig')) {
        return null;
      }
      return DeclarativeRuleEngine.fromJson(decoded);
    } on Object {
      return null;
    }
  }

  /// Default HTTP headers merged into every rule request.
  final Map<String, String> defaultHeaders;

  /// Static variables available in `{{var}}` templates.
  final Map<String, String> vars;

  /// Rule pipelines keyed by method name (`getRoomInfo`, `getPlayQualities`, etc.).
  final Map<String, Map<String, dynamic>> methods;

  static Map<String, String> _stringMap(Object? raw) {
    if (raw is! Map) return const {};
    return {
      for (final entry in raw.entries)
        if (entry.value != null) entry.key.toString(): entry.value.toString(),
    };
  }

  static Map<String, Map<String, dynamic>> _parseMethods(Map<String, dynamic> json) {
    final out = <String, Map<String, dynamic>>{};
    for (final name in const ['getRoomInfo', 'getPlayQualities', 'getDanmakuConfig']) {
      final raw = json[name];
      if (raw is Map<String, dynamic>) {
        out[name] = raw;
      }
    }
    return out;
  }

  /// Executes [funcName] with positional [args] against [hostApi].
  Future<dynamic> execute(String funcName, List<dynamic> args, {required PluginHostApi hostApi}) async {
    final rule = methods[funcName];
    if (rule == null) {
      if (funcName == 'getDanmakuConfig') return <String, dynamic>{};
      throw FormatException('Declarative plugin does not define "$funcName"');
    }

    final context = <String, String>{
      ...vars,
      if (args.isNotEmpty) 'roomId': args.first.toString(),
      for (var i = 0; i < args.length; i++) 'arg$i': args[i].toString(),
    };

    const maxSteps = 8;
    final rawSteps = rule['steps'];
    Object? lastPayload;
    if (rawSteps is List) {
      final steps = rawSteps.whereType<Map<String, dynamic>>().take(maxSteps);
      for (final step in steps) {
        lastPayload = await _runRequestAndExtract(step, context, hostApi);
      }
    }

    if (rule.containsKey('request')) {
      lastPayload = await _runRequestAndExtract(rule, context, hostApi);
    }

    final listMap = rule['listMap'];
    if (listMap is List) {
      return [for (final entry in listMap.whereType<Map<String, dynamic>>()) _mapFields(lastPayload, entry, context)];
    }
    if (listMap is Map<String, dynamic>) {
      final itemsPath = rule['items']?.toString() ?? r'$';
      final items = _extractByPath(lastPayload, itemsPath);
      if (items is! List) return <dynamic>[];
      return [for (final item in items) _mapFields(item, listMap, context)];
    }

    final fieldMap = rule['map'];
    if (fieldMap is Map<String, dynamic>) {
      return _mapFields(lastPayload, fieldMap, context);
    }

    return lastPayload;
  }

  Future<Object?> _runRequestAndExtract(
    Map<String, dynamic> step,
    Map<String, String> context,
    PluginHostApi hostApi,
  ) async {
    final req = step['request'];
    if (req is! Map<String, dynamic>) return null;

    final method = (req['method']?.toString() ?? 'GET').toUpperCase();
    final url = _interpolate(req['url']?.toString() ?? '', context, hostApi, urlEncodeVars: true);
    final headers = <String, String>{
      ...defaultHeaders,
      for (final entry in _stringMap(req['headers']).entries) entry.key: _interpolate(entry.value, context, hostApi),
    };

    final Map<String, dynamic> response;
    if (method == 'POST') {
      final body = req['body'];
      final renderedBody = body is String ? _interpolate(body, context, hostApi) : body;
      response = await hostApi.httpPost(url, headers: headers, body: renderedBody);
    } else {
      response = await hostApi.httpGet(url, headers: headers);
    }

    final statusCode = (response['statusCode'] as num?)?.toInt() ?? 200;
    if (statusCode >= 400) {
      final category = switch (statusCode) {
        401 || 403 => 'auth/anti-bot refused',
        429 => 'rate limited',
        _ => 'HTTP error',
      };
      throw FormatException('Declarative plugin request failed ($category, HTTP $statusCode): $url');
    }

    final bodyText = response['body']?.toString() ?? '';
    final responseType = (step['responseType']?.toString() ?? 'json').toLowerCase();
    Object? parsed = bodyText;
    if (responseType == 'json' && bodyText.trim().isNotEmpty) {
      try {
        parsed = jsonDecode(bodyText);
      } on FormatException {
        parsed = bodyText;
      }
    }

    final extract = step['extract'];
    if (extract is Map<String, dynamic>) {
      for (final entry in extract.entries) {
        // Prevent untrusted extracted payloads from clobbering `roomId` or static `vars`.
        if (entry.key == 'roomId' || vars.containsKey(entry.key)) continue;
        final val = _evaluateExtractor(parsed, entry.value, context, hostApi);
        if (val != null) {
          context[entry.key] = val.toString();
        }
      }
    }
    return parsed;
  }

  Map<String, dynamic> _mapFields(Object? source, Map<String, dynamic> spec, Map<String, String> context) {
    final out = <String, dynamic>{};
    for (final entry in spec.entries) {
      out[entry.key] = _evaluateExtractor(source, entry.value, context, null);
    }
    return out;
  }

  Object? _evaluateExtractor(Object? source, Object? spec, Map<String, String> context, PluginHostApi? hostApi) {
    if (spec == null) return null;
    if (spec is bool || spec is num) return spec;
    if (spec is String) {
      if (spec.startsWith(r'$.')) {
        return _extractByPath(source, spec);
      }
      if (spec == r'$') return source;
      return hostApi != null ? _interpolate(spec, context, hostApi) : _interpolateSimple(spec, context);
    }
    if (spec is List) {
      return [for (final item in spec) _evaluateExtractor(source, item, context, hostApi)];
    }
    if (spec is Map<String, dynamic>) {
      if (spec.containsKey('const')) return spec['const'];
      Object? value;
      if (spec['path'] case final path?) {
        value = _extractByPath(source, path.toString());
      } else if (spec['regex'] case final pattern?) {
        final text = source is String ? source : jsonEncode(source);
        final group = (spec['group'] as num?)?.toInt() ?? 1;
        final re = RegExp(pattern.toString(), dotAll: true);
        if (spec['allMatches'] == true) {
          value = [
            for (final m in re.allMatches(text))
              if (group <= m.groupCount) m.group(group) ?? '',
          ];
        } else {
          final m = re.firstMatch(text);
          value = (m != null && group <= m.groupCount) ? m.group(group) : null;
        }
      } else {
        value = source;
      }
      if (value == null && spec.containsKey('default')) {
        final def = spec['default'];
        value = def is String ? _interpolateSimple(def, context) : def;
      }
      final transforms = spec['transform'];
      if (transforms is List) {
        for (final t in transforms) {
          value = _applyTransform(value, t.toString());
        }
      } else if (transforms is String) {
        value = _applyTransform(value, transforms);
      }
      return value;
    }
    return null;
  }

  Object? _applyTransform(Object? value, String transform) {
    if (value == null) return null;
    if (transform == 'trim') return value.toString().trim();
    if (transform == 'lowercase') return value.toString().toLowerCase();
    if (transform == 'urlDecode') {
      final raw = value.toString();
      if (RegExp('%(?![0-9a-fA-F]{2})').hasMatch(raw)) return raw;
      return Uri.decodeComponent(raw);
    }
    if (transform == 'toInt') return int.tryParse(value.toString().trim());
    if (transform == 'toString') return value.toString();
    if (transform == 'toBool') {
      final s = value.toString().trim().toLowerCase();
      return s == 'true' || s == '1' || s == 'live';
    }
    if (transform.startsWith('equals:')) {
      final expected = transform.substring('equals:'.length);
      return value.toString() == expected;
    }
    if (transform.startsWith('prefix:')) {
      final prefix = transform.substring('prefix:'.length);
      final s = value.toString();
      return s.startsWith(prefix) ? s : '$prefix$s';
    }
    if (transform == 'jsonDecode' && value is String) {
      return jsonDecode(value);
    }
    return value;
  }

  Object? _extractByPath(Object? root, String path) {
    if (root == null) return null;
    if (path == r'$') return root;
    final expr = path.startsWith(r'$.') ? path.substring(2) : path;
    if (expr.isEmpty) return root;

    Object? current = root;
    final segments = _splitPath(expr);
    for (final seg in segments) {
      if (current == null) return null;
      if (seg == '*') {
        if (current is List) continue;
        return null;
      }
      final index = int.tryParse(seg);
      if (index != null) {
        if (current is List && index >= 0 && index < current.length) {
          current = current[index];
        } else {
          return null;
        }
        continue;
      }
      if (current is Map) {
        current = current[seg];
      } else if (current is List) {
        current = [
          for (final item in current)
            if (item is Map && item[seg] != null) item[seg],
        ];
      } else {
        return null;
      }
    }
    return current;
  }

  static List<String> _splitPath(String expr) {
    final segments = <String>[];
    final buf = StringBuffer();
    var i = 0;
    while (i < expr.length) {
      final ch = expr[i];
      if (ch == '.') {
        if (buf.isNotEmpty) {
          segments.add(buf.toString());
          buf.clear();
        }
      } else if (ch == '[') {
        if (buf.isNotEmpty) {
          segments.add(buf.toString());
          buf.clear();
        }
        final end = expr.indexOf(']', i + 1);
        if (end == -1) break;
        segments.add(expr.substring(i + 1, end).replaceAll('"', '').replaceAll("'", ''));
        i = end;
      } else {
        buf.write(ch);
      }
      i++;
    }
    if (buf.isNotEmpty) segments.add(buf.toString());
    return segments;
  }

  String _interpolate(
    String template,
    Map<String, String> context,
    PluginHostApi hostApi, {
    bool urlEncodeVars = false,
  }) {
    return template.replaceAllMapped(RegExp(r'\{\{([^}]+)\}\}'), (match) {
      final key = match.group(1)!.trim();
      if (key == 'host.timestamp') {
        return (DateTime.now().millisecondsSinceEpoch ~/ 1000).toString();
      }
      if (key.startsWith('host.md5(') && key.endsWith(')')) {
        final inner = _interpolateSimple(key.substring(9, key.length - 1), context);
        return hostApi.md5(inner);
      }
      if (key.startsWith('host.sha256(') && key.endsWith(')')) {
        final inner = _interpolateSimple(key.substring(12, key.length - 1), context);
        return hostApi.sha256(inner);
      }
      final raw = context[key] ?? '';
      if (!urlEncodeVars || raw.isEmpty) return raw;
      // Preserve full base URLs (e.g. `{{cdn}}/path`) while encoding query/path values.
      if (match.start == 0 || raw.startsWith('http://') || raw.startsWith('https://')) {
        return raw;
      }
      return Uri.encodeQueryComponent(raw);
    });
  }

  String _interpolateSimple(String template, Map<String, String> context) {
    var result = template;
    for (final entry in context.entries) {
      result = result.replaceAll('{{${entry.key}}}', entry.value);
    }
    return result;
  }
}
