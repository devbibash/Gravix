use gravix_protocols::ByteRange;
use gravix_storage::SidecarState;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::watch;

pub type ChunkId = usize;
pub type GenerationId = u64;

/// Choose an adaptive chunk size (in bytes) based on total file size.
/// Starts at 1-4 MiB for typical files, scaling down slightly for small files
/// so multi-chunk downloads still parallelize cleanly.
pub fn choose_chunk_size(total_size: u64) -> u64 {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;

    if total_size < 4 * MIB {
        (256 * KIB).min(total_size.max(1))
    } else if total_size < 32 * MIB {
        MIB
    } else if total_size < 128 * MIB {
        2 * MIB
    } else {
        4 * MIB
    }
}

#[derive(Debug, Clone)]
pub struct ChunkLease {
    pub chunk_id: ChunkId,
    pub range: ByteRange,
    pub generation: GenerationId,
    pub adapter_id: String,
    pub is_tail_race: bool,
    pub bytes_received: Arc<AtomicU64>,
    pub cancel_rx: watch::Receiver<bool>,
}

struct ActiveLease {
    generation: GenerationId,
    adapter_id: String,
    started_at: Instant,
    bytes_received: Arc<AtomicU64>,
    cancel_tx: watch::Sender<bool>,
}

enum ChunkState {
    Pending,
    InFlight {
        leases: Vec<ActiveLease>,
    },
    Completed {
        #[allow(dead_code)]
        winner_gen: GenerationId,
        #[allow(dead_code)]
        adapter_id: String,
    },
}

struct ChunkEntry {
    range: ByteRange,
    state: ChunkState,
}

#[derive(Debug, Clone, Default)]
pub struct SchedulerStats {
    pub total_chunks: usize,
    pub completed_chunks: usize,
    pub pending_chunks: usize,
    pub in_flight_chunks: usize,
    pub tail_races_started: u64,
    pub stale_completions_discarded: u64,
}

struct Inner {
    chunks: Vec<ChunkEntry>,
    pending_queue: VecDeque<ChunkId>,
    completed_count: usize,
    tail_races_started: u64,
    stale_completions_discarded: u64,
    /// Chunks that were recently failed on a specific adapter (to avoid hot-looping).
    next_gen: u64,
    max_tail_race_copies: usize,
    /// Only race chunks that are clearly behind (see `race_only_stragglers`).
    stragglers_only: bool,
    /// Chunks completed since this scheduler was created (not from a resume).
    completed_this_run: usize,
}

/// Thread-safe shared chunk scheduler with generation-ID leases, atomic CAS completion,
/// mid-download adapter revocation, and tail racing.
#[derive(Clone)]
pub struct ChunkScheduler {
    inner: Arc<Mutex<Inner>>,
    total_size: u64,
    chunk_size: u64,
}

impl ChunkScheduler {
    pub fn new(total_size: u64, chunk_size: u64, sidecar: &SidecarState) -> Self {
        let chunk_size = chunk_size.max(1);
        let mut chunks = Vec::new();
        let mut pending_queue = VecDeque::new();
        let mut completed_count = 0usize;

        let mut start = 0u64;
        let mut id = 0usize;
        while start < total_size {
            let end = (start + chunk_size - 1).min(total_size - 1);
            let range = ByteRange::closed(start, end);

            if is_range_covered(sidecar, start, end) {
                chunks.push(ChunkEntry {
                    range,
                    state: ChunkState::Completed {
                        winner_gen: 0,
                        adapter_id: "resumed".to_string(),
                    },
                });
                completed_count += 1;
            } else {
                chunks.push(ChunkEntry {
                    range,
                    state: ChunkState::Pending,
                });
                pending_queue.push_back(id);
            }

            start = end + 1;
            id += 1;
        }

        Self {
            inner: Arc::new(Mutex::new(Inner {
                chunks,
                pending_queue,
                completed_count,
                tail_races_started: 0,
                stale_completions_discarded: 0,
                next_gen: 1,
                max_tail_race_copies: 2,
                stragglers_only: false,
                completed_this_run: 0,
            })),
            total_size,
            chunk_size,
        }
    }

