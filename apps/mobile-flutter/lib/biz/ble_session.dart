/// BLE session lifecycle, auto-lock timer, and APDU command dispatch.
///
/// Extracted from [AppState] to separate BLE/session concerns from global
/// app state management (ChangeNotifier, navigation, settings).
///
/// Responsibilities:
///   1. **Auto-lock timers** — a background timeout and a foreground idle
///      timeout (sliding window: every user interaction restarts it); both
///      lock the wallet and fire [onWalletLocked].
///   2. **APDU-BLE bridge** — parses incoming raw APDU bytes. Chain commands
///      go to the Rust chain-app host (parked reviews reach
///      [SignConfirmation]); OS/app-level frames go to [ApduHandler].
///   3. **BLE advertising management** — thin wrappers around
///      [IBlePeripheral] with _wasAdvertising flag tracking for
///      foreground/background transitions.
///
/// The peripheral is NOT owned — set via the [blePeripheral] setter.
/// The caller is responsible for creating and disposing the peripheral.
library;

import 'dart:async';

import 'package:flutter/foundation.dart';

import '../core/interfaces/ble_peripheral.dart';
import '../core/interfaces/chain_host_service.dart';
import '../core/interfaces/wallet_service.dart';
import '../core/models/apdu_message.dart';
import '../core/models/ble_types.dart';
import '../core/models/chain.dart';
import '../core/models/chain_host_reply.dart';
import '../core/models/chain_host_review_mapper.dart';
import '../protocols/apdu/apdu_constants.dart';
import 'apdu_handler.dart';
import 'sign_confirmation.dart';

/// Manages BLE session lifecycle, auto-lock timer, and APDU dispatch.
class BleSession {
  // ── Dependencies ──────────────────────────────────────────────────────

  final IWalletService _walletService;
  final ApduHandler _apduHandler;
  final SignConfirmation _signConfirmation;

  /// Rust chain-app host. Every chain command is routed here; `null` or an
  /// unavailable host answers INS_NOT_SUPPORTED instead of falling back to a
  /// second Dart implementation.
  final IChainHostService? _chainHost;

  // ── Auto-lock state ──────────────────────────────────────────────────

  DateTime? _backgroundedAt;
  Timer? _lockTimer;
  Timer? _idleTimer;
  bool _wasAdvertising = false;

  /// Whether the app is in the foreground. Maintained by
  /// [onAppBackgrounded] / [onAppForegrounded]; the idle timer only runs
  /// while this is `true`.
  bool _isForeground = true;

  /// True while a sign / address confirmation is pending. The idle timer is
  /// suspended so a user reviewing a request is never locked out mid-review.
  bool _idleLockSuppressed = false;

  /// Background timeout before locking.
  final Duration autoLockDuration;

  /// Foreground idle timeout (sliding window: every interaction restarts it).
  final Duration idleLockDuration;

  /// Called when the auto-lock timer fires and the wallet is locked.
  ///
  /// The caller should update UI (e.g. navigate to Unlock screen).
  void Function()? onWalletLocked;

  // ── BLE state ────────────────────────────────────────────────────────

  IBlePeripheral? _blePeripheral;
  StreamSubscription<Uint8List>? _apduSub;
  StreamSubscription<BleState>? _stateSub;
  BleState? _lastBleState;
  String? _seedHex;

  // ── Constructor ──────────────────────────────────────────────────────

  BleSession({
    required this._walletService,
    required this._apduHandler,
    required this._signConfirmation,
    this._chainHost,
    this.autoLockDuration = const Duration(minutes: 5),
    this.idleLockDuration = const Duration(minutes: 5),
  }) {
    if (_chainHost != null) {
      _signConfirmation.onDiscardChainReview ??=
          (reviewId) => resolveChainReview(reviewId, approved: false);
    }
  }

  // ═══════════════════════════════════════════════════════════════════════
  //  BLE Peripheral setter
  // ═══════════════════════════════════════════════════════════════════════

