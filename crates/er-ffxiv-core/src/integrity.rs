use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

/// Frozen SHA-256 of the verified offline `eldenring.exe` binary.
pub const EXPECTED_ELDENRING_SHA256: &str =
    "f9118fea2cfd8fa3901e8060bfadb1552cb2471771ded8a5b662c4e298ffb328";

#[derive(Debug)]
pub enum IntegrityError {
    Io(io::Error),
    Mismatch { expected: String, actual: String },
}

impl std::fmt::Display for IntegrityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "failed to read executable for SHA-256 check: {e}"),
            Self::Mismatch { expected, actual } => {
                write!(
                    f,
                    "eldenring.exe SHA-256 mismatch: expected {expected}, got {actual}"
                )
            }
        }
    }
}

impl std::error::Error for IntegrityError {}

/// Compute lowercase hex SHA-256 of `path` using a 64 KiB streaming buffer.
pub fn compute_file_sha256(path: &Path) -> Result<String, io::Error> {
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
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    Ok(out)
}

/// Verify that `path` matches `expected_hex` (case-insensitive).
pub fn verify_exe_sha256(path: &Path, expected_hex: &str) -> Result<String, IntegrityError> {
    let actual = compute_file_sha256(path).map_err(IntegrityError::Io)?;
    let expected_lower = expected_hex.to_ascii_lowercase();
    if actual != expected_lower {
        return Err(IntegrityError::Mismatch {
            expected: expected_lower,
            actual,
        });
    }
    Ok(actual)
}

/// Verify the currently running process executable against `EXPECTED_ELDENRING_SHA256`.
pub fn verify_current_process_exe() -> Result<(std::path::PathBuf, String), IntegrityError> {
    let exe_path = std::env::current_exe().map_err(IntegrityError::Io)?;
    let actual = verify_exe_sha256(&exe_path, EXPECTED_ELDENRING_SHA256)?;
    Ok((exe_path, actual))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn compute_sha256_known_vector() {
        let dir = std::env::temp_dir();
        let path = dir.join("sam_runtime_sha256_test.bin");
        {
            let mut f = File::create(&path).unwrap();
            f.write_all(b"abc").unwrap();
        }
        let hash = compute_file_sha256(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            hash,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn verify_rejects_mismatch() {
        let dir = std::env::temp_dir();
        let path = dir.join("sam_runtime_sha256_mismatch.bin");
        {
            let mut f = File::create(&path).unwrap();
            f.write_all(b"not-elden-ring").unwrap();
        }
        let err = verify_exe_sha256(&path, EXPECTED_ELDENRING_SHA256).unwrap_err();
        let _ = std::fs::remove_file(&path);
        assert!(matches!(err, IntegrityError::Mismatch { .. }));
    }

    #[test]
    fn verify_real_eldenring_exe_if_present() {
        let path = Path::new(
            r"D:\Program Files (x86)\Steam\steamapps\common\ELDEN RING\Game\eldenring.exe",
        );
        if path.exists() {
            let hash = verify_exe_sha256(path, EXPECTED_ELDENRING_SHA256).unwrap();
            assert_eq!(hash, EXPECTED_ELDENRING_SHA256);
        }
    }
}
