//! 链 App 宿主的 C 句柄导出（阶段 2b）。
//!
//! 只覆盖已经迁移完成的命令：ETH `E0 02 GET_PUBLIC_KEY`。其余 APDU 仍由
//! Dart 的旧实现处理，两边互不影响；适配器在 BLE 分发处按 `CLA/INS` 选择
//! 走哪一边。
//!
//! 设计约束（与 D-016 一致）：
//!
//! - 不跨 FFI 暴露 Rust 内存布局：入参是十六进制字符串，出参是单行 JSON。
//! - seed 只进不出；`chain_host_set_seed` 之后 Rust 侧持有，Dart 无法读回。
//! - 审批与密钥运算都在 Rust 内闭环：`chain_host_resolve` 返回的就是回给
//!   外部钱包的完整响应字节。
//! - APDU 响应经 BLE 同步写出，故 `Emit` 立即记为已投递（`Acknowledged`），
//!   调用方不需要额外的 delivered 回调。

use std::collections::{HashMap, HashSet};
use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;
use std::sync::{Arc, Mutex};

use chain_app_api::manifest::{CapabilitySet, DerivationRule, HARDENED};
use chain_app_api::{
    Curve, DeliveryAck, DerivationScheme, EcdhRequest, Field, FieldValue, FinishStatus,
    HostError, KeyOutput, KeyService, LocalCommand, ModuleFactory, OperationKind, OperationState,
    ParseStatus, PublicKey, PublicKeyRequest, ReviewAction, ReviewDocument, RiskLevel, RiskSource,
    SignAuthorization, SignOperation, SignScheme, Signature, StorageScope, StorageService, Wire,
};
use chain_app_runtime::{Budget, ReviewDecision, Runtime, RuntimeReply};

use crate::types::FfiResult;

pub const MODULE_ID: &str = "openledger.ethereum";
pub const BTC_MODULE_ID: &str = "openledger.bitcoin";
pub const SOL_MODULE_ID: &str = "openledger.solana";
pub const TRON_MODULE_ID: &str = "openledger.tron";
pub const SUI_MODULE_ID: &str = "openledger.sui";
pub const NEAR_MODULE_ID: &str = "openledger.near";
pub const TON_MODULE_ID: &str = "openledger.ton";

// ── 宿主服务实现 ──────────────────────────────────────────────────────

/// 单个金库的解锁会话秘密（在 Rust `Zeroizing` 容器中托管，锁定或移除时确定性擦除）。
struct VaultSecret {
    seed: zeroize::Zeroizing<Vec<u8>>,
    mnemonic: zeroize::Zeroizing<String>,
    passphrase: zeroize::Zeroizing<String>,
}

/// 密钥服务：seed、历史加密子密钥与解锁金库秘密只在 Rust 侧 `Zeroizing` 容器中保存。
struct HostKeyService {
    seed: Mutex<Option<zeroize::Zeroizing<Vec<u8>>>>,
    history_key: Mutex<Option<zeroize::Zeroizing<[u8; 32]>>>,
    vaults: Mutex<HashMap<String, VaultSecret>>,
    active_vault_id: Mutex<Option<String>>,
}

impl HostKeyService {
    fn new() -> Self {
        Self {
            seed: Mutex::new(None),
            history_key: Mutex::new(None),
            vaults: Mutex::new(HashMap::new()),
            active_vault_id: Mutex::new(None),
        }
    }

    fn set_seed(&self, seed: Vec<u8>) {
        let mut guard = self.seed.lock().unwrap_or_else(|e| e.into_inner());
        guard.replace(zeroize::Zeroizing::new(seed));
        let mut hguard = self.history_key.lock().unwrap_or_else(|e| e.into_inner());
        let _ = hguard.take();
    }

    fn clear_active_seed(&self) {
        let mut guard = self.seed.lock().unwrap_or_else(|e| e.into_inner());
        let _ = guard.take();
        let mut hguard = self.history_key.lock().unwrap_or_else(|e| e.into_inner());
        let _ = hguard.take();
    }

    fn clear(&self) {
        self.clear_active_seed();
        let mut vguard = self.vaults.lock().unwrap_or_else(|e| e.into_inner());
        vguard.clear();
        let mut aguard = self.active_vault_id.lock().unwrap_or_else(|e| e.into_inner());
        let _ = aguard.take();
    }

    fn store_vault(
        &self,
        vault_id: String,
        seed: Vec<u8>,
        mnemonic: String,
        passphrase: String,
    ) {
        let secret = VaultSecret {
            seed: zeroize::Zeroizing::new(seed.clone()),
            mnemonic: zeroize::Zeroizing::new(mnemonic),
            passphrase: zeroize::Zeroizing::new(passphrase),
        };
        {
            let mut vguard = self.vaults.lock().unwrap_or_else(|e| e.into_inner());
            vguard.insert(vault_id.clone(), secret);
        }
        let should_activate = {
            let aguard = self.active_vault_id.lock().unwrap_or_else(|e| e.into_inner());
            aguard.is_none() || aguard.as_deref() == Some(vault_id.as_str())
        };
        if should_activate {
            self.set_seed(seed);
            let mut aguard = self.active_vault_id.lock().unwrap_or_else(|e| e.into_inner());
            *aguard = Some(vault_id);
        }
    }

    fn activate_vault(&self, vault_id: &str) -> Result<(), HostError> {
        let seed = {
            let vguard = self.vaults.lock().unwrap_or_else(|e| e.into_inner());
            vguard
                .get(vault_id)
                .map(|secret| secret.seed.to_vec())
                .ok_or_else(|| HostError::Unavailable(format!("vault '{vault_id}' not loaded")))?
        };
        self.set_seed(seed);
        let mut aguard = self.active_vault_id.lock().unwrap_or_else(|e| e.into_inner());
        *aguard = Some(vault_id.to_string());
        Ok(())
    }

    fn remove_vault(&self, vault_id: &str) {
        {
            let mut vguard = self.vaults.lock().unwrap_or_else(|e| e.into_inner());
            let _ = vguard.remove(vault_id);
        }
        let mut aguard = self.active_vault_id.lock().unwrap_or_else(|e| e.into_inner());
        if aguard.as_deref() == Some(vault_id) {
            let _ = aguard.take();
            drop(aguard);
            self.clear_active_seed();
        }
    }

    fn history_key(&self) -> Result<zeroize::Zeroizing<[u8; 32]>, HostError> {
        {
            let hguard = self.history_key.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(key) = hguard.as_ref() {
                return Ok(key.clone());
            }
        }
        let seed = self.seed()?;
        let seed_hex = zeroize::Zeroizing::new(hex::encode(seed.as_slice()));
        let key = zeroize::Zeroizing::new(
            open_ledger_crypto::pbkdf2_chacha20::derive_history_key(&seed_hex),
        );
        let mut hguard = self.history_key.lock().unwrap_or_else(|e| e.into_inner());
        *hguard = Some(key.clone());
        Ok(key)
    }

    fn active_vault_mnemonic_passphrase(
        &self,
    ) -> Result<(zeroize::Zeroizing<String>, zeroize::Zeroizing<String>), HostError> {
        let active = {
            let aguard = self.active_vault_id.lock().unwrap_or_else(|e| e.into_inner());
            aguard
                .clone()
                .ok_or_else(|| HostError::Unavailable("wallet locked".into()))?
        };
        let vguard = self.vaults.lock().unwrap_or_else(|e| e.into_inner());
        let secret = vguard
            .get(&active)
            .ok_or_else(|| HostError::Unavailable("wallet locked".into()))?;
        Ok((secret.mnemonic.clone(), secret.passphrase.clone()))
    }

    fn locked(&self) -> bool {
        self.seed
            .lock()
            .map(|guard| guard.is_none())
            .unwrap_or(true)
    }
}

impl KeyService for HostKeyService {
    fn public_key(&self, request: &PublicKeyRequest) -> Result<PublicKey, HostError> {
        if !request.curve.matches(request.derivation_scheme) {
            return Err(HostError::Denied("scheme/curve mismatch".into()));
        }
        if !matches!(
            request.output,
            KeyOutput::UncompressedSecp256k1
                | KeyOutput::CompressedSecp256k1
                | KeyOutput::Ed25519
        ) {
            return Err(HostError::Denied("unsupported key output".into()));
        }
        let seed = self.seed()?;
        let path = format_path(&request.path);
        match (request.derivation_scheme, request.curve) {
            (DerivationScheme::Bip32Secp256k1, Curve::Secp256k1) => {
                if request.output == KeyOutput::Ed25519 {
                    return Err(HostError::Denied("ed25519 output needs slip-10".into()));
                }
                let (private_key, chain_code) =
                    open_ledger_biz::hdkey::derive_secp256k1_extended(&seed, &path)
                        .map_err(|e| HostError::Unavailable(e.to_string()))?;
                let private_key = zeroize::Zeroizing::new(private_key);
                let compressed = request.output == KeyOutput::CompressedSecp256k1;
                let bytes = open_ledger_crypto::secp256k1::public_key_bytes(
                    private_key.as_slice(),
                    compressed,
                )
                .map_err(|e| HostError::Unavailable(e.to_string()))?;
                Ok(PublicKey {
                    bytes,
                    chain_code: if request.include_chain_code {
                        Some(chain_code.to_vec())
                    } else {
                        None
                    },
                })
            }
            (DerivationScheme::Slip10Ed25519, Curve::Ed25519) => {
                if request.output != KeyOutput::Ed25519 || request.include_chain_code {
                    return Err(HostError::Denied("ed25519 has no chain code".into()));
                }
                let private_key =
                    open_ledger_biz::hdkey::derive_ed25519_private_key(&seed, &path)
                        .map_err(|e| HostError::Unavailable(e.to_string()))?;
                let private_key = zeroize::Zeroizing::new(private_key);
                let bytes = open_ledger_crypto::ed25519::public_key_bytes(private_key.as_slice())
                    .map_err(|e| HostError::Unavailable(e.to_string()))?;
                Ok(PublicKey {
                    bytes,
                    chain_code: None,
                })
            }
            _ => Err(HostError::Denied("unsupported derivation scheme".into())),
        }
    }

    fn sign(
        &self,
        _auth: &SignAuthorization,
        operation: &SignOperation,
    ) -> Result<Signature, HostError> {
        if !operation.curve.matches(operation.derivation_scheme) {
            return Err(HostError::Denied("scheme/curve mismatch".into()));
        }
        let seed = self.seed()?;
        let path = format_path(&operation.path);
        match operation.scheme {
            SignScheme::EcdsaPrehash { digest_len, .. } => {
                if operation.curve != Curve::Secp256k1 {
                    return Err(HostError::Denied(
                        "signing requires secp256k1/BIP-32".into(),
                    ));
                }
                if usize::from(digest_len) != operation.input.len() || digest_len != 32 {
                    return Err(HostError::Denied(
                        "secp256k1 signing expects a 32-byte digest".into(),
                    ));
                }
                let mut digest = [0u8; 32];
                digest.copy_from_slice(&operation.input);
                let (private_key, _chain_code) =
                    open_ledger_biz::hdkey::derive_secp256k1_extended(&seed, &path)
                        .map_err(|e| HostError::Unavailable(e.to_string()))?;
                let private_key = zeroize::Zeroizing::new(private_key);
                // v 位由模块按协议拼装（legacy 27/28、EIP-155 链 ID、typed tx 0/1），
                // 密钥服务只回原始 recovery id 与 r||s。
                let signature = open_ledger_crypto::secp256k1::sign_prehash_recoverable(
                    private_key.as_slice(),
                    &digest,
                    |recovery_bit| recovery_bit,
                )
                .map_err(|e| HostError::Unavailable(e.to_string()))?;
                Ok(Signature {
                    operation_id: operation.operation_id,
                    bytes: signature[1..65].to_vec(),
                    recovery_id: Some(signature[0]),
                })
            }
            SignScheme::SchnorrTaprootKeyPath { hash_type: _ } => {
                if operation.curve != Curve::Secp256k1 {
                    return Err(HostError::Denied(
                        "taproot signing requires secp256k1/BIP-32".into(),
                    ));
                }
                if operation.input.len() != 32 {
                    return Err(HostError::Denied(
                        "taproot signing expects a 32-byte sighash".into(),
                    ));
                }
                let (private_key, _chain_code) =
                    open_ledger_biz::hdkey::derive_secp256k1_extended(&seed, &path)
                        .map_err(|e| HostError::Unavailable(e.to_string()))?;
                let private_key = zeroize::Zeroizing::new(private_key);
                // BIP-341：hash_type 已提交在 32B TapSighash 内，绝不能追加到待签消息尾；
                // 仅在 64B Schnorr 签名末尾由链模块追加 hash_type。
                let bytes = open_ledger_crypto::secp256k1::schnorr_sign_taproot(
                    private_key.as_slice(),
                    &operation.input,
                )
                .map_err(|e| HostError::Unavailable(e.to_string()))?;
                Ok(Signature {
                    operation_id: operation.operation_id,
                    bytes,
                    recovery_id: None,
                })
            }
            SignScheme::Ed25519Message => {
                if operation.curve != Curve::Ed25519 {
                    return Err(HostError::Denied("ed25519 scheme requires ed25519".into()));
                }
                let private_key =
                    open_ledger_biz::hdkey::derive_ed25519_private_key(&seed, &path)
                        .map_err(|e| HostError::Unavailable(e.to_string()))?;
                let private_key = zeroize::Zeroizing::new(private_key);
                let bytes = open_ledger_crypto::ed25519::sign(
                    private_key.as_slice(),
                    &operation.input,
                )
                .map_err(|e| HostError::Unavailable(e.to_string()))?;
                Ok(Signature {
                    operation_id: operation.operation_id,
                    bytes,
                    recovery_id: None,
                })
            }
        }
    }

    fn ecdh(&self, request: &EcdhRequest) -> Result<Vec<u8>, HostError> {
        if !request.curve.matches(request.derivation_scheme)
            || request.curve != Curve::Secp256k1
        {
            return Err(HostError::Denied("ecdh requires secp256k1/BIP-32".into()));
        }
        let seed = self.seed()?;
        let path = format_path(&request.path);
        let (private_key, _chain_code) =
            open_ledger_biz::hdkey::derive_secp256k1_extended(&seed, &path)
                .map_err(|e| HostError::Unavailable(e.to_string()))?;
        let private_key = zeroize::Zeroizing::new(private_key);
        open_ledger_crypto::secp256k1::ecdh_shared_point(
            private_key.as_slice(),
            &request.peer_public_key,
        )
        .map_err(|e| HostError::Unavailable(e.to_string()))
    }
}

impl HostKeyService {
    /// 复制一份 seed（包装在 `Zeroizing` 中）；锁定时返回 `Unavailable`。
    fn seed(&self) -> Result<zeroize::Zeroizing<Vec<u8>>, HostError> {
        let guard = self.seed.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .clone()
            .ok_or_else(|| HostError::Unavailable("wallet locked".into()))
    }
}

/// 阶段 2b 的模块没有存储能力（`allow_storage: false`），被调用即视为缺陷。
struct NoStorage;

impl StorageService for NoStorage {
    fn read(&mut self, _scope: &StorageScope, _key: &str) -> Result<Option<Vec<u8>>, HostError> {
        Err(HostError::Storage("storage not provided".into()))
    }

    fn write(
        &mut self,
        _scope: &StorageScope,
        _key: &str,
        _value: Vec<u8>,
    ) -> Result<(), HostError> {
        Err(HostError::Storage("storage not provided".into()))
    }

    fn delete(&mut self, _scope: &StorageScope, _key: &str) -> Result<(), HostError> {
        Err(HostError::Storage("storage not provided".into()))
    }
}

// ── 句柄 ──────────────────────────────────────────────────────────────

pub struct ChainHost {
    runtime: Runtime,
    keys: Arc<HostKeyService>,
    sessions: HashMap<String, chain_app_api::SessionId>,
    active: Option<String>,
    /// I15.2：当前解锁会话内已处理的 QR `eth-sign-request` `request-id` 去重表。
    /// 在锁定、切金库、超时（`chain_host_clear_ur_dedup`）时清空。
    seen_ur_request_ids: HashSet<[u8; 16]>,
}

