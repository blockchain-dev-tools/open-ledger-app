//! Ethereum 链 App（阶段 2 纵向切片 A：`GET_PUBLIC_KEY`）。
//!
//! 本模块只实现官方 app-ethereum 的 `INS 0x02`：地址直接返回（P1=0x00）与
//! 地址显示确认（P1=0x01）。交易、personal message 与 EIP-712 仍留在 Dart，
//! 由后续切片迁入。
//!
//! 模块不接触 seed：公钥通过 `NeedPublicKey` 向宿主请求，地址由公钥本地计算。

mod eip712;

use chain_app_api::{
    AppDescriptor, AppError, CancelReason, CapabilitySet, ChainApp, Curve, DerivationRule,
    DerivationScheme, Effect, Event, ExchangeId, Field, FieldValue, FinishStatus, HostCrypto,
    KeyOutput, NetworkId, OperationKind, OperationState, ParseStatus, PublicKeyRequest,
    ReviewAction, ReviewDocument, ReviewOutcome, ReviewRequest, ReviewSection, Risk, RiskLevel,
    RiskSource, ServiceResult, SessionConfig, SignOperation, SignPlan, SignScheme, Wire,
    API_VERSION,
};
use eip712::{
    eip712_v1_review, Eip712Data, Eip712Session, INS_EIP712_FILTERING, INS_EIP712_STRUCT_DEF,
    INS_EIP712_STRUCT_IMPL,
};

pub mod sw {
    pub const OK: u16 = 0x9000;
    pub const TIMED_OUT: u16 = 0x6400;
    pub const DENIED: u16 = 0x6985;
    pub const WRONG_DATA: u16 = 0x6A80;
    pub const WRONG_P1_P2: u16 = 0x6A86;
    pub const UNKNOWN_INS: u16 = 0x6D00;
    pub const CLA_NOT_SUPPORTED: u16 = 0x6E00;
    pub const UNKNOWN: u16 = 0x6F00;
}

const CLA_ETH: u8 = 0xE0;
const INS_GET_PUBLIC_KEY: u8 = 0x02;
const INS_SIGN_TX: u8 = 0x04;
const INS_SIGN_PERSONAL: u8 = 0x08;
const INS_SIGN_EIP712: u8 = 0x0C;
const P1_RETURN: u8 = 0x00;
const P1_CONFIRM: u8 = 0x01;
const P1_FIRST_BLOCK: u8 = 0x00;
const P1_MORE_BLOCK: u8 = 0x80;
const P2_NO_CHAIN_CODE: u8 = 0x00;
const P2_CHAIN_CODE: u8 = 0x01;
const P2_PERSONAL: u8 = 0x00;
const P2_PROCESS: u8 = 0x00;
const P2_STORE_ONLY: u8 = 0x01;
const P2_START_FLOW: u8 = 0x02;
const P2_EIP712_V0: u8 = 0x00;
const P2_EIP712_V1: u8 = 0x01;

/// 与宿主单帧预算一致；超出即拒，不分配。
const MAX_PERSONAL_MESSAGE: usize = 4096;
/// 交易 RLP 上限（多分片累积）。
const MAX_TX_BYTES: usize = 32 * 1024;

/// Safe v1.5.0 部署识别的白名单。桌面端只支持这四条链；不在白名单里的
/// `createProxyWithNonce` 调用一律拒绝，不做「尽力解析」。
const SAFE_V150_FACTORY_HEX: &str = "14f2982d601c9458f93bd70b218933a6f8165e7b";
const SAFE_V150_SINGLETON_HEX: &str = "ff51a5898e281db6dfc7855790607438df2ca44b";
const SAFE_V150_SAFE_L2_HEX: &str = "edd160febbd92e350d4d398fb636302fccd67c7e";
const SAFE_V150_FALLBACK_HEX: &str = "3efcbb83a4a7afcb4f68d501e2c2203a38be77f4";
/// `keccak256(SafeProxy.creationCode ++ uint256(singleton))`，用于在设备上
/// 复算 CREATE2 地址并展示给用户。singleton 不同，哈希也不同。
const SAFE_V150_L1_INIT_CODE_HASH: &str =
    "9dd695a8d96e2c0f6ede304e13cc2efe754fa353b7389a23340c9317113bc975";
const SAFE_V150_L2_INIT_CODE_HASH: &str =
    "c00f8ed2d8e1bacf9a81836a956d9be01fbb50416bce76c09d18859e6bb6d223";
const SELECTOR_CREATE_PROXY_WITH_NONCE: [u8; 4] = [0x16, 0x88, 0xf0, 0xb9];
const SELECTOR_SAFE_SETUP: [u8; 4] = [0xb6, 0x3e, 0x80, 0x0d];

/// 合约调用明文解析覆盖的 selector：ERC-20 转账/授权族、EIP-2612 permit、
/// WETH 存取与 Safe execTransaction。设备侧没有 token 元数据（ticker /
/// decimals），金额一律展示原始 uint256 十进制，单位换算交给宿主 UI。
const SELECTOR_ERC20_TRANSFER: [u8; 4] = [0xa9, 0x05, 0x9c, 0xbb];
const SELECTOR_ERC20_TRANSFER_FROM: [u8; 4] = [0x23, 0xb8, 0x72, 0xdd];
const SELECTOR_ERC20_APPROVE: [u8; 4] = [0x09, 0x5e, 0xa7, 0xb3];
const SELECTOR_ERC20_INCREASE_ALLOWANCE: [u8; 4] = [0x39, 0x50, 0x93, 0x51];
const SELECTOR_ERC20_DECREASE_ALLOWANCE: [u8; 4] = [0xa4, 0x57, 0xc2, 0xd7];
const SELECTOR_EIP2612_PERMIT: [u8; 4] = [0xd5, 0x05, 0xac, 0xc1];
const SELECTOR_WETH_DEPOSIT: [u8; 4] = [0xd0, 0xe3, 0x0d, 0xb0];
const SELECTOR_WETH_WITHDRAW: [u8; 4] = [0x2e, 0x1a, 0x7d, 0x4d];
const SELECTOR_SAFE_EXEC_TRANSACTION: [u8; 4] = [0x6a, 0x76, 0x12, 0x02];

/// 风险 code：宿主据此选固定样式，设备不定义文案。
const RISK_UNLIMITED_APPROVAL: &str = "eth.unlimited_approval";
pub(crate) const RISK_DELEGATECALL: &str = "eth.delegatecall";
pub(crate) const RISK_SAFE_GAS_REFUND: &str = "eth.safe_gas_refund";
const RISK_UNKNOWN_SELECTOR: &str = "eth.unknown_selector";
const RISK_BINARY_MESSAGE: &str = "eth.binary_message";
const MAX_SAFE_OWNERS: usize = 16;

/// `Wire::Ur` 二进制封装头常量（供宿主 `open-ledger-ffi` 编码、`chain-app-ethereum` 解码）。
///
/// 布局：
/// `[version=1][data_type(1|3|4)][flags][chain_id? u32 BE][expected_address? 20B][path_len u8][path u32 BE...][sign_data_len u32 BE][sign_data...]`
pub const UR_ENVELOPE_VERSION: u8 = 1;
pub const UR_DATA_TYPE_TRANSACTION: u8 = 1;
pub const UR_DATA_TYPE_PERSONAL_MESSAGE: u8 = 3;
pub const UR_DATA_TYPE_TYPED_TRANSACTION: u8 = 4;
pub const UR_FLAG_HAS_CHAIN_ID: u8 = 0x01;
pub const UR_FLAG_HAS_ADDRESS: u8 = 0x02;

const DEFAULT_PATH: [u32; 5] = [
    0x8000_002c, // 44'
    0x8000_003c, // 60'
    0x8000_0000, // 0'
    0,
    0,
];

/// 解析后的 APDU。模块只看到完整一帧，分帧与重组属于传输适配器。
pub struct Apdu {
    pub cla: u8,
    pub ins: u8,
    pub p1: u8,
    pub p2: u8,
    pub data: Vec<u8>,
}

impl Apdu {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 4 {
            return None;
        }
        let mut data = Vec::new();
        let rest = &bytes[4..];
        if !rest.is_empty() {
            let lc = rest[0] as usize;
            if rest.len() < 1 + lc {
                return None;
            }
            data.extend_from_slice(&rest[1..1 + lc]);
        }
        Some(Self {
            cla: bytes[0],
            ins: bytes[1],
            p1: bytes[2],
            p2: bytes[3],
            data,
        })
    }
}

/// BIP-32 路径编码：`len(1) + len × u32 BE`。空数据表示使用默认路径。
pub fn parse_path(data: &[u8]) -> Option<Vec<u32>> {
    if data.is_empty() {
        return Some(DEFAULT_PATH.to_vec());
    }
    let count = data[0] as usize;
    if data.len() != 1 + count * 4 || count == 0 {
        return None;
    }
    let mut path = Vec::with_capacity(count);
    for chunk in data[1..].as_chunks::<4>().0 {
        path.push(u32::from_be_bytes(*chunk));
    }
    Some(path)
}

/// EIP-55 校验和地址（不含 `0x`）。官方 app 用同样的大小写编码。
pub fn checksum_address(address: &[u8; 20], crypto: &dyn HostCrypto) -> String {
    let lower = hex_lower(address);
    let hash = crypto.keccak256(lower.as_bytes());
    lower
        .chars()
        .enumerate()
        .map(|(i, c)| {
            if !c.is_ascii_alphabetic() {
                return c;
            }
            let nibble = (hash[i / 2] >> (if i % 2 == 0 { 4 } else { 0 })) & 0x0F;
            if nibble >= 8 {
                c.to_ascii_uppercase()
            } else {
                c
            }
        })
        .collect()
}

pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ── RLP 字段读取（原 `open-ledger-crypto::rlp`，链 SDK 自持）───────────

/// 将 RLP 整数字段转换为十进制字符串。
fn rlp_val_uint(item: &rlp::Rlp) -> String {
    match item.data() {
        Ok(bytes) => bytes_to_decimal(bytes),
        Err(_) => "0".to_string(),
    }
}

/// 将 RLP 地址字段转换为 0x-前缀 hex 字符串。
fn rlp_addr(item: &rlp::Rlp) -> String {
    let bytes = match item.data() {
        Ok(b) => b,
        Err(_) => return "0x0000000000000000000000000000000000000000".into(),
    };
    if bytes.is_empty() {
        return "0x0000000000000000000000000000000000000000".into();
    }
    format!("0x{}", hex_lower(bytes))
}

/// 大端 bytes → 十进制字符串。
pub(crate) fn bytes_to_decimal(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "0".to_string();
    }
    let start = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    if start == bytes.len() {
        return "0".to_string();
    }
    let mut current: Vec<u8> = bytes[start..].to_vec();
    let mut decimal = String::new();
    while !current.is_empty() && !current.iter().all(|&b| b == 0) {
        let mut remainder: u16 = 0;
        let mut next = Vec::new();
        for &b in &current {
            let value = (remainder << 8) | b as u16;
            let q = value / 10;
            remainder = value % 10;
            if !next.is_empty() || q != 0 {
                next.push(q as u8);
            }
        }
        decimal.push(char::from(b'0' + remainder as u8));
        current = next;
    }
    if decimal.is_empty() {
        "0".to_string()
    } else {
        decimal.chars().rev().collect()
    }
}

