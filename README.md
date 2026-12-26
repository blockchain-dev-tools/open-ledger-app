<p align="center">
  <img alt="OpenLedger" src="branding/openledger-community-light.svg" width="450">
</p>

<p align="center">
  <strong>A fully open-source, Ledger &amp; Keystone protocol-compatible cold wallet (Android-first, experimental iOS).</strong><br>
  Building an open community around cold wallets, verifiable signing and self-custody.
</p>

<p align="center">
  <a href="README.zh-CN.md">中文</a> ·
  <a href="BUILDING.md">Build the app</a> ·
  <a href="CONTRIBUTING.md">Contribute</a> ·
  <a href="https://github.com/blockchain-dev-tools/open-ledger-app/issues">Issues & ideas</a> ·
  <a href="SECURITY.md">Security</a> ·
  <a href="DISCLAIMER.md">Disclaimer</a>
</p>

<p align="center">
  <a href="https://t.me/+3nh0Mgq1D7E5ZmJl"><img src="https://img.shields.io/badge/Telegram-Join%20the%20community-26A5E4?style=for-the-badge&logo=telegram&logoColor=white" alt="Telegram"></a>
  &nbsp;&nbsp;
  <a href="https://x.com/LewisLLL1"><img src="https://img.shields.io/badge/X-Follow-000000?style=for-the-badge&logo=x&logoColor=white" alt="X"></a>
</p>

---

Open Ledger App is an open-source experiment in turning a dedicated Android phone into a hardware-style wallet signer (with experimental iOS scaffolding). A host wallet prepares a request over **Ledger Nano X-style BLE/APDU** or **Keystone-compatible BC-UR QR**; the phone displays a locally parsed confirmation and performs signing in Rust.

Our goal is to build a cold-wallet community where people can study the code, reproduce results, improve recovery and signing flows, and help make self-custody easier to understand.

> **Early-stage · Android first · Not independently audited.** Use disposable test wallets. A general-purpose phone remains dependent on its operating system and does not provide a dedicated hardware wallet's security boundary. Read the [current security limitations](SECURITY.md) before trying the app.

## Why this project exists

- **Make use of hardware people already have.** Explore a dedicated signing role for an old phone, separate from the host wallet used to prepare transactions.
- **Make signing understandable.** Improve what the device shows before approval, how rejection works, and how people verify their backups.
- **Make claims reproducible.** Connect compatibility claims to a source revision, a build and an exact operation that someone else can test.
- **Build in the open.** Bring wallet users, device testers, designers, translators and developers into the same feedback loop.

The community we want to build contributes more than code: a clear recovery guide, a reproducible failed signing attempt or a better confirmation screen can all move the project forward.

## How it works

```mermaid
flowchart LR
    A[Host wallet] -->|Request over Bluetooth| B[Open Ledger App]
    B --> C[Review on the phone]
    C -->|Approve| D[Rust SDK signs locally]
    D -->|Signature over Bluetooth| A
    C -->|Reject or timeout| E[Request ends without a signature]
```

The host wallet and BLE peer are untrusted request sources. The device is responsible for parsing supported payloads and obtaining approval before releasing a signature. Public address/key queries are separate from signing. The app does not fetch balances or prices, or broadcast transactions.

Protocol compatibility and device security are separate questions. Implementing a Ledger-style interface does not establish compatibility with every host wallet, or equivalence to Ledger hardware. See the [product contract](docs/product/contract.md) for the intended behavior and known gaps.

## What you can explore today

| Area | In this source |
|---|---|
| Wallet setup | Create or import a BIP-39 wallet; optional passphrase; Enigma deterministic mnemonic derivation; multi-vault & stand-in tiers |
| Signing | BLE/APDU and Keystone BC-UR QR (Ethereum) request handling via Rust `ChainHost` (with optional Mode L2 WASM modules), on-device approval/rejection, timeout handling and encrypted per-vault signing history |
| Recovery | PIN-gated local QR backup export (seed and per-chain private keys) and non-revealing backup verification flows; recovery needs further validation |
| Android | Current development target; build from source using the linked instructions |
| iOS | Experimental integration scaffolding — iOS project + Rust static-lib pod; CI builds an unsigned IPA. Not a validated end-to-end product |
| QR air-gap / USB | Keystone BC-UR QR account export & signing implemented for Ethereum; multi-chain QR and broad host-wallet tests are pending; USB is not implemented |

### Chain implementation is not a compatibility promise

| Chain | Protocol & crypto code | Current app entry points | Host-wallet verification |
|---|---|---|---|
| Bitcoin | Present | Default visible | Unverified for this source snapshot |
| Ethereum | Present | Default visible | Unverified for this source snapshot |
| Solana | Present | Default visible | Unverified for this source snapshot |
| Tron | Present | Default visible | Unverified for this source snapshot |
| TON | Present | Available via Manage Chains | Unverified for this source snapshot |
| Sui | Present | Available via Manage Chains | Unverified for this source snapshot |
| NEAR | Present | Available via Manage Chains | Unverified for this source snapshot |

