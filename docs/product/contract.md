# OpenLedger App Product Contract

This document summarizes the public behavior, trust boundary, and security invariants for **OpenLedger App** (the device-side signer). The source of truth for screen routes is [router.dart](../../apps/mobile-flutter/lib/core/router.dart) and chain metadata is [chain.dart](../../apps/mobile-flutter/lib/core/models/chain.dart). Any weakening of a security invariant requires an explicit architectural rationale and updated tests.

## 1. Product and Trust Boundary

OpenLedger App turns a dedicated phone (Android-first, experimental iOS scaffolding) into a dual-protocol offline signer:

- **BLE / APDU (Ledger Nano X-compatible GATT profile)** across **7 chains** (Bitcoin, Ethereum, Solana, Tron, TON, Sui, NEAR).
- **QR / BC-UR (Keystone-compatible)** integrated into the same Rust `ChainHost` via `Wire::Ur` (currently Ethereum transactions, personal messages, and account export).
- **Rust core & WASM L2 sandbox:** Flutter owns presentation only. Rust (`crates/chain-app-*`, `chain-app-runtime`, `open-ledger-crypto`, `open-ledger-ur`) owns key custody (`HostKeyService` with `Zeroizing`), payload parsing, `ReviewDocument` generation, and signing, with optional `wasmi` Mode L2 `.wasm` chain modules sharing a host-provided `HostCrypto` interface.

**Untrusted peers:** Every host wallet, BLE peer, desktop coordinator (including `open-ledger-custody`), and QR payload is untrusted. Malformed or adversarial payloads must be rejected with error status words. The confirmation screen displays locally parsed fields from Rust rather than host-supplied descriptions. Only explicit user approval releases a signature; public address/key/version queries do not trigger signing approval.

**Non-goals:** The app does not fetch balances or prices, does not broadcast transactions, and does not implement USB transport or AirGap V2 IAC. Protocol compatibility does not establish equivalence to dedicated hardware security elements, and interoperability is tracked separately in the [verification matrix](../testing/ble-wallets.md).

## 2. Core User Journeys

| Journey | Required Behavior |
|---|---|
| Create (Entropy) | Welcome → 200 touch points → SHA-256 / 12-word BIP-39 → optional passphrase → quiz words 3, 7, 11 → set 6-digit PIN → Vault (`go('/')`) |
| Create (Enigma) | Secret Phrase + key + wordlist language → deterministic 24-word English mnemonic (frozen parameters: `MAX_INDICES=1024`, `MAX_ENIGMA_CAP=1024`) → set PIN → Vault |
| Import | 12/24-word BIP-39 text input with prefix autocomplete or QR scan → set PIN → Vault |
| Cold start | Existing wallet → 6-digit PIN gate (background Isolate PBKDF2 + full-depth constant-work AEAD verifier check) → Vault |
| Sign (BLE / QR) | Request arrives → Rust `ChainHost` parses into localized `ReviewDocument` → user approves (`9000` / `eth-signature`), rejects (`6985`), or times out after 60s (`6400`) → History |
| Backup & Verify | PIN-gated local QR export for seed and per-chain importable private keys (60s auto-hide, never includes passphrase); non-revealing backup verification compares recomputed derived addresses without repeating PIN gate |
| Change PIN | Verify current session PIN; re-encrypt all vaults in that layer (including saved passphrase) and atomically replace layer verifier without changing device salt |
| Auto-lock | 5-minute background lock (pauses BLE advertising) and 5-minute foreground sliding-window idle lock (paused during pending confirmation, capped by 60s timeout) → Unlock with cleared nav stack |
| Reset | Explicit reset clears all wallet layers and signing history, then navigates via `go('/welcome')` |
| Launcher disguise | Android standard/calculator activity-alias switch affecting presentation only, behaving identically across all sessions |

## 3. Security Invariants