    pub fn total_size(&self) -> u64 {
        self.total_size
    }

    /// Tail-race only chunks that are clearly behind: less than half done after
    /// at least one other chunk has finished.
    pub fn race_only_stragglers(&self, enabled: bool) {
        self.inner
            .lock()
            .expect("scheduler mutex poisoned")
            .stragglers_only = enabled;
    }

    pub fn chunk_size(&self) -> u64 {
        self.chunk_size
    }

    pub fn is_finished(&self) -> bool {
        let g = self.inner.lock().expect("scheduler mutex poisoned");
        g.completed_count == g.chunks.len()
    }

    pub fn stats(&self) -> SchedulerStats {
        let g = self.inner.lock().expect("scheduler mutex poisoned");
        let in_flight = g
            .chunks
            .iter()
            .filter(|c| matches!(c.state, ChunkState::InFlight { .. }))
            .count();
        SchedulerStats {
            total_chunks: g.chunks.len(),
            completed_chunks: g.completed_count,
            pending_chunks: g.pending_queue.len(),
            in_flight_chunks: in_flight,
            tail_races_started: g.tail_races_started,
            stale_completions_discarded: g.stale_completions_discarded,
        }
    }

    /// Acquire the next available chunk lease for `adapter_id`.
    /// First pulls from the shared `Pending` queue; when `Pending` is empty and
    /// `allow_tail_race` is true, picks the slowest outstanding `InFlight` chunk
    /// for tail racing.
    pub fn acquire_lease(&self, adapter_id: &str, allow_tail_race: bool) -> Option<ChunkLease> {
        let mut g = self.inner.lock().expect("scheduler mutex poisoned");

        // 1. Pull from shared pending queue
        while let Some(chunk_id) = g.pending_queue.pop_front() {
            if matches!(g.chunks[chunk_id].state, ChunkState::Pending) {
                let gen = g.next_gen;
                g.next_gen += 1;
                let (cancel_tx, cancel_rx) = watch::channel(false);
                let bytes_received = Arc::new(AtomicU64::new(0));
                let range = g.chunks[chunk_id].range;

                g.chunks[chunk_id].state = ChunkState::InFlight {
                    leases: vec![ActiveLease {
                        generation: gen,
                        adapter_id: adapter_id.to_string(),
                        started_at: Instant::now(),
                        bytes_received: bytes_received.clone(),
                        cancel_tx,
                    }],
                };

                return Some(ChunkLease {
                    chunk_id,
                    range,
                    generation: gen,
                    adapter_id: adapter_id.to_string(),
                    is_tail_race: false,
                    bytes_received,
                    cancel_rx,
                });
            }
        }

        // 2. Tail racing: no pending chunks left; race the slowest outstanding chunk
        if !allow_tail_race || g.completed_count == g.chunks.len() {
            return None;
        }

        let max_copies = g.max_tail_race_copies;
        // With `stragglers_only`, a duplicate is started only once some chunk has
        // finished in this run and only for a chunk less than half done: copying
        // every in-flight chunk at the start would just split each network's
        // bandwidth between two copies of the same bytes.
        let stragglers_only = g.stragglers_only;
        if stragglers_only && g.completed_this_run == 0 {
            return None;
        }
        let mut best_candidate: Option<(ChunkId, u64, Instant)> = None;

        for (cid, entry) in g.chunks.iter().enumerate() {
            if let ChunkState::InFlight { leases } = &entry.state {
                if leases.is_empty() || leases.len() >= max_copies {
                    continue;
                }
                // Estimate slowest chunk by lowest max progress so far, breaking ties by oldest start.
                let max_bytes = leases
                    .iter()
                    .map(|l| l.bytes_received.load(Ordering::Relaxed))
                    .max()
                    .unwrap_or(0);
                if stragglers_only {
                    let len = entry
                        .range
                        .end_inclusive
                        .map(|e| e - entry.range.start + 1)
                        .unwrap_or(u64::MAX);
                    if max_bytes.saturating_mul(2) >= len {
                        continue;
                    }
                }
                let oldest = leases.iter().map(|l| l.started_at).min().unwrap();

                let is_better = match best_candidate {
                    None => true,
                    Some((_, best_bytes, best_oldest)) => {
                        max_bytes < best_bytes || (max_bytes == best_bytes && oldest < best_oldest)
                    }
                };
                if is_better {
                    best_candidate = Some((cid, max_bytes, oldest));
                }
            }
        }

        let (chunk_id, _, _) = best_candidate?;
        let gen = g.next_gen;
        g.next_gen += 1;
        g.tail_races_started += 1;

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let bytes_received = Arc::new(AtomicU64::new(0));
        let range = g.chunks[chunk_id].range;

        if let ChunkState::InFlight { leases } = &mut g.chunks[chunk_id].state {
            leases.push(ActiveLease {
                generation: gen,
                adapter_id: adapter_id.to_string(),
                started_at: Instant::now(),
                bytes_received: bytes_received.clone(),
                cancel_tx,
            });
        }

        Some(ChunkLease {
            chunk_id,
            range,
            generation: gen,
            adapter_id: adapter_id.to_string(),
            is_tail_race: true,
            bytes_received,
            cancel_rx,
        })
    }

