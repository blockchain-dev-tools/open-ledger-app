//! EIP-712 V1 streaming (`E0 1A` / `E0 1C` / `E0 1E` / `E0 0C P2=0x01`) &
//! SafeTx clear-signing acceptance tests (T-035).

use std::sync::{Arc, Mutex};

use chain_app_api::*;
use chain_app_ethereum::EthereumFactory;
use chain_app_runtime::{ReviewDecision, Runtime, RuntimeReply};

fn keccak256(data: &[u8]) -> [u8; 32] {
    open_ledger_crypto::NativeHostCrypto.keccak256(data)
}

const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

const SAFE_ADDR: [u8; 20] = [
    0xA0, 0xb8, 0x69, 0x91, 0xc6, 0x21, 0x8b, 0x36, 0xc1, 0xd1, 0x9D, 0x4a, 0x2e, 0x9E, 0xb0, 0xcE,
    0x36, 0x06, 0xeB, 0x48,
];
const TARGET_ADDR: [u8; 20] = [0x33u8; 20];
const ZERO_ADDR: [u8; 20] = [0x00u8; 20];

// ── Test host fixture ───────────────────────────────────────────────────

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
        let pk = self.private_key();
        let bytes = open_ledger_crypto::secp256k1::public_key_bytes(&pk, false)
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
        let pk = self.private_key();
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&operation.input);
        let sig = open_ledger_crypto::secp256k1::sign_prehash_recoverable(&pk, &digest, |v| v)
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

struct Fixture {
    runtime: Runtime,
    keys: Arc<CryptoKeys>,
    session: SessionId,
}

fn setup() -> Fixture {
    let keys = Arc::new(CryptoKeys::new());
    let policy = CapabilitySet {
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
    };
    let mut runtime = Runtime::new(
        "vault-a",
        Default::default(),
        keys.clone(),
        Arc::new(open_ledger_crypto::NativeHostCrypto),
        Box::new(NoStorage),
    );
    runtime
        .register_module(Arc::new(EthereumFactory), &policy)
        .unwrap();
    let (session, _) = runtime.open_app("openledger.ethereum").unwrap();
    Fixture {
        runtime,
        keys,
        session,
    }
}

fn path_bytes() -> Vec<u8> {
    let path: [u32; 5] = [0x8000_002C, 0x8000_003C, 0x8000_0000, 0, 0];
    let mut out = vec![path.len() as u8];
    for c in path {
        out.extend_from_slice(&c.to_be_bytes());
    }
    out
}

fn apdu(ins: u8, p1: u8, p2: u8, data: &[u8]) -> Vec<u8> {
    assert!(data.len() <= 255);
    let mut out = vec![0xE0, ins, p1, p2, data.len() as u8];
    out.extend_from_slice(data);
    out
}

fn submit(fixture: &mut Fixture, frame: Vec<u8>) -> RuntimeReply {
    fixture
        .runtime
        .submit_wire(fixture.session, Wire::LedgerApdu, frame)
        .unwrap()
}

fn send_collecting(fixture: &mut Fixture, frame: Vec<u8>) {
    let reply = submit(fixture, frame);
    match reply {
        RuntimeReply::Emit {
            exchange_id,
            payload,
            state,
            ..
        } => {
            assert_eq!(payload, vec![0x90, 0x00], "expected 9000");
            assert_eq!(state, OperationState::Collecting);
            fixture
                .runtime
                .delivery_result(fixture.session, exchange_id, DeliveryAck::Acknowledged)
                .unwrap();
        }
        other => panic!("expected collecting emit, got {other:?}"),
    }
}

fn expect_review(reply: RuntimeReply) -> (ReviewId, ReviewDocument) {
    match reply {
        RuntimeReply::Review {
            review_id,
            document,
            ..
        } => (review_id, document),
        other => panic!("expected review, got {other:?}"),
    }
}

fn expect_emit(reply: RuntimeReply) -> Vec<u8> {
    match reply {
        RuntimeReply::Emit { payload, .. } => payload,
        other => panic!("expected emit, got {other:?}"),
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

fn field<'a>(doc: &'a ReviewDocument, key: &str) -> Option<&'a FieldValue> {
    doc.sections
        .iter()
        .flat_map(|s| s.fields.iter())
        .find(|f| f.label_key == key)
        .map(|f| &f.value)
}