impl ChainHost {
    fn new() -> Result<Self, String> {
        let factories: Vec<Arc<dyn ModuleFactory>> = vec![
            #[cfg(feature = "eth")]
            Arc::new(chain_app_ethereum::EthereumFactory),
            #[cfg(feature = "btc")]
            Arc::new(chain_app_bitcoin::BitcoinFactory),
            #[cfg(feature = "sol")]
            Arc::new(chain_app_solana::SolanaFactory),
            #[cfg(feature = "tron")]
            Arc::new(chain_app_tron::TronFactory),
            #[cfg(feature = "sui")]
            Arc::new(chain_app_sui::SuiFactory),
            #[cfg(feature = "near")]
            Arc::new(chain_app_near::NearFactory),
            #[cfg(feature = "ton")]
            Arc::new(chain_app_ton::TonFactory),
        ];
        Self::assemble(factories)
    }

    fn new_empty() -> Self {
        let keys = Arc::new(HostKeyService::new());
        let key_service: Arc<dyn KeyService> = keys.clone();
        // Keystone UR 单帧载荷上限 32 KiB（含封装头），预留 36 KiB 以便 Wire::Ur
        // 无需拆包即可通过原生 L1 与 WASM L2 边界。
        let budget = Budget {
            max_wire_payload: 36 * 1024,
            ..Budget::default()
        };
        let runtime = Runtime::new(
            "default",
            budget,
            key_service,
            Arc::new(open_ledger_crypto::NativeHostCrypto),
            Box::new(NoStorage),
        );
        Self {
            runtime,
            keys,
            sessions: HashMap::new(),
            active: None,
            seen_ur_request_ids: HashSet::new(),
        }
    }

    fn assemble(factories: Vec<Arc<dyn ModuleFactory>>) -> Result<Self, String> {
        // 默认打开首个注册模块：启用 `eth` 时就是 `openledger.ethereum`，
        // 未启用时退到当前编译进来的第一条链。
        let default_module = factories
            .first()
            .map(|factory| factory.describe().module_id)
            .ok_or_else(|| "no chain module compiled in".to_string())?;
        let mut host = Self::new_empty();
        for factory in factories {
            host.runtime
                .register_module(factory, &host_policy())
                .map_err(|e| e.to_string())?;
        }
        host.open(&default_module)?;
        Ok(host)
    }

    /// 切换到指定模块；同一时刻只保留一个活动 App（模拟 QUIT_APP）。
    fn open(&mut self, module_id: &str) -> Result<(), String> {
        if let Some(previous) = self.active.take() {
            if let Some(session) = self.sessions.remove(&previous) {
                self.runtime
                    .close(session, chain_app_api::CancelReason::HostShutdown);
            }
        }
        let (session, _) = self
            .runtime
            .open_app(module_id)
            .map_err(|e| e.to_string())?;
        self.sessions.insert(module_id.to_string(), session);
        self.active = Some(module_id.to_string());
        Ok(())
    }

    fn reopen(&mut self) -> Result<(), String> {
        let Some(module) = self.active.clone() else {
            return Ok(());
        };
        self.open(&module)
    }

    fn session(&self) -> Result<chain_app_api::SessionId, String> {
        self.active
            .as_ref()
            .and_then(|module| self.sessions.get(module).copied())
            .ok_or_else(|| "no open app".to_string())
    }

    /// 把 `RuntimeReply` 渲染成单行 JSON，并为 `Emit` 完成投递确认。
    ///
    /// APDU 的写出发送方是同步的，所以这里直接记 `Acknowledged`。
    /// 正常 `Final` 仅完成单次操作，不销毁当前模块会话以保留跨命令上下文；
    /// 仅当投递收尾本身出错时才回退重开会话。
    fn complete(&mut self, reply: RuntimeReply) -> Result<String, String> {
        let rendered = render_reply(&reply);
        if let RuntimeReply::Emit {
            exchange_id,
            state,
            ..
        } = reply
        {
            let session = self.session()?;
            let ack = self
                .runtime
                .delivery_result(session, exchange_id, DeliveryAck::Acknowledged);
            if state == OperationState::Final && ack.is_err() {
                self.reopen()?;
            }
        }
        Ok(rendered)
    }
}

/// 只用「编码后的模块」装配宿主：真实 APDU 会完整走一遍 Event/Effect 的字节。
///
/// 测试专用；换成动态库或 WASM 载体时，替换的就是这里的装配方式。
#[cfg(all(
    test,
    feature = "eth",
    feature = "btc",
    feature = "sol",
    feature = "tron",
    feature = "sui"
))]
impl ChainHost {
    fn new_encoded() -> Result<Self, String> {
        use chain_app_api::wire::EncodedFactory;
        let factories: Vec<Arc<dyn ModuleFactory>> = vec![
            #[cfg(feature = "eth")]
            Arc::new(EncodedFactory::new(chain_app_ethereum::EthereumFactory)),
            #[cfg(feature = "btc")]
            Arc::new(EncodedFactory::new(chain_app_bitcoin::BitcoinFactory)),
            #[cfg(feature = "sol")]
            Arc::new(EncodedFactory::new(chain_app_solana::SolanaFactory)),
            #[cfg(feature = "tron")]
            Arc::new(EncodedFactory::new(chain_app_tron::TronFactory)),
            #[cfg(feature = "sui")]
            Arc::new(EncodedFactory::new(chain_app_sui::SuiFactory)),
            #[cfg(feature = "near")]
            Arc::new(EncodedFactory::new(chain_app_near::NearFactory)),
            #[cfg(feature = "ton")]
            Arc::new(EncodedFactory::new(chain_app_ton::TonFactory)),
        ];
        Self::assemble(factories)
    }
}

pub(crate) fn host_policy() -> CapabilitySet {
    CapabilitySet {
        derivation_rules: vec![
            // ETH / BTC / Tron：`m/44|84'/coin'/0'/0/index`。
            DerivationRule {
                derivation_scheme: DerivationScheme::Bip32Secp256k1,
                curve: Curve::Secp256k1,
                depth: 5,
                hardened_positions: vec![0, 1, 2],
                max_index: 1000,
            },
            // BTC 官方协议：`E1 05` 需要主密钥（depth 0），`E1 00` 需要账户级
            // （depth 3）与父级（depth 2，用于父指纹）。
            DerivationRule {
                derivation_scheme: DerivationScheme::Bip32Secp256k1,
                curve: Curve::Secp256k1,
                depth: 0,
                hardened_positions: vec![],
                max_index: 0,
            },
            DerivationRule {
                derivation_scheme: DerivationScheme::Bip32Secp256k1,
                curve: Curve::Secp256k1,
                depth: 2,
                hardened_positions: vec![0, 1],
                max_index: 1000,
            },
            DerivationRule {
                derivation_scheme: DerivationScheme::Bip32Secp256k1,
                curve: Curve::Secp256k1,
                depth: 3,
                hardened_positions: vec![0, 1, 2],
                max_index: 1000,
            },
            // Solana：`m/44'/501'/{account}'/0'`（全硬化，4 段）。
            DerivationRule {
                derivation_scheme: DerivationScheme::Slip10Ed25519,
                curve: Curve::Ed25519,
                depth: 4,
                hardened_positions: vec![0, 1, 2, 3],
                max_index: 1000,
            },
            // Sui：`m/44'/784'/{account}'/0'/0'`；NEAR：`m/44'/397'/{account}'/0'/1'`
            //（都是全硬化，5 段）。
            DerivationRule {
                derivation_scheme: DerivationScheme::Slip10Ed25519,
                curve: Curve::Ed25519,
                depth: 5,
                hardened_positions: vec![0, 1, 2, 3, 4],
                max_index: 1000,
            },
            // TON 账户：`m/44'/607'/0'/0'/{account}'/0'`（全硬化，6 段）。
            DerivationRule {
                derivation_scheme: DerivationScheme::Slip10Ed25519,
                curve: Curve::Ed25519,
                depth: 6,
                hardened_positions: vec![0, 1, 2, 3, 4, 5],
                max_index: 1000,
            },
            // TON host 的其它合法路径：官方 app 只要求 `m/44'/607'/` 起头、至少 3 段。
            DerivationRule {
                derivation_scheme: DerivationScheme::Slip10Ed25519,
                curve: Curve::Ed25519,
                depth: 3,
                hardened_positions: vec![0, 1, 2],
                max_index: 1000,
            },
        ],
        allow_chain_code: true,
        allow_signing: true,
        allow_storage: false,
    }
}

// ── 渲染 ──────────────────────────────────────────────────────────────

fn render_reply(reply: &RuntimeReply) -> String {
    match reply {
        RuntimeReply::Emit {
            exchange_id,
            payload,
            ..
        } => format!(
            "{{\"kind\":\"emit\",\"exchange\":{exchange_id},\"payload\":\"{}\"}}",
            hex::encode(payload)
        ),
        RuntimeReply::Review {
            review_id,
            document,
            action,
        } => render_review(*review_id, document, action),
        RuntimeReply::Finished { status } => format!(
            "{{\"kind\":\"finished\",\"status\":\"{}\"}}",
            finish_status(*status)
        ),
        RuntimeReply::LocalReply { request_id, payload } => format!(
            "{{\"kind\":\"local\",\"request_id\":{request_id},\"payload\":\"{}\"}}",
            hex::encode(payload)
        ),
        RuntimeReply::AwaitInput => "{\"kind\":\"await_input\"}".to_string(),
    }
}

fn finish_status(status: FinishStatus) -> &'static str {
    match status {
        FinishStatus::Delivered => "delivered",
        FinishStatus::Rejected => "rejected",
        FinishStatus::Cancelled => "cancelled",
        FinishStatus::Failed => "failed",
    }
}

fn render_review(review_id: u64, document: &ReviewDocument, action: &ReviewAction) -> String {
    let action_json = match action {
        ReviewAction::DisplayAddress { path, .. } => format!(
            "{{\"type\":\"display_address\",\"path\":\"{}\"}}",
            json_escape(&format_path(path))
        ),
        ReviewAction::ChangeSetting { key, .. } => format!(
            "{{\"type\":\"change_setting\",\"key\":\"{}\"}}",
            json_escape(key)
        ),
        ReviewAction::Sign(plan) => {
            let operations: Vec<String> = plan
                .operations
                .iter()
                .map(|operation| {
                    let parameters: Vec<String> = operation
                        .public_parameters
                        .iter()
                        .map(|(key, value)| {
                            format!("\"{}\":\"{}\"", json_escape(key), hex::encode(value))
                        })
                        .collect();
                    let path: Vec<String> =
                        operation.path.iter().map(u32::to_string).collect();
                    format!(
                        "{{\"operation_id\":{},\"path\":[{}],\"public_parameters\":{{{}}}}}",
                        operation.operation_id,
                        path.join(","),
                        parameters.join(",")
                    )
                })
                .collect();
            format!(
                "{{\"type\":\"sign\",\"operations\":[{}]}}",
                operations.join(",")
            )
        }
    };
    let sections: Vec<String> = document
        .sections
        .iter()
        .map(|section| {
            let fields: Vec<String> = section.fields.iter().map(render_field).collect();
            format!(
                "{{\"title_key\":\"{}\",\"fields\":[{}]}}",
                json_escape(&section.title_key),
                fields.join(",")
            )
        })
        .collect();
    let risks: Vec<String> = document
        .risks
        .iter()
        .map(|risk| {
            format!(
                "{{\"code\":\"{}\",\"severity\":\"{}\",\"source\":\"{}\"}}",
                json_escape(&risk.code),
                risk_level(risk.severity),
                risk_source(&risk.source)
            )
        })
        .collect();
    format!(
        "{{\"kind\":\"review\",\"review_id\":{review_id},\"action\":{action_json},\
         \"document\":{{\"operation\":\"{}\",\"network\":{{\"name\":\"{}\",\"chain_id\":{}}},\
         \"account\":{},\"parse_status\":\"{}\",\"sections\":[{}],\"risks\":[{}]}}}}",
        operation_kind(document.operation),
        json_escape(&document.network.name),
        document
            .network
            .chain_id
            .map(|id| id.to_string())
            .unwrap_or_else(|| "null".to_string()),
        document
            .account
            .as_ref()
            .map(|a| format!("\"{}\"", json_escape(a)))
            .unwrap_or_else(|| "null".to_string()),
        parse_status(document.parse_status),
        sections.join(","),
        risks.join(",")
    )
}

fn render_field(field: &Field) -> String {
    format!(
        "{{\"label_key\":\"{}\",\"value\":{}}}",
        json_escape(&field.label_key),
        render_value(&field.value)
    )
}

fn render_value(value: &FieldValue) -> String {
    match value {
        FieldValue::Address {
            value,
            network,
            role,
        } => format!(
            "{{\"type\":\"address\",\"value\":\"{}\",\"network\":\"{}\",\"role\":\"{}\"}}",
            json_escape(value),
            json_escape(network),
            json_escape(role)
        ),
        FieldValue::Amount {
            raw,
            decimals,
            asset,
            ticker,
        } => format!(
            "{{\"type\":\"amount\",\"raw\":\"{}\",\"decimals\":{decimals},\"asset\":\"{}\",\"ticker\":{}}}",
            json_escape(raw),
            json_escape(asset),
            ticker
                .as_ref()
                .map(|t| format!("\"{}\"", json_escape(t)))
                .unwrap_or_else(|| "null".to_string())
        ),
        FieldValue::Fee {
            kind,
            raw,
            decimals,
            asset,
        } => format!(
            "{{\"type\":\"fee\",\"kind\":\"{}\",\"raw\":{},\"decimals\":{decimals},\"asset\":\"{}\"}}",
            fee_kind(*kind),
            raw.as_ref()
                .map(|r| format!("\"{}\"", json_escape(r)))
                .unwrap_or_else(|| "null".to_string()),
            json_escape(asset)
        ),
        FieldValue::Text { value } => format!(
            "{{\"type\":\"text\",\"value\":\"{}\"}}",
            json_escape(value)
        ),
        FieldValue::Bytes { value } => format!(
            "{{\"type\":\"bytes\",\"value\":\"{}\"}}",
            hex::encode(value)
        ),
        FieldValue::Structured { entries } => {
            let inner: Vec<String> = entries.iter().map(render_field).collect();
            format!("{{\"type\":\"structured\",\"entries\":[{}]}}", inner.join(","))
        }
        FieldValue::Boolean(flag) => format!("{{\"type\":\"boolean\",\"value\":{flag}}}"),
    }
}

fn operation_kind(kind: OperationKind) -> &'static str {
    match kind {
        OperationKind::Transaction => "transaction",
        OperationKind::Message => "message",
        OperationKind::AddressConfirmation => "address_confirmation",
        OperationKind::SettingsChange => "settings_change",
    }
}

fn parse_status(status: ParseStatus) -> &'static str {
    match status {
        ParseStatus::Complete => "complete",
        ParseStatus::Partial => "partial",
        ParseStatus::Opaque => "opaque",
    }
}

fn risk_level(level: RiskLevel) -> &'static str {
    match level {
        RiskLevel::Info => "info",
        RiskLevel::Warning => "warning",
        RiskLevel::Critical => "critical",
    }
}

fn risk_source(source: &RiskSource) -> String {
    match source {
        RiskSource::Module => "module".to_string(),
        RiskSource::Host => "host".to_string(),
        RiskSource::External { provider, verified } => format!(
            "external:{}:{}",
            json_escape(provider),
            if *verified { "verified" } else { "unverified" }
        ),
    }
}

fn fee_kind(kind: chain_app_api::FeeKind) -> &'static str {
    match kind {
        chain_app_api::FeeKind::Known => "known",
        chain_app_api::FeeKind::UpperBound => "upper_bound",
        chain_app_api::FeeKind::Estimated => "estimated",
        chain_app_api::FeeKind::Unknown => "unknown",
    }
}

pub(crate) fn json_escape_str(input: &str) -> String {
    json_escape(input)
}

fn json_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// `[44', 60', 0', 0, 0]` → `m/44'/60'/0'/0/0`。
fn format_path(path: &[u32]) -> String {
    let mut out = String::from("m");
    for component in path {
        if *component >= HARDENED {
            out.push_str(&format!("/{}'", component - HARDENED));
        } else {
            out.push_str(&format!("/{component}"));
        }
    }
    out
}

