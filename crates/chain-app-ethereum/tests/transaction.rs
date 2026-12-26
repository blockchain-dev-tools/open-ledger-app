//! 阶段 2c 切片 2/3 验收：`E0 04 SIGN_ETH_TRANSACTION` 与 `E0 0C SIGN_EIP_712`。
//!
//! 交易覆盖 legacy / EIP-1559 的字段提取、多块收集与 v 编码；EIP-712 覆盖
//! V0 单步与 V1 拒绝。批准结果与旧 Dart 路径逐字节一致（RFC6979 确定性）。

use std::sync::{Arc, Mutex};

use chain_app_api::*;
use chain_app_ethereum::EthereumFactory;
use chain_app_runtime::{ReviewDecision, Runtime, RuntimeReply};

const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
const EXPECTED_ADDRESS: &str = "0x9858EfFD232B4033E47d90003D41EC34EcaEda94";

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

    fn private_key(&self) -> Vec<u8> {
        open_ledger_biz::hdkey::derive_secp256k1_private_key(&self.seed, "m/44'/60'/0'/0/0")
            .unwrap()
    }
}

impl KeyService for CryptoKeys {
    fn public_key(&self, _request: &PublicKeyRequest) -> Result<PublicKey, HostError> {
        let key = open_ledger_crypto::secp256k1::public_key_bytes(&self.private_key(), false)
            .map_err(|e| HostError::Unavailable(e.to_string()))?;
        Ok(PublicKey {
            bytes: key,
            chain_code: None,
        })
    }

    fn sign(
        &self,
        _auth: &SignAuthorization,
        operation: &SignOperation,
    ) -> Result<Signature, HostError> {
        *self.sign_calls.lock().unwrap() += 1;
        let SignScheme::EcdsaPrehash { digest_len, .. } = operation.scheme else {
            return Err(HostError::Denied("unsupported scheme".into()));
        };
        if usize::from(digest_len) != operation.input.len() || digest_len != 32 {
            return Err(HostError::Denied("digest length".into()));
        }
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&operation.input);
        let signature = open_ledger_crypto::secp256k1::sign_prehash_recoverable(
            &self.private_key(),
            &digest,
            |v| v,
        )
        .map_err(|e| HostError::Unavailable(e.to_string()))?;
        Ok(Signature {
            operation_id: operation.operation_id,
            bytes: signature[1..65].to_vec(),
            recovery_id: Some(signature[0]),
        })
    }
}

struct NoStorage;

impl StorageService for NoStorage {
    fn read(&mut self, _scope: &StorageScope, _key: &str) -> Result<Option<Vec<u8>>, HostError> {
        Ok(None)
    }
    fn write(&mut self, _: &StorageScope, _: &str, _: Vec<u8>) -> Result<(), HostError> {
        Ok(())
    }
    fn delete(&mut self, _: &StorageScope, _: &str) -> Result<(), HostError> {
        Ok(())
    }
}

fn policy() -> CapabilitySet {
    CapabilitySet {
        derivation_rules: vec![DerivationRule {
            derivation_scheme: DerivationScheme::Bip32Secp256k1,
            curve: Curve::Secp256k1,
            depth: 5,
            hardened_positions: vec![0, 1, 2],
            max_index: 100,
        }],
        allow_chain_code: false,
        allow_signing: true,
        allow_storage: false,
    }
}

struct Fixture {
    runtime: Runtime,
    keys: Arc<CryptoKeys>,
    session: SessionId,
}

fn setup() -> Fixture {
    let keys = Arc::new(CryptoKeys::new());
    let mut runtime = Runtime::new(
        "vault-a",
        Default::default(),
        keys.clone(),
        Arc::new(open_ledger_crypto::NativeHostCrypto),
        Box::new(NoStorage),
    );
    runtime
        .register_module(Arc::new(EthereumFactory), &policy())
        .unwrap();
    let (session, _) = runtime.open_app("openledger.ethereum").unwrap();
    Fixture {
        runtime,
        keys,
        session,
    }
}

fn path_bytes() -> Vec<u8> {
    let path = [0x8000_002Cu32, 0x8000_003C, 0x8000_0000, 0, 0];
    let mut out = vec![path.len() as u8];
    for component in path {
        out.extend_from_slice(&component.to_be_bytes());
    }
    out
}

fn apdu(ins: u8, p1: u8, p2: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![0xE0, ins, p1, p2, data.len() as u8];
    out.extend_from_slice(data);
    out
}

fn tx_block(p1: u8, p2: u8, rlp: &[u8], take: usize) -> Vec<u8> {
    let mut data = if p1 == 0x00 { path_bytes() } else { Vec::new() };
    data.extend_from_slice(&rlp[..take]);
    apdu(0x04, p1, p2, &data)
}

/// 续块只带 RLP 尾部，不带路径。
fn tx_continuation(rlp: &[u8], skip: usize) -> Vec<u8> {
    apdu(0x04, 0x80, 0x00, &rlp[skip..])
}

/// 大交易按 200 字节切片提交；单帧 APDU 的 `Lc` 只有 1 字节。
fn submit_large_tx(fixture: &mut Fixture, tx: &[u8]) -> RuntimeReply {
    const CHUNK: usize = 200;
    let first_take = CHUNK.min(tx.len());
    let first = submit(fixture, tx_block(0x00, 0x00, tx, first_take));
    ack_collecting(fixture, &first);

    let mut offset = first_take;
    loop {
        let end = (offset + CHUNK).min(tx.len());
        let reply = submit(fixture, apdu(0x04, 0x80, 0x00, &tx[offset..end]));
        offset = end;
        if offset >= tx.len() {
            return reply;
        }
        ack_collecting(fixture, &reply);
    }
}

