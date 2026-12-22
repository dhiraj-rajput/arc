import 'package:flutter/foundation.dart';

import '../models/arc_models.dart';
import '../services/arc_backend.dart';

/// Shared application repository & state notifier feeding all MVVM screens.
class ArcRepository extends ChangeNotifier {
  ArcRepository({required ArcBackend backend}) : _backend = backend;

  final ArcBackend _backend;

  ArcWhoami? whoami;
  ArcDaemonStatus? status;
  List<ArcTransferItem> transfers = const [];
  List<ArcOfferItem> offers = const [];
  List<ArcApprovalItem> approvals = const [];
  List<ArcContactSummary> contacts = const [];
  List<ArcHistoryEntry> history = const [];
  List<ArcDoctorCheck> doctorChecks = const [];
  ArcBenchmarkResult? lastBenchmark;
  String? lastError;
  bool loading = false;

  String get transportLabel => _backend.transportLabel;

  Future<void> refreshAll() async {
    loading = true;
    lastError = null;
    notifyListeners();
    try {
      final results = await Future.wait([
        _backend.whoami(),
        _backend.status(),
        _backend.listTransfers(),
        _backend.listOffers(),
        _backend.listApprovals(),
        _backend.listContacts(),
        _backend.listHistory(),
        _backend.doctor(),
      ]);
      whoami = results[0] as ArcWhoami;
      status = results[1] as ArcDaemonStatus;
      transfers = results[2] as List<ArcTransferItem>;
      offers = results[3] as List<ArcOfferItem>;
      approvals = results[4] as List<ArcApprovalItem>;
      contacts = results[5] as List<ArcContactSummary>;
      history = results[6] as List<ArcHistoryEntry>;
      doctorChecks = results[7] as List<ArcDoctorCheck>;
    } catch (err) {
      lastError = err.toString();
    } finally {
      loading = false;
      notifyListeners();
    }
  }

  Future<ArcSendResult> send({
    required List<String> paths,
    String? to,
    String? note,
    bool approve = false,
    int? limitRateBps,
  }) async {
    final res = await _backend.send(
      paths: paths,
      to: to,
      note: note,
      approve: approve,
      limitRateBps: limitRateBps,
    );
    await refreshAll();
    return res;
  }

  Future<ArcGetResult> getByTicket({
    required String ticket,
    String? outDir,
    int? limitRateBps,
  }) async {
    final res = await _backend.getByTicket(
      ticket: ticket,
      outDir: outDir,
      limitRateBps: limitRateBps,
    );
    await refreshAll();
    return res;
  }

  Future<void> pauseTransfer(String transferId) async {
    await _backend.pauseTransfer(transferId);
    transfers = await _backend.listTransfers();
    notifyListeners();
  }

  Future<void> resumeTransfer(String transferId) async {
    await _backend.resumeTransfer(transferId);
    transfers = await _backend.listTransfers();
    notifyListeners();
  }

  Future<void> cancelTransfer(String transferId) async {
    await _backend.cancelTransfer(transferId);
    transfers = await _backend.listTransfers();
    notifyListeners();
  }

  Future<ArcOfferManifest> fetchOfferManifest(String offerId) =>
      _backend.fetchOfferManifest(offerId);

  Future<ArcGetResult> acceptOffer(
    String offerId, {
    String? outDir,
    List<int>? selection,
  }) async {
    final res = await _backend.acceptOffer(
      offerId,
      outDir: outDir,
      selection: selection,
    );
    await refreshAll();
    return res;
  }

  Future<void> declineOffer(String offerId, {String? reason}) async {
    await _backend.declineOffer(offerId, reason: reason);
    offers = await _backend.listOffers();
    notifyListeners();
  }

  Future<void> respondApproval(String transferId, {required bool allow}) async {
    await _backend.respondApproval(transferId, allow: allow);
    approvals = await _backend.listApprovals();
    notifyListeners();
  }

  Future<Map<String, dynamic>> startPairing() => _backend.startPairing();

  Future<ArcBenchmarkResult> runBenchmark({
    String workload = 'large',
    int sizeMb = 16,
    int runs = 2,
    String cc = 'bbr',
  }) async {
    final res = await _backend.runBenchmark(
      workload: workload,
      sizeMb: sizeMb,
      runs: runs,
      cc: cc,
    );
    lastBenchmark = res;
    notifyListeners();
    return res;
  }

  Future<void> setBandwidthLimit(String key, int bps) async {
    await _backend.setConfig(key, bps.toString());
    notifyListeners();
  }

  @override
  void dispose() {
    _backend.dispose();
    super.dispose();
  }
}