// ── C 导出 ────────────────────────────────────────────────────────────

fn null_err() -> *mut FfiResult {
    FfiResult::err(99, "null pointer".into()).into_ptr()
}

unsafe fn host_mut<'a>(host: *mut ChainHost) -> Option<&'a mut ChainHost> {
    host.as_mut()
}

/// 创建宿主并打开 ETH 模块会话。返回不透明句柄，失败时为 null。
#[no_mangle]
pub extern "C" fn chain_host_new() -> *mut ChainHost {
    match ChainHost::new() {
        Ok(host) => Box::into_raw(Box::new(host)),
        Err(_) => ptr::null_mut(),
    }
}

/// 释放宿主句柄并清零 seed。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`]，且此后不再被使用。
#[no_mangle]
pub unsafe extern "C" fn chain_host_free(host: *mut ChainHost) {
    if !host.is_null() {
        let host = Box::from_raw(host);
        host.keys.clear();
    }
}

/// 创建空宿主（无预注册原生模块），供模式 L2 通过 [`chain_host_load_wasm`] 动态装载链模块。
#[cfg(feature = "wasm")]
#[no_mangle]
pub extern "C" fn chain_host_new_empty() -> *mut ChainHost {
    Box::into_raw(Box::new(ChainHost::new_empty()))
}

/// 编译并注册一个独立的 `.wasm` 链模块（模式 L2）。
///
/// 若当前尚未打开活动模块，会自动打开刚加载的模块。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`] 或 [`chain_host_new_empty`]；
/// 当 `wasm_len > 0` 时，`wasm_bytes` 必须指向至少 `wasm_len` 字节的有效只读内存。
#[cfg(feature = "wasm")]
#[no_mangle]
pub unsafe extern "C" fn chain_host_load_wasm(
    host: *mut ChainHost,
    wasm_bytes: *const u8,
    wasm_len: usize,
) -> *mut FfiResult {
    let Some(host) = host_mut(host) else {
        return null_err();
    };
    if wasm_bytes.is_null() || wasm_len == 0 {
        return FfiResult::err(1, "empty wasm bytes".into()).into_ptr();
    }
    const MAX_WASM_MODULE_BYTES: usize = 4 * 1024 * 1024;
    if wasm_len > MAX_WASM_MODULE_BYTES {
        return FfiResult::err(1, "wasm module exceeds 4 MiB limit".into()).into_ptr();
    }
    let slice = std::slice::from_raw_parts(wasm_bytes, wasm_len);
    let descriptor = match host.runtime.register_wasm_module(slice, &host_policy()) {
        Ok(descriptor) => descriptor,
        Err(error) => return FfiResult::err(2, error.to_string()).into_ptr(),
    };
    if host.active.is_none() {
        if let Err(error) = host.open(&descriptor.module_id) {
            return FfiResult::err(2, error).into_ptr();
        }
    }
    let json = format!(
        "{{\"kind\":\"wasm_loaded\",\"module_id\":\"{}\"}}",
        json_escape(&descriptor.module_id)
    );
    FfiResult::ok(json).into_ptr()
}

/// 列出链 App 及其客观元数据。
///
/// - `host != null` 时返回该宿主实例当前已注册的全部模块（支持 L1、L2 WASM 或双模混合）；
/// - `host == null` 时列出本次静态编译进原生库的全部链模块（向后兼容 Dart `listApps()`）。
///
/// 返回 JSON（顶层 `"schema_version": 1`）；无活动模块时也返回空列表而非 null。
/// Dart 侧只把它当作可选能力：旧动态库缺该符号时必须降级为空列表。
///
/// # Safety
/// 当 `host` 非空时，必须是指向有效 [`ChainHost`] 的指针。
#[no_mangle]
pub unsafe extern "C" fn chain_host_list_apps(host: *mut ChainHost) -> *mut FfiResult {
    let apps: Vec<String> = if let Some(host) = host.as_ref() {
        host.runtime.list_apps().into_iter().map(app_json).collect()
    } else {
        vec![
            #[cfg(feature = "eth")]
            app_json(chain_app_ethereum::descriptor()),
            #[cfg(feature = "btc")]
            app_json(chain_app_bitcoin::descriptor()),
            #[cfg(feature = "sol")]
            app_json(chain_app_solana::descriptor()),
            #[cfg(feature = "tron")]
            app_json(chain_app_tron::descriptor()),
            #[cfg(feature = "sui")]
            app_json(chain_app_sui::descriptor()),
            #[cfg(feature = "near")]
            app_json(chain_app_near::descriptor()),
            #[cfg(feature = "ton")]
            app_json(chain_app_ton::descriptor()),
        ]
    };
    let json = format!(
        "{{\"schema_version\":1,\"apps\":[{}]}}",
        apps.join(",")
    );
    FfiResult::ok(json).into_ptr()
}

fn app_json(descriptor: chain_app_api::AppDescriptor) -> String {
    use chain_app_api::{PrivateKeyExportFormat, PublicKeyFormat};
    let (chain_id, ticker, icon, key_format, export) = match descriptor.chain {
        Some(chain) => {
            let key_format = match chain.public_key_format {
                PublicKeyFormat::Secp256k1Uncompressed65 => "\"secp256k1_uncompressed_65\"",
                PublicKeyFormat::Secp256k1Compressed33 => "\"secp256k1_compressed_33\"",
                PublicKeyFormat::Ed25519_32 => "\"ed25519_32\"",
            };
            let export = match chain.private_key_export {
                Some(PrivateKeyExportFormat::Hex0xPrefix) => "\"hex_0x_prefix\"",
                Some(PrivateKeyExportFormat::HexBare) => "\"hex_bare\"",
                Some(PrivateKeyExportFormat::BitcoinWifCompressedMainnet) => {
                    "\"bitcoin_wif_compressed_mainnet\""
                }
                Some(PrivateKeyExportFormat::SolanaKeypairBase58) => {
                    "\"solana_keypair_base58\""
                }
                Some(PrivateKeyExportFormat::SuiBech32) => "\"sui_bech32\"",
                None => "null",
            };
            (
                chain.chain_id,
                chain.native_ticker,
                chain.icon_key,
                key_format,
                export,
            )
        }
        None => (String::new(), String::new(), String::new(), "null", "null"),
    };
    format!(
        "{{\"module_id\":\"{}\",\"module_version\":\"{}\",\"chain_id\":\"{}\",\"native_ticker\":\"{}\",\"icon_key\":\"{}\",\"public_key_format\":{},\"private_key_export\":{}}}",
        json_escape(&descriptor.module_id),
        json_escape(&descriptor.module_version),
        json_escape(&chain_id),
        json_escape(&ticker),
        json_escape(&icon),
        key_format,
        export
    )
}

/// 设置 seed（64 字节的十六进制）。空字符串表示锁定并清空 seed。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`]；`seed_hex` 必须是以 NUL 结尾的字符串或 null。
#[no_mangle]
pub unsafe extern "C" fn chain_host_set_seed(
    host: *mut ChainHost,
    seed_hex: *const c_char,
) -> *mut FfiResult {
    let host = match host_mut(host) {
        Some(host) => host,
        None => return null_err(),
    };
    let text = if seed_hex.is_null() {
        ""
    } else {
        match CStr::from_ptr(seed_hex).to_str() {
            Ok(text) => text,
            Err(_) => return FfiResult::err(1, "seed is not valid utf-8".into()).into_ptr(),
        }
    };
    if text.is_empty() {
        host.keys.clear();
        host.seen_ur_request_ids.clear();
        host.runtime.lock();
        if let Err(error) = host.reopen() {
            return FfiResult::err(2, error).into_ptr();
        }
        return FfiResult::ok("{\"kind\":\"locked\"}".into()).into_ptr();
    }
    let seed = match hex::decode(text) {
        Ok(seed) => seed,
        Err(_) => return FfiResult::err(1, "seed is not valid hex".into()).into_ptr(),
    };
    if seed.len() != 64 {
        return FfiResult::err(1, "seed must be 64 bytes".into()).into_ptr();
    }
    let was_locked = host.keys.locked();
    host.keys.set_seed(seed);
    if was_locked {
        // 锁定期间旧 epoch 的授权与去重表全部作废，重新打开会话。
        host.seen_ur_request_ids.clear();
        host.runtime.lock();
        if let Err(error) = host.reopen() {
            return FfiResult::err(2, error).into_ptr();
        }
    }
    FfiResult::ok("{\"kind\":\"seed_set\"}".into()).into_ptr()
}

/// 提交一帧完整 APDU（十六进制）。返回 JSON：`emit` / `review` / 其他。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`]；`apdu_hex` 必须是以 NUL 结尾的字符串或 null。
#[no_mangle]
pub unsafe extern "C" fn chain_host_submit(
    host: *mut ChainHost,
    apdu_hex: *const c_char,
) -> *mut FfiResult {
    let host = match host_mut(host) {
        Some(host) => host,
        None => return null_err(),
    };
    let apdu = if apdu_hex.is_null() {
        return FfiResult::err(1, "null apdu".into()).into_ptr();
    } else {
        match CStr::from_ptr(apdu_hex).to_str().map(hex::decode) {
            Ok(Ok(apdu)) => apdu,
            _ => return FfiResult::err(1, "apdu is not valid hex".into()).into_ptr(),
        }
    };
    let session = match host.session() {
        Ok(session) => session,
        Err(error) => return FfiResult::err(2, error).into_ptr(),
    };
    match host
        .runtime
        .submit_wire(session, Wire::LedgerApdu, apdu)
    {
        Ok(reply) => match host.complete(reply) {
            Ok(json) => FfiResult::ok(json).into_ptr(),
            Err(error) => FfiResult::err(2, error).into_ptr(),
        },
        Err(error) => FfiResult::err(3, error.to_string()).into_ptr(),
    }
}

/// 审批结果：`approved != 0` 为批准。返回与 `chain_host_submit` 同构的 JSON。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`]，且仍指向同一个宿主。
#[no_mangle]
pub unsafe extern "C" fn chain_host_resolve(
    host: *mut ChainHost,
    review_id: u64,
    approved: u8,
) -> *mut FfiResult {
    let host = match host_mut(host) {
        Some(host) => host,
        None => return null_err(),
    };
    let session = match host.session() {
        Ok(session) => session,
        Err(error) => return FfiResult::err(2, error).into_ptr(),
    };
    let decision = match approved {
        0 => ReviewDecision::Reject,
        2 => ReviewDecision::Timeout,
        _ => ReviewDecision::Approve,
    };
    match host.runtime.resolve_review(session, review_id, decision) {
        Ok(reply) => match host.complete(reply) {
            Ok(json) => FfiResult::ok(json).into_ptr(),
            Err(error) => FfiResult::err(2, error).into_ptr(),
        },
        Err(error) => FfiResult::err(3, error.to_string()).into_ptr(),
    }
}

/// 显式重新打开模块会话（`OPEN_APP`）。返回 `{"kind":"opened"}`。
///
/// 切换到指定模块（`module_id` 为 null/空时重开当前 App）。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`]；`module_id` 必须是以 NUL 结尾的字符串或 null。
#[no_mangle]
pub unsafe extern "C" fn chain_host_open_app(
    host: *mut ChainHost,
    module_id: *const c_char,
) -> *mut FfiResult {
    let host = match host_mut(host) {
        Some(host) => host,
        None => return null_err(),
    };
    let requested = if module_id.is_null() {
        None
    } else {
        match CStr::from_ptr(module_id).to_str() {
            Ok(text) if !text.is_empty() => Some(text.to_string()),
            Ok(_) => None,
            Err(_) => return FfiResult::err(1, "module id is not valid utf-8".into()).into_ptr(),
        }
    };
    let opened = match requested {
        Some(module) => host.open(&module),
        None => host.reopen(),
    };
    match opened {
        Ok(()) => FfiResult::ok("{\"kind\":\"opened\"}".into()).into_ptr(),
        Err(error) => FfiResult::err(2, error).into_ptr(),
    }
}

/// 本机账户派生（`LocalCommand::DeriveAccount`）。返回
/// `{"kind":"local","payload":"<hex>"}`，payload 是
/// `{"address":"…","public_key":"<hex>"}` 的 UTF-8 JSON；模块拒绝时 payload 为空。
///
/// 使用独立临时会话执行派生，不切换或关闭当前活动的 BLE 协议会话，
/// 因此在多帧分片收集（`OperationState::Collecting`）期间调用也不会打断收包。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`]；`module_id` 必须以 NUL 结尾。
#[no_mangle]
pub unsafe extern "C" fn chain_host_derive_account(
    host: *mut ChainHost,
    module_id: *const c_char,
    account_profile_index: u32,
    address_index: u32,
) -> *mut FfiResult {
    let host = match host_mut(host) {
        Some(host) => host,
        None => return null_err(),
    };
    if host.runtime.pending_reviews() > 0 {
        return FfiResult::err(4, "a review is pending".into()).into_ptr();
    }
    let requested = if module_id.is_null() {
        return FfiResult::err(1, "null module id".into()).into_ptr();
    } else {
        match CStr::from_ptr(module_id).to_str() {
            Ok(text) if !text.is_empty() => text.to_string(),
            Ok(_) => return FfiResult::err(1, "empty module id".into()).into_ptr(),
            Err(_) => return FfiResult::err(1, "module id is not valid utf-8".into()).into_ptr(),
        }
    };
    let (temp_session, _) = match host.runtime.open_app(&requested) {
        Ok(pair) => pair,
        Err(error) => return FfiResult::err(2, error.to_string()).into_ptr(),
    };
    let command = LocalCommand::DeriveAccount {
        account_profile_index: account_profile_index as u16,
        address_index,
    };
    let result = host.runtime.submit_local(temp_session, 1, command);
    host.runtime
        .close(temp_session, chain_app_api::CancelReason::HostShutdown);
    match result {
        Ok(reply) => FfiResult::ok(render_reply(&reply)).into_ptr(),
        Err(error) => FfiResult::err(3, error.to_string()).into_ptr(),
    }
}

/// 切换当前绑定的金库 ID：清空旧金库密钥、作废全部待批准请求、重置会话并重开活动 App。
///
/// 切换后 `FrozenApproval` 将绑定到新的 `vault_id`；调用方应随后通过
/// [`chain_host_set_seed`] 注入新金库的 seed。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`] 或 [`chain_host_new_empty`]；
/// `vault_id` 必须是以 NUL 结尾的非空 UTF-8 字符串。
#[no_mangle]
pub unsafe extern "C" fn chain_host_switch_vault(
    host: *mut ChainHost,
    vault_id: *const c_char,
) -> *mut FfiResult {
    let host = match host_mut(host) {
        Some(host) => host,
        None => return null_err(),
    };
    let vault_id = if vault_id.is_null() {
        return FfiResult::err(1, "null vault id".into()).into_ptr();
    } else {
        match CStr::from_ptr(vault_id).to_str() {
            Ok(text) if !text.is_empty() => text.to_string(),
            Ok(_) => return FfiResult::err(1, "empty vault id".into()).into_ptr(),
            Err(_) => return FfiResult::err(1, "vault id is not valid utf-8".into()).into_ptr(),
        }
    };
    host.keys.clear_active_seed();
    host.seen_ur_request_ids.clear();
    host.runtime.switch_vault(vault_id.clone());
    host.sessions.clear();
    if let Err(error) = host.reopen() {
        return FfiResult::err(2, error).into_ptr();
    }
    let json = format!(
        "{{\"kind\":\"vault_switched\",\"vault\":\"{}\"}}",
        json_escape(&vault_id)
    );
    FfiResult::ok(json).into_ptr()
}

/// 锁定：清空 seed 并作废所有待批准请求。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`]，且仍指向同一个宿主。
#[no_mangle]
pub unsafe extern "C" fn chain_host_lock(host: *mut ChainHost) -> *mut FfiResult {
    let host = match host_mut(host) {
        Some(host) => host,
        None => return null_err(),
    };
    host.keys.clear();
    host.seen_ur_request_ids.clear();
    host.runtime.lock();
    if let Err(error) = host.reopen() {
        return FfiResult::err(2, error).into_ptr();
    }
    FfiResult::ok("{\"kind\":\"locked\"}".into()).into_ptr()
}

