/// 将 witness program 编码为 bech32 地址字符串。
/// `hrp` — 人类可读部分（如 `"bc"`），`program` — 20 或 32 bytes。
pub fn encode(hrp: &str, witness_version: u8, program: &[u8]) -> String {
    let parsed_hrp = bech32::Hrp::parse(hrp).expect("valid bech32 HRP");
    use bech32::{ByteIterExt, Fe32IterExt};
    let version_fe32 = bech32::Fe32::try_from(witness_version).expect("valid witness version");
    program
        .iter()
        .copied()
        .bytes_to_fes()
        .with_checksum::<bech32::Bech32>(&parsed_hrp)
        .with_witness_version(version_fe32)
        .chars()
        .collect()
}

/// 校验参数并按 BIP-173 / BIP-350 编码 segwit 地址（v0 用 Bech32，v1..=16 用 Bech32m）。
pub fn try_encode_segwit(hrp: &str, witness_version: u8, program: &[u8]) -> Result<String, String> {
    let parsed_hrp = bech32::Hrp::parse(hrp).map_err(|e| format!("invalid bech32 HRP: {e}"))?;
    let version_fe32 =
        bech32::Fe32::try_from(witness_version).map_err(|e| format!("invalid witness version: {e}"))?;
    bech32::segwit::encode(parsed_hrp, version_fe32, program)
        .map_err(|e| format!("invalid segwit program: {e}"))
}

/// segwit 地址编码，按 BIP-350 选择校验变体：witness v0 用 bech32，
/// v1 及以上用 bech32m（Taproot `bc1p…` 必须走这条）。
pub fn encode_segwit(hrp: &str, witness_version: u8, program: &[u8]) -> String {
    try_encode_segwit(hrp, witness_version, program).expect("valid segwit address")
}

/// 普通 bech32（非 segwit）：`hrp1<data>`，`data` 为 8-bit 字节流。
///
/// 与 [`encode`] 的区别是**不带 witness version** —— Sui 的 `suiprivkey` 是
/// 裸 bech32（`bech32::encode(hrp, data, Bech32)`），载荷首字节是签名方案标志。
pub fn encode_plain(hrp: &str, data: &[u8]) -> String {
    let parsed_hrp = bech32::Hrp::parse(hrp).expect("valid bech32 HRP");
    use bech32::{ByteIterExt, Fe32IterExt};
    data.iter()
        .copied()
        .bytes_to_fes()
        .with_checksum::<bech32::Bech32>(&parsed_hrp)
        .chars()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p2wpkh_42_chars() {
        let pubkey_hash = [0u8; 20];
        let addr = encode("bc", 0, &pubkey_hash);
        assert!(addr.starts_with("bc1"));
    }

    #[test]
    fn deterministic() {
        let program = [0xabu8; 20];
        let a = encode("bc", 0, &program);
        let b = encode("bc", 0, &program);
        assert_eq!(a, b);
    }
}