  /// Set (or replace) the active [IBlePeripheral].
  ///
  /// Subscribes to the peripheral's APDU stream and state stream, and
  /// hands the seed to the chain host if the wallet is unlocked. Setting to
  /// `null` unsubscribes and clears the host seed.
  set blePeripheral(IBlePeripheral? bp) {
    _apduSub?.cancel();
    _apduSub = null;
    _stateSub?.cancel();
    _stateSub = null;
    _lastBleState = null;
    _seedHex = null;
    _chainHost?.setSeed(null);

    _blePeripheral = bp;

    if (bp != null) {
      _lastBleState = bp.state;
      _apduSub = bp.apduStream.listen(_onRawApdu);
      _stateSub = bp.stateStream.listen(_onBleStateChanged);
      trySetApduContext();
    }
  }

  /// Handles BLE link state transitions (I9): when the active central
  /// disconnects, cancel any pending confirmation and reopen the active Rust
  /// module session (dropping partial APDU / EIP-712 buffers without touching
  /// the unlocked wallet seed).
  void _onBleStateChanged(BleState next) {
    final previous = _lastBleState;
    _lastBleState = next;
    if (previous == BleState.connected && next != BleState.connected) {
      _signConfirmation.cancelPending();
      if (_chainHost?.isAvailable ?? false) {
        // Empty moduleId tells Rust `chain_host_open_app` to `host.reopen()`
        // the active module cleanly without clearing the held seed.
        _chainHost!.openApp('');
      }
    }
  }

  // ═══════════════════════════════════════════════════════════════════════
  //  Auto-lock
  // ═══════════════════════════════════════════════════════════════════════

  /// Call when the app enters the background.
  ///
  /// Records the current time, starts the [autoLockDuration] timer, pauses the
  /// foreground idle timer, and stops BLE advertising if active (preserving
  /// the intent to restart on foreground via [_wasAdvertising] flag).
  void onAppBackgrounded() {
    _isForeground = false;
    _backgroundedAt = DateTime.now();
    _cancelIdleTimer();
    _lockTimer?.cancel();
    _lockTimer = Timer(autoLockDuration, _onAutoLockFire);

    if (_blePeripheral != null &&
        (_blePeripheral!.state == BleState.broadcasting ||
            _blePeripheral!.state == BleState.connected)) {
      _wasAdvertising = true;
      _blePeripheral!.stopAdvertising();
    }
  }

  /// Call when the app returns to the foreground.
  ///
  /// Cancels the background timer. If the elapsed background time exceeds
  /// [autoLockDuration], locks the wallet immediately; otherwise restarts the
  /// foreground idle timer from zero. Restarts BLE advertising if it was
  /// stopped by [onAppBackgrounded].
  void onAppForegrounded() {
    _isForeground = true;
    _lockTimer?.cancel();
    _lockTimer = null;

    if (_backgroundedAt != null) {
      final elapsed = DateTime.now().difference(_backgroundedAt!);
      if (elapsed >= autoLockDuration) {
        _performLock();
      }
      _backgroundedAt = null;
    }

    if (_wasAdvertising && _blePeripheral != null) {
      _wasAdvertising = false;
      _blePeripheral!.startAdvertising();
    }

    _restartIdleTimerIfEligible();
  }

  /// Call when a wallet session opens (successful unlock or wallet setup).
  ///
  /// Unlocking does not produce a lifecycle event, so the idle window has to
  /// be started explicitly; it then slides on every [onUserActivity].
  void onSessionStarted() {
    _restartIdleTimerIfEligible();
  }

  /// Call on any foreground user interaction (pointer down).
  ///
  /// Implements the sliding window: cancels the running timer and starts a
  /// fresh [idleLockDuration], so the wallet locks only after a full window
  /// with no interaction.
  void onUserActivity() {
    _restartIdleTimerIfEligible();
  }

  /// Suspend or resume the foreground idle timer.
  ///
  /// Set while a sign / address confirmation is pending so the user is never
  /// locked out mid-review. Resuming restarts the window from zero.
  void setIdleLockSuppressed(bool suppressed) {
    if (_idleLockSuppressed == suppressed) return;
    _idleLockSuppressed = suppressed;
    if (suppressed) {
      _cancelIdleTimer();
    } else {
      _restartIdleTimerIfEligible();
    }
  }

  /// Start (or restart) the idle timer when the session is lockable.
  void _restartIdleTimerIfEligible() {
    if (!_isForeground || _idleLockSuppressed) return;
    if (!_walletService.isUnlocked) return;
    _idleTimer?.cancel();
    _idleTimer = Timer(idleLockDuration, _onIdleLockFire);
  }

  void _cancelIdleTimer() {
    _idleTimer?.cancel();
    _idleTimer = null;
  }

