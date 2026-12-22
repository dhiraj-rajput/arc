import '../models/arc_models.dart';
import 'arc_backend.dart';

/// Deterministic in-memory `ArcBackend` used in widget tests and offline UI previews.
class FakeArcBackend implements ArcBackend {
  FakeArcBackend()
      : _transfers = [
          const ArcTransferItem(
            transferId: 'tr-demo-01',
            state: 'transferring',
            bytesTransferred: 48 * 1024 * 1024,
            totalBytes: 128 * 1024 * 1024,
            throughputBps: 24 * 1024 * 1024,
            etaSecs: 4,
            stalled: false,
            route: 'direct · internet',
          ),
        ],
        _offers = [
          const ArcOfferItem(
            offerId: 'offer-demo-01',
            fromLabel: '@sam-7F3A',
            state: 'pending',
            fileCount: 3,
            totalBytes: 18 * 1024 * 1024,
            topNames: ['design.fig', 'notes.md', 'assets/logo.png'],
            note: 'Sprint 4 assets',
            expiresAtUnix: 2000000000,
          ),
        ],
        _approvals = [
          const ArcApprovalItem(
            transferId: 'appr-001',
            rootHash: 'abcdef0123456789abcdef0123456789',
            waitingPeers: ['peer-9988'],
          ),
        ],
        _contacts = [
          const ArcContactSummary(
            handle: '@sam-7F3A',
            fingerprint: '7f3a001122334455',
            policy: 'auto-accept',
            deviceCount: 2,
            fullyTrusted: true,
          ),
        ],
        _history = [
          const ArcHistoryEntry(
            transferId: 'hist-001',
            direction: 'get',
            peerOrTicket: '@sam-7F3A',
            rootHash: 'deadbeef12345678',
            files: 4,
            totalBytes: 64 * 1024 * 1024,
            destPath: '/Downloads/release-bundle',
            completedAtUnix: 1766000000,
            status: 'completed',
          ),
        ];

  final List<ArcTransferItem> _transfers;
  final List<ArcOfferItem> _offers;
  final List<ArcApprovalItem> _approvals;
  final List<ArcContactSummary> _contacts;
  final List<ArcHistoryEntry> _history;
  final Map<String, String> _config = {};

  @override
  String get transportLabel => 'Preview Backend (in-memory)';

  @override
  Future<ArcWhoami> whoami() async => const ArcWhoami(
        identityFingerprint: 'a1b2c3d4e5f60708',
        shortTag: 'A1B2',
        handle: '@local-A1B2',
        displayName: 'Local Workstation',
        deviceName: 'desktop',
        endpointId: '1122334455667788',
        listenAddrs: ['127.0.0.1:4433'],
        contactCount: 1,
      );

  @override
  Future<ArcDaemonStatus> status() async => ArcDaemonStatus(
        running: true,
        pid: 4242,
        version: '0.1.0',
        uptimeSecs: 360,
        activeTransfers: _transfers.where((t) => t.isActive).length,
        networkMode: 'hybrid',
      );

  @override
  Future<List<ArcTransferItem>> listTransfers() async =>
      List<ArcTransferItem>.unmodifiable(_transfers);

  @override
  Future<ArcSendResult> send({
    required List<String> paths,
    String? to,
    String? note,
    bool approve = false,
    int? limitRateBps,
  }) async {
    final id = 'tx-${_transfers.length + 1}';
    if (approve) {
      _approvals.add(
        ArcApprovalItem(
          transferId: id,
          rootHash: '0123456789abcdef' * 4,
          waitingPeers: const [],
        ),
      );
    }
    return ArcSendResult(
      transferId: id,
      state: 'queued',
      ticket: to == null || to.isEmpty ? 'arc1_demo_$id' : null,
    );
  }

  @override
  Future<ArcGetResult> getByTicket({
    required String ticket,
    String? outDir,
    int? limitRateBps,
  }) async =>
      ArcGetResult(
        transferId: 'get-01',
        outDir: outDir ?? '/Downloads',
        filesReceived: 1,
        bytesReceived: 4096,
      );

