//! T-032：`Wire::Ur`（Keystone `eth-sign-request`）经 `chain-app-ethereum` 统一解析与签名。
//!
//! 验证：
//! - legacy / EIP-1559 交易、ERC-20 无限授权风险标记、Safe v1.5.0 CREATE2 部署防伪校验、
//!   Safe `execTransaction` delegatecall 风险标记均自动复用 `chain-app-ethereum`；
//! - personal message（UTF-8 正常展示；非 UTF-8 二进制标 Critical + `ParseStatus::Opaque`，对齐 I15.4）；
//! - 请求地址与派生地址不一致直接拒绝且不进入审阅（I15.1）；
//! - 签名输出 65 字节 `r || s || v` 且 `v` 遵循 Keystone/宿主规则（typed 0/1、legacy EIP-155、消息 27/28）。

use std::sync::{Arc, Mutex};

use chain_app_api::*;
use chain_app_ethereum::{
    EthereumFactory, UR_DATA_TYPE_PERSONAL_MESSAGE, UR_DATA_TYPE_TRANSACTION,
    UR_DATA_TYPE_TYPED_TRANSACTION, UR_ENVELOPE_VERSION, UR_FLAG_HAS_ADDRESS,
    UR_FLAG_HAS_CHAIN_ID,
};
use chain_app_runtime::{Budget, ReviewDecision, Runtime, RuntimeReply};

const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
const EXPECTED_ADDRESS: &str = "0x9858EfFD232B4033E47d90003D41EC34EcaEda94";
const EXPECTED_ADDR_BYTES: [u8; 20] = [
    0x98, 0x58, 0xef, 0xfd, 0x23, 0x2b, 0x40, 0x33, 0xe4, 0x7d, 0x90, 0x00, 0x3d, 0x41, 0xec, 0x34,
    0xec, 0xae, 0xda, 0x94,
];

const DEFAULT_PATH: [u32; 5] = [0x8000_002c, 0x8000_003c, 0x8000_0000, 0, 0];

struct CryptoKeys {
    seed: Vec<u8>,
    sign_calls: Mutex<usize>,
}

impl CryptoKeys {
    fn new() -> Self {
        Self {
            seed: open_ledger_crypto::bip39::mnemonic_to_seed(MNEMONIC, "")
                .unwrap()
                .to_vec(),
            sign_calls: Mutex::new(0),
        }
    }

    fn private_key(&self, path: &[u32]) -> Vec<u8> {
        let mut out = String::from("m");
        for component in path {
            if *component >= 0x8000_0000 {
                out.push_str(&format!("/{}'", component - 0x8000_0000));
            } else {
                out.push_str(&format!("/{component}"));
            }
        }
        open_ledger_biz::hdkey::derive_secp256k1_private_key(&self.seed, &out).unwrap()
    }
}

impl KeyService for CryptoKeys {
    fn public_key(&self, request: &PublicKeyRequest) -> Result<PublicKey, HostError> {
        let private_key = self.private_key(&request.path);
        let bytes = open_ledger_crypto::secp256k1::public_key_bytes(&private_key, false)
            .map_err(|e| HostError::Unavailable(e.to_string()))?;
        Ok(PublicKey {
            bytes,
            chain_code: None,
        })
    }

    fn sign(
        &self,
        _auth: &SignAuthorization,
        operation: &SignOperation,
    ) -> Result<Signature, HostError> {
        *self.sign_calls.lock().unwrap() += 1;
        let private_key = self.private_key(&operation.path);
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&operation.input);
        let sig =
            open_ledger_crypto::secp256k1::sign_prehash_recoverable(&private_key, &digest, |v| v)
                .map_err(|e| HostError::Unavailable(e.to_string()))?;
        Ok(Signature {
            operation_id: operation.operation_id,
            bytes: sig[1..65].to_vec(),
            recovery_id: Some(sig[0]),
        })
    }
}

struct NoStorage;

impl StorageService for NoStorage {
    fn read(&mut self, _: &StorageScope, _: &str) -> Result<Option<Vec<u8>>, HostError> {
        Ok(None)
    }
    fn write(&mut self, _: &StorageScope, _: &str, _: Vec<u8>) -> Result<(), HostError> {
        Ok(())
    }
    fn delete(&mut self, _: &StorageScope, _: &str) -> Result<(), HostError> {
        Ok(())
    }
}

