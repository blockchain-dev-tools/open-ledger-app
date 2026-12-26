#![cfg(feature = "wasm")]

use std::sync::Arc;

use chain_app_api::manifest::{
    AccountProfile, CapabilitySet, ProtocolProfile, Wire, API_VERSION,
};
use chain_app_api::{
    wire, AppDescriptor, AppError, CancelReason, Curve, DeliveryAck, DerivationRule,
    DerivationScheme, Effect, Event, HostError, KeyService, PublicKey,
    PublicKeyRequest, ServiceResult, SessionConfig, SignAuthorization, SignOperation, Signature,
    StorageScope, StorageService,
};
use chain_app_runtime::{Budget, Runtime, RuntimeError, WasmError, WasmModuleFactory};

struct NoopKeys;

impl KeyService for NoopKeys {
    fn public_key(&self, _request: &PublicKeyRequest) -> Result<PublicKey, HostError> {
        Err(HostError::Denied("unused".into()))
    }

    fn sign(
        &self,
        _auth: &SignAuthorization,
        _operation: &SignOperation,
    ) -> Result<Signature, HostError> {
        Err(HostError::Denied("unused".into()))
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

fn dummy_descriptor() -> AppDescriptor {
    AppDescriptor {
        module_id: "openledger.test_wasm".into(),
        module_version: "0.1.0".into(),
        api_version: API_VERSION,
        review_schema_version: 1,
        storage_schema_version: 1,
        chain: None,
        protocol_profiles: vec![ProtocolProfile {
            name: "TestWasm".into(),
            version: "1.0".into(),
            wire: Wire::LedgerApdu,
            supported: vec!["test".into()],
            unsupported: Vec::new(),
            vector_sources: Vec::new(),
        }],
        account_profiles: vec![AccountProfile {
            network: "Test".into(),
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
                max_index: 100,
            }],
            allow_chain_code: false,
            allow_signing: false,
            allow_storage: false,
        },
    }
}

fn wat_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("\\{b:02x}")).collect()
}

fn pack_const(ptr: u32, len: u32) -> i64 {
    (((ptr as u64) << 32) | (len as u64)) as i64
}

fn base_wat(
    initial_pages: u32,
    extra_imports: &str,
    alloc_body: &str,
    step_body: &str,
    extra_data_offset: u32,
    extra_data: &[u8],
) -> Vec<u8> {
    let desc_bytes = wire::encode(&dummy_descriptor());
    let open_ok_bytes = wire::encode(&Ok::<(), AppError>(()));
    let desc_ptr = 64u32;
    let open_ptr = desc_ptr + desc_bytes.len() as u32 + 16;

    let mut wat = format!(
        r#"(module
            {extra_imports}
            (memory (export "memory") {initial_pages})
            (global $heap (mut i32) (i32.const 4096))
            (data (i32.const {desc_ptr}) "{desc_hex}")
            (data (i32.const {open_ptr}) "{open_hex}")
            (data (i32.const {extra_data_offset}) "{extra_hex}")
            (func (export "ol_alloc") (param $len i32) (result i32)
                {alloc_body}
            )
            (func (export "ol_dealloc") (param i32 i32))
            (func (export "ol_describe") (result i64)
                (i64.const {desc_packed})
            )
            (func (export "ol_open") (param i32 i32) (result i64)
                (i64.const {open_packed})
            )
            (func (export "ol_step") (param $ptr i32) (param $len i32) (result i64)
                {step_body}
            )
            (func (export "ol_close") (param i32 i32))
        )"#,
        desc_hex = wat_hex(&desc_bytes),
        open_hex = wat_hex(&open_ok_bytes),
        extra_hex = wat_hex(extra_data),
        desc_packed = pack_const(desc_ptr, desc_bytes.len() as u32),
        open_packed = pack_const(open_ptr, open_ok_bytes.len() as u32),
    );
    if wat.is_empty() {
        wat.clear();
    }
    wat::parse_str(&wat).expect("valid wat")
}

const DEFAULT_ALLOC: &str = r#"
    (local $p i32)
    (local.set $p (global.get $heap))
    (global.set $heap (i32.add (local.get $p) (local.get $len)))
    (local.get $p)
"#;

fn setup_runtime(budget: Budget) -> Runtime {
    Runtime::new(
        "vault-a",
        budget,
        Arc::new(NoopKeys),
        Arc::new(open_ledger_crypto::NativeHostCrypto),
        Box::new(NoStorage),
    )
}

#[test]
fn infinite_loop_in_step_trips_fuel_budget() {
    let wasm = base_wat(
        1,
        "",
        DEFAULT_ALLOC,
        "(loop $inf (br $inf)) (i64.const 0)",
        1024,
        &[],
    );
    let mut runtime = setup_runtime(Budget::default());
    let desc = runtime
        .register_wasm_module(&wasm, &CapabilitySet::default())
        .expect("module should register");
    let (session, _) = runtime.open_app(&desc.module_id).unwrap();

    let err = runtime
        .submit_wire(session, Wire::LedgerApdu, vec![0xE0, 0x02, 0x00, 0x00, 0x00])
        .unwrap_err();
    assert_eq!(err, RuntimeError::BudgetExceeded("wasm fuel"));
}

