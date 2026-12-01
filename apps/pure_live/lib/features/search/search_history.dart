import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:live_store/live_store.dart';
import 'package:pure_live/features/privacy/private_mode_manager.dart';

/// One recent search and whether it was made with private mode unlocked.
@immutable
final class SearchHistoryEntry {
  /// Creates an entry.
  const new(this.word, {required this.isPrivate});

  /// Reads an entry; legacy unmarked strings are private.
  static SearchHistoryEntry? fromJson(Object? value) {
    if (value is String) return SearchHistoryEntry(value, isPrivate: true);
    if (value is! Map) return null;
    final word = value['word'];
    if (word is! String) return null;
    return SearchHistoryEntry(word, isPrivate: value['isPrivate'] != false);
  }

  /// The trimmed search words.
  final String word;

  /// Whether the search must stay hidden while private mode is locked.
  final bool isPrivate;

  /// The persisted representation.
  Map<String, Object?> toJson() => {'word': word, 'isPrivate': isPrivate};
}

/// Recent search words, newest first (new in v4; 3.x kept none).
///
/// Kept in the store's internal records ([MetaStore], key [key]) as a JSON
/// list, so it lives with the rest of the user's data without a new
/// setting; it is not part of backups unless the entry is public.
final class SearchHistory extends ChangeNotifier {
  /// Creates the history over the store's records.
  new(this._meta);

  final MetaStore _meta;

  /// The record key.
  static const String key = 'search.history';

  /// How many words are kept.
  static const int limit = 20;

  /// The longest word kept (longer ones, such as share texts, are cut).
  static const int maxLength = 200;

  List<SearchHistoryEntry> _entries = const [];
  bool _disposed = false;

  /// The words visible with the current private-mode state, newest first.
  List<String> get words {
    final unlocked = PrivateModeManager.instance.isUnlocked;
    return [
      for (final entry in _entries)
        if (unlocked || !entry.isPrivate) entry.word,
    ];
  }

  /// Reads the stored words; bad records read as empty. Legacy strings are
  /// migrated to private entries so they cannot reappear while locked.
  Future<void> load() async {
    final raw = await _meta.get(key) ?? '[]';
    try {
      final decoded = jsonDecode(raw);
      final entries = decoded is List ? _clean(decoded.map(SearchHistoryEntry.fromJson)) : const <SearchHistoryEntry>[];
      _set(entries);
      final encoded = jsonEncode([for (final entry in entries) entry.toJson()]);
      if (encoded != raw) await _meta.set(key, encoded);
    } on FormatException {
      _set(const []);
    }
  }

  /// Puts [word] first (an equal word, case ignored, moves up). A word that
  /// was ever searched in private mode stays private.
  Future<void> add(String word) async {
    final text = word.trim();
    if (text.isEmpty) return;
    final entry = SearchHistoryEntry(text, isPrivate: PrivateModeManager.instance.isUnlocked);
    await _save(_clean([entry, ..._entries]));
  }

  /// Removes [word] when it is visible in the current private-mode state.
  Future<void> remove(String word) {
    final unlocked = PrivateModeManager.instance.isUnlocked;
    final key = word.trim().toLowerCase();
    return _save([
      for (final entry in _entries)
        if (entry.word.toLowerCase() != key || (!unlocked && entry.isPrivate)) entry,
    ]);
  }

  /// Removes every visible word; locked private entries are kept.
  Future<void> clear() {
    final unlocked = PrivateModeManager.instance.isUnlocked;
    return _save([
      for (final entry in _entries)
        if (!unlocked && entry.isPrivate) entry,
    ]);
  }

  /// The public entries eligible for backup, regardless of lock state.
  static Future<List<SearchHistoryEntry>> publicEntries(MetaStore meta) async {
    final entries = await _read(meta);
    return List.unmodifiable([
      for (final entry in entries)
        if (!entry.isPrivate) entry,
    ]);
  }

  /// Replaces public entries with [words] while preserving local private
  /// entries. Private entries are kept first so the limit cannot drop them.
  static Future<void> restorePublicWords(MetaStore meta, Iterable<String> words) async {
    final merged = await _mergePublicWords(meta, words);
    await meta.set(key, jsonEncode([for (final entry in merged) entry.toJson()]));
  }

  static Future<List<SearchHistoryEntry>> _mergePublicWords(MetaStore meta, Iterable<String> words) async {
    final current = await _read(meta);
    final keptPrivate = [
      for (final entry in current)
        if (entry.isPrivate) entry,
    ];
    final incoming = _clean([for (final word in words) SearchHistoryEntry(word, isPrivate: false)]);
    return _clean([...keptPrivate, ...incoming]);
  }

  static Future<List<SearchHistoryEntry>> _read(MetaStore meta) async {
    try {
      final decoded = jsonDecode(await meta.get(key) ?? '[]');
      return decoded is List ? _clean(decoded.map(SearchHistoryEntry.fromJson)) : const [];
    } on FormatException {
      return const [];
    }
  }

  Future<void> _save(List<SearchHistoryEntry> entries) async {
    _set(entries);
    await _meta.set(key, jsonEncode([for (final entry in entries) entry.toJson()]));
  }

  void _set(List<SearchHistoryEntry> entries) {
    if (_disposed) return;
    _entries = List.unmodifiable(entries);
    notifyListeners();
  }

  static List<SearchHistoryEntry> _clean(Iterable<SearchHistoryEntry?> entries) {
    final byWord = <String, SearchHistoryEntry>{};
    for (final entry in entries) {
      if (entry == null) continue;
      final word = _cut(entry.word.trim());
      if (word.isEmpty) continue;
      final key = word.toLowerCase();
      final existing = byWord[key];
      byWord[key] = existing == null
          ? SearchHistoryEntry(word, isPrivate: entry.isPrivate)
          : SearchHistoryEntry(existing.word, isPrivate: existing.isPrivate || entry.isPrivate);
    }
    return byWord.values.take(limit).toList();
  }

  static String _cut(String word) => word.length <= maxLength ? word : word.substring(0, maxLength);

  @override
  void dispose() {
    _disposed = true;
    super.dispose();
  }
}