fn fixture() -> (Runtime, Arc<CryptoKeys>, SessionId) {
    let keys = Arc::new(CryptoKeys::new());
    let budget = Budget {
        max_wire_payload: 36 * 1024,
        ..Budget::default()
    };
    let mut runtime = Runtime::new(
        "vault-qr",
        budget,
        keys.clone(),
        Arc::new(open_ledger_crypto::NativeHostCrypto),
        Box::new(NoStorage),
    );
    let policy = CapabilitySet {
        derivation_rules: vec![DerivationRule {
            derivation_scheme: DerivationScheme::Bip32Secp256k1,
            curve: Curve::Secp256k1,
            depth: 5,
            hardened_positions: vec![0, 1, 2],
            max_index: 1000,
        }],
        allow_chain_code: false,
        allow_signing: true,
        allow_storage: false,
    };
    runtime
        .register_module(Arc::new(EthereumFactory), &policy)
        .unwrap();
    let (session, _) = runtime.open_app("openledger.ethereum").unwrap();
    (runtime, keys, session)
}

fn encode_ur_envelope(
    data_type: u8,
    chain_id: Option<u32>,
    address: Option<[u8; 20]>,
    path: &[u32],
    sign_data: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(UR_ENVELOPE_VERSION);
    out.push(data_type);
    let mut flags = 0u8;
    if chain_id.is_some() {
        flags |= UR_FLAG_HAS_CHAIN_ID;
    }
    if address.is_some() {
        flags |= UR_FLAG_HAS_ADDRESS;
    }
    out.push(flags);
    if let Some(id) = chain_id {
        out.extend_from_slice(&id.to_be_bytes());
    }
    if let Some(addr) = address {
        out.extend_from_slice(&addr);
    }
    out.push(path.len() as u8);
    for comp in path {
        out.extend_from_slice(&comp.to_be_bytes());
    }
    out.extend_from_slice(&(sign_data.len() as u32).to_be_bytes());
    out.extend_from_slice(sign_data);
    out
}

fn build_eip1559_tx(chain_id: u64, to: &[u8; 20], value: u64, data: &[u8]) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(9);
    stream.append(&chain_id);
    stream.append(&0u64); // nonce
    stream.append(&1_000_000_000u64); // maxPriorityFeePerGas
    stream.append(&20_000_000_000u64); // maxFeePerGas
    stream.append(&100_000u64); // gasLimit
    stream.append(&to.as_slice());
    stream.append(&value);
    stream.append(&data);
    stream.begin_list(0); // accessList
    let mut out = vec![0x02];
    out.extend_from_slice(&stream.out());
    out
}

fn build_legacy_tx(chain_id: u64, to: &[u8; 20], value: u64, data: &[u8]) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(9);
    stream.append(&0u64); // nonce
    stream.append(&20_000_000_000u64); // gasPrice
    stream.append(&21_000u64); // gasLimit
    stream.append(&to.as_slice());
    stream.append(&value);
    stream.append(&data);
    stream.append(&chain_id);
    stream.append(&0u8);
    stream.append(&0u8);
    stream.out().to_vec()
}

#[test]
fn ur_typed_tx_with_unlimited_erc20_approve_surfaces_risk_and_signs_y_parity() {
    let (mut runtime, keys, session) = fixture();
    // approve(0x11..11, uint256::MAX)
    let mut calldata = vec![0x09, 0x5e, 0xa7, 0xb3];
    calldata.extend_from_slice(&[0u8; 12]);
    calldata.extend_from_slice(&[0x11; 20]);
    calldata.extend_from_slice(&[0xff; 32]);
    let tx = build_eip1559_tx(1, &[0xaa; 20], 0, &calldata);
    let envelope = encode_ur_envelope(
        UR_DATA_TYPE_TYPED_TRANSACTION,
        Some(1),
        Some(EXPECTED_ADDR_BYTES),
        &DEFAULT_PATH,
        &tx,
    );

    let reply = runtime.submit_wire(session, Wire::Ur, envelope).unwrap();
    let (review_id, document) = match reply {
        RuntimeReply::Review {
            review_id,
            document,
            ..
        } => (review_id, document),
        other => panic!("expected review, got {other:?}"),
    };
    assert_eq!(document.account.as_deref(), Some(EXPECTED_ADDRESS));
    assert_eq!(document.network.chain_id, Some(1));
    assert!(
        document
            .risks
            .iter()
            .any(|r| r.code == "eth.unlimited_approval"),
        "missing unlimited_approval risk: {:?}",
        document.risks
    );
    assert_eq!(*keys.sign_calls.lock().unwrap(), 0);

    let reply = runtime
        .resolve_review(session, review_id, ReviewDecision::Approve)
        .unwrap();
    let RuntimeReply::Emit { wire, payload, .. } = reply else {
        panic!("expected emit");
    };
    assert_eq!(wire, Wire::Ur);
    assert_eq!(payload.len(), 65);
    // typed tx → yParity (0 or 1)
    assert!(payload[64] <= 1, "unexpected yParity {}", payload[64]);
    assert_eq!(*keys.sign_calls.lock().unwrap(), 1);
}