    /// Atomic compare-and-set completion.
    /// Returns `true` ONLY if `chunk_id` was not yet completed AND `generation` is still
    /// an active lease on that chunk. On success, cancels all other racing leases on this chunk.
    /// On failure (already completed or stale/revoked generation), returns `false`.
    pub fn try_complete(
        &self,
        chunk_id: ChunkId,
        generation: GenerationId,
        adapter_id: &str,
    ) -> bool {
        let mut g = self.inner.lock().expect("scheduler mutex poisoned");
        let entry = match g.chunks.get_mut(chunk_id) {
            Some(e) => e,
            None => return false,
        };

        match &mut entry.state {
            ChunkState::InFlight { leases } => {
                let is_valid = leases.iter().any(|l| l.generation == generation);
                if !is_valid {
                    g.stale_completions_discarded += 1;
                    return false;
                }
                // Cancel all competing leases (tail-race losers)
                for lease in leases.iter() {
                    if lease.generation != generation {
                        let _ = lease.cancel_tx.send(true);
                    }
                }
                entry.state = ChunkState::Completed {
                    winner_gen: generation,
                    adapter_id: adapter_id.to_string(),
                };
                g.completed_count += 1;
                g.completed_this_run += 1;
                true
            }
            ChunkState::Completed { .. } | ChunkState::Pending => {
                g.stale_completions_discarded += 1;
                false
            }
        }
    }

    /// Release a failed or cancelled lease. If no other active leases remain on the chunk,
    /// returns it to the front of the `Pending` queue for immediate reassignment.
    pub fn release_lease(&self, chunk_id: ChunkId, generation: GenerationId) {
        let mut g = self.inner.lock().expect("scheduler mutex poisoned");
        let Some(entry) = g.chunks.get_mut(chunk_id) else {
            return;
        };

        if let ChunkState::InFlight { leases } = &mut entry.state {
            leases.retain(|l| l.generation != generation);
            if leases.is_empty() {
                entry.state = ChunkState::Pending;
                g.pending_queue.push_front(chunk_id);
            }
        }
    }

