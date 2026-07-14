# interferometer

**Token usage tracker + A/B benchmark harness for Claude Code — know
exactly what your AI workflow costs, and whether a tool config actually
earns its keep.**

> Claude Code already records every session's token usage to disk.
> Interferometer reads that tape and turns it into answers: how much did
> today cost? Which tools are you actually using? And — through a controlled
> bench mode — are MCP-powered sessions genuinely more efficient, or just
> correlated with cheaper tasks?

---

## What problem does this solve?

Every Claude Code session writes a detailed JSONL transcript to
`~/.claude/projects/`, including per-message token counts (input, output,
cache read, cache creation), model name, and every tool call made.

That data is **already there**, free and local. But it's raw JSONL —
nobody reads 200 files of JSON by hand.

**Interferometer parses it all into SQLite** and gives you four reports
that answer the questions you actually have:

- How many tokens / estimated cost per day, per project, per model?
- What's my **cache hit rate**? (The single biggest efficiency lever.)
- Which tools am I actually using? (braket, propagator, grep, read...)
- Are sessions that use **MCP tools** more or less token-efficient?

---

## The 30-second mental model

```
 ~/.claude/projects/**/*.jsonl        ← Claude Code writes this (not us)
        │
        ▼  interferometer collect
   parse each line:
   ├─ assistant message → extract usage (4 token types) + model
   ├─ tool_use blocks   → extract tool name, detect MCP (mcp__server__tool)
   └─ dedupe by message UUID (idempotent, safe to re-run anytime)
        │
        ▼
   interferometer.db (SQLite, WAL mode)
   ├─ files       (path + mtime → incremental scan, skip unchanged)
   ├─ messages    (UUID PK, session, day, model, 4 token columns)
   └─ tool_calls  (message UUID, tool name, is_mcp, mcp_server)
        │
        ▼  interferometer report / tools / sessions / projects
   Markdown-ready tables
```

The name comes from physics: instead of generating signals (expensive),
interferometer **reads interference patterns already recorded on the tape**.
Passive observation, zero extra tokens.

---

## Quick start

### 1. Build

```bash
git clone https://github.com/0xdrmnhttn13/interferometer.git
cd interferometer
cargo install --path .
```

### 2. Collect

```bash
interferometer collect
```

Scans `~/.claude/projects/`, parses new/changed files, stores in
`~/.interferometer.db`. Idempotent — run it as often as you like. Unchanged
files are skipped (incremental by mtime).

Run it a second time to verify:
```
scan: 0 file diparse, 247 skip (unchanged) | +0 messages, +0 tool calls
```

### 3. Automate (optional)

Add to your shell profile or a cron job / launchd:

```bash
alias cc='interferometer collect && interferometer report'
```

Or run hourly:
```bash
0 * * * * interferometer collect
```

---

## Reports

### `interferometer report` — daily summary

```
| day        | msgs | input  | output | cache_read | cache_hit | est.cost |
|------------|------|--------|--------|------------|-----------|----------|
| 2026-07-14 | 89   | 124500 | 38200  | 891000     | 78%       | $2.41    |
| 2026-07-13 | 142  | 201000 | 52100  | 1200000    | 83%       | $3.88    |
```

**Cache hit rate** = `cache_read / (cache_read + cache_creation + input)`.
This is the most actionable number. A consistently low rate means your
context prefix is changing too often (e.g., a CLAUDE.md in flux, or you're
jumping between repos mid-session). Stabilizing context = higher cache hits
= cheaper, faster sessions.

### `interferometer tools` — what are you actually using?

```
| tool                          | calls | sessions |
|-------------------------------|-------|----------|
| Read                          | 412   | 38       |
| Bash                          | 287   | 35       |
| ⚡ mcp__propagator__get_impact | 94    | 22       |
| ⚡ mcp__braket__semantic_search| 67    | 19       |
| Grep                          | 55    | 28       |
```

MCP tools are marked with ⚡. This is where you see whether your braket /
propagator setup is actually paying off.

### `interferometer sessions` — MCP vs non-MCP