fn legacy_tx() -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(6);
    stream.append(&0u64); // nonce
    stream.append(&2_000_000_000u64); // gasPrice
    stream.append(&21_000u64); // gas
    stream.append(&[0x35u8; 20].as_ref()); // to
    stream.append(&1234u64); // value
    stream.append_empty_data(); // data
    stream.out().to_vec()
}

fn eip1559_tx() -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(9);
    stream.append(&1u64); // chainId
    stream.append(&0u64); // nonce
    stream.append(&1_000_000_000u64); // maxPriorityFeePerGas
    stream.append(&2_000_000_000u64); // maxFeePerGas
    stream.append(&21_000u64); // gas
    stream.append(&[0x35u8; 20].as_ref()); // to
    stream.append(&1234u64); // value
    stream.append_empty_data(); // data
                                // 空 accessList 就是 RLP 的 0xC0。
    stream.append_raw(&[0xC0], 1);
    let mut out = vec![0x02];
    out.extend_from_slice(&stream.out());
    out
}

fn submit(fixture: &mut Fixture, bytes: Vec<u8>) -> RuntimeReply {
    fixture
        .runtime
        .submit_wire(fixture.session, Wire::LedgerApdu, bytes)
        .unwrap()
}

fn ack_collecting(fixture: &mut Fixture, reply: &RuntimeReply) {
    if let RuntimeReply::Emit {
        exchange_id, state, ..
    } = reply
    {
        assert_eq!(*state, OperationState::Collecting);
        fixture
            .runtime
            .delivery_result(fixture.session, *exchange_id, DeliveryAck::Acknowledged)
            .unwrap();
    }
}

fn expect_emit(reply: RuntimeReply) -> Vec<u8> {
    match reply {
        RuntimeReply::Emit { payload, .. } => payload,
        other => panic!("expected emit, got {other:?}"),
    }
}

fn expect_review(reply: RuntimeReply) -> (ReviewId, ReviewDocument, ReviewAction) {
    match reply {
        RuntimeReply::Review {
            review_id,
            document,
            action,
        } => (review_id, document, action),
        other => panic!("expected review, got {other:?}"),
    }
}

fn approve(fixture: &mut Fixture, review_id: ReviewId) -> Vec<u8> {
    expect_emit(
        fixture
            .runtime
            .resolve_review(fixture.session, review_id, ReviewDecision::Approve)
            .unwrap(),
    )
}

fn field<'a>(document: &'a ReviewDocument, label: &str) -> &'a FieldValue {
    document
        .sections
        .iter()
        .flat_map(|section| section.fields.iter())
        .find(|field| field.label_key == label)
        .map(|field| &field.value)
        .unwrap_or_else(|| panic!("missing field {label}"))
}

// ── 交易 ──────────────────────────────────────────────────────────────

#[test]
fn legacy_transaction_review_shows_recipient_value_and_fees() {
    let mut fixture = setup();
    let tx = legacy_tx();
    let (_, document, action) =
        expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));

    assert_eq!(document.operation, OperationKind::Transaction);
    assert_eq!(document.account.as_deref(), Some(EXPECTED_ADDRESS));
    assert_eq!(
        field(&document, "review.field.to"),
        &FieldValue::Address {
            value: "0x3535353535353535353535353535353535353535".into(),
            network: "Ethereum".into(),
            role: "recipient".into(),
        }
    );
    assert!(matches!(
        field(&document, "review.field.value"),
        FieldValue::Amount { raw, decimals: 18, .. } if raw == "1234"
    ));
    assert!(matches!(
        field(&document, "review.field.gas"),
        FieldValue::Text { value } if value == "21000"
    ));
    assert!(matches!(
        field(&document, "review.field.gas_price"),
        FieldValue::Amount { raw, .. } if raw == "2000000000"
    ));
    assert!(matches!(action, ReviewAction::Sign(ref plan) if plan.operations.len() == 1));
    assert_eq!(*fixture.keys.sign_calls.lock().unwrap(), 0);
}

#[test]
fn legacy_transaction_signature_matches_the_legacy_path() {
    let mut fixture = setup();
    let tx = legacy_tx();
    let (review_id, _, _) =
        expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));

    let payload = approve(&mut fixture, review_id);
    assert_eq!(payload.len(), 67);
    assert_eq!(&payload[65..], &[0x90, 0x00]);
    assert!(payload[0] == 27 || payload[0] == 28);

    let legacy = open_ledger_biz::eth::sign_transaction(&fixture.keys.private_key(), &tx).unwrap();
    assert_eq!(payload[..65], legacy[..]);
    assert_eq!(*fixture.keys.sign_calls.lock().unwrap(), 1);
}

#[test]
fn typed_transaction_uses_the_raw_recovery_id_as_v() {
    let mut fixture = setup();
    let tx = eip1559_tx();
    let (review_id, document, _) =
        expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));

    assert_eq!(document.network.chain_id, Some(1));
    let payload = approve(&mut fixture, review_id);
    assert!(
        payload[0] <= 1,
        "typed tx v must be 0/1, got {}",
        payload[0]
    );

    let legacy = open_ledger_biz::eth::sign_transaction(&fixture.keys.private_key(), &tx).unwrap();
    assert_eq!(payload[..65], legacy[..]);
}

