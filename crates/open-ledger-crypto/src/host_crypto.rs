//! `chain_app_api::HostCrypto` 的原生实现。
//!
//! 只在 `host-crypto` feature 下编译：默认构建仍保持本 crate「不知道链的存在」的边界，
//! 只有链 App 宿主（`open-ledger-ffi`）与链 crate 的集成测试会开启它。

use chain_app_api::{AppError, HostCrypto};
use ripemd::{Digest, Ripemd160};

/// 直接用本 crate 的算法实现 `HostCrypto`。
///
/// 这一层刻意保持「薄」：所有方法都委派给已有的单算法模块，避免出现第二份实现。
pub struct NativeHostCrypto;

impl HostCrypto for NativeHostCrypto {
    fn sha256(&self, data: &[u8]) -> [u8; 32] {
        crate::sha256::hash(data)
    }

    fn keccak256(&self, data: &[u8]) -> [u8; 32] {
        crate::keccak256::hash(data)
    }

    fn blake2b_256(&self, data: &[u8]) -> [u8; 32] {
        crate::blake2b::hash(data)
    }

    fn ripemd160(&self, data: &[u8]) -> [u8; 20] {
        let mut hasher = Ripemd160::new();
        hasher.update(data);
        hasher.finalize().into()
    }

    fn taproot_output_key(&self, internal_x_only: &[u8; 32]) -> Result<[u8; 32], AppError> {
        let output = crate::secp256k1::taproot_output_key(internal_x_only)
            .map_err(|error| AppError::Internal(error.to_string()))?;
        if output.len() != 32 {
            return Err(AppError::Internal(
                "taproot output key is not 32 bytes".into(),
            ));
        }
        let mut bytes = [0u8; 32];
        bytes.copy_from_slice(&output);
        Ok(bytes)
    }

    fn base58_encode(&self, data: &[u8]) -> String {
        crate::base58::encode(data)
    }

    fn segwit_encode(&self, hrp: &str, version: u8, program: &[u8]) -> Result<String, AppError> {
        crate::bech32::try_encode_segwit(hrp, version, program).map_err(AppError::BadRequest)
    }
}