/// 将 `open_ledger_ur::EthSignRequest` 编码为 `chain-app-ethereum` `Wire::Ur` 二进制封装。
///
/// 不依赖 `chain-app-ethereum` crate 常量，因此 `--no-default-features --features wasm`
/// 纯 WASM 模式也能直接编译并通过 WASM 沙箱执行。
fn encode_eth_ur_envelope(request: &open_ledger_ur::EthSignRequest) -> Result<Vec<u8>, String> {
    const UR_ENVELOPE_VERSION: u8 = 1;
    const UR_FLAG_HAS_CHAIN_ID: u8 = 0x01;
    const UR_FLAG_HAS_ADDRESS: u8 = 0x02;

    let path = request.path_u32().map_err(|e| e.to_string())?;
    let path_len = u8::try_from(path.len()).map_err(|_| "derivation path too long".to_string())?;
    let data_len =
        u32::try_from(request.sign_data.len()).map_err(|_| "sign-data too large".to_string())?;
    let data_type =
        u8::try_from(request.data_type).map_err(|_| "invalid UR data-type".to_string())?;

    let mut flags = 0u8;
    if request.chain_id.is_some() {
        flags |= UR_FLAG_HAS_CHAIN_ID;
    }
    if request.address.is_some() {
        flags |= UR_FLAG_HAS_ADDRESS;
    }

    let mut out = Vec::with_capacity(3 + 4 + 20 + 1 + path.len() * 4 + 4 + request.sign_data.len());
    out.push(UR_ENVELOPE_VERSION);
    out.push(data_type);
    out.push(flags);
    if let Some(chain_id) = request.chain_id {
        out.extend_from_slice(&chain_id.to_be_bytes());
    }
    if let Some(address) = request.address {
        out.extend_from_slice(&address);
    }
    out.push(path_len);
    for component in path {
        out.extend_from_slice(&component.to_be_bytes());
    }
    out.extend_from_slice(&data_len.to_be_bytes());
    out.extend_from_slice(&request.sign_data);
    Ok(out)
}

/// 提交完整的 Keystone `eth-sign-request` CBOR（十六进制）到 `ChainHost`（T-032）。
///
/// 强制执行：
/// - I15.2：必须携带 16 字节 `request-id`（不再用 `[0u8; 16]` 静默兜底），并在当前解锁会话内去重；
/// - I1 / D-016：经 `Wire::Ur` 路由进 `openledger.ethereum` 生成统一 `ReviewDocument` 与 `SignPlan`，
///   后续经 `chain_host_resolve` 在 `HostKeyService` + `ApprovalCoordinator` 内完成签名。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`] 或 [`chain_host_new_empty`]；`cbor_hex` 必须以 NUL 结尾。
#[no_mangle]
pub unsafe extern "C" fn chain_host_submit_ur(
    host: *mut ChainHost,
    cbor_hex: *const c_char,
) -> *mut FfiResult {
    let Some(host) = host_mut(host) else {
        return null_err();
    };
    let cbor = if cbor_hex.is_null() {
        return FfiResult::err(1, "null cbor".into()).into_ptr();
    } else {
        match CStr::from_ptr(cbor_hex).to_str().map(hex::decode) {
            Ok(Ok(bytes)) => bytes,
            _ => return FfiResult::err(1, "cbor is not valid hex".into()).into_ptr(),
        }
    };
    let request = match open_ledger_ur::EthSignRequest::from_cbor(&cbor) {
        Ok(req) => req,
        Err(error) => return FfiResult::err(1, error.to_string()).into_ptr(),
    };
    let Some(request_id) = request.request_id else {
        return FfiResult::err(1, "missing request-id".into()).into_ptr();
    };
    if let Some(expected_xfp) = request.xfp {
        let seed = match host.keys.seed() {
            Ok(seed) => seed,
            Err(error) => return FfiResult::err(3, error.to_string()).into_ptr(),
        };
        let actual_xfp = match open_ledger_ur::master_fingerprint(&seed) {
            Ok(fp) => fp,
            Err(error) => return FfiResult::err(3, error.to_string()).into_ptr(),
        };
        if actual_xfp != expected_xfp {
            return FfiResult::err(6, "request master fingerprint does not match active wallet".into())
                .into_ptr();
        }
    }
    if host.seen_ur_request_ids.contains(&request_id) {
        return FfiResult::err(5, "duplicate request-id".into()).into_ptr();
    }
    if host.runtime.pending_reviews() > 0 {
        return FfiResult::err(4, "a review is pending".into()).into_ptr();
    }
    if host.active.as_deref() != Some(MODULE_ID) {
        if let Err(error) = host.open(MODULE_ID) {
            return FfiResult::err(2, error).into_ptr();
        }
    }
    let envelope = match encode_eth_ur_envelope(&request) {
        Ok(bytes) => bytes,
        Err(error) => return FfiResult::err(1, error).into_ptr(),
    };
    let session = match host.session() {
        Ok(session) => session,
        Err(error) => return FfiResult::err(2, error).into_ptr(),
    };
    match host.runtime.submit_wire(session, Wire::Ur, envelope) {
        Ok(reply) => {
            if matches!(reply, RuntimeReply::Review { .. }) {
                host.seen_ur_request_ids.insert(request_id);
            }
            match host.complete(reply) {
                Ok(json) => FfiResult::ok(json).into_ptr(),
                Err(error) => FfiResult::err(2, error).into_ptr(),
            }
        }
        Err(error) => FfiResult::err(3, error.to_string()).into_ptr(),
    }
}

/// 清空当前会话的 QR `request-id` 去重表（I9 / I15.2：超时或会话重置时调用）。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`] 或 [`chain_host_new_empty`]。
#[no_mangle]
pub unsafe extern "C" fn chain_host_clear_ur_dedup(host: *mut ChainHost) -> *mut FfiResult {
    let Some(host) = host_mut(host) else {
        return null_err();
    };
    host.seen_ur_request_ids.clear();
    FfiResult::ok("{\"kind\":\"ur_dedup_cleared\"}".into()).into_ptr()
}

/// 按任意合法路径派生账户（返回 `{"address":"…","public_key":"<hex>"}`），
/// 直接使用 Rust 侧 `HostKeyService` 持有的 seed，私钥在 Rust 内零化，永不回传 Dart（T-034）。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`] 或 [`chain_host_new_empty`]；`chain` 与 `path` 必须以 NUL 结尾。
#[no_mangle]
pub unsafe extern "C" fn chain_host_derive_account_by_path(
    host: *mut ChainHost,
    chain: *const c_char,
    path: *const c_char,
) -> *mut FfiResult {
    let Some(host) = host_mut(host) else {
        return null_err();
    };
    let chain = match crate::cstr_to_str(chain) {
        Some(s) if !s.is_empty() => s,
        _ => return FfiResult::err(1, "invalid chain".into()).into_ptr(),
    };
    let path = match crate::cstr_to_str(path) {
        Some(s) if !s.is_empty() => s,
        _ => return FfiResult::err(1, "invalid path".into()).into_ptr(),
    };
    let seed = match host.keys.seed() {
        Ok(seed) => seed,
        Err(error) => return FfiResult::err(3, error.to_string()).into_ptr(),
    };
    match crate::derive_account_by_path_from_seed(chain, seed.as_slice(), path) {
        Ok((address, pubkey)) => {
            let json = format!(
                "{{\"address\":\"{}\",\"public_key\":\"{}\"}}",
                json_escape(&address),
                hex::encode(pubkey),
            );
            FfiResult::ok(json).into_ptr()
        }
        Err(error) => FfiResult::from_chain_error(error).into_ptr(),
    }
}

/// 受控 PIN 门控私钥导出（ADR-011 §3 / T-034）：使用 `HostKeyService` 持有的 seed
/// 在 Rust 内派生并按链编码，原始私钥在 Rust 内零化，只回传编码后的可导入字符串。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`] 或 [`chain_host_new_empty`]；`chain` 与 `path` 必须以 NUL 结尾。
#[no_mangle]
pub unsafe extern "C" fn chain_host_export_private_key(
    host: *mut ChainHost,
    chain: *const c_char,
    path: *const c_char,
) -> *mut FfiResult {
    let Some(host) = host_mut(host) else {
        return null_err();
    };
    let chain = match crate::cstr_to_str(chain) {
        Some(s) if !s.is_empty() => s,
        _ => return FfiResult::err(1, "invalid chain".into()).into_ptr(),
    };
    let path = match crate::cstr_to_str(path) {
        Some(s) if !s.is_empty() => s,
        _ => return FfiResult::err(1, "invalid path".into()).into_ptr(),
    };
    let seed = match host.keys.seed() {
        Ok(seed) => seed,
        Err(error) => return FfiResult::err(3, error.to_string()).into_ptr(),
    };
    match crate::export_encoded_private_key_from_seed(chain, seed.as_slice(), path) {
        Ok(encoded) => FfiResult::ok(encoded).into_ptr(),
        Err(error) => FfiResult::from_chain_error(error).into_ptr(),
    }
}

/// 使用 `HostKeyService` 持有的活动金库 seed 派生的历史密钥加密签名历史 JSON（I10 / T-034）。
///
/// Dart 侧无需持有或传递明文 `seedHex`。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`] 或 [`chain_host_new_empty`]；`plaintext` 必须以 NUL 结尾。
#[no_mangle]
pub unsafe extern "C" fn chain_host_history_encrypt(
    host: *mut ChainHost,
    plaintext: *const c_char,
) -> *mut FfiResult {
    let Some(host) = host_mut(host) else {
        return null_err();
    };
    let plaintext = match crate::cstr_to_str(plaintext) {
        Some(s) => s,
        None => return null_err(),
    };
    let key = match host.keys.history_key() {
        Ok(key) => key,
        Err(error) => return FfiResult::err(3, error.to_string()).into_ptr(),
    };
    match open_ledger_crypto::pbkdf2_chacha20::chacha20_encrypt(plaintext.as_bytes(), &key) {
        Ok(out) => FfiResult::ok_hex(&out).into_ptr(),
        Err(error) => FfiResult::from_chain_error(open_ledger_biz::errors::ChainError::CryptoError(
            error,
        ))
        .into_ptr(),
    }
}

/// 使用 `HostKeyService` 持有的活动金库 seed 派生的历史密钥解密签名历史密文（I10 / T-034）。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`] 或 [`chain_host_new_empty`]；`cipher_hex` 必须以 NUL 结尾。
#[no_mangle]
pub unsafe extern "C" fn chain_host_history_decrypt(
    host: *mut ChainHost,
    cipher_hex: *const c_char,
) -> *mut FfiResult {
    let Some(host) = host_mut(host) else {
        return null_err();
    };
    let data = match crate::cstr_to_hex(cipher_hex) {
        Some(v) => v,
        None => return null_err(),
    };
    let key = match host.keys.history_key() {
        Ok(key) => key,
        Err(error) => return FfiResult::err(3, error.to_string()).into_ptr(),
    };
    match open_ledger_crypto::pbkdf2_chacha20::chacha20_decrypt(&data, &key) {
        Ok(plaintext) => match String::from_utf8(plaintext) {
            Ok(s) => FfiResult::ok(s).into_ptr(),
            Err(_) => FfiResult::err(99, "UTF-8 decode failed".into()).into_ptr(),
        },
        Err(error) => FfiResult::from_chain_error(open_ledger_biz::errors::ChainError::CryptoError(
            error,
        ))
        .into_ptr(),
    }
}

/// 将已解锁金库的秘密材料托管到 Rust `Zeroizing` 会话容器中（I5 / T-034）。
///
/// 锁定（`chain_host_lock`）或移除金库（`chain_host_remove_vault_session`）时确定性零化。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`] 或 [`chain_host_new_empty`]；字符串指针必须以 NUL 结尾。
#[no_mangle]
pub unsafe extern "C" fn chain_host_store_vault_session(
    host: *mut ChainHost,
    vault_id: *const c_char,
    seed_hex: *const c_char,
    mnemonic: *const c_char,
    passphrase: *const c_char,
) -> *mut FfiResult {
    let Some(host) = host_mut(host) else {
        return null_err();
    };
    let vault_id = match crate::cstr_to_str(vault_id) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => return FfiResult::err(1, "invalid vault id".into()).into_ptr(),
    };
    let seed = match crate::cstr_to_hex(seed_hex) {
        Some(v) if v.len() == 64 => v,
        _ => return FfiResult::err(1, "seed must be 64 bytes".into()).into_ptr(),
    };
    let mnemonic = crate::cstr_to_str(mnemonic).unwrap_or_default().to_string();
    let passphrase = crate::cstr_to_str(passphrase).unwrap_or_default().to_string();
    let was_locked = host.keys.locked();
    host.keys.store_vault(vault_id.clone(), seed, mnemonic, passphrase);
    if was_locked {
        host.seen_ur_request_ids.clear();
        host.runtime.switch_vault(vault_id);
        host.sessions.clear();
        if let Err(error) = host.reopen() {
            return FfiResult::err(2, error).into_ptr();
        }
    }
    FfiResult::ok("{\"kind\":\"vault_stored\"}".into()).into_ptr()
}

/// 切换活动金库到已托管在 Rust 会话中的 `vault_id`，不经过 Dart 传递 `seedHex`（I5 / T-034）。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`] 或 [`chain_host_new_empty`]；`vault_id` 必须以 NUL 结尾。
#[no_mangle]
pub unsafe extern "C" fn chain_host_activate_vault(
    host: *mut ChainHost,
    vault_id: *const c_char,
) -> *mut FfiResult {
    let Some(host) = host_mut(host) else {
        return null_err();
    };
    let vault_id = match crate::cstr_to_str(vault_id) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => return FfiResult::err(1, "invalid vault id".into()).into_ptr(),
    };
    if let Err(error) = host.keys.activate_vault(&vault_id) {
        return FfiResult::err(3, error.to_string()).into_ptr();
    }
    host.seen_ur_request_ids.clear();
    host.runtime.switch_vault(vault_id.clone());
    host.sessions.clear();
    if let Err(error) = host.reopen() {
        return FfiResult::err(2, error).into_ptr();
    }
    let json = format!(
        "{{\"kind\":\"vault_activated\",\"vault\":\"{}\"}}",
        json_escape(&vault_id)
    );
    FfiResult::ok(json).into_ptr()
}

/// 从 Rust 会话中移除单个金库并确定性零化其秘密材料（I5 / T-034）。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`] 或 [`chain_host_new_empty`]；`vault_id` 必须以 NUL 结尾。
#[no_mangle]
pub unsafe extern "C" fn chain_host_remove_vault_session(
    host: *mut ChainHost,
    vault_id: *const c_char,
) -> *mut FfiResult {
    let Some(host) = host_mut(host) else {
        return null_err();
    };
    let vault_id = match crate::cstr_to_str(vault_id) {
        Some(s) if !s.is_empty() => s,
        _ => return FfiResult::err(1, "invalid vault id".into()).into_ptr(),
    };
    host.keys.remove_vault(vault_id);
    FfiResult::ok("{\"kind\":\"vault_removed\"}".into()).into_ptr()
}

