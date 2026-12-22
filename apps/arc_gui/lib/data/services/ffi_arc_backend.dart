import 'dart:convert';
import 'dart:ffi';
import 'dart:io';

import 'package:ffi/ffi.dart';

import '../models/arc_models.dart';
import 'arc_backend.dart';

typedef _StartNative = Pointer<Void> Function(Pointer<Utf8>, Uint8);
typedef _StartDart = Pointer<Void> Function(Pointer<Utf8>, int);
typedef _RpcNative = Pointer<Utf8> Function(Pointer<Void>, Pointer<Utf8>);
typedef _RpcDart = Pointer<Utf8> Function(Pointer<Void>, Pointer<Utf8>);
typedef _FreeStrNative = Void Function(Pointer<Utf8>);
typedef _FreeStrDart = void Function(Pointer<Utf8>);
typedef _StopNative = Void Function(Pointer<Void>);
typedef _StopDart = void Function(Pointer<Void>);

/// Mobile (Android/iOS) in-process `ArcBackend` invoking `crates/arc-ffi` via `dart:ffi`.
class FfiArcBackend implements ArcBackend {
  FfiArcBackend._({
    required DynamicLibrary library,
    required Pointer<Void> handle,
  })  : _handle = handle,
        _rpcFn = library.lookupFunction<_RpcNative, _RpcDart>('arc_ffi_rpc'),
        _freeStrFn = library.lookupFunction<_FreeStrNative, _FreeStrDart>(
          'arc_ffi_free_string',
        ),
        _stopFn = library.lookupFunction<_StopNative, _StopDart>('arc_ffi_stop');

  Pointer<Void> _handle;
  final _RpcDart _rpcFn;
  final _FreeStrDart _freeStrFn;
  final _StopDart _stopFn;
  int _nextId = 1;

  /// Loads `libarc_ffi` for the current platform and boots an embedded Arc engine under `dataDir`.
  static FfiArcBackend open({required String dataDir, bool lanOnly = false}) {
    final library = Platform.isIOS
        ? DynamicLibrary.process()
        : Platform.isAndroid
            ? DynamicLibrary.open('libarc_ffi.so')
            : Platform.isMacOS
                ? DynamicLibrary.open('libarc_ffi.dylib')
                : Platform.isWindows
                    ? DynamicLibrary.open('arc_ffi.dll')
                    : DynamicLibrary.open('libarc_ffi.so');

    final startFn = library.lookupFunction<_StartNative, _StartDart>('arc_ffi_start');
    final dirPtr = dataDir.toNativeUtf8();
    try {
      final handle = startFn(dirPtr, lanOnly ? 1 : 0);
      if (handle == nullptr) {
        throw StateError('arc_ffi_start returned null for $dataDir');
      }
      return FfiArcBackend._(library: library, handle: handle);
    } finally {
      malloc.free(dirPtr);
    }
  }

  @override
  String get transportLabel => 'Embedded Rust FFI (in-process)';

  Future<Map<String, dynamic>> _call(
    String method, [
    Map<String, dynamic>? params,
  ]) async {
    if (_handle == nullptr) {
      throw StateError('Embedded Arc FFI node has been stopped');
    }
    final payload = jsonEncode({
      'jsonrpc': '2.0',
      'id': _nextId++,
      'method': method,
      if (params != null) 'params': params,
    });
    final reqPtr = payload.toNativeUtf8();
    Pointer<Utf8> respPtr = nullptr;
    try {
      respPtr = _rpcFn(_handle, reqPtr);
      if (respPtr == nullptr) {
        throw StateError('arc_ffi_rpc returned null');
      }
      final decoded = jsonDecode(respPtr.toDartString()) as Map<String, dynamic>;
      if (decoded.containsKey('error')) {
        final err = decoded['error'] as Map<String, dynamic>;
        throw StateError('${err['message'] ?? 'FFI RPC error'}');
      }
      return (decoded['result'] as Map<String, dynamic>?) ?? <String, dynamic>{};
    } finally {
      malloc.free(reqPtr);
      if (respPtr != nullptr) {
        _freeStrFn(respPtr);
      }
    }
  }

  @override
  Future<ArcWhoami> whoami() async => ArcWhoami.fromJson(await _call('identity.whoami'));

