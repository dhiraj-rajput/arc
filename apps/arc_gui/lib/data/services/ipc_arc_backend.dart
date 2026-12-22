import 'dart:async';
import 'dart:convert';
import 'dart:io';

import '../models/arc_models.dart';
import 'arc_backend.dart';

/// Desktop `ArcBackend` speaking JSON-RPC 2.0 NDJSON directly to the local `arcd` daemon
/// over Unix domain socket (Linux/macOS) or Windows named pipe.
class IpcArcBackend implements ArcBackend {
  IpcArcBackend({String? endpoint}) : _endpoint = endpoint ?? resolveDefaultEndpoint();

  final String _endpoint;
  int _nextId = 1;

  @override
  String get transportLabel => 'Desktop IPC ($_endpoint)';

  static String resolveDefaultEndpoint() {
    final override = Platform.environment['ARC_IPC_PATH'];
    if (override != null && override.isNotEmpty) return override;
    if (Platform.isWindows) {
      final user = Platform.environment['USERNAME'] ?? 'user';
      return r'\\.\pipe\arc-' + user;
    }
    final runtimeDir = Platform.environment['XDG_RUNTIME_DIR'];
    if (runtimeDir != null && runtimeDir.isNotEmpty) {
      return '$runtimeDir/arc.sock';
    }
    final home = Platform.environment['HOME'] ?? '/tmp';
    return '$home/.arc/arc.sock';
  }

  Future<Map<String, dynamic>> _rpc(
    String method, [
    Map<String, dynamic>? params,
  ]) async {
    final id = _nextId++;
    final handshakeLine = jsonEncode({
      'jsonrpc': '2.0',
      'id': id * 1000,
      'method': 'handshake',
      'params': {'clientVersion': '0.1.0', 'protocolVersion': 1},
    });
    final callLine = jsonEncode({
      'jsonrpc': '2.0',
      'id': id,
      'method': method,
      if (params != null) 'params': params,
    });

    if (Platform.isWindows) {
      return _windowsNamedPipeRpc(handshakeLine, callLine, id);
    }
    return _unixSocketRpc(handshakeLine, callLine, id);
  }

  Future<Map<String, dynamic>> _unixSocketRpc(
    String handshakeLine,
    String callLine,
    int callId,
  ) async {
    final address = InternetAddress(_endpoint, type: InternetAddressType.unix);
    final socket = await Socket.connect(address, 0, timeout: const Duration(seconds: 5));
    try {
      socket.write('$handshakeLine\n$callLine\n');
      await socket.flush();
      final lines = socket
          .cast<List<int>>()
          .transform(utf8.decoder)
          .transform(const LineSplitter());
      await for (final line in lines) {
        if (line.trim().isEmpty) continue;
        final decoded = jsonDecode(line) as Map<String, dynamic>;
        if (decoded['id'] == callId) {
          if (decoded.containsKey('error')) {
            final err = decoded['error'] as Map<String, dynamic>;
            throw StateError('${err['message'] ?? 'IPC error'}');
          }
          return (decoded['result'] as Map<String, dynamic>?) ?? <String, dynamic>{};
        }
      }
      throw StateError('IPC connection closed before response for request $callId');
    } finally {
      await socket.close();
    }
  }

  Future<Map<String, dynamic>> _windowsNamedPipeRpc(
    String handshakeLine,
    String callLine,
    int callId,
  ) async {
    final pipe = await File(_endpoint).open(mode: FileMode.append);
    try {
      await pipe.writeString('$handshakeLine\n$callLine\n');
      await pipe.flush();
      final buffer = StringBuffer();
      final chunk = List<int>.filled(4096, 0);
      while (true) {
        final read = await pipe.readInto(chunk);
        if (read <= 0) break;
        buffer.write(utf8.decode(chunk.sublist(0, read), allowMalformed: true));
        final text = buffer.toString();
        for (final line in const LineSplitter().convert(text)) {
          if (line.trim().isEmpty) continue;
          try {
            final decoded = jsonDecode(line) as Map<String, dynamic>;
            if (decoded['id'] == callId) {
              if (decoded.containsKey('error')) {
                final err = decoded['error'] as Map<String, dynamic>;
                throw StateError('${err['message'] ?? 'IPC error'}');
              }
              return (decoded['result'] as Map<String, dynamic>?) ??
                  <String, dynamic>{};
            }
          } on FormatException {
            // Incomplete line; keep reading.
          }
        }
      }
      throw StateError('Named pipe closed before response for request $callId');
    } finally {
      await pipe.close();
    }
  }

  @override
  Future<ArcWhoami> whoami() async => ArcWhoami.fromJson(await _rpc('identity.whoami'));

  @override
  Future<ArcDaemonStatus> status() async => ArcDaemonStatus.fromJson(await _rpc('status'));

  @override
  Future<List<ArcTransferItem>> listTransfers() async {
    final res = await _rpc('transfers.list');
    return ((res['transfers'] as List<dynamic>?) ?? const [])
        .whereType<Map<String, dynamic>>()
        .map(ArcTransferItem.fromJson)
        .toList();
  }