  /// Called when the auto-lock timer fires while in background.
  void _onAutoLockFire() {
    _lockTimer = null;
    _performLock();
  }

  /// Called when the foreground idle window elapses with no interaction.
  void _onIdleLockFire() {
    _idleTimer = null;
    _performLock();
  }

  /// Lock the wallet and clear all session state.
  ///
  /// BLE advertising and any live connection are left untouched: a locked
  /// device may keep advertising, and signing commands are refused by the
  /// missing APDU context (I3) rather than by tearing the link down.
  void _performLock() {
    _cancelIdleTimer();
    _lockTimer?.cancel();
    _lockTimer = null;
    _backgroundedAt = null;

    if (!_walletService.isUnlocked) return;

    _walletService.lock();
    _seedHex = null;
    _chainHost?.lock();
    onWalletLocked?.call();
  }

  // ═══════════════════════════════════════════════════════════════════════
  //  BLE Advertising (thin wrappers)
  // ═══════════════════════════════════════════════════════════════════════

  /// Start BLE advertising.
  ///
  /// Sets the APDU handler context from the current wallet state before
  /// starting advertising. Safe to call when no peripheral is set.
  Future<void> startAdvertising() async {
    if (_blePeripheral == null) return;
    trySetApduContext();
    await _blePeripheral!.startAdvertising();
  }

  /// Stop BLE advertising.
  ///
  /// Safe to call when no peripheral is set.
  Future<void> stopAdvertising() async {
    if (_blePeripheral == null) return;
    await _blePeripheral!.stopAdvertising();
  }

  // ═══════════════════════════════════════════════════════════════════════
  //  APDU Context
  // ═══════════════════════════════════════════════════════════════════════

  /// Push the current wallet seed into the session cache and chain host.
  ///
  /// Reads the seed hex from [IWalletService]. The Rust host keeps its own
  /// copy and never hands it back. Does nothing if the wallet is locked or
  /// has no seed.
  void trySetApduContext() {
    if (_walletService.isUnlocked) {
      final vaultId = _walletService.activeVaultId;
      final seedHex = _walletService.seedHex;
      if (vaultId != null && vaultId.isNotEmpty) {
        final activated = _chainHost?.activateVault(vaultId) ?? false;
        if (!activated) {
          _chainHost?.switchVault(vaultId);
          if (seedHex != null && seedHex.isNotEmpty) {
            _chainHost?.setSeed(seedHex);
          }
        }
      } else if (seedHex != null && seedHex.isNotEmpty) {
        _chainHost?.setSeed(seedHex);
      }
      _seedHex = seedHex;
    }
  }

  /// Refresh the signing context after the wallet's **active vault** changed.
  ///
  /// A connected host must never sign with the previous vault's seed: drop
  /// the cached seed and re-read it from the wallet. Wired from
  /// `IWalletService.onActiveVaultChanged`.
  void onActiveVaultChanged() {
    _seedHex = null;
    trySetApduContext();
  }

  // ═══════════════════════════════════════════════════════════════════════
  //  APDU Command Dispatch
  // ═══════════════════════════════════════════════════════════════════════

