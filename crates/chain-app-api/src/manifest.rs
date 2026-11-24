//! 模块描述符与宿主授予的能力。
//!
//! 描述符是**请求**；真正生效的是它与宿主随包审核策略的交集（由 runtime 计算）。
//! 描述符不能自行扩大权限。

use crate::sign::{Curve, DerivationScheme};

/// 当前接口版本。模块声明不兼容的 `api_version` 时宿主拒绝启用。
///
/// M1（D-022）：`ChainApp::step` 增加 `crypto: &dyn HostCrypto` 参数，属于模块接口
/// 破坏性变更，版本从 `1` 升至 `2`。
pub const API_VERSION: u32 = 2;

/// 硬化的索引偏移。
pub const HARDENED: u32 = 0x8000_0000;

/// 对外线协议。2.0 的 UR/QR 是新增枚举值，不是新架构。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Wire {
    LedgerApdu,
    Ur,
}

impl Wire {
    pub fn as_str(self) -> &'static str {
        match self {
            Wire::LedgerApdu => "ledger-apdu",
            Wire::Ur => "ur",
        }
    }
}

/// 一种对外协议的兼容声明。必须写清「不支持什么」，否则无法据此判断回归。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProtocolProfile {
    /// 对外模拟的名称，例如 `Ethereum`。
    pub name: String,
    /// 对外模拟的版本，与模块自身版本分开。
    pub version: String,
    pub wire: Wire,
    pub supported: Vec<String>,
    pub unsupported: Vec<String>,
    /// 向量来源（仓库 + commit + 许可证），供差分测试追溯。
    pub vector_sources: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AccountProfile {
    pub network: String,
    pub account_type: String,
    /// 默认路径模板，例如 `m/44'/60'/0'/0/0`。
    pub default_path: String,
    /// `default_path.split('/')` 中随账户序号变化的分量下标（`m` 为 0）。
    pub account_segment_index: u8,
    /// 该可变账户段是否带硬化标记 `'`。
    pub account_segment_hardened: bool,
    pub derivation_scheme: DerivationScheme,
    pub curve: Curve,
}

/// 账户元数据 `ChainAccount.publicKey` 的真公钥字节格式（对应 ADR-011 §4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PublicKeyFormat {
    /// 65 字节非压缩 secp256k1 公钥 `0x04 || X || Y`（Ethereum / Tron）。
    Secp256k1Uncompressed65,
    /// 33 字节压缩 secp256k1 公钥 `0x02|0x03 || X`（Bitcoin）。
    Secp256k1Compressed33,
    /// 32 字节 Ed25519 公钥（Solana / Sui / NEAR / TON）。
    Ed25519_32,
}

/// 单账户私钥在 PIN 门控二维码导出时的编码规则（对应 ADR-011 §3 D2 表）。
///
/// 链 SDK 只声明枚举，宿主可信导出服务持私钥完成编码，私钥永不进入链 SDK。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PrivateKeyExportFormat {
    /// `0x` + 64 位小写 hex（Ethereum）。
    Hex0xPrefix,
    /// 64 位裸小写 hex（Tron）。
    HexBare,
    /// Base58Check(`0x80` || priv32 || `0x01`)（Bitcoin Mainnet Compressed WIF）。
    BitcoinWifCompressedMainnet,
    /// Base58(seed32 || ed25519_pubkey32)（Solana 64B keypair）。
    SolanaKeypairBase58,
    /// 普通 Bech32(hrp="suiprivkey", `0x00` || priv32)（Sui SIP-15）。
    SuiBech32,
}

/// 链客观元数据（不含展示名称与宿主排序策略）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChainMetadata {
    /// 稳定持久化链 ID（`"ethereum"`, `"bitcoin"`, …）。
    pub chain_id: String,
    /// 原生资产 Ticker（`"ETH"`, `"BTC"`, …）。
    pub native_ticker: String,
    /// 图标文件名标识（对应 `assets/icons/chains/<icon_key>.svg`）。
    pub icon_key: String,
    /// 持久化账户真公钥格式（驱动 `public_key_for_chain`）。
    pub public_key_format: PublicKeyFormat,
    /// 单账户私钥导出格式；`None` 表示暂不支持二维码导出（NEAR / TON）。
    pub private_key_export: Option<PrivateKeyExportFormat>,
}

