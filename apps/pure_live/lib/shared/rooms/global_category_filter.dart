import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:live_core/live_core.dart';
import 'package:live_store/live_store.dart';
import 'package:live_ui/live_ui.dart';
import 'package:pure_live/app/services.dart';

/// Session-wide active global category filter, initialized from
/// [Settings.defaultLandingCategory] (defaulting to [GlobalCategory.games]).
final NotifierProvider<GlobalCategoryController, GlobalCategory> globalCategoryProvider =
    NotifierProvider<GlobalCategoryController, GlobalCategory>(GlobalCategoryController.new);

/// Manages the active [GlobalCategory] across discovery pages.
final class GlobalCategoryController extends Notifier<GlobalCategory> {
  @override
  GlobalCategory build() {
    try {
      final code = ref.read(storeProvider).settings.get(Settings.defaultLandingCategory);
      return GlobalCategory.fromCode(code);
    } on Object {
      return GlobalCategory.dailyDefault;
    }
  }

  /// Switches the active global category.
  void select(GlobalCategory category) {
    if (state == category) return;
    state = category;
  }

  /// Resets immediately to the clean daily default (`游戏`) on Privacy Mode lock.
  void resetToSafeDefault() {
    state = GlobalCategory.dailyDefault;
  }
}

/// Compact horizontal chip bar for switching [GlobalCategory] on discovery pages.
class GlobalCategoryFilterStrip extends ConsumerWidget {
  /// Creates the filter strip.
  const new({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final active = ref.watch(globalCategoryProvider);
    final scheme = Theme.of(context).colorScheme;
    return DecoratedBox(
      key: const ValueKey('global-category-filter-strip'),
      decoration: BoxDecoration(
        color: scheme.surface,
        border: Border(bottom: BorderSide(color: scheme.outlineVariant.withValues(alpha: 0.45))),
      ),
      child: SizedBox(
        height: 44,
        child: SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          physics: const PureLiveBoundedScrollPhysics(),
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
          child: Row(
            spacing: 8,
            children: [
              for (final category in GlobalCategory.values)
                AppChip(
                  key: ValueKey('global-category-${category.code}'),
                  label: category.label,
                  selected: active == category,
                  onSelected: (_) => ref.read(globalCategoryProvider.notifier).select(category),
                ),
            ],
          ),
        ),
      ),
    );
  }
}