/// 由未压缩公钥（0x04 || X || Y）计算地址。
pub fn address_from_uncompressed(
    public_key: &[u8],
    crypto: &dyn HostCrypto,
) -> Option<[u8; 20]> {
    if public_key.len() != 65 || public_key[0] != 0x04 {
        return None;
    }
    let hash = crypto.keccak256(&public_key[1..]);
    let mut address = [0u8; 20];
    address.copy_from_slice(&hash[12..]);
    Some(address)
}

/// 官方 `cmd_get_public_key.c` 的响应布局：
/// `0x41 | 65B 公钥 | 地址长度 | ASCII 地址 | [32B chain code] | 90 00`
pub fn public_key_response(public_key: &[u8], address: &str, chain_code: Option<&[u8]>) -> Vec<u8> {
    let address_bytes = address.as_bytes();
    let mut out = Vec::with_capacity(1 + 65 + 1 + address_bytes.len() + 32 + 2);
    out.push(0x41);
    out.extend_from_slice(public_key);
    out.push(address_bytes.len() as u8);
    out.extend_from_slice(address_bytes);
    if let Some(code) = chain_code {
        out.extend_from_slice(code);
    }
    out.extend_from_slice(&sw::OK.to_be_bytes());
    out
}

fn status(code: u16) -> Vec<u8> {
    code.to_be_bytes().to_vec()
}

enum Stage {
    Idle,
    AwaitKey,
    AwaitReview,
    /// personal message 首块已收，还在等后续块（未到声明长度）。
    CollectingPersonal,
    /// 交易 RLP 还没收全（按 RLP 头算出的总长判断）。
    CollectingTx,
    /// EIP-712 V1 结构定义 / 实参流式收集中。
    CollectingEip712,
}

/// 已冻结、待审阅的签名语义。载荷由模块持有，签名由宿主执行。
#[derive(Clone)]
enum SignKind {
    Personal {
        message: Vec<u8>,
    },
    Transaction {
        /// 完整 RLP（typed tx 含首字节 type）。
        bytes: Vec<u8>,
        typed: bool,
    },
    Eip712 {
        domain_hash: [u8; 32],
        struct_hash: [u8; 32],
    },
    Eip712V1(Eip712Data),
}

struct Pending {
    exchange_id: ExchangeId,
    wire: Wire,
    path: Vec<u32>,
    confirm: bool,
    with_chain_code: bool,
    public_key: Vec<u8>,
    address: String,
    chain_code: Option<Vec<u8>>,
    /// QR `eth-sign-request` 可选携带的地址；存在时必须与派生地址一致（I15.1）。
    expected_address: Option<[u8; 20]>,
    /// QR `eth-sign-request` 可选携带的 chain id（用于 EIP-155 `v` 与展示补全）。
    ur_chain_id: Option<u32>,
    /// QR `eth-sign-request` 的 `data-type`（1 / 3 / 4）。
    ur_data_type: Option<u8>,
    /// 签名类请求；地址确认时为 `None`。
    sign: Option<SignKind>,
    /// personal message 协议声明的总长；其他情况为 0。
    declared: usize,
}

/// 交易分片缓冲：首块带路径，续块只有字节。
struct TxBuffer {
    exchange_id: ExchangeId,
    path: Vec<u32>,
    bytes: Vec<u8>,
    store_only: bool,
}

pub struct EthereumModule {
    stage: Stage,
    pending: Option<Pending>,
    tx: Option<TxBuffer>,
    eip712: Option<Eip712Session>,
    /// 本机账户请求的 `request_id`（`LocalCommand::DeriveAccount`）。
    local: Option<u64>,
}

impl Default for EthereumModule {
    fn default() -> Self {
        Self::new()
    }
}

impl EthereumModule {
    pub fn new() -> Self {
        Self {
            stage: Stage::Idle,
            pending: None,
            tx: None,
            eip712: None,
            local: None,
        }
    }

    fn emit(&self, exchange_id: ExchangeId, payload: Vec<u8>) -> Effect {
        self.emit_state(exchange_id, payload, OperationState::Final)
    }

    fn emit_wire(&self, wire: Wire, exchange_id: ExchangeId, payload: Vec<u8>) -> Effect {
        Effect::Emit {
            wire,
            exchange_id,
            payload,
            state: OperationState::Final,
        }
    }

    fn emit_state(
        &self,
        exchange_id: ExchangeId,
        payload: Vec<u8>,
        state: OperationState,
    ) -> Effect {
        Effect::Emit {
            wire: Wire::LedgerApdu,
            exchange_id,
            payload,
            state,
        }
    }

