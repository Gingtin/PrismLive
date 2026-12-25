import 'package:flutter/foundation.dart';

import '../models/prism_models.dart';

enum MultiViewLayout {
  dual('双屏并排'),
  quad('四宫格'),
  focusSidebar('主副焦点');

  const MultiViewLayout(this.label);
  final String label;
}

/// Manages up to 4 concurrent live slots with exclusive audio focus.
class MultiViewController extends ChangeNotifier {
  MultiViewController({
    List<LiveCardItem> initialSlots = const <LiveCardItem>[],
    this.maxSlots = 4,
  }) : _slots = initialSlots.take(maxSlots).toList() {
    _layout = _slots.length > 2 ? MultiViewLayout.quad : MultiViewLayout.dual;
  }

  final int maxSlots;
  final List<LiveCardItem> _slots;
  MultiViewLayout _layout = MultiViewLayout.dual;
  int _activeAudioIndex = 0;
  bool _allMuted = false;

  List<LiveCardItem> get slots => List<LiveCardItem>.unmodifiable(_slots);
  MultiViewLayout get layout => _layout;
  int get activeAudioIndex => _slots.isEmpty ? -1 : _activeAudioIndex;
  bool get allMuted => _allMuted;
  bool get canAddMore => _slots.length < maxSlots;

  bool isSlotAudioActive(int index) {
    return !_allMuted &&
        index >= 0 &&
        index < _slots.length &&
        index == _activeAudioIndex;
  }

  void setLayout(MultiViewLayout next) {
    if (_layout == next) return;
    _layout = next;
    notifyListeners();
  }

  void selectAudioFocus(int index) {
    if (index < 0 || index >= _slots.length) return;
    _allMuted = false;
    _activeAudioIndex = index;
    notifyListeners();
  }

  void toggleAllMuted() {
    _allMuted = !_allMuted;
    notifyListeners();
  }

  bool addSlot(LiveCardItem item) {
    if (_slots.length >= maxSlots) return false;
    // Prevent duplicate platform+room in the same wall.
    final exists = _slots.any(
      (s) => s.platformId == item.platformId && s.roomId == item.roomId,
    );
    if (exists) return false;
    _slots.add(item);
    if (_slots.length == 1) {
      _activeAudioIndex = 0;
    } else if (_slots.length > 2 && _layout == MultiViewLayout.dual) {
      _layout = MultiViewLayout.quad;
    }
    notifyListeners();
    return true;
  }

  void replaceSlot(int index, LiveCardItem item) {
    if (index < 0 || index >= _slots.length) return;
    _slots[index] = item;
    notifyListeners();
  }

  void updateSlotByKey(
    String roomKey,
    LiveCardItem Function(LiveCardItem current) updater,
  ) {
    final index = _slots.indexWhere((s) => s.roomKey == roomKey);
    if (index < 0) return;
    _slots[index] = updater(_slots[index]);
    notifyListeners();
  }

  void removeSlot(int index) {
    if (index < 0 || index >= _slots.length) return;
    _slots.removeAt(index);
    if (_slots.isEmpty) {
      _activeAudioIndex = 0;
    } else if (_activeAudioIndex >= _slots.length) {
      _activeAudioIndex = _slots.length - 1;
    } else if (index < _activeAudioIndex) {
      _activeAudioIndex -= 1;
    }
    notifyListeners();
  }

  void promoteToPrimary(int index) {
    if (index <= 0 || index >= _slots.length) return;
    final selected = _slots.removeAt(index);
    _slots.insert(0, selected);
    _activeAudioIndex = 0;
    _allMuted = false;
    notifyListeners();
  }
}
