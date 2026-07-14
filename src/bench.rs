// src/bench.rs — v0.2 controlled A/B: MCP vs no-MCP.
//
// Filosofi: data observational (§0/§1.3) nggak bisa jawab kausal karena
// selection effect (lo pake MCP justru di task berat). Bench mode bunuh
// confounder itu: task yang sama dijalankan 2x dengan context identik,
// satu-satunya variabel = boleh-tidaknya MCP tool dipanggil.
//
// Treatment mechanism: kedua arm dapat --mcp-config yang sama (context
// sistem identik). arm 'nomcp' tambah --disallowed-tools mcp__*. Maka
// beda token antar arm = efek manggil MCP, murni.
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::Value;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Definisi task. Disk: JSON array. cwd = repo nyata biar tools punya bahan.
#[derive(Debug, Clone, Deserialize)]
pub struct Task {
    pub id: String,
    pub prompt: String,
    pub cwd: String,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arm {
    Mcp,
    NoMcp,
}
impl Arm {
    fn as_str(&self) -> &'static str {
        match self {
            Arm::Mcp => "mcp",
            Arm::NoMcp => "nomcp",
        }
    }
}

/// Hasil satu run, diakumulasi dari stream-json stdout.
struct RunResult {
    status: &'static str, // done | failed | timeout
    exit_code: Option<i32>,
    input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    cache_creation_tokens: i64,
    cost_usd: f64,
    num_turns: i64,
    n_tool_calls: i64,
    n_mcp_calls: i64,
    session_id: Option<String>,
    result_text: String,
    error: Option<String>,
}

// ---------------------------------------------------------------------------
// tasks loader
// ---------------------------------------------------------------------------
pub fn load_tasks(path: &str) -> Result<Vec<Task>> {
    let raw = std::fs::read_to_string(path).with_context(|| format!("baca {path}"))?;
    let tasks: Vec<Task> =
        serde_json::from_str(&raw).with_context(|| format!("parse {path} sebagai JSON"))?;
    if tasks.is_empty() {
        bail!("{path} kosong — tidak ada task");
    }
    Ok(tasks)
}

