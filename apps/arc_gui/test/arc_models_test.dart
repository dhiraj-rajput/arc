import 'package:arc_gui/data/models/arc_models.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('ArcModels parse JSON-RPC payloads cleanly', () {
    final who = ArcWhoami.fromJson({
      'identityFingerprint': 'abcd',
      'shortTag': 'ABCD',
      'handle': '@alice-ABCD',
      'displayName': 'Alice',
      'deviceName': 'laptop',
      'endpointId': '1234',
      'listenAddrs': ['127.0.0.1:4433'],
      'contactCount': 3,
    });
    expect(who.handle, '@alice-ABCD');
    expect(who.contactCount, 3);

    final tr = ArcTransferItem.fromJson({
      'transferId': 't1',
      'state': 'transferring',
      'bytesTransferred': 512,
      'totalBytes': 1024,
      'throughputBps': 2048,
      'stalled': false,
      'route': 'direct · lan',
    });
    expect(tr.progress, closeTo(0.5, 1e-6));
    expect(tr.isActive, isTrue);

    expect(formatBytes(512), '512 B');
    expect(formatBytes(2048), '2.0 KiB');
    expect(formatBytes(5 * 1024 * 1024), '5.0 MiB');
  });
}
