---
name: proc-treemap
description: Show where CPU, memory, disk I/O and network go as ONE live treemap, every value as % of that resource's capacity, so whichever resource is near its limit stands out. Use when the user asks "what is eating my CPU/RAM/disk/network", "breakdown resource usage", "why is my machine slow", or wants a live treemap of process usage. Explains memory that per-process RSS misses (wired/GPU, compressor, swap).
---

# proc-treemap - one live treemap of CPU / memory / disk / network

All four resources share one metric, **% of capacity**, so they share one area scale: a resource near its limit becomes a big red-framed block, an idle one shrinks. Inside each: app → process. A gauge row on top adds Swap and Disk space, the usual walls (full swap ⇒ everything slows). The Swap block (top-bar switch) splits swap used by each process's compressed memory (macOS `top` CMPRS, refreshed every 10 s): an approximation, since macOS has no per-process swap number. Chromium/Electron helpers are labelled by role (Tab renderer, GPU, NetworkService, Extension page); Chrome stable has no API that maps a renderer to its tab title. "other small" merges apps under 0.35% of a resource; hover it to list them.

- Rust server (`rs/`): samples with `sysinfo`, per-process network from a `nettop` stream (macOS), pushes one JSON snapshot per second over a **WebSocket** (`/ws`); also `/data.json`. Disk space is the exception: digging into folders is expensive, so a background thread runs `nice du` per top-level folder at idle priority (results appear as each folder finishes, rescanned every 30 min) and deeper folders are scanned on demand when clicked.
- Vite + d3 frontend (`web/`): keyed cells animate between frames (1 s samples, 0.7 s transitions; `?anim=<ms>` overrides). The layout is kept stable (EMA-smoothed values, resource and app block areas snapped to x2 steps with hysteresis, sibling order with 30% hysteresis, every resource block at least 7% of the map) so the map doesn't reshuffle every tick. Top-bar switches show/hide the idle headroom, Swap and Disk space blocks (off by default); large app blocks and resource headers carry a small history line chart. `bun run build` produces one self-contained `web/dist/index.html` (d3 bundled, offline) that the Rust binary embeds.

## Workflow

### 1. Quick text read first (30 seconds, answers most questions)

```bash
uptime
top -l 1 -n 0 | grep -E "CPU usage|PhysMem"      # macOS; Linux: top -bn1 | head -5
sysctl vm.swapusage                              # macOS; Linux: free -m
ps -Aceo pid,pcpu,pmem,rss,comm -r | head -16    # top CPU   (-m for top memory)
```

Heavy **sys** CPU time + nearly full swap means memory pressure, not a busy app.

### 2. Run the live view

```bash
cd <skill-dir>/rs && cargo build --release        # embeds web/dist/index.html
./target/release/proc-treemap --port 5251         # --interval 1 --disk-mbps 3000 --net-mbps 1000 --bind 127.0.0.1 --scan on|off --scan-root <dir> --scan-minutes 30
open http://127.0.0.1:5251/                       # xdg-open on Linux; header shows "● LIVE"
```

Disk and network have no fixed ceiling, so their % is relative to **assumed** capacities: `--disk-mbps` (default 3000 MB/s) and `--net-mbps` (link speed per direction, default 1000 Mbit/s; in+out are counted against both directions). Set them to the machine's real numbers or the percentages mislead.

Share it by putting it behind what the user already uses, e.g. `tailscale serve --bg --set-path /treemap http://127.0.0.1:5251` (WebSocket passes through; the page uses a relative `ws` URL so a path prefix works). Follow user/project instructions on which browser or profile to open it in. Stop the server when done.

**In the page:** top-bar switches show/hide idle headroom, Swap and Disk space blocks (off by default; remembered per browser). Large app blocks and resource headers carry a small history line chart. Click the **Disk space** gauge (or its block, when shown) to drill into folders: the root comes from the background scan, any folder you click is scanned on demand (`du` two levels deep, up to a few minutes for big trees), with breadcrumbs back up.

### 3. Change the frontend (HMR)

```bash
cd <skill-dir>/web && bun install
bun run dev        # Vite on :5173 with HMR, proxies /ws and /data.json to the Rust server on :5251
bun run build      # rewrite dist/index.html, then `cargo build --release` to re-embed it
```

Commit `web/dist/index.html` so `cargo build` works without node.

### 4. Report

Lead with the cause, not the chart: which resource is near its limit (swap / memory first), top apps in it, and the RSS-vs-wired gap. Then offer concrete options, recommended first, e.g.:

- unload a loaded model (`ollama stop <model>`) if the grey wired/GPU cell is a model;
- close the heaviest Chrome renderers/tabs;
- shrink VM / container memory limits (OrbStack, Docker).

Don't kill processes or unload models without asking.

## Notes

- Memory total is what the OS counts as used (macOS: anonymous + wired + compressed; Linux: total − available); process RSS only explains part of it, the rest is the grey "wired / GPU / compressor" cell (loaded ollama models are named there).
- `%CPU` is per-core in `ps`; here it is divided by core count so 100% = every core busy. Per-process disk I/O is bytes read+written since the previous sample.
- Per-process network is macOS-only (`nettop`); on Linux the Network block stays empty. The first network frame appears ~3 s after start.
- **Hibernates when nobody is watching.** A viewer is an open WebSocket (a browser tab on the page) or a `/data.json` fetch in the last 30 s. With none, sampling, the `nettop` stream, the `top` swap helper and the disk walk all pause (the walk resumes where it left off), so the server sits at ~0% CPU with no child processes; the next viewer wakes it within about a second. The page's first frame after a long nap is the last snapshot from before it.
- Disk-space numbers are allocated size (like `du -x`: one filesystem, no symlink following), measured by a built-in parallel walker, not `du`: `du` needs many minutes for a ~1 TB home folder. It runs 2 threads per walk at macOS background priority, at most 2 walks at once (an earlier 4-thread version pushed the load average past 100), and publishes partial totals every 3 s, so folders fill in while big trees are still being walked (the page says "still scanning, totals are partial"). Hard links count once per name. Folders macOS privacy (TCC) blocks are skipped silently, so totals can undercount unless the terminal/binary has Full Disk Access. The scan runs at idle priority but still reads a lot: use `--scan off` to disable it.
- Cells under 0.08% of capacity fold into "N small procs" per app. RSS double-counts shared pages, so per-process memory is approximate.