// ── Official Ledger EIP-712 V1 wire builders ────────────────────────────

fn def_name(name: &str) -> Vec<u8> {
    apdu(0x1A, 0x00, 0x00, name.as_bytes())
}

fn def_field(
    type_code: u8,
    custom_name: Option<&str>,
    type_size: Option<u8>,
    arrays: &[Option<u8>], // None = dynamic [], Some(n) = fixed [n]
    key_name: &str,
) -> Vec<u8> {
    let mut desc = type_code & 0x0F;
    if type_size.is_some() {
        desc |= 0x40;
    }
    if !arrays.is_empty() {
        desc |= 0x80;
    }
    let mut data = vec![desc];
    if let Some(cname) = custom_name {
        data.push(cname.len() as u8);
        data.extend_from_slice(cname.as_bytes());
    }
    if let Some(sz) = type_size {
        data.push(sz);
    }
    if !arrays.is_empty() {
        data.push(arrays.len() as u8);
        for level in arrays {
            match level {
                None => data.push(0x00),
                Some(n) => {
                    data.push(0x01);
                    data.push(*n);
                }
            }
        }
    }
    data.push(key_name.len() as u8);
    data.extend_from_slice(key_name.as_bytes());
    apdu(0x1A, 0x00, 0xFF, &data)
}

fn impl_root(name: &str) -> Vec<u8> {
    apdu(0x1C, 0x00, 0x00, name.as_bytes())
}

fn impl_array(len: u8) -> Vec<u8> {
    apdu(0x1C, 0x00, 0x0F, &[len])
}

/// Streams a field value across one or more `E0 1C P2=0xFF` APDUs (handling > 253B chunking).
fn send_impl_field(fixture: &mut Fixture, raw: &[u8]) {
    let total = raw.len();
    assert!(total <= u16::MAX as usize);
    let first_max = 253; // 255 - 2 bytes length prefix
    let first_len = total.min(first_max);
    let mut first = Vec::with_capacity(2 + first_len);
    first.extend_from_slice(&(total as u16).to_be_bytes());
    first.extend_from_slice(&raw[..first_len]);
    let p1 = if first_len < total { 0x01 } else { 0x00 };
    send_collecting(fixture, apdu(0x1C, p1, 0xFF, &first));

    let mut offset = first_len;
    while offset < total {
        let end = (offset + 255).min(total);
        let p1 = if end < total { 0x01 } else { 0x00 };
        send_collecting(fixture, apdu(0x1C, p1, 0xFF, &raw[offset..end]));
        offset = end;
    }
}

fn u64_be_minimal(v: u64) -> Vec<u8> {
    if v == 0 {
        return vec![0];
    }
    let be = v.to_be_bytes();
    let start = be.iter().position(|&b| b != 0).unwrap();
    be[start..].to_vec()
}

struct SafeTxInput<'a> {
    chain_id: Option<u64>,
    safe: [u8; 20],
    to: [u8; 20],
    value: u64,
    data: &'a [u8],
    operation: u8,
    safe_tx_gas: u64,
    base_gas: u64,
    gas_price: u64,
    gas_token: [u8; 20],
    refund_receiver: [u8; 20],
    nonce: u64,
}

