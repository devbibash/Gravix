use gravix_storage::{DownloadId, DownloadStatus};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EngineEvent {
    Added {
        id: DownloadId,
        filename: String,
    },
    StateChanged {
        id: DownloadId,
        status: DownloadStatus,
        error: Option<String>,
    },
    Progress {
        id: DownloadId,
        downloaded_bytes: u64,
        total_size: Option<u64>,
        speed_bps: u64,
        /// Measured speed per network, as (adapter_id, bytes/s). Single-stream
        /// downloads report the OS default route as `DEFAULT_ADAPTER_ID`.
        #[serde(default)]
        adapter_speeds: Vec<(String, u64)>,
        /// Errors per network in the current run of this download, as
        /// (adapter_id, count). Counts only grow while the download runs.
        #[serde(default)]
        adapter_errors: Vec<(String, u64)>,
    },
    AdapterHostRejected {
        id: DownloadId,
        adapter_id: String,
        reason: String,
    },
    AdapterToggled {
        id: DownloadId,
        adapter_id: String,
        enabled: bool,
    },
    Log {
        id: DownloadId,
        level: LogLevel,
        message: String,
    },
    Removed {
        id: DownloadId,
    },
}