The [verification matrix](docs/testing/ble-wallets.md) tracks what evidence a compatibility report needs. Service discovery or a successful address query alone does not establish signing compatibility.

### Security work still needed

Wallet secrets are stored in OS-keystore-backed `SecureStorage` (Android Keystore / iOS Keychain) with per-field ChaCha20-Poly1305 encryption, five-minute background and foreground sliding-window idle locks are wired in `main.dart`, and the legacy clipboard seed route has been removed. Major open engineering problems remain: the codebase has not received an independent security audit, CI release builds use an ephemeral Android keystore and unsigned iOS IPA rather than official distribution signing, iOS end-to-end behavior is experimental, and broad host-wallet compatibility is unverified. The full list and private reporting instructions are in [SECURITY.md](SECURITY.md).

## Join the community

Start with an [issue or proposal](https://github.com/blockchain-dev-tools/open-ledger-app/issues). Describe what you tried, what you expected and what you observed. You do not need to write Rust or Flutter to contribute.

| If you want to… | A useful first contribution |
|---|---|
| Test a phone or host wallet | Record the source commit, device/OS and host-wallet version, exact operation and result using the [verification matrix](docs/testing/ble-wallets.md) |
| Improve the experience | Review a setup, signing or recovery flow in the [design gallery](#preview-the-interface); propose a specific wording or interaction change |
| Improve documentation or translations | Clarify a confusing build/recovery step or improve the [app translations](apps/mobile-flutter/lib/ui/i18n/) |
| Work on protocols or cryptography | Add an independently sourced test vector or reproduce a gap in the [APDU corpus](spec/apdu/) |
| Improve security | Review the [trust model and known gaps](SECURITY.md); report vulnerabilities through the private reporting process |

For ordinary bug reports, include sanitized reproduction steps. Never post real seeds, PINs, passphrases, private keys, wallet storage dumps or personal device identifiers. Vulnerability details belong in the [security reporting process](SECURITY.md#reporting-a-vulnerability), not public issues.

Read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request. Small, reproducible contributions are welcome; discuss substantial behavior changes in an issue first.

## Where help matters most

These are contribution priorities, not release promises:

- **Strengthen the device boundary:** establish dedicated production release signing and reproducible verification, harden iOS storage/screen protections, and prepare for an independent security audit.
- **Measure interoperability:** publish reproducible per-operation results for named host-wallet versions, including rejection, timeout, disconnect and locked-state behavior.
- **Make recovery easier to verify:** test backup and restore with disposable wallets; improve explanations of passphrases and destructive reset.
- **Make participation easier:** improve first-build instructions, translations and the design gallery; validate a fresh clone on the documented toolchain.

## Build and explore

Use **Flutter 3.44.0 / Dart 3.12.0**, Rust stable, Java 17 and the Android SDK/NDK. Linux is the documented Android/E2E build host. Complete prerequisites, native-library packaging and platform limitations are in [BUILDING.md](BUILDING.md).

From the repository root, after configuring the toolchain:

```bash
rustup target add aarch64-linux-android
cargo test --locked --manifest-path crates/Cargo.toml
make build ARGS="--no-pull"
```

This builds a debug APK with the Rust library packaged inside. It is a development build; the release configuration is not ready for official distribution.

### Preview the interface

The standalone design gallery runs in a browser with mock data. It is useful for design and translation contributions and does not exercise native wallet signing or BLE.

```bash
cd apps/mobile-flutter
flutter --no-version-check --suppress-analytics pub get --enforce-lockfile
flutter --no-version-check --suppress-analytics run \
  -t tool/gallery/main.dart -d chrome
```

Flutter analysis, unit tests, real-FFI checks and device setup are documented in [BUILDING.md](BUILDING.md). For BLE signing tests, start with the [real-device E2E harness](apps/mobile-flutter/tool/e2e/README.md).

## Explore the source

```text
apps/mobile-flutter/    Flutter app, native projects, tests and design gallery
crates/                Rust cryptography, chain logic and C FFI
spec/apdu/             APDU command coverage and conformance vectors
docs/                  Product contract, protocol and testing references
```

Runtime cryptography lives in Rust. Root Node dependencies serve only the independent host-side E2E verifier. This repository contains the device app and SDK; the website and debugger are maintained separately.

| To understand… | Read |
|---|---|
| Product behavior and trust boundaries | [Product contract](docs/product/contract.md) |
| Credentials and encrypted storage | [Storage model](docs/reference/storage-state.md) |
| Device communication | [BLE/APDU transport](docs/reference/ble.md) |
| Deterministic mnemonic derivation | [Enigma](docs/reference/enigma.md) |
| Session and request behavior | [State machines](docs/reference/state-machines.md) |
| Code organization and change rules | [Architecture rules](AGENTS.md) |

## License and provenance

Project code uses the [MIT license](LICENSE). Fonts, assets and dependencies retain their own terms; see [third-party notices](THIRD_PARTY_NOTICES.md).

This standalone repository was prepared from curated source snapshots with a new Git history. It does not contain the original development history.

Ledger names describe protocol compatibility. Open Ledger App is an independent project and is not an official Ledger product.
