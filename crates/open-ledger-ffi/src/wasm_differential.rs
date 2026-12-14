//! Native (L1) 与 WASM (L2) 双模 7 链逐字节差分回归测试。
//!
//! 构建前置条件：先运行 `scripts/build_wasm_modules.sh` 编译 7 个独立 `.wasm` 模块。

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::fs;
use std::path::Path;
use std::ptr;
use std::sync::Arc;

use chain_app_api::{HostCrypto, ModuleFactory};
use chain_app_runtime::{Budget, WasmModuleFactory};
use open_ledger_crypto::{bip39, blake2b, hash160, secp256k1, sha256};

use crate::chain_host::{
    chain_host_derive_account, chain_host_free, chain_host_list_apps, chain_host_load_wasm,
    chain_host_new, chain_host_new_empty, chain_host_open_app, chain_host_resolve,
    chain_host_set_seed, chain_host_submit, ChainHost, BTC_MODULE_ID, MODULE_ID, NEAR_MODULE_ID,
    SOL_MODULE_ID, SUI_MODULE_ID, TON_MODULE_ID, TRON_MODULE_ID,
};
use crate::types::{free_ffi_result, FfiResult};

const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
                        abandon abandon abandon abandon abandon about";

const CHAIN_NAMES: [&str; 7] = [
    "ethereum", "bitcoin", "solana", "tron", "sui", "near", "ton",
];

struct HostGuard(*mut ChainHost);

impl HostGuard {
    fn as_ptr(&self) -> *mut ChainHost {
        self.0
    }
}

impl Drop for HostGuard {
    fn drop(&mut self) {
        unsafe { chain_host_free(self.0) };
    }
}

fn load_wasm_bytes(chain: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../wasm-modules/target/wasm32-unknown-unknown/release")
        .join(format!("chain_wasm_{chain}.wasm"));
    fs::read(&path).unwrap_or_else(|err| {
        panic!(
            "missing compiled WASM module {}: {err}. Run scripts/build_wasm_modules.sh first.",
            path.display()
        )
    })
}

fn seed_bytes() -> Vec<u8> {
    bip39::mnemonic_to_seed(MNEMONIC, "").unwrap().to_vec()
}

fn seed_hex() -> String {
    hex::encode(seed_bytes())
}

fn read_result(result: *mut FfiResult) -> String {
    assert!(!result.is_null(), "ffi returned null pointer");
    unsafe {
        let r = &*result;
        let msg = if r.error_msg.is_null() {
            String::new()
        } else {
            CStr::from_ptr(r.error_msg).to_string_lossy().into_owned()
        };
        assert_eq!(r.error_code, 0, "ffi error {}: {msg}", r.error_code);
        let data = CStr::from_ptr(r.data).to_str().unwrap().to_string();
        free_ffi_result(result);
        data
    }
}

fn build_native_host() -> HostGuard {
    let ptr = chain_host_new();
    assert!(!ptr.is_null(), "chain_host_new returned null");
    HostGuard(ptr)
}

fn build_wasm_host() -> HostGuard {
    let ptr = chain_host_new_empty();
    assert!(!ptr.is_null(), "chain_host_new_empty returned null");
    let guard = HostGuard(ptr);
    for chain in CHAIN_NAMES {
        let wasm = load_wasm_bytes(chain);
        let res = read_result(unsafe { chain_host_load_wasm(guard.as_ptr(), wasm.as_ptr(), wasm.len()) });
        assert!(res.contains("\"kind\":\"wasm_loaded\""), "{res}");
    }
    guard
}

fn set_seed_both(native: &HostGuard, wasm: &HostGuard, hex: &str) {
    let c_hex = CString::new(hex).unwrap();
    let n = read_result(unsafe { chain_host_set_seed(native.as_ptr(), c_hex.as_ptr()) });
    let w = read_result(unsafe { chain_host_set_seed(wasm.as_ptr(), c_hex.as_ptr()) });
    assert_eq!(w, n);
}

fn open_both(native: &HostGuard, wasm: &HostGuard, module_id: &str) {
    let c_id = CString::new(module_id).unwrap();
    let n = read_result(unsafe { chain_host_open_app(native.as_ptr(), c_id.as_ptr()) });
    let w = read_result(unsafe { chain_host_open_app(wasm.as_ptr(), c_id.as_ptr()) });
    assert_eq!(w, n, "open_app({module_id}) diverged");
}

fn submit_both(native: &HostGuard, wasm: &HostGuard, apdu: &[u8]) -> String {
    let c_apdu = CString::new(hex::encode(apdu)).unwrap();
    let n = read_result(unsafe { chain_host_submit(native.as_ptr(), c_apdu.as_ptr()) });
    let w = read_result(unsafe { chain_host_submit(wasm.as_ptr(), c_apdu.as_ptr()) });
    assert_eq!(
        w,
        n,
        "Native vs WASM submit diverged for APDU {}",
        hex::encode(apdu)
    );
    n
}

fn resolve_both(native: &HostGuard, wasm: &HostGuard, review_id: u64, approve: bool) -> String {
    let n = read_result(unsafe { chain_host_resolve(native.as_ptr(), review_id, u8::from(approve)) });
    let w = read_result(unsafe { chain_host_resolve(wasm.as_ptr(), review_id, u8::from(approve)) });
    assert_eq!(
        w, n,
        "Native vs WASM resolve({review_id}, approve={approve}) diverged"
    );
    n
}