    /// 处理 Keystone `Wire::Ur` 二进制封装的 `eth-sign-request`。
    ///
    /// 复用与 BLE APDU 完全相同的 `NeedPublicKey` → `transaction_review`/`personal_review` →
    /// `NeedReview` → `handle_review` 路径，避免任何双轨解析或绕过 `HostKeyService`。
    fn handle_ur(&mut self, exchange_id: ExchangeId, bytes: &[u8]) -> Result<Effect, AppError> {
        if !matches!(self.stage, Stage::Idle) {
            return Err(AppError::InvalidEvent("busy".into()));
        }
        let mut cursor = 0usize;
        let read_u8 = |cur: &mut usize| -> Option<u8> {
            let b = *bytes.get(*cur)?;
            *cur += 1;
            Some(b)
        };
        let read_exact = |cur: &mut usize, n: usize| -> Option<&[u8]> {
            let end = cur.checked_add(n)?;
            let slice = bytes.get(*cur..end)?;
            *cur = end;
            Some(slice)
        };

        let version = read_u8(&mut cursor)
            .ok_or_else(|| AppError::BadRequest("truncated UR envelope".into()))?;
        if version != UR_ENVELOPE_VERSION {
            return Err(AppError::BadRequest(format!(
                "unsupported UR envelope version {version}"
            )));
        }
        let data_type = read_u8(&mut cursor)
            .ok_or_else(|| AppError::BadRequest("truncated UR data type".into()))?;
        if !matches!(
            data_type,
            UR_DATA_TYPE_TRANSACTION
                | UR_DATA_TYPE_PERSONAL_MESSAGE
                | UR_DATA_TYPE_TYPED_TRANSACTION
        ) {
            return Err(AppError::BadRequest(format!(
                "unsupported UR data type {data_type}"
            )));
        }
        let flags = read_u8(&mut cursor)
            .ok_or_else(|| AppError::BadRequest("truncated UR flags".into()))?;
        if flags & !(UR_FLAG_HAS_CHAIN_ID | UR_FLAG_HAS_ADDRESS) != 0 {
            return Err(AppError::BadRequest("unknown UR envelope flags".into()));
        }
        let ur_chain_id = if flags & UR_FLAG_HAS_CHAIN_ID != 0 {
            let raw = read_exact(&mut cursor, 4)
                .ok_or_else(|| AppError::BadRequest("truncated UR chain_id".into()))?;
            Some(u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]))
        } else {
            None
        };
        let expected_address = if flags & UR_FLAG_HAS_ADDRESS != 0 {
            let raw = read_exact(&mut cursor, 20)
                .ok_or_else(|| AppError::BadRequest("truncated UR address".into()))?;
            let mut addr = [0u8; 20];
            addr.copy_from_slice(raw);
            Some(addr)
        } else {
            None
        };
        let path_len = read_u8(&mut cursor)
            .ok_or_else(|| AppError::BadRequest("truncated UR path length".into()))?
            as usize;
        if path_len == 0 || path_len > 10 {
            return Err(AppError::BadRequest("invalid UR derivation path".into()));
        }
        let path_bytes = read_exact(&mut cursor, path_len * 4)
            .ok_or_else(|| AppError::BadRequest("truncated UR path".into()))?;
        let mut path = Vec::with_capacity(path_len);
        for chunk in path_bytes.chunks_exact(4) {
            path.push(u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
        let data_len_raw = read_exact(&mut cursor, 4)
            .ok_or_else(|| AppError::BadRequest("truncated UR sign_data length".into()))?;
        let data_len = u32::from_be_bytes([
            data_len_raw[0],
            data_len_raw[1],
            data_len_raw[2],
            data_len_raw[3],
        ]) as usize;
        if data_len == 0 || data_len > MAX_TX_BYTES {
            return Err(AppError::BadRequest("invalid UR sign_data size".into()));
        }
        let sign_data = read_exact(&mut cursor, data_len)
            .ok_or_else(|| AppError::BadRequest("truncated UR sign_data".into()))?
            .to_vec();
        if cursor != bytes.len() {
            return Err(AppError::BadRequest("trailing bytes in UR envelope".into()));
        }

        let sign = match data_type {
            UR_DATA_TYPE_PERSONAL_MESSAGE => SignKind::Personal { message: sign_data },
            UR_DATA_TYPE_TYPED_TRANSACTION => {
                if sign_data[0] > 0x7f {
                    return Err(AppError::BadRequest(
                        "typed transaction must start with a type byte <= 0x7f".into(),
                    ));
                }
                SignKind::Transaction {
                    bytes: sign_data,
                    typed: true,
                }
            }
            UR_DATA_TYPE_TRANSACTION => {
                let typed = sign_data[0] <= 0x7f;
                SignKind::Transaction {
                    bytes: sign_data,
                    typed,
                }
            }
            _ => unreachable!(),
        };

        self.pending = Some(Pending {
            exchange_id,
            wire: Wire::Ur,
            path: path.clone(),
            confirm: false,
            with_chain_code: false,
            public_key: Vec::new(),
            address: String::new(),
            chain_code: None,
            expected_address,
            ur_chain_id,
            ur_data_type: Some(data_type),
            sign: Some(sign),
            declared: 0,
        });
        self.stage = Stage::AwaitKey;
        Ok(Effect::NeedPublicKey {
            service_id: 6,
            request: PublicKeyRequest {
                derivation_scheme: DerivationScheme::Bip32Secp256k1,
                curve: Curve::Secp256k1,
                path,
                output: KeyOutput::UncompressedSecp256k1,
                include_chain_code: false,
            },
        })
    }

    fn handle_apdu(&mut self, exchange_id: ExchangeId, bytes: &[u8]) -> Result<Effect, AppError> {
        let apdu =
            Apdu::parse(bytes).ok_or_else(|| AppError::BadRequest("truncated APDU".into()))?;
        if apdu.cla != CLA_ETH {
            return Ok(self.emit(exchange_id, status(sw::CLA_NOT_SUPPORTED)));
        }
        if apdu.ins == INS_EIP712_STRUCT_DEF
            || apdu.ins == INS_EIP712_STRUCT_IMPL
            || apdu.ins == INS_EIP712_FILTERING
        {
            if matches!(self.stage, Stage::CollectingPersonal | Stage::CollectingTx) {
                return Ok(self.emit(exchange_id, status(sw::UNKNOWN_INS)));
            }
            return self.handle_eip712_stream(exchange_id, &apdu);
        }
        if apdu.ins == INS_SIGN_EIP712 {
            if matches!(self.stage, Stage::CollectingPersonal | Stage::CollectingTx) {
                return Ok(self.emit(exchange_id, status(sw::UNKNOWN_INS)));
            }
            return self.handle_eip712(exchange_id, &apdu);
        }
        // 收集续块期间不接受其他命令，避免把半条消息与地址请求搅在一起。
        if matches!(self.stage, Stage::CollectingEip712) {
            return Ok(self.emit(exchange_id, status(sw::UNKNOWN_INS)));
        }
        if apdu.ins == INS_SIGN_PERSONAL {
            return self.handle_personal(exchange_id, &apdu);
        }
        if apdu.ins == INS_SIGN_TX {
            return self.handle_transaction(exchange_id, &apdu);
        }
        if matches!(self.stage, Stage::CollectingPersonal | Stage::CollectingTx) {
            return Ok(self.emit(exchange_id, status(sw::UNKNOWN_INS)));
        }
        if apdu.ins != INS_GET_PUBLIC_KEY {
            return Ok(self.emit(exchange_id, status(sw::UNKNOWN_INS)));
        }
        if apdu.p1 != P1_RETURN && apdu.p1 != P1_CONFIRM {
            return Ok(self.emit(exchange_id, status(sw::WRONG_P1_P2)));
        }
        if apdu.p2 != P2_NO_CHAIN_CODE && apdu.p2 != P2_CHAIN_CODE {
            return Ok(self.emit(exchange_id, status(sw::WRONG_P1_P2)));
        }
        let path = match parse_path(&apdu.data) {
            Some(path) => path,
            None => return Ok(self.emit(exchange_id, status(sw::WRONG_DATA))),
        };

        self.pending = Some(Pending {
            exchange_id,
            wire: Wire::LedgerApdu,
            path: path.clone(),
            confirm: apdu.p1 == P1_CONFIRM,
            with_chain_code: apdu.p2 == P2_CHAIN_CODE,
            public_key: Vec::new(),
            address: String::new(),
            chain_code: None,
            expected_address: None,
            ur_chain_id: None,
            ur_data_type: None,
            sign: None,
            declared: 0,
        });
        self.stage = Stage::AwaitKey;
        Ok(Effect::NeedPublicKey {
            service_id: 1,
            request: PublicKeyRequest {
                derivation_scheme: DerivationScheme::Bip32Secp256k1,
                curve: Curve::Secp256k1,
                path,
                output: KeyOutput::UncompressedSecp256k1,
                include_chain_code: apdu.p2 == P2_CHAIN_CODE,
            },
        })
    }

    fn handle_local(
        &mut self,
        request_id: u64,
        command: chain_app_api::LocalCommand,
    ) -> Result<Effect, AppError> {
        match command {
            chain_app_api::LocalCommand::DeriveAccount {
                account_profile_index: 0,
                address_index,
            } if address_index <= 1000 => {
                self.local = Some(request_id);
                self.stage = Stage::AwaitKey;
                Ok(Effect::NeedPublicKey {
                    service_id: 9,
                    request: PublicKeyRequest {
                        derivation_scheme: DerivationScheme::Bip32Secp256k1,
                        curve: Curve::Secp256k1,
                        path: account_path(address_index),
                        output: KeyOutput::UncompressedSecp256k1,
                        include_chain_code: false,
                    },
                })
            }
            _ => Ok(Effect::LocalReply {
                request_id,
                payload: Vec::new(),
            }),
        }
    }

    fn handle_service_result(
        &mut self,
        result: ServiceResult,
        crypto: &dyn HostCrypto,
    ) -> Result<Effect, AppError> {
        // 本机账户派生：结果直接回给 UI，不涉及 APDU。
        if let Some(request_id) = self.local.take() {
            self.stage = Stage::Idle;
            let payload = match result {
                ServiceResult::PublicKey(key) => {
                    match address_from_uncompressed(&key.bytes, crypto) {
                        Some(address) => format!(
                            "{{\"address\":\"0x{}\",\"public_key\":\"{}\"}}",
                            checksum_address(&address, crypto),
                            hex_lower(&key.bytes)
                        )
                        .into_bytes(),
                        None => Vec::new(),
                    }
                }
                _ => Vec::new(),
            };
            return Ok(Effect::LocalReply {
                request_id,
                payload,
            });
        }
        let key = match result {
            ServiceResult::PublicKey(key) => key,
            ServiceResult::Failed(err) => {
                let pending = self.pending.take();
                self.stage = Stage::Idle;
                if pending.as_ref().is_some_and(|p| p.wire == Wire::Ur) {
                    return Err(AppError::BadRequest(err.to_string()));
                }
                let exchange_id = pending.map(|p| p.exchange_id).unwrap_or(1);
                return Ok(self.emit(exchange_id, status(sw::UNKNOWN)));
            }
            ServiceResult::Storage(_) | ServiceResult::SharedSecret(_) => {
                return Err(AppError::InvalidEvent("unexpected storage result".into()))
            }
        };
        let address = match address_from_uncompressed(&key.bytes, crypto) {
            Some(address) => address,
            None => {
                let pending = self.pending.take();
                self.stage = Stage::Idle;
                if pending.as_ref().is_some_and(|p| p.wire == Wire::Ur) {
                    return Err(AppError::BadRequest("invalid public key".into()));
                }
                let exchange_id = pending.map(|p| p.exchange_id).unwrap_or(1);
                return Ok(self.emit(exchange_id, status(sw::UNKNOWN)));
            }
        };
        let address_text = checksum_address(&address, crypto);

        let (exchange_id, wire, path, confirm, with_chain_code, expected_address, ur_chain_id, sign) = {
            let pending = self
                .pending
                .as_mut()
                .ok_or_else(|| AppError::InvalidEvent("no pending request".into()))?;
            pending.public_key = key.bytes.clone();
            pending.address = address_text.clone();
            pending.chain_code = key.chain_code.clone();
            (
                pending.exchange_id,
                pending.wire,
                pending.path.clone(),
                pending.confirm,
                pending.with_chain_code,
                pending.expected_address,
                pending.ur_chain_id,
                pending.sign.clone(),
            )
        };

        // I15.1：请求带地址时必须与本机派生地址一致，不一致直接拒绝，绝不进入审阅或签名。
        if let Some(expected) = expected_address {
            if expected != address {
                self.pending = None;
                self.stage = Stage::Idle;
                return Err(AppError::BadRequest(
                    "request address does not match the derived account".into(),
                ));
            }
        }

        // 签名类请求：地址只用于展示，随后进入审阅。
        if let Some(sign) = sign {
            let request = match sign {
                SignKind::Personal { message } => {
                    personal_review(&address_text, &path, &message, wire, crypto)
                }
                SignKind::Transaction { bytes, typed } => {
                    match transaction_review(
                        &address_text,
                        &path,
                        &bytes,
                        typed,
                        ur_chain_id,
                        crypto,
                    ) {
                        Some(request) => request,
                        None => {
                            self.pending = None;
                            self.stage = Stage::Idle;
                            if wire == Wire::Ur {
                                return Err(AppError::BadRequest(
                                    "invalid transaction payload".into(),
                                ));
                            }
                            return Ok(self.emit(exchange_id, status(sw::WRONG_DATA)));
                        }
                    }
                }
                SignKind::Eip712 {
                    domain_hash,
                    struct_hash,
                } => eip712_review(&address_text, &path, &domain_hash, &struct_hash, crypto),
                SignKind::Eip712V1(data) => {
                    match eip712_v1_review(&address_text, &path, &data, crypto) {
                        Some(request) => request,
                        None => {
                            self.pending = None;
                            self.stage = Stage::Idle;
                            return Ok(self.emit(exchange_id, status(sw::WRONG_DATA)));
                        }
                    }
                }
            };
            self.stage = Stage::AwaitReview;
            return Ok(Effect::NeedReview {
                service_id: 3,
                request: Box::new(request),
            });
        }

        if !confirm {
            let payload = public_key_response(
                &key.bytes,
                &address_text,
                if with_chain_code {
                    key.chain_code.as_deref()
                } else {
                    None
                },
            );
            self.pending = None;
            self.stage = Stage::Idle;
            return Ok(self.emit(exchange_id, payload));
        }

        self.stage = Stage::AwaitReview;
        Ok(Effect::NeedReview {
            service_id: 2,
            request: Box::new(ReviewRequest {
                document: ReviewDocument {
                    operation: OperationKind::AddressConfirmation,
                    network: NetworkId {
                        name: "Ethereum".into(),
                        chain_id: Some(1),
                    },
                    account: Some(address_text.clone()),
                    sections: vec![ReviewSection {
                        title_key: "review.section.address".into(),
                        fields: vec![Field {
                            label_key: "review.field.address".into(),
                            value: FieldValue::Address {
                                value: address_text,
                                network: "Ethereum".into(),
                                role: "account".into(),
                            },
                        }],
                    }],
                    risks: vec![],
                    parse_status: ParseStatus::Complete,
                },
                action: ReviewAction::DisplayAddress {
                    derivation_scheme: DerivationScheme::Bip32Secp256k1,
                    curve: Curve::Secp256k1,
                    path,
                },
            }),
        })
    }

    fn handle_review(&mut self, outcome: ReviewOutcome) -> Result<Effect, AppError> {
        let pending = self
            .pending
            .take()
            .ok_or_else(|| AppError::InvalidEvent("no pending review".into()))?;
        self.stage = Stage::Idle;
        if pending.wire == Wire::Ur {
            let payload = match outcome {
                ReviewOutcome::Approved { signatures } => match signatures.first() {
                    Some(signature) if signature.bytes.len() == 64 => {
                        match signature.recovery_id {
                            Some(recovery) => {
                                let v = ur_signature_v(
                                    pending.ur_data_type,
                                    &pending.sign,
                                    pending.ur_chain_id,
                                    recovery,
                                );
                                // Keystone `eth-signature` 布局：r(32) || s(32) || v(1)。
                                let mut out = Vec::with_capacity(65);
                                out.extend_from_slice(&signature.bytes);
                                out.push(v);
                                out
                            }
                            None => Vec::new(),
                        }
                    }
                    _ => Vec::new(),
                },
                ReviewOutcome::Rejected | ReviewOutcome::TimedOut | ReviewOutcome::Failed(_) => {
                    Vec::new()
                }
            };
            return Ok(self.emit_wire(Wire::Ur, pending.exchange_id, payload));
        }
        let payload = match &pending.sign {
            Some(kind) => {
                // typed tx（EIP-2930/1559）的 v 是 0/1；legacy 与消息、EIP-712 用 27/28。
                let v_base: u8 = match kind {
                    SignKind::Transaction { typed: true, .. } => 0,
                    _ => 27,
                };
                match outcome {
                    ReviewOutcome::Approved { signatures } => match signatures.first() {
                        Some(signature) if signature.bytes.len() == 64 => {
                            match signature.recovery_id {
                                Some(recovery) => {
                                    let mut out = Vec::with_capacity(67);
                                    out.push(v_base + recovery);
                                    out.extend_from_slice(&signature.bytes);
                                    out.extend_from_slice(&status(sw::OK));
                                    out
                                }
                                None => status(sw::UNKNOWN),
                            }
                        }
                        _ => status(sw::UNKNOWN),
                    },
                    ReviewOutcome::Rejected => status(sw::DENIED),
                    ReviewOutcome::TimedOut => status(sw::TIMED_OUT),
                    ReviewOutcome::Failed(_) => status(sw::UNKNOWN),
                }
            }
            None => match outcome {
                ReviewOutcome::Approved { .. } => public_key_response(
                    &pending.public_key,
                    &pending.address,
                    if pending.with_chain_code {
                        pending.chain_code.as_deref()
                    } else {
                        None
                    },
                ),
                ReviewOutcome::Rejected => status(sw::DENIED),
                ReviewOutcome::TimedOut => status(sw::TIMED_OUT),
                ReviewOutcome::Failed(_) => status(sw::UNKNOWN),
            },
        };
        Ok(self.emit(pending.exchange_id, payload))
    }

    /// `E0 08 SIGN_PERSONAL_MESSAGE`。
    ///
    /// 首块布局 `[path][length u32 BE][chunk]`，续块只有 chunk；`P2` 必须为
    /// 0x00。收集中每帧回 9000（`Collecting`），凑满声明长度后进入签名审阅。
    fn handle_personal(
        &mut self,
        exchange_id: ExchangeId,
        apdu: &Apdu,
    ) -> Result<Effect, AppError> {
        if apdu.p2 != P2_PERSONAL {
            return Ok(self.emit(exchange_id, status(sw::WRONG_P1_P2)));
        }
        match apdu.p1 {
            P1_FIRST_BLOCK => {
                let (path, rest) = match split_path(&apdu.data) {
                    Some(split) => split,
                    None => return Ok(self.emit(exchange_id, status(sw::WRONG_DATA))),
                };
                if rest.len() < 4 {
                    return Ok(self.emit(exchange_id, status(sw::WRONG_DATA)));
                }
                let declared = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
                let chunk = &rest[4..];
                if declared == 0 || declared > MAX_PERSONAL_MESSAGE || chunk.len() > declared {
                    return Ok(self.emit(exchange_id, status(sw::WRONG_DATA)));
                }
                let buffer = chunk.to_vec();
                if buffer.len() < declared {
                    self.pending = Some(Pending {
                        exchange_id,
                        wire: Wire::LedgerApdu,
                        path,
                        confirm: false,
                        with_chain_code: false,
                        public_key: Vec::new(),
                        address: String::new(),
                        chain_code: None,
                        expected_address: None,
                        ur_chain_id: None,
                        ur_data_type: None,
                        sign: Some(SignKind::Personal { message: buffer }),
                        declared,
                    });
                    self.stage = Stage::CollectingPersonal;
                    return Ok(self.emit_state(
                        exchange_id,
                        status(sw::OK),
                        OperationState::Collecting,
                    ));
                }
                self.begin_personal_review(exchange_id, path, buffer)
            }
            P1_MORE_BLOCK => {
                if !matches!(self.stage, Stage::CollectingPersonal) {
                    return Ok(self.emit(exchange_id, status(sw::WRONG_DATA)));
                }
                let (path, complete, message, declared) = {
                    let pending = self.pending.as_mut().ok_or_else(|| {
                        AppError::InvalidEvent("collecting without buffer".into())
                    })?;
                    let buffer = match pending.sign.as_mut() {
                        Some(SignKind::Personal { message }) => message,
                        _ => {
                            return Err(AppError::InvalidEvent("collecting without buffer".into()))
                        }
                    };
                    if buffer.len() + apdu.data.len() > pending.declared {
                        return Ok(self.emit(exchange_id, status(sw::WRONG_DATA)));
                    }
                    buffer.extend_from_slice(&apdu.data);
                    pending.exchange_id = exchange_id;
                    (
                        pending.path.clone(),
                        buffer.len() == pending.declared,
                        buffer.clone(),
                        pending.declared,
                    )
                };
                if !complete {
                    debug_assert!(message.len() < declared);
                    return Ok(self.emit_state(
                        exchange_id,
                        status(sw::OK),
                        OperationState::Collecting,
                    ));
                }
                self.begin_personal_review(exchange_id, path, message)
            }
            _ => Ok(self.emit(exchange_id, status(sw::WRONG_P1_P2))),
        }
    }

    fn begin_personal_review(
        &mut self,
        exchange_id: ExchangeId,
        path: Vec<u32>,
        message: Vec<u8>,
    ) -> Result<Effect, AppError> {
        self.pending = Some(Pending {
            exchange_id,
            wire: Wire::LedgerApdu,
            path: path.clone(),
            confirm: false,
            with_chain_code: false,
            public_key: Vec::new(),
            address: String::new(),
            chain_code: None,
            expected_address: None,
            ur_chain_id: None,
            ur_data_type: None,
            sign: Some(SignKind::Personal { message }),
            declared: 0,
        });
        self.stage = Stage::AwaitKey;
        Ok(Effect::NeedPublicKey {
            service_id: 3,
            request: PublicKeyRequest {
                derivation_scheme: DerivationScheme::Bip32Secp256k1,
                curve: Curve::Secp256k1,
                path,
                output: KeyOutput::UncompressedSecp256k1,
                include_chain_code: false,
            },
        })
    }

    /// `E0 04 SIGN_ETH_TRANSACTION`（legacy / EIP-2930 / EIP-1559）。
    ///
    /// 首块 `[path][rlp...]`，续块只有 RLP 字节；完整性由 RLP 头算出的总长
    /// 判断，而不是客户端声明。`P2=0x01` 只接收不签名，`P2=0x02` 是开始握手。
    fn handle_transaction(
        &mut self,
        exchange_id: ExchangeId,
        apdu: &Apdu,
    ) -> Result<Effect, AppError> {
        if apdu.p1 != P1_FIRST_BLOCK && apdu.p1 != P1_MORE_BLOCK {
            return Ok(self.emit(exchange_id, status(sw::WRONG_P1_P2)));
        }
        if apdu.p2 != P2_PROCESS && apdu.p2 != P2_STORE_ONLY && apdu.p2 != P2_START_FLOW {
            return Ok(self.emit(exchange_id, status(sw::WRONG_P1_P2)));
        }
        if apdu.p2 == P2_START_FLOW {
            self.tx = None;
            self.stage = Stage::Idle;
            return Ok(self.emit(exchange_id, status(sw::OK)));
        }
        let store_only = apdu.p2 == P2_STORE_ONLY;

        if apdu.p1 == P1_FIRST_BLOCK {
            let (path, rest) = match split_path(&apdu.data) {
                Some(split) => split,
                None => {
                    self.tx = None;
                    self.stage = Stage::Idle;
                    return Ok(self.emit(exchange_id, status(sw::WRONG_DATA)));
                }
            };
            if rest.is_empty() || rest.len() > MAX_TX_BYTES {
                self.tx = None;
                self.stage = Stage::Idle;
                return Ok(self.emit(exchange_id, status(sw::WRONG_DATA)));
            }
            self.tx = Some(TxBuffer {
                exchange_id,
                path,
                bytes: rest.to_vec(),
                store_only,
            });
            self.stage = Stage::CollectingTx;
            return self.advance_tx(exchange_id);
        }

        if !matches!(self.stage, Stage::CollectingTx) || apdu.data.is_empty() {
            return Ok(self.emit(exchange_id, status(sw::WRONG_DATA)));
        }
        {
            let tx = match self.tx.as_mut() {
                Some(tx) => tx,
                None => return Ok(self.emit(exchange_id, status(sw::WRONG_DATA))),
            };
            if tx.bytes.len() + apdu.data.len() > MAX_TX_BYTES {
                self.tx = None;
                self.stage = Stage::Idle;
                return Ok(self.emit(exchange_id, status(sw::WRONG_DATA)));
            }
            tx.bytes.extend_from_slice(&apdu.data);
            tx.exchange_id = exchange_id;
        }
        self.advance_tx(exchange_id)
    }

    fn advance_tx(&mut self, exchange_id: ExchangeId) -> Result<Effect, AppError> {
        let complete = match self.tx.as_ref() {
            Some(tx) => tx_total_len(&tx.bytes).is_some_and(|total| tx.bytes.len() >= total),
            None => false,
        };
        if !complete {
            return Ok(self.emit_state(exchange_id, status(sw::OK), OperationState::Collecting));
        }

        let tx = match self.tx.take() {
            Some(tx) => tx,
            None => return Ok(self.emit(exchange_id, status(sw::UNKNOWN))),
        };
        if tx.store_only {
            self.stage = Stage::Idle;
            return Ok(self.emit(exchange_id, status(sw::OK)));
        }

        let typed = tx.bytes[0] <= 0x7f;
        self.pending = Some(Pending {
            exchange_id,
            wire: Wire::LedgerApdu,
            path: tx.path.clone(),
            confirm: false,
            with_chain_code: false,
            public_key: Vec::new(),
            address: String::new(),
            chain_code: None,
            expected_address: None,
            ur_chain_id: None,
            ur_data_type: None,
            sign: Some(SignKind::Transaction {
                bytes: tx.bytes,
                typed,
            }),
            declared: 0,
        });
        self.stage = Stage::AwaitKey;
        Ok(Effect::NeedPublicKey {
            service_id: 4,
            request: PublicKeyRequest {
                derivation_scheme: DerivationScheme::Bip32Secp256k1,
                curve: Curve::Secp256k1,
                path: tx.path,
                output: KeyOutput::UncompressedSecp256k1,
                include_chain_code: false,
            },
        })
    }

    /// `E0 1A` / `E0 1C` / `E0 1E`：EIP-712 V1 结构定义、实参流式传输与可选过滤。
    fn handle_eip712_stream(
        &mut self,
        exchange_id: ExchangeId,
        apdu: &Apdu,
    ) -> Result<Effect, AppError> {
        let result = match apdu.ins {
            INS_EIP712_STRUCT_DEF => {
                let session = self.eip712.get_or_insert_with(Eip712Session::new);
                session.handle_struct_def(apdu)
            }
            INS_EIP712_STRUCT_IMPL => match self.eip712.as_mut() {
                Some(session) => session.handle_struct_impl(apdu),
                None => Err(sw::WRONG_DATA),
            },
            INS_EIP712_FILTERING => match self.eip712.as_ref() {
                Some(session) => session.handle_filtering(apdu),
                None => Err(sw::WRONG_DATA),
            },
            _ => Err(sw::UNKNOWN_INS),
        };
        match result {
            Ok(()) => {
                self.stage = Stage::CollectingEip712;
                Ok(self.emit_state(exchange_id, status(sw::OK), OperationState::Collecting))
            }
            Err(code) => {
                self.eip712 = None;
                self.stage = Stage::Idle;
                Ok(self.emit(exchange_id, status(code)))
            }
        }
    }

    /// `E0 0C SIGN_EIP_712_MESSAGE`：支持 V0 单步（`P2=0x00`）与 V1 流式（`P2=0x01`）。
    fn handle_eip712(&mut self, exchange_id: ExchangeId, apdu: &Apdu) -> Result<Effect, AppError> {
        if apdu.p1 != P1_FIRST_BLOCK {
            self.eip712 = None;
            self.stage = Stage::Idle;
            return Ok(self.emit(exchange_id, status(sw::WRONG_P1_P2)));
        }
        match apdu.p2 {
            P2_EIP712_V0 => {
                if matches!(self.stage, Stage::CollectingEip712) {
                    self.eip712 = None;
                    self.stage = Stage::Idle;
                    return Ok(self.emit(exchange_id, status(sw::WRONG_DATA)));
                }
                let (path, rest) = match split_path(&apdu.data) {
                    Some(split) => split,
                    None => return Ok(self.emit(exchange_id, status(sw::WRONG_DATA))),
                };
                if rest.len() != 64 {
                    return Ok(self.emit(exchange_id, status(sw::WRONG_DATA)));
                }
                let mut domain_hash = [0u8; 32];
                let mut struct_hash = [0u8; 32];
                domain_hash.copy_from_slice(&rest[..32]);
                struct_hash.copy_from_slice(&rest[32..]);

                self.pending = Some(Pending {
                    exchange_id,
                    wire: Wire::LedgerApdu,
                    path: path.clone(),
                    confirm: false,
                    with_chain_code: false,
                    public_key: Vec::new(),
                    address: String::new(),
                    chain_code: None,
                    expected_address: None,
                    ur_chain_id: None,
                    ur_data_type: None,
                    sign: Some(SignKind::Eip712 {
                        domain_hash,
                        struct_hash,
                    }),
                    declared: 0,
                });
                self.stage = Stage::AwaitKey;
                Ok(Effect::NeedPublicKey {
                    service_id: 5,
                    request: PublicKeyRequest {
                        derivation_scheme: DerivationScheme::Bip32Secp256k1,
                        curve: Curve::Secp256k1,
                        path,
                        output: KeyOutput::UncompressedSecp256k1,
                        include_chain_code: false,
                    },
                })
            }
            P2_EIP712_V1 => {
                let session = match self.eip712.take() {
                    Some(session) => session,
                    None => {
                        self.stage = Stage::Idle;
                        return Ok(self.emit(exchange_id, status(sw::WRONG_DATA)));
                    }
                };
                let (path, rest) = match split_path(&apdu.data) {
                    Some(split) if split.1.is_empty() => split,
                    _ => {
                        self.stage = Stage::Idle;
                        return Ok(self.emit(exchange_id, status(sw::WRONG_DATA)));
                    }
                };
                let _ = rest;
                let data = match session.finish() {
                    Ok(data) => data,
                    Err(code) => {
                        self.stage = Stage::Idle;
                        return Ok(self.emit(exchange_id, status(code)));
                    }
                };
                self.pending = Some(Pending {
                    exchange_id,
                    wire: Wire::LedgerApdu,
                    path: path.clone(),
                    confirm: false,
                    with_chain_code: false,
                    public_key: Vec::new(),
                    address: String::new(),
                    chain_code: None,
                    expected_address: None,
                    ur_chain_id: None,
                    ur_data_type: None,
                    sign: Some(SignKind::Eip712V1(data)),
                    declared: 0,
                });
                self.stage = Stage::AwaitKey;
                Ok(Effect::NeedPublicKey {
                    service_id: 5,
                    request: PublicKeyRequest {
                        derivation_scheme: DerivationScheme::Bip32Secp256k1,
                        curve: Curve::Secp256k1,
                        path,
                        output: KeyOutput::UncompressedSecp256k1,
                        include_chain_code: false,
                    },
                })
            }
            _ => {
                self.eip712 = None;
                self.stage = Stage::Idle;
                Ok(self.emit(exchange_id, status(sw::WRONG_P1_P2)))
            }
        }
    }
}