// ---------------------------------------------------------------------------
// plan — GRATIS, nol token. Nge-print berapa run + estimasi biaya kasar.
// ---------------------------------------------------------------------------
pub fn plan(conn: &Connection, tasks: &[Task], model: &str, reps: u32) -> Result<()> {
    let n_tasks = tasks.len();
    let total = (n_tasks as u64) * 2 * (reps as u64);
    println!("# bench plan");
    println!("- tasks        : {n_tasks}");
    println!("- arms         : 2 (mcp, nomcp)");
    println!("- repetitions  : {reps}");
    println!("- model        : {model}");
    println!("- total runs   : {total}  (= tasks × 2 × reps)");
    println!();
    println!("task | reps | cwd");
    println!("-----|------|----");
    for t in tasks {
        let short = t.cwd.rsplit('/').next().unwrap_or(&t.cwd);
        let note = t.notes.as_deref().unwrap_or("");
        println!("{} | {}×2 | …{short} | {note}", t.id, reps);
    }
    println!();
    println!("⚠ `bench run` = {total}x `claude -p` beneran → makan quota/biaya Anthropic lo.");
    println!("  Pakai --yes buat skip konfirmasi. --timeout (detik) per run, default 180.");

    // Cek apakah ada job lama yang bentrok (task,arm,rep) — UNIQUE constraint.
    let done: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM bench_jobs WHERE model=?1 AND rep<=?2",
            params![model, reps as i64],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if done > 0 {
        println!("ℹ {done} job model={model} udah ada di DB (akan di-skip berkat UNIQUE).");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// run — eksekusi beneran. Insert satu row PER run SEBELUM spawn, update setelah.
// ---------------------------------------------------------------------------
pub fn run(
    conn: &Connection,
    tasks: &[Task],
    model: &str,
    reps: u32,
    mcp_config: Option<&str>,
    block: &str,
    timeout: u64,
    yes: bool,
) -> Result<()> {
    let total = (tasks.len() as u64) * 2 * (reps as u64);
    println!("# bench run — {total} run ({})", tasks.len());
    if !yes {
        print!("lanjut? ketik y > ");
        use std::io::Write;
        std::io::stdout().flush().ok();
        let mut s = String::new();
        std::io::stdin().read_line(&mut s)?;
        if !s.trim().eq_ignore_ascii_case("y") {
            println!("batal.");
            return Ok(());
        }
    }

    let mut i = 0u64;
    for rep in 1..=reps {
        for task in tasks {
            for arm in [Arm::NoMcp, Arm::Mcp] {
                i += 1;
                eprintln!(
                    "\n[{i}/{total}] task={} arm={} rep={}",
                    task.id,
                    arm.as_str(),
                    rep
                );
                run_one(conn, task, arm, rep, model, mcp_config, block, timeout)?;
            }
        }
    }
    eprintln!("\nselesai. `interferometer bench report` buat hasilnya.");
    Ok(())
}

fn run_one(
    conn: &Connection,
    task: &Task,
    arm: Arm,
    rep: u32,
    model: &str,
    mcp_config: Option<&str>,
    block: &str,
    timeout: u64,
) -> Result<()> {
    let started = chrono::Utc::now();
    let started_ts = started.to_rfc3339();

    // Idempotent: kalau (task,arm,rep) udah ada & done, skip (re-run bench aman).
    let exists: Option<String> = conn
        .query_row(
            "SELECT status FROM bench_jobs WHERE task_id=?1 AND arm=?2 AND rep=?3",
            params![task.id, arm.as_str(), rep as i64],
            |r| r.get(0),
        )
        .ok();
    if matches!(exists.as_deref(), Some("done")) {
        eprintln!("  skip (sudah done)");
        return Ok(());
    }

    let mut cmd = Command::new("claude");
    cmd.arg("-p")
        .arg(&task.prompt)
        .arg("--model")
        .arg(model)
        .arg("--output-format")
        .arg("stream-json")
        .arg("--permission-mode")
        .arg("bypassPermissions")
        .arg("--verbose")
        .arg("--add-dir")
        .arg(&task.cwd)
        .current_dir(&task.cwd);
    if let Some(cfg) = mcp_config {
        cmd.arg("--mcp-config").arg(cfg);
    }
    // VARIABEL TREATMENT: arm 'nomcp' blokir semua MCP tool. arm 'mcp' bebas.
    // Kedua arm dapat mcp-config yang sama → context sistem identik.
    let block_pattern: Option<String> = match arm {
        Arm::NoMcp => {
            cmd.arg("--disallowed-tools").arg(block);
            Some(block.to_string())
        }
        Arm::Mcp => None,
    };

    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| "spawn `claude` — pastikan terinstall & login")?;

    // Drain stdout di thread biar nggak deadlock kalau output besar.
    let mut stdout = child.stdout.take().expect("stdout piped");
    let out_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = stdout.read_to_string(&mut buf);
        buf
    });

    // Wall-clock timeout — pengganti --max-turns yang nggak ada di CLI ini.
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let mut timed_out = false;
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break Some(s);
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            timed_out = true;
            break None;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let _ = child.wait();
    let raw = out_handle.join().unwrap_or_default();
    let exit_code = status.as_ref().map(|s| s.code()).unwrap_or(None);

    let res = parse_stream(&raw, timed_out, exit_code);
    let finished = chrono::Utc::now();
    let duration_ms = (finished - started).num_milliseconds();

    eprintln!(
        "  → {} | tok(in/out/cr/cc)={}/{}/{}/{} | tools={} (mcp={}) | turns={} | {:.1}s | ${:.4}",
        res.status,
        res.input_tokens,
        res.output_tokens,
        res.cache_read_tokens,
        res.cache_creation_tokens,
        res.n_tool_calls,
        res.n_mcp_calls,
        res.num_turns,
        duration_ms as f64 / 1000.0,
        res.cost_usd
    );

    conn.execute(
        "INSERT OR REPLACE INTO bench_jobs
         (task_id, arm, rep, model, prompt, cwd, block_pattern, status,
          started_at, finished_at, duration_ms, num_turns,
          input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
          cost_usd, n_tool_calls, n_mcp_calls, session_id, exit_code, error, result_text)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)",
        params![
            task.id,
            arm.as_str(),
            rep as i64,
            model,
            task.prompt,
            task.cwd,
            block_pattern,
            res.status,
            started_ts,
            finished.to_rfc3339(),
            duration_ms,
            res.num_turns,
            res.input_tokens,
            res.output_tokens,
            res.cache_read_tokens,
            res.cache_creation_tokens,
            res.cost_usd,
            res.n_tool_calls,
            res.n_mcp_calls,
            res.session_id,
            res.exit_code,
            res.error,
            res.result_text,
        ],
    )?;
    Ok(())
}