fn emit_payload(json: &str) -> Vec<u8> {
    let marker = "\"payload\":\"";
    let start = json.find(marker).expect("emit payload") + marker.len();
    let end = json[start..].find('"').expect("payload end") + start;
    hex::decode(&json[start..end]).unwrap()
}

fn review_id(json: &str) -> u64 {
    assert!(json.contains("\"kind\":\"review\""), "expected review, got {json}");
    json.split("\"review_id\":")
        .nth(1)
        .and_then(|rest| rest.split(',').next())
        .and_then(|id| id.parse::<u64>().ok())
        .expect("review_id")
}

fn path_prefixed(components: &[u32]) -> Vec<u8> {
    let mut out = vec![components.len() as u8];
    for c in components {
        out.extend_from_slice(&c.to_be_bytes());
    }
    out
}

fn apdu(cla: u8, ins: u8, p1: u8, p2: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![cla, ins, p1, p2, data.len() as u8];
    out.extend_from_slice(data);
    out
}

// ── 测试 1：7 链 AppDescriptor 完全一致 ─────────────────────────────────

#[test]
fn all_seven_wasm_descriptors_match_native() {
    let natives: Vec<(&str, Box<dyn ModuleFactory>)> = vec![
        ("ethereum", Box::new(chain_app_ethereum::EthereumFactory)),
        ("bitcoin", Box::new(chain_app_bitcoin::BitcoinFactory)),
        ("solana", Box::new(chain_app_solana::SolanaFactory)),
        ("tron", Box::new(chain_app_tron::TronFactory)),
        ("sui", Box::new(chain_app_sui::SuiFactory)),
        ("near", Box::new(chain_app_near::NearFactory)),
        ("ton", Box::new(chain_app_ton::TonFactory)),
    ];

    let crypto: Arc<dyn HostCrypto> = Arc::new(open_ledger_crypto::NativeHostCrypto);
    for (chain, native) in natives {
        let bytes = load_wasm_bytes(chain);
        let wasm = WasmModuleFactory::from_bytes(&bytes, crypto.clone(), Budget::default())
            .unwrap_or_else(|e| panic!("failed to compile wasm for {chain}: {e}"));
        assert_eq!(
            wasm.describe(),
            native.describe(),
            "AppDescriptor mismatch for {chain}"
        );
    }
}

// ── 测试 2：chain_host_list_apps + 7 链本机账户派生逐字节一致 ────────────

#[test]
fn all_seven_chains_local_account_derivation_and_list_apps_match_native() {
    let native = build_native_host();
    let wasm = build_wasm_host();

    let static_list = read_result(unsafe { chain_host_list_apps(ptr::null_mut()) });
    let native_list = read_result(unsafe { chain_host_list_apps(native.as_ptr()) });
    let wasm_list = read_result(unsafe { chain_host_list_apps(wasm.as_ptr()) });
    assert_eq!(wasm_list, native_list);
    assert_eq!(wasm_list, static_list);

    set_seed_both(&native, &wasm, &seed_hex());

    let module_ids = [
        MODULE_ID,
        BTC_MODULE_ID,
        SOL_MODULE_ID,
        TRON_MODULE_ID,
        SUI_MODULE_ID,
        NEAR_MODULE_ID,
        TON_MODULE_ID,
    ];
    for module_id in module_ids {
        let c_id = CString::new(module_id).unwrap();
        for address_index in [0u32, 1u32] {
            let n = read_result(unsafe {
                chain_host_derive_account(native.as_ptr(), c_id.as_ptr(), 0, address_index)
            });
            let w = read_result(unsafe {
                chain_host_derive_account(wasm.as_ptr(), c_id.as_ptr(), 0, address_index)
            });
            assert_eq!(
                w, n,
                "derive_account diverged for {module_id} index={address_index}"
            );
            let decoded = String::from_utf8(emit_payload(&w)).unwrap();
            assert!(decoded.contains("\"address\":\""), "{decoded}");
            assert!(decoded.contains("\"public_key\":\""), "{decoded}");
        }
    }
}

// ── 轻量 RLP 编码器（仅供 ETH 测试，避免修改 Cargo.toml 依赖） ─────────────

fn rlp_encode_len(len: usize, offset: u8) -> Vec<u8> {
    if len <= 55 {
        vec![offset + len as u8]
    } else {
        let be = (len as u64).to_be_bytes();
        let trimmed: Vec<u8> = be.iter().copied().skip_while(|b| *b == 0).collect();
        let mut out = vec![offset + 55 + trimmed.len() as u8];
        out.extend_from_slice(&trimmed);
        out
    }
}

fn rlp_bytes(data: &[u8]) -> Vec<u8> {
    if data.len() == 1 && data[0] < 0x80 {
        vec![data[0]]
    } else {
        let mut out = rlp_encode_len(data.len(), 0x80);
        out.extend_from_slice(data);
        out
    }
}

fn rlp_u64(v: u64) -> Vec<u8> {
    if v == 0 {
        rlp_bytes(&[])
    } else {
        let be = v.to_be_bytes();
        let trimmed: Vec<u8> = be.iter().copied().skip_while(|b| *b == 0).collect();
        rlp_bytes(&trimmed)
    }
}

fn rlp_list(items: &[Vec<u8>]) -> Vec<u8> {
    let payload: Vec<u8> = items.concat();
    let mut out = rlp_encode_len(payload.len(), 0xC0);
    out.extend_from_slice(&payload);
    out
}

