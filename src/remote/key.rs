//! Windows libssh2 can load traditional RSA PEM, but not common OpenSSH keys.
//! Keep its SSH negotiation and host verification, supplying only a signer.
use super::{Result, failure};
use libssh2_sys::LIBSSH2_SESSION;
use sha2::{Digest, Sha256, Sha384, Sha512};
use signature::Signer;
use ssh_key::{PrivateKey, private::KeypairData};
use std::{
    ffi::{CString, c_char, c_void},
    fs,
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::Security::Cryptography::*;
use zeroize::Zeroizing;

pub(super) fn agent(session: &ssh2::Session, user: &str, selected: Option<&[u8]>) -> bool {
    if let Ok(mut agent) = session.agent()
        && agent.connect().is_ok()
        && agent.list_identities().is_ok()
        && let Ok(keys) = agent.identities()
    {
        return keys.iter().any(|id| {
            selected.is_none_or(|key| key == id.blob()) && agent.userauth(user, id).is_ok()
        });
    }
    false
}

pub(super) fn file(session: &ssh2::Session, user: &str, path: &Path) -> Result<()> {
    // Read with the Unicode filesystem API. Never convert the user's file on disk.
    let bytes = Zeroizing::new(fs::read(path).map_err(|e| failure(format!("无法读取私钥：{e}")))?);
    let data = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let converted;
    let data = if data.starts_with(b"-----BEGIN PRIVATE KEY-----") {
        let (_, document) = pkcs8::SecretDocument::from_pem(std::str::from_utf8(data)?)?;
        let info: pkcs8::PrivateKeyInfoRef<'_> = document.decode_msg()?;
        if info.algorithm.oid != pkcs8::ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.1") {
            return Err(failure(
                "此 PKCS#8 文件不是 RSA 密钥，请选择 OpenSSH 格式的私钥。",
            ));
        }
        converted = Zeroizing::new(pkcs8::der::pem::encode_string(
            "RSA PRIVATE KEY",
            pkcs8::LineEnding::LF,
            info.private_key.as_bytes(),
        )?);
        converted.as_bytes()
    } else {
        data
    };
    let username = CString::new(user)?;
    let rc = if data.starts_with(b"-----BEGIN RSA PRIVATE KEY-----") {
        if data
            .windows(b"Proc-Type: 4,ENCRYPTED".len())
            .any(|w| w == b"Proc-Type: 4,ENCRYPTED")
        {
            return Err(failure(
                "此 PEM 私钥受口令保护，请加载到 SSH 代理并留空私钥路径。",
            ));
        }
        unsafe {
            libssh2_sys::libssh2_userauth_publickey_frommemory(
                &mut *session.raw(),
                username.as_ptr(),
                user.len(),
                null(),
                0,
                data.as_ptr().cast(),
                data.len(),
                null(),
            )
        }
    } else {
        if data.starts_with(b"-----BEGIN ENCRYPTED PRIVATE KEY-----") {
            return Err(failure(
                "此私钥受口令保护，请加载到 SSH 代理并留空私钥路径。",
            ));
        }
        if !data.starts_with(b"-----BEGIN OPENSSH PRIVATE KEY-----") {
            return Err(failure(
                "无法识别私钥。请选择 OpenSSH 或 RSA PEM 私钥文件，不要选择 .pub 公钥。",
            ));
        }
        let key = PrivateKey::from_openssh(data)
            .map_err(|e| failure(format!("无法解析 OpenSSH 私钥：{e}")))?;
        let public = key.public_key().to_bytes()?;
        if key.is_encrypted() {
            return if agent(session, user, Some(&public)) {
                Ok(())
            } else {
                Err(failure("私钥受口令保护，请先将此密钥加载到 SSH 代理。"))
            };
        }
        if !matches!(
            key.key_data(),
            KeypairData::Rsa(_) | KeypairData::Ed25519(_) | KeypairData::Ecdsa(_)
        ) {
            return Err(failure("请使用 RSA、Ed25519 或 ECDSA 私钥。"));
        }
        let mut context = std::ptr::from_ref(&key).cast_mut().cast();
        // This blocking call holds the session guard and borrows key until it returns.
        unsafe {
            libssh2_userauth_publickey(
                &mut *session.raw(),
                username.as_ptr(),
                public.as_ptr(),
                public.len(),
                sign_callback,
                &mut context,
            )
        }
    };
    if rc != 0 {
        let error = ssh2::Error::from_session_error(session, rc);
        return Err(failure(format!(
            "SSH 私钥认证失败，请核对用户名和服务器授权的公钥。{error}"
        )));
    }
    Ok(())
}

// ssh2-rs doesn't expose the public key callback from libssh2.h.
unsafe extern "C" {
    fn libssh2_userauth_publickey(
        session: *mut LIBSSH2_SESSION,
        username: *const c_char,
        key: *const u8,
        len: usize,
        sign: unsafe extern "C" fn(
            *mut LIBSSH2_SESSION,
            *mut *mut u8,
            *mut usize,
            *const u8,
            usize,
            *mut *mut c_void,
        ) -> i32,
        context: *mut *mut c_void,
    ) -> i32;
}