fn stream_safe_tx(fixture: &mut Fixture, tx: &SafeTxInput<'_>) -> RuntimeReply {
    // 1. Struct definitions
    send_collecting(fixture, def_name("EIP712Domain"));
    if tx.chain_id.is_some() {
        send_collecting(fixture, def_field(2, None, Some(32), &[], "chainId"));
    }
    send_collecting(fixture, def_field(3, None, None, &[], "verifyingContract"));

    send_collecting(fixture, def_name("SafeTx"));
    send_collecting(fixture, def_field(3, None, None, &[], "to"));
    send_collecting(fixture, def_field(2, None, Some(32), &[], "value"));
    send_collecting(fixture, def_field(7, None, None, &[], "data"));
    send_collecting(fixture, def_field(2, None, Some(1), &[], "operation"));
    send_collecting(fixture, def_field(2, None, Some(32), &[], "safeTxGas"));
    send_collecting(fixture, def_field(2, None, Some(32), &[], "baseGas"));
    send_collecting(fixture, def_field(2, None, Some(32), &[], "gasPrice"));
    send_collecting(fixture, def_field(3, None, None, &[], "gasToken"));
    send_collecting(fixture, def_field(3, None, None, &[], "refundReceiver"));
    send_collecting(fixture, def_field(2, None, Some(32), &[], "nonce"));

    // 2. Domain implementation
    send_collecting(fixture, impl_root("EIP712Domain"));
    if let Some(cid) = tx.chain_id {
        send_impl_field(fixture, &u64_be_minimal(cid));
    }
    send_impl_field(fixture, &tx.safe);

    // 3. SafeTx implementation
    send_collecting(fixture, impl_root("SafeTx"));
    send_impl_field(fixture, &tx.to);
    send_impl_field(fixture, &u64_be_minimal(tx.value));
    send_impl_field(fixture, tx.data);
    send_impl_field(fixture, &[tx.operation]);
    send_impl_field(fixture, &u64_be_minimal(tx.safe_tx_gas));
    send_impl_field(fixture, &u64_be_minimal(tx.base_gas));
    send_impl_field(fixture, &u64_be_minimal(tx.gas_price));
    send_impl_field(fixture, &tx.gas_token);
    send_impl_field(fixture, &tx.refund_receiver);
    send_impl_field(fixture, &u64_be_minimal(tx.nonce));

    // 4. Sign V1 (E0 0C P1=0x00 P2=0x01, path only)
    submit(fixture, apdu(0x0C, 0x00, 0x01, &path_bytes()))
}

/// Independent reference SafeTx EIP-712 hashes (matches Solidity Safe v1.3+/v1.4+/v1.5 and viem).
fn reference_safe_tx_hashes(tx: &SafeTxInput<'_>) -> ([u8; 32], [u8; 32]) {
    let mut domain_buf = Vec::new();
    if let Some(cid) = tx.chain_id {
        let domain_typehash =
            keccak256(b"EIP712Domain(uint256 chainId,address verifyingContract)");
        domain_buf.extend_from_slice(&domain_typehash);
        let mut w = [0u8; 32];
        w[24..].copy_from_slice(&cid.to_be_bytes());
        domain_buf.extend_from_slice(&w);
    } else {
        let domain_typehash = keccak256(b"EIP712Domain(address verifyingContract)");
        domain_buf.extend_from_slice(&domain_typehash);
    }
    let mut safe_w = [0u8; 32];
    safe_w[12..].copy_from_slice(&tx.safe);
    domain_buf.extend_from_slice(&safe_w);
    let domain_hash = keccak256(&domain_buf);

    let safe_tx_typehash = keccak256(
        b"SafeTx(address to,uint256 value,bytes data,uint8 operation,uint256 safeTxGas,uint256 baseGas,uint256 gasPrice,address gasToken,address refundReceiver,uint256 nonce)",
    );
    let mut struct_buf = Vec::new();
    struct_buf.extend_from_slice(&safe_tx_typehash);
    let push_addr = |buf: &mut Vec<u8>, a: &[u8; 20]| {
        let mut w = [0u8; 32];
        w[12..].copy_from_slice(a);
        buf.extend_from_slice(&w);
    };
    let push_u64 = |buf: &mut Vec<u8>, v: u64| {
        let mut w = [0u8; 32];
        w[24..].copy_from_slice(&v.to_be_bytes());
        buf.extend_from_slice(&w);
    };
    push_addr(&mut struct_buf, &tx.to);
    push_u64(&mut struct_buf, tx.value);
    struct_buf.extend_from_slice(&keccak256(tx.data));
    push_u64(&mut struct_buf, u64::from(tx.operation));
    push_u64(&mut struct_buf, tx.safe_tx_gas);
    push_u64(&mut struct_buf, tx.base_gas);
    push_u64(&mut struct_buf, tx.gas_price);
    push_addr(&mut struct_buf, &tx.gas_token);
    push_addr(&mut struct_buf, &tx.refund_receiver);
    push_u64(&mut struct_buf, tx.nonce);
    let struct_hash = keccak256(&struct_buf);

    (domain_hash, struct_hash)
}