#[test]
fn multi_block_transaction_is_collected_before_review() {
    let mut fixture = setup();
    let tx = legacy_tx();

    let first = submit(&mut fixture, tx_block(0x00, 0x00, &tx, 10));
    assert_eq!(expect_emit(first.clone()), vec![0x90, 0x00]);
    ack_collecting(&mut fixture, &first);

    let (review_id, _, _) = expect_review(submit(&mut fixture, tx_continuation(&tx, 10)));
    let payload = approve(&mut fixture, review_id);

    let legacy = open_ledger_biz::eth::sign_transaction(&fixture.keys.private_key(), &tx).unwrap();
    assert_eq!(payload[..65], legacy[..]);
}

#[test]
fn store_only_transaction_is_acknowledged_without_signing() {
    let mut fixture = setup();
    let tx = legacy_tx();
    assert_eq!(
        expect_emit(submit(&mut fixture, tx_block(0x00, 0x01, &tx, tx.len()))),
        vec![0x90, 0x00]
    );
    assert_eq!(fixture.runtime.pending_reviews(), 0);
    assert_eq!(*fixture.keys.sign_calls.lock().unwrap(), 0);
}

#[test]
fn start_flow_is_acknowledged_without_state() {
    let mut fixture = setup();
    assert_eq!(
        expect_emit(submit(&mut fixture, apdu(0x04, 0x00, 0x02, &[]))),
        vec![0x90, 0x00]
    );
    assert_eq!(fixture.runtime.pending_reviews(), 0);
}

#[test]
fn closing_the_session_drops_a_half_collected_transaction() {
    let mut fixture = setup();
    let tx = legacy_tx();

    let first = submit(&mut fixture, tx_block(0x00, 0x00, &tx, 10));
    assert_eq!(expect_emit(first.clone()), vec![0x90, 0x00]);
    ack_collecting(&mut fixture, &first);

    // 锁定会关闭会话；I9 要求半条交易不得留在内存里。
    fixture.runtime.lock();
    let (session, _) = fixture.runtime.open_app("openledger.ethereum").unwrap();
    fixture.session = session;

    assert_eq!(
        expect_emit(submit(&mut fixture, tx_continuation(&tx, 10))),
        vec![0x6A, 0x80]
    );
}

#[test]
fn malformed_rlp_is_rejected_without_a_review() {
    let mut fixture = setup();
    let mut stream = rlp::RlpStream::new_list(3);
    stream.append(&1u64);
    stream.append(&2u64);
    stream.append(&3u64);
    let bad = stream.out().to_vec();

    assert_eq!(
        expect_emit(submit(&mut fixture, tx_block(0x00, 0x00, &bad, bad.len()))),
        vec![0x6A, 0x80]
    );
    assert_eq!(fixture.runtime.pending_reviews(), 0);
}

// ── EIP-712 ───────────────────────────────────────────────────────────

fn eip712_block(p2: u8, domain: [u8; 32], structure: [u8; 32]) -> Vec<u8> {
    let mut data = path_bytes();
    data.extend_from_slice(&domain);
    data.extend_from_slice(&structure);
    apdu(0x0C, 0x00, p2, &data)
}

#[test]
fn eip712_v0_signs_the_typed_data_digest() {
    let mut fixture = setup();
    let domain = [0xABu8; 32];
    let structure = [0xCDu8; 32];

    let (review_id, document, _) =
        expect_review(submit(&mut fixture, eip712_block(0x00, domain, structure)));
    assert_eq!(document.operation, OperationKind::Message);
    assert!(matches!(
        field(&document, "review.field.domain_hash"),
        FieldValue::Text { value } if value.starts_with("0xabab")
    ));

    let payload = approve(&mut fixture, review_id);
    assert_eq!(payload.len(), 67);
    assert!(payload[0] == 27 || payload[0] == 28);

    let legacy =
        open_ledger_biz::eth::sign_eip712(&fixture.keys.private_key(), &domain, &structure)
            .unwrap();
    assert_eq!(payload[..65], legacy[..]);
}

#[test]
fn eip712_unknown_p2_and_unstreamed_v1_are_refused() {
    let mut fixture = setup();
    assert_eq!(
        expect_emit(submit(
            &mut fixture,
            eip712_block(0x02, [0u8; 32], [0u8; 32])
        )),
        vec![0x6A, 0x86]
    );
    // V1 (P2=0x01) without prior E0 1A / E0 1C stream must be rejected with 6A80.
    let mut fixture = setup();
    assert_eq!(
        expect_emit(submit(&mut fixture, apdu(0x0C, 0x00, 0x01, &path_bytes()))),
        vec![0x6A, 0x80]
    );
}

#[test]
fn eip712_requires_exactly_two_hashes() {
    let mut fixture = setup();
    let mut data = path_bytes();
    data.extend_from_slice(&[0u8; 32]);
    assert_eq!(
        expect_emit(submit(&mut fixture, apdu(0x0C, 0x00, 0x00, &data))),
        vec![0x6A, 0x80]
    );
}

// ── Safe v1.5.0 部署 clear signing ──────────────────────────────────────

const SAFE_FACTORY: [u8; 20] = [
    0x14, 0xF2, 0x98, 0x2D, 0x60, 0x1C, 0x94, 0x58, 0xF9, 0x3B, 0xD7, 0x0B, 0x21, 0x89, 0x33, 0xA6,
    0xF8, 0x16, 0x5E, 0x7B,
];

