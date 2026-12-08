use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

/// Open or create the target file for positioned writes, pre-allocating `total_size` if known.
pub fn open_target_file(path: &Path, total_size: Option<u64>) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)?;

    if let Some(size) = total_size {
        let current = file.metadata()?.len();
        if current != size {
            file.set_len(size)?;
        }
    }

    Ok(file)
}

/// Write `buf` completely at the given byte `offset` without mutating the shared file cursor.
pub fn write_all_at(file: &File, mut offset: u64, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        let written = write_at_once(file, offset, buf)?;
        if written == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "failed to write buffer at offset",
            ));
        }
        offset += written as u64;
        buf = &buf[written..];
    }
    Ok(())
}

#[cfg(windows)]
fn write_at_once(file: &File, offset: u64, buf: &[u8]) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_write(buf, offset)
}

#[cfg(unix)]
fn write_at_once(file: &File, offset: u64, buf: &[u8]) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.write_at(buf, offset)
}

/// Compute lowercase hex SHA-256 digest of a file on disk.
pub fn compute_sha256_hex(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn positioned_writes_out_of_order_and_sha256() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("out.bin");
        let file = open_target_file(&path, Some(10)).unwrap();

        write_all_at(&file, 5, b"world").unwrap();
        write_all_at(&file, 0, b"hello").unwrap();
        file.sync_all().unwrap();

        let data = std::fs::read(&path).unwrap();
        assert_eq!(&data, b"helloworld");

        let digest = compute_sha256_hex(&path).unwrap();
        // sha256("helloworld")
        assert_eq!(
            digest,
            "936a185caaa266bb9cbe981e9e05cb78cd732b0b3280eb944412bb6f8f8f07af"
        );
    }
}