```
| group   | sessions | avg tok/sesi | avg output | avg tool calls |
|---------|----------|--------------|------------|----------------|
| MCP     | 22       | 28400        | 9100       | 14.2           |
| non-MCP | 38       | 41200        | 11800      | 6.8            |
```

> **Honest caveat:** this is observational data, not a controlled experiment.
> Sessions that use MCP might be a different *type* of task. The valid claim
> is "MCP sessions *correlate* with lower token usage" — not "MCP *causes*
> lower usage." For causal claims, use **bench mode** (below) — it runs the
> same task with MCP on/off so the token delta is a real treatment effect,
> not a correlation.

### `interferometer projects` — per-project breakdown

```
| project                    | sessions | total tok  | est.cost |
|----------------------------|----------|------------|----------|
| …/trading-platform          | 45       | 2,100,000  | $48.20   |
| …/propagator                | 31       | 890,000    | $19.10   |
```

## Bench mode — causal A/B testing (MCP vs no-MCP)

The `sessions` report above is **observational**: it can show that
MCP-using sessions *correlate* with lower token usage, but it can't prove
MCP *causes* it — you may reach for MCP precisely on the heavier tasks
(selection effect). Correlation is not causation.

**Bench mode kills the confounder.** It runs the *same* task twice under
identical system context; the only difference is whether MCP tools may be
called. The token delta between the two arms is then the pure effect of
having MCP available.

| arm | system context | MCP tools callable |
|-----|----------------|--------------------|
| `mcp` | identical | yes |
| `nomcp` | identical | no — blocked via `--disallowed-tools mcp__*` |

Both arms receive the **same** `--mcp-config`, so the system context is
byte-for-byte identical. The single controlled variable is *"may the model
call MCP tools?"*

### The four subcommands

```bash
# 1. Dry-run: counts runs + warns about real cost. ZERO tokens.
interferometer bench plan --tasks bench/tasks.json --model claude-haiku-4-5 --reps 1

# 2. Execute for real. Each run spawns a live `claude -p` → costs Anthropic
#    quota. Idempotent: a (task,arm,rep) already 'done' is skipped, so
#    re-running after a crash or timeout resumes where it left off.
interferometer bench run --mcp-config .mcp.json --timeout 180 --yes

# 3. A/B report — only status='done' enters the averages.
interferometer bench report

# 4. Judge each job's actual success (see honesty note below).
interferometer bench judge 42 success     # success | partial | fail
```

`total runs = tasks × 2 arms × reps`.

### Task file — `bench/tasks.json`

An array of tasks — the *same* prompt run against both arms, in a real repo
so the tools have actual code to chew on:

```json
[
  {
    "id": "orderservice-callers",
    "prompt": "Locate the function where an order is validated, then list every direct caller. Answer with file:line.",
    "cwd": "/path/to/growin_orderservice",
    "notes": "propagator single-service"
  }
]
```

### Reading the report

```
## Δ: mcp vs nomcp  (negatif = MCP lebih irit)
| task | nomcp cost | mcp cost | Δcost% | Δ(in+out)% | verdict |
| cross-service-impact | $0.7689 | $0.6146 | -20.1% ✅ irit | +39.4% | setara |
```

The `verdict` column compares the *judged* outcomes of the two arms. If one
arm `fail`s while the other `success`es it reads `⚠ kualitas tak setara` —
meaning the token delta is **invalid** as a comparison, regardless of how
cheap one arm looks.

### Cost is not the whole story

This is the core honesty rule of bench mode, stated plainly:

> **Comparing tokens alone is misleading when the cheaper arm failed the task.**
> A 30 % cheaper run that landed `partial` / `fail` didn't save money — it
> spent less to be wrong.

Three guards enforce this in the report:

1. **Judge every job.** Token counts can't tell whether the task was
   actually completed — that needs a human. `bench judge <job-id>
   success|partial|fail` records it (quality is *manual* by design; auto-
   judging from tokens would defeat the purpose).
