// src/scan.rs
use crate::parse::{parse_file, ParseStats};
use anyhow::Result;
use rusqlite::{params, Connection};
use walkdir::WalkDir;

/// Scan ~/.claude/projects (atau path custom), parse file baru/berubah.
pub fn collect(conn: &Connection, root: &str) -> Result<()> {
    let root = shellexpand::tilde(root).into_owned();
    let mut total = ParseStats::default();
    let mut scanned = 0u32;
    let mut skipped = 0u32;

    for entry in WalkDir::new(&root).into_iter().filter_map(|e| e.ok()) {
        let path = entry.path();
        if !entry.file_type().is_file()
            || path.extension().and_then(|e| e.to_str()) != Some("jsonl")
        {
            continue;
        }
        let path_str = path.to_string_lossy().to_string();
        let mtime = entry
            .metadata()?
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs() as i64;

        // Skip kalau mtime sama dengan yang tercatat.
        let known: Option<i64> = conn
            .query_row(
                "SELECT mtime_unix FROM files WHERE path=?1",
                params![path_str],
                |r| r.get(0),
            )
            .ok();
        if known == Some(mtime) {
            skipped += 1;
            continue;
        }

        // project = nama folder di bawah projects/ (encoded path repo).
        let project = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("unknown")
            .to_string();

        let stats = parse_file(conn, &path_str, &project)?;
        total.messages += stats.messages;
        total.tool_calls += stats.tool_calls;
        total.skipped_lines += stats.skipped_lines;
        scanned += 1;

        conn.execute(
            "INSERT OR REPLACE INTO files (path, mtime_unix, parsed_at)
             VALUES (?1, ?2, ?3)",
            params![path_str, mtime, chrono::Utc::now().to_rfc3339()],
        )?;
    }

    eprintln!(
        "scan: {scanned} file diparse, {skipped} skip (unchanged) | \
         +{} messages, +{} tool calls, {} baris dilewati",
        total.messages, total.tool_calls, total.skipped_lines
    );
    if total.skipped_lines > 100 {
        eprintln!("⚠ baris dilewati banyak — format transcript mungkin bergeser, cek parse.rs");
    }
    Ok(())
}