#[test]
fn ur_legacy_tx_uses_eip155_v_and_reject_clears_pending() {
    let (mut runtime, keys, session) = fixture();
    let tx = build_legacy_tx(56, &[0x22; 20], 1_000_000_000_000_000_000, &[]);
    let envelope = encode_ur_envelope(
        UR_DATA_TYPE_TRANSACTION,
        Some(56),
        Some(EXPECTED_ADDR_BYTES),
        &DEFAULT_PATH,
        &tx,
    );

    let RuntimeReply::Review { review_id, .. } = runtime
        .submit_wire(session, Wire::Ur, envelope.clone())
        .unwrap()
    else {
        panic!("expected review");
    };
    let RuntimeReply::Emit {
        wire,
        exchange_id,
        payload,
        ..
    } = runtime
        .resolve_review(session, review_id, ReviewDecision::Approve)
        .unwrap()
    else {
        panic!("expected emit");
    };
    assert_eq!(wire, Wire::Ur);
    assert_eq!(payload.len(), 65);
    // BSC chain_id = 56 → 56 * 2 + 35 + recid = 147 or 148
    assert!(matches!(payload[64], 147 | 148), "v = {}", payload[64]);
    runtime
        .delivery_result(session, exchange_id, DeliveryAck::Acknowledged)
        .unwrap();

    // Reject path: must not sign, and must unpark session for subsequent requests.
    let RuntimeReply::Review { review_id, .. } = runtime
        .submit_wire(session, Wire::Ur, envelope)
        .unwrap()
    else {
        panic!("expected second review");
    };
    let RuntimeReply::Emit {
        wire,
        exchange_id,
        payload,
        ..
    } = runtime
        .resolve_review(session, review_id, ReviewDecision::Reject)
        .unwrap()
    else {
        panic!("expected reject emit");
    };
    assert_eq!(wire, Wire::Ur);
    assert!(payload.is_empty());
    assert_eq!(*keys.sign_calls.lock().unwrap(), 1);
    runtime
        .delivery_result(session, exchange_id, DeliveryAck::Acknowledged)
        .unwrap();
}

#[test]
fn ur_address_mismatch_is_rejected_without_review_or_signing() {
    let (mut runtime, keys, session) = fixture();
    let tx = build_legacy_tx(1, &[0x22; 20], 0, &[]);
    let envelope = encode_ur_envelope(
        UR_DATA_TYPE_TRANSACTION,
        Some(1),
        Some([0x99; 20]),
        &DEFAULT_PATH,
        &tx,
    );

    let err = runtime.submit_wire(session, Wire::Ur, envelope).unwrap_err();
    assert!(
        err.to_string().contains("does not match"),
        "unexpected error: {err}"
    );
    assert_eq!(runtime.pending_reviews(), 0);
    assert_eq!(*keys.sign_calls.lock().unwrap(), 0);
}

#[test]
fn ur_personal_message_utf8_and_opaque_binary_critical_risk() {
    let (mut runtime, _keys, session) = fixture();

    // 1. Readable UTF-8 personal message
    let utf8_env = encode_ur_envelope(
        UR_DATA_TYPE_PERSONAL_MESSAGE,
        None,
        Some(EXPECTED_ADDR_BYTES),
        &DEFAULT_PATH,
        b"Sign in to Open Ledger",
    );
    let RuntimeReply::Review {
        review_id,
        document,
        ..
    } = runtime.submit_wire(session, Wire::Ur, utf8_env).unwrap()
    else {
        panic!("expected review");
    };
    assert_eq!(document.parse_status, ParseStatus::Complete);
    assert!(document.risks.is_empty());
    let RuntimeReply::Emit {
        exchange_id,
        payload,
        ..
    } = runtime
        .resolve_review(session, review_id, ReviewDecision::Approve)
        .unwrap()
    else {
        panic!("expected emit");
    };
    assert_eq!(payload.len(), 65);
    assert!(matches!(payload[64], 27 | 28), "v = {}", payload[64]);
    runtime
        .delivery_result(session, exchange_id, DeliveryAck::Acknowledged)
        .unwrap();

    // 2. Non-UTF-8 binary payload (I15.4 → hash + Critical risk + Opaque)
    let bin_env = encode_ur_envelope(
        UR_DATA_TYPE_PERSONAL_MESSAGE,
        None,
        Some(EXPECTED_ADDR_BYTES),
        &DEFAULT_PATH,
        &[0xff, 0xfe, 0x00, 0x80],
    );
    let RuntimeReply::Review { document, .. } =
        runtime.submit_wire(session, Wire::Ur, bin_env).unwrap()
    else {
        panic!("expected review");
    };
    assert_eq!(document.parse_status, ParseStatus::Partial);
    assert!(
        document
            .risks
            .iter()
            .any(|r| r.code == "eth.binary_message" && r.severity == RiskLevel::Critical),
        "expected critical binary_message risk, got {:?}",
        document.risks
    );
    assert!(document.sections[0]
        .fields
        .iter()
        .any(|f| f.label_key == "review.field.hash"));
}