fn eth_erc20_transfer_legacy_tx() -> Vec<u8> {
    let mut calldata = hex::decode("a9059cbb").unwrap();
    calldata.extend_from_slice(&[0u8; 12]);
    calldata.extend_from_slice(&[0xAAu8; 20]);
    calldata.extend_from_slice(&[0u8; 24]);
    calldata.extend_from_slice(&1000u64.to_be_bytes());
    let to = [0x77u8; 20];
    rlp_list(&[
        rlp_u64(0),
        rlp_u64(2_000_000_000),
        rlp_u64(100_000),
        rlp_bytes(&to),
        rlp_u64(0),
        rlp_bytes(&calldata),
    ])
}

// ── BTC Merkle-PSBTv2 辅助 ───────────────────────────────────────────────

fn varint(value: u64) -> Vec<u8> {
    match value {
        0..=0xFC => vec![value as u8],
        0xFD..=0xFFFF => {
            let mut out = vec![0xFD];
            out.extend_from_slice(&(value as u16).to_le_bytes());
            out
        }
        _ => {
            let mut out = vec![0xFE];
            out.extend_from_slice(&(value as u32).to_le_bytes());
            out
        }
    }
}

fn merkle_largest_pow2_lt(n: usize) -> usize {
    if n.is_power_of_two() {
        n / 2
    } else {
        1 << (usize::BITS as usize - 1 - n.leading_zeros() as usize)
    }
}

fn merkle_elem_hash(el: &[u8]) -> [u8; 32] {
    let mut buf = vec![0x00];
    buf.extend_from_slice(el);
    sha256::hash(&buf)
}

fn merkle_combine(l: &[u8; 32], r: &[u8; 32]) -> [u8; 32] {
    let mut buf = vec![0x01];
    buf.extend_from_slice(l);
    buf.extend_from_slice(r);
    sha256::hash(&buf)
}

fn merkle_root(leaves: &[[u8; 32]], begin: usize, size: usize) -> [u8; 32] {
    if size == 1 {
        return leaves[begin];
    }
    let left = merkle_largest_pow2_lt(size);
    merkle_combine(
        &merkle_root(leaves, begin, left),
        &merkle_root(leaves, begin + left, size - left),
    )
}

fn merkle_proof(leaves: &[[u8; 32]], begin: usize, size: usize, idx: usize) -> Vec<[u8; 32]> {
    if size == 1 {
        return Vec::new();
    }
    let left = merkle_largest_pow2_lt(size);
    if idx < left {
        let mut p = merkle_proof(leaves, begin, left, idx);
        p.push(merkle_root(leaves, begin + left, size - left));
        p
    } else {
        let mut p = merkle_proof(leaves, begin + left, size - left, idx - left);
        p.push(merkle_root(leaves, begin, left));
        p
    }
}

struct PsbtHost {
    preimages: HashMap<[u8; 32], Vec<u8>>,
    trees: HashMap<[u8; 32], Vec<[u8; 32]>>,
    queue: Vec<Vec<u8>>,
    yielded: Vec<Vec<u8>>,
}

impl PsbtHost {
    fn new() -> Self {
        Self {
            preimages: HashMap::new(),
            trees: HashMap::new(),
            queue: Vec::new(),
            yielded: Vec::new(),
        }
    }

    fn add_preimage(&mut self, el: &[u8]) {
        self.preimages.insert(sha256::hash(el), el.to_vec());
    }

    fn add_list(&mut self, elements: &[Vec<u8>]) -> [u8; 32] {
        for el in elements {
            let mut prefixed = vec![0x00];
            prefixed.extend_from_slice(el);
            self.preimages.insert(sha256::hash(&prefixed), prefixed);
        }
        let leaves: Vec<[u8; 32]> = elements.iter().map(|e| merkle_elem_hash(e)).collect();
        let root = merkle_root(&leaves, 0, leaves.len());
        self.trees.insert(root, leaves);
        root
    }

    fn add_map(&mut self, pairs: &[(&[u8], Vec<u8>)]) -> Vec<u8> {
        let mut sorted: Vec<(Vec<u8>, Vec<u8>)> = pairs
            .iter()
            .map(|(k, v)| (k.to_vec(), v.clone()))
            .collect();
        sorted.sort_by(|a, b| a.0.cmp(&b.0));
        let keys: Vec<Vec<u8>> = sorted.iter().map(|(k, _)| k.clone()).collect();
        let vals: Vec<Vec<u8>> = sorted.iter().map(|(_, v)| v.clone()).collect();
        let kr = self.add_list(&keys);
        let vr = self.add_list(&vals);
        let mut out = varint(sorted.len() as u64);
        out.extend_from_slice(&kr);
        out.extend_from_slice(&vr);
        out
    }