unsafe extern "C" fn sign_callback(
    _: *mut LIBSSH2_SESSION,
    out: *mut *mut u8,
    len: *mut usize,
    data: *const u8,
    size: usize,
    context: *mut *mut c_void,
) -> i32 {
    // libssh2 passes our context and a complete SSH userauth request. It frees
    // the returned signature using its default C allocator.
    unsafe {
        let key = &*(*context).cast::<PrivateKey>();
        let Some(sig) = sign(key, std::slice::from_raw_parts(data, size)) else {
            return -1;
        };
        let buf = libc::malloc(sig.len()).cast::<u8>();
        if buf.is_null() {
            return -1;
        }
        buf.copy_from_nonoverlapping(sig.as_ptr(), sig.len());
        *out = buf;
        *len = sig.len();
    }
    0
}

fn method(mut request: &[u8]) -> Option<&[u8]> {
    fn string<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
        let n = u32::from_be_bytes(bytes.split_off(..4)?.try_into().ok()?) as usize;
        bytes.split_off(..n)
    }
    string(&mut request)?; // session id
    request = request.strip_prefix(&[50])?; // SSH_MSG_USERAUTH_REQUEST
    string(&mut request)?; // username
    string(&mut request)?; // service
    string(&mut request)?; // publickey
    request = request.strip_prefix(&[1])?;
    string(&mut request)
}

fn sign(key: &PrivateKey, data: &[u8]) -> Option<Vec<u8>> {
    let mut blob = Zeroizing::new(Vec::new());
    let (algorithm, kind, hash, padding, size) = match key.key_data() {
        KeypairData::Ed25519(_) => {
            let signature: ssh_key::Signature = key.try_sign(data).ok()?;
            return Some(signature.as_bytes().to_vec());
        }
        KeypairData::Rsa(rsa) => {
            // libssh2 negotiates the RSA signature algorithm per RFC 8332.
            let (digest, hash) = match method(data)? {
                b"rsa-sha2-512" => (BCRYPT_SHA512_ALGORITHM, Sha512::digest(data).to_vec()),
                b"rsa-sha2-256" => (BCRYPT_SHA256_ALGORITHM, Sha256::digest(data).to_vec()),
                _ => return None,
            };
            let n = rsa.public().n().as_bytes();
            let parts = [
                rsa.public().e().as_bytes(),
                n,
                rsa.private().p().as_bytes(),
                rsa.private().q().as_bytes(),
            ];
            // BCRYPT_RSAKEY_BLOB header followed by big-endian e, n, p and q.
            blob.reserve_exact(24 + parts.iter().map(|part| part.len()).sum::<usize>());
            blob.extend(BCRYPT_RSAPRIVATE_MAGIC.to_le_bytes());
            blob.extend(((n.len() * 8) as u32).to_le_bytes());
            for part in parts {
                blob.extend((part.len() as u32).to_le_bytes());
            }
            for part in parts {
                blob.extend_from_slice(part);
            }
            (
                BCRYPT_RSA_ALG_HANDLE,
                BCRYPT_RSAPRIVATE_BLOB,
                hash,
                digest,
                n.len(),
            )
        }
        KeypairData::Ecdsa(ec) => {
            let d = ec.private_key_bytes();
            let (algorithm, magic, hash) = match d.len() {
                32 => (
                    BCRYPT_ECDSA_P256_ALG_HANDLE,
                    BCRYPT_ECDSA_PRIVATE_P256_MAGIC,
                    Sha256::digest(data).to_vec(),
                ),
                48 => (
                    BCRYPT_ECDSA_P384_ALG_HANDLE,
                    BCRYPT_ECDSA_PRIVATE_P384_MAGIC,
                    Sha384::digest(data).to_vec(),
                ),
                66 => (
                    BCRYPT_ECDSA_P521_ALG_HANDLE,
                    BCRYPT_ECDSA_PRIVATE_P521_MAGIC,
                    Sha512::digest(data).to_vec(),
                ),
                _ => return None,
            };
            // BCRYPT_ECCKEY_BLOB followed by X, Y and d.
            blob.reserve_exact(8 + 3 * d.len());
            blob.extend(magic.to_le_bytes());
            blob.extend((d.len() as u32).to_le_bytes());
            blob.extend_from_slice(ec.public_key_bytes().strip_prefix(&[4])?);
            blob.extend_from_slice(d);
            (algorithm, BCRYPT_ECCPRIVATE_BLOB, hash, null(), 2 * d.len())
        }
        _ => return None,
    };
    let mut handle = null_mut();
    let mut sig = vec![0; size];
    let pad = BCRYPT_PKCS1_PADDING_INFO { pszAlgId: padding };
    let (info, flags) = if padding.is_null() {
        (null(), 0)
    } else {
        (std::ptr::from_ref(&pad).cast(), BCRYPT_PAD_PKCS1)
    };
    let mut written = 0;
    unsafe {
        if BCryptImportKeyPair(
            algorithm,
            null_mut(),
            kind,
            &mut handle,
            blob.as_ptr(),
            blob.len() as u32,
            0,
        ) < 0
        {
            return None;
        }
        let status = BCryptSignHash(
            handle,
            info,
            hash.as_ptr(),
            hash.len() as u32,
            sig.as_mut_ptr(),
            size as u32,
            &mut written,
            flags,
        );
        BCryptDestroyKey(handle);
        if status < 0 || written as usize != size {
            return None;
        }
    }
    if !padding.is_null() {
        return Some(sig);
    }
    // SSH encodes the two fixed-width CNG ECDSA components as positive mpints.
    let mut encoded = Vec::new();
    for half in sig.chunks_exact(size / 2) {
        use ssh_key::encoding::Encode;
        ssh_key::Mpint::from_bytes(half)
            .ok()?
            .encode(&mut encoded)
            .ok()?;
    }
    Some(encoded)
}
