# Security policy

## Reporting a vulnerability

Use the repository's [GitHub private vulnerability reporting form](https://github.com/blockchain-dev-tools/open-ledger-app/security/advisories/new) (also linked from the [GitHub Security page](https://github.com/blockchain-dev-tools/open-ledger-app/security)). Do not post exploit details, credentials, seeds or private wallet data in public issues. If GitHub private vulnerability reporting is unavailable, open a minimal blank issue asking the maintainers to establish a private reporting channel, without disclosing the vulnerability or affected secrets. No alternate email or response-time commitment is implied.

Describe the affected revision, platform and steps using disposable test data. Include the expected security boundary and observed result. The project currently has no declared supported release series; reports against the current source are welcome, and fixes do not imply support for old unreleased snapshots.

## Current trust model

The host wallet, BLE peer and scanned QR payloads are untrusted request sources. Device-side approval should be required before a signature is released. Seeds and private keys must remain on the device except for deliberate PIN-gated local backup QR displays with automatic hiding. The six-digit PIN is local access control, not BLE authentication. See the [product contract](docs/product/contract.md) for required behavior and exceptions.

A general-purpose phone, its operating system, input method and storage are part of the trust boundary. Rooted/compromised devices and exported app storage are not made safe by protocol compatibility. This source has not received an independent security audit, and protocol implementation is not evidence of hardware-wallet-equivalent assurance.

## Known limitations in this snapshot

- **Unaudited codebase:** This project has not undergone an independent third-party security audit. Do not use it with real funds.
- **OS-keystore trust boundary:** Wallet storage is backed by OS-protected `SecureStorage` (Android Keystore-wrapped encryption, iOS Keychain) plus per-field ChaCha20-Poly1305 encryption for mnemonics, passphrases and per-vault history. Extracted app data is not decryptable off-device, but indexes, metadata and counters are not separately obscured, and an attacker able to execute code on an unlocked device can still query the keystore (bypassing the UI five-attempt lockout).
- **Auto-lock boundaries:** Five-minute background locking (`WidgetsBindingObserver` in `main.dart`) and a five-minute foreground sliding-window idle lock (global pointer route) are wired in the current source, and the legacy clipboard seed backup screen has been removed. Auto-lock still depends on OS lifecycle delivery and does not substitute for the phone's own screen lock or physical security.
- **Release signing & distribution:** Local Android release builds require an explicit keystore outside Git, and CI pre-releases sign Android APKs with an ephemeral throwaway keystore and publish unsigned iOS IPAs. Neither is an official production distribution.
- **Platform & protocol scope:** Seven chain implementations (Bitcoin, Ethereum, Solana, Tron, TON, Sui, NEAR) and a Keystone-compatible BC-UR QR channel (Ethereum) exist in source, but iOS integration, multi-chain QR and broad third-party host-wallet compatibility remain experimental or unverified.
- **Destructive lockout & recovery:** A persisted five-attempt failure budget locks further PIN entry until destructive wallet reset; reset deletes wallet data across all layers. Keep recovery material separately. Older single-wallet storage formats are not migrated by the current repository implementation.

These facts remain visible in public documentation. Validate recovery using disposable data before evaluating any real wallet lifecycle, and never send assets to public test-vector addresses.