  @override
  Future<ArcDaemonStatus> status() async => ArcDaemonStatus.fromJson(await _call('status'));

  @override
  Future<List<ArcTransferItem>> listTransfers() async {
    final res = await _call('transfers.list');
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
    final res = await _call('send', {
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
    final res = await _call('get', {
      'ticket': ticket,
      if (outDir != null && outDir.isNotEmpty) 'outDir': outDir,
      if (limitRateBps != null) 'limitRateBps': limitRateBps,
    });
    return ArcGetResult.fromJson(res);
  }

  @override
  Future<void> pauseTransfer(String transferId) async {
    await _call('pause', {'transferId': transferId});
  }

  @override
  Future<void> resumeTransfer(String transferId) async {
    await _call('resume', {'transferId': transferId});
  }

  @override
  Future<void> cancelTransfer(String transferId) async {
    await _call('cancel', {'transferId': transferId});
  }

  @override
  Future<List<ArcOfferItem>> listOffers() async {
    final res = await _call('offers.list');
    return ((res['offers'] as List<dynamic>?) ?? const [])
        .whereType<Map<String, dynamic>>()
        .map(ArcOfferItem.fromJson)
        .toList();
  }

  @override
  Future<ArcOfferManifest> fetchOfferManifest(String offerId) async =>
      ArcOfferManifest.fromJson(
        await _call('offers.manifest', {'offerId': offerId}),
      );

  @override
  Future<ArcGetResult> acceptOffer(
    String offerId, {
    String? outDir,
    List<int>? selection,
  }) async {
    final res = await _call('offers.accept', {
      'offerId': offerId,
      if (outDir != null && outDir.isNotEmpty) 'outDir': outDir,
      if (selection != null) 'selection': selection,
    });
    return ArcGetResult.fromJson(res);
  }

  @override
  Future<void> declineOffer(String offerId, {String? reason}) async {
    await _call('offers.decline', {
      'offerId': offerId,
      if (reason != null && reason.isNotEmpty) 'reason': reason,
    });
  }

  @override
  Future<List<ArcApprovalItem>> listApprovals() async {
    final res = await _call('approvals.list');
    return ((res['approvals'] as List<dynamic>?) ?? const [])
        .whereType<Map<String, dynamic>>()
        .map(ArcApprovalItem.fromJson)
        .toList();
  }

  @override
  Future<void> respondApproval(String transferId, {required bool allow}) async {
    await _call('approvals.respond', {'transferId': transferId, 'allow': allow});
  }

  @override
  Future<List<ArcContactSummary>> listContacts() async {
    final res = await _call('contacts.list');
    return ((res['contacts'] as List<dynamic>?) ?? const [])
        .whereType<Map<String, dynamic>>()
        .map(ArcContactSummary.fromJson)
        .toList();
  }

  @override
  Future<Map<String, dynamic>> startPairing() async => _call('pair.start', {});

  @override
  Future<List<ArcHistoryEntry>> listHistory({int limit = 50}) async {
    final res = await _call('history', {'limit': limit});
    return ((res['entries'] as List<dynamic>?) ?? const [])
        .whereType<Map<String, dynamic>>()
        .map(ArcHistoryEntry.fromJson)
        .toList();
  }

  @override
  Future<List<ArcDoctorCheck>> doctor() async {
    final res = await _call('doctor');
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
    final res = await _call('benchmark.run', {
      'workload': workload,
      'sizeMb': sizeMb,
      'runs': runs,
      'cc': cc,
    });
    return ArcBenchmarkResult.fromJson(res);
  }

  @override
  Future<void> setConfig(String key, String jsonValue) async {
    final cur = await _call('config.get', {'key': key});
    final version = (cur['version'] as num?)?.toInt() ?? 0;
    await _call('config.set', {
      'key': key,
      'value': jsonValue,
      'expectedVersion': version,
    });
  }

  @override
  Future<String?> getConfig(String key) async {
    final cur = await _call('config.get', {'key': key});
    return cur['value'] as String?;
  }

  @override
  void dispose() {
    if (_handle != nullptr) {
      _stopFn(_handle);
      _handle = nullptr;
    }
  }
}
