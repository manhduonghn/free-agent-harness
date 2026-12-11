//! Checkpoint nội dung file trước khi `write`/`edit` để có thể rollback.
//!
//! Mỗi lần sửa là một checkpoint riêng trong
//! `$HARNESS_HOME/checkpoints/<session>/<timestamp>_<n>/`, gồm `manifest.json`
//! và bản sao nội dung cũ. Không snapshot toàn workspace (đắt trên Android);
//! chỉ những file thực sự bị tool ghi đè mới được lưu.
//!
//! Rollback từ chối path tuyệt đối/`..` và chỉ ghi trong `workspace` đã lưu
//! trong manifest, nên không thể dùng checkpoint để thoát path jail.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::json::{self, Json};
use crate::session::object;

static COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct CheckpointInfo {
    pub id: String,
    pub session: String,
    pub created_ms: u64,
    pub files: usize,
    pub restored: bool,
    pub directory: PathBuf,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis() as u64)
        .unwrap_or(0)
}

fn safe_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out == "." || out == ".." {
        "session".to_string()
    } else {
        out
    }
}

/// Chuẩn hoá path tương đối: bỏ `./`, từ chối tuyệt đối, `..`, root/prefix.
pub fn normalize_relative(raw: &str) -> Result<String, String> {
    if raw.trim().is_empty() {
        return Err("path rỗng".to_string());
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err(format!("checkpoint từ chối path tuyệt đối: {raw}"));
    }
    let mut parts: Vec<String> = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(value) => parts.push(value.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!("checkpoint từ chối path có `..`: {raw}"));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!("checkpoint từ chối path tuyệt đối: {raw}"));
            }
        }
    }
    if parts.is_empty() {
        return Err(format!("path không trỏ tới file: {raw}"));
    }
    Ok(parts.join("/"))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("path không có thư mục cha: {}", path.display()))?;
    fs::create_dir_all(parent)
        .map_err(|err| format!("không tạo được {}: {err}", parent.display()))?;
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("checkpoint");
    let tmp = parent.join(format!(
        ".{file_name}.tmp-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&tmp, bytes).map_err(|err| format!("không ghi được {}: {err}", tmp.display()))?;
    if let Ok(file) = fs::File::open(&tmp) {
        let _ = file.sync_all();
    }
    fs::rename(&tmp, path).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        format!("không thay được {}: {err}", path.display())
    })
}

/// Lưu nội dung hiện tại của `workspace/relative` trước khi ghi đè.
pub fn capture(
    store: &Path,
    session: &str,
    workspace: &Path,
    relative: &str,
) -> Result<PathBuf, String> {
    let relative = normalize_relative(relative)?;
    let target = workspace.join(&relative);
    let existed = target.is_file();
    let bytes = if existed {
        fs::read(&target).map_err(|err| format!("không đọc được {} để checkpoint: {err}", target.display()))?
    } else {
        Vec::new()
    };
    let id = format!(
        "{}_{:04}",
        now_ms(),
        COUNTER.fetch_add(1, Ordering::Relaxed) % 10_000
    );
    let directory = store.join(safe_component(session)).join(&id);
    fs::create_dir_all(directory.join("files"))
        .map_err(|err| format!("không tạo được checkpoint {}: {err}", directory.display()))?;

    let mut entry = vec![
        ("path", Json::Str(relative.clone())),
        ("existed", Json::Bool(existed)),
        ("bytes", Json::Num(bytes.len() as f64)),
    ];
    if existed {
        let backup = "files/0".to_string();
        fs::write(directory.join(&backup), &bytes)
            .map_err(|err| format!("không lưu được {}: {err}", relative))?;
        entry.push(("backup", Json::Str(backup)));
    } else {
        entry.push(("backup", Json::Null));
    }
    let manifest = object(vec![
        ("id", Json::Str(id.clone())),
        ("session", Json::Str(session.to_string())),
        (
            "workspace",
            Json::Str(workspace.display().to_string()),
        ),
        ("created_ms", Json::Num(now_ms() as f64)),
        ("files", Json::Arr(vec![object(entry)])),
    ]);
    write_atomic(
        &directory.join("manifest.json"),
        format!("{}\n", json::stringify(&manifest)).as_bytes(),
    )?;
    Ok(directory)
}

