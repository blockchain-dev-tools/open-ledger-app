//! TON 地址推导（Wallet v4r2）。
//!
//! TON 的地址不是一个密钥哈希，而是**合约状态哈希**：同一把 ed25519 公钥在
//! v4r2 合约里的地址，等于 `state_init` cell 的哈希。因此这里没法“调一个
//! base58 编码器”就完事，必须按 TL-B 的 cell 表示法自己算：
//!
//! ```text
//! data  = seqno:u32 (0) · subwallet:u32 (698983191) · pubkey:bits256 · plugins:dict (空)
//!         共 321 bit
//! state = cell { 0 bit, refs = [code, data] }
//! addr  = 0x11 · 0x00 (workchain 0) · sha256(state) · crc16le
//! ```
//!
//! `code` 只以哈希形式参与计算（cell 哈希只依赖引用哈希），所以不需要内联
//! 整个合约代码，只钉住 v4r2 的代码哈希即可 —— 该值取自 TON 官方文档
//! "Wallets history" 表格。

use crate::errors::{ChainError, Result};
use open_ledger_crypto::{ed25519, sha256};

/// Wallet v4r2 的代码 cell 哈希（TON 官方文档，Wallets history）。
const V4R2_CODE_HASH: [u8; 32] = [
    0xfe, 0xb5, 0xff, 0x68, 0x20, 0xe2, 0xff, 0x0d, 0x94, 0x83, 0xe7, 0xe0, 0xd6, 0x2c, 0x81, 0x7d,
    0x84, 0x67, 0x89, 0xfb, 0x4a, 0xe5, 0x80, 0xc8, 0x78, 0x86, 0x6d, 0x95, 0x9d, 0xab, 0xd5, 0xc0,
];

/// v4r2 代码 cell 的树深度。表示哈希的引用段要用到它（`@ton/core` 实测为 7），
/// 深度算错同样会让 `state_init` 哈希（也就是地址）偏离原链。
const V4R2_CODE_DEPTH: u16 = 7;

/// 主网默认子钱包号。
const SUBWALLET_ID: u32 = 698_983_191;

/// 普通 cell（level 0、非 exotic）的表示哈希：
/// `d1 · d2 · data · (depth × refs) · (hash × refs)`。
///
/// `d1` 的**低 3 位**是引用数（exotic 标记在第 3 位、level mask 在第 5 位以上，
/// 这里恒为 0），不是 `refs << 4`；`d2 = ceil(bits/8) + floor(bits/8)`。
/// 引用段先按顺序写所有深度（2 字节大端），再写所有哈希。
fn cell_hash(bits: usize, data: &[u8], refs: &[(u16, [u8; 32])]) -> [u8; 32] {
    let d1 = refs.len() as u8;
    let d2 = ((bits / 8) * 2) as u8 + u8::from(bits % 8 != 0);
    let mut buf = Vec::with_capacity(2 + data.len() + refs.len() * 34);
    buf.push(d1);
    buf.push(d2);
    buf.extend_from_slice(data);
    for (depth, _) in refs {
        buf.extend_from_slice(&depth.to_be_bytes());
    }
    for (_, hash) in refs {
        buf.extend_from_slice(hash);
    }
    sha256::hash(&buf)
}

/// v4r2 数据 cell：321 bit。
///
/// 布局 `seqno:u32 · subwallet:u32 · pubkey:bits256 · plugins(空)`，最后 1 bit 是
/// 空插件字典的终止位。结尾补位遵循 TON 规则：先补 `1` 再补 `0` 到字节边界，
/// 所以最后一个字节是 `0b0100_0000 = 0x40`（写成 `0x00` 会得到另一个哈希）。
fn data_hash(pubkey: &[u8; 32]) -> [u8; 32] {
    let mut data = Vec::with_capacity(41);
    data.extend_from_slice(&0u32.to_be_bytes()); // seqno
    data.extend_from_slice(&SUBWALLET_ID.to_be_bytes());
    data.extend_from_slice(pubkey);
    data.push(0x40); // 空插件字典 + TON 补位
    cell_hash(321, &data, &[])
}

/// 由公钥算出 `state_init` 哈希，也就是地址主体。
///
/// `state_init` cell 本身带 5 bit 数据：
/// `split_depth(none=0) · special(none=0) · code(1) · data(1) · library(none=0)`，
/// 补位后是 `0b0011_0100 = 0x34`；两个引用依次是 code（深度 7）与 data（深度 0）。
pub fn state_init_hash(pubkey: &[u8; 32]) -> [u8; 32] {
    cell_hash(
        5,
        &[0x34],
        &[
            (V4R2_CODE_DEPTH, V4R2_CODE_HASH),
            (0, data_hash(pubkey)),
        ],
    )
}

