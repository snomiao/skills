---
name: proc-treemap
description: Break down CPU and memory usage per app and per process and show it as two interactive treemaps in the browser. Use when the user asks "what is eating my CPU/RAM", "breakdown cpu/mem usage", "why is my machine slow", or wants a treemap/visual of process usage. Also explains memory that per-process RSS misses (wired/GPU, compressor, swap).
---

# proc-treemap - CPU / memory treemap per process

Takes a snapshot of every process and renders two treemaps (CPU, memory), grouped app → process. Memory also gets grey blocks for what no process owns (macOS wired + compressor, Linux kernel/cache), because RSS alone can add up to a fraction of RAM (e.g. a 25 GB model on the GPU shows up as *wired*, not RSS).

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

### 2. Generate the treemaps

```bash
python3 -I <skill-dir>/scripts/gen.py /path/to/outdir
```

Writes `index.html` + `data.json` (a snapshot; rerun to refresh). Stdlib only; macOS and Linux.

### 3. Serve and show

```bash
cd /path/to/outdir && python3 -m http.server 5251 --bind 127.0.0.1 &   # fetch() needs http, not file://
open http://127.0.0.1:5251/            # macOS; xdg-open on Linux
```

If the user wants it reachable from other devices, put it behind whatever they already use (e.g. `tailscale serve --bg --set-path /treemap http://127.0.0.1:5251`). Follow any project/user instructions on which browser or profile to open it in.

### 4. Report

Lead with the cause, not the chart: top apps by CPU, the RSS-vs-wired/compressor gap, swap used. Then offer concrete options, recommended first, e.g.:

- unload a loaded model (`ollama stop <model>`) if the wired block is a model;
- close the heaviest Chrome renderers/tabs;
- shrink VM / container memory limits (OrbStack, Docker).

Don't kill processes or unload models without asking.

## Notes

- `%CPU` from `ps` is per-core (100% = one core), so totals can exceed 100%.
- Processes under a size floor are folded into "N small procs" per app to keep the map readable.
- RSS double-counts shared pages; treat per-process memory as approximate.
