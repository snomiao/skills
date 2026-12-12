#!/usr/bin/env python3
"""Snapshot per-process CPU/memory into <outdir>/data.json and copy index.html next to it.

usage: gen.py [outdir]   (default: ./proc-treemap)
Works on macOS (vm_stat) and Linux (/proc/meminfo). Stdlib only.
"""
import json, os, re, shutil, subprocess, sys, time

out_dir = sys.argv[1] if len(sys.argv) > 1 else "proc-treemap"
os.makedirs(out_dir, exist_ok=True)
here = os.path.dirname(os.path.abspath(__file__))
sh = lambda *a: subprocess.run(a, capture_output=True, text=True).stdout
darwin = sys.platform == "darwin"

# ---- processes -------------------------------------------------------------
APP_ALIASES = [("Chrome", "Google Chrome"), ("ChatGPT", "ChatGPT"),
               ("OrbStack", "OrbStack"), ("com.docker.virtualization", "OrbStack"),
               ("Virtualization.VirtualMachine", "OrbStack")]
procs = []
for line in sh("ps", "-Axo", "pid=,pcpu=,rss=,command=").splitlines():
    p = line.split(None, 3)
    if len(p) < 4:
        continue
    pid, cpu, rss, cmd = int(p[0]), float(p[1]), int(p[2]), p[3]
    m = re.search(r"/([^/]+)\.app/", cmd)
    app = m.group(1) if m else cmd.split()[0].split("/")[-1]
    for needle, alias in APP_ALIASES:
        if needle in cmd:
            app = alias
            break
    exe = cmd.split(" --")[0].split("/")[-1][:40]
    procs.append(dict(app=app, name=f"{exe} [{pid}]", cpu=cpu, mem=rss / 1024))

def tree(key, extra=()):
    groups = {}
    for p in procs:
        if p[key] > 0:
            groups.setdefault(p["app"], []).append(dict(name=p["name"], value=p[key]))
    floor = 5 if key == "cpu" else 20  # fold tiny procs into one "N small procs" cell
    kids = []
    for app, v in groups.items():
        v.sort(key=lambda x: -x["value"])
        big = [x for x in v if x["value"] >= floor]
        rest = sum(x["value"] for x in v if x["value"] < floor)
        if rest > 0:
            big.append(dict(name=f"{len(v) - len(big)} small procs", value=rest))
        kids.append(dict(name=app, children=big))
    return dict(name="root", children=kids + list(extra))

# ---- memory that no process owns ------------------------------------------
note = ""
if darwin:
    page = int(sh("sysctl", "-n", "hw.pagesize") or 16384)
    vs = {m.group(1): int(m.group(2)) for m in re.finditer(r"(?:Pages )?([^:\n]+):\s+(\d+)\.", sh("vm_stat"))}
    mib = lambda k: vs.get(k, 0) * page / 2**20
    mem_total = int(sh("sysctl", "-n", "hw.memsize")) / 2**20
    extra = [dict(label="wired", mib=mib("wired down")), dict(label="compressor", mib=mib("occupied by compressor"))]
    sw = re.search(r"total = ([\d.]+)M\s+used = ([\d.]+)M", sh("sysctl", "vm.swapusage"))
    swap_total, swap_used = (float(sw.group(1)), float(sw.group(2))) if sw else (0, 0)
    ncpu = int(sh("sysctl", "-n", "hw.ncpu"))
    note = "Grey blocks are not any process's RSS. Wired = kernel + GPU/Metal (e.g. loaded model weights); compressor = compressed pages."
else:
    mi = {m.group(1): int(m.group(2)) / 1024 for m in re.finditer(r"(\w+):\s+(\d+) kB", open("/proc/meminfo").read())}
    mem_total = mi["MemTotal"]
    used = mem_total - mi["MemAvailable"]
    extra = [dict(label="kernel/cache", mib=max(0.0, used - sum(p["mem"] for p in procs)) + mi.get("Cached", 0))]
    swap_total, swap_used = mi.get("SwapTotal", 0), mi.get("SwapTotal", 0) - mi.get("SwapFree", 0)
    ncpu = os.cpu_count() or 1
    note = "Grey block = kernel, slab and page cache, which no process's RSS accounts for."

# Optional hint: models loaded in ollama live in wired/GPU memory, not in RSS
ollama = sh("ollama", "ps").strip().splitlines()[1:] if shutil.which("ollama") else []
if ollama:
    extra[0]["label"] += f" (incl. ollama: {', '.join(l.split()[0] for l in ollama)})"
    note += " Ollama currently has " + ", ".join(l.split()[0] for l in ollama) + " loaded."

mem_extra = [dict(name=e["label"], children=[dict(name=e["label"], value=e["mib"])], special=1) for e in extra]
data = dict(
    cpu=tree("cpu"), mem=tree("mem", mem_extra), ts=time.strftime("%F %T"),
    ncpu=ncpu, mem_total=mem_total, swap_total=swap_total, swap_used=swap_used,
    load=" ".join(f"{x:.1f}" for x in os.getloadavg()),
    extra=extra, rss=sum(p["mem"] for p in procs), cpu_total=sum(p["cpu"] for p in procs), note=note)
with open(os.path.join(out_dir, "data.json"), "w") as f:
    json.dump(data, f)
shutil.copy(os.path.join(here, "..", "assets", "index.html"), os.path.join(out_dir, "index.html"))
print(f"wrote {out_dir}/index.html + data.json  (cpu {data['cpu_total']:.0f}%/{ncpu*100}%, rss {data['rss']/1024:.1f} GiB)")
