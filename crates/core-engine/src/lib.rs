pub mod adaptive;
pub mod benchmark;
pub mod engine;
pub mod error;
pub mod events;
pub mod file_io;
pub mod limits;
pub mod multi_chunk;
pub mod queue;
pub mod scheduler;
pub mod torrent;

pub use adaptive::{AdaptiveConfig, AdaptiveController, ScaleDecision, MAX_STREAMS_PER_NETWORK};
pub use benchmark::{
    run_benchmark_suite, BenchmarkMode, BenchmarkNetworkResult, BenchmarkOptions,
    BenchmarkRunResult, BenchmarkSuiteReport, ModeSummary,
};
pub use engine::{AddDownloadRequest, DownloadEngine, SecurityPolicy};
pub use error::{EngineError, EngineResult};
pub use events::{EngineEvent, LogLevel};
pub use gravix_protocols::Cookie;
pub use gravix_storage::{
    AllowancePeriod, DataAllowanceRecord, DownloadId, DownloadRecord, DownloadStatus,
    HybridKeyPair, HybridPublicKey, NetworkContributionRecord, QueueRuleRecord, PQ_SUITE_LABEL,
};
pub use limits::{
    period_start_for, LimitsController, ALLOWANCE_REACHED_NOTE, DEFAULT_SLOW_MODE_BPS,
};
pub use multi_chunk::{
    MultiChunkConfig, MultiChunkNotice, MultiChunkReport, PoolControlCmd, PoolSummary,
    HOST_REJECTED_NOTE,
};
pub use queue::{OsShutdownHook, QueueEvaluator, ScheduleWindow, ShutdownHook, ALL_DAYS_MASK};
pub use scheduler::{
    choose_chunk_size, ChunkId, ChunkLease, ChunkScheduler, GenerationId, SchedulerStats,
};