/// 备份验证（ADR-011 §5 / T-034）：在 Rust 侧直接比对重算结果，Dart 无需读取助记词或 passphrase。
///
/// `mode`：
/// - `"mnemonic"`：`input_a` = 用户输入的助记词，`input_b` = ETH 派生路径，`expected` = 金库 ETH 地址（使用当前金库托管的 passphrase）；
/// - `"passphrase"`：`input_a` = 用户输入的 passphrase，`input_b` = ETH 派生路径，`expected` = 金库 ETH 地址（使用当前金库托管的助记词）；
/// - `"enigma"`：`input_a` = 由谜语+密码重算出的助记词（与当前金库托管的助记词逐词比对）。
///
/// 返回 `"match"` / `"mismatch"` / `"unavailable"`。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`] 或 [`chain_host_new_empty`]；各字符串指针必须以 NUL 结尾或为 null。
#[no_mangle]
pub unsafe extern "C" fn chain_host_verify_backup(
    host: *mut ChainHost,
    mode: *const c_char,
    input_a: *const c_char,
    input_b: *const c_char,
    expected: *const c_char,
) -> *mut FfiResult {
    let Some(host) = host_mut(host) else {
        return null_err();
    };
    let mode = match crate::cstr_to_str(mode) {
        Some(s) => s,
        None => return FfiResult::ok("unavailable".into()).into_ptr(),
    };
    let Ok((vault_mnemonic, vault_passphrase)) = host.keys.active_vault_mnemonic_passphrase() else {
        return FfiResult::ok("unavailable".into()).into_ptr();
    };
    let input_a = crate::cstr_to_str(input_a).unwrap_or_default();
    let input_b = crate::cstr_to_str(input_b).unwrap_or_default();
    let expected = crate::cstr_to_str(expected).unwrap_or_default();

    let status = match mode {
        "mnemonic" => {
            if !open_ledger_biz::mnemonic::validate(input_a) {
                "mismatch"
            } else {
                match open_ledger_crypto::bip39::mnemonic_to_seed(input_a, &vault_passphrase) {
                    Ok(seed) => {
                        let seed = zeroize::Zeroizing::new(seed);
                        match open_ledger_biz::eth::derive_address(seed.as_slice(), input_b) {
                            Ok(addr) if addr == expected => "match",
                            Ok(_) => "mismatch",
                            Err(_) => "unavailable",
                        }
                    }
                    Err(_) => "unavailable",
                }
            }
        }
        "passphrase" => {
            if vault_mnemonic.is_empty() {
                "unavailable"
            } else {
                match open_ledger_crypto::bip39::mnemonic_to_seed(&vault_mnemonic, input_a) {
                    Ok(seed) => {
                        let seed = zeroize::Zeroizing::new(seed);
                        match open_ledger_biz::eth::derive_address(seed.as_slice(), input_b) {
                            Ok(addr) if addr == expected => "match",
                            Ok(_) => "mismatch",
                            Err(_) => "unavailable",
                        }
                    }
                    Err(_) => "unavailable",
                }
            }
        }
        "enigma" => {
            if vault_mnemonic.is_empty() {
                "unavailable"
            } else {
                let a: Vec<&str> = input_a.split_whitespace().collect();
                let b: Vec<&str> = vault_mnemonic.split_whitespace().collect();
                if a == b { "match" } else { "mismatch" }
            }
        }
        _ => "unavailable",
    };
    FfiResult::ok(status.into()).into_ptr()
}

/// 使用 `HostKeyService` 持有的活动金库 seed 构造 Keystone `crypto-account` /
/// `crypto-multi-accounts` 同步码帧（T-034），无需 Dart 传递明文 `seedHex`。
///
/// # Safety
/// `host` 必须来自 [`chain_host_new`] 或 [`chain_host_new_empty`]；`path` 必须以 NUL 结尾。
#[no_mangle]
pub unsafe extern "C" fn chain_host_encode_crypto_account(
    host: *mut ChainHost,
    path: *const c_char,
    count: u32,
    account_level: u32,
    fragment_len: u32,
) -> *mut FfiResult {
    let Some(host) = host_mut(host) else {
        return null_err();
    };
    let path = match crate::cstr_to_str(path) {
        Some(text) if !text.is_empty() => text,
        _ => return FfiResult::err(1, "null account path".into()).into_ptr(),
    };
    let seed = match host.keys.seed() {
        Ok(seed) => seed,
        Err(error) => return FfiResult::err(3, error.to_string()).into_ptr(),
    };
    let count = if count == 0 { 1 } else { count as usize };
    let multi_accounts = account_level != 0;
    let built = if multi_accounts {
        open_ledger_ur::build_multi_accounts(seed.as_slice(), "Open Ledger", "1.0.4")
            .map(|cbor| (cbor, Vec::new()))
    } else {
        open_ledger_ur::build_crypto_account_code(seed.as_slice(), path, count)
            .map(|code| (code.cbor, code.addresses))
    };
    let (cbor, addresses) = match built {
        Ok(pair) => pair,
        Err(error) => return FfiResult::from_chain_error(error).into_ptr(),
    };
    let ur_type = if multi_accounts {
        open_ledger_ur::MULTI_ACCOUNTS_TYPE
    } else {
        "crypto-account"
    };
    match open_ledger_ur::encode_frames(ur_type, &cbor, fragment_len as usize) {
        Ok(frames) => {
            let frames_json: Vec<String> = frames
                .iter()
                .map(|frame| format!("\"{}\"", json_escape(frame)))
                .collect();
            let list: Vec<String> = addresses
                .iter()
                .map(|address| format!("\"0x{}\"", hex::encode(address)))
                .collect();
            let first = addresses
                .first()
                .map(|a| format!("\"0x{}\"", hex::encode(a)))
                .unwrap_or_else(|| "null".into());
            FfiResult::ok(format!(
                "{{\"frames\":[{}],\"address\":{},\"addresses\":[{}],\"path\":\"{}\"}}",
                frames_json.join(","),
                first,
                list.join(","),
                json_escape(path),
            ))
            .into_ptr()
        }
        Err(error) => FfiResult::from_chain_error(error).into_ptr(),
    }
}

#[cfg(test)]
#[allow(dead_code)]
mod tests {
    use std::ffi::CString;

    use super::*;

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
                            abandon abandon abandon abandon abandon about";
    /// 协议响应里的地址是 40 字符 ASCII，不带 `0x`（与官方 app-ethereum 一致）。
    #[cfg(feature = "eth")]
    const EXPECTED_ADDRESS: &str = "9858EfFD232B4033E47d90003D41EC34EcaEda94";

    fn seed_hex() -> String {
        hex::encode(open_ledger_crypto::bip39::mnemonic_to_seed(MNEMONIC, "").unwrap())
    }

    /// 与真机基线一致的 GET_PUBLIC_KEY（P1=0x00, 无路径）。
    #[cfg(feature = "eth")]
    fn get_public_key() -> Vec<u8> {
        vec![0xE0, 0x02, 0x00, 0x00, 0x00]
    }

    fn call(host: *mut ChainHost, apdu: &[u8]) -> String {
        let hex_apdu = CString::new(hex::encode(apdu)).unwrap();
        unsafe {
            let result = chain_host_submit(host, hex_apdu.as_ptr());
            assert!(!result.is_null());
            let result_ref = &*result;
            assert_eq!(result_ref.error_code, 0, "{}", error_msg(result_ref));
            let data = CStr::from_ptr(result_ref.data).to_str().unwrap().to_string();
            crate::types::free_ffi_result(result);
            data
        }
    }

    fn error_msg(result: &FfiResult) -> String {
        if result.error_msg.is_null() {
            return String::new();
        }
        unsafe { CStr::from_ptr(result.error_msg).to_string_lossy().into_owned() }
    }

    fn set_seed(host: *mut ChainHost, seed: &str) {
        let text = CString::new(seed).unwrap();
        unsafe {
            let result = chain_host_set_seed(host, text.as_ptr());
            let result_ref = &*result;
            assert_eq!(result_ref.error_code, 0, "{}", error_msg(result_ref));
            crate::types::free_ffi_result(result);
        }
    }

    fn emit_payload(json: &str) -> Vec<u8> {
        let marker = "\"payload\":\"";
        let start = json.find(marker).expect("emit payload") + marker.len();
        let rest = &json[start..];
        let end = rest.find('"').expect("payload end");
        hex::decode(&rest[..end]).unwrap()
    }

    #[cfg(feature = "eth")]
    #[test]
    fn returns_the_same_address_as_the_device_baseline() {
        let host = chain_host_new();
        assert!(!host.is_null());
        set_seed(host, &seed_hex());

        let json = call(host, &get_public_key());
        assert!(json.starts_with("{\"kind\":\"emit\""), "{json}");
        let payload = emit_payload(&json);
        // 0x41 | 65B 公钥 | 长度 | ASCII 地址 | 90 00
        assert_eq!(payload[0], 0x41);
        let address_len = payload[66] as usize;
        let address = std::str::from_utf8(&payload[67..67 + address_len]).unwrap();
        assert_eq!(address, EXPECTED_ADDRESS);
        assert_eq!(&payload[payload.len() - 2..], &[0x90, 0x00]);

        unsafe { chain_host_free(host) };
    }

    #[cfg(feature = "eth")]
    #[test]
    fn locked_host_answers_security_status_instead_of_a_key() {
        let host = chain_host_new();
        assert!(!host.is_null());

        let json = call(host, &get_public_key());
        let payload = emit_payload(&json);
        assert_eq!(payload, vec![0x6F, 0x00]);

        unsafe { chain_host_free(host) };
    }

    #[cfg(feature = "eth")]
    #[test]
    fn confirmation_parks_a_review_and_rejection_returns_user_denied() {
        let host = chain_host_new();
        set_seed(host, &seed_hex());

        // P1=0x01 → 需要用户确认，宿主收到 review。
        let json = call(host, &[0xE0, 0x02, 0x01, 0x00, 0x00]);
        assert!(json.contains("\"kind\":\"review\""), "{json}");
        assert!(json.contains(EXPECTED_ADDRESS), "{json}");
        let review_id = json
            .split("\"review_id\":")
            .nth(1)
            .and_then(|rest| rest.split(',').next())
            .and_then(|id| id.parse::<u64>().ok())
            .expect("review id");

        unsafe {
            let result = chain_host_resolve(host, review_id, 0);
            let result_ref = &*result;
            assert_eq!(result_ref.error_code, 0, "{}", error_msg(result_ref));
            let data = CStr::from_ptr(result_ref.data).to_str().unwrap().to_string();
            crate::types::free_ffi_result(result);
            assert_eq!(emit_payload(&data), vec![0x69, 0x85]);
            chain_host_free(host);
        }
    }

    #[cfg(feature = "eth")]
    #[test]
    fn unknown_ins_is_rejected_by_the_module_not_by_the_adapter() {
        let host = chain_host_new();
        set_seed(host, &seed_hex());

        let json = call(host, &[0xE0, 0x0F, 0x00, 0x00, 0x00]);
        assert_eq!(emit_payload(&json), vec![0x6D, 0x00]);

        unsafe { chain_host_free(host) };
    }

    #[cfg(feature = "eth")]
    #[test]
    fn chain_code_is_only_appended_for_p2_one() {
        let host = chain_host_new();
        set_seed(host, &seed_hex());

        let plain = emit_payload(&call(host, &[0xE0, 0x02, 0x00, 0x00, 0x00]));
        let extended = emit_payload(&call(host, &[0xE0, 0x02, 0x00, 0x01, 0x00]));
        assert_eq!(extended.len(), plain.len() + 32);

        unsafe { chain_host_free(host) };
    }

    #[test]
    fn path_formatting_keeps_hardened_markers() {
        assert_eq!(
            format_path(&[0x8000_002C, 0x8000_003C, 0x8000_0000, 0, 7]),
            "m/44'/60'/0'/0/7"
        );
    }

    #[cfg(feature = "btc")]
    #[test]
    fn bitcoin_app_opens_and_returns_a_p2wpkh_address() {
        let host = chain_host_new();
        assert!(!host.is_null());
        set_seed(host, &seed_hex());

        open_module(host, BTC_MODULE_ID);

        let payload = emit_payload(&call(host, &bitcoin_address_request()));
        assert_eq!(&payload[payload.len() - 2..], &[0x90, 0x00]);
        let address = std::str::from_utf8(&payload[..payload.len() - 2]).unwrap();

        let seed = open_ledger_crypto::bip39::mnemonic_to_seed(MNEMONIC, "").unwrap();
        let expected = open_ledger_biz::btc::derive_address(&seed, "m/84'/0'/0'/0/0").unwrap();
        assert_eq!(address, expected);
        assert!(address.starts_with("bc1q"), "{address}");

        unsafe { chain_host_free(host) };
    }

    /// 四种地址格式各走一遍宿主：确保 P2 映射与官方 app 一致。
    #[cfg(feature = "btc")]
    #[test]
    fn bitcoin_host_answers_all_four_address_formats() {
        let host = chain_host_new();
        assert!(!host.is_null());
        set_seed(host, &seed_hex());
        open_module(host, BTC_MODULE_ID);
        let seed = hex::decode(seed_hex()).unwrap();

        let cases: [(u8, &str); 4] = [
            (0x00, "m/44'/0'/0'/0/0"),
            (0x01, "m/49'/0'/0'/0/0"),
            (0x02, "m/84'/0'/0'/0/0"),
            (0x04, "m/86'/0'/0'/0/0"),
        ];
        for (p2, path) in cases {
            let mut data = vec![5u8];
            let purpose: u32 = path[2..4].parse().unwrap();
            for component in [0x8000_0000 + purpose, 0x8000_0000, 0x8000_0000, 0, 0] {
                data.extend_from_slice(&component.to_be_bytes());
            }
            let mut request = vec![0xE1, 0x40, 0x00, p2, data.len() as u8];
            request.extend_from_slice(&data);
            let payload = emit_payload(&call(host, &request));
            let address = std::str::from_utf8(&payload[..payload.len() - 2]).unwrap();
            assert_eq!(
                address,
                open_ledger_biz::btc::derive_address(&seed, path).unwrap(),
                "path {path}"
            );
        }

        unsafe { chain_host_free(host) };
    }

    /// 宿主必须自己完成 taproot tweak 与 Schnorr 签名。
    fn default_path() -> Vec<u32> {
        vec![0x8000_002C, 0x8000_003C, 0x8000_0000, 0, 0]
    }

    fn authorization() -> SignAuthorization {
        SignAuthorization {
            review_id: 1,
            epoch: 1,
            vault: "default".into(),
            module_id: MODULE_ID.into(),
            module_version: "0.1.0".into(),
            operation_id: 7,
        }
    }

    fn prehash(digest: [u8; 32]) -> SignOperation {
        SignOperation {
            operation_id: 7,
            derivation_scheme: DerivationScheme::Bip32Secp256k1,
            curve: Curve::Secp256k1,
            path: default_path(),
            scheme: SignScheme::EcdsaPrehash {
                digest_len: 32,
                low_s: true,
            },
            input: digest.to_vec(),
            public_parameters: Vec::new(),
        }
    }

    fn personal_digest(message: &[u8]) -> [u8; 32] {
        let mut payload = Vec::new();
        payload.extend_from_slice(
            format!("\x19Ethereum Signed Message:\n{}", message.len()).as_bytes(),
        );
        payload.extend_from_slice(message);
        open_ledger_crypto::keccak256::hash(&payload)
    }

    #[test]
    fn signing_matches_the_legacy_personal_message_path() {
        let keys = HostKeyService::new();
        keys.set_seed(hex::decode(seed_hex()).unwrap());

        let message = b"Hello Open Ledger App";
        let signature = keys
            .sign(&authorization(), &prehash(personal_digest(message)))
            .unwrap();

        // 密钥服务只回 r||s + recovery id；v 由模块按协议拼。
        assert_eq!(signature.bytes.len(), 64);
        let recovery = signature.recovery_id.expect("recovery id");
        assert!(recovery <= 1);

        // RFC6979 确定性：同一私钥/消息必须与旧 Dart 路径逐字节一致。
        let seed = hex::decode(seed_hex()).unwrap();
        let private_key = open_ledger_biz::hdkey::derive_secp256k1_private_key(
            &seed,
            "m/44'/60'/0'/0/0",
        )
        .unwrap();
        let legacy = open_ledger_biz::eth::sign_personal_message(&private_key, message).unwrap();
        assert_eq!(legacy[0], 27 + recovery);
        assert_eq!(&legacy[1..], &signature.bytes[..]);
    }

    #[test]
    fn signing_is_refused_while_locked() {
        let keys = HostKeyService::new();
        let error = keys
            .sign(&authorization(), &prehash(personal_digest(b"hi")))
            .unwrap_err();
        assert!(matches!(error, HostError::Unavailable(_)), "{error:?}");
    }

    #[test]
    fn signing_rejects_non_sha256_digests_and_other_schemes() {
        let keys = HostKeyService::new();
        keys.set_seed(hex::decode(seed_hex()).unwrap());

        let mut short = prehash([0u8; 32]);
        short.scheme = SignScheme::EcdsaPrehash {
            digest_len: 20,
            low_s: true,
        };
        short.input = vec![0u8; 20];
        assert!(keys.sign(&authorization(), &short).is_err());
    }