/// Parse stream-json stdout. Toleran (sama kayak parse.rs): baris aneh → skip.
/// Dua event yang kita pedulikan: `assistant` (tool_use blocks) & `result`
/// (usage + cost + num_turns + session_id). Akumulasi sambil baca biar data
/// parsial tetap dapet walau timeout di tengah.
fn parse_stream(stdout: &str, timed_out: bool, exit_code: Option<i32>) -> RunResult {
    let mut r = RunResult {
        status: "done",
        exit_code,
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_creation_tokens: 0,
        cost_usd: 0.0,
        num_turns: 0,
        n_tool_calls: 0,
        n_mcp_calls: 0,
        session_id: None,
        result_text: String::new(),
        error: None,
    };

    for line in stdout.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v.get("type").and_then(|t| t.as_str()) {
            Some("assistant") => {
                if let Some(blocks) = v.pointer("/message/content").and_then(|c| c.as_array()) {
                    for b in blocks {
                        if b.get("type").and_then(|t| t.as_str()) != Some("tool_use") {
                            continue;
                        }
                        r.n_tool_calls += 1;
                        if b.get("name")
                            .and_then(|n| n.as_str())
                            .map(|n| n.starts_with("mcp__"))
                            .unwrap_or(false)
                        {
                            r.n_mcp_calls += 1;
                        }
                    }
                }
            }
            Some("result") => {
                let usage = v.get("usage");
                let take = |k: &str| -> i64 {
                    usage
                        .and_then(|u| u.get(k))
                        .and_then(|x| x.as_i64())
                        .unwrap_or(0)
                };
                r.input_tokens = take("input_tokens");
                r.output_tokens = take("output_tokens");
                r.cache_read_tokens = take("cache_read_input_tokens");
                r.cache_creation_tokens = take("cache_creation_input_tokens");
                r.cost_usd = v
                    .get("total_cost_usd")
                    .and_then(|x| x.as_f64())
                    .unwrap_or(0.0);
                r.num_turns = v.get("num_turns").and_then(|x| x.as_i64()).unwrap_or(0);
                r.session_id = v
                    .get("session_id")
                    .and_then(|x| x.as_str())
                    .map(String::from);
                if let Some(txt) = v.get("result").and_then(|x| x.as_str()) {
                    r.result_text = txt.chars().take(500).collect();
                }
                if v.get("is_error").and_then(|x| x.as_bool()).unwrap_or(false) {
                    r.error = Some("result.is_error=true".into());
                }
            }
            _ => {}
        }
    }

    if timed_out {
        r.status = "timeout";
        r.error = Some(format!("wall-clock timeout (exit={:?})", r.exit_code));
    } else if r.error.is_some() {
        r.status = "failed";
    } else if !matches!(r.exit_code, Some(0)) {
        r.status = "failed";
        r.error = Some(format!("exit={:?}", r.exit_code));
    }
    r
}

