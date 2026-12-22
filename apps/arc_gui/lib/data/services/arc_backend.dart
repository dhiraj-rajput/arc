import '../models/arc_models.dart';

/// Unified backend interface implemented by:
/// - `IpcArcBackend` on Desktop (Linux, macOS, Windows) over `arcd` Unix socket / named pipe.
/// - `FfiArcBackend` on Mobile (Android, iOS) over `crates/arc-ffi` in-process Rust engine.
/// - `FakeArcBackend` in widget tests and UI previews.
abstract class ArcBackend {
  String get transportLabel;

  Future<ArcWhoami> whoami();
  Future<ArcDaemonStatus> status();
  Future<List<ArcTransferItem>> listTransfers();
  Future<ArcSendResult> send({
    required List<String> paths,
    String? to,
    String? note,
    bool approve = false,
    int? limitRateBps,
  });
  Future<ArcGetResult> getByTicket({
    required String ticket,
    String? outDir,
    int? limitRateBps,
  });
  Future<void> pauseTransfer(String transferId);
  Future<void> resumeTransfer(String transferId);
  Future<void> cancelTransfer(String transferId);
  Future<List<ArcOfferItem>> listOffers();
  Future<ArcOfferManifest> fetchOfferManifest(String offerId);
  Future<ArcGetResult> acceptOffer(
    String offerId, {
    String? outDir,
    List<int>? selection,
  });
  Future<void> declineOffer(String offerId, {String? reason});
  Future<List<ArcApprovalItem>> listApprovals();
  Future<void> respondApproval(String transferId, {required bool allow});
  Future<List<ArcContactSummary>> listContacts();
  Future<Map<String, dynamic>> startPairing();
  Future<List<ArcHistoryEntry>> listHistory({int limit = 50});
  Future<List<ArcDoctorCheck>> doctor();
  Future<ArcBenchmarkResult> runBenchmark({
    String workload = 'large',
    int sizeMb = 16,
    int runs = 2,
    String cc = 'bbr',
  });
  Future<void> setConfig(String key, String jsonValue);
  Future<String?> getConfig(String key);
  void dispose();
}