  /// Handle an incoming raw APDU command from the BLE stream.
  ///
  /// Parses the raw bytes into an [ApduCommand], then dispatches:
  ///   - Chain commands → Rust chain-app host. The host either writes the
  ///     reply itself ([ChainHostEmit]) or parks a review that turns into a
  ///     [SignConfirmation] request.
  ///   - Everything else → [ApduHandler] (OS / app-level frames).
  ///
  /// [seedHex] is the pre-computed seed from the wallet. A chain command
  /// arriving while locked is refused with SW 0x6985; a chain command whose
  /// host cannot answer gets SW 0x6D00 — there is no second Dart
  /// implementation to fall back to.
  Future<void> onApduCommand(Uint8List rawApdu, String? seedHex) async {
    final ble = _blePeripheral;
    if (ble == null) return;

    final apduHex = rawApdu
        .map((b) => b.toRadixString(16).padLeft(2, '0').toUpperCase())
        .join(' ');
    debugPrint('[APDU IN]  len=${rawApdu.length}  $apduHex');

    try {
      final command = ApduCommand.fromBytes(rawApdu);
      debugPrint(
          '[APDU IN]  parsed: CLA=0x${command.cla.toRadixString(16).padLeft(2, '0')} '
          'INS=0x${command.ins.toRadixString(16).padLeft(2, '0')} '
          'P1=0x${command.p1.toRadixString(16).padLeft(2, '0')} '
          'P2=0x${command.p2.toRadixString(16).padLeft(2, '0')} '
          'dataLen=${command.data?.length ?? 0}');

      // ── Chain commands: route non-OS frames to the Rust chain-app host ──
      // Only host OS-level commands (BOLOS global 0xB0, OPEN_APP/QUIT_APP,
      // dashboard CLA 0xE0, and Ethereum handshake probes) stay in
      // ApduHandler. Everything else routes by independent CLA (BTC 0xE1/0xF8,
      // Sui 0x00, NEAR 0x80) or the active LedgerApp without any per-chain
      // business INS whitelist in Dart (D-016 §3 / T-033).
      if (!_isLocalOsCommand(command)) {
        final moduleId = _chainModuleFor(command);
        if (moduleId != null) {
          final unlockedWithHost =
              _walletService.isUnlocked && (_chainHost?.isAvailable ?? false);
          if (seedHex == null && !unlockedWithHost) {
            await _sendError(Sw.securityStatusNotSatisfied);
            return;
          }
          if (await _handleViaChainHost(command, moduleId, ble, seedHex)) {
            return;
          }
          // Host missing or unable to answer — refuse instead of re-implementing
          // the chain in Dart.
          await _sendError(Sw.insNotSupported);
          return;
        }
      }

      // ── OS / app-level frames: delegate to ApduHandler ───────────
      final response = _apduHandler.handle(command);
      final responseBytes = response.toBytes();
      final responseHex = responseBytes
          .map((b) => b.toRadixString(16).padLeft(2, '0').toUpperCase())
          .join(' ');
      debugPrint(
          '[APDU OUT] len=${responseBytes.length}  $responseHex  '
          'SW=0x${response.statusWord.toRadixString(16).padLeft(4, '0')}  '
          'isSuccess=${response.isSuccess}');

      await ble.sendApduResponse(responseBytes);
    } catch (e, stack) {
      debugPrint('[APDU ERR] $e\n$stack');
      await _sendError(Sw.unknownError);
    }
  }

  /// Returns `true` for host OS-level commands handled locally by
  /// [ApduHandler] instead of a Rust chain module.
  ///
  /// Keeps only BOLOS global commands (`CLA 0xB0`), app lifecycle
  /// (`OPEN_APP` / `QUIT_APP`), dashboard-state `CLA 0xE0` frames, and the
  /// three Ethereum non-signing handshake probes (`GET_VERSION`,
  /// `GET_APP_CONFIGURATION`, `PROVIDE_ERC20_TOKEN_INFO`) that live in
  /// [ApduHandler] so host wallets can probe even before unlocking.
  bool _isLocalOsCommand(ApduCommand command) {
    if (command.cla == Cla.global) return true;
    if (command.cla == Cla.os) {
      if (command.ins == Ins.openApp || command.ins == Ins.quitApp) {
        return true;
      }
      final app = _apduHandler.currentApp;
      if (app == null) return true;
      if (app == LedgerApp.ethereum &&
          (command.ins == Ins.getVersion ||
              command.ins == Ins.getAppConfiguration ||
              command.ins == Ins.ethProvideErc20TokenInfo)) {
        return true;
      }
    }
    return false;
  }

  /// Resolves the Rust chain-app module ID that owns [command], or `null` if
  /// no chain module claims this CLA / active app.
  ///
  /// Independent-CLA chains (Bitcoin `0xE1`/`0xF8`, Sui `0x00`, NEAR `0x80`)
  /// route by CLA regardless of `currentApp`; shared-CLA (`0xE0`) chains route
  /// by the currently open [LedgerApp]. No per-chain business `INS` table is
  /// maintained in Dart — unknown `INS` bytes reach the Rust module, which
  /// answers `6D00`.
  String? _chainModuleFor(ApduCommand command) {
    if (command.cla == Cla.bitcoin || command.cla == Cla.bitcoinExt) {
      return 'openledger.bitcoin';
    }
    if (command.cla == Cla.sui) return 'openledger.sui';
    if (command.cla == Cla.near) return 'openledger.near';
    if (command.cla == Cla.os) {
      final app = _apduHandler.currentApp;
      if (app == null) return null;
      return 'openledger.${app.chain.id}';
    }
    return null;
  }