// ---------------------------------------------------------------------------
// report — perbandingan A/B. Hanya status='done' yang masuk perhitungan
// (failed/timeout dilaporkan terpisah biar N-nya jujur).
// ---------------------------------------------------------------------------
pub fn report(conn: &Connection) -> Result<()> {
    let total: i64 = conn.query_row("SELECT COUNT(*) FROM bench_jobs", [], |r| r.get(0))?;
    if total == 0 {
        println!("(belum ada bench job. jalanin `interferometer bench run` dulu.)");
        return Ok(());
    }

    println!("# bench report — A/B (MCP vs no-MCP), status=done only");
    println!();
    println!("| task | arm | n | avg tok | avg in | avg out | avg cache_read | cache_hit | avg tools | avg mcp | avg turns | avg cost |");
    println!("|------|-----|---|---------|--------|---------|----------------|-----------|-----------|---------|-----------|----------|");

    let mut stmt = conn.prepare(
        r#"
        SELECT task_id, arm, COUNT(*) n,
               AVG(input_tokens+output_tokens) avg_tok,
               AVG(input_tokens) avg_in,
               AVG(output_tokens) avg_out,
               AVG(cache_read_tokens) avg_cr,
               AVG(cache_read_tokens*1.0/
                   (cache_read_tokens+cache_creation_tokens+input_tokens)) hit,
               AVG(n_tool_calls) avg_tools,
               AVG(n_mcp_calls) avg_mcp,
               AVG(num_turns) avg_turns,
               AVG(cost_usd) avg_cost
        FROM bench_jobs
        WHERE status='done'
        GROUP BY task_id, arm
        ORDER BY task_id, arm
    "#,
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, f64>(3)?,
            r.get::<_, f64>(4)?,
            r.get::<_, f64>(5)?,
            r.get::<_, f64>(6)?,
            r.get::<_, Option<f64>>(7)?,
            r.get::<_, f64>(8)?,
            r.get::<_, f64>(9)?,
            r.get::<_, f64>(10)?,
            r.get::<_, f64>(11)?,
        ))
    })?;

    // kelompokin per task buat ngitung delta mcp vs nomcp.
    let mut by_task: std::collections::BTreeMap<String, [Option<(f64, f64, f64)>; 2]> =
        Default::default();
    for row in rows {
        let (task, arm, n, tok, inp, out, cr, hit, tools, mcp, turns, cost) = row?;
        let idx = if arm == "mcp" { 1 } else { 0 };
        by_task.entry(task.clone()).or_default()[idx] = Some((tok, cost, out));
        let hit = hit
            .map(|h| format!("{:.0}%", h * 100.0))
            .unwrap_or("-".into());
        println!(
            "| {} | {} | {} | {:.0} | {:.0} | {:.0} | {:.0} | {} | {:.1} | {:.1} | {:.1} | {:.4} |",
            task, arm, n, tok, inp, out, cr, hit, tools, mcp, turns, cost
        );
    }

    println!();
    println!("## Δ: mcp vs nomcp  (negatif = MCP lebih irit)");
    println!("| task | nomcp cost | mcp cost | Δcost% | Δ(in+out)% | verdict |");
    println!("|------|------------|----------|--------|------------|---------|");
    for (task, arms) in &by_task {
        let nomcp = arms[0];
        let mcp = arms[1];
        match (nomcp, mcp) {
            (Some((_, nc, _)), Some((_, mc, _))) => {
                let dcost = (mc - nc) / nc.max(1e-9) * 100.0;
                let tag = if dcost < 0.0 { " ✅ irit" } else { "" };
                // verdict paritas: bandingin success-rate dua arm di task ini.
                let v = verdict_parity(conn, task);
                println!(
                    "| {task} | ${nc:.4} | ${mc:.4} | {dcost:+.1}%{tag} | {tok_pct} | {v} |",
                    tok_pct = delta_tok_label(arms)
                );
            }
            _ => println!("| {task} | ? | ? | (data arm kurang) | |"),
        }
    }

    // integritas: failed/timeout + cek arm 'mcp' beneran manggil MCP.
    let bad: i64 = conn.query_row(
        "SELECT COUNT(*) FROM bench_jobs WHERE status!='done'",
        [],
        |r| r.get(0),
    )?;
    if bad > 0 {
        println!("\n⚠ {bad} job non-done (failed/timeout) — tidak masuk hitungan.");
    }
    let mcp_arm_zero: i64 = conn.query_row(
        "SELECT COUNT(*) FROM bench_jobs WHERE arm='mcp' AND status='done' AND n_mcp_calls=0",
        [],
        |r| r.get(0),
    )?;
    if mcp_arm_zero > 0 {
        println!(
            "⚠ {mcp_arm_zero} job arm='mcp' done tapi 0 MCP call — model nggak nawar MCP. \
             cek --mcp-config / prompt-nya."
        );
    }
    println!("\n> Validasi kualitas: `interferometer bench judge <job-id> success|partial|fail`.");
    println!("> Bandingin token SAJA menyesatkan kalau arm irit itu ternyata gagal ngerjain task.");
    Ok(())
}

