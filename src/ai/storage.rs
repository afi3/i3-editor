//! Retention for spilled tool output and damaged session files.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const SPILL_RETENTION_DAYS: u64 = 14;
pub const CORRUPT_RETENTION_DAYS: u64 = 30;
pub const ARCHIVE_RETENTION_DAYS: u64 = 30;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub spill_files: usize,
    pub corrupt_files: usize,
    pub archive_files: usize,
    pub bytes: u64,
}

pub fn cleanup_now() -> Result<Report, String> {
    let base =
        crate::config::config_dir().ok_or_else(|| "config directory is unavailable".to_string())?;
    cleanup_at(&base, SystemTime::now())
}

pub(crate) fn cleanup_at(base: &Path, now: SystemTime) -> Result<Report, String> {
    let mut report = Report::default();
    let spill_cutoff = now
        .checked_sub(Duration::from_secs(SPILL_RETENTION_DAYS * 86_400))
        .unwrap_or(UNIX_EPOCH);
    let corrupt_cutoff = now
        .checked_sub(Duration::from_secs(CORRUPT_RETENTION_DAYS * 86_400))
        .unwrap_or(UNIX_EPOCH);

    let archive_cutoff = now
        .checked_sub(Duration::from_secs(ARCHIVE_RETENTION_DAYS * 86_400))
        .unwrap_or(UNIX_EPOCH);
    cleanup_output(&base.join("ai_output"), spill_cutoff, &mut report)?;
    for root in [base.join("ai"), base.to_path_buf()] {
        cleanup_suffix(
            &root,
            ".jsonl.corrupt",
            corrupt_cutoff,
            &mut report.corrupt_files,
            &mut report.bytes,
        )?;
        cleanup_suffix(
            &root,
            ".jsonl.archive",
            archive_cutoff,
            &mut report.archive_files,
            &mut report.bytes,
        )?;
    }
    Ok(report)
}

fn cleanup_output(dir: &Path, cutoff: SystemTime, report: &mut Report) -> Result<(), String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "log") {
            continue;
        }
        if old(&path, cutoff) && fs::remove_file(&path).is_ok() {
            report.spill_files += 1;
            report.bytes = report
                .bytes
                .saturating_add(fs::metadata(&path).map(|m| m.len()).unwrap_or(0));
        }
    }
    Ok(())
}

fn cleanup_suffix(
    dir: &Path,
    suffix: &str,
    cutoff: SystemTime,
    count: &mut usize,
    bytes: &mut u64,
) -> Result<(), String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            cleanup_suffix(&path, suffix, cutoff, count, bytes)?;
            if fs::read_dir(&path)
                .map(|mut entries| entries.next().is_none())
                .unwrap_or(false)
            {
                let _ = fs::remove_dir(&path);
            }
            continue;
        }
        if !path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with(suffix))
        {
            continue;
        }
        if old(&path, cutoff) && fs::remove_file(&path).is_ok() {
            *count += 1;
            *bytes = bytes.saturating_add(fs::metadata(&path).map(|m| m.len()).unwrap_or(0));
        }
    }
    Ok(())
}

fn old(path: &Path, cutoff: SystemTime) -> bool {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .map(|modified| modified < cutoff)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::FileTimes;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("i3-storage-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        dir
    }

    fn age(path: &Path, seconds: u64) {
        let file = fs::OpenOptions::new().write(true).open(path).expect("open");
        let times = FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(seconds));
        file.set_times(times).expect("times");
    }

    #[test]
    fn old_spills_and_corrupt_sessions_are_removed() {
        let base = temp_dir("cleanup");
        let output = base.join("ai_output");
        let bucket = base.join("ai").join("work");
        fs::create_dir_all(&output).expect("output");
        fs::create_dir_all(&bucket).expect("bucket");
        let old_log = output.join("old.log");
        let new_log = output.join("new.log");
        let old_corrupt = bucket.join("dead.jsonl.corrupt");
        let old_archive = bucket.join("old.jsonl.archive");
        let live = bucket.join("session.jsonl");
        fs::write(&old_log, "old").expect("old log");
        fs::write(&new_log, "new").expect("new log");
        fs::write(&old_corrupt, "bad").expect("corrupt");
        fs::write(&old_archive, "archive").expect("archive");
        fs::write(&live, "{}").expect("session");
        age(&old_log, 20 * 86_400);
        age(&old_corrupt, 40 * 86_400);
        age(&old_archive, 40 * 86_400);

        let report = cleanup_at(&base, SystemTime::now()).expect("cleanup");
        assert_eq!(report.spill_files, 1);
        assert_eq!(report.corrupt_files, 1);
        assert_eq!(report.archive_files, 1);
        assert!(!old_log.exists());
        assert!(new_log.exists());
        assert!(!old_corrupt.exists());
        assert!(!old_archive.exists());
        assert!(live.exists());
        fs::remove_dir_all(base).ok();
    }

    #[test]
    fn empty_buckets_are_removed_but_nonempty_ones_stay() {
        let base = temp_dir("buckets");
        let empty = base.join("ai").join("empty");
        let full = base.join("ai").join("full");
        fs::create_dir_all(&empty).expect("empty");
        fs::create_dir_all(&full).expect("full");
        fs::write(full.join("session.jsonl"), "{}").expect("session");

        cleanup_at(&base, SystemTime::now()).expect("cleanup");
        assert!(!empty.exists());
        assert!(full.exists());
        fs::remove_dir_all(base).ok();
    }
}
