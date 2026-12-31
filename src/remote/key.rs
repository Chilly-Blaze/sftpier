//! Select the agent or a verified private-key format. Keep session ownership
//! with libssh2 and isolate the blocking callback from the platform signer.
mod cng;
mod format;

use super::{Result, failure};
use format::Identity;
use libssh2_sys::LIBSSH2_SESSION;
use signature::Signer;
use ssh_key::{PrivateKey, private::KeypairData};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    fs,
    path::Path,
    ptr::null,
};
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

    let username = CString::new(user)?;
    let rc = match format::decode(&bytes)? {
        Identity::RsaPem(pem) => rsa_pem(session, &username, pem),
        Identity::RsaPkcs8(pem) => rsa_pem(session, &username, pem.as_bytes()),
        Identity::OpenSsh(key) => {
            let public = key.public_key().to_bytes()?;
            if key.is_encrypted() {
                return if agent(session, user, Some(&public)) {
                    Ok(())
                } else {
                    Err(failure("私钥受口令保护，请先将此密钥加载到 SSH 代理。"))
                };
            }
            openssh(session, &username, &key, &public)?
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

fn rsa_pem(session: &ssh2::Session, username: &CStr, data: &[u8]) -> i32 {
    unsafe {
        libssh2_sys::libssh2_userauth_publickey_frommemory(
            &mut *session.raw(),
            username.as_ptr(),
            username.to_bytes().len(),
            null(),
            0,
            data.as_ptr().cast(),
            data.len(),
            null(),
        )
    }
}

fn openssh(
    session: &ssh2::Session,
    username: &CStr,
    key: &PrivateKey,
    public: &[u8],
) -> Result<i32> {
    if !matches!(
        key.key_data(),
        KeypairData::Rsa(_) | KeypairData::Ed25519(_) | KeypairData::Ecdsa(_)
    ) {
        return Err(failure("请使用 RSA、Ed25519 或 ECDSA 私钥。"));
    }
    let mut context = std::ptr::from_ref(key).cast_mut().cast();
    // This blocking call holds the session guard and borrows key until it returns.
    Ok(unsafe {
        libssh2_userauth_publickey(
            &mut *session.raw(),
            username.as_ptr(),
            public.as_ptr(),
            public.len(),
            sign_callback,
            &mut context,
        )
    })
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

fn sign(key: &PrivateKey, data: &[u8]) -> Option<Vec<u8>> {
    match key.key_data() {
        KeypairData::Ed25519(_) => {
            let signature: ssh_key::Signature = key.try_sign(data).ok()?;
            Some(signature.as_bytes().to_vec())
        }
        KeypairData::Rsa(rsa) => cng::rsa(rsa, method(data)?, data),
        KeypairData::Ecdsa(ec) => cng::ecdsa(ec, data),
        _ => None,
    }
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

#[test]
fn signature_method_rejects_unsigned_and_truncated_headers() {
    let mut data = Vec::new();
    let field = |buf: &mut Vec<u8>, value: &[u8]| {
        buf.extend((value.len() as u32).to_be_bytes());
        buf.extend(value);
    };
    field(&mut data, b"session");
    data.push(50);
    field(&mut data, b"user");
    field(&mut data, b"ssh-connection");
    field(&mut data, b"publickey");
    let signing = data.len();
    data.push(1);
    field(&mut data, b"rsa-sha2-512");
    assert_eq!(method(&data), Some(b"rsa-sha2-512".as_slice()));
    for i in 0..data.len() {
        assert!(method(&data[..i]).is_none());
    }
    data[signing] = 0;
    assert!(method(&data).is_none());
}