  /// Route one complete APDU through the Rust chain-app host.
  ///
  /// Returns `true` when the host produced the outcome (bytes written, or a
  /// review parked awaiting the user). Returns `false` when the host is
  /// missing, unavailable, or answered with a non-terminal status.
  Future<bool> _handleViaChainHost(
    ApduCommand command,
    String moduleId,
    IBlePeripheral ble,
    String? seedHex,
  ) async {
    final host = _chainHost;
    if (host == null || !host.isAvailable) return false;

    host.openApp(moduleId);

    final ChainHostReply? reply;
    try {
      reply = host.submit(command.toBytes());
    } catch (error) {
      debugPrint('[CHAIN HOST] submit failed: $error');
      return false;
    }
    if (reply == null) return false;

    switch (reply) {
      case ChainHostEmit(:final payload):
        debugPrint('[CHAIN HOST] emit ${payload.length}B');
        await ble.sendApduResponse(payload);
        // `00 FF QUIT_APP`：模块只负责回包，App 上下文由本层复位。
        if (command.cla == Cla.sui && command.ins == Ins.suiQuitApp) {
          _apduHandler.setCurrentApp(null);
        }
        return true;

      case ChainHostReview(:final reviewId):
        if (!await _openReview(reply, seedHex)) return false;
        debugPrint('[CHAIN HOST] review #$reviewId awaiting user decision');
        return true;

      default:
        return false;
    }
  }

  /// Opens the confirmation surface matching the review's action.
  ///
  /// When [IChainHostService] is active, history encryption uses the Rust-held
  /// seed directly, so [seedHex] does not need to be carried on the review.
  Future<bool> _openReview(ChainHostReview review, String? seedHex) {
    if (!review.isSign) {
      return _signConfirmation.interceptAddressCommand(
        review.address,
        review.path,
        chainReviewId: review.reviewId,
      );
    }
    return _signConfirmation.interceptChainReview(
      reviewId: review.reviewId,
      chain: ChainHostReviewMapper.chainForReview(review),
      derivationPath: review.path,
      signingAddress: review.address,
      payloadHex: review.payloadHex,
      parsedData: ChainHostReviewMapper.parsedFromReview(review),
      reviewDocument: review.reviewDocument,
      seedHex: (_chainHost?.isAvailable ?? false) ? null : seedHex,
    );
  }


  /// Completes a review parked by the Rust chain-app host.
  ///
  /// Returns the full APDU response (data + status word) the host encoded, or
  /// `null` when the host could not produce a terminal response.
  Uint8List? resolveChainReview(int reviewId, {required bool approved}) {
    final bytes = _chainHost?.resolve(reviewId, approved: approved);
    debugPrint('[CHAIN HOST] resolve #$reviewId approved=$approved → '
        '${bytes == null ? 'no response' : '${bytes.length}B'}');
    return bytes;
  }

  /// Send an error APDU response over BLE.
  ///
  /// Constructs an [ApduResponse] with the given status word and no
  /// data payload. Does nothing if no peripheral is connected.
  Future<void> _sendError(int sw) async {
    final ble = _blePeripheral;
    if (ble == null) return;
    final resp = ApduResponse(
      data: null,
      sw1: (sw >> 8) & 0xFF,
      sw2: sw & 0xFF,
    );
    await ble.sendApduResponse(resp.toBytes());
  }

  /// BLE stream listener entry-point — captures the current [_seedHex]
  /// and delegates to [onApduCommand].
  void _onRawApdu(Uint8List rawApdu) {
    onApduCommand(rawApdu, _seedHex);
  }

  // ═══════════════════════════════════════════════════════════════════════
  //  Cleanup
  // ═══════════════════════════════════════════════════════════════════════

  /// Dispose all managed resources.
  ///
  /// Cancels both auto-lock timers and unsubscribes from the APDU stream.
  /// Does NOT dispose the peripheral — the caller owns its lifecycle.
  void dispose() {
    _lockTimer?.cancel();
    _lockTimer = null;
    _cancelIdleTimer();
    _apduSub?.cancel();
    _apduSub = null;
    _stateSub?.cancel();
    _stateSub = null;
    _lastBleState = null;
    _seedHex = null;
    _blePeripheral = null;
  }
}