    /// Revoke all active leases belonging to `adapter_id` (e.g. when the user disables a network
    /// mid-download or a host rejects that network). Cancels in-flight streams and requeues any
    /// orphaned chunks immediately. Returns the number of revoked leases.
    pub fn revoke_adapter(&self, adapter_id: &str) -> usize {
        let mut g = self.inner.lock().expect("scheduler mutex poisoned");
        let mut revoked = 0usize;
        let mut to_requeue = Vec::new();

        for (cid, entry) in g.chunks.iter_mut().enumerate() {
            if let ChunkState::InFlight { leases } = &mut entry.state {
                let before = leases.len();
                leases.retain(|l| {
                    if l.adapter_id == adapter_id {
                        let _ = l.cancel_tx.send(true);
                        false
                    } else {
                        true
                    }
                });
                revoked += before - leases.len();
                if leases.is_empty() {
                    entry.state = ChunkState::Pending;
                    to_requeue.push(cid);
                }
            }
        }

        for cid in to_requeue.into_iter().rev() {
            g.pending_queue.push_front(cid);
        }

        revoked
    }

    /// Cancel all in-flight leases across all adapters (used on pause/shutdown).
    pub fn cancel_all(&self) {
        let mut g = self.inner.lock().expect("scheduler mutex poisoned");
        let mut to_requeue = Vec::new();
        for (cid, entry) in g.chunks.iter_mut().enumerate() {
            if let ChunkState::InFlight { leases } = &mut entry.state {
                for l in leases.iter() {
                    let _ = l.cancel_tx.send(true);
                }
                leases.clear();
                entry.state = ChunkState::Pending;
                to_requeue.push(cid);
            }
        }
        for cid in to_requeue.into_iter().rev() {
            g.pending_queue.push_front(cid);
        }
    }

    /// In-flight bytes of active chunks, per network (for live UI/CLI progress). A raced
    /// chunk counts once, for the lease furthest ahead.
    pub fn in_flight_bytes_by_adapter(&self) -> HashMap<String, u64> {
        let g = self.inner.lock().expect("scheduler mutex poisoned");
        let mut per_adapter: HashMap<String, u64> = HashMap::new();
        for entry in &g.chunks {
            if let ChunkState::InFlight { leases } = &entry.state {
                if let Some(best) = leases
                    .iter()
                    .max_by_key(|l| l.bytes_received.load(Ordering::Relaxed))
                {
                    *per_adapter.entry(best.adapter_id.clone()).or_default() +=
                        best.bytes_received.load(Ordering::Relaxed);
                }
            }
        }
        per_adapter
    }
}