    fn answer(&mut self, req: &[u8]) -> Vec<u8> {
        match req[0] {
            0x40 => {
                let hash: [u8; 32] = req[2..34].try_into().unwrap();
                let pre = self.preimages.get(&hash).expect("preimage").clone();
                let lp = varint(pre.len() as u64);
                let max = 255 - lp.len() - 1;
                let sent = pre.len().min(max);
                let mut out = lp;
                out.push(sent as u8);
                out.extend_from_slice(&pre[..sent]);
                if sent < pre.len() {
                    for b in &pre[sent..] {
                        self.queue.push(vec![*b]);
                    }
                }
                out
            }
            0x41 => {
                let root: [u8; 32] = req[1..33].try_into().unwrap();
                let mut c = 33usize;
                let read = |c: &mut usize| -> usize {
                    let f = req[*c];
                    *c += 1;
                    match f {
                        0xFD => {
                            let v = u16::from_le_bytes([req[*c], req[*c + 1]]) as usize;
                            *c += 2;
                            v
                        }
                        0xFE => {
                            let v = u32::from_le_bytes(req[*c..*c + 4].try_into().unwrap()) as usize;
                            *c += 4;
                            v
                        }
                        v => v as usize,
                    }
                };
                let size = read(&mut c);
                let idx = read(&mut c);
                let leaves = self.trees.get(&root).expect("tree");
                let proof = merkle_proof(leaves, 0, size, idx);
                let mut out = leaves[idx].to_vec();
                out.push(proof.len() as u8);
                out.push(proof.len() as u8);
                for node in proof {
                    out.extend_from_slice(&node);
                }
                out
            }
            0xA0 => {
                let el_len = self.queue.first().map(|e| e.len()).unwrap_or(0);
                let mut out = vec![0u8, el_len as u8];
                let mut count = 0u8;
                while !self.queue.is_empty() && out.len() + el_len <= 253 {
                    out.extend_from_slice(&self.queue.remove(0));
                    count += 1;
                }
                out[0] = count;
                out
            }
            0x10 => {
                self.yielded.push(req[1..].to_vec());
                Vec::new()
            }
            other => panic!("unexpected PSBT client cmd 0x{other:02x}"),
        }
    }
}

fn p2wpkh_script(pubkey: &[u8]) -> Vec<u8> {
    let mut script = vec![0x00, 0x14];
    script.extend_from_slice(&hash160::hash(pubkey));
    script
}

fn btc_pubkey_at(seed: &[u8], path: &str) -> Vec<u8> {
    let privkey = open_ledger_biz::hdkey::derive_secp256k1_private_key(seed, path).unwrap();
    secp256k1::public_key_bytes(&privkey, true).unwrap()
}

fn bip32_derivation_val(path: &[u32]) -> Vec<u8> {
    let mut out = vec![0x73, 0xC5, 0xDA, 0x0A];
    for c in path {
        out.extend_from_slice(&c.to_le_bytes());
    }
    out
}

fn pump_psbt_pair(
    native: &HostGuard,
    wasm: &HostGuard,
    psbt_host: &mut PsbtHost,
    mut reply: String,
) -> String {
    loop {
        if !reply.contains("\"kind\":\"emit\"") {
            return reply;
        }
        let payload = emit_payload(&reply);
        if !payload.ends_with(&[0xE0, 0x00]) {
            return reply;
        }
        let req = &payload[..payload.len() - 2];
        let resp = psbt_host.answer(req);
        assert!(resp.len() < 256);
        let frame = apdu(0xF8, 0x01, 0x00, 0x01, &resp);
        reply = submit_both(native, wasm, &frame);
    }
}

// ── Sui Block Protocol 辅助 ──────────────────────────────────────────────

fn encode_sui_le_path() -> Vec<u8> {
    let mut out = vec![5u8];
    for c in [0x8000_002Cu32, 0x8000_0310, 0x8000_0000, 0x8000_0000, 0x8000_0000] {
        out.extend_from_slice(&c.to_le_bytes());
    }
    out
}

fn drive_sui_pair(
    native: &HostGuard,
    wasm: &HostGuard,
    ins: u8,
    params: &[Vec<u8>],
) -> String {
    let mut blocks: HashMap<[u8; 32], Vec<u8>> = HashMap::new();
    let mut start_payload = vec![0x00u8];
    for param in params {
        let mut last = [0u8; 32];
        for chunk in param.chunks(180).collect::<Vec<_>>().into_iter().rev() {
            let mut block = Vec::with_capacity(32 + chunk.len());
            block.extend_from_slice(&last);
            block.extend_from_slice(chunk);
            last = sha256::hash(&block);
            blocks.insert(last, block);
        }
        start_payload.extend_from_slice(&last);
    }

    let mut reply = submit_both(native, wasm, &apdu(0x00, ins, 0x00, 0x00, &start_payload));
    loop {
        if !reply.contains("\"kind\":\"emit\"") {
            return reply;
        }
        let payload = emit_payload(&reply);
        let sw = &payload[payload.len() - 2..];
        if sw != [0x90, 0x00] {
            return reply;
        }
        let body = &payload[..payload.len() - 2];
        match body.first().copied() {
            Some(0x02) => {
                let hash: [u8; 32] = body[1..33].try_into().unwrap();
                let block = blocks.get(&hash).expect("sui block");
                let mut next = vec![0x01u8];
                next.extend_from_slice(block);
                reply = submit_both(native, wasm, &apdu(0x00, ins, 0x00, 0x00, &next));
            }
            Some(0x01) => return reply,
            other => panic!("unexpected sui response tag {other:?}"),
        }
    }
}

// ── 测试 3：7 链全部协议流 & 签名 Native vs WASM 逐字节一致 ─────────────

