//! WASM 链模块 Guest 侧 ABI 桥接层（模式 L2）。
//!
//! 本 crate 保持零密码学依赖、零 OS 依赖：
//! - 向上通过 `WasmHostCrypto` 把 `chain_app_api::HostCrypto` 的 7 个必实现原语
//!   转发至 `"openledger_host_v1"` WASM Host Imports；
//! - 向下通过 `export_chain_app!` 宏为每条链生成统一的 C ABI 导出函数
//!   （`ol_alloc`、`ol_dealloc`、`ol_describe`、`ol_open`、`ol_step`、`ol_close`）。

pub use chain_app_api;

use chain_app_api::{AppError, HostCrypto};

/// 将 `(ptr, len)` 打包为跨 WASM 边界返回的 `u64`（高 32 位指针，低 32 位长度）。
pub fn pack_ptr_len(ptr: u32, len: u32) -> u64 {
    (u64::from(ptr) << 32) | u64::from(len)
}

/// 将 `u64` 拆解回 `(ptr, len)`（高 32 位指针，低 32 位长度）。
pub fn unpack_ptr_len(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, (packed & 0xFFFF_FFFF) as u32)
}

/// 面向 `wasm32-unknown-unknown` Guest 的无状态宿主原语桥。
pub struct WasmHostCrypto;

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "openledger_host_v1")]
extern "C" {
    fn host_sha256(in_ptr: u32, in_len: u32, out_ptr: u32);
    fn host_keccak256(in_ptr: u32, in_len: u32, out_ptr: u32);
    fn host_blake2b_256(in_ptr: u32, in_len: u32, out_ptr: u32);
    fn host_ripemd160(in_ptr: u32, in_len: u32, out_ptr: u32);
    fn host_taproot_output_key(in_ptr: u32, out_ptr: u32) -> i32;
    fn host_base58_encode(in_ptr: u32, in_len: u32, out_ptr: u32, out_cap: u32) -> i32;
    fn host_segwit_encode(
        hrp_ptr: u32,
        hrp_len: u32,
        version: u32,
        prog_ptr: u32,
        prog_len: u32,
        out_ptr: u32,
        out_cap: u32,
    ) -> i32;
}

#[cfg(target_arch = "wasm32")]
impl HostCrypto for WasmHostCrypto {
    fn sha256(&self, data: &[u8]) -> [u8; 32] {
        let mut out = [0u8; 32];
        unsafe {
            host_sha256(data.as_ptr() as u32, data.len() as u32, out.as_mut_ptr() as u32);
        }
        out
    }

    fn keccak256(&self, data: &[u8]) -> [u8; 32] {
        let mut out = [0u8; 32];
        unsafe {
            host_keccak256(data.as_ptr() as u32, data.len() as u32, out.as_mut_ptr() as u32);
        }
        out
    }

    fn blake2b_256(&self, data: &[u8]) -> [u8; 32] {
        let mut out = [0u8; 32];
        unsafe {
            host_blake2b_256(data.as_ptr() as u32, data.len() as u32, out.as_mut_ptr() as u32);
        }
        out
    }

    fn ripemd160(&self, data: &[u8]) -> [u8; 20] {
        let mut out = [0u8; 20];
        unsafe {
            host_ripemd160(data.as_ptr() as u32, data.len() as u32, out.as_mut_ptr() as u32);
        }
        out
    }

    fn taproot_output_key(&self, internal_x_only: &[u8; 32]) -> Result<[u8; 32], AppError> {
        let mut out = [0u8; 32];
        let rc = unsafe {
            host_taproot_output_key(internal_x_only.as_ptr() as u32, out.as_mut_ptr() as u32)
        };
        if rc == 0 {
            Ok(out)
        } else {
            Err(AppError::Internal("host taproot_output_key failed".into()))
        }
    }

