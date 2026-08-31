//! Encrypt profile passwords at rest.
//! Windows uses DPAPI bound to the current user; other OS store base64 (local-only app).

use base64::{engine::general_purpose::STANDARD, Engine as _};

const PREFIX: &str = "dpapi.v1:";
const PLAIN_PREFIX: &str = "b64.v1:";
const ENTROPY: &[u8] = b"migoo-chrome.credentials.v1";

pub fn encrypt(plain: &str) -> Result<String, String> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    #[cfg(windows)]
    {
        let blob = dpapi_protect(plain.as_bytes())?;
        return Ok(format!("{PREFIX}{}", STANDARD.encode(blob)));
    }
    #[cfg(not(windows))]
    {
        Ok(format!("{PLAIN_PREFIX}{}", STANDARD.encode(plain.as_bytes())))
    }
}

pub fn decrypt(stored: &str) -> Result<String, String> {
    let stored = stored.trim();
    if stored.is_empty() {
        return Ok(String::new());
    }
    if let Some(rest) = stored.strip_prefix(PREFIX) {
        let raw = STANDARD
            .decode(rest.trim())
            .map_err(|_| "保存的密码无法解码".to_string())?;
        #[cfg(windows)]
        {
            let bytes = dpapi_unprotect(&raw)?;
            return String::from_utf8(bytes).map_err(|_| "保存的密码不是有效文本".into());
        }
        #[cfg(not(windows))]
        {
            return Err("这份密码是在 Windows 上加密的，当前系统无法解开".into());
        }
    }
    if let Some(rest) = stored.strip_prefix(PLAIN_PREFIX) {
        let raw = STANDARD
            .decode(rest.trim())
            .map_err(|_| "保存的密码无法解码".to_string())?;
        return String::from_utf8(raw).map_err(|_| "保存的密码不是有效文本".into());
    }
    Err("密码格式无法识别，请重新填写".into())
}

#[cfg(windows)]
mod win {
    use super::ENTROPY;
    use std::ptr::null_mut;

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            data_in: *const DataBlob,
            descr: *const u16,
            optional_entropy: *const DataBlob,
            reserved: *mut core::ffi::c_void,
            prompt: *mut core::ffi::c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            data_in: *const DataBlob,
            descr: *mut *mut u16,
            optional_entropy: *const DataBlob,
            reserved: *mut core::ffi::c_void,
            prompt: *mut core::ffi::c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    }

    fn entropy_blob() -> DataBlob {
        DataBlob {
            cb_data: ENTROPY.len() as u32,
            pb_data: ENTROPY.as_ptr() as *mut u8,
        }
    }

    fn copy_out(blob: DataBlob) -> Vec<u8> {
        let mut out = Vec::new();
        if !blob.pb_data.is_null() && blob.cb_data > 0 {
            unsafe {
                out.extend_from_slice(std::slice::from_raw_parts(
                    blob.pb_data,
                    blob.cb_data as usize,
                ));
                LocalFree(blob.pb_data as *mut core::ffi::c_void);
            }
        }
        out
    }

    pub fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
        let mut input = DataBlob {
            cb_data: data.len() as u32,
            pb_data: data.as_ptr() as *mut u8,
        };
        let entropy = entropy_blob();
        let mut output = DataBlob {
            cb_data: 0,
            pb_data: null_mut(),
        };
        let descr: Vec<u16> = "migoo-chrome\0".encode_utf16().collect();
        let ok = unsafe {
            CryptProtectData(
                &mut input,
                descr.as_ptr(),
                &entropy,
                null_mut(),
                null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err("Windows DPAPI 加密失败".into());
        }
        Ok(copy_out(output))
    }

    pub fn unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
        let mut input = DataBlob {
            cb_data: data.len() as u32,
            pb_data: data.as_ptr() as *mut u8,
        };
        let entropy = entropy_blob();
        let mut output = DataBlob {
            cb_data: 0,
            pb_data: null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &mut input,
                null_mut(),
                &entropy,
                null_mut(),
                null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err("Windows DPAPI 解密失败，请重新填写密码".into());
        }
        Ok(copy_out(output))
    }
}

#[cfg(windows)]
fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>, String> {
    win::protect(data)
}

#[cfg(windows)]
fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    win::unprotect(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let secret = "p@ss wörd-测试 123";
        let stored = encrypt(secret).expect("encrypt");
        assert!(stored.starts_with(PREFIX) || stored.starts_with(PLAIN_PREFIX));
        assert_eq!(decrypt(&stored).expect("decrypt"), secret);
    }

    #[test]
    fn empty() {
        assert_eq!(encrypt("").unwrap(), "");
        assert_eq!(decrypt("").unwrap(), "");
    }
}