// ── Tests ───────────────────────────────────────────────────────────────

#[test]
fn safe_tx_eth_transfer_is_clear_signed_and_matches_reference_hash() {
    let mut fixture = setup();
    let tx = SafeTxInput {
        chain_id: Some(1),
        safe: SAFE_ADDR,
        to: TARGET_ADDR,
        value: 1_000_000_000_000_000_000,
        data: &[],
        operation: 0,
        safe_tx_gas: 0,
        base_gas: 0,
        gas_price: 0,
        gas_token: ZERO_ADDR,
        refund_receiver: ZERO_ADDR,
        nonce: 7,
    };

    let (review_id, doc) = expect_review(stream_safe_tx(&mut fixture, &tx));
    assert_eq!(doc.operation, OperationKind::Message);
    assert_eq!(doc.parse_status, ParseStatus::Complete);
    assert_eq!(doc.sections[0].title_key, "review.section.safe_tx");
    assert_eq!(doc.network.name, "Ethereum");
    assert_eq!(doc.network.chain_id, Some(1));
    assert!(doc.risks.is_empty(), "expected no risks, got {:?}", doc.risks);

    assert!(matches!(
        field(&doc, "review.field.safe_operation"),
        Some(FieldValue::Text { value }) if value == "Call"
    ));
    assert!(matches!(
        field(&doc, "review.field.nonce"),
        Some(FieldValue::Text { value }) if value == "7"
    ));

    let (expected_domain, expected_struct) = reference_safe_tx_hashes(&tx);
    assert!(matches!(
        field(&doc, "review.field.domain_hash"),
        Some(FieldValue::Text { value }) if *value == format!("0x{}", hex::encode(expected_domain))
    ));
    assert!(matches!(
        field(&doc, "review.field.struct_hash"),
        Some(FieldValue::Text { value }) if *value == format!("0x{}", hex::encode(expected_struct))
    ));

    let sig = approve(&mut fixture, review_id);
    assert_eq!(sig.len(), 67);
    assert_eq!(&sig[65..], &[0x90, 0x00]);
    let expected_sig = open_ledger_biz::eth::sign_eip712(
        &fixture.keys.private_key(),
        &expected_domain,
        &expected_struct,
    )
    .unwrap();
    assert_eq!(&sig[..65], &expected_sig[..]);
}

#[test]
fn safe_tx_legacy_domain_without_chain_id_is_supported() {
    let mut fixture = setup();
    let tx = SafeTxInput {
        chain_id: None,
        safe: SAFE_ADDR,
        to: TARGET_ADDR,
        value: 42,
        data: &[],
        operation: 0,
        safe_tx_gas: 0,
        base_gas: 0,
        gas_price: 0,
        gas_token: ZERO_ADDR,
        refund_receiver: ZERO_ADDR,
        nonce: 0,
    };

    let (review_id, doc) = expect_review(stream_safe_tx(&mut fixture, &tx));
    assert_eq!(doc.parse_status, ParseStatus::Complete);
    assert_eq!(doc.sections[0].title_key, "review.section.safe_tx");
    let (expected_domain, expected_struct) = reference_safe_tx_hashes(&tx);
    let sig = approve(&mut fixture, review_id);
    let expected_sig = open_ledger_biz::eth::sign_eip712(
        &fixture.keys.private_key(),
        &expected_domain,
        &expected_struct,
    )
    .unwrap();
    assert_eq!(&sig[..65], &expected_sig[..]);
}

