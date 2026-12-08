use crate::error::{StorageError, StorageResult};
use crate::model::{
    AllowancePeriod, DataAllowanceRecord, DownloadId, DownloadRecord, DownloadStatus,
    NetworkContributionRecord, QueueRuleRecord,
};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
}

impl Database {
    pub fn open(path: impl AsRef<Path>) -> StorageResult<Self> {
        if let Some(parent) = path.as_ref().parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        db.migrate()?;
        Ok(db)
    }

    pub fn open_in_memory() -> StorageResult<Self> {
        let conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&self) -> StorageResult<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS downloads (
                id TEXT PRIMARY KEY,
                url TEXT NOT NULL,
                final_url TEXT,
                save_dir TEXT NOT NULL,
                filename TEXT NOT NULL,
                total_size INTEGER,
                downloaded_bytes INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL,
                etag TEXT,
                last_modified TEXT,
                accepts_ranges INTEGER NOT NULL DEFAULT 0,
                expected_sha256 TEXT,
                error_message TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS download_network_stats (
                download_id TEXT NOT NULL,
                adapter_id TEXT NOT NULL,
                bytes_downloaded INTEGER NOT NULL DEFAULT 0,
                avg_speed_bps INTEGER NOT NULL DEFAULT 0,
                error_count INTEGER NOT NULL DEFAULT 0,
                status_note TEXT,
                PRIMARY KEY (download_id, adapter_id),
                FOREIGN KEY (download_id) REFERENCES downloads(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS data_allowances (
                adapter_id TEXT PRIMARY KEY,
                period TEXT NOT NULL,
                limit_bytes INTEGER NOT NULL,
                used_bytes INTEGER NOT NULL DEFAULT 0,
                period_start_utc TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS queues (
                name TEXT PRIMARY KEY,
                max_concurrent INTEGER NOT NULL DEFAULT 2,
                enabled INTEGER NOT NULL DEFAULT 1,
                days_mask INTEGER NOT NULL DEFAULT 127,
                start_minute INTEGER NOT NULL DEFAULT 0,
                end_minute INTEGER NOT NULL DEFAULT 1440,
                shutdown_when_done INTEGER NOT NULL DEFAULT 0
            );
            "#,
        )?;
        Ok(())
    }

    pub fn insert_download(&self, rec: &DownloadRecord) -> StorageResult<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            r#"
            INSERT INTO downloads (
                id, url, final_url, save_dir, filename, total_size, downloaded_bytes,
                status, etag, last_modified, accepts_ranges, expected_sha256,
                error_message, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
            "#,
            params![
                rec.id.to_string(),
                rec.url,
                rec.final_url,
                rec.save_dir.to_string_lossy().as_ref(),
                rec.filename,
                rec.total_size.map(|v| v as i64),
                rec.downloaded_bytes as i64,
                rec.status.as_str(),
                rec.etag,
                rec.last_modified,
                if rec.accepts_ranges { 1i64 } else { 0i64 },
                rec.expected_sha256,
                rec.error_message,
                rec.created_at.to_rfc3339(),
                rec.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn update_download(&self, rec: &DownloadRecord) -> StorageResult<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let changed = conn.execute(
            r#"
            UPDATE downloads SET
                url = ?2,
                final_url = ?3,
                save_dir = ?4,
                filename = ?5,
                total_size = ?6,
                downloaded_bytes = ?7,
                status = ?8,
                etag = ?9,
                last_modified = ?10,
                accepts_ranges = ?11,
                expected_sha256 = ?12,
                error_message = ?13,
                updated_at = ?14
            WHERE id = ?1
            "#,
            params![
                rec.id.to_string(),
                rec.url,
                rec.final_url,
                rec.save_dir.to_string_lossy().as_ref(),
                rec.filename,
                rec.total_size.map(|v| v as i64),
                rec.downloaded_bytes as i64,
                rec.status.as_str(),
                rec.etag,
                rec.last_modified,
                if rec.accepts_ranges { 1i64 } else { 0i64 },
                rec.expected_sha256,
                rec.error_message,
                rec.updated_at.to_rfc3339(),
            ],
        )?;
        if changed == 0 {
            return Err(StorageError::NotFound(rec.id.to_string()));
        }
        Ok(())
    }

    pub fn get_download(&self, id: DownloadId) -> StorageResult<Option<DownloadRecord>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let mut stmt = conn.prepare(
            r#"
            SELECT id, url, final_url, save_dir, filename, total_size, downloaded_bytes,
                   status, etag, last_modified, accepts_ranges, expected_sha256,
                   error_message, created_at, updated_at
            FROM downloads WHERE id = ?1
            "#,
        )?;
        let row = stmt
            .query_row(params![id.to_string()], row_to_record)
            .optional()?;
        Ok(row)
    }

    pub fn list_downloads(&self) -> StorageResult<Vec<DownloadRecord>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let mut stmt = conn.prepare(
            r#"
            SELECT id, url, final_url, save_dir, filename, total_size, downloaded_bytes,
                   status, etag, last_modified, accepts_ranges, expected_sha256,
                   error_message, created_at, updated_at
            FROM downloads ORDER BY created_at DESC
            "#,
        )?;
        let rows = stmt
            .query_map([], row_to_record)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn delete_download(&self, id: DownloadId) -> StorageResult<bool> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let changed = conn.execute(
            "DELETE FROM downloads WHERE id = ?1",
            params![id.to_string()],
        )?;
        Ok(changed > 0)
    }

    pub fn upsert_network_contribution(
        &self,
        rec: &NetworkContributionRecord,
    ) -> StorageResult<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            r#"
            INSERT INTO download_network_stats (
                download_id, adapter_id, bytes_downloaded, avg_speed_bps, error_count, status_note
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(download_id, adapter_id) DO UPDATE SET
                bytes_downloaded = excluded.bytes_downloaded,
                avg_speed_bps = excluded.avg_speed_bps,
                error_count = excluded.error_count,
                status_note = excluded.status_note
            "#,
            params![
                rec.download_id.to_string(),
                rec.adapter_id,
                rec.bytes_downloaded as i64,
                rec.avg_speed_bps as i64,
                rec.error_count as i64,
                rec.status_note,
            ],
        )?;
        Ok(())
    }

