//! One bounded I/O loop for normal copies, file snapshots and editor write-back.
mod staging;
pub(crate) use staging::{is_reparse_point, remove_local_file, remove_staging};

use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};

pub(crate) const CHUNK: usize = 128 * 1024;
pub(crate) type Hash = [u8; 32];

/// Check before reading and account for a chunk only after a successful write.
/// Dispatch per buffer so each pair of file/pipe types shares the same loop.
pub(crate) fn copy(
    input: &mut dyn Read,
    output: &mut dyn Write,
    check: &dyn Fn() -> io::Result<()>,
    written: &mut dyn FnMut(&[u8]),
) -> io::Result<()> {
    let mut buffer = vec![0; CHUNK];
    loop {
        check()?;
        let n = input.read(&mut buffer)?;
        if n == 0 {
            return Ok(());
        }
        output.write_all(&buffer[..n])?;
        written(&buffer[..n]);
    }
}

pub(crate) fn copy_hashed(
    input: &mut dyn Read,
    output: &mut dyn Write,
    check: &dyn Fn() -> io::Result<()>,
) -> io::Result<Hash> {
    let mut hash = Sha256::new();
    copy(input, output, check, &mut |bytes| hash.update(bytes))?;
    Ok(hash.finalize().into())
}

pub(crate) fn digest(mut input: impl Read) -> io::Result<Hash> {
    copy_hashed(&mut input, &mut io::sink(), &|| Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_only_written_bytes_and_stops_before_the_next_read() {
        let data = vec![3u8; CHUNK + 1];
        let mut input = data.as_slice();
        let mut output = Vec::new();
        let bytes = std::cell::Cell::new(0);
        let error = copy(
            &mut input,
            &mut output,
            &|| {
                if bytes.get() != 0 {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            },
            &mut |block| bytes.set(bytes.get() + block.len()),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(bytes.get(), CHUNK);
        assert_eq!(output, data[..CHUNK]);
        assert_eq!(input, &[3]);
    }

    #[test]
    fn snapshots_hash_exactly_the_published_contents() {
        for len in [0, 1, CHUNK - 1, CHUNK, CHUNK + 47] {
            let bytes = vec![0x55; len];
            let mut output = Vec::new();
            let hash = copy_hashed(&mut bytes.as_slice(), &mut output, &|| Ok(())).unwrap();
            assert_eq!(hash, Hash::from(Sha256::digest(&output)));
            assert_eq!(output, bytes);
        }
    }
}