fn is_range_covered(sidecar: &SidecarState, start: u64, end_inclusive: u64) -> bool {
    if sidecar.completed_spans.is_empty() {
        return false;
    }
    let mut covered_until = start;
    let mut spans: Vec<(u64, u64)> = sidecar
        .completed_spans
        .iter()
        .filter(|s| s.end_inclusive >= start && s.start <= end_inclusive)
        .map(|s| (s.start, s.end_inclusive))
        .collect();
    spans.sort_by_key(|s| s.0);

    for (s, e) in spans {
        if s > covered_until {
            return false;
        }
        if e >= end_inclusive {
            return true;
        }
        covered_until = covered_until.max(e + 1);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use gravix_storage::DownloadId;

    #[test]
    fn adaptive_chunk_sizing_scales_with_file_size() {
        assert_eq!(choose_chunk_size(1024 * 1024), 256 * 1024);
        assert_eq!(choose_chunk_size(16 * 1024 * 1024), 1024 * 1024);
        assert_eq!(choose_chunk_size(64 * 1024 * 1024), 2 * 1024 * 1024);
        assert_eq!(choose_chunk_size(256 * 1024 * 1024), 4 * 1024 * 1024);
    }

    #[test]
    fn lease_cas_and_tail_race_winner_cancels_loser() {
        let sc = SidecarState::new(DownloadId::new(), Some(200), None, None, 100);
        let sched = ChunkScheduler::new(200, 100, &sc);

        let l0 = sched.acquire_lease("wifi", true).unwrap();
        let l1 = sched.acquire_lease("eth", true).unwrap();
        assert_eq!(l0.chunk_id, 0);
        assert_eq!(l1.chunk_id, 1);

        // Pending queue is now empty; idle worker tail-races chunk 0
        let race = sched.acquire_lease("eth", true).unwrap();
        assert!(race.is_tail_race);
        assert_eq!(race.chunk_id, 0);
        assert_ne!(race.generation, l0.generation);

        // Tail-race copy finishes first and wins CAS
        assert!(sched.try_complete(race.chunk_id, race.generation, "eth"));
        assert!(*l0.cancel_rx.borrow(), "losing lease must be cancelled");

        // Late completion from slow original lease is discarded
        assert!(!sched.try_complete(l0.chunk_id, l0.generation, "wifi"));
        assert_eq!(sched.stats().stale_completions_discarded, 1);

        // Complete chunk 1 -> finished
        assert!(sched.try_complete(l1.chunk_id, l1.generation, "eth"));
        assert!(sched.is_finished());
    }

    #[test]
    fn straggler_mode_races_only_chunks_left_behind() {
        let sc = SidecarState::new(DownloadId::new(), Some(300), None, None, 100);
        let sched = ChunkScheduler::new(300, 100, &sc);
        sched.race_only_stragglers(true);

        let a = sched.acquire_lease("wifi", true).unwrap();
        let b = sched.acquire_lease("eth", true).unwrap();
        let c = sched.acquire_lease("eth", true).unwrap();
        // Every chunk is taken and none has finished: no duplicate copies yet.
        assert!(sched.acquire_lease("wifi", true).is_none());

        // Chunk b finishes; chunk a is 90% done, chunk c only 10%.
        a.bytes_received.store(90, Ordering::Relaxed);
        c.bytes_received.store(10, Ordering::Relaxed);
        assert!(sched.try_complete(b.chunk_id, b.generation, "eth"));
        let race = sched.acquire_lease("wifi", true).unwrap();
        assert!(race.is_tail_race);
        assert_eq!(race.chunk_id, c.chunk_id);
        // Chunk c already has two copies, and chunk a is nearly done: nothing to race.
        assert!(sched.acquire_lease("wifi", true).is_none());
    }

    #[test]
    fn revoke_adapter_requeues_chunks_and_discards_late_results() {
        let sc = SidecarState::new(DownloadId::new(), Some(200), None, None, 100);
        let sched = ChunkScheduler::new(200, 100, &sc);

        let l0 = sched.acquire_lease("wifi", false).unwrap();
        assert_eq!(sched.revoke_adapter("wifi"), 1);
        assert!(*l0.cancel_rx.borrow(), "revoked lease must be cancelled");

        // Late result from revoked generation must fail CAS even before reassignment
        assert!(!sched.try_complete(l0.chunk_id, l0.generation, "wifi"));

        // Reassigned to another adapter with a new generation ID
        let l0_new = sched.acquire_lease("eth", false).unwrap();
        assert_eq!(l0_new.chunk_id, 0);
        assert!(l0_new.generation > l0.generation);
        assert!(sched.try_complete(l0_new.chunk_id, l0_new.generation, "eth"));
    }

    #[test]
    fn resumes_skipping_already_completed_chunks() {
        let mut sc = SidecarState::new(DownloadId::new(), Some(300), None, None, 100);
        sc.record_span(0, 99, "wifi");
        sc.record_span(200, 299, "eth");

        let sched = ChunkScheduler::new(300, 100, &sc);
        assert_eq!(sched.stats().completed_chunks, 2);
        assert_eq!(sched.stats().pending_chunks, 1);

        let only = sched.acquire_lease("wifi", false).unwrap();
        assert_eq!(only.chunk_id, 1);
        assert_eq!(only.range, ByteRange::closed(100, 199));
    }
}