    fn base58_encode(&self, data: &[u8]) -> String {
        let mut buf = vec![0u8; data.len().saturating_mul(2).saturating_add(16)];
        let rc = unsafe {
            host_base58_encode(
                data.as_ptr() as u32,
                data.len() as u32,
                buf.as_mut_ptr() as u32,
                buf.len() as u32,
            )
        };
        assert!(rc >= 0 && (rc as usize) <= buf.len(), "host base58_encode failed");
        buf.truncate(rc as usize);
        String::from_utf8(buf).expect("host base58_encode returned invalid utf8")
    }

    fn segwit_encode(&self, hrp: &str, version: u8, program: &[u8]) -> Result<String, AppError> {
        let cap = hrp
            .len()
            .saturating_add(program.len().saturating_mul(2))
            .saturating_add(32)
            .max(128);
        let mut buf = vec![0u8; cap];
        let rc = unsafe {
            host_segwit_encode(
                hrp.as_ptr() as u32,
                hrp.len() as u32,
                u32::from(version),
                program.as_ptr() as u32,
                program.len() as u32,
                buf.as_mut_ptr() as u32,
                buf.len() as u32,
            )
        };
        if rc < 0 || (rc as usize) > buf.len() {
            return Err(AppError::BadRequest("host segwit_encode failed".into()));
        }
        buf.truncate(rc as usize);
        String::from_utf8(buf)
            .map_err(|_| AppError::Internal("host segwit_encode returned invalid utf8".into()))
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl HostCrypto for WasmHostCrypto {
    fn sha256(&self, _data: &[u8]) -> [u8; 32] {
        unreachable!("WasmHostCrypto is only callable on wasm32")
    }

    fn keccak256(&self, _data: &[u8]) -> [u8; 32] {
        unreachable!("WasmHostCrypto is only callable on wasm32")
    }

    fn blake2b_256(&self, _data: &[u8]) -> [u8; 32] {
        unreachable!("WasmHostCrypto is only callable on wasm32")
    }

    fn ripemd160(&self, _data: &[u8]) -> [u8; 20] {
        unreachable!("WasmHostCrypto is only callable on wasm32")
    }

    fn taproot_output_key(&self, _internal_x_only: &[u8; 32]) -> Result<[u8; 32], AppError> {
        unreachable!("WasmHostCrypto is only callable on wasm32")
    }

    fn base58_encode(&self, _data: &[u8]) -> String {
        unreachable!("WasmHostCrypto is only callable on wasm32")
    }

    fn segwit_encode(&self, _hrp: &str, _version: u8, _program: &[u8]) -> Result<String, AppError> {
        unreachable!("WasmHostCrypto is only callable on wasm32")
    }
}

/// 在线性内存中分配 `len` 字节供宿主写入输入载荷。
#[cfg(target_arch = "wasm32")]
pub fn guest_alloc(len: u32) -> u32 {
    if len == 0 {
        return 0;
    }
    let layout = std::alloc::Layout::from_size_align(len as usize, 1).expect("valid layout");
    let ptr = unsafe { std::alloc::alloc(layout) };
    if ptr.is_null() {
        std::alloc::handle_alloc_error(layout);
    }
    ptr as u32
}

/// 释放此前通过 [`guest_alloc`] 或 [`pack_bytes`] 分配的缓冲区。
#[cfg(target_arch = "wasm32")]
pub fn guest_dealloc(ptr: u32, len: u32) {
    if ptr == 0 || len == 0 {
        return;
    }
    let layout = std::alloc::Layout::from_size_align(len as usize, 1).expect("valid layout");
    unsafe {
        std::alloc::dealloc(ptr as *mut u8, layout);
    }
}

/// 复制字节到 Guest 线性内存并返回打包的 `(ptr, len)`。
#[cfg(target_arch = "wasm32")]
pub fn pack_bytes(bytes: &[u8]) -> u64 {
    if bytes.is_empty() {
        return pack_ptr_len(0, 0);
    }
    let len = u32::try_from(bytes.len()).expect("payload length fits in u32");
    let ptr = guest_alloc(len);
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
    }
    pack_ptr_len(ptr, len)
}

/// 从 Guest 线性内存只读借用切片。
///
/// # Safety
/// 当 `len > 0` 时，`ptr..ptr + len` 必须由宿主通过 [`guest_alloc`] 分配且包含已初始化字节。
#[cfg(target_arch = "wasm32")]
pub unsafe fn read_bytes<'a>(ptr: u32, len: u32) -> &'a [u8] {
    if ptr == 0 || len == 0 {
        return &[];
    }
    std::slice::from_raw_parts(ptr as *const u8, len as usize)
}

/// 为一条 `ModuleFactory` 导出 L2 WASM Guest ABI 入口。
#[macro_export]
macro_rules! export_chain_app {
    ($factory:expr) => {
        #[cfg(target_arch = "wasm32")]
        mod __openledger_wasm_exports {
            use std::cell::RefCell;

            thread_local! {
                static APP: RefCell<Option<Box<dyn $crate::chain_app_api::ChainApp>>> =
                    const { RefCell::new(None) };
            }

            #[no_mangle]
            pub extern "C" fn ol_alloc(len: u32) -> u32 {
                $crate::guest_alloc(len)
            }

            #[no_mangle]
            pub extern "C" fn ol_dealloc(ptr: u32, len: u32) {
                $crate::guest_dealloc(ptr, len)
            }

            #[no_mangle]
            pub extern "C" fn ol_describe() -> u64 {
                let descriptor =
                    <_ as $crate::chain_app_api::ModuleFactory>::describe(&$factory);
                $crate::pack_bytes(&$crate::chain_app_api::wire::encode(&descriptor))
            }

            #[no_mangle]
            pub extern "C" fn ol_open(ptr: u32, len: u32) -> u64 {
                let bytes = unsafe { $crate::read_bytes(ptr, len) };
                let result: Result<(), $crate::chain_app_api::AppError> = match $crate::chain_app_api::wire::decode::<
                    $crate::chain_app_api::SessionConfig,
                >(bytes)
                {
                    Ok(config) => {
                        let mut app =
                            <_ as $crate::chain_app_api::ModuleFactory>::create(&$factory);
                        match app.open(config) {
                            Ok(()) => {
                                APP.with(|slot| {
                                    *slot.borrow_mut() = Some(app);
                                });
                                Ok(())
                            }
                            Err(err) => Err(err),
                        }
                    }
                    Err(err) => Err($crate::chain_app_api::AppError::BadRequest(err.to_string())),
                };
                $crate::pack_bytes(&$crate::chain_app_api::wire::encode(&result))
            }

            #[no_mangle]
            pub extern "C" fn ol_step(ptr: u32, len: u32) -> u64 {
                let bytes = unsafe { $crate::read_bytes(ptr, len) };
                let result: Result<
                    $crate::chain_app_api::Effect,
                    $crate::chain_app_api::AppError,
                > = match $crate::chain_app_api::wire::decode::<$crate::chain_app_api::Event>(
                    bytes,
                ) {
                    Ok(event) => APP.with(|slot| {
                        let mut guard = slot.borrow_mut();
                        match guard.as_mut() {
                            Some(app) => app.step(event, &$crate::WasmHostCrypto),
                            None => Err($crate::chain_app_api::AppError::InvalidEvent(
                                "session not open".into(),
                            )),
                        }
                    }),
                    Err(err) => Err($crate::chain_app_api::AppError::BadRequest(err.to_string())),
                };
                $crate::pack_bytes(&$crate::chain_app_api::wire::encode(&result))
            }

            #[no_mangle]
            pub extern "C" fn ol_close(ptr: u32, len: u32) {
                let bytes = unsafe { $crate::read_bytes(ptr, len) };
                let app = APP.with(|slot| slot.borrow_mut().take());
                if let (Some(mut app), Ok(reason)) = (
                    app,
                    $crate::chain_app_api::wire::decode::<$crate::chain_app_api::CancelReason>(
                        bytes,
                    ),
                ) {
                    app.close(reason);
                }
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ptr_len_round_trips() {
        for (ptr, len) in [(0u32, 0u32), (1024, 64), (u32::MAX, 262_144), (0x1234_5678, 0x9ABC_DEF0)] {
            assert_eq!(unpack_ptr_len(pack_ptr_len(ptr, len)), (ptr, len));
        }
    }
}