/// `createProxyWithNonce(Safe, setup([0x1111…, 0x2222…], 2, …), 12345)`。
fn safe_deploy_calldata() -> Vec<u8> {
    hex::decode(concat!(
        "1688f0b9000000000000000000000000ff51a5898e281db6dfc7855790607438df2ca44b",
        "0000000000000000000000000000000000000000000000000000000000000060",
        "0000000000000000000000000000000000000000000000000000000000003039",
        "0000000000000000000000000000000000000000000000000000000000000184",
        "b63e800d0000000000000000000000000000000000000000000000000000000000000100",
        "0000000000000000000000000000000000000000000000000000000000000002",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000160",
        "0000000000000000000000003efcbb83a4a7afcb4f68d501e2c2203a38be77f4",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0000000000000000000000000000000000000000000000000000000000000002",
        "0000000000000000000000001111111111111111111111111111111111111111",
        "0000000000000000000000002222222222222222222222222222222222222222",
        "0000000000000000000000000000000000000000000000000000000000000000"
    ))
    .unwrap()
}

fn safe_deploy_tx(chain_id: u64, to: &[u8; 20], data: &[u8]) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(9);
    stream.append(&chain_id);
    stream.append(&0u64); // nonce
    stream.append(&1_000_000_000u64); // maxPriorityFeePerGas
    stream.append(&2_000_000_000u64); // maxFeePerGas
    stream.append(&300_000u64); // gas
    stream.append(&&to[..]);
    stream.append(&0u64); // value
    stream.append(&data);
    stream.append_raw(&[0xC0], 1); // empty access list
    let mut out = vec![0x02];
    out.extend_from_slice(&stream.out());
    out
}

#[test]
fn safe_v150_deployment_review_is_clear_signed() {
    let mut fixture = setup();
    let tx = safe_deploy_tx(1, &SAFE_FACTORY, &safe_deploy_calldata());
    let (_, document, action) = expect_review(submit_large_tx(&mut fixture, &tx));

    assert_eq!(document.operation, OperationKind::Transaction);
    assert_eq!(document.parse_status, ParseStatus::Complete);
    assert_eq!(document.network.chain_id, Some(1));
    assert_eq!(document.sections[0].title_key, "review.section.safe_deploy");
    assert!(matches!(
        field(&document, "review.field.safe_version"),
        FieldValue::Text { value } if value == "1.5.0"
    ));
    assert!(matches!(
        field(&document, "review.field.safe_address"),
        FieldValue::Address { value, .. }
            if value.eq_ignore_ascii_case("0xb40A87da44B6dE909a12Da8249C6ecDfab13244f")
    ));
    assert!(matches!(
        field(&document, "review.field.safe_factory"),
        FieldValue::Address { value, .. }
            if value.eq_ignore_ascii_case("0x14F2982D601c9458F93bd70B218933A6f8165e7b")
    ));
    assert!(matches!(
        field(&document, "review.field.safe_singleton"),
        FieldValue::Address { value, .. }
            if value.eq_ignore_ascii_case("0xFf51A5898e281Db6DfC7855790607438dF2ca44b")
    ));
    assert!(matches!(
        field(&document, "review.field.safe_threshold"),
        FieldValue::Text { value } if value == "2 / 2"
    ));
    assert!(matches!(
        field(&document, "review.field.safe_fallback_handler"),
        FieldValue::Address { value, .. }
            if value.eq_ignore_ascii_case("0x3EfCBb83A4A7AfcB4F68D501E2c2203a38be77f4")
    ));
    assert!(matches!(
        field(&document, "review.field.safe_salt_nonce"),
        FieldValue::Text { value } if value == "12345"
    ));

    let owners: Vec<&FieldValue> = document
        .sections
        .iter()
        .flat_map(|section| section.fields.iter())
        .filter(|field| field.label_key == "review.field.safe_owner")
        .map(|field| &field.value)
        .collect();
    assert_eq!(owners.len(), 2);
    assert!(matches!(
        owners[0],
        FieldValue::Address { value, .. }
            if value.eq_ignore_ascii_case("0x1111111111111111111111111111111111111111")
    ));
    assert!(matches!(
        owners[1],
        FieldValue::Address { value, .. }
            if value.eq_ignore_ascii_case("0x2222222222222222222222222222222222222222")
    ));

    let ReviewAction::Sign(plan) = action else {
        panic!("safe deployment must sign");
    };
    assert_eq!(plan.operations.len(), 1);
    assert_eq!(
        plan.operations[0].input,
        open_ledger_crypto::keccak256::hash(&tx).to_vec()
    );
}

#[test]
fn safe_v150_l2_deployment_is_clear_signed() {
    let mut fixture = setup();
    let mut data = safe_deploy_calldata();
    let l2 = hex::decode("edd160febbd92e350d4d398fb636302fccd67c7e").unwrap();
    data[4 + 12..4 + 32].copy_from_slice(&l2);
    let tx = safe_deploy_tx(8453, &SAFE_FACTORY, &data);
    let (_, document, _) = expect_review(submit_large_tx(&mut fixture, &tx));

    assert_eq!(document.network.chain_id, Some(8453));
    assert_eq!(document.network.name, "Base");
    assert!(matches!(
        field(&document, "review.field.safe_address"),
        FieldValue::Address { value, .. }
            if value.eq_ignore_ascii_case("0x70745421F8e1C41E292C535c7E66eA7E6Ce838F8")
    ));
    assert!(matches!(
        field(&document, "review.field.safe_singleton"),
        FieldValue::Address { value, .. }
            if value.eq_ignore_ascii_case("0xEdd160fEBBD92E350D4D398fb636302fccd67C7e")
    ));
}

