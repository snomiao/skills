---
name: proc-treemap
description: Break down CPU and memory usage per app and per process and show it as two interactive treemaps in the browser. Use when the user asks "what is eating my CPU/RAM", "breakdown cpu/mem usage", "why is my machine slow", or wants a treemap/visual of process usage. Also explains memory that per-process RSS misses (wired/GPU, compressor, swap).
---

# proc-treemap - CPU / memory treemap per process

Renders two treemaps (CPU, memory), grouped app → process, either **live** (Rust server streaming over SSE every 1 s) or as a one-shot snapshot (Python). Memory also gets grey blocks for what no process owns (macOS wired + compressor, Linux kernel/cache), because RSS alone can add up to a fraction of RAM (e.g. a 25 GB model on the GPU shows up as *wired*, not RSS).

## Workflow

### 1. Quick text read first (30 seconds, answers most questions)

```bash
uptime
top -l 1 -n 0 | grep -E "CPU usage|PhysMem"      # macOS; on Linux: top -bn1 | head -5
sysctl vm.swapusage                              # macOS swap; Linux: free -m
ps -Aceo pid,pcpu,pmem,rss,comm -r | head -16    # top CPU
ps -Aceo pid,pcpu,pmem,rss,comm -m | head -16    # top memory
```

Heavy **sys** CPU time + a nearly full swap means memory pressure, not a busy app.

### 2. Run it

**Realtime (preferred): Rust server, one small binary, SSE.**

```bash
cd <skill-dir>/rs && cargo build --release
./target/release/proc-treemap --port 5251 --interval 1     # --bind 127.0.0.1 by default
open http://127.0.0.1:5251/                                 # xdg-open on Linux; header shows "● LIVE"
```

Serves `/` (page, embedded in the binary), `/events` (SSE, one JSON snapshot per interval) and `/data.json` (latest snapshot). The page falls back to `data.json` if SSE is unavailable.

**One-shot snapshot (no Rust needed): Python.**

```bash
python3 -I <skill-dir>/scripts/gen.py /path/to/outdir
cd /path/to/outdir && python3 -m http.server 5251 --bind 127.0.0.1 &   # fetch() needs http, not file://
```

### 3. Share / show

If the user wants it reachable from other devices, put it behind whatever they already use (e.g. `tailscale serve --bg --set-path /treemap http://127.0.0.1:5251`; SSE passes through). Follow any project/user instructions on which browser or profile to open it in. Stop the server when done.

### 4. Report

Lead with the cause, not the chart: top apps by CPU, the RSS-vs-wired/compressor gap, swap used. Then offer concrete options, recommended first, e.g.:

- unload a loaded model (`ollama stop <model>`) if the wired block is a model;
- close the heaviest Chrome renderers/tabs;
- shrink VM / container memory limits (OrbStack, Docker).

Don't kill processes or unload models without asking.

## Notes

- `%CPU` from `ps` is per-core (100% = one core), so totals can exceed 100%.
- `%CPU` is sampled between two refreshes, so the Rust server's first frame is delayed ~0.2 s and later frames reflect the last interval.
- Processes under a size floor are folded into "N small procs" per app to keep the map readable.
- RSS double-counts shared pages; treat per-process memory as approximate.