#[test]
fn all_seven_chains_apdu_and_signing_flows_match_native() {
    let native = build_native_host();
    let wasm = build_wasm_host();
    set_seed_both(&native, &wasm, &seed_hex());
    let seed = seed_bytes();

    // ── 1. ETH (openledger.ethereum) ────────────────────────────────────
    open_both(&native, &wasm, MODULE_ID);

    // E0 02: P1=0/P2=0, P1=0/P2=1 (chain code), P1=1 confirm approve & reject
    assert_eq!(emit_payload(&submit_both(&native, &wasm, &apdu(0xE0, 0x02, 0x00, 0x00, &[]))).last().copied(), Some(0x00));
    submit_both(&native, &wasm, &apdu(0xE0, 0x02, 0x00, 0x01, &[]));

    let confirm_json = submit_both(&native, &wasm, &apdu(0xE0, 0x02, 0x01, 0x00, &[]));
    let approved_addr = resolve_both(&native, &wasm, review_id(&confirm_json), true);
    assert_eq!(&emit_payload(&approved_addr)[emit_payload(&approved_addr).len() - 2..], &[0x90, 0x00]);

    let confirm_rej = submit_both(&native, &wasm, &apdu(0xE0, 0x02, 0x01, 0x00, &[]));
    let rej_json = resolve_both(&native, &wasm, review_id(&confirm_rej), false);
    assert_eq!(emit_payload(&rej_json), vec![0x69, 0x85]);

    // E0 08: personal message sign (approve & reject)
    let eth_path = path_prefixed(&[0x8000_002C, 0x8000_003C, 0x8000_0000, 0, 0]);
    let msg = b"Hello WASM L2";
    let mut pmsg_data = eth_path.clone();
    pmsg_data.extend_from_slice(&(msg.len() as u32).to_be_bytes());
    pmsg_data.extend_from_slice(msg);
    let msg_rev = submit_both(&native, &wasm, &apdu(0xE0, 0x08, 0x00, 0x00, &pmsg_data));
    let msg_sig = resolve_both(&native, &wasm, review_id(&msg_rev), true);
    assert_eq!(emit_payload(&msg_sig).len(), 67);

    let msg_rev_rej = submit_both(&native, &wasm, &apdu(0xE0, 0x08, 0x00, 0x00, &pmsg_data));
    let msg_rej = resolve_both(&native, &wasm, review_id(&msg_rev_rej), false);
    assert_eq!(emit_payload(&msg_rej), vec![0x69, 0x85]);

    // E0 04: legacy ERC-20 transfer(address,uint256) clear signing
    let erc20_tx = eth_erc20_transfer_legacy_tx();
    let mut tx_data = eth_path.clone();
    tx_data.extend_from_slice(&erc20_tx);
    let tx_rev = submit_both(&native, &wasm, &apdu(0xE0, 0x04, 0x00, 0x00, &tx_data));
    assert!(tx_rev.contains("\"value\":\"transfer\""), "{tx_rev}");
    let tx_sig = resolve_both(&native, &wasm, review_id(&tx_rev), true);
    assert_eq!(emit_payload(&tx_sig).len(), 67);

    // E0 0C: EIP-712
    let mut eip712_data = eth_path;
    eip712_data.extend_from_slice(&[0xABu8; 32]);
    eip712_data.extend_from_slice(&[0xCDu8; 32]);
    let eip712_rev = submit_both(&native, &wasm, &apdu(0xE0, 0x0C, 0x00, 0x00, &eip712_data));
    let eip712_sig = resolve_both(&native, &wasm, review_id(&eip712_rev), true);
    assert_eq!(emit_payload(&eip712_sig).len(), 67);

    // ── 2. BTC (openledger.bitcoin) ─────────────────────────────────────
    open_both(&native, &wasm, BTC_MODULE_ID);

    // E1 05 master fingerprint
    let mfp = emit_payload(&submit_both(&native, &wasm, &apdu(0xE1, 0x05, 0x00, 0x01, &[])));
    assert_eq!(mfp.len(), 6);

    // E1 00 extended pubkey m/84'/0'/0'
    let mut xpub_data = vec![0u8, 3u8];
    for c in [0x8000_0054u32, 0x8000_0000, 0x8000_0000] {
        xpub_data.extend_from_slice(&c.to_be_bytes());
    }
    let xpub = emit_payload(&submit_both(&native, &wasm, &apdu(0xE1, 0x00, 0x00, 0x01, &xpub_data)));
    assert!(std::str::from_utf8(&xpub[..xpub.len() - 2]).unwrap().starts_with("xpub"));

    // E1 40 all 4 address types
    for (p2, purpose) in [(0x00, 44u32), (0x01, 49), (0x02, 84), (0x04, 86)] {
        let p = path_prefixed(&[0x8000_0000 + purpose, 0x8000_0000, 0x8000_0000, 0, 0]);
        submit_both(&native, &wasm, &apdu(0xE1, 0x40, 0x00, p2, &p));
    }

    // E1 04 + F8 01 multi-round Merkle-PSBTv2 P2WPKH signing
    let mut psbt_host = PsbtHost::new();
    let spend_pub = btc_pubkey_at(&seed, "m/84'/0'/0'/0/0");
    let change_pub = btc_pubkey_at(&seed, "m/84'/0'/0'/1/0");
    let recipient_script = p2wpkh_script(&btc_pubkey_at(&seed, "m/84'/0'/0'/0/7"));

    let mut witness_utxo = 100_000u64.to_le_bytes().to_vec();
    witness_utxo.extend_from_slice(&varint(22));
    witness_utxo.extend_from_slice(&p2wpkh_script(&spend_pub));

    let spend_deriv_key = [&[0x06u8][..], &spend_pub[..]].concat();
    let change_deriv_key = [&[0x02u8][..], &change_pub[..]].concat();
    let input_commit = psbt_host.add_map(&[
        (&[0x0E], vec![0x11; 32]),
        (&[0x0F], 0u32.to_le_bytes().to_vec()),
        (&[0x10], 0xFFFF_FFFDu32.to_le_bytes().to_vec()),
        (&[0x01], witness_utxo),
        (&spend_deriv_key, bip32_derivation_val(&[0x8000_0054, 0x8000_0000, 0x8000_0000, 0, 0])),
    ]);
    let paid_commit = psbt_host.add_map(&[
        (&[0x03], 60_000u64.to_le_bytes().to_vec()),
        (&[0x04], recipient_script),
    ]);
    let change_commit = psbt_host.add_map(&[
        (&[0x03], 30_000u64.to_le_bytes().to_vec()),
        (&[0x04], p2wpkh_script(&change_pub)),
        (&change_deriv_key, bip32_derivation_val(&[0x8000_0054, 0x8000_0000, 0x8000_0000, 1, 0])),
    ]);
    let global_commit = psbt_host.add_map(&[
        (&[0x02], 2u32.to_le_bytes().to_vec()),
        (&[0x03], 0u32.to_le_bytes().to_vec()),
        (&[0x04], varint(1)),
        (&[0x05], varint(2)),
        (&[0xFB], 2u32.to_le_bytes().to_vec()),
    ]);
    let inputs_root = psbt_host.add_list(std::slice::from_ref(&input_commit));
    let outputs_root = psbt_host.add_list(&[paid_commit, change_commit]);

    let template = b"wpkh(@0/**)".to_vec();
    psbt_host.add_preimage(&template);
    let key_info = b"[73c5da0a/84'/0'/0']xpub6CatWdiZiodmUeTDp8LT5or8nmbKNcuyvz7WyksVFkKB4RHwCD3XyuvPEbvqAQY3rAPshWcMLoP2fMFMKHPJ4ZeZXYVUhLv1VMrjPC7PW6V".to_vec();
    let keys_root = psbt_host.add_list(std::slice::from_ref(&key_info));
    let mut policy_bytes = vec![0x02, 0x00];
    policy_bytes.extend_from_slice(&varint(template.len() as u64));
    policy_bytes.extend_from_slice(&sha256::hash(&template));
    policy_bytes.extend_from_slice(&varint(1));
    policy_bytes.extend_from_slice(&keys_root);
    psbt_host.add_preimage(&policy_bytes);
    let wallet_id = sha256::hash(&policy_bytes);

    let mut psbt_data = global_commit;
    psbt_data.extend_from_slice(&varint(1));
    psbt_data.extend_from_slice(&inputs_root);
    psbt_data.extend_from_slice(&varint(2));
    psbt_data.extend_from_slice(&outputs_root);
    psbt_data.extend_from_slice(&wallet_id);
    psbt_data.extend_from_slice(&[0u8; 32]);

    let psbt_first = submit_both(&native, &wasm, &apdu(0xE1, 0x04, 0x00, 0x01, &psbt_data));
    let psbt_rev = pump_psbt_pair(&native, &wasm, &mut psbt_host, psbt_first);
    let psbt_approved = resolve_both(&native, &wasm, review_id(&psbt_rev), true);
    let psbt_done = pump_psbt_pair(&native, &wasm, &mut psbt_host, psbt_approved);
    assert_eq!(emit_payload(&psbt_done), vec![0x90, 0x00]);
    assert_eq!(psbt_host.yielded.len(), 1);

    // ── 3. SOL (openledger.solana) ──────────────────────────────────────
    open_both(&native, &wasm, SOL_MODULE_ID);
    let sol_path = path_prefixed(&[0x8000_002C, 0x8000_01F5, 0x8000_0000, 0x8000_0000]);
    assert_eq!(emit_payload(&submit_both(&native, &wasm, &apdu(0xE0, 0x05, 0x00, 0x00, &sol_path))).len(), 34);

    let mut sol_data = sol_path;
    sol_data.extend_from_slice(b"wasm-sol-tx-payload");
    let sol_rev = submit_both(&native, &wasm, &apdu(0xE0, 0x06, 0x00, 0x00, &sol_data));
    let sol_sig = resolve_both(&native, &wasm, review_id(&sol_rev), true);
    assert_eq!(emit_payload(&sol_sig).len(), 66);

    let sol_rev_rej = submit_both(&native, &wasm, &apdu(0xE0, 0x06, 0x00, 0x00, &sol_data));
    assert_eq!(emit_payload(&resolve_both(&native, &wasm, review_id(&sol_rev_rej), false)), vec![0x69, 0x85]);

    // ── 4. TRON (openledger.tron) ───────────────────────────────────────
    open_both(&native, &wasm, TRON_MODULE_ID);
    let tron_path = path_prefixed(&[0x8000_002C, 0x8000_00C3, 0x8000_0000, 0, 0]);
    submit_both(&native, &wasm, &apdu(0xE0, 0x02, 0x00, 0x00, &tron_path));

    let mut tron_hash = tron_path.clone();
    tron_hash.extend_from_slice(&[0x11u8; 32]);
    let th_rev = submit_both(&native, &wasm, &apdu(0xE0, 0x05, 0x00, 0x00, &tron_hash));
    assert_eq!(emit_payload(&resolve_both(&native, &wasm, review_id(&th_rev), true)).len(), 67);

    let tron_msg = b"hello tron wasm";
    let mut tm_data = tron_path.clone();
    tm_data.extend_from_slice(&(tron_msg.len() as u32).to_be_bytes());
    tm_data.extend_from_slice(tron_msg);
    let tm_rev = submit_both(&native, &wasm, &apdu(0xE0, 0x08, 0x00, 0x00, &tm_data));
    assert_eq!(emit_payload(&resolve_both(&native, &wasm, review_id(&tm_rev), true)).len(), 67);

    let mut tip_data = tron_path;
    tip_data.extend_from_slice(&[0x22u8; 32]);
    tip_data.extend_from_slice(&[0x33u8; 32]);
    let tip_rev = submit_both(&native, &wasm, &apdu(0xE0, 0x0C, 0x00, 0x00, &tip_data));
    assert_eq!(emit_payload(&resolve_both(&native, &wasm, review_id(&tip_rev), true)).len(), 67);

    // ── 5. SUI (openledger.sui, Block Protocol) ─────────────────────────
    open_both(&native, &wasm, SUI_MODULE_ID);
    let sui_ver = emit_payload(&drive_sui_pair(&native, &wasm, 0x00, &[vec![0x00]]));
    assert_eq!(sui_ver, b"\x01\x01\x05\x0bsui\x90\x00");

    let sui_path = encode_sui_le_path();
    let sui_addr = emit_payload(&drive_sui_pair(&native, &wasm, 0x02, std::slice::from_ref(&sui_path)));
    assert_eq!(sui_addr.len(), 1 + 1 + 32 + 1 + 32 + 2);

    let sui_priv = open_ledger_biz::hdkey::derive_ed25519_private_key(&seed, "m/44'/784'/0'/0'/0'").unwrap();
    let sui_pub = open_ledger_crypto::ed25519::public_key_bytes(&sui_priv).unwrap();
    let mut sui_sender_pre = vec![0u8];
    sui_sender_pre.extend_from_slice(&sui_pub);
    let sui_sender = blake2b::hash(&sui_sender_pre);

    let mut sui_tx = vec![0x00, 0x00, 0x00, 0x00, 0x00, 2];
    sui_tx.extend_from_slice(&[0x00, 0x08]);
    sui_tx.extend_from_slice(&1_500_000_000u64.to_le_bytes());
    sui_tx.extend_from_slice(&[0x00, 0x20]);
    sui_tx.extend_from_slice(&[0xABu8; 32]);
    sui_tx.extend_from_slice(&[2, 0x02, 0x00, 1, 0x01, 0x00, 0x00, 0x01, 1, 0x02, 0x00, 0x00, 0x01, 0x01, 0x00]);
    sui_tx.extend_from_slice(&sui_sender);
    sui_tx.push(0);
    sui_tx.extend_from_slice(&sui_sender);
    sui_tx.extend_from_slice(&1u64.to_le_bytes());
    sui_tx.extend_from_slice(&2_000_000u64.to_le_bytes());
    sui_tx.push(0x00);

    let mut sui_tx_param = Vec::with_capacity(4 + sui_tx.len());
    sui_tx_param.extend_from_slice(&(sui_tx.len() as u32).to_le_bytes());
    sui_tx_param.extend_from_slice(&sui_tx);
    let sui_tx_rev = drive_sui_pair(&native, &wasm, 0x03, &[sui_tx_param, sui_path]);
    let sui_tx_sig = resolve_both(&native, &wasm, review_id(&sui_tx_rev), true);
    assert_eq!(emit_payload(&sui_tx_sig).len(), 1 + 64 + 2);

    // ── 6. NEAR (openledger.near) ───────────────────────────────────────
    open_both(&native, &wasm, NEAR_MODULE_ID);
    let near_path: Vec<u8> = [0x8000_002Cu32, 0x8000_018D, 0x8000_0000, 0x8000_0000, 0x8000_0001]
        .iter()
        .flat_map(|c| c.to_be_bytes())
        .collect();
    let near_pk = emit_payload(&submit_both(&native, &wasm, &apdu(0x80, 0x04, 0x01, 0x57, &near_path)));
    assert_eq!(near_pk.len(), 34);

    let near_confirm = submit_both(&native, &wasm, &apdu(0x80, 0x04, 0x00, 0x57, &near_path));
    assert_eq!(emit_payload(&resolve_both(&native, &wasm, review_id(&near_confirm), true)).len(), 34);

    let near_str = |s: &str| -> Vec<u8> {
        let mut v = (s.len() as u32).to_le_bytes().to_vec();
        v.extend_from_slice(s.as_bytes());
        v
    };
    let mut near_tx = Vec::new();
    near_tx.extend_from_slice(&near_str("alice.near"));
    near_tx.push(0);
    near_tx.extend_from_slice(&near_pk[..32]);
    near_tx.extend_from_slice(&7u64.to_le_bytes());
    near_tx.extend_from_slice(&near_str("bob.near"));
    near_tx.extend_from_slice(&[0x11; 32]);
    near_tx.extend_from_slice(&1u32.to_le_bytes());
    near_tx.push(3);
    near_tx.extend_from_slice(&1_000_000_000_000_000_000_000_000u128.to_le_bytes());

    let mut near_first = near_path;
    near_first.extend_from_slice(&near_tx[..10]);
    assert_eq!(emit_payload(&submit_both(&native, &wasm, &apdu(0x80, 0x02, 0x00, 0x57, &near_first))), vec![0x90, 0x00]);
    let near_rev = submit_both(&native, &wasm, &apdu(0x80, 0x02, 0x80, 0x57, &near_tx[10..]));
    let near_sig = resolve_both(&native, &wasm, review_id(&near_rev), true);
    assert_eq!(emit_payload(&near_sig).len(), 66);

    // ── 7. TON (openledger.ton) ─────────────────────────────────────────
    open_both(&native, &wasm, TON_MODULE_ID);
    let ton_path = path_prefixed(&[0x8000_002C, 0x8000_025F, 0x8000_0000, 0x8000_0000, 0x8000_0000, 0x8000_0000]);
    let ton_pk = emit_payload(&submit_both(&native, &wasm, &apdu(0xE0, 0x05, 0x00, 0x00, &ton_path)));
    assert_eq!(ton_pk.len(), 34);

    assert_eq!(emit_payload(&submit_both(&native, &wasm, &apdu(0xE0, 0x06, 0x00, 0x03, &ton_path))), vec![0x90, 0x00]);
    let mut ton_tx = vec![0x00];
    ton_tx.extend_from_slice(&1u32.to_be_bytes());
    ton_tx.extend_from_slice(&0x6000_0000u32.to_be_bytes());
    ton_tx.push(8);
    ton_tx.extend_from_slice(&1_000_000_000u64.to_be_bytes());
    ton_tx.push(0x00);
    ton_tx.extend_from_slice(&[0xAB; 32]);
    ton_tx.push(0x00);
    ton_tx.push(0x03);
    ton_tx.extend_from_slice(&[0x00, 0x00, 0x00]);
    let ton_rev = submit_both(&native, &wasm, &apdu(0xE0, 0x06, 0x00, 0x00, &ton_tx));
    let ton_sig = resolve_both(&native, &wasm, review_id(&ton_rev), true);
    assert_eq!(emit_payload(&ton_sig).len(), 100);
}