#[test]
fn safe_deployment_with_wrong_singleton_is_rejected() {
    let mut fixture = setup();
    let mut data = safe_deploy_calldata();
    // 把 singleton 参数换成 L2 singleton；chain 1 必须拒绝。
    let l2 = hex::decode("edd160febbd92e350d4d398fb636302fccd67c7e").unwrap();
    data[4 + 12..4 + 32].copy_from_slice(&l2);
    let tx = safe_deploy_tx(1, &SAFE_FACTORY, &data);
    assert_eq!(
        expect_emit(submit_large_tx(&mut fixture, &tx)),
        vec![0x6A, 0x80]
    );
    assert_eq!(fixture.runtime.pending_reviews(), 0);
}

#[test]
fn safe_deployment_with_module_delegatecall_is_rejected() {
    let mut fixture = setup();
    let mut data = safe_deploy_calldata();
    // setup 的 to 字段（initializer 第 3 个 word 的地址部分）。
    let initializer_args = 4 + 96 + 32;
    let to_address = initializer_args + 4 + 64 + 12;
    data[to_address..to_address + 20].copy_from_slice(&[0x33u8; 20]);
    let tx = safe_deploy_tx(1, &SAFE_FACTORY, &data);
    assert_eq!(
        expect_emit(submit_large_tx(&mut fixture, &tx)),
        vec![0x6A, 0x80]
    );
    assert_eq!(fixture.runtime.pending_reviews(), 0);
}

// ── 合约调用明文解析 ─────────────────────────────────────────────────────

const TOKEN: [u8; 20] = [0x77u8; 20];
const PROXY: [u8; 20] = [0xbbu8; 20];

fn abi_word_addr(address: &[u8; 20]) -> Vec<u8> {
    let mut out = vec![0u8; 12];
    out.extend_from_slice(address);
    out
}

fn abi_word_uint(value: u64) -> Vec<u8> {
    let mut out = vec![0u8; 24];
    out.extend_from_slice(&value.to_be_bytes());
    out
}

fn abi_word_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; 32 - bytes.len()];
    out.extend_from_slice(bytes);
    out
}

/// 带 data 的 legacy 交易（to = 合约地址）。
fn legacy_tx_with_data(to: &[u8; 20], data: &[u8]) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(6);
    stream.append(&0u64); // nonce
    stream.append(&2_000_000_000u64); // gasPrice
    stream.append(&100_000u64); // gas
    stream.append(&&to[..]);
    stream.append(&0u64); // value
    stream.append(&data);
    stream.out().to_vec()
}

/// 带 data 的 EIP-1559 交易（to = 合约地址）。
fn typed_tx_with_data(to: &[u8; 20], data: &[u8]) -> Vec<u8> {
    safe_deploy_tx(1, to, data)
}

fn selector(hex: &str) -> Vec<u8> {
    hex::decode(hex).unwrap()
}

fn transfer_calldata(to: &[u8; 20], amount: u64) -> Vec<u8> {
    let mut out = selector("a9059cbb");
    out.extend_from_slice(&abi_word_addr(to));
    out.extend_from_slice(&abi_word_uint(amount));
    out
}

fn approve_calldata(spender: &[u8; 20], amount: &[u8]) -> Vec<u8> {
    let mut out = selector("095ea7b3");
    out.extend_from_slice(&abi_word_addr(spender));
    out.extend_from_slice(amount);
    out
}

fn transfer_from_calldata(from: &[u8; 20], to: &[u8; 20], amount: u64) -> Vec<u8> {
    let mut out = selector("23b872dd");
    out.extend_from_slice(&abi_word_addr(from));
    out.extend_from_slice(&abi_word_addr(to));
    out.extend_from_slice(&abi_word_uint(amount));
    out
}

fn allowance_calldata(spender: &[u8; 20], amount: u64, selector_hex: &str) -> Vec<u8> {
    let mut out = selector(selector_hex);
    out.extend_from_slice(&abi_word_addr(spender));
    out.extend_from_slice(&abi_word_uint(amount));
    out
}

fn permit_calldata(owner: &[u8; 20], spender: &[u8; 20], value: u64, deadline: u64) -> Vec<u8> {
    let mut out = selector("d505acc1");
    out.extend_from_slice(&abi_word_addr(owner));
    out.extend_from_slice(&abi_word_addr(spender));
    out.extend_from_slice(&abi_word_uint(value));
    out.extend_from_slice(&abi_word_uint(deadline));
    out.extend_from_slice(&abi_word_uint(27)); // v
    out.extend_from_slice(&abi_word_bytes(&[0x11u8; 32])); // r
    out.extend_from_slice(&abi_word_bytes(&[0x22u8; 32])); // s
    out
}

fn withdraw_calldata(amount: u64) -> Vec<u8> {
    let mut out = selector("2e1a7d4d");
    out.extend_from_slice(&abi_word_uint(amount));
    out
}

/// `execTransaction(to, value, data, operation, 0, 0, 0, 0x0, 0x0, sig)`。
fn exec_transaction_calldata(to: &[u8; 20], value: u64, inner: &[u8], operation: u8) -> Vec<u8> {
    let mut out = selector("6a761202");
    out.extend_from_slice(&abi_word_addr(to)); // to
    out.extend_from_slice(&abi_word_uint(value)); // value
    out.extend_from_slice(&abi_word_uint((10 * 32) as u64)); // data offset
    out.extend_from_slice(&abi_word_uint(operation as u64)); // operation
    out.extend_from_slice(&abi_word_uint(0)); // safeTxGas
    out.extend_from_slice(&abi_word_uint(0)); // baseGas
    out.extend_from_slice(&abi_word_uint(0)); // gasPrice
    out.extend_from_slice(&abi_word_addr(&[0u8; 20])); // gasToken
    out.extend_from_slice(&abi_word_addr(&[0u8; 20])); // refundReceiver
    let padded = (inner.len() + 31) / 32 * 32;
    out.extend_from_slice(&abi_word_uint((11 * 32 + padded) as u64)); // sig offset
    out.extend_from_slice(&abi_word_uint(inner.len() as u64)); // data len
    out.extend_from_slice(inner);
    out.extend_from_slice(&[0u8; 32][..padded - inner.len()]);
    out.extend_from_slice(&abi_word_uint(0)); // signatures len
    out
}

