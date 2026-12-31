//! User-scoped DPAPI. No plaintext survives the lifetime of a login request.
use std::{
    io,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
use zeroize::{Zeroize, Zeroizing};

fn input(bytes: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: bytes
            .len()
            .try_into()
            .map_err(|_| io::ErrorKind::InvalidInput)?,
        pbData: bytes.as_ptr().cast_mut(),
    })
}

#[derive(Default)]
struct Output(CRYPT_INTEGER_BLOB);

impl Output {
    fn bytes(&mut self) -> &mut [u8] {
        if self.0.pbData.is_null() {
            return &mut [];
        }
        // DPAPI owns the allocation until LocalFree. This borrow cannot outlive it.
        unsafe { std::slice::from_raw_parts_mut(self.0.pbData, self.0.cbData as usize) }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.bytes().zeroize();
        unsafe {
            LocalFree(self.0.pbData.cast());
        }
    }
}

pub(super) fn protect(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut output = Output::default();
    let ok = unsafe {
        CryptProtectData(
            &input(bytes)?,
            null(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output.0,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(output.bytes().to_vec())
}

pub(super) fn unprotect(bytes: &[u8]) -> io::Result<Zeroizing<String>> {
    let mut output = Output::default();
    let ok = unsafe {
        CryptUnprotectData(
            &input(bytes)?,
            null_mut(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output.0,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    std::str::from_utf8(output.bytes())
        .map(|s| Zeroizing::new(s.to_owned()))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "密码编码无效。"))
}
