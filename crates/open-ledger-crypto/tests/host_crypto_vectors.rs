//! `HostCrypto` 契约向量：任何宿主实现（`NativeHostCrypto` 与未来的 WASM 桥）
//! 必须先通过这套向量，才能接入 `chain-app-runtime`。
//!
//! 只断言与实现无关的公开标准向量，避免「用实现验证实现」。
#![cfg(feature = "host-crypto")]

use chain_app_api::HostCrypto;
use open_ledger_crypto::NativeHostCrypto;

fn crypto() -> NativeHostCrypto {
    NativeHostCrypto
}

fn hex_encode(bytes: &[u8]) -> String {
    hex::encode(bytes)
}

#[test]
fn sha256_matches_nist_vector() {
    assert_eq!(
        hex_encode(&crypto().sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn sha256d_is_double_sha256() {
    assert_eq!(
        hex_encode(&crypto().sha256d(b"abc")),
        "4f8b42c22dd3729b519ba6f68d2da7cc5b2d606d05daed5ad5128cc03e6c6358"
    );
}

#[test]
fn keccak256_matches_empty_string_vector() {
    assert_eq!(
        hex_encode(&crypto().keccak256(b"")),
        "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470"
    );
}

#[test]
fn blake2b_256_matches_empty_string_vector() {
    assert_eq!(
        hex_encode(&crypto().blake2b_256(b"")),
        "0e5751c026e543b2e8ab2eb06099daa1d1e5df47778f7787faab45cdf12fe3a8"
    );
}

#[test]
fn ripemd160_matches_empty_string_vector() {
    assert_eq!(
        hex_encode(&crypto().ripemd160(b"")),
        "9c1185a5c5e9fc54612808977ee8f548b2258d31"
    );
}

/// secp256k1 生成元的压缩公钥 `02 79be667e…`，其 HASH160 是 BIP-173 的
/// P2WPKH 示例 program。
#[test]
fn hash160_matches_bip173_program() {
    let generator = hex::decode(
        "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
    )
    .unwrap();
    assert_eq!(
        hex_encode(&crypto().hash160(&generator)),
        "751e76e8199196d454941c45d1b3a323f1433bd6"
    );
}

#[test]
fn crc16_xmodem_matches_standard_check_value() {
    assert_eq!(crypto().crc16_xmodem(b"123456789"), 0x31C3);
}

/// TON 用户友好地址 `EQCD39VS5jcptHL8vMjEXrzGaRcCVYto7HUn4bpAOg8xqB2N`
/// 前 34 字节（flags + workchain + hash）的校验和。
#[test]
fn crc16_xmodem_matches_ton_address_checksum() {
    let address_head = hex::decode(
        "110083dfd552e63729b472fcbcc8c45ebcc6691702558b68ec7527e1ba403a0f31a8",
    )
    .unwrap();
    assert_eq!(crypto().crc16_xmodem(&address_head), 0x1D8D);
}

#[test]
fn tagged_sha256_matches_bip340_challenge_vector() {
    let message = [0u8; 96];
    assert_eq!(
        hex_encode(&crypto().tagged_sha256("BIP0340/challenge", &[&message])),
        "9b44352d31b10c501fa0ae1ba915d94e8c4cfbb10cd92017468ca4d107a12d2d"
    );
}

#[test]
fn taproot_output_key_matches_bip341_tweak() {
    let internal = hex::decode(
        "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
    )
    .unwrap();
    let mut internal_x_only = [0u8; 32];
    internal_x_only.copy_from_slice(&internal);
    assert_eq!(
        hex_encode(&crypto().taproot_output_key(&internal_x_only).unwrap()),
        "da4710964f7852695de2da025290e24af6d8c281de5a0b902b7135fd9fd74d21"
    );
}

#[test]
fn base58_matches_known_vector() {
    assert_eq!(crypto().base58_encode(b"hello world"), "StV1DL6CwTryKyV");
}

/// BTC mainnet P2PKH（secp256k1 生成元压缩公钥）。
#[test]
fn base58check_matches_p2pkh_vector() {
    let mut payload = vec![0x00];
    payload.extend_from_slice(
        &hex::decode("751e76e8199196d454941c45d1b3a323f1433bd6").unwrap(),
    );
    assert_eq!(
        crypto().base58check_encode(&payload),
        "1BgGZ9tcN4rm9KBzDn7KprQz87SZ26SAMH"
    );
}

#[test]
fn segwit_encode_matches_bip173_v0_vector() {
    let program = hex::decode("751e76e8199196d454941c45d1b3a323f1433bd6").unwrap();
    assert_eq!(
        crypto().segwit_encode("bc", 0, &program).unwrap(),
        "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4"
    );
}

#[test]
fn segwit_encode_matches_bip350_v1_vector() {
    let program = hex::decode(
        "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
    )
    .unwrap();
    assert_eq!(
        crypto().segwit_encode("bc", 1, &program).unwrap(),
        "bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqzk5jj0"
    );
}

#[test]
fn segwit_encode_validates_inputs_and_supports_higher_versions() {
    assert!(crypto().segwit_encode("", 0, &[0u8; 20]).is_err());
    assert!(crypto().segwit_encode("bc", 17, &[0u8; 32]).is_err());
    assert!(crypto().segwit_encode("bc", 0, &[0u8; 19]).is_err());

    let encoded = crypto().segwit_encode("bc", 2, &[0x75u8; 32]).unwrap();
    assert!(encoded.starts_with("bc1z"), "unexpected encoding: {encoded}");
}