fn risk_codes(document: &ReviewDocument) -> Vec<&str> {
    document.risks.iter().map(|risk| risk.code.as_str()).collect()
}

#[test]
fn legacy_erc20_transfer_review_decodes_the_call() {
    let mut fixture = setup();
    let recipient = [0xaau8; 20];
    let data = transfer_calldata(&recipient, 1000);
    let tx = legacy_tx_with_data(&TOKEN, &data);
    let (review_id, document, action) =
        expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));

    assert_eq!(document.parse_status, ParseStatus::Complete);
    assert!(document.risks.is_empty());
    assert!(matches!(
        field(&document, "review.field.method"),
        FieldValue::Text { value } if value == "transfer"
    ));
    assert!(matches!(
        field(&document, "review.field.token_recipient"),
        FieldValue::Address { value, role, .. }
            if role == "recipient" && value.eq_ignore_ascii_case(&format!("0x{}", hex::encode(recipient)))
    ));
    assert!(matches!(
        field(&document, "review.field.token_amount"),
        FieldValue::Text { value } if value == "1000"
    ));
    // to 仍是 token 合约地址。
    assert!(matches!(
        field(&document, "review.field.to"),
        FieldValue::Address { value, .. } if value.eq_ignore_ascii_case(&format!("0x{}", hex::encode(TOKEN)))
    ));

    // 签名路径不受影响：与旧 Dart 路径逐字节一致。
    let payload = approve(&mut fixture, review_id);
    let legacy = open_ledger_biz::eth::sign_transaction(&fixture.keys.private_key(), &tx).unwrap();
    assert_eq!(payload[..65], legacy[..]);
    assert!(matches!(action, ReviewAction::Sign(_)));
}

#[test]
fn legacy_erc20_approve_decodes_spender_and_amount() {
    let mut fixture = setup();
    let spender = [0xccu8; 20];
    let data = approve_calldata(&spender, &abi_word_uint(999));
    let tx = legacy_tx_with_data(&TOKEN, &data);
    let (_, document, _) = expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));

    assert_eq!(document.parse_status, ParseStatus::Complete);
    assert!(document.risks.is_empty());
    assert!(matches!(
        field(&document, "review.field.method"),
        FieldValue::Text { value } if value == "approve"
    ));
    assert!(matches!(
        field(&document, "review.field.spender"),
        FieldValue::Address { value, role, .. }
            if role == "spender" && value.eq_ignore_ascii_case(&format!("0x{}", hex::encode(spender)))
    ));
    assert!(matches!(
        field(&document, "review.field.token_amount"),
        FieldValue::Text { value } if value == "999"
    ));
}

#[test]
fn typed_erc20_transfer_from_is_decoded() {
    let mut fixture = setup();
    let from = [0xaau8; 20];
    let to = [0xccu8; 20];
    let data = transfer_from_calldata(&from, &to, 500);
    let tx = typed_tx_with_data(&TOKEN, &data);
    let (_, document, _) = expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));

    assert_eq!(document.parse_status, ParseStatus::Complete);
    assert!(matches!(
        field(&document, "review.field.method"),
        FieldValue::Text { value } if value == "transferFrom"
    ));
    assert!(matches!(
        field(&document, "review.field.owner_from"),
        FieldValue::Address { value, role, .. }
            if role == "sender" && value.eq_ignore_ascii_case(&format!("0x{}", hex::encode(from)))
    ));
    assert!(matches!(
        field(&document, "review.field.token_recipient"),
        FieldValue::Address { value, .. }
            if value.eq_ignore_ascii_case(&format!("0x{}", hex::encode(to)))
    ));
    assert!(matches!(
        field(&document, "review.field.token_amount"),
        FieldValue::Text { value } if value == "500"
    ));
}

#[test]
fn allowance_calls_are_decoded() {
    let spender = [0xccu8; 20];

    let mut fixture = setup();
    let increase = allowance_calldata(&spender, 250, "39509351");
    let tx = legacy_tx_with_data(&TOKEN, &increase);
    let (_, document, _) =
        expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));
    assert!(matches!(
        field(&document, "review.field.method"),
        FieldValue::Text { value } if value == "increaseAllowance"
    ));
    assert!(matches!(
        field(&document, "review.field.spender"),
        FieldValue::Address { value, .. } if value.eq_ignore_ascii_case(&format!("0x{}", hex::encode(spender)))
    ));

    // 签名投递确认即会话终结；第二个 tx 用新 session。
    let mut fixture = setup();
    let decrease = allowance_calldata(&spender, 50, "a457c2d7");
    let tx = legacy_tx_with_data(&TOKEN, &decrease);
    let (_, document, _) = expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));
    assert!(matches!(
        field(&document, "review.field.method"),
        FieldValue::Text { value } if value == "decreaseAllowance"
    ));
    assert!(document.risks.is_empty());
}

#[test]
fn unlimited_approval_raises_a_warning() {
    let mut fixture = setup();
    let spender = [0xccu8; 20];
    let data = approve_calldata(&spender, &[0xffu8; 32]);
    let tx = legacy_tx_with_data(&TOKEN, &data);
    let (_, document, _) = expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));

    assert!(document
        .risks
        .iter()
        .any(|risk| risk.code == "eth.unlimited_approval"));
    let risk = document
        .risks
        .iter()
        .find(|risk| risk.code == "eth.unlimited_approval")
        .unwrap();
    assert!(matches!(risk.severity, RiskLevel::Warning));
}