/// Liệt kê checkpoint, mới nhất trước. `session = None` là mọi phiên.
pub fn list(store: &Path, session: Option<&str>) -> Vec<CheckpointInfo> {
    let mut out = Vec::new();
    let Ok(sessions) = fs::read_dir(store) else {
        return out;
    };
    for session_entry in sessions.flatten() {
        if !session_entry.path().is_dir() {
            continue;
        }
        let Ok(checkpoints) = fs::read_dir(session_entry.path()) else {
            continue;
        };
        for entry in checkpoints.flatten() {
            let directory = entry.path();
            if !directory.is_dir() {
                continue;
            }
            let Ok(raw) = fs::read_to_string(directory.join("manifest.json")) else {
                continue;
            };
            let Ok(manifest) = json::parse(&raw) else {
                continue;
            };
            let id = manifest
                .get("id")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_string();
            let manifest_session = manifest
                .get("session")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_string();
            if let Some(wanted) = session {
                if manifest_session != wanted {
                    continue;
                }
            }
            let created_ms = manifest
                .get("created_ms")
                .and_then(Json::as_u64)
                .unwrap_or(0);
            let files = manifest
                .get("files")
                .and_then(Json::as_arr)
                .map(|items| items.len())
                .unwrap_or(0);
            out.push(CheckpointInfo {
                id,
                session: manifest_session,
                created_ms,
                files,
                restored: directory.join("restored.json").is_file(),
                directory,
            });
        }
    }
    out.sort_by(|a, b| b.created_ms.cmp(&a.created_ms).then_with(|| b.id.cmp(&a.id)));
    out
}

/// Rollback `limit` checkpoint chưa khôi phục gần nhất của một phiên.
/// Trả về (số checkpoint đã rollback, danh sách thao tác).
pub fn restore(store: &Path, session: &str, limit: usize) -> Result<(usize, Vec<String>), String> {
    let mut items: Vec<CheckpointInfo> = list(store, Some(session))
        .into_iter()
        .filter(|info| !info.restored)
        .take(limit.max(1))
        .collect();
    if items.is_empty() {
        return Err(format!(
            "không có checkpoint nào chưa rollback cho phiên `{session}`"
        ));
    }
    let mut actions = Vec::new();
    let mut restored = 0usize;
    for info in items.drain(..) {
        let raw = fs::read_to_string(info.directory.join("manifest.json"))
            .map_err(|err| format!("không đọc được manifest {}: {err}", info.directory.display()))?;
        let manifest = json::parse(&raw)
            .map_err(|err| format!("manifest hỏng {}: {err}", info.directory.display()))?;
        let workspace = manifest
            .get("workspace")
            .and_then(Json::as_str)
            .map(PathBuf::from)
            .ok_or_else(|| format!("manifest {} thiếu workspace", info.id))?;
        if !workspace.is_dir() {
            return Err(format!("workspace không còn tồn tại: {}", workspace.display()));
        }
        let files = manifest
            .get("files")
            .and_then(Json::as_arr)
            .ok_or_else(|| format!("manifest {} thiếu files", info.id))?;
        for file in files {
            let path = file
                .get("path")
                .and_then(Json::as_str)
                .ok_or_else(|| format!("manifest {} thiếu path", info.id))?;
            let relative = normalize_relative(path)?;
            let target = workspace.join(&relative);
            let existed = file
                .get("existed")
                .and_then(Json::as_bool)
                .unwrap_or(false);
            if existed {
                let backup = file
                    .get("backup")
                    .and_then(Json::as_str)
                    .ok_or_else(|| format!("manifest {} thiếu backup", info.id))?;
                let data = fs::read(info.directory.join(backup)).map_err(|err| {
                    format!("không đọc được backup của `{relative}`: {err}")
                })?;
                write_atomic(&target, &data)?;
                actions.push(format!("restore {relative}"));
            } else if target.exists() {
                fs::remove_file(&target)
                    .map_err(|err| format!("không xoá được {}: {err}", target.display()))?;
                actions.push(format!("delete {relative}"));
            }
        }
        write_atomic(
            &info.directory.join("restored.json"),
            format!("{{\"restored_ms\":{}}}\n", now_ms()).as_bytes(),
        )?;
        restored += 1;
    }
    Ok((restored, actions))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "harness-checkpoint-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn capture_and_restore_existing_and_new_files() {
        let root = temp_root("roundtrip");
        let workspace = root.join("ws");
        let store = root.join("checkpoints");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("a.txt"), "old").unwrap();

        capture(&store, "ses_1", &workspace, "a.txt").unwrap();
        fs::write(workspace.join("a.txt"), "new").unwrap();
        capture(&store, "ses_1", &workspace, "b.txt").unwrap();
        fs::write(workspace.join("b.txt"), "created").unwrap();

        let listed = list(&store, Some("ses_1"));
        assert_eq!(listed.len(), 2);

        let (count, actions) = restore(&store, "ses_1", 2).unwrap();
        assert_eq!(count, 2, "{actions:?}");
        assert_eq!(fs::read_to_string(workspace.join("a.txt")).unwrap(), "old");
        assert!(!workspace.join("b.txt").exists());
        assert!(list(&store, Some("ses_1")).iter().all(|info| info.restored));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_paths_outside_workspace() {
        assert!(normalize_relative("../etc/passwd").is_err());
        assert!(normalize_relative("/etc/passwd").is_err());
        assert_eq!(normalize_relative("./src/a.rs").unwrap(), "src/a.rs");
    }
}
