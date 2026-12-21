use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{bail, Result};
use base64::Engine;
use hmac::Hmac;
use pbkdf2::pbkdf2;
use rand::RngCore;
use sha2::Sha256;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

pub const KEY_SIZE: usize = 32;
pub const SALT_SIZE: usize = 16;
pub const NONCE_SIZE: usize = 12;
pub const TAG_SIZE: usize = 16;
pub const FORMAT_VERSION: u8 = 1;
pub const PBKDF2_ITERS: u32 = 200_000;
pub const MIN_PBKDF2_ITERS: u32 = 100_000;
pub const MAX_PBKDF2_ITERS: u32 = 5_000_000;

pub const MAGIC_DATA: &[u8; 4] = b"DSN1";
pub const MAGIC_KEY: &[u8; 4] = b"DSK1";
pub const MAGIC_HELLO: &[u8; 4] = b"DSH1";

pub fn random_bytes(len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    buf
}

pub fn zeroize(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe {
            std::ptr::write_volatile(b, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

fn derive_kek(password: &str, salt: &[u8], iters: u32) -> [u8; KEY_SIZE] {
    let mut out = [0u8; KEY_SIZE];
    let _ = pbkdf2::<Hmac<Sha256>>(password.as_bytes(), salt, iters, &mut out);
    out
}

/// `notes.dat`: magic(4)="DSN1" | ver(1)=1 | nonce(12) | tag(16) | len(u32 LE) | ciphertext(len)
/// AAD = magic(4) || ver(1)
pub fn pack_data(master_key: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
    if master_key.len() != KEY_SIZE {
        bail!("主密钥长度错误");
    }
    let cipher = Aes256Gcm::new_from_slice(master_key).map_err(|_| anyhow::anyhow!("AES 初始化失败"))?;
    let nonce_bytes = random_bytes(NONCE_SIZE);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let mut aad = [0u8; 5];
    aad[0..4].copy_from_slice(MAGIC_DATA);
    aad[4] = FORMAT_VERSION;

    let combined = cipher
        .encrypt(nonce, Payload { msg: plaintext, aad: &aad })
        .map_err(|_| anyhow::anyhow!("AES-GCM 加密失败"))?;
    if combined.len() < TAG_SIZE {
        bail!("密文输出异常");
    }
    let ct_len = combined.len() - TAG_SIZE;
    let ciphertext = &combined[..ct_len];
    let tag = &combined[ct_len..];

    let mut out = Vec::with_capacity(4 + 1 + NONCE_SIZE + TAG_SIZE + 4 + ct_len);
    out.extend_from_slice(MAGIC_DATA);
    out.push(FORMAT_VERSION);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(tag);
    out.extend_from_slice(&(ct_len as u32).to_le_bytes());
    out.extend_from_slice(ciphertext);
    Ok(out)
}

pub fn unpack_data(master_key: &[u8], blob: &[u8]) -> Result<Vec<u8>> {
    if master_key.len() != KEY_SIZE {
        bail!("主密钥长度错误");
    }
    let header_len = 4 + 1 + NONCE_SIZE + TAG_SIZE + 4;
    if blob.len() < header_len {
        bail!("notes.dat 数据过短");
    }
    if &blob[0..4] != MAGIC_DATA || blob[4] != FORMAT_VERSION {
        bail!("notes.dat 文件头不匹配");
    }
    let nonce = Nonce::from_slice(&blob[5..5 + NONCE_SIZE]);
    let tag = &blob[5 + NONCE_SIZE..5 + NONCE_SIZE + TAG_SIZE];
    let ct_len = u32::from_le_bytes(
        blob[5 + NONCE_SIZE + TAG_SIZE..header_len]
            .try_into()
            .unwrap(),
    ) as usize;
    if blob.len() < header_len + ct_len {
        bail!("notes.dat 长度截断");
    }
    let ciphertext = &blob[header_len..header_len + ct_len];

    let mut combined = Vec::with_capacity(ct_len + TAG_SIZE);
    combined.extend_from_slice(ciphertext);
    combined.extend_from_slice(tag);

    let aad = &blob[0..5];
    let cipher = Aes256Gcm::new_from_slice(master_key).map_err(|_| anyhow::anyhow!("AES 初始化失败"))?;
    cipher
        .decrypt(nonce, Payload { msg: &combined, aad })
        .map_err(|_| anyhow::anyhow!("解密失败（密钥不匹配或文件损坏）"))
}

/// `notes.key`: magic(4)="DSK1" | ver(1)=1 | iters(u32 LE) | salt(16) | nonce(12) | tag(16) | ciphertext(32)
/// AAD = magic(4) || ver(1) || iters(4) || salt(16) (25 bytes)
pub fn pack_key(password: &str, master_key: &[u8]) -> Result<Vec<u8>> {
    if master_key.len() != KEY_SIZE {
        bail!("主密钥长度错误");
    }
    let salt = random_bytes(SALT_SIZE);
    let nonce_bytes = random_bytes(NONCE_SIZE);
    let mut kek = derive_kek(password, &salt, PBKDF2_ITERS);

    let mut aad = Vec::with_capacity(25);
    aad.extend_from_slice(MAGIC_KEY);
    aad.push(FORMAT_VERSION);
    aad.extend_from_slice(&PBKDF2_ITERS.to_le_bytes());
    aad.extend_from_slice(&salt);

    let cipher = Aes256Gcm::new_from_slice(&kek).map_err(|_| anyhow::anyhow!("AES 初始化失败"))?;
    let res = cipher.encrypt(
        Nonce::from_slice(&nonce_bytes),
        Payload {
            msg: master_key,
            aad: &aad,
        },
    );
    zeroize(&mut kek);
    let combined = res.map_err(|_| anyhow::anyhow!("包装主密钥失败"))?;
    let ct_len = combined.len() - TAG_SIZE;
    let ciphertext = &combined[..ct_len];
    let tag = &combined[ct_len..];

    let mut out = Vec::with_capacity(25 + NONCE_SIZE + TAG_SIZE + KEY_SIZE);
    out.extend_from_slice(&aad);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(tag);
    out.extend_from_slice(ciphertext);
    Ok(out)
}

pub fn unpack_key(password: &str, blob: &[u8]) -> Result<Vec<u8>> {
    let expected = 25 + NONCE_SIZE + TAG_SIZE + KEY_SIZE;
    if blob.len() != expected {
        bail!("notes.key 长度无效");
    }
    if &blob[0..4] != MAGIC_KEY || blob[4] != FORMAT_VERSION {
        bail!("notes.key 文件头不匹配");
    }
    let iters = u32::from_le_bytes(blob[5..9].try_into().unwrap());
    if !(MIN_PBKDF2_ITERS..=MAX_PBKDF2_ITERS).contains(&iters) {
        bail!("notes.key KDF 迭代次数非法");
    }
    let salt = &blob[9..25];
    let nonce = Nonce::from_slice(&blob[25..25 + NONCE_SIZE]);
    let tag = &blob[25 + NONCE_SIZE..25 + NONCE_SIZE + TAG_SIZE];
    let ciphertext = &blob[25 + NONCE_SIZE + TAG_SIZE..];

    let mut combined = Vec::with_capacity(KEY_SIZE + TAG_SIZE);
    combined.extend_from_slice(ciphertext);
    combined.extend_from_slice(tag);

    let mut kek = derive_kek(password, salt, iters);
    let cipher = Aes256Gcm::new_from_slice(&kek).map_err(|_| anyhow::anyhow!("AES 初始化失败"))?;
    let res = cipher.decrypt(
        nonce,
        Payload {
            msg: &combined,
            aad: &blob[0..25],
        },
    );
    zeroize(&mut kek);
    let mk = res.map_err(|_| anyhow::anyhow!("密码不正确"))?;
    if mk.len() != KEY_SIZE {
        bail!("解包主密钥长度异常");
    }
    Ok(mk)
}

/// DPAPI per-user encrypt (`CRYPTPROTECT_UI_FORBIDDEN`, no local machine flag)
pub fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>> {
    unsafe {
        let mut in_blob = CRYPT_INTEGER_BLOB {
            cbData: plain.len() as u32,
            pbData: plain.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();
        let descr: Vec<u16> = "DesktopOrganizer.Notes\0".encode_utf16().collect();
        CryptProtectData(
            &mut in_blob,
            PCWSTR(descr.as_ptr()),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| anyhow::anyhow!("DPAPI 加密失败: {}", e))?;
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let result = slice.to_vec();
        let _ = LocalFree(HLOCAL(out_blob.pbData as *mut _));
        Ok(result)
    }
}

pub fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>> {
    unsafe {
        let mut in_blob = CRYPT_INTEGER_BLOB {
            cbData: cipher.len() as u32,
            pbData: cipher.as_ptr() as *mut u8,
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();
        CryptUnprotectData(
            &mut in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| anyhow::anyhow!("DPAPI 解密失败: {}", e))?;
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let result = slice.to_vec();
        let _ = LocalFree(HLOCAL(out_blob.pbData as *mut _));
        Ok(result)
    }
}

/// `notes.hello`: magic(4)="DSH1" | ver(1)=1 | len(u32 LE) | dpapi_blob(len)
pub fn pack_hello(master_key: &[u8]) -> Result<Vec<u8>> {
    if master_key.len() != KEY_SIZE {
        bail!("主密钥长度错误");
    }
    let protected = dpapi_protect(master_key)?;
    let mut out = Vec::with_capacity(4 + 1 + 4 + protected.len());
    out.extend_from_slice(MAGIC_HELLO);
    out.push(FORMAT_VERSION);
    out.extend_from_slice(&(protected.len() as u32).to_le_bytes());
    out.extend_from_slice(&protected);
    Ok(out)
}

pub fn unpack_hello(blob: &[u8]) -> Result<Vec<u8>> {
    if blob.len() < 9 || &blob[0..4] != MAGIC_HELLO || blob[4] != FORMAT_VERSION {
        bail!("notes.hello 文件头不匹配");
    }
    let len = u32::from_le_bytes(blob[5..9].try_into().unwrap()) as usize;
    if blob.len() < 9 + len {
        bail!("notes.hello 长度截断");
    }
    let mk = dpapi_unprotect(&blob[9..9 + len])?;
    if mk.len() != KEY_SIZE {
        bail!("notes.hello 主密钥长度异常");
    }
    Ok(mk)
}

pub fn protect_string(plain: &str) -> String {
    if plain.is_empty() {
        return String::new();
    }
    match dpapi_protect(plain.as_bytes()) {
        Ok(bytes) => base64::engine::general_purpose::STANDARD.encode(bytes),
        Err(_) => String::new(),
    }
}

pub fn unprotect_string(b64: &str) -> String {
    let trimmed = b64.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(trimmed) else {
        return String::new();
    };
    match dpapi_unprotect(&bytes) {
        Ok(plain) => String::from_utf8(plain).unwrap_or_default(),
        Err(_) => String::new(),
    }
}