#[test]
fn memory_growth_beyond_2mib_is_blocked_and_large_initial_memory_fails() {
    // 1. 声明 33 页（> 2 MiB）必须在实例化阶段被 StoreLimits 拒绝。
    let too_large = base_wat(33, "", DEFAULT_ALLOC, "(i64.const 0)", 1024, &[]);
    let err = WasmModuleFactory::from_bytes(
        &too_large,
        Arc::new(open_ledger_crypto::NativeHostCrypto),
        Budget::default(),
    )
    .err()
    .expect("33 pages must be rejected");
    assert!(matches!(err, WasmError::Instantiate(_)), "{err:?}");

    // 2. 运行期尝试 (memory.grow 40) 必须返回 -1；模块检测到 -1 时回 Err("grow denied")。
    let denied_bytes = wire::encode(&Err::<Effect, AppError>(AppError::BadRequest(
        "grow denied".into(),
    )));
    let ok_bytes = wire::encode(&Ok::<Effect, AppError>(Effect::AwaitInput));
    let denied_ptr = 1024u32;
    let ok_ptr = 1280u32;

    let grow_wat = format!(
        r#"(module
            (memory (export "memory") 1)
            (global $heap (mut i32) (i32.const 4096))
            (data (i32.const 64) "{desc_hex}")
            (data (i32.const 512) "{open_hex}")
            (data (i32.const {denied_ptr}) "{denied_hex}")
            (data (i32.const {ok_ptr}) "{ok_hex}")
            (func (export "ol_alloc") (param $len i32) (result i32)
                {DEFAULT_ALLOC}
            )
            (func (export "ol_dealloc") (param i32 i32))
            (func (export "ol_describe") (result i64)
                (i64.const {desc_packed})
            )
            (func (export "ol_open") (param i32 i32) (result i64)
                (i64.const {open_packed})
            )
            (func (export "ol_step") (param i32 i32) (result i64)
                (if (result i64) (i32.eq (memory.grow (i32.const 40)) (i32.const -1))
                    (then (i64.const {denied_packed}))
                    (else (i64.const {ok_packed}))
                )
            )
            (func (export "ol_close") (param i32 i32))
        )"#,
        desc_hex = wat_hex(&wire::encode(&dummy_descriptor())),
        open_hex = wat_hex(&wire::encode(&Ok::<(), AppError>(()))),
        denied_hex = wat_hex(&denied_bytes),
        ok_hex = wat_hex(&ok_bytes),
        desc_packed = pack_const(64, wire::encode(&dummy_descriptor()).len() as u32),
        open_packed = pack_const(512, wire::encode(&Ok::<(), AppError>(())).len() as u32),
        denied_packed = pack_const(denied_ptr, denied_bytes.len() as u32),
        ok_packed = pack_const(ok_ptr, ok_bytes.len() as u32),
    );
    let wasm = wat::parse_str(&grow_wat).expect("valid wat");
    let mut runtime = setup_runtime(Budget::default());
    let desc = runtime
        .register_wasm_module(&wasm, &CapabilitySet::default())
        .unwrap();
    let (session, _) = runtime.open_app(&desc.module_id).unwrap();
    let err = runtime
        .submit_wire(session, Wire::LedgerApdu, vec![0xE0, 0x02])
        .unwrap_err();
    assert_eq!(err, RuntimeError::App(AppError::BadRequest("grow denied".into())));
}

#[test]
fn malicious_output_length_or_oob_pointer_is_rejected_without_panic() {
    let budget = Budget::default();
    let oversized = pack_const(1024, budget.max_accumulated_input as u32 + 1);
    let wasm_oversized = base_wat(
        1,
        "",
        DEFAULT_ALLOC,
        &format!("(i64.const {oversized})"),
        1024,
        &[],
    );
    let mut runtime = setup_runtime(budget.clone());
    let desc = runtime
        .register_wasm_module(&wasm_oversized, &CapabilitySet::default())
        .unwrap();
    let (session, _) = runtime.open_app(&desc.module_id).unwrap();
    let err = runtime
        .submit_wire(session, Wire::LedgerApdu, vec![0xE0, 0x02])
        .unwrap_err();
    assert!(matches!(err, RuntimeError::App(AppError::BadRequest(_))), "{err:?}");

    // 1 页内存 65536 B，返回 ptr=65500, len=100 越界。
    let oob = pack_const(65500, 100);
    let wasm_oob = base_wat(1, "", DEFAULT_ALLOC, &format!("(i64.const {oob})"), 1024, &[]);
    let mut runtime2 = setup_runtime(budget);
    let desc2 = runtime2
        .register_wasm_module(&wasm_oob, &CapabilitySet::default())
        .unwrap();
    let (session2, _) = runtime2.open_app(&desc2.module_id).unwrap();
    let err2 = runtime2
        .submit_wire(session2, Wire::LedgerApdu, vec![0xE0, 0x02])
        .unwrap_err();
    assert!(matches!(err2, RuntimeError::App(AppError::BadRequest(_))), "{err2:?}");
}