/// 一个 RLP item 的总字节数；typed tx 要把首字节 type 算回去。
///
/// 还没收全时返回 `None`（RLP 头本身不完整），调用方据此继续收集。
fn tx_total_len(bytes: &[u8]) -> Option<usize> {
    if bytes.is_empty() {
        return None;
    }
    let (body, typed) = if bytes[0] <= 0x7f {
        (&bytes[1..], true)
    } else {
        (bytes, false)
    };
    if body.is_empty() {
        return None;
    }
    let total = rlp::Rlp::new(body).payload_info().ok()?.total();
    Some(if typed { total + 1 } else { total })
}

/// 审阅展示需要的交易字段。解析失败即视为坏数据，绝不盲签。
struct ParsedTx {
    to: String,
    value: String,
    gas: String,
    gas_price: String,
    nonce: String,
    data: Vec<u8>,
    chain_id: Option<u64>,
    /// EIP-4844 (0x03) / EIP-7702 (0x04) 等含未展开扩展字段的交易类型。
    has_unparsed_extension: bool,
}

fn parse_tx(bytes: &[u8], typed: bool) -> Option<ParsedTx> {
    let (tx_type, body) = if typed {
        (*bytes.first()?, &bytes[1..])
    } else {
        (0u8, bytes)
    };
    let rlp = rlp::Rlp::new(body);
    let count = rlp.item_count().ok()?;
    // Legacy:   [nonce(0), gasPrice(1), gasLimit(2), to(3), value(4), data(5), (chainId(6), 0, 0)]
    // EIP-2930: [chainId(0), nonce(1), gasPrice(2), gasLimit(3), to(4), value(5), data(6), accessList(7)]
    // EIP-1559: [chainId(0), nonce(1), maxPriorityFee(2), maxFee(3), gasLimit(4), to(5), value(6), data(7), accessList(8)]
    // EIP-4844: [chainId(0), nonce(1), maxPriorityFee(2), maxFee(3), gasLimit(4), to(5), value(6), data(7), accessList(8), maxFeeBlob(9), blobHashes(10)]
    // EIP-7702: [chainId(0), nonce(1), maxPriorityFee(2), maxFee(3), gasLimit(4), to(5), value(6), data(7), accessList(8), authorizationList(9)]
    let (nonce_idx, price_idx, gas_idx, to_idx, value_idx, data_idx, has_unparsed_extension) =
        if !typed {
            (0, 1, 2, 3, 4, 5, false)
        } else {
            match tx_type {
                0x01 => (1, 2, 3, 4, 5, 6, false),
                0x02 => (1, 3, 4, 5, 6, 7, false),
                0x03 | 0x04 => (1, 3, 4, 5, 6, 7, true),
                _ => return None,
            }
        };
    if count <= data_idx {
        return None;
    }
    let nonce = rlp_val_uint(&rlp.at(nonce_idx).ok()?);
    let gas_price = rlp_val_uint(&rlp.at(price_idx).ok()?);
    let gas = rlp_val_uint(&rlp.at(gas_idx).ok()?);
    let to = rlp_addr(&rlp.at(to_idx).ok()?);
    let value = rlp_val_uint(&rlp.at(value_idx).ok()?);
    let data = rlp
        .at(data_idx)
        .ok()
        .and_then(|item| item.data().ok())
        .unwrap_or(&[])
        .to_vec();
    let chain_id = if typed {
        rlp_val_uint(&rlp.at(0).ok()?).parse::<u64>().ok()
    } else if count > 6 {
        rlp_val_uint(&rlp.at(6).ok()?).parse::<u64>().ok()
    } else {
        None
    };
    Some(ParsedTx {
        to,
        value,
        gas,
        gas_price,
        nonce,
        data,
        chain_id,
        has_unparsed_extension,
    })
}

