//! Inline kubeconfig PEMs written to private temp files: one file per distinct PEM, reused
//! for the life of the process.

use std::collections::HashMap;
use std::io::Write;
use std::sync::{LazyLock, Mutex};

use tempfile::TempPath;

use crate::KubeConfigError;

/// suffix + contents → the file. A `TempPath` deletes its file when dropped.
type Files = HashMap<(String, Vec<u8>), TempPath>;

static FILES: LazyLock<Mutex<Files>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// The temp file holding `contents`, written (mode `0600`) on first use.
pub(crate) async fn path_for(contents: Vec<u8>, suffix: &str) -> Result<String, KubeConfigError> {
    let suffix = suffix.to_owned();
    tokio::task::spawn_blocking(move || write(contents, &suffix))
        .await
        .map_err(|_| KubeConfigError::TempFile { action: "write" })?
}

fn write(contents: Vec<u8>, suffix: &str) -> Result<String, KubeConfigError> {
    let mut files = FILES
        .lock()
        .map_err(|_| KubeConfigError::TempFile { action: "create" })?;
    let key = (suffix.to_owned(), contents);
    if let Some(path) = files.get(&key)
        && path.is_file()
    {
        return Ok(path.to_string_lossy().into_owned());
    }
    // tempfile creates the file with mode 0600 on Unix.
    let mut file = tempfile::Builder::new()
        .prefix(&format!("k8s-{suffix}-"))
        .tempfile()
        .map_err(|_| KubeConfigError::TempFile { action: "create" })?;
    file.write_all(&key.1)
        .and_then(|()| file.flush())
        .map_err(|_| KubeConfigError::TempFile { action: "write" })?;
    let path = file.into_temp_path();
    let printable = path.to_string_lossy().into_owned();
    files.insert(key, path);
    Ok(printable)
}

/// Deletes every temp PEM file this process wrote (PHP removes them at shutdown; a Rust
/// process has no such hook for its statics, so call this when you are done with the
/// kubeconfig clusters, e.g. before exiting).
pub fn remove_temporary_pem_files() {
    if let Ok(mut files) = FILES.lock() {
        files.clear();
    }
}
