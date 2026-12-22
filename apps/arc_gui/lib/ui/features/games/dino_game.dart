import 'dart:math';

import 'package:flutter/material.dart';

/// Deterministic single-obstacle model for Flutter Canvas Dino Dash.
class DinoObstacle {
  const DinoObstacle({
    required this.x,
    required this.width,
    required this.height,
    required this.flying,
  });

  final double x;
  final double width;
  final double height;
  final bool flying;

  DinoObstacle moved(double dx) => DinoObstacle(
        x: x - dx,
        width: width,
        height: height,
        flying: flying,
      );
}

/// Pure deterministic simulation state for Dino Dash (mobile & desktop Waiting Room).
class DinoState {
  DinoState({
    required this.seed,
    this.y = 0,
    this.vy = 0,
    this.ducking = false,
    this.speed = 320,
    this.score = 0,
    this.gameOver = false,
    this.obstacles = const [],
    this.spawnCooldown = 0.9,
  }) : rng = Random(seed);

  final int seed;
  final Random rng;
  double y;
  double vy;
  bool ducking;
  double speed;
  int score;
  bool gameOver;
  List<DinoObstacle> obstacles;
  double spawnCooldown;

  static const double gravity = -1500;
  static const double jumpVelocity = 560;
  static const double playerX = 64;
  static const double playerWidth = 30;
  double get playerHeight => ducking && y <= 1 ? 22 : 42;

  void jump() {
    if (gameOver) return;
    if (y <= 0.5) {
      vy = jumpVelocity;
      ducking = false;
    }
  }

  void setDuck(bool active) {
    if (gameOver) return;
    ducking = active;
    if (active && y > 0) {
      vy = min(vy, -360);
    }
  }

  void step(double dt) {
    if (gameOver) return;
    final clampedDt = dt.clamp(0.0, 0.05);

    y += vy * clampedDt;
    vy += gravity * clampedDt;
    if (y < 0) {
      y = 0;
      vy = 0;
    }

    speed = min(640, speed + 8 * clampedDt);
    score += (speed * clampedDt * 0.1).round();

    final moved = obstacles
        .map((o) => o.moved(speed * clampedDt))
        .where((o) => o.x + o.width > -20)
        .toList();

    spawnCooldown -= clampedDt;
    if (spawnCooldown <= 0) {
      final flying = score > 80 && rng.nextDouble() < 0.35;
      moved.add(
        DinoObstacle(
          x: 680,
          width: flying ? 34 : 22 + rng.nextInt(14).toDouble(),
          height: flying ? 20 : 30 + rng.nextInt(18).toDouble(),
          flying: flying,
        ),
      );
      spawnCooldown = 0.85 + rng.nextDouble() * 0.7;
    }
    obstacles = moved;

    for (final o in obstacles) {
      final oBottom = o.flying ? 28.0 : 0.0;
      final oTop = oBottom + o.height;
      final pBottom = y;
      final pTop = y + playerHeight;
      final xOverlap = playerX + playerWidth - 4 > o.x && playerX + 4 < o.x + o.width;
      final yOverlap = pTop - 4 > oBottom && pBottom + 4 < oTop;
      if (xOverlap && yOverlap) {
        gameOver = true;
        break;
      }
    }
  }
}

/// CustomPainter rendering Dino Dash crisply on mobile and desktop canvases.
class DinoPainter extends CustomPainter {
  const DinoPainter({
    required this.state,
    required this.primary,
    required this.onSurface,
    required this.errorColor,
  });

  final DinoState state;
  final Color primary;
  final Color onSurface;
  final Color errorColor;

  @override
  void paint(Canvas canvas, Size size) {
    final groundY = size.height - 28;
    final groundPaint = Paint()
      ..color = onSurface.withValues(alpha: 0.65)
      ..strokeWidth = 2;
    canvas.drawLine(Offset(0, groundY), Offset(size.width, groundY), groundPaint);

    final scaleX = size.width / 640.0;
    final dinoRect = Rect.fromLTWH(
      DinoState.playerX * scaleX,
      groundY - state.y - state.playerHeight,
      DinoState.playerWidth * scaleX,
      state.playerHeight,
    );
    canvas.drawRRect(
      RRect.fromRectAndRadius(dinoRect, const Radius.circular(6)),
      Paint()..color = state.gameOver ? errorColor : primary,
    );
    if (state.gameOver) {
      final crossPaint = Paint()
        ..color = Colors.white
        ..strokeWidth = 2.5;
      canvas.drawLine(
        dinoRect.topLeft + const Offset(5, 5),
        dinoRect.bottomRight - const Offset(5, 5),
        crossPaint,
      );
      canvas.drawLine(
        dinoRect.topRight + const Offset(-5, 5),
        dinoRect.bottomLeft + const Offset(5, -5),
        crossPaint,
      );
    }

    final obsPaint = Paint()..color = onSurface.withValues(alpha: 0.85);
    for (final o in state.obstacles) {
      final bottom = groundY - (o.flying ? 28.0 : 0.0);
      final rect = Rect.fromLTWH(
        o.x * scaleX,
        bottom - o.height,
        o.width * scaleX,
        o.height,
      );
      canvas.drawRRect(
        RRect.fromRectAndRadius(rect, const Radius.circular(4)),
        obsPaint,
      );
    }
  }

  @override
  bool shouldRepaint(covariant DinoPainter oldDelegate) => true;
}