struct SafeDeployment {
    predicted_address: [u8; 20],
    factory: [u8; 20],
    singleton: [u8; 20],
    owners: Vec<[u8; 20]>,
    threshold: usize,
    fallback_handler: [u8; 20],
    salt_nonce: Vec<u8>,
    network: &'static str,
    native_symbol: &'static str,
}

enum SafeDeployParse {
    NotSafe,
    Invalid,
    Valid(SafeDeployment),
}

pub(crate) fn checksum_hex(address: &[u8; 20], crypto: &dyn HostCrypto) -> String {
    format!("0x{}", checksum_address(address, crypto))
}

pub(crate) fn is_zero_address(address: &[u8; 20]) -> bool {
    address.iter().all(|byte| *byte == 0)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_hex_fixed(value: &str, len: usize) -> Option<Vec<u8>> {
    let hex = value.strip_prefix("0x").unwrap_or(value);
    if hex.len() != len.checked_mul(2)? {
        return None;
    }
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(len);
    for chunk in bytes.chunks_exact(2) {
        out.push((hex_nibble(chunk[0])? << 4) | hex_nibble(chunk[1])?);
    }
    Some(out)
}

fn parse_hex_address(value: &str) -> Option<[u8; 20]> {
    let bytes = parse_hex_fixed(value, 20)?;
    let mut out = [0u8; 20];
    out.copy_from_slice(&bytes);
    Some(out)
}

fn abi_word(data: &[u8], index: usize) -> Option<&[u8]> {
    let start = index.checked_mul(32)?;
    let end = start.checked_add(32)?;
    data.get(start..end)
}

fn abi_address(word: &[u8]) -> Option<[u8; 20]> {
    if word.len() != 32 || word[..12].iter().any(|byte| *byte != 0) {
        return None;
    }
    let mut out = [0u8; 20];
    out.copy_from_slice(&word[12..]);
    Some(out)
}

fn abi_usize(word: &[u8]) -> Option<usize> {
    bytes_to_decimal(word).parse().ok()
}

fn abi_bytes_at(data: &[u8], offset: usize) -> Option<Vec<u8>> {
    let head_end = offset.checked_add(32)?;
    let length = abi_usize(data.get(offset..head_end)?)?;
    let start = head_end;
    let end = start.checked_add(length)?;
    data.get(start..end).map(|slice| slice.to_vec())
}

fn abi_address_array(data: &[u8], offset: usize) -> Option<Vec<[u8; 20]>> {
    let head_end = offset.checked_add(32)?;
    let count = abi_usize(data.get(offset..head_end)?)?;
    let start = head_end;
    let end = start.checked_add(count.checked_mul(32)?)?;
    let mut owners = Vec::with_capacity(count);
    for chunk in data.get(start..end)?.chunks_exact(32) {
        owners.push(abi_address(chunk)?);
    }
    Some(owners)
}

/// 合约调用解码结果：通用字段之外追加的字段与风险项。
pub(crate) struct ContractCall {
    pub(crate) fields: Vec<Field>,
    pub(crate) risks: Vec<Risk>,
}

fn call_field_key(prefix: &str, suffix: &str) -> String {
    format!("review.field.{prefix}{suffix}")
}

fn method_field(prefix: &str, method: &str) -> Field {
    Field {
        label_key: call_field_key(prefix, "method"),
        value: FieldValue::Text {
            value: method.into(),
        },
    }
}

fn text_field(label_key: String, value: String) -> Field {
    Field {
        label_key,
        value: FieldValue::Text { value },
    }
}

fn address_field(
    label_key: String,
    role: &str,
    word: &[u8],
    crypto: &dyn HostCrypto,
) -> Option<Field> {
    let addr = abi_address(word)?;
    Some(Field {
        label_key,
        value: FieldValue::Address {
            value: checksum_hex(&addr, crypto),
            network: "Ethereum".into(),
            role: role.into(),
        },
    })
}

fn is_max_uint256(word: &[u8]) -> bool {
    word.len() == 32 && word.iter().all(|byte| *byte == 0xff)
}

fn unlimited_approval_risk(method: &str) -> Risk {
    Risk {
        code: RISK_UNLIMITED_APPROVAL.into(),
        severity: RiskLevel::Warning,
        parameters: vec![("method".into(), method.into())],
        source: RiskSource::Module,
    }
}

pub(crate) fn unknown_selector_risk() -> Risk {
    Risk {
        code: RISK_UNKNOWN_SELECTOR.into(),
        severity: RiskLevel::Warning,
        parameters: Vec::new(),
        source: RiskSource::Module,
    }
}

/// ERC-20 转账/授权族。`prefix` 为空是外层调用；Safe execTransaction 的
/// 内层调用用 "inner_"，避免与外层字段同名。金额是原始 uint256 十进制
/// ——设备没有 token 元数据，不猜 decimals。
fn decode_token_call(
    method: &'static str,
    args: &[u8],
    prefix: &str,
    crypto: &dyn HostCrypto,
) -> Option<ContractCall> {
    let mut fields = vec![method_field(prefix, method)];
    let mut risks = Vec::new();
    match method {
        "transfer" => {
            fields.push(address_field(
                call_field_key(prefix, "token_recipient"),
                "recipient",
                abi_word(args, 0)?,
                crypto,
            )?);
            let amount = abi_word(args, 1)?;
            if is_max_uint256(amount) {
                risks.push(unlimited_approval_risk(method));
            }
            fields.push(text_field(
                call_field_key(prefix, "token_amount"),
                bytes_to_decimal(amount),
            ));
        }
        "transferFrom" => {
            fields.push(address_field(
                call_field_key(prefix, "owner_from"),
                "sender",
                abi_word(args, 0)?,
                crypto,
            )?);
            fields.push(address_field(
                call_field_key(prefix, "token_recipient"),
                "recipient",
                abi_word(args, 1)?,
                crypto,
            )?);
            fields.push(text_field(
                call_field_key(prefix, "token_amount"),
                bytes_to_decimal(abi_word(args, 2)?),
            ));
        }
        "approve" | "increaseAllowance" | "decreaseAllowance" => {
            fields.push(address_field(
                call_field_key(prefix, "spender"),
                "spender",
                abi_word(args, 0)?,
                crypto,
            )?);
            let amount = abi_word(args, 1)?;
            if method != "decreaseAllowance" && is_max_uint256(amount) {
                risks.push(unlimited_approval_risk(method));
            }
            fields.push(text_field(
                call_field_key(prefix, "token_amount"),
                bytes_to_decimal(amount),
            ));
        }
        _ => return None,
    }
    Some(ContractCall { fields, risks })
}

/// EIP-2612 `permit(owner, spender, value, deadline, v, r, s)`：只展示
/// owner / spender / value / deadline，签名参数不上屏。
fn decode_permit(args: &[u8], crypto: &dyn HostCrypto) -> Option<ContractCall> {
    let mut fields = vec![method_field("", "permit")];
    let mut risks = Vec::new();
    fields.push(address_field(
        call_field_key("", "owner_from"),
        "owner",
        abi_word(args, 0)?,
        crypto,
    )?);
    fields.push(address_field(
        call_field_key("", "spender"),
        "spender",
        abi_word(args, 1)?,
        crypto,
    )?);
    let value = abi_word(args, 2)?;
    if is_max_uint256(value) {
        risks.push(unlimited_approval_risk("permit"));
    }
    fields.push(text_field(
        call_field_key("", "token_amount"),
        bytes_to_decimal(value),
    ));
    fields.push(text_field(
        call_field_key("", "deadline"),
        bytes_to_decimal(abi_word(args, 3)?),
    ));
    Some(ContractCall { fields, risks })
}

/// WETH 风格的 `deposit()` / `withdraw(uint256)`。
fn decode_wrap_call(selector: [u8; 4], args: &[u8]) -> Option<ContractCall> {
    let (method, amount) = match selector {
        SELECTOR_WETH_DEPOSIT => ("deposit", None),
        SELECTOR_WETH_WITHDRAW => ("withdraw", Some(abi_word(args, 0)?)),
        _ => return None,
    };
    let mut fields = vec![method_field("", method)];
    if let Some(word) = amount {
        fields.push(text_field(
            call_field_key("", "token_amount"),
            bytes_to_decimal(word),
        ));
    }
    Some(ContractCall {
        fields,
        risks: Vec::new(),
    })
}

/// Safe `execTransaction(to, value, data, operation, …)`：外层只解释
/// to / value / operation；内层 data 命中 ERC-20 族时补 inner_* 字段。
/// delegatecall 直接给 Critical——目标合约能以本钱包身份行动。
fn decode_exec_transaction(args: &[u8], crypto: &dyn HostCrypto) -> Option<ContractCall> {
    let mut fields = vec![method_field("", "execTransaction")];
    let mut risks = Vec::new();
    fields.push(address_field(
        call_field_key("", "safe_to"),
        "target",
        abi_word(args, 0)?,
        crypto,
    )?);
    fields.push(text_field(
        call_field_key("", "safe_value"),
        bytes_to_decimal(abi_word(args, 1)?),
    ));
    let operation = abi_word(args, 3)?.last().copied().unwrap_or(0);
    fields.push(text_field(
        call_field_key("", "safe_operation"),
        match operation {
            0 => "Call".into(),
            1 => "DelegateCall".into(),
            other => format!("Unknown ({other})"),
        },
    ));
    if operation == 1 {
        risks.push(Risk {
            code: RISK_DELEGATECALL.into(),
            severity: RiskLevel::Critical,
            parameters: vec![("operation".into(), "DelegateCall".into())],
            source: RiskSource::Module,
        });
    }
    let data_offset = abi_usize(abi_word(args, 2)?)?;
    let inner = abi_bytes_at(args, data_offset)?;
    if let Some(inner_call) = decode_erc20_family(&inner, "inner_", crypto) {
        fields.extend(inner_call.fields);
    }
    Some(ContractCall { fields, risks })
}

fn decode_erc20_family(data: &[u8], prefix: &str, crypto: &dyn HostCrypto) -> Option<ContractCall> {
    if data.len() < 4 {
        return None;
    }
    let selector = [data[0], data[1], data[2], data[3]];
    let args = &data[4..];
    match selector {
        SELECTOR_ERC20_TRANSFER => decode_token_call("transfer", args, prefix, crypto),
        SELECTOR_ERC20_TRANSFER_FROM => decode_token_call("transferFrom", args, prefix, crypto),
        SELECTOR_ERC20_APPROVE => decode_token_call("approve", args, prefix, crypto),
        SELECTOR_ERC20_INCREASE_ALLOWANCE => {
            decode_token_call("increaseAllowance", args, prefix, crypto)
        }
        SELECTOR_ERC20_DECREASE_ALLOWANCE => {
            decode_token_call("decreaseAllowance", args, prefix, crypto)
        }
        _ => None,
    }
}

/// 顶层入口：识别已知合约调用；未命中的返回 None，调用方保留原始
/// data 视图并把 parse_status 降为 Partial。
pub(crate) fn decode_contract_call(data: &[u8], crypto: &dyn HostCrypto) -> Option<ContractCall> {
    if data.len() < 4 {
        return None;
    }
    let selector = [data[0], data[1], data[2], data[3]];
    let args = &data[4..];
    if let Some(call) = decode_erc20_family(data, "", crypto) {
        return Some(call);
    }
    match selector {
        SELECTOR_EIP2612_PERMIT => decode_permit(args, crypto),
        SELECTOR_WETH_DEPOSIT | SELECTOR_WETH_WITHDRAW => decode_wrap_call(selector, args),
        SELECTOR_SAFE_EXEC_TRANSACTION => decode_exec_transaction(args, crypto),
        _ => None,
    }
}

pub(crate) fn safe_chain_profile(chain_id: u64) -> Option<(&'static str, &'static str, &'static str)> {
    match chain_id {
        1 => Some(("Ethereum", "ETH", SAFE_V150_SINGLETON_HEX)),
        8453 => Some(("Base", "ETH", SAFE_V150_SAFE_L2_HEX)),
        42161 => Some(("Arbitrum One", "ETH", SAFE_V150_SAFE_L2_HEX)),
        56 => Some(("BNB Chain", "BNB", SAFE_V150_SAFE_L2_HEX)),
        _ => None,
    }
}

/// 只识别「canonical v1.5.0 factory + createProxyWithNonce」。
/// 目标地址是 factory 但结构不合法时返回 Invalid，调用方必须拒绝签名，
/// 不能退回成原始 data 的盲签视图。
fn parse_safe_deployment(parsed: &ParsedTx, crypto: &dyn HostCrypto) -> SafeDeployParse {
    let target = parsed
        .to
        .strip_prefix("0x")
        .unwrap_or(&parsed.to)
        .to_ascii_lowercase();
    if target != SAFE_V150_FACTORY_HEX {
        return SafeDeployParse::NotSafe;
    }
    if parsed.data.len() < 4 || parsed.data[..4] != SELECTOR_CREATE_PROXY_WITH_NONCE {
        return SafeDeployParse::Invalid;
    }
    if parsed.value != "0" {
        return SafeDeployParse::Invalid;
    }
    let Some(chain_id) = parsed.chain_id else {
        return SafeDeployParse::Invalid;
    };
    let Some((network, native_symbol, expected_singleton)) = safe_chain_profile(chain_id) else {
        return SafeDeployParse::Invalid;
    };

    let args = &parsed.data[4..];
    let Some(singleton_word) = abi_word(args, 0) else {
        return SafeDeployParse::Invalid;
    };
    let Some(singleton) = abi_address(singleton_word) else {
        return SafeDeployParse::Invalid;
    };
    if hex_lower(&singleton) != expected_singleton {
        return SafeDeployParse::Invalid;
    }
    let Some(initializer_offset) = abi_word(args, 1).and_then(abi_usize) else {
        return SafeDeployParse::Invalid;
    };
    let Some(salt_nonce) = abi_word(args, 2).map(|word| word.to_vec()) else {
        return SafeDeployParse::Invalid;
    };
    let Some(initializer) = abi_bytes_at(args, initializer_offset) else {
        return SafeDeployParse::Invalid;
    };

    if initializer.len() < 4 || initializer[..4] != SELECTOR_SAFE_SETUP {
        return SafeDeployParse::Invalid;
    }
    let setup = &initializer[4..];
    let Some(owners_offset) = abi_word(setup, 0).and_then(abi_usize) else {
        return SafeDeployParse::Invalid;
    };
    let Some(threshold) = abi_word(setup, 1).and_then(abi_usize) else {
        return SafeDeployParse::Invalid;
    };
    let Some(module_target) = abi_word(setup, 2).and_then(abi_address) else {
        return SafeDeployParse::Invalid;
    };
    let Some(module_data_offset) = abi_word(setup, 3).and_then(abi_usize) else {
        return SafeDeployParse::Invalid;
    };
    let Some(fallback_handler) = abi_word(setup, 4).and_then(abi_address) else {
        return SafeDeployParse::Invalid;
    };
    let Some(payment_token) = abi_word(setup, 5).and_then(abi_address) else {
        return SafeDeployParse::Invalid;
    };
    let Some(payment) = abi_word(setup, 6) else {
        return SafeDeployParse::Invalid;
    };
    let Some(payment_receiver) = abi_word(setup, 7).and_then(abi_address) else {
        return SafeDeployParse::Invalid;
    };
    let Some(owners) = abi_address_array(setup, owners_offset) else {
        return SafeDeployParse::Invalid;
    };
    let Some(module_data) = abi_bytes_at(setup, module_data_offset) else {
        return SafeDeployParse::Invalid;
    };

    if !is_zero_address(&module_target) || !module_data.is_empty() {
        return SafeDeployParse::Invalid;
    }
    if !is_zero_address(&payment_token)
        || !is_zero_address(&payment_receiver)
        || payment.iter().any(|byte| *byte != 0)
    {
        return SafeDeployParse::Invalid;
    }
    if !is_zero_address(&fallback_handler) && hex_lower(&fallback_handler) != SAFE_V150_FALLBACK_HEX
    {
        return SafeDeployParse::Invalid;
    }
    if owners.is_empty() || owners.len() > MAX_SAFE_OWNERS {
        return SafeDeployParse::Invalid;
    }
    if threshold == 0 || threshold > owners.len() {
        return SafeDeployParse::Invalid;
    }
    for (index, owner) in owners.iter().enumerate() {
        if owners[..index]
            .iter()
            .any(|other| hex_lower(other) == hex_lower(owner))
        {
            return SafeDeployParse::Invalid;
        }
    }

    let Some(factory) = parse_hex_address(&parsed.to) else {
        return SafeDeployParse::Invalid;
    };
    let init_code_hash_hex = if chain_id == 1 {
        SAFE_V150_L1_INIT_CODE_HASH
    } else {
        SAFE_V150_L2_INIT_CODE_HASH
    };
    let Some(init_code_hash) = parse_hex_fixed(init_code_hash_hex, 32) else {
        return SafeDeployParse::Invalid;
    };
    let initializer_hash = crypto.keccak256(&initializer);
    let mut salt_input = Vec::with_capacity(64);
    salt_input.extend_from_slice(&initializer_hash);
    salt_input.extend_from_slice(&salt_nonce);
    let salt = crypto.keccak256(&salt_input);
    let mut create2_input = Vec::with_capacity(85);
    create2_input.push(0xff);
    create2_input.extend_from_slice(&factory);
    create2_input.extend_from_slice(&salt);
    create2_input.extend_from_slice(&init_code_hash);
    let predicted_hash = crypto.keccak256(&create2_input);
    let mut predicted_address = [0u8; 20];
    predicted_address.copy_from_slice(&predicted_hash[12..]);

    SafeDeployParse::Valid(SafeDeployment {
        predicted_address,
        factory,
        singleton,
        owners,
        threshold,
        fallback_handler,
        salt_nonce,
        network,
        native_symbol,
    })
}

fn safe_deploy_review(
    address: &str,
    path: &[u32],
    parsed: &ParsedTx,
    deployment: SafeDeployment,
    digest: &[u8],
    crypto: &dyn HostCrypto,
) -> ReviewRequest {
    let network = deployment.network.to_string();
    let mut fields = vec![
        Field {
            label_key: "review.field.safe_version".into(),
            value: FieldValue::Text {
                value: "1.5.0".into(),
            },
        },
        Field {
            label_key: "review.field.safe_address".into(),
            value: FieldValue::Address {
                value: checksum_hex(&deployment.predicted_address, crypto),
                network: network.clone(),
                role: "safe".into(),
            },
        },
        Field {
            label_key: "review.field.safe_factory".into(),
            value: FieldValue::Address {
                value: checksum_hex(&deployment.factory, crypto),
                network: network.clone(),
                role: "factory".into(),
            },
        },
        Field {
            label_key: "review.field.safe_singleton".into(),
            value: FieldValue::Address {
                value: checksum_hex(&deployment.singleton, crypto),
                network: network.clone(),
                role: "singleton".into(),
            },
        },
        Field {
            label_key: "review.field.safe_threshold".into(),
            value: FieldValue::Text {
                value: format!("{} / {}", deployment.threshold, deployment.owners.len()),
            },
        },
    ];
    for owner in &deployment.owners {
        fields.push(Field {
            label_key: "review.field.safe_owner".into(),
            value: FieldValue::Address {
                value: checksum_hex(owner, crypto),
                network: network.clone(),
                role: "owner".into(),
            },
        });
    }
    fields.push(Field {
        label_key: "review.field.safe_fallback_handler".into(),
        value: if is_zero_address(&deployment.fallback_handler) {
            FieldValue::Text {
                value: "None".into(),
            }
        } else {
            FieldValue::Address {
                value: checksum_hex(&deployment.fallback_handler, crypto),
                network: network.clone(),
                role: "fallback_handler".into(),
            }
        },
    });
    fields.push(Field {
        label_key: "review.field.safe_salt_nonce".into(),
        value: FieldValue::Text {
            value: bytes_to_decimal(&deployment.salt_nonce),
        },
    });
    fields.push(Field {
        label_key: "review.field.value".into(),
        value: FieldValue::Amount {
            raw: "0".into(),
            decimals: 18,
            asset: deployment.native_symbol.into(),
            ticker: Some(deployment.native_symbol.into()),
        },
    });
    fields.push(Field {
        label_key: "review.field.gas".into(),
        value: FieldValue::Text {
            value: parsed.gas.clone(),
        },
    });
    fields.push(Field {
        label_key: "review.field.gas_price".into(),
        value: FieldValue::Amount {
            raw: parsed.gas_price.clone(),
            decimals: 18,
            asset: deployment.native_symbol.into(),
            ticker: Some(deployment.native_symbol.into()),
        },
    });
    fields.push(Field {
        label_key: "review.field.nonce".into(),
        value: FieldValue::Text {
            value: parsed.nonce.clone(),
        },
    });

    ReviewRequest {
        document: ReviewDocument {
            operation: OperationKind::Transaction,
            network: NetworkId {
                name: network,
                chain_id: parsed.chain_id,
            },
            account: Some(format!("0x{address}")),
            sections: vec![ReviewSection {
                title_key: "review.section.safe_deploy".into(),
                fields,
            }],
            risks: vec![],
            parse_status: ParseStatus::Complete,
        },
        action: ReviewAction::Sign(SignPlan::single(SignOperation {
            operation_id: 1,
            derivation_scheme: DerivationScheme::Bip32Secp256k1,
            curve: Curve::Secp256k1,
            path: path.to_vec(),
            scheme: SignScheme::EcdsaPrehash {
                digest_len: 32,
                low_s: true,
            },
            input: digest.to_vec(),
            public_parameters: vec![("payload_hex".into(), parsed.data.clone())],
        })),
    }
}

/// Keystone `eth-signature` 的末字节 `v` 换算（与 `open-ledger-ur` 保持一致）：
/// - typed transaction（`data-type=4` 或首字节 `<= 0x7f`）：`yParity`（0/1）；
/// - legacy 交易（`data-type=1`）：带 `chain_id` 且 EIP-155 形式装得进 1 字节时用
///   `chain_id * 2 + 35 + recovery_id`，否则退回 `27 + recovery_id`；
/// - 个人消息（`data-type=3`）：`27 + recovery_id`。
fn ur_signature_v(
    ur_data_type: Option<u8>,
    sign: &Option<SignKind>,
    ur_chain_id: Option<u32>,
    recovery_id: u8,
) -> u8 {
    if ur_data_type == Some(UR_DATA_TYPE_TYPED_TRANSACTION) {
        return recovery_id;
    }
    if let Some(SignKind::Transaction { typed: true, .. }) = sign {
        return recovery_id;
    }
    if ur_data_type == Some(UR_DATA_TYPE_TRANSACTION) {
        if let Some(chain_id) = ur_chain_id {
            let eip155 = u64::from(chain_id) * 2 + 35 + u64::from(recovery_id);
            if let Ok(v) = u8::try_from(eip155) {
                return v;
            }
        }
    }
    27 + recovery_id
}

fn transaction_review(
    address: &str,
    path: &[u32],
    bytes: &[u8],
    typed: bool,
    fallback_chain_id: Option<u32>,
    crypto: &dyn HostCrypto,
) -> Option<ReviewRequest> {
    let mut parsed = parse_tx(bytes, typed)?;
    if parsed.chain_id.is_none() {
        parsed.chain_id = fallback_chain_id.map(u64::from);
    }
    let digest = crypto.keccak256(bytes);

    match parse_safe_deployment(&parsed, crypto) {
        SafeDeployParse::Valid(deployment) => {
            return Some(safe_deploy_review(
                address, path, &parsed, deployment, &digest, crypto,
            ))
        }
        SafeDeployParse::Invalid => return None,
        SafeDeployParse::NotSafe => {}
    }

    let mut fields = vec![Field {
        label_key: "review.field.to".into(),
        value: FieldValue::Address {
            value: parsed.to.clone(),
            network: "Ethereum".into(),
            role: "recipient".into(),
        },
    }];
    let mut risks = Vec::new();
    let mut parse_status = ParseStatus::Complete;
    if parsed.has_unparsed_extension {
        parse_status = ParseStatus::Partial;
        risks.push(Risk {
            code: "eth.unparsed_typed_extension".into(),
            severity: RiskLevel::Warning,
            parameters: Vec::new(),
            source: RiskSource::Module,
        });
    }
    match decode_contract_call(&parsed.data, crypto) {
        Some(call) => {
            fields.extend(call.fields);
            risks.extend(call.risks);
        }
        None if !parsed.data.is_empty() => {
            parse_status = ParseStatus::Partial;
            risks.push(unknown_selector_risk());
        }
        None => {}
    }
    fields.push(Field {
        label_key: "review.field.value".into(),
        value: FieldValue::Amount {
            raw: parsed.value.clone(),
            decimals: 18,
            asset: "ETH".into(),
            ticker: Some("ETH".into()),
        },
    });
    fields.push(Field {
        label_key: "review.field.gas".into(),
        value: FieldValue::Text {
            value: parsed.gas.clone(),
        },
    });
    fields.push(Field {
        label_key: "review.field.gas_price".into(),
        value: FieldValue::Amount {
            raw: parsed.gas_price.clone(),
            decimals: 18,
            asset: "ETH".into(),
            ticker: Some("ETH".into()),
        },
    });
    fields.push(Field {
        label_key: "review.field.nonce".into(),
        value: FieldValue::Text {
            value: parsed.nonce.clone(),
        },
    });
    if !parsed.data.is_empty() {
        fields.push(Field {
            label_key: "review.field.data".into(),
            value: FieldValue::Bytes {
                value: parsed.data.clone(),
            },
        });
    }

    Some(ReviewRequest {
        document: ReviewDocument {
            operation: OperationKind::Transaction,
            network: NetworkId {
                name: "Ethereum".into(),
                chain_id: parsed.chain_id,
            },
            account: Some(format!("0x{address}")),
            sections: vec![ReviewSection {
                title_key: "review.section.transaction".into(),
                fields,
            }],
            risks,
            parse_status,
        },
        action: ReviewAction::Sign(SignPlan::single(SignOperation {
            operation_id: 1,
            derivation_scheme: DerivationScheme::Bip32Secp256k1,
            curve: Curve::Secp256k1,
            path: path.to_vec(),
            scheme: SignScheme::EcdsaPrehash {
                digest_len: 32,
                low_s: true,
            },
            input: digest.to_vec(),
            public_parameters: vec![("payload_hex".into(), bytes.to_vec())],
        })),
    })
}

fn eip712_review(
    address: &str,
    path: &[u32],
    domain_hash: &[u8; 32],
    struct_hash: &[u8; 32],
    crypto: &dyn HostCrypto,
) -> ReviewRequest {
    let mut payload = Vec::with_capacity(66);
    payload.push(0x19);
    payload.push(0x01);
    payload.extend_from_slice(domain_hash);
    payload.extend_from_slice(struct_hash);
    let digest = crypto.keccak256(&payload);

    ReviewRequest {
        document: ReviewDocument {
            operation: OperationKind::Message,
            network: NetworkId {
                name: "Ethereum".into(),
                chain_id: Some(1),
            },
            account: Some(format!("0x{address}")),
            sections: vec![ReviewSection {
                title_key: "review.section.eip712".into(),
                fields: vec![
                    Field {
                        label_key: "review.field.domain_hash".into(),
                        value: FieldValue::Text {
                            value: format!("0x{}", hex_lower(domain_hash)),
                        },
                    },
                    Field {
                        label_key: "review.field.struct_hash".into(),
                        value: FieldValue::Text {
                            value: format!("0x{}", hex_lower(struct_hash)),
                        },
                    },
                ],
            }],
            risks: vec![],
            parse_status: ParseStatus::Complete,
        },
        action: ReviewAction::Sign(SignPlan::single(SignOperation {
            operation_id: 1,
            derivation_scheme: DerivationScheme::Bip32Secp256k1,
            curve: Curve::Secp256k1,
            path: path.to_vec(),
            scheme: SignScheme::EcdsaPrehash {
                digest_len: 32,
                low_s: true,
            },
            input: digest.to_vec(),
            public_parameters: vec![("payload_hex".into(), payload)],
        })),
    }
}

/// 拆出 `[path][remainder]`；`path` 必须带显式长度前缀。
fn split_path(data: &[u8]) -> Option<(Vec<u32>, &[u8])> {
    if data.is_empty() {
        return None;
    }
    let count = data[0] as usize;
    let end = 1 + count.checked_mul(4)?;
    if count == 0 || data.len() < end {
        return None;
    }
    let path = parse_path(&data[..end])?;
    Some((path, &data[end..]))
}

/// EIP-191 personal message 摘要。
fn personal_digest(message: &[u8], crypto: &dyn HostCrypto) -> [u8; 32] {
    let prefix = format!("\x19Ethereum Signed Message:\n{}", message.len());
    let mut payload = Vec::with_capacity(prefix.len() + message.len());
    payload.extend_from_slice(prefix.as_bytes());
    payload.extend_from_slice(message);
    crypto.keccak256(&payload)
}

fn personal_review(
    address: &str,
    path: &[u32],
    message: &[u8],
    wire: Wire,
    crypto: &dyn HostCrypto,
) -> ReviewRequest {
    let digest = personal_digest(message, crypto);
    let is_opaque_binary = wire == Wire::Ur && std::str::from_utf8(message).is_err();
    let mut fields = vec![
        Field {
            label_key: "review.field.message".into(),
            value: FieldValue::Text {
                value: String::from_utf8_lossy(message).into_owned(),
            },
        },
        Field {
            label_key: "review.field.message_hex".into(),
            value: FieldValue::Bytes {
                value: message.to_vec(),
            },
        },
    ];
    let mut risks = Vec::new();
    let parse_status = if is_opaque_binary {
        // I15.4：不可读的二进制 personal message（data-type=3）必须展示摘要并标 Critical。
        fields.push(Field {
            label_key: "review.field.hash".into(),
            value: FieldValue::Text {
                value: format!("0x{}", hex_lower(&digest)),
            },
        });
        risks.push(Risk {
            code: RISK_BINARY_MESSAGE.into(),
            severity: RiskLevel::Critical,
            parameters: Vec::new(),
            source: RiskSource::Module,
        });
        ParseStatus::Partial
    } else {
        ParseStatus::Complete
    };
    ReviewRequest {
        document: ReviewDocument {
            operation: OperationKind::Message,
            network: NetworkId {
                name: "Ethereum".into(),
                chain_id: Some(1),
            },
            account: Some(format!("0x{address}")),
            sections: vec![ReviewSection {
                title_key: "review.section.message".into(),
                fields,
            }],
            risks,
            parse_status,
        },
        action: ReviewAction::Sign(SignPlan::single(SignOperation {
            operation_id: 1,
            derivation_scheme: DerivationScheme::Bip32Secp256k1,
            curve: Curve::Secp256k1,
            path: path.to_vec(),
            scheme: SignScheme::EcdsaPrehash {
                digest_len: 32,
                low_s: true,
            },
            input: digest.to_vec(),
            public_parameters: vec![("payload_hex".into(), message.to_vec())],
        })),
    }
}

impl ChainApp for EthereumModule {
    fn open(&mut self, _config: SessionConfig) -> Result<(), AppError> {
        Ok(())
    }

    fn step(
        &mut self,
        event: Event,
        crypto: &dyn chain_app_api::HostCrypto,
    ) -> Result<Effect, AppError> {
        match event {
            Event::Wire {
                exchange_id,
                wire: Wire::Ur,
                payload,
            } => self.handle_ur(exchange_id, &payload),
            Event::Wire {
                exchange_id,
                wire: Wire::LedgerApdu,
                payload,
            } => match self.stage {
                Stage::Idle
                | Stage::CollectingPersonal
                | Stage::CollectingTx
                | Stage::CollectingEip712 => self.handle_apdu(exchange_id, &payload),
                _ => Err(AppError::InvalidEvent("busy".into())),
            },
            Event::ServiceResult { result, .. } => self.handle_service_result(result, crypto),
            Event::ReviewResult { outcome, .. } => self.handle_review(outcome),
            Event::Delivered { .. } => {
                // 多块收集还在进行：本轮的 9000 已送出，但不能结束会话，
                // 否则下一块无处可去。
                if matches!(
                    self.stage,
                    Stage::CollectingPersonal | Stage::CollectingTx | Stage::CollectingEip712
                ) {
                    return Ok(Effect::AwaitInput);
                }
                Ok(Effect::Finished {
                    status: FinishStatus::Delivered,
                })
            }
            Event::Cancel { .. } => {
                self.pending = None;
                self.tx = None;
                self.eip712 = None;
                self.stage = Stage::Idle;
                Ok(Effect::Finished {
                    status: FinishStatus::Cancelled,
                })
            }
            Event::Local {
                request_id,
                command,
            } => self.handle_local(request_id, command),
        }
    }

    fn close(&mut self, _reason: CancelReason) {
        self.pending = None;
        // I9：锁定/断连时不得留下半条交易或消息的缓冲。
        self.tx = None;
        self.eip712 = None;
        self.local = None;
        self.stage = Stage::Idle;
    }
}

/// 账户路径：EVM 的账户号在最后一段（`m/44'/60'/0'/0/{account}`）。
fn account_path(index: u32) -> Vec<u32> {
    let mut path = DEFAULT_PATH;
    path[4] = index;
    path.to_vec()
}

/// 模块清单。阶段 2 切片 A 只声明已迁移的命令，其余明确标为不支持。
pub fn descriptor() -> AppDescriptor {
    AppDescriptor {
        module_id: "openledger.ethereum".into(),
        module_version: "0.1.0".into(),
        api_version: API_VERSION,
        review_schema_version: 1,
        storage_schema_version: 1,
        chain: Some(chain_app_api::ChainMetadata {
            chain_id: "ethereum".into(),
            native_ticker: "ETH".into(),
            icon_key: "eth".into(),
            public_key_format: chain_app_api::PublicKeyFormat::Secp256k1Uncompressed65,
            private_key_export: Some(chain_app_api::PrivateKeyExportFormat::Hex0xPrefix),
        }),
        protocol_profiles: vec![
            chain_app_api::ProtocolProfile {
                name: "Ethereum".into(),
                version: "1.10.3".into(),
                wire: Wire::LedgerApdu,
                supported: vec![
                    "E0 02 GET_PUBLIC_KEY".into(),
                    "E0 04 SIGN_ETH_TRANSACTION".into(),
                    "E0 08 SIGN_PERSONAL_MESSAGE".into(),
                    "E0 0C SIGN_EIP_712 (V0 & V1)".into(),
                    "E0 1A EIP712_SEND_STRUCT_DEF".into(),
                    "E0 1C EIP712_SEND_STRUCT_IMPL".into(),
                    "E0 1E EIP712_SEND_FILTERING".into(),
                ],
                unsupported: vec![],
                vector_sources: vec![
                    "spec/apdu + tool/e2e/tests/{ble_regression,sign_message,sign_transaction,sign_eip712}.py"
                        .into(),
                ],
            },
            chain_app_api::ProtocolProfile {
                name: "Keystone".into(),
                version: "1.0.0".into(),
                wire: Wire::Ur,
                supported: vec![
                    "eth-sign-request (data-type 1 legacy tx)".into(),
                    "eth-sign-request (data-type 3 personal message)".into(),
                    "eth-sign-request (data-type 4 typed tx)".into(),
                ],
                unsupported: vec!["eth-sign-request (data-type 2 EIP-712 typed data)".into()],
                vector_sources: vec!["crates/chain-app-ethereum/tests/ur.rs".into()],
            },
        ],
        account_profiles: vec![chain_app_api::AccountProfile {
            network: "Ethereum".into(),
            account_type: "default".into(),
            default_path: "m/44'/60'/0'/0/0".into(),
            account_segment_index: 5,
            account_segment_hardened: false,
            derivation_scheme: DerivationScheme::Bip32Secp256k1,
            curve: Curve::Secp256k1,
        }],
        requested_capabilities: CapabilitySet {
            derivation_rules: vec![DerivationRule {
                derivation_scheme: DerivationScheme::Bip32Secp256k1,
                curve: Curve::Secp256k1,
                depth: 5,
                hardened_positions: vec![0, 1, 2],
                max_index: 1000,
            }],
            allow_chain_code: true,
            allow_signing: true,
            allow_storage: false,
        },
    }
}

pub struct EthereumFactory;

impl chain_app_api::ModuleFactory for EthereumFactory {
    fn describe(&self) -> AppDescriptor {
        descriptor()
    }

    fn create(&self) -> Box<dyn ChainApp> {
        Box::new(EthereumModule::new())
    }
}