    #[test]
    fn ed25519_signing_matches_the_legacy_solana_path() {
        let keys = HostKeyService::new();
        keys.set_seed(hex::decode(seed_hex()).unwrap());

        let path = vec![0x8000_002C, 0x8000_01F5, 0x8000_0000, 0x8000_0000];
        let operation = SignOperation {
            operation_id: 9,
            derivation_scheme: DerivationScheme::Slip10Ed25519,
            curve: Curve::Ed25519,
            path: path.clone(),
            scheme: SignScheme::Ed25519Message,
            input: b"solana message".to_vec(),
            public_parameters: Vec::new(),
        };
        let signature = keys.sign(&authorization(), &operation).unwrap();
        assert_eq!(signature.bytes.len(), 64);
        assert!(signature.recovery_id.is_none());

        let seed = hex::decode(seed_hex()).unwrap();
        let private_key = open_ledger_biz::hdkey::derive_ed25519_private_key(
            &seed,
            "m/44'/501'/0'/0'",
        )
        .unwrap();
        let legacy = open_ledger_biz::solana::sign_message(&private_key, b"solana message").unwrap();
        assert_eq!(signature.bytes, legacy);

        // 独立验签：ed25519-dalek 对同一条消息验证通过。
        let public_key = open_ledger_crypto::ed25519::public_key_bytes(&private_key).unwrap();
        let verifying =
            ed25519_dalek::VerifyingKey::from_bytes(&public_key.try_into().unwrap()).unwrap();
        let sig = ed25519_dalek::Signature::from_slice(&signature.bytes).unwrap();
        verifying.verify_strict(b"solana message", &sig).unwrap();
    }

    fn open_module(host: *mut ChainHost, module: &str) {
        let text = CString::new(module).unwrap();
        unsafe {
            let result = chain_host_open_app(host, text.as_ptr());
            let result_ref = &*result;
            assert_eq!(result_ref.error_code, 0, "{}", error_msg(result_ref));
            crate::types::free_ffi_result(result);
        }
    }

    fn path_with(components: &[u32]) -> Vec<u8> {
        let mut out = vec![components.len() as u8];
        for component in components {
            out.extend_from_slice(&component.to_be_bytes());
        }
        out
    }

    fn solana_path() -> Vec<u8> {
        path_with(&[0x8000_002C, 0x8000_01F5, 0x8000_0000, 0x8000_0000])
    }

    fn sui_path() -> Vec<u8> {
        path_with(&[
            0x8000_002C,
            0x8000_0310,
            0x8000_0000,
            0x8000_0000,
            0x8000_0000,
        ])
    }

    fn tron_path() -> Vec<u8> {
        path_with(&[0x8000_002C, 0x8000_00C3, 0x8000_0000, 0, 0])
    }

    fn apdu(cla: u8, ins: u8, data: &[u8]) -> Vec<u8> {
        let mut out = vec![cla, ins, 0x00, 0x00, data.len() as u8];
        out.extend_from_slice(data);
        out
    }

    #[cfg(feature = "sol")]
    #[test]
    fn solana_module_returns_the_bare_pubkey_and_signs_after_approval() {
        let host = chain_host_new();
        assert!(!host.is_null());
        set_seed(host, &seed_hex());
        open_module(host, SOL_MODULE_ID);

        let payload = emit_payload(&call(host, &apdu(0xE0, 0x05, &solana_path())));
        assert_eq!(payload.len(), 34);
        assert_eq!(&payload[32..], &[0x90, 0x00]);

        let seed = hex::decode(seed_hex()).unwrap();
        let private_key =
            open_ledger_biz::hdkey::derive_ed25519_private_key(&seed, "m/44'/501'/0'/0'").unwrap();
        let public_key = open_ledger_crypto::ed25519::public_key_bytes(&private_key).unwrap();
        assert_eq!(&payload[..32], public_key.as_slice());

        // 单块签名：先挂审阅，批准后返回 64 字节签名。
        let message = b"host-level solana message";
        let mut data = solana_path();
        data.extend_from_slice(message);
        let json = call(host, &apdu(0xE0, 0x06, &data));
        assert!(json.contains("\"kind\":\"review\""), "{json}");
        let review_id = json
            .split("\"review_id\":")
            .nth(1)
            .and_then(|rest| rest.split(',').next())
            .and_then(|id| id.parse::<u64>().ok())
            .expect("review id");
        unsafe {
            let result = chain_host_resolve(host, review_id, 1);
            let result_ref = &*result;
            assert_eq!(result_ref.error_code, 0, "{}", error_msg(result_ref));
            let data = CStr::from_ptr(result_ref.data).to_str().unwrap().to_string();
            crate::types::free_ffi_result(result);
            let signature = emit_payload(&data);
            assert_eq!(signature.len(), 66);
            let expected =
                open_ledger_crypto::ed25519::sign(&private_key, message).unwrap();
            assert_eq!(&signature[..64], expected.as_slice());
            chain_host_free(host);
        }
    }

    #[cfg(feature = "sui")]
    #[test]
    fn sui_module_returns_the_sui_address() {
        let host = chain_host_new();
        set_seed(host, &seed_hex());
        open_module(host, SUI_MODULE_ID);

        // 官方 `app-sui`：CLA 0x00 + Block Protocol；路径分量是小端。
        let mut param = vec![5u8];
        for component in [
            0x8000_002Cu32,
            0x8000_0310,
            0x8000_0000,
            0x8000_0000,
            0x8000_0000,
        ] {
            param.extend_from_slice(&component.to_le_bytes());
        }
        let mut blocks: std::collections::HashMap<Vec<u8>, Vec<u8>> = Default::default();
        let mut last = [0u8; 32];
        for chunk in param.chunks(180).collect::<Vec<_>>().into_iter().rev() {
            let mut block = last.to_vec();
            block.extend_from_slice(chunk);
            last = open_ledger_crypto::sha256::hash(&block);
            blocks.insert(last.to_vec(), block);
        }
        let first = last;

        let mut payload = vec![0u8];
        payload.extend_from_slice(&first);
        let mut request = apdu(0x00, 0x02, &payload);
        loop {
            let response = emit_payload(&call(host, &request));
            assert_eq!(&response[response.len() - 2..], &[0x90, 0x00]);
            match response[0] {
                0x02 => {
                    let block = blocks
                        .get(&response[1..33])
                        .expect("device asked for a known chunk");
                    let mut next = vec![0x01u8];
                    next.extend_from_slice(block);
                    request = apdu(0x00, 0x02, &next);
                }
                0x01 => {
                    let body = &response[1..response.len() - 2];
                    let key_len = body[0] as usize;
                    assert_eq!(key_len, 32);
                    let addr_len = body[1 + key_len] as usize;
                    assert_eq!(addr_len, 32);
                    let address = format!(
                        "0x{}",
                        hex::encode(&body[2 + key_len..2 + key_len + addr_len])
                    );
                    let seed = hex::decode(seed_hex()).unwrap();
                    let expected =
                        open_ledger_biz::sui::derive_address(&seed, "m/44'/784'/0'/0'/0'")
                            .unwrap();
                    assert_eq!(address, expected);
                    break;
                }
                other => panic!("unexpected LedgerToHost instruction {other:#x}"),
            }
        }

        unsafe { chain_host_free(host) };
    }

    #[cfg(feature = "tron")]
    #[test]
    fn tron_module_returns_the_address_and_signs_a_hash() {
        let host = chain_host_new();
        set_seed(host, &seed_hex());
        open_module(host, TRON_MODULE_ID);

        let payload = emit_payload(&call(host, &apdu(0xE0, 0x02, &tron_path())));
        assert_eq!(payload[0], 65);
        let addr_len = payload[66] as usize;
        let address = std::str::from_utf8(&payload[67..67 + addr_len]).unwrap();
        let seed = hex::decode(seed_hex()).unwrap();
        let expected =
            open_ledger_biz::tron::derive_address(&seed, "m/44'/195'/0'/0/0").unwrap();
        assert_eq!(address, expected);

        // 0x05：路径 + 32 字节摘要 → 审阅 → 批准 → r||s||v(0/1)。
        let mut data = tron_path();
        data.extend_from_slice(&[0x11u8; 32]);
        let json = call(host, &apdu(0xE0, 0x05, &data));
        assert!(json.contains("\"kind\":\"review\""), "{json}");
        let review_id = json
            .split("\"review_id\":")
            .nth(1)
            .and_then(|rest| rest.split(',').next())
            .and_then(|id| id.parse::<u64>().ok())
            .expect("review id");
        unsafe {
            let result = chain_host_resolve(host, review_id, 1);
            let result_ref = &*result;
            assert_eq!(result_ref.error_code, 0, "{}", error_msg(result_ref));
            let rendered = CStr::from_ptr(result_ref.data).to_str().unwrap().to_string();
            crate::types::free_ffi_result(result);
            let signature = emit_payload(&rendered);
            assert_eq!(signature.len(), 67);
            assert!(signature[64] <= 1);
            assert_eq!(&signature[65..], &[0x90, 0x00]);
        }

        unsafe { chain_host_free(host) };
    }

