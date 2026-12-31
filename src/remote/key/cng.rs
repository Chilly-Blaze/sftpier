//! Windows CNG imports the key for one signing operation. The handles
//! selected below are Windows algorithm constants, never owned providers.
use sha2::{Digest, Sha256, Sha384, Sha512};
use ssh_key::private::{EcdsaKeypair, RsaKeypair};
use std::ptr::{null, null_mut};
use windows_sys::{Win32::Security::Cryptography::*, core::PCWSTR};
use zeroize::Zeroizing;

pub(super) fn rsa(rsa: &RsaKeypair, method: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    let mut blob = Zeroizing::new(Vec::new());
    // libssh2 negotiates the RSA signature algorithm per RFC 8332.
    let (digest, hash) = match method {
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

    let key = Key::import(BCRYPT_RSA_ALG_HANDLE, BCRYPT_RSAPRIVATE_BLOB, &blob)?;
    key.sign(&hash, Some(digest), n.len())
}

pub(super) fn ecdsa(ec: &EcdsaKeypair, data: &[u8]) -> Option<Vec<u8>> {
    let mut blob = Zeroizing::new(Vec::new());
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

    let key = Key::import(algorithm, BCRYPT_ECCPRIVATE_BLOB, &blob)?;
    let sig = key.sign(&hash, None, 2 * d.len())?;
    // SSH encodes the two fixed-width CNG ECDSA components as positive mpints.
    let mut encoded = Vec::new();
    for half in sig.chunks_exact(d.len()) {
        use ssh_key::encoding::Encode;
        ssh_key::Mpint::from_bytes(half)
            .ok()?
            .encode(&mut encoded)
            .ok()?;
    }
    Some(encoded)
}

struct Key(BCRYPT_KEY_HANDLE);

impl Key {
    fn import(algorithm: BCRYPT_ALG_HANDLE, kind: PCWSTR, blob: &[u8]) -> Option<Self> {
        let mut handle = null_mut();
        // The blob and static format name live through this synchronous import.
        let status = unsafe {
            BCryptImportKeyPair(
                algorithm,
                null_mut(),
                kind,
                &mut handle,
                blob.as_ptr(),
                blob.len().try_into().ok()?,
                0,
            )
        };
        if status < 0 { None } else { Some(Self(handle)) }
    }

    fn sign(&self, hash: &[u8], pkcs1: Option<PCWSTR>, size: usize) -> Option<Vec<u8>> {
        let mut sig = vec![0; size];
        let padding = pkcs1.map(|algorithm| BCRYPT_PKCS1_PADDING_INFO {
            pszAlgId: algorithm,
        });
        let (info, flags) = match padding.as_ref() {
            Some(pad) => (std::ptr::from_ref(pad).cast(), BCRYPT_PAD_PKCS1),
            None => (null(), 0),
        };
        let mut written = 0;
        let status = unsafe {
            BCryptSignHash(
                self.0,
                info,
                hash.as_ptr(),
                hash.len().try_into().ok()?,
                sig.as_mut_ptr(),
                size.try_into().ok()?,
                &mut written,
                flags,
            )
        };
        (status >= 0 && written as usize == size).then_some(sig)
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            BCryptDestroyKey(self.0);
        }
    }
}
