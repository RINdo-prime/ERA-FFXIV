use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_WRITE: AtomicU64 = AtomicU64::new(0);

pub(crate) fn write_config_atomically(path: &Path, contents: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let sequence = NEXT_WRITE.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!(
        "{}.{}.{sequence}.tmp",
        std::process::id(),
        timestamp.as_nanos(),
    ));
    let mut file = File::create(&temp)?;
    let written = file.write_all(contents).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_writes_replace_an_existing_file_with_one_complete_document() {
        let dir = std::env::temp_dir().join(format!(
            "era-ffxiv-config-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("preferences.toml");
        write_config_atomically(&path, b"value = 0\n").unwrap();
        let first = b"value = 1\n";
        let second = b"value = 2\n";
        std::thread::scope(|scope| {
            let other = scope.spawn(|| write_config_atomically(&path, first));
            write_config_atomically(&path, second).unwrap();
            other.join().unwrap().unwrap();
        });
        let contents = fs::read(&path).unwrap();
        assert!(contents == first || contents == second);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_file(&path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
