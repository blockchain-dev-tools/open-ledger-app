//! 宿主 WASM 沙箱加载器（模式 L2，基于 `wasmi` 纯解释器）。
//!
//! 落实 [D-022 §5.2](../../../decisions/D-022-independent-chain-sdk-and-host-crypto.md)
//! 的四项工程约束：
//! 1. 版本化 Host Import 命名空间 `"openledger_host_v1"`（仅暴露 7 个无状态密码学原语）；
//! 2. 线性内存上限 2 MiB（32 页 × 64 KiB）、表元素上限 1024；
//! 3. `ol_alloc` / 返回切片守卫直接绑定 `Budget` 常量（不硬编码脱钩数字）；
//! 4. 开启 `consume_fuel(true)` 计步熔断，耗尽映射为 `RuntimeError::BudgetExceeded("wasm fuel")`。

use std::sync::Arc;

use chain_app_api::wire;
use chain_app_api::{
    AppDescriptor, AppError, CancelReason, ChainApp, Effect, Event, HostCrypto, ModuleFactory,
    SessionConfig,
};
use wasmi::{
    Caller, Config, Engine, Extern, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder,
    TrapCode, TypedFunc,
};

use crate::budget::Budget;

/// Guest 导入表固定的命名空间。
pub const HOST_IMPORT_MODULE: &str = "openledger_host_v1";
/// 单个链模块实例允许的最大线性内存：2 MiB（32 页 × 64 KiB）。
pub const MAX_LINEAR_MEMORY_BYTES: usize = 2 * 1024 * 1024;
/// 单个链模块实例允许的最大表元素数。
pub const MAX_TABLE_ELEMENTS: usize = 1024;
/// Postcard + `WIRE_VERSION` + `Event` 元组在 `max_wire_payload` 之外的固定封装开销上限。
pub const WIRE_ENVELOPE_OVERHEAD: usize = 256;
/// 单次 `open` / `step` / `describe` 调用注入的默认燃料预算。
pub const DEFAULT_FUEL_PER_CALL: u64 = 10_000_000;

