//! 宿主 Runtime 向链 SDK 注入的无状态密码学与地址编码原语。
//!
//! 链 SDK 生产代码只通过 `&dyn HostCrypto` 访问哈希、Taproot 公钥微调与通用地址编码，
//! 自身不链接 `sha2` / `sha3` / `blake2` / `ripemd` / `k256` / `bs58` / `bech32`。
//!
//! 设计目的（见 `decisions/D-022-independent-chain-sdk-and-host-crypto.md`）：
//! 原生模式（L1）下由宿主注入 `&dyn HostCrypto` 零拷贝调用；WASM 沙箱模式（L2）下
//! 由 guest 侧实现转发至版本化 Host Imports，链 SDK 不再重复编译密码学库。

use crate::error::AppError;

pub trait HostCrypto: Send + Sync {
    // ── 哈希原语（4 个必实现 + 4 个默认实现）──────────────────────────
    fn sha256(&self, data: &[u8]) -> [u8; 32];

    fn sha256d(&self, data: &[u8]) -> [u8; 32] {
        let first = self.sha256(data);
        self.sha256(&first)
    }

    /// BIP-340 / BIP-341 Tagged Hash: `sha256(sha256(tag) || sha256(tag) || msg)`
    fn tagged_sha256(&self, tag: &str, parts: &[&[u8]]) -> [u8; 32] {
        let tag_hash = self.sha256(tag.as_bytes());
        let total_len: usize = 64 + parts.iter().map(|p| p.len()).sum::<usize>();
        let mut buf = Vec::with_capacity(total_len);
        buf.extend_from_slice(&tag_hash);
        buf.extend_from_slice(&tag_hash);
        for part in parts {
            buf.extend_from_slice(part);
        }
        self.sha256(&buf)
    }

    fn keccak256(&self, data: &[u8]) -> [u8; 32];

    fn blake2b_256(&self, data: &[u8]) -> [u8; 32];

    fn ripemd160(&self, data: &[u8]) -> [u8; 20];

    fn hash160(&self, data: &[u8]) -> [u8; 20] {
        let sha = self.sha256(data);
        self.ripemd160(&sha)
    }

    /// CRC16-XMODEM（poly `0x1021`，初值 `0x0000`，输入输出不反转；供 TON 地址校验和使用）。
    fn crc16_xmodem(&self, data: &[u8]) -> u16 {
        let mut crc: u16 = 0;
        for byte in data {
            crc ^= u16::from(*byte) << 8;
            for _ in 0..8 {
                crc = if crc & 0x8000 != 0 {
                    (crc << 1) ^ 0x1021
                } else {
                    crc << 1
                };
            }
        }
        crc
    }

    // ── 公开椭圆曲线辅助（1 个必实现，不涉及私钥）────────────────────
    /// BIP-341 Taproot 内部公钥（32B x-only）→ tweaked 输出公钥（32B x-only，`P + H_tapTweak(P)·G`）。
    fn taproot_output_key(&self, internal_x_only: &[u8; 32]) -> Result<[u8; 32], AppError>;

    // ── 通用地址编码（2 个必实现 + 1 个默认实现）─────────────────────
    fn base58_encode(&self, data: &[u8]) -> String;

    fn base58check_encode(&self, data: &[u8]) -> String {
        let checksum = self.sha256d(data);
        let mut buf = Vec::with_capacity(data.len() + 4);
        buf.extend_from_slice(data);
        buf.extend_from_slice(&checksum[..4]);
        self.base58_encode(&buf)
    }

    /// BIP-173 / BIP-350 SegWit 地址编码：
    /// `version == 0` 使用 Bech32（BIP-173），`version >= 1` 使用 Bech32m（BIP-350）。
    fn segwit_encode(&self, hrp: &str, version: u8, program: &[u8]) -> Result<String, AppError>;
}