#[test]
fn permit_is_decoded_with_deadline() {
    let mut fixture = setup();
    let owner = [0xaau8; 20];
    let spender = [0xccu8; 20];
    let data = permit_calldata(&owner, &spender, 7500, 1_800_000_000);
    let tx = typed_tx_with_data(&TOKEN, &data);
    // permit 带 7 个 32 字节参数，RLP 超过单帧 APDU 的 1 字节 Lc。
    let (_, document, _) = expect_review(submit_large_tx(&mut fixture, &tx));

    assert_eq!(document.parse_status, ParseStatus::Complete);
    assert!(matches!(
        field(&document, "review.field.method"),
        FieldValue::Text { value } if value == "permit"
    ));
    assert!(matches!(
        field(&document, "review.field.owner_from"),
        FieldValue::Address { value, role, .. }
            if role == "owner" && value.eq_ignore_ascii_case(&format!("0x{}", hex::encode(owner)))
    ));
    assert!(matches!(
        field(&document, "review.field.spender"),
        FieldValue::Address { value, .. } if value.eq_ignore_ascii_case(&format!("0x{}", hex::encode(spender)))
    ));
    assert!(matches!(
        field(&document, "review.field.token_amount"),
        FieldValue::Text { value } if value == "7500"
    ));
    assert!(matches!(
        field(&document, "review.field.deadline"),
        FieldValue::Text { value } if value == "1800000000"
    ));
}

#[test]
fn weth_deposit_and_withdraw_are_decoded() {
    let weth = [0x88u8; 20];

    let mut fixture = setup();
    let deposit = selector("d0e30db0");
    let tx = legacy_tx_with_data(&weth, &deposit);
    let (_, document, _) =
        expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));
    assert!(matches!(
        field(&document, "review.field.method"),
        FieldValue::Text { value } if value == "deposit"
    ));
    assert!(document.risks.is_empty());

    // 签名投递确认即会话终结；第二个 tx 用新 session。
    let mut fixture = setup();
    let withdraw = withdraw_calldata(5_000_000_000_000_000_000);
    let tx = legacy_tx_with_data(&weth, &withdraw);
    let (_, document, _) = expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));
    assert!(matches!(
        field(&document, "review.field.method"),
        FieldValue::Text { value } if value == "withdraw"
    ));
    assert!(matches!(
        field(&document, "review.field.token_amount"),
        FieldValue::Text { value } if value == "5000000000000000000"
    ));
}

#[test]
fn unknown_selector_marks_partial_and_warns() {
    let mut fixture = setup();
    let mut data = selector("deadbeef");
    data.extend_from_slice(&abi_word_uint(1));
    data.extend_from_slice(&abi_word_uint(2));
    let tx = legacy_tx_with_data(&TOKEN, &data);
    let (_, document, _) = expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));

    assert_eq!(document.parse_status, ParseStatus::Partial);
    assert_eq!(risk_codes(&document), vec!["eth.unknown_selector"]);
    assert!(matches!(
        field(&document, "review.field.data"),
        FieldValue::Bytes { .. }
    ));
}

#[test]
fn truncated_args_fall_back_to_raw_data() {
    let mut fixture = setup();
    // transfer 的 selector 只带了 1 个 word，参数不足。
    let mut data = selector("a9059cbb");
    data.extend_from_slice(&abi_word_addr(&[0xaau8; 20]));
    let tx = legacy_tx_with_data(&TOKEN, &data);
    let (_, document, _) = expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));

    assert_eq!(document.parse_status, ParseStatus::Partial);
    assert_eq!(risk_codes(&document), vec!["eth.unknown_selector"]);
    assert!(matches!(
        field(&document, "review.field.data"),
        FieldValue::Bytes { .. }
    ));
}

#[test]
fn safe_exec_transaction_outer_and_inner_call_are_decoded() {
    let mut fixture = setup();
    let recipient = [0xccu8; 20];
    let inner = transfer_calldata(&recipient, 1000);
    let data = exec_transaction_calldata(&TOKEN, 0, &inner, 0);
    let tx = legacy_tx_with_data(&PROXY, &data);
    // execTransaction 10 个头字，RLP 远超单帧。
    let (_, document, _) = expect_review(submit_large_tx(&mut fixture, &tx));

    assert_eq!(document.parse_status, ParseStatus::Complete);
    assert!(document.risks.is_empty());
    assert!(matches!(
        field(&document, "review.field.method"),
        FieldValue::Text { value } if value == "execTransaction"
    ));
    assert!(matches!(
        field(&document, "review.field.safe_to"),
        FieldValue::Address { value, role, .. }
            if role == "target" && value.eq_ignore_ascii_case(&format!("0x{}", hex::encode(TOKEN)))
    ));
    assert!(matches!(
        field(&document, "review.field.safe_value"),
        FieldValue::Text { value } if value == "0"
    ));
    assert!(matches!(
        field(&document, "review.field.safe_operation"),
        FieldValue::Text { value } if value == "Call"
    ));
    assert!(matches!(
        field(&document, "review.field.inner_method"),
        FieldValue::Text { value } if value == "transfer"
    ));
    assert!(matches!(
        field(&document, "review.field.inner_token_recipient"),
        FieldValue::Address { value, .. }
            if value.eq_ignore_ascii_case(&format!("0x{}", hex::encode(recipient)))
    ));
    assert!(matches!(
        field(&document, "review.field.inner_token_amount"),
        FieldValue::Text { value } if value == "1000"
    ));
}