  @override
  Future<void> pauseTransfer(String transferId) async {
    _updateState(transferId, 'paused');
  }

  @override
  Future<void> resumeTransfer(String transferId) async {
    _updateState(transferId, 'transferring');
  }

  @override
  Future<void> cancelTransfer(String transferId) async {
    _updateState(transferId, 'cancelled');
  }

  void _updateState(String transferId, String nextState) {
    final idx = _transfers.indexWhere((t) => t.transferId == transferId);
    if (idx < 0) return;
    final cur = _transfers[idx];
    _transfers[idx] = ArcTransferItem(
      transferId: cur.transferId,
      state: nextState,
      bytesTransferred: cur.bytesTransferred,
      totalBytes: cur.totalBytes,
      throughputBps: nextState == 'transferring' ? cur.throughputBps : 0,
      etaSecs: cur.etaSecs,
      stalled: false,
      route: cur.route,
    );
  }

  @override
  Future<List<ArcOfferItem>> listOffers() async =>
      List<ArcOfferItem>.unmodifiable(_offers);

  @override
  Future<ArcOfferManifest> fetchOfferManifest(String offerId) async =>
      ArcOfferManifest(
        offerId: offerId,
        names: const ['design.fig', 'notes.md', 'assets/logo.png'],
        namesComplete: true,
        totalBytes: 18 * 1024 * 1024,
        fileCount: 3,
      );

  @override
  Future<ArcGetResult> acceptOffer(
    String offerId, {
    String? outDir,
    List<int>? selection,
  }) async {
    _offers.removeWhere((o) => o.offerId == offerId);
    return ArcGetResult(
      transferId: offerId,
      outDir: outDir ?? '/Downloads',
      filesReceived: selection?.length ?? 3,
      bytesReceived: 18 * 1024 * 1024,
    );
  }

  @override
  Future<void> declineOffer(String offerId, {String? reason}) async {
    _offers.removeWhere((o) => o.offerId == offerId);
  }

  @override
  Future<List<ArcApprovalItem>> listApprovals() async =>
      List<ArcApprovalItem>.unmodifiable(_approvals);

  @override
  Future<void> respondApproval(String transferId, {required bool allow}) async {
    _approvals.removeWhere((a) => a.transferId == transferId);
  }

  @override
  Future<List<ArcContactSummary>> listContacts() async =>
      List<ArcContactSummary>.unmodifiable(_contacts);

  @override
  Future<Map<String, dynamic>> startPairing() async => {
        'sessionId': 'pair-01',
        'code': '482917',
        'words': ['amber', 'harbor', 'quartz', 'velvet'],
      };

  @override
  Future<List<ArcHistoryEntry>> listHistory({int limit = 50}) async =>
      List<ArcHistoryEntry>.unmodifiable(_history.take(limit));

  @override
  Future<List<ArcDoctorCheck>> doctor() async => const [
        ArcDoctorCheck(name: 'endpoint', status: 'ok', detail: 'Bound UDP IPv4 + IPv6'),
        ArcDoctorCheck(name: 'relay', status: 'ok', detail: 'Home relay reachable (24 ms)'),
        ArcDoctorCheck(name: 'udp_gso_gro', status: 'ok', detail: 'Datapath offload active'),
      ];

  @override
  Future<ArcBenchmarkResult> runBenchmark({
    String workload = 'large',
    int sizeMb = 16,
    int runs = 2,
    String cc = 'bbr',
  }) async =>
      ArcBenchmarkResult(
        workload: workload,
        cc: cc,
        filesPerRun: 1,
        bytesPerRun: sizeMb * 1024 * 1024,
        medianTransferMbS: 158.2,
        medianE2eMbS: 150.9,
      );

  @override
  Future<void> setConfig(String key, String jsonValue) async {
    _config[key] = jsonValue;
  }

  @override
  Future<String?> getConfig(String key) async => _config[key];

  @override
  void dispose() {}
}