    pub fn list_network_contributions(
        &self,
        download_id: DownloadId,
    ) -> StorageResult<Vec<NetworkContributionRecord>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let mut stmt = conn.prepare(
            r#"
            SELECT download_id, adapter_id, bytes_downloaded, avg_speed_bps, error_count, status_note
            FROM download_network_stats
            WHERE download_id = ?1
            ORDER BY bytes_downloaded DESC
            "#,
        )?;
        let rows = stmt
            .query_map(params![download_id.to_string()], |row| {
                let id_str: String = row.get(0)?;
                Ok(NetworkContributionRecord {
                    download_id: id_str.parse().unwrap_or_default(),
                    adapter_id: row.get(1)?,
                    bytes_downloaded: row.get::<_, i64>(2)?.max(0) as u64,
                    avg_speed_bps: row.get::<_, i64>(3)?.max(0) as u64,
                    error_count: row.get::<_, i64>(4)?.max(0) as u64,
                    status_note: row.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn upsert_allowance(&self, rec: &DataAllowanceRecord) -> StorageResult<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            r#"
            INSERT INTO data_allowances (adapter_id, period, limit_bytes, used_bytes, period_start_utc)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(adapter_id) DO UPDATE SET
                period = excluded.period,
                limit_bytes = excluded.limit_bytes,
                used_bytes = excluded.used_bytes,
                period_start_utc = excluded.period_start_utc
            "#,
            params![
                rec.adapter_id,
                rec.period.as_str(),
                rec.limit_bytes as i64,
                rec.used_bytes as i64,
                rec.period_start_utc.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_allowances(&self) -> StorageResult<Vec<DataAllowanceRecord>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT adapter_id, period, limit_bytes, used_bytes, period_start_utc FROM data_allowances",
        )?;
        let rows = stmt
            .query_map([], |row| {
                let period_str: String = row.get(1)?;
                let start_str: String = row.get(4)?;
                Ok(DataAllowanceRecord {
                    adapter_id: row.get(0)?,
                    period: AllowancePeriod::parse(&period_str),
                    limit_bytes: row.get::<_, i64>(2)?.max(0) as u64,
                    used_bytes: row.get::<_, i64>(3)?.max(0) as u64,
                    period_start_utc: DateTime::parse_from_rfc3339(&start_str)
                        .map(|dt| dt.with_timezone(&Utc))
                        .unwrap_or_else(|_| Utc::now()),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn upsert_queue_rule(&self, rule: &QueueRuleRecord) -> StorageResult<()> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        conn.execute(
            r#"
            INSERT INTO queues (name, max_concurrent, enabled, days_mask, start_minute, end_minute, shutdown_when_done)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(name) DO UPDATE SET
                max_concurrent = excluded.max_concurrent,
                enabled = excluded.enabled,
                days_mask = excluded.days_mask,
                start_minute = excluded.start_minute,
                end_minute = excluded.end_minute,
                shutdown_when_done = excluded.shutdown_when_done
            "#,
            params![
                rule.name,
                rule.max_concurrent as i64,
                if rule.enabled { 1i64 } else { 0i64 },
                rule.days_mask as i64,
                rule.start_minute as i64,
                rule.end_minute as i64,
                if rule.shutdown_when_done { 1i64 } else { 0i64 },
            ],
        )?;
        Ok(())
    }

    pub fn list_queue_rules(&self) -> StorageResult<Vec<QueueRuleRecord>> {
        let conn = self.conn.lock().expect("db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT name, max_concurrent, enabled, days_mask, start_minute, end_minute, shutdown_when_done FROM queues ORDER BY name",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(QueueRuleRecord {
                    name: row.get(0)?,
                    max_concurrent: row.get::<_, i64>(1)?.max(1) as usize,
                    enabled: row.get::<_, i64>(2)? != 0,
                    days_mask: (row.get::<_, i64>(3)? & 0xFF) as u8,
                    start_minute: row.get::<_, i64>(4)?.clamp(0, 1440) as u16,
                    end_minute: row.get::<_, i64>(5)?.clamp(0, 1440) as u16,
                    shutdown_when_done: row.get::<_, i64>(6)? != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<DownloadRecord> {
    let id_str: String = row.get(0)?;
    let save_dir_str: String = row.get(3)?;
    let total_size: Option<i64> = row.get(5)?;
    let downloaded_bytes: i64 = row.get(6)?;
    let status_str: String = row.get(7)?;
    let accepts_ranges: i64 = row.get(10)?;
    let created_str: String = row.get(13)?;
    let updated_str: String = row.get(14)?;

    Ok(DownloadRecord {
        id: id_str.parse().unwrap_or_default(),
        url: row.get(1)?,
        final_url: row.get(2)?,
        save_dir: PathBuf::from(save_dir_str),
        filename: row.get(4)?,
        total_size: total_size.map(|v| v.max(0) as u64),
        downloaded_bytes: downloaded_bytes.max(0) as u64,
        status: DownloadStatus::parse(&status_str),
        etag: row.get(8)?,
        last_modified: row.get(9)?,
        accepts_ranges: accepts_ranges != 0,
        expected_sha256: row.get(11)?,
        error_message: row.get(12)?,
        created_at: DateTime::parse_from_rfc3339(&created_str)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
        updated_at: DateTime::parse_from_rfc3339(&updated_str)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crud_roundtrip_and_network_stats() {
        let db = Database::open_in_memory().unwrap();
        let now = Utc::now();
        let mut rec = DownloadRecord {
            id: DownloadId::new(),
            url: "https://example.invalid/file.bin".into(),
            final_url: None,
            save_dir: PathBuf::from("/tmp"),
            filename: "file.bin".into(),
            total_size: Some(1024),
            downloaded_bytes: 0,
            status: DownloadStatus::Queued,
            etag: Some("\"v1\"".into()),
            last_modified: None,
            accepts_ranges: true,
            expected_sha256: None,
            error_message: None,
            created_at: now,
            updated_at: now,
        };
        db.insert_download(&rec).unwrap();

        let fetched = db.get_download(rec.id).unwrap().unwrap();
        assert_eq!(fetched.filename, "file.bin");
        assert_eq!(fetched.total_size, Some(1024));
        assert!(fetched.accepts_ranges);

        rec.downloaded_bytes = 512;
        rec.status = DownloadStatus::Paused;
        db.update_download(&rec).unwrap();
        assert_eq!(
            db.get_download(rec.id).unwrap().unwrap().downloaded_bytes,
            512
        );

        db.upsert_network_contribution(&NetworkContributionRecord {
            download_id: rec.id,
            adapter_id: "default".into(),
            bytes_downloaded: 512,
            avg_speed_bps: 100_000,
            error_count: 1,
            status_note: None,
        })
        .unwrap();
        let stats = db.list_network_contributions(rec.id).unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].bytes_downloaded, 512);

        assert!(db.delete_download(rec.id).unwrap());
        assert!(db.get_download(rec.id).unwrap().is_none());
    }
}