#[test]
fn safe_tx_with_erc20_transfer_decodes_inner_call() {
    let mut fixture = setup();
    let mut calldata = hex::decode("a9059cbb").unwrap();
    calldata.extend_from_slice(&[0u8; 12]);
    calldata.extend_from_slice(&[0xBBu8; 20]);
    calldata.extend_from_slice(&[0u8; 24]);
    calldata.extend_from_slice(&1_500_000u64.to_be_bytes());

    let tx = SafeTxInput {
        chain_id: Some(8453), // Base
        safe: SAFE_ADDR,
        to: TARGET_ADDR,
        value: 0,
        data: &calldata,
        operation: 0,
        safe_tx_gas: 0,
        base_gas: 0,
        gas_price: 0,
        gas_token: ZERO_ADDR,
        refund_receiver: ZERO_ADDR,
        nonce: 12,
    };

    let (review_id, doc) = expect_review(stream_safe_tx(&mut fixture, &tx));
    assert_eq!(doc.parse_status, ParseStatus::Complete);
    assert_eq!(doc.network.name, "Base");
    assert_eq!(doc.network.chain_id, Some(8453));
    assert!(doc.risks.is_empty());
    assert!(matches!(
        field(&doc, "review.field.method"),
        Some(FieldValue::Text { value }) if value == "transfer"
    ));
    assert!(matches!(
        field(&doc, "review.field.token_amount"),
        Some(FieldValue::Text { value }) if value == "1500000"
    ));

    let sig = approve(&mut fixture, review_id);
    let (expected_domain, expected_struct) = reference_safe_tx_hashes(&tx);
    let expected_sig = open_ledger_biz::eth::sign_eip712(
        &fixture.keys.private_key(),
        &expected_domain,
        &expected_struct,
    )
    .unwrap();
    assert_eq!(&sig[..65], &expected_sig[..]);
}

#[test]
fn safe_tx_delegatecall_and_gas_refund_raise_critical_risks() {
    let mut fixture = setup();
    let tx = SafeTxInput {
        chain_id: Some(1),
        safe: SAFE_ADDR,
        to: TARGET_ADDR,
        value: 0,
        data: &[0xde, 0xad, 0xbe, 0xef],
        operation: 1, // DelegateCall!
        safe_tx_gas: 100_000,
        base_gas: 21_000,
        gas_price: 50_000_000_000,
        gas_token: ZERO_ADDR,
        refund_receiver: [0x99u8; 20],
        nonce: 9,
    };

    let (review_id, doc) = expect_review(stream_safe_tx(&mut fixture, &tx));
    assert_eq!(doc.parse_status, ParseStatus::Partial);
    assert!(matches!(
        field(&doc, "review.field.safe_operation"),
        Some(FieldValue::Text { value }) if value == "DelegateCall"
    ));
    assert!(doc
        .risks
        .iter()
        .any(|r| r.code == "eth.delegatecall" && r.severity == RiskLevel::Critical));
    assert!(doc
        .risks
        .iter()
        .any(|r| r.code == "eth.safe_gas_refund" && r.severity == RiskLevel::Critical));
    assert!(doc
        .risks
        .iter()
        .any(|r| r.code == "eth.unknown_selector" && r.severity == RiskLevel::Warning));

    // Rejecting must return 6985 without signing.
    let rej = expect_emit(
        fixture
            .runtime
            .resolve_review(fixture.session, review_id, ReviewDecision::Reject)
            .unwrap(),
    );
    assert_eq!(rej, vec![0x69, 0x85]);
    assert_eq!(*fixture.keys.sign_calls.lock().unwrap(), 0);
}

#[test]
fn safe_tx_large_chunked_calldata_hashes_correctly() {
    let mut fixture = setup();
    let large_data = vec![0xABu8; 600]; // Forces 3 chunks (253 + 255 + 92)
    let tx = SafeTxInput {
        chain_id: Some(42161),
        safe: SAFE_ADDR,
        to: TARGET_ADDR,
        value: 0,
        data: &large_data,
        operation: 0,
        safe_tx_gas: 0,
        base_gas: 0,
        gas_price: 0,
        gas_token: ZERO_ADDR,
        refund_receiver: ZERO_ADDR,
        nonce: 3,
    };

    let (review_id, doc) = expect_review(stream_safe_tx(&mut fixture, &tx));
    assert_eq!(doc.parse_status, ParseStatus::Partial);
    let sig = approve(&mut fixture, review_id);
    let (expected_domain, expected_struct) = reference_safe_tx_hashes(&tx);
    let expected_sig = open_ledger_biz::eth::sign_eip712(
        &fixture.keys.private_key(),
        &expected_domain,
        &expected_struct,
    )
    .unwrap();
    assert_eq!(&sig[..65], &expected_sig[..]);
}

