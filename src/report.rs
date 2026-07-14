// src/report.rs
use anyhow::Result;
use rusqlite::Connection;

/// Harga per MTok (juta token), USD. ⚠ HARDCODE = pasti basi — cek
/// halaman pricing dan update konstanta ini.
fn price_per_mtok(model: &str) -> (f64, f64, f64, f64) {
    let m = model.to_lowercase();
    if m.contains("opus") {
        (5.0, 25.0, 0.50, 6.25)
    } else if m.contains("haiku") {
        (1.0, 5.0, 0.10, 1.25)
    } else {
        (3.0, 15.0, 0.30, 3.75)
    }
}

/// `interferometer report [days]` — ringkasan harian.
pub fn daily(conn: &Connection, days: u32) -> Result<()> {
    println!("| day | msgs | input | output | cache_read | cache_hit | est.cost |");
    println!("|-----|------|-------|--------|------------|-----------|----------|");
    let mut stmt = conn.prepare(&format!(
        r#"
        SELECT day, model, COUNT(*),
               SUM(input_tokens), SUM(output_tokens),
               SUM(cache_read_tokens), SUM(cache_creation_tokens)
        FROM messages
        WHERE day >= date('now', '-{days} days')
        GROUP BY day, model ORDER BY day DESC
    "#
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, i64>(6)?,
        ))
    })?;
    for row in rows {
        let (day, model, n, inp, out, cr, cc) = row?;
        let model = model.unwrap_or_default();
        let (pi, po, pr, pc) = price_per_mtok(&model);
        let cost = (inp as f64 * pi + out as f64 * po + cr as f64 * pr + cc as f64 * pc)
            / 1_000_000.0;
        let hit = cr as f64 / (cr + cc + inp).max(1) as f64 * 100.0;
        println!("| {day} | {n} | {inp} | {out} | {cr} | {hit:.0}% | ${cost:.2} |");
    }
    Ok(())
}

/// `interferometer tools` — tool apa yang beneran kepakai.
pub fn tools(conn: &Connection, days: u32) -> Result<()> {
    println!("| tool | calls | sessions |");
    println!("|------|-------|----------|");
    let mut stmt = conn.prepare(&format!(
        r#"
        SELECT CASE WHEN is_mcp = 1 THEN '⚡ ' || tool_name ELSE tool_name END,
               COUNT(*), COUNT(DISTINCT session_id)
        FROM tool_calls
        WHERE day >= date('now', '-{days} days')
        GROUP BY tool_name ORDER BY COUNT(*) DESC LIMIT 30
    "#
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })?;
    for row in rows {
        let (name, calls, sessions) = row?;
        println!("| {name} | {calls} | {sessions} |");
    }
    Ok(())
}

/// `interferometer sessions` — sesi ber-MCP vs tanpa MCP.
pub fn sessions(conn: &Connection, days: u32) -> Result<()> {
    println!("| group | sessions | avg tok/sesi | avg output | avg tool calls |");
    println!("|-------|----------|--------------|------------|----------------|");
    let mut stmt = conn.prepare(&format!(
        r#"
        WITH per_session AS (
            SELECT m.session_id,
                   SUM(m.input_tokens + m.output_tokens) AS tok,
                   SUM(m.output_tokens) AS out_tok,
                   (SELECT COUNT(*) FROM tool_calls t
                    WHERE t.session_id = m.session_id) AS n_tools,
                   EXISTS(SELECT 1 FROM tool_calls t
                          WHERE t.session_id = m.session_id
                            AND t.is_mcp = 1) AS has_mcp
            FROM messages m
            WHERE m.day >= date('now', '-{days} days')
            GROUP BY m.session_id
        )
        SELECT CASE has_mcp WHEN 1 THEN 'MCP' ELSE 'non-MCP' END,
               COUNT(*), AVG(tok), AVG(out_tok), AVG(n_tools)
        FROM per_session GROUP BY has_mcp
    "#
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, f64>(2)?,
            r.get::<_, f64>(3)?,
            r.get::<_, f64>(4)?,
        ))
    })?;
    for row in rows {
        let (g, n, tok, out, tc) = row?;
        println!("| {g} | {n} | {tok:.0} | {out:.0} | {tc:.1} |");
    }
    println!("\n> ⚠ Observational: sesi MCP dan non-MCP bisa beda jenis task.");
    println!("> Sah buat 'berkorelasi dengan'; klaim kausal butuh bench (v0.2).");
    Ok(())
}

/// `interferometer projects` — token per project.
pub fn projects(conn: &Connection, days: u32) -> Result<()> {
    println!("| project | sessions | total tok | est.cost |");
    println!("|---------|----------|-----------|----------|");
    let mut stmt = conn.prepare(&format!(
        r#"
        SELECT project, COUNT(DISTINCT session_id),
               SUM(input_tokens + output_tokens),
               SUM(input_tokens) * 3.0 / 1e6 + SUM(output_tokens) * 15.0 / 1e6
               + SUM(cache_read_tokens) * 0.3 / 1e6
               + SUM(cache_creation_tokens) * 3.75 / 1e6
        FROM messages
        WHERE day >= date('now', '-{days} days')
        GROUP BY project ORDER BY 3 DESC
    "#
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, f64>(3)?,
        ))
    })?;
    for row in rows {
        let (p, s, t, c) = row?;
        // Nama folder itu path ter-encode; potong biar kebaca.
        let short: String = p
            .chars()
            .rev()
            .take(40)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        println!("| …{short} | {s} | {t} | ${c:.2} |");
    }
    Ok(())
}