- **I1 Signing approval:** Every BLE APDU or QR BC-UR request that produces a signature must pass Rust `ChainHost` parsing and on-device confirmation (`SignConfirmation`). Unparseable or blind-signed payloads must either be rejected (e.g., Sui `0x6808`, structurally invalid Tron `6A80`) or flagged with `Critical` risk (e.g., `DelegateCall`, Safe non-zero gas refund, blind hash).
- **I2 Terminal decision:** Every pending request resolves exactly once (`9000` approve, `6985` reject, `6400` timeout). Repeated taps are guarded; BLE responses are awaited before clearing pending state, and cancel/timeout always releases Rust `pending_review`.
- **I3 Locked state:** Locked `ChainHost` holds no seed; signing commands fail with security-status errors and never unlock implicitly. QR requests may preview but require PIN unlock before signing.
- **I4 Encryption at rest:** Mnemonics and saved passphrases use PIN-derived ChaCha20-Poly1305 (`PBKDF2-HMAC-SHA256`, 100,000 iterations, random 16-byte device salt) stored in OS-keystore-backed `SecureStorage` (Android Keystore / iOS Keychain). Verifiers store ciphertext `AEAD(HKDF(K, "verify"), fixed plaintext)`—never plaintext PINs or decryption keys. Never log secrets.
- **I5 Session cleanup & secret boundary:** Session `seed` and `history_key` reside in Rust `Zeroizing` memory (`HostKeyService`), not plaintext Dart state; legacy raw-key/raw-sign C ABIs are removed. `lock()` wipes in-memory keys, accounts, and history.
- **I6 Reauthentication:** Every seed or private-key QR export requires fresh verification of the active session layer's PIN.
- **I7 Attempt budget:** Five consecutive failed PIN attempts trigger persisted device lockout across all layers; recovery requires destructive reset (no timed cooldown).
- **I8 Foreground & background auto-lock:** Both 5-minute background lock and 5-minute foreground sliding-window idle lock are active via `main.dart` lifecycle and pointer observers. No manual lock button is provided.
- **I9 Request isolation:** Reject, timeout, cancel, disconnect, error, and lock clear multi-frame buffers, EIP-712 caches, and QR session/`request-id` dedup tables without wiping the unlocked seed.
- **I10 History:** Persist up to 200 signing records encrypted per-vault with a seed-derived key. Persistence errors never block signing; destroying a vault or layer removes its history entries cleanly.
- **I11 Accounts:** Never duplicate the same chain/address within a vault.
- **I12 Navigation:** Auth success and reset use router `go()` to clear prior history; never render the main shell before `hasWallet()` resolves.
- **I13 Secret output:** BLE and QR responses never emit mnemonic, seed, or private keys. Local secret export never writes to files or clipboard (legacy `/backup-seed` clipboard route is removed); the sole permitted local export is PIN-gated on-screen QR with 60s auto-hide.
- **I14 Layer isolation:** Stand-in sessions (`depth 1..2`, `maxDepth = 2`) hide shallower layers and expose identical UI controls. PIN change/backup affect only the active layer and deeper children. Explicit Reset Wallet is deliberately device-wide across all layers to avoid exposing stand-in existence; `wipe` destroys `depth - 1` only after verifying target-layer readability.
- **I15 QR input constraints:** Enforce `address`/`xfp` derivation binding, echo and deduplicate `request-id`, enforce UR/CBOR size limits and strict dCBOR with 60s session timeout, flag opaque data as `Critical`, enforce PIN unlock before signing, and emit only signatures/addresses/public keys.

## 4. Storage Model

Wallet data lives in `SecureStorage` (see [storage-state.md](../reference/storage-state.md)):

| Storage key | Content |
|---|---|
| `wallet.salt` | 16-byte random device salt (shared across layers, immutable after setup) |
| `wallet.verifier.<depth>` | Encrypted PIN verifier ciphertext for layer `<depth>` |
| `wallet.vaultIndex` | Ordered vault ID list |
| `wallet.vault.<id>` | Layer, label, encrypted mnemonic/passphrase, true public-key accounts, `hiddenChains`, source/Enigma metadata |
| `wallet.standIn.mode.<depth>` | `hide` \| `wipe` |
| `wallet.pinAttempts` | Shared persisted failed-attempt counter |
| `wallet.signHistory` | Per-vault seed-encrypted history map (≤200 entries) |