  @override
  Future<ArcSendResult> send({
    required List<String> paths,
    String? to,
    String? note,
    bool approve = false,
    int? limitRateBps,
  }) async {
    final res = await _rpc('send', {
      'paths': paths,
      if (to != null && to.isNotEmpty) 'to': to,
      if (note != null && note.isNotEmpty) 'note': note,
      if (approve) 'approve': true,
      if (limitRateBps != null) 'limitRateBps': limitRateBps,
    });
    return ArcSendResult.fromJson(res);
  }

  @override
  Future<ArcGetResult> getByTicket({
    required String ticket,
    String? outDir,
    int? limitRateBps,
  }) async {
    final res = await _rpc('get', {
      'ticket': ticket,
      if (outDir != null && outDir.isNotEmpty) 'outDir': outDir,
      if (limitRateBps != null) 'limitRateBps': limitRateBps,
    });
    return ArcGetResult.fromJson(res);
  }

  @override
  Future<void> pauseTransfer(String transferId) async {
    await _rpc('pause', {'transferId': transferId});
  }

  @override
  Future<void> resumeTransfer(String transferId) async {
    await _rpc('resume', {'transferId': transferId});
  }

  @override
  Future<void> cancelTransfer(String transferId) async {
    await _rpc('cancel', {'transferId': transferId});
  }

  @override
  Future<List<ArcOfferItem>> listOffers() async {
    final res = await _rpc('offers.list');
    return ((res['offers'] as List<dynamic>?) ?? const [])
        .whereType<Map<String, dynamic>>()
        .map(ArcOfferItem.fromJson)
        .toList();
  }

  @override
  Future<ArcOfferManifest> fetchOfferManifest(String offerId) async =>
      ArcOfferManifest.fromJson(
        await _rpc('offers.manifest', {'offerId': offerId}),
      );

  @override
  Future<ArcGetResult> acceptOffer(
    String offerId, {
    String? outDir,
    List<int>? selection,
  }) async {
    final res = await _rpc('offers.accept', {
      'offerId': offerId,
      if (outDir != null && outDir.isNotEmpty) 'outDir': outDir,
      if (selection != null) 'selection': selection,
    });
    return ArcGetResult.fromJson(res);
  }

  @override
  Future<void> declineOffer(String offerId, {String? reason}) async {
    await _rpc('offers.decline', {
      'offerId': offerId,
      if (reason != null && reason.isNotEmpty) 'reason': reason,
    });
  }

  @override
  Future<List<ArcApprovalItem>> listApprovals() async {
    final res = await _rpc('approvals.list');
    return ((res['approvals'] as List<dynamic>?) ?? const [])
        .whereType<Map<String, dynamic>>()
        .map(ArcApprovalItem.fromJson)
        .toList();
  }

  @override
  Future<void> respondApproval(String transferId, {required bool allow}) async {
    await _rpc('approvals.respond', {'transferId': transferId, 'allow': allow});
  }

  @override
  Future<List<ArcContactSummary>> listContacts() async {
    final res = await _rpc('contacts.list');
    return ((res['contacts'] as List<dynamic>?) ?? const [])
        .whereType<Map<String, dynamic>>()
        .map(ArcContactSummary.fromJson)
        .toList();
  }

  @override
  Future<Map<String, dynamic>> startPairing() async => _rpc('pair.start', {});

  @override
  Future<List<ArcHistoryEntry>> listHistory({int limit = 50}) async {
    final res = await _rpc('history', {'limit': limit});
    return ((res['entries'] as List<dynamic>?) ?? const [])
        .whereType<Map<String, dynamic>>()
        .map(ArcHistoryEntry.fromJson)
        .toList();
  }

  @override
  Future<List<ArcDoctorCheck>> doctor() async {
    final res = await _rpc('doctor');
    return ((res['checks'] as List<dynamic>?) ?? const [])
        .whereType<Map<String, dynamic>>()
        .map(ArcDoctorCheck.fromJson)
        .toList();
  }

  @override
  Future<ArcBenchmarkResult> runBenchmark({
    String workload = 'large',
    int sizeMb = 16,
    int runs = 2,
    String cc = 'bbr',
  }) async {
    final res = await _rpc('benchmark.run', {
      'workload': workload,
      'sizeMb': sizeMb,
      'runs': runs,
      'cc': cc,
    });
    return ArcBenchmarkResult.fromJson(res);
  }

  @override
  Future<void> setConfig(String key, String jsonValue) async {
    final cur = await _rpc('config.get', {'key': key});
    final version = (cur['version'] as num?)?.toInt() ?? 0;
    await _rpc('config.set', {
      'key': key,
      'value': jsonValue,
      'expectedVersion': version,
    });
  }

  @override
  Future<String?> getConfig(String key) async {
    final cur = await _rpc('config.get', {'key': key});
    return cur['value'] as String?;
  }

  @override
  void dispose() {}
}
