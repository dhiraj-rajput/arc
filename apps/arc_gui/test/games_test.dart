import 'dart:math';

import 'package:arc_gui/ui/features/games/dino_game.dart';
import 'package:arc_gui/ui/features/games/snake_game.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('DinoState jumps, lands, and advances score deterministically', () {
    final a = DinoState(seed: 12);
    final b = DinoState(seed: 12);
    a.jump();
    b.jump();
    for (var i = 0; i < 30; i++) {
      a.step(0.033);
      b.step(0.033);
    }
    expect(a.score, greaterThan(0));
    expect(a.score, equals(b.score));
    expect(a.y, closeTo(b.y, 1e-9));
  });

  test('SnakeState moves, prevents 180-degree reversal, and detects wall collision', () {
    final s = SnakeState(cols: 10, rows: 10, seed: 5);
    final initialHead = s.body.first;
    s.turn(SnakeDirection.left); // opposite of right; ignored
    s.tick();
    expect(s.body.first, Point(initialHead.x + 1, initialHead.y));

    for (var i = 0; i < 20 && !s.gameOver; i++) {
      s.tick();
    }
    expect(s.gameOver, isTrue);
  });
}
