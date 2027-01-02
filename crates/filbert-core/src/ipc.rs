use crate::appsweep::{AppSweepCleanReport, AppSweepScanResult};
use crate::engine::{FolderPreview, FolderRunReport};
use crate::store::ActivityEntry;
use crate::trash::{TrashReport, TrashStats};
use crate::undo::UndoReport;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub running: bool,
    pub pid: u32,
    pub paused: bool,
    pub watched_folders: usize,
    pub active_rules: usize,
    pub uptime_secs: u64,
    pub last_sweep_at: Option<Timestamp>,
    pub total_actions_session: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    GetStatus,
    SetPaused { paused: bool },
    ReloadConfig,
    RunNow { folder_id: Option<String> },
    RunRule { rule_id: String },
    PreviewFolder { folder_id: String },
    ScanTrash,
    RunTrashSweep { dry_run: bool },
    EmptyTrash,
    ScanAppSweep,
    CleanAppSweep { paths: Vec<PathBuf> },
    GetActivity { limit: usize },
    UndoEntry { entry_id: String },
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IpcResponse {
    Pong,
    Status(DaemonStatus),
    Ok { message: String },
    RunReports { reports: Vec<FolderRunReport> },
    Preview(FolderPreview),
    TrashStats(TrashStats),
    TrashReport(TrashReport),
    AppSweepScan(AppSweepScanResult),
    AppSweepClean(AppSweepCleanReport),
    Activity { items: Vec<ActivityEntry> },
    Undo(UndoReport),
    Error { message: String },
}

pub const MAX_IPC_REQUEST_BYTES: usize = 1024 * 1024; // 1 MiB
pub const MAX_IPC_RESPONSE_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB

pub fn send_request(socket_path: &Path, req: &IpcRequest) -> Result<IpcResponse, String> {
    use std::io::Read;
    let mut stream = UnixStream::connect(socket_path)
        .map_err(|e| format!("Daemon not reachable ({}): {e}", socket_path.display()))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    line.push('\n');
    stream
        .write_all(line.as_bytes())
        .map_err(|e| format!("IPC write error: {e}"))?;
    stream.flush().map_err(|e| e.to_string())?;

    let mut reader = BufReader::new(stream.take(MAX_IPC_RESPONSE_BYTES));
    let mut reply = String::new();
    reader
        .read_line(&mut reply)
        .map_err(|e| format!("IPC read error: {e}"))?;
    serde_json::from_str(&reply).map_err(|e| format!("Invalid daemon response: {e}"))
}