/// 允许的派生范围。不能只用字符串前缀验证路径。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DerivationRule {
    pub derivation_scheme: DerivationScheme,
    pub curve: Curve,
    pub depth: u8,
    /// 必须硬化的位置下标。
    pub hardened_positions: Vec<u8>,
    /// 可变索引上限（含）。硬化位按去掉偏移后的值比较。
    pub max_index: u32,
}

impl DerivationRule {
    pub fn allows(&self, path: &[u32]) -> bool {
        if path.len() != usize::from(self.depth) || !self.curve.matches(self.derivation_scheme) {
            return false;
        }
        path.iter().enumerate().all(|(i, &component)| {
            let hardened = component >= HARDENED;
            if self.hardened_positions.contains(&(i as u8)) != hardened {
                return false;
            }
            let index = if hardened { component - HARDENED } else { component };
            index <= self.max_index
        })
    }
}

/// 模块请求的能力。宿主与其审核策略求交集后才生效。
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct CapabilitySet {
    pub derivation_rules: Vec<DerivationRule>,
    pub allow_chain_code: bool,
    pub allow_signing: bool,
    pub allow_storage: bool,
}

impl CapabilitySet {
    /// 交集：与宿主策略取更严的一方。
    /// 允许集合的交 = 硬化要求取并集、可变索引上限取较小值。
    pub fn intersect(&self, policy: &CapabilitySet) -> CapabilitySet {
        let derivation_rules = self
            .derivation_rules
            .iter()
            .filter_map(|rule| {
                policy
                    .derivation_rules
                    .iter()
                    .find(|allowed| {
                        allowed.derivation_scheme == rule.derivation_scheme
                            && allowed.curve == rule.curve
                            && allowed.depth == rule.depth
                    })
                    .map(|allowed| {
                        let mut hardened_positions = rule.hardened_positions.clone();
                        for position in &allowed.hardened_positions {
                            if !hardened_positions.contains(position) {
                                hardened_positions.push(*position);
                            }
                        }
                        hardened_positions.sort_unstable();
                        DerivationRule {
                            derivation_scheme: rule.derivation_scheme,
                            curve: rule.curve,
                            depth: rule.depth,
                            hardened_positions,
                            max_index: rule.max_index.min(allowed.max_index),
                        }
                    })
            })
            .collect();
        CapabilitySet {
            derivation_rules,
            allow_chain_code: self.allow_chain_code && policy.allow_chain_code,
            allow_signing: self.allow_signing && policy.allow_signing,
            allow_storage: self.allow_storage && policy.allow_storage,
        }
    }

    pub fn allows_path(&self, scheme: DerivationScheme, curve: Curve, path: &[u32]) -> bool {
        self.derivation_rules
            .iter()
            .any(|rule| rule.derivation_scheme == scheme && rule.curve == curve && rule.allows(path))
    }
}

/// 模块清单。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AppDescriptor {
    /// 稳定内部 ID，例如 `openledger.ethereum`；不用展示名称作存储主键。
    pub module_id: String,
    pub module_version: String,
    pub api_version: u32,
    pub review_schema_version: u32,
    pub storage_schema_version: u32,
    /// 链客观元数据。测试用虚拟模块可填 `None`，7 个真实链模块必须填 `Some(...)`。
    pub chain: Option<ChainMetadata>,
    pub protocol_profiles: Vec<ProtocolProfile>,
    pub account_profiles: Vec<AccountProfile>,
    pub requested_capabilities: CapabilitySet,
}

impl AppDescriptor {
    pub fn profile_for(&self, wire: Wire) -> Option<&ProtocolProfile> {
        self.protocol_profiles.iter().find(|p| p.wire == wire)
    }
}
