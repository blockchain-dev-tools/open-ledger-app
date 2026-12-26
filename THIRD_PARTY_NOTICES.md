# Third-party notices

The root MIT license covers project-authored code, subject to the original notices. It does not replace third-party licenses or grant rights to trademarks.

## Vendored third-party code

`apps/mobile-flutter/third_party/universal_ble/` is a local patched fork of `universal_ble` (Copyright © 2024 Navideck Labs OÜ), distributed under the **BSD 3-Clause License**. The upstream license notice is retained at [apps/mobile-flutter/third_party/universal_ble/LICENSE](apps/mobile-flutter/third_party/universal_ble/LICENSE) and mirrored in [LICENSES/universal_ble-BSD-3-Clause.txt](LICENSES/universal_ble-BSD-3-Clause.txt).

## Bundled fonts

`apps/mobile-flutter/assets/fonts/NotoSansCJK-Subset-{Regular,Medium,Bold}.ttf` are subset derivatives of Noto Sans CJK SC 2.004. Embedded font metadata identifies Copyright © 2014–2021 Adobe and the SIL Open Font License 1.1. Noto is a Google trademark; these subsets are not endorsed by the upstream authors.

The full upstream license is retained in [OFL.txt](apps/mobile-flutter/assets/fonts/OFL.txt), obtained from the [official Noto CJK source](https://github.com/notofonts/noto-cjk/blob/main/Sans/LICENSE). Keep this license and the embedded copyright notices with redistributed fonts. The subsetting script is `apps/mobile-flutter/tool/gallery/fonts/subset_cjk.py`.

## Runtime and development dependencies

Flutter/Dart dependencies and versions are recorded in `apps/mobile-flutter/pubspec.lock`; Rust crates in `crates/Cargo.lock` and `crates/wasm-modules/Cargo.lock`; independent E2E host-verifier dependencies in root `package.json` and `pnpm-lock.yaml`. Their upstream license files remain part of installed distributions. Before distributing an official APK or IPA, generate and inspect the complete license inventory for the resolved dependency graph and retain any notices required by those packages. Lockfiles are reproducibility inputs, not a complete notice inventory.

The independent host verifier (`package.json`) uses:

- `@noble/curves`, `@noble/hashes`, `@scure/bip32`, `@scure/bip39`, and transitive `@scure/base` — MIT; upstream notices retained in [LICENSES/](LICENSES/).
- `@ledgerhq/hw-app-btc` (package metadata declares Apache-2.0; bundled `LICENSE.txt` is MIT and retained in [LICENSES/ledgerhq-hw-app-btc-LICENSE.txt](LICENSES/ledgerhq-hw-app-btc-LICENSE.txt)) and `@ledgerhq/hw-transport` (Apache-2.0 per package metadata).
- `@ton/core`, `@ton/crypto`, and `@ton/ton` — MIT; upstream notices retained in [LICENSES/](LICENSES/).
- `bitcoinjs-lib` — MIT; upstream notice retained in [LICENSES/bitcoinjs-lib-MIT.txt](LICENSES/bitcoinjs-lib-MIT.txt).

## Icons and names

Chain and product marks identify the supported protocols and application. The snapshot retains existing SVG/image resources; their original provenance and redistribution terms still require verification before an official asset or APK release. The project MIT license should not be interpreted as a license to third-party logos. Replace any asset whose provenance cannot be established.

Ledger, Ledger Nano X, Keystone, chain names and host-wallet names are used for identification and compatibility discussion only. Their owners retain their rights; there is no implied sponsorship or security certification.
