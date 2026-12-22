//! Offset-based file hashing helpers for resumable verification.

use std::fs::File;
use std::io;

use crate::error::SafetyError;

pub(super) fn hash_file_at_offsets(
    file: &File,
    expected_size: u64,
) -> Result<[u8; 32], SafetyError> {
    const BUF_LEN: usize = 65_536;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; BUF_LEN];
    let mut offset = 0u64;

    while offset < expected_size {
        let remaining = expected_size.saturating_sub(offset);
        let to_read = usize::try_from(remaining).unwrap_or(BUF_LEN).min(BUF_LEN);
        let slice = buf
            .get_mut(..to_read)
            .ok_or_else(|| SafetyError::InvalidPath("read buffer slice error".to_owned()))?;
        if !read_exact_at_offset(file, slice, offset)? {
            return Err(SafetyError::SizeMismatch {
                expected: expected_size,
                actual: offset,
            });
        }
        hasher.update(slice);
        let read_u64 = u64::try_from(to_read).unwrap_or(u64::MAX);
        offset = offset.saturating_add(read_u64);
    }

    Ok(*hasher.finalize().as_bytes())
}

fn read_exact_at_offset(file: &File, buf: &mut [u8], offset: u64) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        match file.read_exact_at(buf, offset) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
            Err(err) => Err(err),
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut read_total = 0usize;
        while read_total < buf.len() {
            let cur_off = offset.saturating_add(u64::try_from(read_total).unwrap_or(u64::MAX));
            let slice = buf.get_mut(read_total..).unwrap_or(&mut []);
            let n = file.seek_read(slice, cur_off)?;
            if n == 0 {
                return Ok(false);
            }
            read_total = read_total.saturating_add(n);
        }
        Ok(true)
    }
}