/// CRC16-XMODEM（poly 0x1021，初值 0，输入输出均不反转）。
fn crc16(data: &[u8]) -> u16 {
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

/// base64url（无填充）——地址固定 36 字节，正好 48 个字符。
fn base64url(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let chars = chunk.len() + 1;
        for i in 0..chars {
            let idx = ((n >> (18 - i * 6)) & 0x3F) as usize;
            out.push(ALPHABET[idx] as char);
        }
    }
    out
}

/// 把 32 字节地址主体编码成用户可见的 bounceable 地址。
pub fn encode_address(hash: &[u8; 32]) -> String {
    let mut raw = Vec::with_capacity(36);
    raw.push(0x11); // bounceable + workchain 0
    raw.push(0x00); // workchain id
    raw.extend_from_slice(hash);
    let checksum = crc16(&raw);
    // TON 把校验和按大端写入（实测：小端会让官方示例地址校验失败）。
    raw.extend_from_slice(&checksum.to_be_bytes());
    base64url(&raw)
}

/// `m/44'/607'/{account}'`（Ledger 的 TON app 约定）。
pub fn derive_address(seed: &[u8], path: &str) -> Result<String> {
    let privkey = crate::hdkey::derive_ed25519_private_key(seed, path)?;
    let pubkey = ed25519::public_key_bytes(&privkey)?;
    let key: [u8; 32] = pubkey
        .as_slice()
        .try_into()
        .map_err(|_| ChainError::AddressError("ed25519 公钥不是 32 字节".into()))?;
    Ok(encode_address(&state_init_hash(&key)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed() -> Vec<u8> {
        let phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        bip39::Mnemonic::parse(phrase).unwrap().to_seed("").to_vec()
    }

    #[test]
    fn address_shape() {
        let address = derive_address(&seed(), "m/44'/607'/0'/0'/0'/0'").unwrap();
        assert_eq!(address.len(), 48, "36 字节 base64url 无填充");
        assert!(address.starts_with("EQ"), "mainnet bounceable 以 EQ 开头");
        assert!(!address.contains('='), "不补 padding");
    }

    /// 与官方库（`@ton/ton` 0.63.1 的 `WalletContractV4`）算出的地址逐字节一致。
    /// 该向量同时钉住 `d1` 的引用数位、引用深度与 base64url 编码。
    #[test]
    fn address_matches_the_official_library() {
        let pubkey = [0x01u8; 32];
        assert_eq!(
            hex::encode(state_init_hash(&pubkey)),
            "f2ff337431e97b308b4671342bd24c442716bb760ffe386bfbfd74e84cc4ca4f"
        );
        let mainnet = encode_address(&state_init_hash(&pubkey));
        assert_eq!(mainnet, "EQDy_zN0Mel7MItGcTQr0kxEJxa7dg_-OGv7_XToTMTKTw12");
    }

    #[test]
    fn crc16_matches_the_ton_test_vector() {
        // TON 文档里的示例地址：解码后重算 CRC 必须与原值一致，
        // 再重编码必须逐字符还原（同时覆盖 base64url 与前缀）。
        let address = "EQCD39VS5jcptHL8vMjEXrzGaRcCVYto7HUn4bpAOg8xqB2N";
        let raw = decode_base64url(address);
        assert_eq!(raw.len(), 36);
        let expected = u16::from_be_bytes([raw[34], raw[35]]);
        assert_eq!(crc16(&raw[..34]), expected);

        let hash: [u8; 32] = raw[2..34].try_into().unwrap();
        assert_eq!(encode_address(&hash), address);
    }

    #[test]
    fn different_paths_give_different_addresses() {
        let a = derive_address(&seed(), "m/44'/607'/0'/0'/0'/0'").unwrap();
        let b = derive_address(&seed(), "m/44'/607'/0'/0'/1'/0'").unwrap();
        assert_ne!(a, b);
    }

    fn decode_base64url(text: &str) -> Vec<u8> {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = Vec::new();
        for chunk in text.as_bytes().chunks(4) {
            let mut n: u32 = 0;
            for (i, ch) in chunk.iter().enumerate() {
                let v = ALPHABET.iter().position(|c| c == ch).unwrap() as u32;
                n |= v << (18 - i * 6);
            }
            let bytes = chunk.len() - 1;
            for i in 0..bytes {
                out.push(((n >> (16 - i * 8)) & 0xFF) as u8);
            }
        }
        out
    }
}
