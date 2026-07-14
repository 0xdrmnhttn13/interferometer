// src/parse.rs
use anyhow::Result;
use rusqlite::{params, Connection};
use serde_json::Value;

#[derive(Debug, Default)]
pub struct ParseStats {
    pub messages: u64,
    pub tool_calls: u64,
    pub skipped_lines: u64,
}

/// Parse satu file transcript, masukin ke DB. Idempotent — file yang sama
/// diparse 10x hasilnya sama (uuid PK yang jaga).
pub fn parse_file(conn: &Connection, path: &str, project: &str) -> Result<ParseStats> {
    let content = std::fs::read_to_string(path)?;
    let mut stats = ParseStats::default();

    for line in content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            stats.skipped_lines += 1;
            continue;
        };

        // Cuma peduli baris assistant — di situ usage & tool_use hidup.
        if v.get("type").and_then(|t| t.as_str()) != Some("assistant") {
            continue;
        }
        let Some(uuid) = v.get("uuid").and_then(|u| u.as_str()) else {
            stats.skipped_lines += 1;
            continue;
        };
        let session = v
            .get("sessionId")
            .and_then(|s| s.as_str())
            .unwrap_or("unknown");
        let ts = v.get("timestamp").and_then(|t| t.as_str()).unwrap_or("");
        let day = ts.get(..10).unwrap_or("unknown");
        let msg = v.get("message");
        let model = msg.and_then(|m| m.get("model")).and_then(|x| x.as_str());

        // usage block — nama field sesuai format nyata:
        // input_tokens, output_tokens, cache_read_input_tokens,
        // cache_creation_input_tokens.
        let usage = msg.and_then(|m| m.get("usage"));
        let tok = |key: &str| -> i64 {
            usage
                .and_then(|u| u.get(key))
                .and_then(|x| x.as_i64())
                .unwrap_or(0)
        };

        let inserted = conn.execute(
            "INSERT OR IGNORE INTO messages
             (uuid, session_id, project, ts, day, model,
              input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                uuid,
                session,
                project,
                ts,
                day,
                model,
                tok("input_tokens"),
                tok("output_tokens"),
                tok("cache_read_input_tokens"),
                tok("cache_creation_input_tokens")
            ],
        )?;
        if inserted == 0 {
            continue;
        }
        stats.messages += 1;

        // tool_use blocks di message.content (array of blocks).
        if let Some(blocks) = msg
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_array())
        {
            for b in blocks {
                if b.get("type").and_then(|t| t.as_str()) != Some("tool_use") {
                    continue;
                }
                let Some(name) = b.get("name").and_then(|n| n.as_str()) else {
                    continue;
                };

                // Konvensi: mcp__<server>__<tool>. Split sekali, ambil server.
                let (is_mcp, server) = match name.strip_prefix("mcp__") {
                    Some(rest) => (true, rest.split("__").next().map(String::from)),
                    None => (false, None),
                };
                conn.execute(
                    "INSERT INTO tool_calls
                     (message_uuid, session_id, day, tool_name, is_mcp, mcp_server)
                     VALUES (?1,?2,?3,?4,?5,?6)",
                    params![uuid, session, day, name, is_mcp as i64, server],
                )?;
                stats.tool_calls += 1;
            }
        }
    }
    Ok(stats)
}
