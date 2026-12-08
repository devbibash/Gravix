use crate::health::{probe_adapter_health, ProbeConfig};
use crate::platform::list_adapters;
use crate::{AdapterHealth, AdapterInfo};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
pub enum AdapterEvent {
    Added(AdapterInfo),
    Removed(String),
    Updated(AdapterInfo),
    HealthChanged {
        id: String,
        old: AdapterHealth,
        new: AdapterHealth,
        detail: String,
    },
}

/// Live OS network adapter monitor that detects adapter additions, removals,
/// IP changes, and real egress health transitions.
pub struct AdapterMonitor {
    snapshot: Arc<Mutex<HashMap<String, AdapterInfo>>>,
    events_tx: broadcast::Sender<AdapterEvent>,
    stop_tx: watch::Sender<bool>,
    handle: Option<JoinHandle<()>>,
}

impl AdapterMonitor {
    pub fn start(poll_interval: Duration, probe_cfg: ProbeConfig, include_loopback: bool) -> Self {
        let (events_tx, _) = broadcast::channel(128);
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let snapshot = Arc::new(Mutex::new(HashMap::<String, AdapterInfo>::new()));

        let snap_c = snapshot.clone();
        let tx_c = events_tx.clone();

        let handle = tokio::spawn(async move {
            let mut interval = tokio::time::interval(poll_interval);
            loop {
                tokio::select! {
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = interval.tick() => {
                        let Ok(mut fresh) = list_adapters() else { continue; };
                        if !include_loopback {
                            fresh.retain(|a| !a.is_loopback);
                        }

                        // Probe real egress concurrently across all discovered adapters
                        let mut probed = Vec::with_capacity(fresh.len());
                        for mut adapter in fresh {
                            let res = probe_adapter_health(&adapter, &probe_cfg).await;
                            adapter.health = res.health;
                            probed.push((adapter, res.detail));
                        }

                        let mut prev_map = snap_c.lock().expect("monitor mutex poisoned");
                        let mut seen = HashMap::new();

                        for (adapter, detail) in probed {
                            let id = adapter.id.clone();
                            seen.insert(id.clone(), adapter.clone());
                            match prev_map.get(&id) {
                                None => {
                                    let _ = tx_c.send(AdapterEvent::Added(adapter));
                                }
                                Some(old) => {
                                    if old.health != adapter.health {
                                        let _ = tx_c.send(AdapterEvent::HealthChanged {
                                            id: id.clone(),
                                            old: old.health,
                                            new: adapter.health,
                                            detail,
                                        });
                                    }
                                    if old.ipv4_addrs != adapter.ipv4_addrs
                                        || old.ipv6_addrs != adapter.ipv6_addrs
                                        || old.is_up != adapter.is_up
                                    {
                                        let _ = tx_c.send(AdapterEvent::Updated(adapter));
                                    }
                                }
                            }
                        }

                        for old_id in prev_map.keys() {
                            if !seen.contains_key(old_id) {
                                let _ = tx_c.send(AdapterEvent::Removed(old_id.clone()));
                            }
                        }

                        *prev_map = seen;
                    }
                }
            }
        });

        Self {
            snapshot,
            events_tx,
            stop_tx,
            handle: Some(handle),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AdapterEvent> {
        self.events_tx.subscribe()
    }

    pub fn current_adapters(&self) -> Vec<AdapterInfo> {
        self.snapshot
            .lock()
            .expect("monitor mutex poisoned")
            .values()
            .cloned()
            .collect()
    }
}

impl Drop for AdapterMonitor {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
        if let Some(h) = self.handle.take() {
            h.abort();
        }
    }
}