#[test]
fn disallowed_imports_are_rejected() {
    let wasi_wasm = base_wat(
        1,
        r#"(import "wasi_snapshot_preview1" "fd_write" (func (param i32 i32 i32 i32) (result i32)))"#,
        DEFAULT_ALLOC,
        "(i64.const 0)",
        1024,
        &[],
    );
    let err = WasmModuleFactory::from_bytes(
        &wasi_wasm,
        Arc::new(open_ledger_crypto::NativeHostCrypto),
        Budget::default(),
    )
    .err()
    .expect("wasi import must be rejected");
    assert!(matches!(err, WasmError::Instantiate(_)), "{err:?}");

    let unknown_host_wasm = base_wat(
        1,
        r#"(import "openledger_host_v1" "host_sign_secret" (func (param i32)))"#,
        DEFAULT_ALLOC,
        "(i64.const 0)",
        1024,
        &[],
    );
    let err2 = WasmModuleFactory::from_bytes(
        &unknown_host_wasm,
        Arc::new(open_ledger_crypto::NativeHostCrypto),
        Budget::default(),
    )
    .err()
    .expect("unknown host import must be rejected");
    assert!(matches!(err2, WasmError::Instantiate(_)), "{err2:?}");
}

#[test]
fn oversized_host_to_guest_input_is_rejected_before_guest_alloc() {
    let tight_budget = Budget {
        max_wire_payload: 8,
        ..Budget::default()
    };
    // `ol_alloc` 若被以 > 200 字节调用会立刻 unreachable；宿主要在此之前就拦截掉。
    let trap_on_large_alloc = r#"
        (local $p i32)
        (if (i32.gt_u (local.get $len) (i32.const 200))
            (then (unreachable))
        )
        (local.set $p (global.get $heap))
        (global.set $heap (i32.add (local.get $p) (local.get $len)))
        (local.get $p)
    "#;
    let wasm = base_wat(
        1,
        "",
        trap_on_large_alloc,
        "(i64.const 0)",
        1024,
        &[],
    );
    let factory = WasmModuleFactory::from_bytes(
        &wasm,
        Arc::new(open_ledger_crypto::NativeHostCrypto),
        tight_budget,
    )
    .unwrap();
    let mut app = chain_app_api::ModuleFactory::create(&factory);
    app.open(SessionConfig {
        session_id: 1,
        epoch: 1,
        granted: CapabilitySet::default(),
        public_config: Vec::new(),
    })
    .unwrap();

    let oversized_event = Event::Wire {
        exchange_id: 1,
        wire: Wire::LedgerApdu,
        payload: vec![0xAA; 300],
    };
    let crypto = open_ledger_crypto::NativeHostCrypto;
    let err = app.step(oversized_event, &crypto).unwrap_err();
    assert_eq!(err, AppError::BadRequest("budget exceeded: wasm input".into()));

    // 同时确认 `close` 在正常小输入下不会崩溃。
    app.close(CancelReason::HostShutdown);
    // 消除未用导入的编译警告。
    let _ = (
        std::mem::size_of::<DeliveryAck>(),
        std::mem::size_of::<ServiceResult>(),
    );
}

#[test]
fn step_trap_drops_live_instance_and_allows_clean_reopen() {
    // 第一次调用 ol_step 直接 unreachable（模拟 OutOfFuel / panic）；
    // 宿主必须丢弃受污染的 LiveInstance，后续 step 不再重入该实例，且重新 open 后恢复正常。
    let trap_step = "(unreachable)";
    let wasm = base_wat(1, "", DEFAULT_ALLOC, trap_step, 1024, &[]);
    let factory = WasmModuleFactory::from_bytes(
        &wasm,
        Arc::new(open_ledger_crypto::NativeHostCrypto),
        Budget::default(),
    )
    .unwrap();
    let mut app = chain_app_api::ModuleFactory::create(&factory);
    let config = SessionConfig {
        session_id: 1,
        epoch: 1,
        granted: CapabilitySet::default(),
        public_config: Vec::new(),
    };
    app.open(config.clone()).unwrap();

    let crypto = open_ledger_crypto::NativeHostCrypto;
    let first_err = app
        .step(
            Event::Wire {
                exchange_id: 1,
                wire: Wire::LedgerApdu,
                payload: vec![0xE0, 0x02, 0x00, 0x00, 0x00],
            },
            &crypto,
        )
        .unwrap_err();
    assert!(matches!(first_err, AppError::Internal(_)), "{first_err:?}");

    // trap 后实例已销毁：再次 step 返回 session not open，不会对已污染内存再次调用。
    let second_err = app
        .step(
            Event::Wire {
                exchange_id: 2,
                wire: Wire::LedgerApdu,
                payload: vec![0xE0, 0x02, 0x00, 0x00, 0x00],
            },
            &crypto,
        )
        .unwrap_err();
    assert_eq!(second_err, AppError::InvalidEvent("wasm session not open".into()));

    // 重新 open 创建干净的 Store 与实例，不会卡死。
    app.open(config).unwrap();
    app.close(CancelReason::HostShutdown);
}
