import 'package:flutter/material.dart';
import 'package:flutter/physics.dart';
import 'package:flutter/services.dart';

/// Material 3 Expressive spring presets matching the approved motion contract.
///
/// - [spatialFast]: tactile presses, capsule slider, small spatial shifts.
/// - [spatialDefault]: card expansion/collapse, corner morphing, mini-stage transitions.
/// - [effectsFast]: opacity/color/reveal transitions (essentially zero overshoot).
class PrismSprings {
  const PrismSprings._();

  static const SpringDescription spatialFast = SpringDescription(
    mass: 1.0,
    stiffness: 800.0,
    damping: 35.0,
  );

  static const SpringDescription spatialDefault = SpringDescription(
    mass: 1.0,
    stiffness: 500.0,
    damping: 32.0,
  );

  static const SpringDescription effectsFast = SpringDescription(
    mass: 1.0,
    stiffness: 1200.0,
    damping: 60.0,
  );

  static SpringDescription reducedMotion(SpringDescription base) {
    // Critically damped equivalent when system requests reduced motion.
    final critical = 2.0 * (base.stiffness * base.mass).abs();
    final damping = _sqrtApprox(critical);
    return SpringDescription(
      mass: base.mass,
      stiffness: base.stiffness,
      damping: damping,
    );
  }

  static double _sqrtApprox(double x) {
    if (x <= 0) return 1.0;
    var r = x / 2.0;
    for (var i = 0; i < 12; i++) {
      r = 0.5 * (r + x / r);
    }
    return r;
  }
}

/// Velocity-preserving interruptible spring driver backed by an unbounded
/// [AnimationController] and [SpringSimulation].
class SpringValueController {
  SpringValueController({
    required TickerProvider vsync,
    double initialValue = 0.0,
    this.spring = PrismSprings.spatialDefault,
  }) : controller = AnimationController.unbounded(
          vsync: vsync,
          value: initialValue,
        );

  final AnimationController controller;
  final SpringDescription spring;

  double get value => controller.value;

  TickerFuture animateTo(
    double target, {
    SpringDescription? overrideSpring,
    bool disableAnimations = false,
  }) {
    if (disableAnimations) {
      controller.value = target;
      return controller.animateTo(target, duration: Duration.zero);
    }
    final activeSpring = overrideSpring ?? spring;
    final sim = SpringSimulation(
      activeSpring,
      controller.value,
      target,
      controller.velocity,
    );
    return controller.animateWith(sim);
  }

  void snapTo(double target) {
    controller.stop();
    controller.value = target;
  }

  void dispose() {
    controller.dispose();
  }
}

/// Tactile wrapper implementing press-down spring compression (`1.0 -> 0.97`),
/// light haptic tick, and zero-wait prefetch / cancel hooks.
class ExpressivePressable extends StatefulWidget {
  const ExpressivePressable({
    super.key,
    required this.child,
    this.onTap,
    this.onLongPress,
    this.onPrefetchDown,
    this.onPrefetchCancel,
    this.pressedScale = 0.97,
    this.enableHaptics = true,
  });

  final Widget child;
  final VoidCallback? onTap;
  final VoidCallback? onLongPress;
  final VoidCallback? onPrefetchDown;
  final VoidCallback? onPrefetchCancel;
  final double pressedScale;
  final bool enableHaptics;

  @override
  State<ExpressivePressable> createState() => _ExpressivePressableState();
}

class _ExpressivePressableState extends State<ExpressivePressable>
    with SingleTickerProviderStateMixin {
  late final SpringValueController _scale;
  bool _down = false;

  @override
  void initState() {
    super.initState();
    _scale = SpringValueController(
      vsync: this,
      initialValue: 1.0,
      spring: PrismSprings.spatialFast,
    );
  }

  @override
  void dispose() {
    _scale.dispose();
    super.dispose();
  }

  void _pressDown() {
    if (_down) return;
    _down = true;
    if (widget.enableHaptics) {
      HapticFeedback.selectionClick();
    }
    widget.onPrefetchDown?.call();
    _scale.animateTo(
      widget.pressedScale,
      disableAnimations: MediaQuery.disableAnimationsOf(context),
    );
  }

  void _release({required bool cancelled}) {
    if (!_down) return;
    _down = false;
    if (cancelled) {
      widget.onPrefetchCancel?.call();
    }
    _scale.animateTo(
      1.0,
      disableAnimations: MediaQuery.disableAnimationsOf(context),
    );
  }

  @override
  Widget build(BuildContext context) {
    return GestureDetector(
      behavior: HitTestBehavior.translucent,
      onTapDown: (_) => _pressDown(),
      onTapUp: (_) => _release(cancelled: false),
      onTapCancel: () => _release(cancelled: true),
      onTap: widget.onTap,
      onLongPress: widget.onLongPress,
      child: AnimatedBuilder(
        animation: _scale.controller,
        builder: (context, child) => Transform.scale(
          scale: _scale.value.clamp(0.90, 1.08),
          child: child,
        ),
        child: widget.child,
      ),
    );
  }
}