    /// `chain_host_derive_account` 的英文注释见导出函数。
    fn derive_account(host: *mut ChainHost, module: &str, index: u32) -> String {
        let text = CString::new(module).unwrap();
        let json = unsafe {
            let result = chain_host_derive_account(host, text.as_ptr(), 0, index);
            assert!(!result.is_null());
            let result_ref = &*result;
            assert_eq!(result_ref.error_code, 0, "{}", error_msg(result_ref));
            let data = CStr::from_ptr(result_ref.data).to_str().unwrap().to_string();
            crate::types::free_ffi_result(result);
            data
        };
        let marker = "\"payload\":\"";
        let start = json.find(marker).expect("local payload") + marker.len();
        let end = json[start..].find('"').expect("payload end") + start;
        let payload = hex::decode(&json[start..end]).expect("payload hex");
        let text = String::from_utf8(payload).expect("payload utf-8");
        text.split("\"address\":\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("address")
            .to_string()
    }

    #[cfg(all(
        feature = "eth",
        feature = "btc",
        feature = "sol",
        feature = "tron",
        feature = "sui"
    ))]
    #[test]
    fn local_account_derivation_matches_every_chain_library() {
        let host = chain_host_new();
        set_seed(host, &seed_hex());
        let seed = hex::decode(seed_hex()).unwrap();

        assert_eq!(
            derive_account(host, MODULE_ID, 0),
            open_ledger_biz::eth::derive_address(&seed, "m/44'/60'/0'/0/0").unwrap()
        );
        assert_eq!(
            derive_account(host, BTC_MODULE_ID, 0),
            open_ledger_biz::btc::derive_address(&seed, "m/84'/0'/0'/0/0").unwrap()
        );
        assert_eq!(
            derive_account(host, SOL_MODULE_ID, 0),
            open_ledger_biz::solana::derive_address(&seed, "m/44'/501'/0'/0'").unwrap()
        );
        assert_eq!(
            derive_account(host, TRON_MODULE_ID, 0),
            open_ledger_biz::tron::derive_address(&seed, "m/44'/195'/0'/0/0").unwrap()
        );
        assert_eq!(
            derive_account(host, SUI_MODULE_ID, 0),
            open_ledger_biz::sui::derive_address(&seed, "m/44'/784'/0'/0'/0'").unwrap()
        );

        // 账户号必须落在各链约定的路径段上。
        assert_eq!(
            derive_account(host, MODULE_ID, 1),
            open_ledger_biz::eth::derive_address(&seed, "m/44'/60'/0'/0/1").unwrap()
        );
        assert_eq!(
            derive_account(host, SOL_MODULE_ID, 1),
            open_ledger_biz::solana::derive_address(&seed, "m/44'/501'/1'/0'").unwrap()
        );
        assert_eq!(
            derive_account(host, SUI_MODULE_ID, 1),
            open_ledger_biz::sui::derive_address(&seed, "m/44'/784'/1'/0'/0'").unwrap()
        );

        unsafe { chain_host_free(host) };
    }

    fn review_id(json: &str) -> u64 {
        json.split("\"review_id\":")
            .nth(1)
            .and_then(|rest| rest.split(',').next())
            .and_then(|id| id.parse::<u64>().ok())
            .expect("review id")
    }

    fn resolve_review(host: *mut ChainHost, review_id: u64, approve: bool) -> String {
        unsafe {
            let result = chain_host_resolve(host, review_id, u8::from(approve));
            assert!(!result.is_null());
            let result_ref = &*result;
            assert_eq!(result_ref.error_code, 0, "{}", error_msg(result_ref));
            let data = CStr::from_ptr(result_ref.data).to_str().unwrap().to_string();
            crate::types::free_ffi_result(result);
            data
        }
    }

    /// `E1 40`，P1=0（不确认地址），P2=2（bech32），data = m/84'/0'/0'/0/0。
    fn bitcoin_address_request() -> Vec<u8> {
        let mut data = vec![5u8];
        for component in [0x8000_0054u32, 0x8000_0000, 0x8000_0000, 0, 0] {
            data.extend_from_slice(&component.to_be_bytes());
        }
        let mut out = vec![0xE1, 0x40, 0x00, 0x02, data.len() as u8];
        out.extend_from_slice(&data);
        out
    }

    fn solana_sign_request() -> Vec<u8> {
        let mut data = solana_path();
        data.extend_from_slice(b"host-level solana message");
        apdu(0xE0, 0x06, &data)
    }

    fn tron_sign_request() -> Vec<u8> {
        let mut data = tron_path();
        data.extend_from_slice(&[0x11u8; 32]);
        apdu(0xE0, 0x05, &data)
    }

    /// 同一串真实 APDU 分别喂给「直连模块」和「编码后模块」的宿主，
    /// 断言两条链路逐字节一致：这说明 Event/Effect 的线格式足以承载全部流量。
    #[cfg(all(
        feature = "eth",
        feature = "btc",
        feature = "sol",
        feature = "tron",
        feature = "sui"
    ))]
    #[test]
    fn serialised_module_boundary_matches_the_direct_path() {
        let direct = chain_host_new();
        assert!(!direct.is_null());
        let encoded = Box::into_raw(Box::new(ChainHost::new_encoded().expect("encoded host")));
        set_seed(direct, &seed_hex());
        set_seed(encoded, &seed_hex());

        // (要切换的模块, APDU, 是否在挂起审阅后批准)
        let steps: Vec<(Option<&str>, Vec<u8>, Option<bool>)> = vec![
            (None, get_public_key(), None),
            (None, vec![0xE0, 0x02, 0x01, 0x00, 0x00], Some(true)),
            (Some(BTC_MODULE_ID), bitcoin_address_request(), None),
            (Some(SOL_MODULE_ID), apdu(0xE0, 0x05, &solana_path()), None),
            (Some(SOL_MODULE_ID), solana_sign_request(), Some(true)),
            (Some(TRON_MODULE_ID), apdu(0xE0, 0x02, &tron_path()), None),
            (Some(TRON_MODULE_ID), tron_sign_request(), Some(true)),
            (Some(SUI_MODULE_ID), apdu(0x07, 0x02, &sui_path()), None),
        ];

        for (module, request, approve) in steps {
            if let Some(module) = module {
                open_module(direct, module);
                open_module(encoded, module);
            }
            let expected = call(direct, &request);
            let actual = call(encoded, &request);
            assert_eq!(
                actual,
                expected,
                "module {module:?} apdu {}",
                hex::encode(&request)
            );

            if let Some(approve) = approve {
                let expected_id = review_id(&expected);
                assert_eq!(review_id(&actual), expected_id);
                assert_eq!(
                    resolve_review(encoded, expected_id, approve),
                    resolve_review(direct, expected_id, approve)
                );
            }
        }

        // 本机账户派生走 LocalRequest，同样要能跨边界。
        assert_eq!(
            derive_account(encoded, BTC_MODULE_ID, 3),
            derive_account(direct, BTC_MODULE_ID, 3)
        );

        unsafe {
            chain_host_free(direct);
            chain_host_free(encoded);
        }
    }

    #[test]
    fn list_apps_returns_schema_and_compiled_chains() {
        let json = unsafe {
            let result = chain_host_list_apps(ptr::null_mut());
            assert!(!result.is_null());
            let result_ref = &*result;
            assert_eq!(result_ref.error_code, 0, "{}", error_msg(result_ref));
            let data = CStr::from_ptr(result_ref.data).to_str().unwrap().to_string();
            crate::types::free_ffi_result(result);
            data
        };
        assert!(json.starts_with("{\"schema_version\":1,\"apps\":["), "{json}");
        assert!(json.ends_with("]}"), "{json}");

        let expected = [
            (cfg!(feature = "eth"), "ethereum"),
            (cfg!(feature = "btc"), "bitcoin"),
            (cfg!(feature = "sol"), "solana"),
            (cfg!(feature = "tron"), "tron"),
            (cfg!(feature = "sui"), "sui"),
            (cfg!(feature = "near"), "near"),
            (cfg!(feature = "ton"), "ton"),
        ];
        for (enabled, chain_id) in expected {
            let needle = format!("\"chain_id\":\"{chain_id}\"");
            assert_eq!(
                json.contains(&needle),
                enabled,
                "feature mismatch for {chain_id}: {json}"
            );
        }
        for (enabled, chain_id) in [
            (cfg!(feature = "near"), "near"),
            (cfg!(feature = "ton"), "ton"),
        ] {
            if enabled {
                let start = json.find(&format!("\"chain_id\":\"{chain_id}\"")).unwrap();
                let entry = &json[start..];
                let end = entry.find('}').unwrap();
                assert!(
                    entry[..end].contains("\"private_key_export\":null"),
                    "{chain_id}: {json}"
                );
            }
        }
    }

    #[test]
    fn app_json_uses_json_null_for_missing_chain_and_escapes_strings() {
        let descriptor = chain_app_api::AppDescriptor {
            module_id: "test\"id".into(),
            module_version: "1.0.0".into(),
            api_version: chain_app_api::API_VERSION,
            review_schema_version: 1,
            storage_schema_version: 1,
            chain: None,
            protocol_profiles: Vec::new(),
            account_profiles: Vec::new(),
            requested_capabilities: CapabilitySet::default(),
        };
        let json = app_json(descriptor);
        assert!(json.contains("\"module_id\":\"test\\\"id\""), "{json}");
        assert!(
            json.contains("\"public_key_format\":null,\"private_key_export\":null"),
            "{json}"
        );
    }

    #[cfg(feature = "wasm")]
    #[test]
    fn empty_host_rejects_bad_wasm_and_loads_valid_guest_module() {
        use chain_app_api::manifest::{AccountProfile, ProtocolProfile};

        let host = chain_host_new_empty();
        assert!(!host.is_null());

        // 1. 空指针 / 零长度 / 非法字节均返回明确错误，不崩溃。
        unsafe {
            let empty_res = chain_host_load_wasm(host, ptr::null(), 0);
            assert_ne!((*empty_res).error_code, 0);
            crate::types::free_ffi_result(empty_res);

            let invalid = [0x00u8, 0x01, 0x02];
            let bad_res = chain_host_load_wasm(host, invalid.as_ptr(), invalid.len());
            assert_ne!((*bad_res).error_code, 0);
            crate::types::free_ffi_result(bad_res);
        }

        // 2. 构造最小 WAT 链模块验证 L2 装载与 `chain_host_list_apps(host)`。
        let descriptor = chain_app_api::AppDescriptor {
            module_id: "openledger.wasm_smoke".into(),
            module_version: "0.1.0".into(),
            api_version: chain_app_api::API_VERSION,
            review_schema_version: 1,
            storage_schema_version: 1,
            chain: Some(chain_app_api::ChainMetadata {
                chain_id: "smoke".into(),
                native_ticker: "SMK".into(),
                icon_key: "smoke".into(),
                public_key_format: chain_app_api::PublicKeyFormat::Ed25519_32,
                private_key_export: None,
            }),
            protocol_profiles: vec![ProtocolProfile {
                name: "Smoke".into(),
                version: "1.0".into(),
                wire: Wire::LedgerApdu,
                supported: vec!["smoke".into()],
                unsupported: Vec::new(),
                vector_sources: Vec::new(),
            }],
            account_profiles: vec![AccountProfile {
                network: "Smoke".into(),
                account_type: "ed25519".into(),
                default_path: "m/44'/0'/0'/0'".into(),
                account_segment_index: 3,
                account_segment_hardened: true,
                derivation_scheme: DerivationScheme::Slip10Ed25519,
                curve: Curve::Ed25519,
            }],
            requested_capabilities: CapabilitySet::default(),
        };
        let desc_bytes = chain_app_api::wire::encode(&descriptor);
        let open_ok = chain_app_api::wire::encode(&Ok::<(), chain_app_api::AppError>(()));
        let emit_ok = chain_app_api::wire::encode(&Ok::<chain_app_api::Effect, chain_app_api::AppError>(
            chain_app_api::Effect::Emit {
                wire: Wire::LedgerApdu,
                exchange_id: 1,
                payload: vec![0x90, 0x00],
                state: OperationState::Final,
            },
        ));
        let hex_lit = |bytes: &[u8]| -> String {
            bytes.iter().map(|b| format!("\\{b:02x}")).collect()
        };
        let pack = |p: u32, l: u32| -> i64 { (((p as u64) << 32) | (l as u64)) as i64 };
        let wat = format!(
            r#"(module
                (memory (export "memory") 1)
                (global $heap (mut i32) (i32.const 4096))
                (data (i32.const 64) "{desc_hex}")
                (data (i32.const 512) "{open_hex}")
                (data (i32.const 600) "{emit_hex}")
                (func (export "ol_alloc") (param $len i32) (result i32)
                    (local $p i32)
                    (local.set $p (global.get $heap))
                    (global.set $heap (i32.add (local.get $p) (local.get $len)))
                    (local.get $p)
                )
                (func (export "ol_dealloc") (param i32 i32))
                (func (export "ol_describe") (result i64) (i64.const {desc_packed}))
                (func (export "ol_open") (param i32 i32) (result i64) (i64.const {open_packed}))
                (func (export "ol_step") (param i32 i32) (result i64) (i64.const {emit_packed}))
                (func (export "ol_close") (param i32 i32))
            )"#,
            desc_hex = hex_lit(&desc_bytes),
            open_hex = hex_lit(&open_ok),
            emit_hex = hex_lit(&emit_ok),
            desc_packed = pack(64, desc_bytes.len() as u32),
            open_packed = pack(512, open_ok.len() as u32),
            emit_packed = pack(600, emit_ok.len() as u32),
        );
        let wasm = wat::parse_str(&wat).unwrap();

        unsafe {
            let load_res = chain_host_load_wasm(host, wasm.as_ptr(), wasm.len());
            assert_eq!((*load_res).error_code, 0, "{}", error_msg(&*load_res));
            let load_json = CStr::from_ptr((*load_res).data).to_str().unwrap().to_string();
            crate::types::free_ffi_result(load_res);
            assert!(load_json.contains("openledger.wasm_smoke"), "{load_json}");

            let list_res = chain_host_list_apps(host);
            assert_eq!((*list_res).error_code, 0, "{}", error_msg(&*list_res));
            let list_json = CStr::from_ptr((*list_res).data).to_str().unwrap().to_string();
            crate::types::free_ffi_result(list_res);
            assert!(list_json.contains("\"chain_id\":\"smoke\""), "{list_json}");
        }

        // 在空宿主装载后调用 set_seed 与 submit 必须完整走通 `90 00`。
        set_seed(host, &seed_hex());
        assert_eq!(emit_payload(&call(host, &[0x00, 0x00, 0x00, 0x00, 0x00])), vec![0x90, 0x00]);

        unsafe { chain_host_free(host) };
    }

    #[cfg(feature = "eth")]
    fn eth_personal_sign_chunks(part1: &[u8], part2: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let total_len = (part1.len() + part2.len()) as u32;
        let mut first_data = vec![5u8];
        for component in [0x8000_002Cu32, 0x8000_003C, 0x8000_0000, 0, 0] {
            first_data.extend_from_slice(&component.to_be_bytes());
        }
        first_data.extend_from_slice(&total_len.to_be_bytes());
        first_data.extend_from_slice(part1);

        let mut chunk1 = vec![0xE0, 0x08, 0x00, 0x00, first_data.len() as u8];
        chunk1.extend_from_slice(&first_data);

        let mut chunk2 = vec![0xE0, 0x08, 0x80, 0x00, part2.len() as u8];
        chunk2.extend_from_slice(part2);

        (chunk1, chunk2)
    }

    fn switch_vault(host: *mut ChainHost, vault_id: &str) -> String {
        let text = CString::new(vault_id).unwrap();
        unsafe {
            let result = chain_host_switch_vault(host, text.as_ptr());
            assert!(!result.is_null());
            let result_ref = &*result;
            assert_eq!(result_ref.error_code, 0, "{}", error_msg(result_ref));
            let data = CStr::from_ptr(result_ref.data).to_str().unwrap().to_string();
            crate::types::free_ffi_result(result);
            data
        }
    }

    /// T-031 #1：超时/顶替/取消同步通知宿主拒绝 pending review 后，下一笔 APDU
    /// 无需切链或重锁即可直接成功（不再永久 `RuntimeError::Busy`）。
    #[cfg(feature = "eth")]
    #[test]
    fn rejecting_parked_review_unblocks_next_apdu_without_reopen_or_lock() {
        let host = chain_host_new();
        set_seed(host, &seed_hex());

        // 1. 地址确认 review：未决期间提交新 APDU 返回 Busy。
        let review_json = call(host, &[0xE0, 0x02, 0x01, 0x00, 0x00]);
        assert!(review_json.contains("\"kind\":\"review\""), "{review_json}");
        let id = review_id(&review_json);

        let busy_hex = CString::new(hex::encode(get_public_key())).unwrap();
        unsafe {
            let busy = chain_host_submit(host, busy_hex.as_ptr());
            assert_ne!((*busy).error_code, 0, "pending review must reject new APDU");
            crate::types::free_ffi_result(busy);
        }

        // 模拟 Dart 侧超时/取消同步调用 `resolve(id, approved: false)`。
        let rejected = resolve_review(host, id, false);
        assert_eq!(emit_payload(&rejected), vec![0x69, 0x85]);

        // 不切链、不重锁，下一笔 APDU 立即成功。
        let next = emit_payload(&call(host, &get_public_key()));
        assert_eq!(&next[next.len() - 2..], &[0x90, 0x00]);

        // 2. 签名 review：同样在拒绝后立即恢复。
        let (chunk1, chunk2) = eth_personal_sign_chunks(b"hello ", b"world");
        assert_eq!(emit_payload(&call(host, &chunk1)), vec![0x90, 0x00]);
        let sign_review = call(host, &chunk2);
        assert!(sign_review.contains("\"kind\":\"review\""), "{sign_review}");
        let sign_id = review_id(&sign_review);
        assert_eq!(emit_payload(&resolve_review(host, sign_id, false)), vec![0x69, 0x85]);

        let after_sign = emit_payload(&call(host, &get_public_key()));
        assert_eq!(&after_sign[after_sign.len() - 2..], &[0x90, 0x00]);

        unsafe { chain_host_free(host) };
    }

    /// T-031 #2：BLE 多帧 `Collecting` 期间调用 `chain_host_derive_account`
    /// （跨链与同链）使用独立临时会话，不中断分片收集，也不篡改活动 App。
    #[cfg(all(feature = "eth", feature = "btc"))]
    #[test]
    fn derive_account_during_multiframe_collecting_does_not_disrupt_ble_session() {
        let host = chain_host_new();
        set_seed(host, &seed_hex());
        let seed = hex::decode(seed_hex()).unwrap();

        let (chunk1, chunk2) = eth_personal_sign_chunks(b"multi-frame ", b"collecting test");
        assert_eq!(emit_payload(&call(host, &chunk1)), vec![0x90, 0x00]);

        let active_before = unsafe { (*host).active.clone() };
        let session_before = unsafe { (*host).session().unwrap() };
        assert_eq!(active_before.as_deref(), Some(MODULE_ID));

        // 收集期间同时派生其他链（BTC）与当前链（ETH）的本机账户。
        assert_eq!(
            derive_account(host, BTC_MODULE_ID, 0),
            open_ledger_biz::btc::derive_address(&seed, "m/84'/0'/0'/0/0").unwrap()
        );
        assert_eq!(
            derive_account(host, MODULE_ID, 1),
            open_ledger_biz::eth::derive_address(&seed, "m/44'/60'/0'/0/1").unwrap()
        );

        // 活动 App 与 BLE 会话 ID 必须保持原样。
        assert_eq!(unsafe { (*host).active.as_deref() }, Some(MODULE_ID));
        assert_eq!(unsafe { (*host).session().unwrap() }, session_before);

        // 发送第二帧：分片收集继续完成并进入审阅，批准后返回 65B 签名 + 90 00。
        let review_json = call(host, &chunk2);
        assert!(review_json.contains("\"kind\":\"review\""), "{review_json}");
        let sig_reply = resolve_review(host, review_id(&review_json), true);
        let payload = emit_payload(&sig_reply);
        assert_eq!(payload.len(), 67);
        assert_eq!(&payload[65..], &[0x90, 0x00]);

        unsafe { chain_host_free(host) };
    }

    /// T-031 #3：`OperationState::Final` 不再无条件重建会话，连续命令复用同一
    /// `SessionId`；而显式 `open_app` / `lock` / `switch_vault` 仍会重置会话。
    #[cfg(feature = "eth")]
    #[test]
    fn final_operation_preserves_session_while_explicit_resets_reopen() {
        let host = chain_host_new();
        set_seed(host, &seed_hex());

        let s0 = unsafe { (*host).session().unwrap() };

        // 连续多笔 Final 命令（无审阅 + 地址确认 + 签名）均保留同一会话。
        assert_eq!(emit_payload(&call(host, &get_public_key())).last(), Some(&0x00));
        assert_eq!(unsafe { (*host).session().unwrap() }, s0);

        assert_eq!(emit_payload(&call(host, &get_public_key())).last(), Some(&0x00));
        assert_eq!(unsafe { (*host).session().unwrap() }, s0);

        let addr_review = call(host, &[0xE0, 0x02, 0x01, 0x00, 0x00]);
        let addr_reply = emit_payload(&resolve_review(host, review_id(&addr_review), true));
        assert_eq!(&addr_reply[addr_reply.len() - 2..], &[0x90, 0x00]);
        assert_eq!(unsafe { (*host).session().unwrap() }, s0);

        // 显式 OPEN_APP 重开会话。
        unsafe {
            let res = chain_host_open_app(host, ptr::null());
            assert_eq!((*res).error_code, 0, "{}", error_msg(&*res));
            crate::types::free_ffi_result(res);
        }
        let s1 = unsafe { (*host).session().unwrap() };
        assert_ne!(s1, s0);

        // 显式 lock 重开会话。
        unsafe {
            let res = chain_host_lock(host);
            assert_eq!((*res).error_code, 0, "{}", error_msg(&*res));
            crate::types::free_ffi_result(res);
        }
        let s2 = unsafe { (*host).session().unwrap() };
        assert_ne!(s2, s1);

        // 显式 switch_vault 重开会话。
        switch_vault(host, "vault-reset-check");
        let s3 = unsafe { (*host).session().unwrap() };
        assert_ne!(s3, s2);

        unsafe { chain_host_free(host) };
    }

    /// T-031 #4：`chain_host_switch_vault` 更新真实金库 ID、清旧密钥、作废旧审批并重开 App。
    #[cfg(feature = "eth")]
    #[test]
    fn switch_vault_binds_real_vault_and_invalidates_prior_approvals() {
        let host = chain_host_new();
        assert_eq!(unsafe { (*host).runtime.vault() }, "default");

        // 非法入参（null / 空字符串）必须报错。
        unsafe {
            let null_res = chain_host_switch_vault(host, ptr::null());
            assert_eq!((*null_res).error_code, 1);
            crate::types::free_ffi_result(null_res);

            let empty = CString::new("").unwrap();
            let empty_res = chain_host_switch_vault(host, empty.as_ptr());
            assert_eq!((*empty_res).error_code, 1);
            crate::types::free_ffi_result(empty_res);
        }

        let switched_a = switch_vault(host, "vault-alpha");
        assert!(switched_a.contains("\"kind\":\"vault_switched\""), "{switched_a}");
        assert!(switched_a.contains("\"vault\":\"vault-alpha\""), "{switched_a}");
        assert_eq!(unsafe { (*host).runtime.vault() }, "vault-alpha");

        set_seed(host, &seed_hex());
        let review_json = call(host, &[0xE0, 0x02, 0x01, 0x00, 0x00]);
        let old_review = review_id(&review_json);
        assert_eq!(unsafe { (*host).runtime.pending_reviews() }, 1);

        // 切到 vault-beta：旧审批作废、旧 seed 清空、活动 App 重开。
        switch_vault(host, "vault-beta");
        assert_eq!(unsafe { (*host).runtime.vault() }, "vault-beta");
        assert_eq!(unsafe { (*host).runtime.pending_reviews() }, 0);
        assert!(unsafe { (*host).keys.locked() });

        unsafe {
            let stale = chain_host_resolve(host, old_review, 1);
            assert_ne!((*stale).error_code, 0, "stale review from prior vault must fail");
            crate::types::free_ffi_result(stale);
        }

        // 注入新 seed 后可正常在新金库下完成审批。
        set_seed(host, &seed_hex());
        assert_eq!(unsafe { (*host).runtime.vault() }, "vault-beta");
        let new_review = call(host, &[0xE0, 0x02, 0x01, 0x00, 0x00]);
        let reply = emit_payload(&resolve_review(host, review_id(&new_review), true));
        assert_eq!(&reply[reply.len() - 2..], &[0x90, 0x00]);

        unsafe { chain_host_free(host) };
    }

    #[cfg(feature = "eth")]
    fn cbor_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
        let len = bytes.len();
        if len < 24 {
            out.push(0x40 | (len as u8));
        } else if len <= 0xff {
            out.push(0x58);
            out.push(len as u8);
        } else {
            out.push(0x59);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        }
        out.extend_from_slice(bytes);
    }

    /// 构造标准 Keystone `eth-sign-request` dCBOR（路径固定 `m/44'/60'/0'/0/0`）。
    #[cfg(feature = "eth")]
    fn eth_sign_request_cbor(
        request_id: Option<[u8; 16]>,
        sign_data: &[u8],
        data_type: u8,
        chain_id: Option<u8>,
        address: Option<[u8; 20]>,
    ) -> Vec<u8> {
        let mut count = 3u8; // 2: sign_data, 3: data_type, 5: keypath
        if request_id.is_some() {
            count += 1;
        }
        if chain_id.is_some() {
            count += 1;
        }
        if address.is_some() {
            count += 1;
        }
        let mut out = vec![0xa0 | count];
        if let Some(id) = request_id {
            out.push(0x01); // key 1
            out.extend_from_slice(&[0xd8, 37]); // tag 37 (UUID)
            cbor_bytes(&mut out, &id);
        }
        out.push(0x02); // key 2: sign-data
        cbor_bytes(&mut out, sign_data);
        out.push(0x03); // key 3: data-type
        out.push(data_type);
        if let Some(cid) = chain_id {
            out.push(0x04); // key 4: chain-id
            if cid < 24 {
                out.push(cid);
            } else {
                out.push(0x18);
                out.push(cid);
            }
        }
        // key 5: tag 304 { 1: [44, true, 60, true, 0, true, 0, false, 0, false] }
        out.push(0x05);
        out.extend_from_slice(&[0xd9, 0x01, 0x30]); // tag 304
        out.push(0xa1); // map(1)
        out.push(0x01); // key 1: components
        out.extend_from_slice(&[
            0x8a, // array(10)
            0x18, 44, 0xf5, // 44, true
            0x18, 60, 0xf5, // 60, true
            0x00, 0xf5, // 0, true
            0x00, 0xf4, // 0, false
            0x00, 0xf4, // 0, false
        ]);
        if let Some(addr) = address {
            out.push(0x06); // key 6: address
            cbor_bytes(&mut out, &addr);
        }
        out
    }

    #[cfg(feature = "eth")]
    fn submit_ur(host: *mut ChainHost, cbor: &[u8]) -> Result<String, (i32, String)> {
        let hex_cbor = CString::new(hex::encode(cbor)).unwrap();
        unsafe {
            let result = chain_host_submit_ur(host, hex_cbor.as_ptr());
            assert!(!result.is_null());
            let view = &*result;
            let out = if view.error_code == 0 {
                Ok(CStr::from_ptr(view.data).to_str().unwrap().to_string())
            } else {
                Err((view.error_code, error_msg(view)))
            };
            crate::types::free_ffi_result(result);
            out
        }
    }

    /// T-032：`chain_host_submit_ur` + `chain_host_resolve` 走 `ChainHost` 审阅与签名，
    /// 无需传递 seedHex，且输出与 `EthSignRequest::sign` 逐字节一致。
    #[cfg(feature = "eth")]
    #[test]
    fn ur_submit_and_resolve_signs_through_chain_host_and_enforces_dedup() {
        let host = chain_host_new();
        set_seed(host, &seed_hex());

        let expected_addr: [u8; 20] = hex::decode(EXPECTED_ADDRESS).unwrap().try_into().unwrap();
        let req_id_1 = [0x11u8; 16];
        let cbor_msg = eth_sign_request_cbor(
            Some(req_id_1),
            b"Hello Keystone via ChainHost",
            3, // DATA_TYPE_PERSONAL_MESSAGE
            Some(1),
            Some(expected_addr),
        );

        // 1. 正常提交 → 返回 review，批准 → 65 字节 r||s||v，与独立签名向量逐字节一致。
        let review_json = submit_ur(host, &cbor_msg).expect("review");
        assert!(review_json.contains("\"kind\":\"review\""), "{review_json}");
        assert!(
            review_json.contains("Hello Keystone via ChainHost"),
            "{review_json}"
        );
        let sig = emit_payload(&resolve_review(host, review_id(&review_json), true));
        assert_eq!(sig.len(), 65);
        let seed_bytes = hex::decode(seed_hex()).unwrap();
        let ref_sig = open_ledger_ur::EthSignRequest::from_cbor(&cbor_msg)
            .unwrap()
            .sign(&seed_bytes)
            .unwrap()
            .signature;
        assert_eq!(sig.as_slice(), &ref_sig);

        // 2. I15.2：同一 request-id 在活跃会话内重放 → 拒绝（error_code == 5）。
        let (code, msg) = submit_ur(host, &cbor_msg).unwrap_err();
        assert_eq!(code, 5, "{msg}");
        assert!(msg.contains("duplicate request-id"), "{msg}");

        // 3. I15.2：缺失 request-id → 直接拒绝，不再用 [0u8; 16] 兜底。
        let cbor_no_id = eth_sign_request_cbor(None, b"no id", 3, Some(1), Some(expected_addr));
        let (code, msg) = submit_ur(host, &cbor_no_id).unwrap_err();
        assert_eq!(code, 1, "{msg}");
        assert!(msg.contains("missing request-id"), "{msg}");

        // 4. I15.1：地址不匹配 → 直接拒绝，不写入去重表、不挂起审阅。
        let req_id_bad_addr = [0x22u8; 16];
        let cbor_bad_addr = eth_sign_request_cbor(
            Some(req_id_bad_addr),
            b"wrong addr",
            3,
            Some(1),
            Some([0x99; 20]),
        );
        let (_, msg) = submit_ur(host, &cbor_bad_addr).unwrap_err();
        assert!(msg.contains("does not match"), "{msg}");
        assert_eq!(unsafe { (*host).runtime.pending_reviews() }, 0);

        // 4b. I15：keypath source-fingerprint (xfp) 不匹配 → 直接拒绝（error_code == 6）。
        let cbor_bad_xfp = {
            let mut out = vec![0xa4]; // map(4): 1, 2, 3, 5
            out.push(0x01);
            out.extend_from_slice(&[0xd8, 37]);
            cbor_bytes(&mut out, &[0x33u8; 16]);
            out.push(0x02);
            cbor_bytes(&mut out, b"wrong xfp");
            out.push(0x03);
            out.push(3);
            out.push(0x05);
            out.extend_from_slice(&[0xd9, 0x01, 0x30]); // tag 304
            out.push(0xa2); // map(2): 1=components, 2=source-fingerprint
            out.push(0x01);
            out.extend_from_slice(&[
                0x8a, 0x18, 44, 0xf5, 0x18, 60, 0xf5, 0x00, 0xf5, 0x00, 0xf4, 0x00, 0xf4,
            ]);
            out.push(0x02);
            cbor_bytes(&mut out, &[0xde, 0xad, 0xbe, 0xef]);
            out
        };
        let (code, msg) = submit_ur(host, &cbor_bad_xfp).unwrap_err();
        assert_eq!(code, 6, "{msg}");
        assert!(msg.contains("master fingerprint"), "{msg}");
        assert_eq!(unsafe { (*host).runtime.pending_reviews() }, 0);

        // 5. 超时清空去重表（chain_host_clear_ur_dedup）→ 同一 request-id 可重新受理。
        unsafe {
            let res = chain_host_clear_ur_dedup(host);
            assert_eq!((*res).error_code, 0, "{}", error_msg(&*res));
            crate::types::free_ffi_result(res);
        }
        let review_after_clear = submit_ur(host, &cbor_msg).expect("review after clear");
        // 拒绝该审阅应清空挂起状态，但保留去重记录。
        let rejected = emit_payload(&resolve_review(
            host,
            review_id(&review_after_clear),
            false,
        ));
        assert!(rejected.is_empty());
        assert_eq!(submit_ur(host, &cbor_msg).unwrap_err().0, 5);

        // 6. 锁定后清空去重表 → 重新解锁后可受理。
        unsafe {
            let res = chain_host_lock(host);
            assert_eq!((*res).error_code, 0, "{}", error_msg(&*res));
            crate::types::free_ffi_result(res);
        }
        set_seed(host, &seed_hex());
        let review_after_lock = submit_ur(host, &cbor_msg).expect("review after lock");
        let _ = resolve_review(host, review_id(&review_after_lock), false);

        // 7. 切金库后清空去重表 → 注入新 seed 后可受理。
        switch_vault(host, "vault-qr-2");
        set_seed(host, &seed_hex());
        let review_after_switch = submit_ur(host, &cbor_msg).expect("review after switch");
        let _ = resolve_review(host, review_id(&review_after_switch), false);

        unsafe { chain_host_free(host) };
    }

    #[test]
    fn t034_custom_path_derivation_and_export_and_history_and_vault_session() {
        let host = Box::into_raw(Box::new(ChainHost::new_empty()));
        assert!(!host.is_null());

        let vault1 = CString::new("vault-1").unwrap();
        let vault2 = CString::new("vault-2").unwrap();
        let seed1 = CString::new(seed_hex()).unwrap();
        let seed2 = CString::new(hex::encode(
            open_ledger_crypto::bip39::mnemonic_to_seed(MNEMONIC, "second-pass").unwrap(),
        ))
        .unwrap();
        let mnemonic_c = CString::new(MNEMONIC).unwrap();
        let empty_c = CString::new("").unwrap();
        let pass2_c = CString::new("second-pass").unwrap();

        let take_ok = |res: *mut FfiResult| -> String {
            assert!(!res.is_null());
            let view = unsafe { &*res };
            assert_eq!(view.error_code, 0, "{}", error_msg(view));
            let s = unsafe { CStr::from_ptr(view.data).to_str().unwrap().to_string() };
            unsafe { crate::types::free_ffi_result(res) };
            s
        };
        let take_err = |res: *mut FfiResult| -> i32 {
            assert!(!res.is_null());
            let code = unsafe { (*res).error_code };
            assert_ne!(code, 0);
            unsafe { crate::types::free_ffi_result(res) };
            code
        };

        // 1. Store two vaults in Rust Zeroizing session.
        let _ = take_ok(unsafe {
            chain_host_store_vault_session(
                host,
                vault1.as_ptr(),
                seed1.as_ptr(),
                mnemonic_c.as_ptr(),
                empty_c.as_ptr(),
            )
        });
        let _ = take_ok(unsafe {
            chain_host_store_vault_session(
                host,
                vault2.as_ptr(),
                seed2.as_ptr(),
                mnemonic_c.as_ptr(),
                pass2_c.as_ptr(),
            )
        });

        // 2. Custom derivation path via ChainHost (no raw private key returned).
        let eth_c = CString::new("ethereum").unwrap();
        let custom_path = CString::new("m/44'/60'/2'/0/7").unwrap();
        let custom_json = take_ok(unsafe {
            chain_host_derive_account_by_path(host, eth_c.as_ptr(), custom_path.as_ptr())
        });
        assert!(custom_json.contains("\"address\":\"0x"), "{custom_json}");
        assert!(custom_json.contains("\"public_key\":\"04"), "{custom_json}");

        // 3. PIN-gated private key export via ChainHost (encoded string only).
        let std_eth_path = CString::new("m/44'/60'/0'/0/0").unwrap();
        let exported_eth = take_ok(unsafe {
            chain_host_export_private_key(host, eth_c.as_ptr(), std_eth_path.as_ptr())
        });
        assert!(exported_eth.starts_with("0x") && exported_eth.len() == 66);

        let btc_c = CString::new("bitcoin").unwrap();
        let btc_path = CString::new("m/84'/0'/0'/0/0").unwrap();
        let exported_btc = take_ok(unsafe {
            chain_host_export_private_key(host, btc_c.as_ptr(), btc_path.as_ptr())
        });
        assert!(exported_btc.starts_with('K') || exported_btc.starts_with('L'));

        // 4. History encrypt/decrypt via ChainHost matches legacy history_decrypt compatibility.
        let history_pt = CString::new("[{\"chain\":\"ethereum\",\"ok\":true}]").unwrap();
        let cipher_hex = take_ok(unsafe {
            chain_host_history_encrypt(host, history_pt.as_ptr())
        });
        let cipher_c = CString::new(cipher_hex.clone()).unwrap();
        let decrypted = take_ok(unsafe {
            chain_host_history_decrypt(host, cipher_c.as_ptr())
        });
        assert_eq!(decrypted, "[{\"chain\":\"ethereum\",\"ok\":true}]");

        // 5. Switch active vault via chain_host_activate_vault: vault-2 cannot decrypt vault-1 history.
        let _ = take_ok(unsafe { chain_host_activate_vault(host, vault2.as_ptr()) });
        let _ = take_err(unsafe { chain_host_history_decrypt(host, cipher_c.as_ptr()) });

        // 6. Backup verification on vault-2 (passphrase = "second-pass").
        let mode_pass = CString::new("passphrase").unwrap();
        let expected_v2_addr = CString::new(
            open_ledger_biz::eth::derive_address(
                &open_ledger_crypto::bip39::mnemonic_to_seed(MNEMONIC, "second-pass").unwrap(),
                "m/44'/60'/0'/0/0",
            )
            .unwrap(),
        )
        .unwrap();
        let match_res = take_ok(unsafe {
            chain_host_verify_backup(
                host,
                mode_pass.as_ptr(),
                pass2_c.as_ptr(),
                std_eth_path.as_ptr(),
                expected_v2_addr.as_ptr(),
            )
        });
        assert_eq!(match_res, "match");
        let wrong_pass = CString::new("wrong").unwrap();
        let mismatch_res = take_ok(unsafe {
            chain_host_verify_backup(
                host,
                mode_pass.as_ptr(),
                wrong_pass.as_ptr(),
                std_eth_path.as_ptr(),
                expected_v2_addr.as_ptr(),
            )
        });
        assert_eq!(mismatch_res, "mismatch");

        // 7. Keystone crypto-account export via ChainHost (no Dart seedHex).
        let account_qr = take_ok(unsafe {
            chain_host_encode_crypto_account(host, std_eth_path.as_ptr(), 1, 0, 0)
        });
        assert!(account_qr.contains("ur:crypto-account/"), "{account_qr}");

        // 8. Lock deterministically clears active seed + vault sessions.
        let _ = take_ok(unsafe { chain_host_lock(host) });
        let _ = take_err(unsafe {
            chain_host_derive_account_by_path(host, eth_c.as_ptr(), custom_path.as_ptr())
        });
        let _ = take_err(unsafe {
            chain_host_history_encrypt(host, history_pt.as_ptr())
        });
        let _ = take_err(unsafe { chain_host_activate_vault(host, vault1.as_ptr()) });

        unsafe { chain_host_free(host) };
    }
}
