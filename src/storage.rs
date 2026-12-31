//! Small, local files shared by connection storage and editor recovery.
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) fn unique_id() -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{:x}-{stamp:x}-{:x}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )
}

pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    serde_json::from_slice(data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&data))
        .map(Some)
        .map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "无法读取 {}，请检查配置文件（第 {} 行，第 {} 列）。",
                    path.display(),
                    e.line(),
                    e.column()
                ),
            )
        })
}

/// Callers hold the data lock or own a private directory. Serialize first so a
/// failed encoder can't leave a partial file. Flush contents before publishing.
pub(crate) fn atomic_json(path: &Path, data: &impl Serialize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(data)?;
    bytes.push(b'\n');
    let pending = path.with_extension("json.pending");
    let write = |mut file: File| -> io::Result<()> {
        file.write_all(&bytes)?;
        file.sync_all()
    };
    write(File::create(&pending)?)
        .and_then(|()| fs::rename(&pending, path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&pending);
        })
}