#[test]
fn safe_exec_transaction_delegatecall_raises_critical() {
    let mut fixture = setup();
    let module = [0x44u8; 20];
    let data = exec_transaction_calldata(&module, 0, &[], 1);
    let tx = legacy_tx_with_data(&PROXY, &data);
    let (_, document, _) = expect_review(submit_large_tx(&mut fixture, &tx));

    assert!(matches!(
        field(&document, "review.field.safe_operation"),
        FieldValue::Text { value } if value == "DelegateCall"
    ));
    let risk = document
        .risks
        .iter()
        .find(|risk| risk.code == "eth.delegatecall")
        .expect("delegatecall must be flagged");
    assert!(matches!(risk.severity, RiskLevel::Critical));
}

#[test]
fn eip1559_transaction_displays_true_nonce_not_chain_id() {
    let mut fixture = setup();
    let mut stream = rlp::RlpStream::new_list(9);
    stream.append(&137u64); // chainId = Polygon
    stream.append(&42u64); // nonce = 42
    stream.append(&1_000_000_000u64); // maxPriorityFeePerGas
    stream.append(&3_000_000_000u64); // maxFeePerGas
    stream.append(&21_000u64); // gasLimit
    stream.append(&[0x35u8; 20].as_ref()); // to
    stream.append(&5000u64); // value
    stream.append_empty_data(); // data
    stream.append_raw(&[0xC0], 1); // accessList
    let mut tx = vec![0x02];
    tx.extend_from_slice(&stream.out());

    let (_, document, _) =
        expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));
    assert_eq!(document.network.chain_id, Some(137));
    assert_eq!(document.parse_status, ParseStatus::Complete);
    assert!(matches!(
        field(&document, "review.field.nonce"),
        FieldValue::Text { value } if value == "42"
    ));
}

#[test]
fn eip2930_transaction_decodes_all_fields_without_shift() {
    let mut fixture = setup();
    let recipient = [0xbbu8; 20];
    let calldata = transfer_calldata(&recipient, 999);
    // EIP-2930 (type 0x01): [chainId, nonce, gasPrice, gasLimit, to, value, data, accessList]
    let mut stream = rlp::RlpStream::new_list(8);
    stream.append(&10u64); // chainId = Optimism
    stream.append(&7u64); // nonce = 7
    stream.append(&4_000_000_000u64); // gasPrice
    stream.append(&65_000u64); // gasLimit
    stream.append(&TOKEN.as_ref()); // to
    stream.append(&0u64); // value
    stream.append(&calldata); // data (ERC-20 transfer)
    stream.append_raw(&[0xC0], 1); // accessList
    let mut tx = vec![0x01];
    tx.extend_from_slice(&stream.out());

    let (_, document, _) =
        expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));
    assert_eq!(document.network.chain_id, Some(10));
    assert_eq!(document.parse_status, ParseStatus::Complete);
    assert!(matches!(
        field(&document, "review.field.nonce"),
        FieldValue::Text { value } if value == "7"
    ));
    assert!(matches!(
        field(&document, "review.field.gas_price"),
        FieldValue::Amount { raw, .. } if raw == "4000000000"
    ));
    assert!(matches!(
        field(&document, "review.field.gas"),
        FieldValue::Text { value } if value == "65000"
    ));
    assert!(matches!(
        field(&document, "review.field.value"),
        FieldValue::Amount { raw, .. } if raw == "0"
    ));
    assert!(matches!(
        field(&document, "review.field.method"),
        FieldValue::Text { value } if value == "transfer"
    ));
    assert!(matches!(
        field(&document, "review.field.token_amount"),
        FieldValue::Text { value } if value == "999"
    ));
}

#[test]
fn eip7702_transaction_flags_unparsed_extension_as_partial() {
    let mut fixture = setup();
    // EIP-7702 (type 0x04) 末尾多出 authorizationList，必须降级为 Partial + 警告。
    let mut stream = rlp::RlpStream::new_list(10);
    stream.append(&1u64); // chainId
    stream.append(&9u64); // nonce
    stream.append(&1_000_000_000u64); // maxPriorityFeePerGas
    stream.append(&2_000_000_000u64); // maxFeePerGas
    stream.append(&50_000u64); // gasLimit
    stream.append(&[0x35u8; 20].as_ref()); // to
    stream.append(&0u64); // value
    stream.append_empty_data(); // data
    stream.append_raw(&[0xC0], 1); // accessList
    stream.append_raw(&[0xC0], 1); // authorizationList
    let mut tx = vec![0x04];
    tx.extend_from_slice(&stream.out());

    let (_, document, _) =
        expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));
    assert_eq!(document.parse_status, ParseStatus::Partial);
    assert!(document
        .risks
        .iter()
        .any(|r| r.code == "eth.unparsed_typed_extension"));
    assert!(matches!(
        field(&document, "review.field.nonce"),
        FieldValue::Text { value } if value == "9"
    ));
}

#[test]
fn review_timeout_returns_0x6400() {
    let mut fixture = setup();
    let tx = legacy_tx();
    let (review_id, _, _) =
        expect_review(submit(&mut fixture, tx_block(0x00, 0x00, &tx, tx.len())));
    let payload = expect_emit(
        fixture
            .runtime
            .resolve_review(fixture.session, review_id, ReviewDecision::Timeout)
            .unwrap(),
    );
    assert_eq!(payload, vec![0x64, 0x00]);
}