2. **Exclude non-done jobs from the averages.** Failed / timed-out runs
   drag the mean down and make the cheaper arm look falsely efficient.
   `bench report` averages `status='done'` only and prints
   `⚠ N job non-done` so the row counts (`n`) stay honest.
3. **Cheapest ≠ best.** Read the `verdict` column, not just `Δcost%`. A
   configuration is "worth it" only when it is *both* cheaper (or
   comparable) *and* at least as correct on the judged result.

The report also flags two more integrity problems: an `mcp`-arm run that
completed with **zero** MCP calls (the model never offered the tool —
check `--mcp-config` / the prompt), and any completed job still un-judged.

---

## CLI command reference

```
interferometer collect          Scan transcripts, parse new/changed files
interferometer report           Daily summary: tokens, cache hit, estimated cost
interferometer tools            Tool usage frequency (MCP tools marked ⚡)
interferometer sessions         MCP vs non-MCP session comparison
interferometer projects         Token usage per project

# Bench mode (v0.2) — controlled A/B: MCP vs no-MCP
interferometer bench plan       Dry-run: count runs + cost warning (zero tokens)
interferometer bench run        Execute the bench for real (costs Anthropic quota)
interferometer bench report     A/B comparison table (status='done' only)
interferometer bench judge ID success|partial|fail [note]
                                Record a job's task-completion verdict (manual)
```

Global options:

```
--db PATH       SQLite database path (default: ~/.interferometer.db)
--root PATH     Claude Code projects dir (default: ~/.claude/projects)
--days N        Report window in days (default: 30)
```

---

## How it works

### Tolerant parsing

The Claude Code transcript format is an **internal format**, not a public
API — fields can change between versions. Interferometer parses defensively:

- Each line is parsed as `serde_json::Value`; fields are extracted with
  chained `.get()` calls, not a strict struct that breaks on unknown fields.
- Lines that fail to parse are **counted and skipped**, never crash a collect.
- Missing fields default to 0 / None.

If you see a high "skipped lines" count, the transcript schema may have
shifted — inspect one with `jq` and adjust field names in one place
(`src/parse.rs`).

### Incremental + idempotent

Same pattern as braket and propagator: mtime check to skip unchanged files,
primary key (message UUID) to dedupe content. Parsing the same file 10 times
produces identical results. There is no state that can corrupt.

### SQLite — query it yourself

The database is plain SQLite with WAL mode. Open it in any SQL client
(`sqlite3`, vim-dadbod, DB Browser) and run your own queries:

```sql
-- Which model do I use most this week?
SELECT model, SUM(input_tokens + output_tokens)
FROM messages
WHERE day >= date('now', '-7 days')
GROUP BY model ORDER BY 2 DESC;
```

---

## Why not just use `ccusage`?

[ccusage](https://github.com/ryoppippi/ccusage) is a great community tool
that parses the same local cache and gives you daily totals. If that's all
you need, `npx ccusage` and you're done.

Interferometer exists for what ccusage **doesn't** give you:

- **Per-MCP-tool breakdown** — it doesn't know about braket or propagator
- **MCP vs non-MCP session comparison** — the core efficiency question
- **Raw SQLite** — query the data yourself, join tables, export CSV
- **~500 lines, one crate** — easy to read, modify, and trust

---

## How this fits with the other tools

Interferometer is the **measurement layer** of a three-tool platform:

| Tool | What it does |
|------|-------------|
| [**propagator**](https://github.com/0xdrmnhttn13/propagator) | Dependency & message-flow graph (deterministic) |
| [**braket**](https://github.com/0xdrmnhttn13/braket) | Semantic code search (vector similarity) |
| **interferometer** | Token usage tracking & cost analysis |

Propagator and braket make your AI assistant more capable. Interferometer
tells you whether that setup is actually worth it — in tokens, dollars, and
cache efficiency.

---

## Roadmap

- **CSV export** — for analysis in external tools
- **Subagent attribution** — track tokens spent by spawned subagents
- **Auto-judge** — heuristically suggest success/partial/fail from the result text (manual confirmation still required)
- **OpenCode support** — detect and parse OpenCode session logs if present

---

## License

MIT
