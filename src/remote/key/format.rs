//! Format recognition and conversion. Private bytes stay in zeroizing
//! memory and are never written back to the user's key file.
use super::{Result, failure};
use ssh_key::PrivateKey;
use zeroize::Zeroizing;

pub(super) enum Identity<'a> {
    RsaPem(&'a [u8]),
    RsaPkcs8(Zeroizing<String>),
    OpenSsh(Box<PrivateKey>),
}

pub(super) fn decode(bytes: &[u8]) -> Result<Identity<'_>> {
    let data = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    if data.starts_with(b"-----BEGIN PRIVATE KEY-----") {
        return rsa_pkcs8(data).map(Identity::RsaPkcs8);
    }
    if data.starts_with(b"-----BEGIN RSA PRIVATE KEY-----") {
        const ENCRYPTED: &[u8] = b"Proc-Type: 4,ENCRYPTED";
        if data.windows(ENCRYPTED.len()).any(|w| w == ENCRYPTED) {
            return Err(failure(
                "此 PEM 私钥受口令保护，请加载到 SSH 代理并留空私钥路径。",
            ));
        }
        return Ok(Identity::RsaPem(data));
    }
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
    Ok(Identity::OpenSsh(Box::new(key)))
}

fn rsa_pkcs8(data: &[u8]) -> Result<Zeroizing<String>> {
    let (_, document) = pkcs8::SecretDocument::from_pem(std::str::from_utf8(data)?)?;
    let info: pkcs8::PrivateKeyInfoRef<'_> = document.decode_msg()?;
    if info.algorithm.oid != pkcs8::ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.1") {
        return Err(failure(
            "此 PKCS#8 文件不是 RSA 密钥，请选择 OpenSSH 格式的私钥。",
        ));
    }
    Ok(Zeroizing::new(pkcs8::der::pem::encode_string(
        "RSA PRIVATE KEY",
        pkcs8::LineEnding::LF,
        info.private_key.as_bytes(),
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bom_is_stripped_without_modifying_the_source() {
        let input = b"\xef\xbb\xbf-----BEGIN RSA PRIVATE KEY-----\r\n";
        let Identity::RsaPem(pem) = decode(input).unwrap() else {
            panic!()
        };
        assert_eq!(pem, &input[3..]);
        assert_eq!(pem.as_ptr(), input[3..].as_ptr());
    }

    #[test]
    fn unsupported_input_explains_the_recovery_without_echoing_file_contents() {
        for (header, hint) in [
            ("ssh-ed25519", ".pub"),
            (
                "-----BEGIN RSA PRIVATE KEY-----\r\nProc-Type: 4,ENCRYPTED",
                "代理",
            ),
            ("-----BEGIN ENCRYPTED PRIVATE KEY-----", "代理"),
            ("-----BEGIN OPENSSH PRIVATE KEY-----", "OpenSSH"),
        ] {
            let input = format!("{header}\nprivate-test-sentinel");
            let message = decode(input.as_bytes()).err().unwrap().to_string();
            assert!(message.contains(hint));
            assert!(!message.contains("private-test-sentinel"));
        }
    }
}
