//! Windows 用户级 DPAPI。密钥由系统管理，便携目录中只保存带版本号的密文。
use crate::error::{AppError, AppResult};
use zeroize::Zeroizing;

#[cfg(windows)]
mod dpapi {
    use std::ptr::{null, null_mut};

    use base64::{Engine, engine::general_purpose::STANDARD};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };
    use zeroize::Zeroize;

    use super::*;

    const PREFIX: &str = "dpapi:v1:";

    enum Operation {
        Protect,
        Unprotect,
    }

    fn transform(input: &[u8], op: Operation) -> Option<Zeroizing<Vec<u8>>> {
        if input.is_empty() {
            return None;
        }
        let source = CRYPT_INTEGER_BLOB {
            cbData: input.len().try_into().ok()?,
            pbData: input.as_ptr().cast_mut(),
        };
        let mut result = CRYPT_INTEGER_BLOB::default();
        // SAFETY: DPAPI 在调用期间只读 source，输出由系统分配。不请求描述字符串或交互提示。
        let success = unsafe {
            match op {
                Operation::Protect => CryptProtectData(
                    &source,
                    null(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut result,
                ),
                Operation::Unprotect => CryptUnprotectData(
                    &source,
                    null_mut(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut result,
                ),
            }
        };
        if success == 0 || result.pbData.is_null() {
            return None;
        }
        // SAFETY: 成功时 pbData 指向 cbData 字节的独占缓冲区，复制并擦除后用 LocalFree 释放一次。
        unsafe {
            let bytes = std::slice::from_raw_parts_mut(result.pbData, result.cbData as usize);
            let copy = Zeroizing::new(bytes.to_vec());
            bytes.zeroize();
            LocalFree(result.pbData.cast());
            Some(copy)
        }
    }

    pub fn seal(data: &[u8]) -> AppResult<String> {
        let bytes = transform(data, Operation::Protect)
            .ok_or_else(|| AppError::internal("Windows 无法加密 Pixiv 登录凭据，设置未保存。"))?;
        Ok(format!("{PREFIX}{}", STANDARD.encode(&*bytes)))
    }

    pub fn open(value: &str) -> Option<Zeroizing<Vec<u8>>> {
        let bytes = STANDARD.decode(value.strip_prefix(PREFIX)?).ok()?;
        transform(&bytes, Operation::Unprotect)
    }
}

#[cfg(windows)]
pub use dpapi::{open, seal};

// 目前只发布 Windows 版。其他平台仍可离线使用，不回退到明文保存。
#[cfg(not(windows))]
pub fn seal(_: &[u8]) -> AppResult<String> {
    Err(AppError::internal(
        "当前平台不支持 Windows 凭据加密，设置未保存。",
    ))
}

#[cfg(not(windows))]
pub fn open(_: &str) -> Option<Zeroizing<Vec<u8>>> {
    None
}
