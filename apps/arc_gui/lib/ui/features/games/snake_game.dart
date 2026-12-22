import 'dart:math';

import 'package:flutter/material.dart';

enum SnakeDirection { up, down, left, right }

/// Pure deterministic Snake simulation for the Flutter Waiting Room.
class SnakeState {
  SnakeState({
    this.cols = 20,
    this.rows = 12,
    int seed = 42,
  })  : _rng = Random(seed),
        body = [const Point(8, 6), const Point(7, 6), const Point(6, 6)],
        direction = SnakeDirection.right,
        _pendingDirection = SnakeDirection.right,
        score = 0,
        gameOver = false {
    food = _spawnFood();
  }

  final int cols;
  final int rows;
  final Random _rng;
  List<Point<int>> body;
  SnakeDirection direction;
  SnakeDirection _pendingDirection;
  late Point<int> food;
  int score;
  bool gameOver;

  void turn(SnakeDirection next) {
    final isOpposite = (direction == SnakeDirection.up && next == SnakeDirection.down) ||
        (direction == SnakeDirection.down && next == SnakeDirection.up) ||
        (direction == SnakeDirection.left && next == SnakeDirection.right) ||
        (direction == SnakeDirection.right && next == SnakeDirection.left);
    if (!isOpposite) {
      _pendingDirection = next;
    }
  }

  void tick() {
    if (gameOver) return;
    direction = _pendingDirection;
    final head = body.first;
    final next = switch (direction) {
      SnakeDirection.up => Point(head.x, head.y - 1),
      SnakeDirection.down => Point(head.x, head.y + 1),
      SnakeDirection.left => Point(head.x - 1, head.y),
      SnakeDirection.right => Point(head.x + 1, head.y),
    };
    if (next.x < 0 || next.x >= cols || next.y < 0 || next.y >= rows) {
      gameOver = true;
      return;
    }
    final ate = next == food;
    final bodyToCheck = ate ? body : body.sublist(0, body.length - 1);
    if (bodyToCheck.contains(next)) {
      gameOver = true;
      return;
    }
    body = [next, ...bodyToCheck];
    if (ate) {
      score += 10;
      food = _spawnFood();
    }
  }

  Point<int> _spawnFood() {
    for (var tries = 0; tries < 200; tries++) {
      final candidate = Point(_rng.nextInt(cols), _rng.nextInt(rows));
      if (!body.contains(candidate)) return candidate;
    }
    return const Point(0, 0);
  }
}

/// CustomPainter rendering Snake cleanly on both mobile and desktop canvases.
class SnakePainter extends CustomPainter {
  const SnakePainter({
    required this.state,
    required this.snakeColor,
    required this.foodColor,
    required this.gridColor,
  });

  final SnakeState state;
  final Color snakeColor;
  final Color foodColor;
  final Color gridColor;

  @override
  void paint(Canvas canvas, Size size) {
    final cellW = size.width / state.cols;
    final cellH = size.height / state.rows;

    final borderPaint = Paint()
      ..color = gridColor
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.5;
    canvas.drawRect(Offset.zero & size, borderPaint);

    final foodRect = Rect.fromLTWH(
      state.food.x * cellW + 2,
      state.food.y * cellH + 2,
      cellW - 4,
      cellH - 4,
    );
    canvas.drawOval(foodRect, Paint()..color = foodColor);

    for (var i = 0; i < state.body.length; i++) {
      final seg = state.body[i];
      final rect = Rect.fromLTWH(
        seg.x * cellW + 1.5,
        seg.y * cellH + 1.5,
        cellW - 3,
        cellH - 3,
      );
      canvas.drawRRect(
        RRect.fromRectAndRadius(rect, const Radius.circular(4)),
        Paint()..color = i == 0 ? snakeColor : snakeColor.withValues(alpha: 0.78),
      );
    }
  }

  @override
  bool shouldRepaint(covariant SnakePainter oldDelegate) => true;
}