/// Bandingin distribusi verdict kedua arm di satu task. Kalau salah satu arm
/// gagal dan yang lain sukses → "kualitas nggak setara, Δ token nggak valid".
fn verdict_parity(conn: &Connection, task: &str) -> String {
    let mut stmt = match conn.prepare(
        "SELECT j.arm, COALESCE(g.verdict,'?') v, COUNT(*) n
         FROM bench_jobs j LEFT JOIN bench_judgments g ON g.job_id=j.id
         WHERE j.task_id=?1 AND j.status='done'
         GROUP BY j.arm, g.verdict",
    ) {
        Ok(s) => s,
        Err(_) => return "?".into(),
    };
    let rows = stmt.query_map(params![task], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
        ))
    });
    let mut mcp_success = 0i64;
    let mut mcp_fail = 0i64;
    let mut nomcp_success = 0i64;
    let mut nomcp_fail = 0i64;
    let mut none = 0i64;
    if let Ok(rows) = rows {
        for r in rows.flatten() {
            let (arm, v, n) = r;
            let succ = v == "success";
            let fail = matches!(v.as_str(), "fail" | "partial");
            match (arm.as_str(), succ, fail) {
                ("mcp", true, _) => mcp_success += n,
                ("mcp", _, true) => mcp_fail += n,
                ("nomcp", true, _) => nomcp_success += n,
                ("nomcp", _, true) => nomcp_fail += n,
                _ => none += n,
            }
        }
    }
    if none > 0 && mcp_success + mcp_fail + nomcp_success + nomcp_fail == 0 {
        return "belum di-judge".into();
    }
    if (mcp_fail > 0 && nomcp_success > 0) || (nomcp_fail > 0 && mcp_success > 0) {
        return "⚠ kualitas tak setara".into();
    }
    "setara".into()
}

fn delta_tok_label(arms: &[Option<(f64, f64, f64)>; 2]) -> String {
    match (arms[0], arms[1]) {
        (Some((nt, _, _)), Some((mt, _, _))) => {
            format!("{:+.1}%", (mt - nt) / nt.max(1.0) * 100.0)
        }
        _ => "?".into(),
    }
}

// ---------------------------------------------------------------------------
// judge — verdict manual. Jujur: ukuran kualitas task nggak bisa otomatis
// dari token; harus mata + otak lo.
// ---------------------------------------------------------------------------
pub fn judge(conn: &Connection, job_id: i64, verdict: &str, note: Option<&str>) -> Result<()> {
    let verdict = verdict.to_lowercase();
    if !matches!(verdict.as_str(), "success" | "partial" | "fail") {
        bail!("verdict harus success | partial | fail (dapat: {verdict})");
    }
    let changed = conn.execute(
        "INSERT INTO bench_judgments (job_id, verdict, judge, notes, judged_at)
         VALUES (?1,?2,'manual',?3,?4)
         ON CONFLICT(job_id) DO UPDATE SET verdict=excluded.verdict,
           notes=excluded.notes, judged_at=excluded.judged_at",
        params![job_id, verdict, note, chrono::Utc::now().to_rfc3339()],
    )?;
    if changed == 0 {
        bail!("job_id {job_id} nggak ketemu");
    }
    println!("job {job_id} → {verdict}");
    Ok(())
}