pub(crate) const WASM_FUEL_ERROR: &str = "wasm fuel";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WasmError {
    #[error("wasm compile error: {0}")]
    Compile(String),
    #[error("wasm instantiate error: {0}")]
    Instantiate(String),
    #[error("wasm missing required export: {0}")]
    MissingExport(&'static str),
    #[error("wasm host call error: {0}")]
    HostCall(String),
    #[error("wasm wire error: {0}")]
    Wire(String),
    #[error("wasm budget exceeded: {0}")]
    BudgetExceeded(&'static str),
    #[error("wasm fuel exhausted")]
    FuelExhausted,
}

struct StoreState {
    crypto: Arc<dyn HostCrypto>,
    limits: StoreLimits,
    max_host_input: usize,
}

#[derive(Clone)]
struct GuestExports {
    memory: Memory,
    alloc: TypedFunc<u32, u32>,
    dealloc: TypedFunc<(u32, u32), ()>,
    describe: TypedFunc<(), u64>,
    open: TypedFunc<(u32, u32), u64>,
    step: TypedFunc<(u32, u32), u64>,
    close: TypedFunc<(u32, u32), ()>,
}

impl GuestExports {
    fn resolve(store: &Store<StoreState>, instance: &wasmi::Instance) -> Result<Self, WasmError> {
        let memory = instance
            .get_memory(store, "memory")
            .ok_or(WasmError::MissingExport("memory"))?;
        let alloc = instance
            .get_typed_func::<u32, u32>(store, "ol_alloc")
            .map_err(|_| WasmError::MissingExport("ol_alloc"))?;
        let dealloc = instance
            .get_typed_func::<(u32, u32), ()>(store, "ol_dealloc")
            .map_err(|_| WasmError::MissingExport("ol_dealloc"))?;
        let describe = instance
            .get_typed_func::<(), u64>(store, "ol_describe")
            .map_err(|_| WasmError::MissingExport("ol_describe"))?;
        let open = instance
            .get_typed_func::<(u32, u32), u64>(store, "ol_open")
            .map_err(|_| WasmError::MissingExport("ol_open"))?;
        let step = instance
            .get_typed_func::<(u32, u32), u64>(store, "ol_step")
            .map_err(|_| WasmError::MissingExport("ol_step"))?;
        let close = instance
            .get_typed_func::<(u32, u32), ()>(store, "ol_close")
            .map_err(|_| WasmError::MissingExport("ol_close"))?;
        Ok(Self {
            memory,
            alloc,
            dealloc,
            describe,
            open,
            step,
            close,
        })
    }
}

/// 将静态 `.wasm` 字节编译并验证为 [`ModuleFactory`]。
pub struct WasmModuleFactory {
    engine: Engine,
    module: Module,
    descriptor: AppDescriptor,
    crypto: Arc<dyn HostCrypto>,
    budget: Budget,
    fuel_per_call: u64,
}

impl WasmModuleFactory {
    /// 编译 `.wasm` 字节、校验导入导出与初始内存上限，并读取 `AppDescriptor`。
    pub fn from_bytes(
        wasm_bytes: &[u8],
        crypto: Arc<dyn HostCrypto>,
        budget: Budget,
    ) -> Result<Self, WasmError> {
        Self::from_bytes_with_fuel(wasm_bytes, crypto, budget, DEFAULT_FUEL_PER_CALL)
    }

    /// 与 [`Self::from_bytes`] 相同，允许单测注入自定义单步燃料上限。
    pub fn from_bytes_with_fuel(
        wasm_bytes: &[u8],
        crypto: Arc<dyn HostCrypto>,
        budget: Budget,
        fuel_per_call: u64,
    ) -> Result<Self, WasmError> {
        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config);
        let module =
            Module::new(&engine, wasm_bytes).map_err(|e| WasmError::Compile(e.to_string()))?;

        let (mut store, exports) =
            instantiate_guest(&engine, &module, crypto.clone(), &budget, fuel_per_call)?;
        let packed = exports
            .describe
            .call(&mut store, ())
            .map_err(map_wasmi_error)?;
        let bytes =
            read_guest_output(&mut store, &exports, packed, budget.max_accumulated_input)?;
        let descriptor: AppDescriptor =
            wire::decode(&bytes).map_err(|e| WasmError::Wire(e.to_string()))?;

        Ok(Self {
            engine,
            module,
            descriptor,
            crypto,
            budget,
            fuel_per_call,
        })
    }
}

impl ModuleFactory for WasmModuleFactory {
    fn describe(&self) -> AppDescriptor {
        self.descriptor.clone()
    }

    fn create(&self) -> Box<dyn ChainApp> {
        Box::new(WasmChainApp {
            engine: self.engine.clone(),
            module: self.module.clone(),
            crypto: self.crypto.clone(),
            budget: self.budget.clone(),
            fuel_per_call: self.fuel_per_call,
            live: None,
        })
    }
}

struct LiveInstance {
    store: Store<StoreState>,
    exports: GuestExports,
}

struct WasmChainApp {
    engine: Engine,
    module: Module,
    crypto: Arc<dyn HostCrypto>,
    budget: Budget,
    fuel_per_call: u64,
    live: Option<LiveInstance>,
}

impl WasmChainApp {
    fn invoke_wire_raw(
        live: &mut LiveInstance,
        budget: &Budget,
        fuel_per_call: u64,
        input: &[u8],
        call: fn(&GuestExports) -> &TypedFunc<(u32, u32), u64>,
    ) -> Result<Vec<u8>, WasmError> {
        live.store
            .set_fuel(fuel_per_call)
            .map_err(|e| WasmError::HostCall(e.to_string()))?;
        let (in_ptr, in_len) = write_guest_input(
            &mut live.store,
            &live.exports,
            input,
            budget.max_wire_payload.saturating_add(WIRE_ENVELOPE_OVERHEAD),
        )?;
        let call_result = call(&live.exports).call(&mut live.store, (in_ptr, in_len));
        if in_ptr != 0 {
            // 输入缓冲区只在本次调用期借给 Guest，必须及时回收以防多轮交互耗尽 2 MiB 内存。
            let _ = live.exports.dealloc.call(&mut live.store, (in_ptr, in_len));
        }
        let packed = call_result.map_err(map_wasmi_error)?;
        read_guest_output(
            &mut live.store,
            &live.exports,
            packed,
            budget.max_accumulated_input,
        )
    }
}

impl ChainApp for WasmChainApp {
    fn open(&mut self, config: SessionConfig) -> Result<(), AppError> {
        let (store, exports) = instantiate_guest(
            &self.engine,
            &self.module,
            self.crypto.clone(),
            &self.budget,
            self.fuel_per_call,
        )
        .map_err(map_wasm_error_to_app)?;
        let mut live = LiveInstance { store, exports };
        let encoded = wire::encode(&config);
        let out_bytes =
            Self::invoke_wire_raw(&mut live, &self.budget, self.fuel_per_call, &encoded, |e| {
                &e.open
            })
            .map_err(map_wasm_error_to_app)?;
        let outcome: Result<(), AppError> = wire::decode(&out_bytes)
            .map_err(|e| AppError::BadRequest(e.to_string()))?;
        outcome?;
        self.live = Some(live);
        Ok(())
    }

    fn step(&mut self, event: Event, _crypto: &dyn HostCrypto) -> Result<Effect, AppError> {
        let live = self
            .live
            .as_mut()
            .ok_or_else(|| AppError::InvalidEvent("wasm session not open".into()))?;
        let encoded = wire::encode(&event);
        let out_bytes = match Self::invoke_wire_raw(
            live,
            &self.budget,
            self.fuel_per_call,
            &encoded,
            |e| &e.step,
        ) {
            Ok(bytes) => bytes,
            Err(err) => {
                // Guest trap（如 OutOfFuel / panic）不会跑 Rust Drop，线性内存中的
                // RefCell 借用与临时分配已永久污染；立刻释放该实例防止后续调用持续
                // BorrowMutError 死锁。
                self.live = None;
                return Err(map_wasm_error_to_app(err));
            }
        };
        wire::decode::<Result<Effect, AppError>>(&out_bytes)
            .map_err(|e| AppError::BadRequest(e.to_string()))?
    }

    fn close(&mut self, reason: CancelReason) {
        let Some(mut live) = self.live.take() else {
            return;
        };
        if live.store.set_fuel(self.fuel_per_call).is_err() {
            return;
        }
        let encoded = wire::encode(&reason);
        let max_in = self
            .budget
            .max_wire_payload
            .saturating_add(WIRE_ENVELOPE_OVERHEAD);
        if let Ok((in_ptr, in_len)) =
            write_guest_input(&mut live.store, &live.exports, &encoded, max_in)
        {
            let _ = live.exports.close.call(&mut live.store, (in_ptr, in_len));
            if in_ptr != 0 {
                let _ = live.exports.dealloc.call(&mut live.store, (in_ptr, in_len));
            }
        }
    }
}

fn new_store(engine: &Engine, crypto: Arc<dyn HostCrypto>, budget: &Budget) -> Store<StoreState> {
    let limits = StoreLimitsBuilder::new()
        .memory_size(MAX_LINEAR_MEMORY_BYTES)
        .table_elements(MAX_TABLE_ELEMENTS)
        .instances(1)
        .memories(1)
        .tables(1)
        .build();
    let mut store = Store::new(
        engine,
        StoreState {
            crypto,
            limits,
            max_host_input: budget.max_accumulated_input,
        },
    );
    store.limiter(|state| &mut state.limits);
    store
}

fn instantiate_guest(
    engine: &Engine,
    module: &Module,
    crypto: Arc<dyn HostCrypto>,
    budget: &Budget,
    fuel_per_call: u64,
) -> Result<(Store<StoreState>, GuestExports), WasmError> {
    let mut store = new_store(engine, crypto, budget);
    store
        .set_fuel(fuel_per_call)
        .map_err(|e| WasmError::HostCall(e.to_string()))?;
    let linker = build_linker(engine)?;
    let instance = linker
        .instantiate_and_start(&mut store, module)
        .map_err(|e| match e.as_trap_code() {
            Some(TrapCode::OutOfFuel) => WasmError::FuelExhausted,
            _ => WasmError::Instantiate(e.to_string()),
        })?;
    let exports = GuestExports::resolve(&store, &instance)?;
    if exports.memory.data_size(&store) > MAX_LINEAR_MEMORY_BYTES {
        return Err(WasmError::BudgetExceeded("wasm initial linear memory"));
    }
    Ok((store, exports))
}

fn write_guest_input(
    store: &mut Store<StoreState>,
    exports: &GuestExports,
    input: &[u8],
    max_len: usize,
) -> Result<(u32, u32), WasmError> {
    if input.len() > max_len {
        return Err(WasmError::BudgetExceeded("wasm input"));
    }
    if input.is_empty() {
        return Ok((0, 0));
    }
    let len = u32::try_from(input.len()).map_err(|_| WasmError::BudgetExceeded("wasm input"))?;
    let ptr = exports
        .alloc
        .call(&mut *store, len)
        .map_err(map_wasmi_error)?;
    if ptr == 0 {
        return Err(WasmError::BudgetExceeded("wasm alloc returned null"));
    }
    let mem_size = exports.memory.data_size(&*store);
    let end = (ptr as usize)
        .checked_add(input.len())
        .ok_or(WasmError::BudgetExceeded("wasm input pointer overflow"))?;
    if end > mem_size {
        return Err(WasmError::BudgetExceeded("wasm input out of bounds"));
    }
    exports
        .memory
        .write(&mut *store, ptr as usize, input)
        .map_err(|e| WasmError::HostCall(e.to_string()))?;
    Ok((ptr, len))
}

fn read_guest_output(
    store: &mut Store<StoreState>,
    exports: &GuestExports,
    packed: u64,
    max_len: usize,
) -> Result<Vec<u8>, WasmError> {
    let ptr = (packed >> 32) as u32;
    let len = (packed & 0xFFFF_FFFF) as u32;
    let len_usize = len as usize;
    if len_usize > max_len {
        return Err(WasmError::BudgetExceeded("wasm output"));
    }
    if len_usize == 0 {
        return Ok(Vec::new());
    }
    let mem_size = exports.memory.data_size(&*store);
    let end = (ptr as usize)
        .checked_add(len_usize)
        .ok_or(WasmError::BudgetExceeded("wasm output pointer overflow"))?;
    if end > mem_size {
        return Err(WasmError::BudgetExceeded("wasm output out of bounds"));
    }
    let mut out = vec![0u8; len_usize];
    exports
        .memory
        .read(&*store, ptr as usize, &mut out)
        .map_err(|e| WasmError::HostCall(e.to_string()))?;
    if ptr != 0 {
        exports
            .dealloc
            .call(&mut *store, (ptr, len))
            .map_err(map_wasmi_error)?;
    }
    Ok(out)
}

fn map_wasmi_error(err: wasmi::Error) -> WasmError {
    if err.as_trap_code() == Some(TrapCode::OutOfFuel) {
        WasmError::FuelExhausted
    } else {
        WasmError::HostCall(err.to_string())
    }
}

fn map_wasm_error_to_app(err: WasmError) -> AppError {
    match err {
        WasmError::FuelExhausted => AppError::Internal(WASM_FUEL_ERROR.into()),
        WasmError::BudgetExceeded(what) => AppError::BadRequest(format!("budget exceeded: {what}")),
        WasmError::Wire(msg) => AppError::BadRequest(msg),
        other => AppError::Internal(other.to_string()),
    }
}

// ── Host Imports (`"openledger_host_v1"`) ────────────────────────────

fn caller_memory(caller: &Caller<'_, StoreState>) -> Result<Memory, wasmi::Error> {
    caller
        .get_export("memory")
        .and_then(Extern::into_memory)
        .ok_or_else(|| wasmi::Error::new("missing memory export"))
}

fn read_guest_slice(
    caller: &Caller<'_, StoreState>,
    memory: &Memory,
    ptr: u32,
    len: u32,
) -> Result<Vec<u8>, wasmi::Error> {
    let len_usize = len as usize;
    if len_usize > caller.data().max_host_input {
        return Err(wasmi::Error::new("host input exceeds budget"));
    }
    let mem_size = memory.data_size(caller);
    let end = (ptr as usize)
        .checked_add(len_usize)
        .ok_or_else(|| wasmi::Error::new("guest read pointer overflow"))?;
    if end > mem_size {
        return Err(wasmi::Error::new("guest read out of bounds"));
    }
    let mut buf = vec![0u8; len_usize];
    if len_usize > 0 {
        memory
            .read(caller, ptr as usize, &mut buf)
            .map_err(|e| wasmi::Error::new(e.to_string()))?;
    }
    Ok(buf)
}

fn write_guest_slice(
    caller: &mut Caller<'_, StoreState>,
    memory: &Memory,
    ptr: u32,
    bytes: &[u8],
) -> Result<(), wasmi::Error> {
    let mem_size = memory.data_size(&*caller);
    let end = (ptr as usize)
        .checked_add(bytes.len())
        .ok_or_else(|| wasmi::Error::new("guest write pointer overflow"))?;
    if end > mem_size {
        return Err(wasmi::Error::new("guest write out of bounds"));
    }
    if !bytes.is_empty() {
        memory
            .write(caller, ptr as usize, bytes)
            .map_err(|e| wasmi::Error::new(e.to_string()))?;
    }
    Ok(())
}

fn register_fixed_hash<const N: usize>(
    linker: &mut Linker<StoreState>,
    name: &'static str,
    hash_fn: fn(&dyn HostCrypto, &[u8]) -> [u8; N],
) -> Result<(), WasmError> {
    linker
        .func_wrap(
            HOST_IMPORT_MODULE,
            name,
            move |mut caller: Caller<'_, StoreState>,
                  in_ptr: u32,
                  in_len: u32,
                  out_ptr: u32|
                  -> Result<(), wasmi::Error> {
                let memory = caller_memory(&caller)?;
                let input = read_guest_slice(&caller, &memory, in_ptr, in_len)?;
                let digest = hash_fn(caller.data().crypto.as_ref(), &input);
                write_guest_slice(&mut caller, &memory, out_ptr, &digest)
            },
        )
        .map_err(|e| WasmError::HostCall(e.to_string()))?;
    Ok(())
}

fn build_linker(engine: &Engine) -> Result<Linker<StoreState>, WasmError> {
    let mut linker = Linker::new(engine);
    register_fixed_hash(&mut linker, "host_sha256", |c, d| c.sha256(d))?;
    register_fixed_hash(&mut linker, "host_keccak256", |c, d| c.keccak256(d))?;
    register_fixed_hash(&mut linker, "host_blake2b_256", |c, d| c.blake2b_256(d))?;
    register_fixed_hash(&mut linker, "host_ripemd160", |c, d| c.ripemd160(d))?;

    linker
        .func_wrap(
            HOST_IMPORT_MODULE,
            "host_taproot_output_key",
            |mut caller: Caller<'_, StoreState>, in_ptr: u32, out_ptr: u32| -> Result<i32, wasmi::Error> {
                let memory = caller_memory(&caller)?;
                let input = read_guest_slice(&caller, &memory, in_ptr, 32)?;
                let internal: [u8; 32] = input
                    .try_into()
                    .map_err(|_| wasmi::Error::new("expected 32-byte taproot internal key"))?;
                match caller.data().crypto.taproot_output_key(&internal) {
                    Ok(tweaked) => {
                        write_guest_slice(&mut caller, &memory, out_ptr, &tweaked)?;
                        Ok(0)
                    }
                    Err(_) => Ok(-1),
                }
            },
        )
        .map_err(|e| WasmError::HostCall(e.to_string()))?;

    linker
        .func_wrap(
            HOST_IMPORT_MODULE,
            "host_base58_encode",
            |mut caller: Caller<'_, StoreState>,
             in_ptr: u32,
             in_len: u32,
             out_ptr: u32,
             out_cap: u32|
             -> Result<i32, wasmi::Error> {
                let memory = caller_memory(&caller)?;
                let input = read_guest_slice(&caller, &memory, in_ptr, in_len)?;
                let encoded = caller.data().crypto.base58_encode(&input);
                let bytes = encoded.as_bytes();
                if bytes.len() > out_cap as usize || bytes.len() > i32::MAX as usize {
                    return Ok(-1);
                }
                write_guest_slice(&mut caller, &memory, out_ptr, bytes)?;
                Ok(bytes.len() as i32)
            },
        )
        .map_err(|e| WasmError::HostCall(e.to_string()))?;

    linker
        .func_wrap(
            HOST_IMPORT_MODULE,
            "host_segwit_encode",
            |mut caller: Caller<'_, StoreState>,
             hrp_ptr: u32,
             hrp_len: u32,
             version: u32,
             prog_ptr: u32,
             prog_len: u32,
             out_ptr: u32,
             out_cap: u32|
             -> Result<i32, wasmi::Error> {
                let memory = caller_memory(&caller)?;
                let hrp_bytes = read_guest_slice(&caller, &memory, hrp_ptr, hrp_len)?;
                let Ok(hrp) = std::str::from_utf8(&hrp_bytes) else {
                    return Ok(-1);
                };
                let Ok(version_u8) = u8::try_from(version) else {
                    return Ok(-1);
                };
                let program = read_guest_slice(&caller, &memory, prog_ptr, prog_len)?;
                match caller.data().crypto.segwit_encode(hrp, version_u8, &program) {
                    Ok(encoded) => {
                        let bytes = encoded.as_bytes();
                        if bytes.len() > out_cap as usize || bytes.len() > i32::MAX as usize {
                            return Ok(-1);
                        }
                        write_guest_slice(&mut caller, &memory, out_ptr, bytes)?;
                        Ok(bytes.len() as i32)
                    }
                    Err(_) => Ok(-1),
                }
            },
        )
        .map_err(|e| WasmError::HostCall(e.to_string()))?;

    Ok(linker)
}