#[test]
fn generic_nested_struct_eip712_v1_with_filtering_noop_signs_correctly() {
    let mut fixture = setup();

    // Standard EIP-712 Mail example with nested Person struct + E0 1E filtering no-op.
    send_collecting(&mut fixture, def_name("EIP712Domain"));
    send_collecting(&mut fixture, def_field(5, None, None, &[], "name"));
    send_collecting(&mut fixture, def_field(2, None, Some(32), &[], "chainId"));

    send_collecting(&mut fixture, def_name("Person"));
    send_collecting(&mut fixture, def_field(5, None, None, &[], "name"));
    send_collecting(&mut fixture, def_field(3, None, None, &[], "wallet"));

    send_collecting(&mut fixture, def_name("Mail"));
    send_collecting(&mut fixture, def_field(0, Some("Person"), None, &[], "from"));
    send_collecting(&mut fixture, def_field(5, None, None, &[], "contents"));
    send_collecting(&mut fixture, def_field(2, None, Some(32), &[None], "tags"));

    // Optional E0 1E filtering APDU should be accepted cleanly.
    send_collecting(&mut fixture, apdu(0x1E, 0x00, 0x00, &[]));

    // Domain impl
    send_collecting(&mut fixture, impl_root("EIP712Domain"));
    send_impl_field(&mut fixture, b"Ether Mail");
    send_impl_field(&mut fixture, &u64_be_minimal(1));

    // Mail impl (auto-descends into Person, then contents, then dynamic array tags)
    send_collecting(&mut fixture, impl_root("Mail"));
    send_impl_field(&mut fixture, b"Alice");
    send_impl_field(&mut fixture, &[0x11u8; 20]);
    send_impl_field(&mut fixture, b"Hello, Bob!");
    send_collecting(&mut fixture, impl_array(2));
    send_impl_field(&mut fixture, &u64_be_minimal(10));
    send_impl_field(&mut fixture, &u64_be_minimal(20));

    let (review_id, doc) = expect_review(submit(&mut fixture, apdu(0x0C, 0x00, 0x01, &path_bytes())));
    assert_eq!(doc.sections[0].title_key, "review.section.eip712");
    assert_eq!(doc.parse_status, ParseStatus::Complete);
    assert!(matches!(
        field(&doc, "review.field.primary_type"),
        Some(FieldValue::Text { value }) if value == "Mail"
    ));

    // Compute reference domainHash and structHash independently.
    let domain_typehash = keccak256(b"EIP712Domain(string name,uint256 chainId)");
    let mut d_enc = Vec::new();
    d_enc.extend_from_slice(&domain_typehash);
    d_enc.extend_from_slice(&keccak256(b"Ether Mail"));
    let mut w1 = [0u8; 32];
    w1[31] = 1;
    d_enc.extend_from_slice(&w1);
    let expected_domain = keccak256(&d_enc);

    let person_typehash = keccak256(b"Person(string name,address wallet)");
    let mut p_enc = Vec::new();
    p_enc.extend_from_slice(&person_typehash);
    p_enc.extend_from_slice(&keccak256(b"Alice"));
    let mut wp = [0u8; 32];
    wp[12..].copy_from_slice(&[0x11u8; 20]);
    p_enc.extend_from_slice(&wp);
    let person_hash = keccak256(&p_enc);

    let mail_typehash = keccak256(
        b"Mail(Person from,string contents,uint256[] tags)Person(string name,address wallet)",
    );
    let mut tags_enc = Vec::new();
    let mut t10 = [0u8; 32];
    t10[31] = 10;
    let mut t20 = [0u8; 32];
    t20[31] = 20;
    tags_enc.extend_from_slice(&t10);
    tags_enc.extend_from_slice(&t20);
    let tags_hash = keccak256(&tags_enc);

    let mut m_enc = Vec::new();
    m_enc.extend_from_slice(&mail_typehash);
    m_enc.extend_from_slice(&person_hash);
    m_enc.extend_from_slice(&keccak256(b"Hello, Bob!"));
    m_enc.extend_from_slice(&tags_hash);
    let expected_struct = keccak256(&m_enc);

    let sig = approve(&mut fixture, review_id);
    let expected_sig = open_ledger_biz::eth::sign_eip712(
        &fixture.keys.private_key(),
        &expected_domain,
        &expected_struct,
    )
    .unwrap();
    assert_eq!(&sig[..65], &expected_sig[..]);
}