Settings (`SharedPreferences`) store theme, locale, `storePassphrase`, persisted BLE device name (default `OpenLedgerApp`), and launcher disguise preference.

## 5. Chains and APDU Identity

Default visible chains are **Bitcoin, Ethereum, Solana, and Tron**; **TON, Sui, and NEAR** are available via **Manage Chains** (`Chain.defaultVisible` / `Chain.addable` in [chain.dart](../../apps/mobile-flutter/lib/core/models/chain.dart)). Only one Ledger app is active at a time; when stopped, `GET_APP_AND_VERSION` reports format `0x00` / `BOLOS` and app-specific `CLA 0xE0` commands return `6D00`.

| Chain | Default Path (Account 0) | Curve | BLE CLA & Protocol Notes |
|---|---|---|---|
| Bitcoin | `m/84'/0'/0'/0/0` | secp256k1 (low-s) | `0xE1` / `0xF8` — official `app-bitcoin-new` PSBTv2 (`E1 00/04/05`, `F8 01`) |
| Ethereum | `m/44'/60'/0'/0/0` | secp256k1 (low-s) | `0xE0` (`02/04/08/0C`) + EIP-712 V1 streaming (`1A/1C/1E`) with `SafeTx` clear signing; also QR BC-UR |
| Solana | `m/44'/501'/0'/0'` | Ed25519 | `0xE0` (`04/05/06/07`) |
| Tron | `m/44'/195'/0'/0/0` | secp256k1 | `0xE0` (`02/04/05/06/08/0A/0C`, generic review & TIP-712; legacy `0x14` removed) |
| TON | `m/44'/607'/0'/0'/0'/0'` | Ed25519 | `0xE0` (`03/04/05/06`, v4r2 cell hashing) |
| Sui | `m/44'/784'/0'/0'/0'` | Ed25519 | `0x00` — official Block Protocol (`00/01/02/03/FE/FF`), little-endian path, BCS clear signing (`0x6808` on unsupported shapes) |
| NEAR | `m/44'/397'/0'/0'/1'` | Ed25519 | `0x80` (`02/04/06`, Borsh transaction) |

See [ble.md](../reference/ble.md) for framing and APDU constants.

## 6. Known Gaps in This Snapshot

1. **No independent security audit:** Codebase, Rust/WASM modules, and protocols are early-stage and unaudited.
2. **Release signing:** CI builds use an ephemeral Android keystore and an unsigned iOS IPA rather than official production release signing.
3. **Platform & host verification pending:** iOS end-to-end behavior is experimental; broad third-party BLE host-wallet compatibility, Keystone BC-UR host matrix tests, Sui `@ledgerhq/hw-app-sui` real-device verification, and physical BLE interop with `open-ledger-custody` require further end-to-end validation.
4. **Unlocked-device threat model:** OS keystore binding blocks offline extraction, but an attacker with code execution on the unlocked device can still query the keystore.

## 7. Implementation References

[Router](../../apps/mobile-flutter/lib/core/router.dart) · [Chains](../../apps/mobile-flutter/lib/core/models/chain.dart) · [Wallet lifecycle](../../apps/mobile-flutter/lib/biz/wallet_biz.dart) · [PIN logic](../../apps/mobile-flutter/lib/biz/pin_biz.dart) · [Signing gate](../../apps/mobile-flutter/lib/biz/sign_confirmation.dart) · [BLE session](../../apps/mobile-flutter/lib/biz/ble_session.dart) · [App assembly](../../apps/mobile-flutter/lib/app/app_state.dart) · [Rust encryption](../../crates/open-ledger-crypto/src/pbkdf2_chacha20.rs) · [Vault storage](../../apps/mobile-flutter/lib/data/repositories/vault_repository_impl.dart)