// ── 测试 4：ETH EIP-712 V1 SafeTx clear-signing Native vs WASM 逐字节一致 ──

fn eip712_def_field(type_code: u8, type_size: Option<u8>, key: &str) -> Vec<u8> {
    let mut desc = type_code & 0x0F;
    if type_size.is_some() {
        desc |= 0x40;
    }
    let mut data = vec![desc];
    if let Some(sz) = type_size {
        data.push(sz);
    }
    data.push(key.len() as u8);
    data.extend_from_slice(key.as_bytes());
    apdu(0xE0, 0x1A, 0x00, 0xFF, &data)
}

fn eip712_impl_field(raw: &[u8]) -> Vec<u8> {
    let mut data = Vec::with_capacity(2 + raw.len());
    data.extend_from_slice(&(raw.len() as u16).to_be_bytes());
    data.extend_from_slice(raw);
    apdu(0xE0, 0x1C, 0x00, 0xFF, &data)
}

#[test]
fn ethereum_eip712_v1_safe_tx_clear_signing_matches_native() {
    let native = build_native_host();
    let wasm = build_wasm_host();
    set_seed_both(&native, &wasm, &seed_hex());
    open_both(&native, &wasm, MODULE_ID);

    let eth_path = path_prefixed(&[0x8000_002C, 0x8000_003C, 0x8000_0000, 0, 0]);
    let safe_addr = [0xA0u8; 20];
    let token_addr = [0x33u8; 20];
    let zero_addr = [0x00u8; 20];

    let mut erc20_transfer = hex::decode("a9059cbb").unwrap();
    erc20_transfer.extend_from_slice(&[0u8; 12]);
    erc20_transfer.extend_from_slice(&[0xBBu8; 20]);
    erc20_transfer.extend_from_slice(&[0u8; 24]);
    erc20_transfer.extend_from_slice(&1_500_000u64.to_be_bytes());

    // Stream struct definitions + domain + SafeTx (ERC-20 transfer, operation=0)
    let frames: Vec<Vec<u8>> = vec![
        apdu(0xE0, 0x1A, 0x00, 0x00, b"EIP712Domain"),
        eip712_def_field(2, Some(32), "chainId"),
        eip712_def_field(3, None, "verifyingContract"),
        apdu(0xE0, 0x1A, 0x00, 0x00, b"SafeTx"),
        eip712_def_field(3, None, "to"),
        eip712_def_field(2, Some(32), "value"),
        eip712_def_field(7, None, "data"),
        eip712_def_field(2, Some(1), "operation"),
        eip712_def_field(2, Some(32), "safeTxGas"),
        eip712_def_field(2, Some(32), "baseGas"),
        eip712_def_field(2, Some(32), "gasPrice"),
        eip712_def_field(3, None, "gasToken"),
        eip712_def_field(3, None, "refundReceiver"),
        eip712_def_field(2, Some(32), "nonce"),
        apdu(0xE0, 0x1C, 0x00, 0x00, b"EIP712Domain"),
        eip712_impl_field(&[1]),
        eip712_impl_field(&safe_addr),
        apdu(0xE0, 0x1C, 0x00, 0x00, b"SafeTx"),
        eip712_impl_field(&token_addr),
        eip712_impl_field(&[0]),
        eip712_impl_field(&erc20_transfer),
        eip712_impl_field(&[0]),
        eip712_impl_field(&[0]),
        eip712_impl_field(&[0]),
        eip712_impl_field(&[0]),
        eip712_impl_field(&zero_addr),
        eip712_impl_field(&zero_addr),
        eip712_impl_field(&[7]),
    ];

    for frame in &frames {
        let reply = submit_both(&native, &wasm, frame);
        assert_eq!(emit_payload(&reply), vec![0x90, 0x00]);
    }

    let rev = submit_both(&native, &wasm, &apdu(0xE0, 0x0C, 0x00, 0x01, &eth_path));
    assert!(rev.contains("\"title_key\":\"review.section.safe_tx\""), "{rev}");
    assert!(rev.contains("\"value\":\"transfer\""), "{rev}");
    assert!(rev.contains("\"value\":\"1500000\""), "{rev}");
    let sig = resolve_both(&native, &wasm, review_id(&rev), true);
    assert_eq!(emit_payload(&sig).len(), 67);
}
