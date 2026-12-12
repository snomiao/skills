//! proc-treemap: one treemap of CPU / memory / disk I/O / network, every value as % of that
//! resource's capacity. Serves the built page (web/dist/index.html) and streams snapshots over a
//! WebSocket.
//!
//!   proc-treemap [--port 5251] [--bind 127.0.0.1] [--interval 1] [--disk-mbps 3000] [--net-mbps 1000]
//!                [--scan on|off] [--scan-root /System/Volumes/Data] [--scan-minutes 30]
//!
//! GET /          page            GET /ws         WebSocket, one JSON snapshot per interval
//! GET /data.json latest snapshot (also what the page falls back to)
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use sysinfo::{Disks, ProcessRefreshKind, ProcessesToUpdate, System};
use tungstenite::{accept, Message};

const INDEX: &str = include_str!("../../web/dist/index.html");
const MIB: f64 = 1048576.0;
const ALIASES: [(&str, &str); 5] = [
    ("Chrome", "Google Chrome"),
    ("ChatGPT", "ChatGPT"),
    ("OrbStack", "OrbStack"),
    ("com.docker.virtualization", "OrbStack"),
    ("Virtualization.VirtualMachine", "OrbStack"),
];
/// Hibernation: with nobody watching, every background job (sampling, nettop, top, the disk walk) pauses.
/// A viewer is an open WebSocket, or a /data.json fetch in the last 30 s.
static VIEWERS: AtomicUsize = AtomicUsize::new(0);
static LAST_HTTP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn unix_secs() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }
fn awake() -> bool { VIEWERS.load(Relaxed) > 0 || unix_secs().saturating_sub(LAST_HTTP.load(Relaxed)) < 30 }
fn wait_awake() { while !awake() { thread::sleep(Duration::from_millis(500)); } }

const DU_TIMEOUT: Duration = Duration::from_secs(600);
const FLOOR_PCT: f64 = 0.08; // cells smaller than this (% of capacity) fold into "N small procs"

/// Disk-space breakdown from the background folder scan: top-level folders, each with its children (KiB).
#[derive(Default)]
struct ScanState {
    root: String,
    tops: Vec<Top>,
    done: usize,
    total: usize,
}
struct Top {
    name: String,
    path: String,
    kb: u64,
    kids: Vec<(String, u64)>,
}

/// Native parallel stand-in for `du -kxd <depth> <path>` -> [(path, KiB)] (the path itself plus every
/// directory down to `depth`). `du` takes many minutes on a 1 TB home folder; this walks it with a few
/// threads and `lstat` (allocated blocks, same device only, symlinks not followed). Stops at `timeout`
/// and returns what it has. Hard links count once per name (du counts them once).
fn fast_du(path: &str, depth: u32, timeout: Duration, progress: Option<&(dyn Fn(Vec<(String, u64)>) + Sync)>) -> Vec<(String, u64)> {
    use std::collections::VecDeque;
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::Ordering;
    struct Node { parent: usize, depth: u32, own: u64, path: String }
    // at most two walks at once, each with two threads at macOS background priority (CPU and disk
    // I/O yield to everything else): a 1 TB home folder must never starve the machine
    static WALKS: AtomicUsize = AtomicUsize::new(0);
    while WALKS.fetch_add(1, Ordering::SeqCst) >= 2 { WALKS.fetch_sub(1, Ordering::SeqCst); thread::sleep(Duration::from_millis(500)); }
    struct Permit;
    impl Drop for Permit { fn drop(&mut self) { WALKS.fetch_sub(1, Ordering::SeqCst); } }
    let _permit = Permit;
    let Ok(rm) = std::fs::symlink_metadata(path) else { return vec![] };
    let dev = rm.dev();
    let nodes = Mutex::new(vec![Node { parent: 0, depth: 0, own: rm.blocks() * 512, path: path.to_string() }]);
    let queue = Mutex::new(VecDeque::from([(0usize, path.to_string(), 0u32)]));
    let pending = AtomicUsize::new(1); // dirs queued or being read
    let paused_ms = std::sync::atomic::AtomicU64::new(0);
    let base_deadline = Instant::now() + timeout;
    let t_start = Instant::now();
    let last_report = std::sync::atomic::AtomicU64::new(0);
    let entries_of = |n: &Vec<Node>| -> Vec<(String, u64)> {
        let mut total: Vec<u64> = n.iter().map(|x| x.own).collect();
        for i in (1..n.len()).rev() { let t = total[i]; total[n[i].parent] += t; }
        n.iter().enumerate().filter(|(_, x)| x.depth <= depth).map(|(i, x)| (x.path.clone(), total[i] / 1024)).collect()
    };
    thread::scope(|sc| {
        for _ in 0..2 {
            sc.spawn(|| {
              #[cfg(target_os = "macos")]
              unsafe { libc::setpriority(libc::PRIO_DARWIN_THREAD, 0, libc::PRIO_DARWIN_BG); }
              loop {
                if !awake() {
                    let t = Instant::now();
                    wait_awake();
                    paused_ms.fetch_add(t.elapsed().as_millis() as u64, Ordering::Relaxed);
                }
                let deadline = base_deadline + Duration::from_millis(paused_ms.load(Ordering::Relaxed));
                let job = queue.lock().unwrap().pop_back();
                let Some((idx, dir, d)) = job else {
                    if pending.load(Ordering::SeqCst) == 0 || Instant::now() > deadline { break; }
                    thread::sleep(Duration::from_millis(2));
                    continue;
                };
                if Instant::now() > deadline { pending.fetch_sub(1, Ordering::SeqCst); continue; }
                if let Some(cb) = progress {
                    let now = t_start.elapsed().as_millis() as u64;
                    let last = last_report.load(Ordering::Relaxed);
                    if now >= last + 3000 && last_report.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
                        let snap = entries_of(&nodes.lock().unwrap());
                        cb(snap);
                    }
                }
                let (mut own, mut subs) = (0u64, vec![]);
                if let Ok(rd) = std::fs::read_dir(&dir) {
                    for e in rd.flatten() {
                        let Ok(m) = e.metadata() else { continue };
                        if m.is_dir() {
                            if m.dev() == dev { subs.push((e.path().to_string_lossy().into_owned(), m.blocks() * 512)); }
                        } else {
                            own += m.blocks() * 512;
                        }
                    }
                }
                let mut jobs = vec![];
                {
                    let mut n = nodes.lock().unwrap();
                    n[idx].own += own;
                    for (p, blk) in subs {
                        n.push(Node { parent: idx, depth: d + 1, own: blk, path: if d + 1 <= depth { p.clone() } else { String::new() } });
                        jobs.push((n.len() - 1, p, d + 1));
                    }
                }
                // (a node keeps its path only down to the shown depth; the queue carries it for the rest)
                if !jobs.is_empty() {
                    pending.fetch_add(jobs.len(), Ordering::SeqCst);
                    queue.lock().unwrap().extend(jobs);
                }
                pending.fetch_sub(1, Ordering::SeqCst);
              }
            });
        }
    });
    entries_of(&nodes.into_inner().unwrap())
}

/// Slow background scan: one `du -d 1` per top-level folder, results published as each finishes,
/// repeated every `every`. Disk-space digging is expensive, so it runs at idle priority and far
/// less often than the 1 s resource sampling.
fn spawn_scanner(state: Arc<Mutex<ScanState>>, root: String, every: Duration) {
    thread::spawn(move || loop {
        let mut dirs: Vec<String> = std::fs::read_dir(&root).map(|rd| rd.flatten().filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false)).map(|e| e.path().to_string_lossy().into_owned()).collect()).unwrap_or_default();
        dirs.sort();
        { let mut st = state.lock().unwrap(); st.root = root.clone(); st.done = 0; st.total = dirs.len(); }
        for d in dirs {
            let publish = |entries: Vec<(String, u64)>| {
                let kb = entries.iter().find(|e| e.0 == d).map(|e| e.1).unwrap_or(0);
                let kids = entries.into_iter().filter(|e| e.0 != d).collect();
                let mut st = state.lock().unwrap();
                let top = Top { name: d.rsplit('/').next().unwrap_or(&d).to_string(), path: d.clone(), kb, kids };
                match st.tops.iter_mut().find(|t| t.path == d) { Some(t) => *t = top, None => st.tops.push(top) }
            };
            // partial totals are published every few seconds while a big folder is still being walked
            let entries = fast_du(&d, 1, DU_TIMEOUT, Some(&publish));
            publish(entries);
            state.lock().unwrap().done += 1;
        }
        thread::sleep(every);
    });
}

struct Shared {
    snap: Mutex<(u64, String)>, // (sequence, json)
    cv: Condvar,
    scans: AtomicUsize,
}

/// pid -> (name, bytes_in/s, bytes_out/s), kept fresh by a background `nettop` stream (macOS).
type NetMap = Arc<Mutex<HashMap<u32, (String, f64, f64)>>>;
/// pid -> compressed bytes (macOS `top` CMPRS): the best per-process stand-in for "what got swapped".
type CmprsMap = Arc<Mutex<HashMap<u32, f64>>>;

struct Row {
    app: String,
    label: String,
    cpu: f64,
    mem: f64,
    disk: f64,
    net: f64,
    swap: f64,
}

fn sh(cmd: &str, args: &[&str]) -> String {
    Command::new(cmd).args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}

/// Chromium/Electron child processes all share one executable name; their command line says what they
/// do. Renderers (tabs, or extension pages), GPU, and utility services (network, storage, audio...).
fn chromium_role(cmd: &[std::ffi::OsString]) -> Option<String> {
    let args: Vec<String> = cmd.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    let ty = args.iter().find_map(|a| a.strip_prefix("--type="))?;
    let flag = |f: &str| args.iter().any(|a| a == f);
    Some(match ty {
        "renderer" if flag("--extension-process") => "Extension page".to_string(),
        "renderer" => "Tab renderer".to_string(),
        "gpu-process" => "GPU".to_string(),
        "utility" => args.iter().find_map(|a| a.strip_prefix("--utility-sub-type="))
            .map(|s| s.rsplit('.').next().unwrap_or(s).to_string())
            .unwrap_or_else(|| "Utility".to_string()),
        "" => return None,
        other => other.to_string(),
    })
}

/// "/Applications/Foo.app/Contents/..." -> "Foo", else the executable's file name.
fn app_of(path: &str, name: &str) -> String {
    for (needle, alias) in ALIASES {
        if path.contains(needle) || name.contains(needle) {
            return alias.to_string();
        }
    }
    if let Some(i) = path.find(".app/") {
        if let Some(s) = path[..i].rsplit('/').next() {
            return s.to_string();
        }
    }
    name.to_string()
}

fn groups(rows: &[Row], pick: impl Fn(&Row) -> f64) -> (Vec<Value>, f64) {
    let mut by_app: HashMap<&str, Vec<(String, f64)>> = HashMap::new();
    for r in rows {
        let v = pick(r);
        if v > 0.0 {
            by_app.entry(&r.app).or_default().push((r.label.clone(), v));
        }
    }
    let mut total = 0.0;
    let out = by_app
        .into_iter()
        .map(|(app, mut v)| {
            v.sort_by(|a, b| b.1.total_cmp(&a.1));
            let mut cells: Vec<Value> = v.iter().filter(|x| x.1 >= FLOOR_PCT).map(|x| json!({"name": x.0, "value": x.1})).collect();
            let small: Vec<_> = v.iter().filter(|x| x.1 < FLOOR_PCT).collect();
            if !small.is_empty() {
                cells.push(json!({"name": format!("{} small procs", small.len()), "value": small.iter().map(|x| x.1).sum::<f64>()}));
            }
            total += v.iter().map(|x| x.1).sum::<f64>();
            json!({"name": app, "children": cells})
        })
        .collect();
    (out, total)
}

/// One resource block: consumers plus an "idle" cell for the unused headroom, so every block
/// stands for 100% of its capacity.
fn res(id: &str, name: &str, pct: f64, cap: f64, mut children: Vec<Value>) -> Value {
    let idle = (100.0 - pct).max(0.0);
    if idle > 0.0 {
        children.push(json!({"name": "idle", "idle": 1, "children": [{"name": "idle", "value": idle}]}));
    }
    json!({"id": id, "name": name, "pct": pct, "cap": cap, "children": children})
}

struct Sampler {
    sys: System,
    disks: Disks,
    last: Instant,
    tick: u64,
    models: Vec<String>,
    net: NetMap,
    cmprs: CmprsMap,
    scan: Arc<Mutex<ScanState>>,
    disk_bps: f64,
    net_bps_dir: f64, // per direction
}

impl Sampler {
    /// (used MiB, extra-label detail, note) for memory as the OS counts it, not as RSS sums it
    fn used_mem_mib(&self) -> f64 {
        let total = self.sys.total_memory() as f64 / MIB;
        if cfg!(target_os = "macos") {
            let page: f64 = sh("sysctl", &["-n", "hw.pagesize"]).trim().parse().unwrap_or(16384.0);
            let vs = sh("vm_stat", &[]);
            let get = |k: &str| -> f64 {
                vs.lines().find(|l| l.starts_with(k)).and_then(|l| l.rsplit(':').next()).and_then(|v| v.trim().trim_end_matches('.').parse::<f64>().ok()).unwrap_or(0.0) * page / MIB
            };
            // Activity Monitor's "Memory Used" = app (anonymous) + wired + compressed
            (get("Anonymous pages") + get("Pages wired down") + get("Pages occupied by compressor")).min(total)
        } else {
            total - self.sys.available_memory() as f64 / MIB
        }
    }

    fn snapshot(&mut self) -> String {
        let dt = self.last.elapsed().as_secs_f64().max(0.05);
        self.last = Instant::now();
        self.tick += 1;
        self.sys.refresh_memory();
        self.sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::everything());
        if self.tick % 30 == 1 {
            if let Ok(d) = Disks::new_with_refreshed_list() { self.disks = d; }
        }
        if self.tick % 5 == 1 {
            self.models = sh("ollama", &["ps"]).lines().skip(1).filter_map(|l| l.split_whitespace().next().map(String::from)).collect();
        }
        let ncpu = thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
        let mem_total = self.sys.total_memory() as f64 / MIB;
        let net = self.net.lock().unwrap().clone();

        let mut rows = Vec::new();
        let mut seen_pids = std::collections::HashSet::new();
        for (pid, p) in self.sys.processes() {
            let name = p.name().to_string_lossy().into_owned();
            let path = p.exe().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
            let exe: String = path.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(&name).chars().take(40).collect();
            let exe = chromium_role(p.cmd()).unwrap_or(exe);
            let du = p.disk_usage();
            let (ni, no) = net.get(&pid.as_u32()).map(|x| (x.1, x.2)).unwrap_or((0.0, 0.0));
            seen_pids.insert(pid.as_u32());
            rows.push(Row {
                app: app_of(&path, &name),
                label: format!("{} [{}]", exe, pid.as_u32()),
                cpu: p.cpu_usage() as f64 / ncpu,
                mem: p.memory() as f64 / MIB / mem_total * 100.0,
                disk: (du.read_bytes + du.written_bytes) as f64 / dt / self.disk_bps * 100.0,
                net: (ni + no) / (2.0 * self.net_bps_dir) * 100.0,
                swap: self.cmprs.lock().unwrap().get(&pid.as_u32()).copied().unwrap_or(0.0),
            });
        }
        // processes nettop knows that sysinfo didn't see (short-lived / not permitted)
        for (pid, (name, ni, no)) in net.iter() {
            if !seen_pids.contains(pid) && ni + no > 0.0 {
                rows.push(Row { app: name.clone(), label: format!("{} [{}]", name, pid), cpu: 0.0, mem: 0.0, disk: 0.0, net: (ni + no) / (2.0 * self.net_bps_dir) * 100.0, swap: 0.0 });
            }
        }

        let (cpu_g, cpu_pct) = groups(&rows, |r| r.cpu);
        let (mut mem_g, rss_pct) = groups(&rows, |r| r.mem);
        let (disk_g, disk_pct) = groups(&rows, |r| r.disk);
        let (net_g, net_pct) = groups(&rows, |r| r.net);

        // memory the OS counts as used but no process's RSS explains: kernel/wired/GPU + compressor
        let used = self.used_mem_mib();
        let other_pct = ((used / mem_total * 100.0) - rss_pct).max(0.0);
        let other_name = if self.models.is_empty() { "wired / GPU / compressor".to_string() } else { format!("wired / GPU / compressor (ollama: {})", self.models.join(", ")) };
        if other_pct > 0.0 {
            mem_g.push(json!({"name": other_name, "special": 1, "children": [{"name": other_name, "value": other_pct}]}));
        }
        let mem_pct = rss_pct + other_pct;

        let swap_total = self.sys.total_swap() as f64 / MIB;
        let swap_used = self.sys.used_swap() as f64 / MIB;
        let space = self.disks.iter().find(|d| d.mount_point().to_str() == Some("/System/Volumes/Data")).or_else(|| self.disks.iter().find(|d| d.mount_point().to_str() == Some("/"))).or_else(|| self.disks.first());
        let (sp_total, sp_used) = space.map(|d| (d.total_space() as f64, (d.total_space() - d.available_space()) as f64)).unwrap_or((1.0, 0.0));
        let swap_pct = if swap_total > 0.0 { swap_used / swap_total * 100.0 } else { 0.0 };
        // swap used, split by each process's share of compressed memory (approximation; falls back to one cell)
        let cmprs_total: f64 = rows.iter().map(|r| r.swap).sum();
        let swap_g = if cmprs_total > 0.0 && swap_pct > 0.0 {
            groups(&rows, |r| r.swap / cmprs_total * swap_pct).0
        } else {
            vec![json!({"name": "swap used", "children": [{"name": "swap used", "value": swap_pct}]})]
        };
        let space_pct = sp_used / sp_total * 100.0;
        let (space_groups, scan_info) = {
            let sc = self.scan.lock().unwrap();
            let tot_kb = sp_total / 1024.0;
            let pct = |kb: u64| kb as f64 / tot_kb * 100.0;
            let base = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
            let (mut gs, mut covered): (Vec<Value>, f64) = (vec![], 0.0);
            for t in sc.tops.iter().filter(|t| t.kb > 0) {
                let mut leaves: Vec<Value> = t.kids.iter().filter(|k| k.1 > 0).map(|k| json!({"name": base(&k.0), "value": pct(k.1), "path": k.0})).collect();
                let rest = t.kb.saturating_sub(t.kids.iter().map(|k| k.1).sum::<u64>());
                if rest > 0 { leaves.push(json!({"name": "(files)", "value": pct(rest), "path": t.path})); }
                covered += pct(t.kb);
                gs.push(json!({"name": t.name, "path": t.path, "children": leaves}));
            }
            let other = (space_pct - covered).max(0.0);
            if other > 0.05 {
                let nm = if sc.tops.is_empty() { "used (scan pending)" } else { "other / not scanned" };
                gs.push(json!({"name": nm, "special": 1, "children": [{"name": nm, "value": other}]}));
            }
            (gs, json!({"root": sc.root, "done": sc.done, "total": sc.total}))
        };
        let la = System::load_average().unwrap_or(sysinfo::LoadAvg { one: 0.0, five: 0.0, fifteen: 0.0 });
        let rate = |b: f64| if b >= 1e6 { format!("{:.1} MB/s", b / 1e6) } else { format!("{:.0} KB/s", b / 1e3) };
        let gib = |m: f64| format!("{:.1} GiB", m / 1024.0);
        let mut note = if cfg!(target_os = "macos") {
            "Memory counts what the OS treats as used (app + wired + compressed); the grey cell is the part no process RSS explains. Swap is split by each process's compressed memory (approximate).".to_string()
        } else {
            "Memory counts total minus available; the grey cell is kernel/cache no process RSS explains.".to_string()
        };
        if !cfg!(target_os = "macos") {
            note += " Per-process network is only available on macOS.";
        }

        json!({
            "ts": sh("date", &["+%F %T"]).trim(), "ncpu": ncpu as usize, "scan": scan_info,
            "load": format!("{:.1} {:.1} {:.1}", la.one, la.five, la.fifteen), "note": note,
            "resources": [
                res("cpu", "CPU", cpu_pct, ncpu * 100.0, cpu_g),
                res("mem", "Memory", mem_pct, mem_total, mem_g),
                res("swap", "Swap", swap_pct, swap_total, swap_g),
                res("disk", "Disk I/O", disk_pct, self.disk_bps, disk_g),
                res("net", "Network", net_pct, 2.0 * self.net_bps_dir, net_g),
                res("space", "Disk space", space_pct, sp_total, space_groups),
            ],
            "gauges": [
                {"id": "cpu", "name": "CPU", "pct": cpu_pct, "detail": format!("{:.0}% of {:.0}%", cpu_pct * ncpu, ncpu * 100.0)},
                {"id": "mem", "name": "Memory", "pct": mem_pct, "detail": format!("{} of {}", gib(used.max(rss_pct / 100.0 * mem_total)), gib(mem_total))},
                {"id": "swap", "name": "Swap", "pct": swap_pct, "detail": format!("{} of {}", gib(swap_used), gib(swap_total))},
                {"id": "disk", "name": "Disk I/O", "pct": disk_pct, "detail": format!("{} of {}", rate(disk_pct / 100.0 * self.disk_bps), rate(self.disk_bps))},
                {"id": "net", "name": "Network", "pct": net_pct, "detail": format!("{} of {}", rate(net_pct / 100.0 * 2.0 * self.net_bps_dir), rate(2.0 * self.net_bps_dir))},
                {"id": "space", "name": "Disk space", "pct": space_pct, "detail": format!("{:.0} GB of {:.0} GB", sp_used / 1e9, sp_total / 1e9)},
            ],
        })
        .to_string()
    }
}

/// Refresh per-process compressed memory every 10 s from `top` (macOS): "2802M", "13K", "0B", "1.5G".
fn spawn_cmprs(map: CmprsMap) {
    if !cfg!(target_os = "macos") {
        return;
    }
    thread::spawn(move || loop {
        wait_awake();
        let out = sh("nice", &["top", "-l", "1", "-o", "cmprs", "-n", "150", "-stats", "pid,cmprs"]);
        let mut cur = HashMap::new();
        for line in out.lines() {
            let mut it = line.split_whitespace();
            let (Some(p), Some(v)) = (it.next().and_then(|p| p.parse::<u32>().ok()), it.next()) else { continue };
            let v = v.trim_end_matches(['+', '-']);
            let (num, unit) = v.split_at(v.len().saturating_sub(1));
            let mult = match unit { "K" => 1e3, "M" => 1e6, "G" => 1e9, "B" => 1.0, _ => continue };
            if let Ok(n) = num.parse::<f64>() { cur.insert(p, n * mult); }
        }
        if !cur.is_empty() { *map.lock().unwrap() = cur; }
        thread::sleep(Duration::from_secs(10));
    });
}

/// Stream `nettop` deltas into `map` (macOS). The first block is cumulative, so it is skipped.
fn spawn_nettop(map: NetMap, secs: u64) {
    if !cfg!(target_os = "macos") {
        return;
    }
    thread::spawn(move || loop {
        wait_awake();
        let child = Command::new("nettop").args(["-P", "-d", "-s", &secs.to_string(), "-L", "0", "-J", "bytes_in,bytes_out", "-x"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
        let Ok(mut child) = child else { return };
        let out = BufReader::new(child.stdout.take().unwrap());
        let (mut blocks, mut cur): (u32, HashMap<u32, (String, f64, f64)>) = (0, HashMap::new());
        for line in out.lines().map_while(Result::ok) {
            if line.starts_with(',') {
                if !awake() { break; } // everyone left: stop the stream (it restarts on the next viewer)
                if blocks >= 2 {
                    *map.lock().unwrap() = std::mem::take(&mut cur);
                }
                cur.clear();
                blocks += 1;
            } else {
                let f: Vec<&str> = line.split(',').collect();
                if f.len() >= 3 {
                    if let Some((name, pid)) = f[0].rsplit_once('.') {
                        if let (Ok(pid), Ok(i), Ok(o)) = (pid.parse::<u32>(), f[1].parse::<f64>(), f[2].parse::<f64>()) {
                            cur.insert(pid, (name.to_string(), i / secs as f64, o / secs as f64));
                        }
                    }
                }
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        map.lock().unwrap().clear();
    });
}

fn handle(s: TcpStream, shared: Arc<Shared>) {
    // Peek (don't consume) the request head so a WebSocket upgrade can be handed to tungstenite intact.
    let mut buf = [0u8; 4096];
    let mut head = String::new();
    for _ in 0..40 {
        let n = s.peek(&mut buf).unwrap_or(0);
        head = String::from_utf8_lossy(&buf[..n]).into_owned();
        if head.contains("\r\n\r\n") || n == 0 {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let path = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/").split('?').next().unwrap_or("/").to_string();
    let is_ws = head.to_ascii_lowercase().contains("upgrade: websocket");
    if is_ws && path.ends_with("/ws") {
        return serve_ws(s, shared);
    }
    let mut s = s;
    let _ = s.read(&mut buf); // consume the request
    let (ctype, body) = match path.as_str() {
        "/data.json" => { LAST_HTTP.store(unix_secs(), Relaxed); ("application/json", shared.snap.lock().unwrap().1.clone()) }
        "/" | "/index.html" => ("text/html; charset=utf-8", INDEX.to_string()),
        _ => {
            let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            return;
        }
    };
    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
}

fn serve_ws(s: TcpStream, shared: Arc<Shared>) {
    let _ = s.set_nodelay(true);
    let Ok(mut ws) = accept(s) else { return };
    let _ = ws.get_ref().set_read_timeout(Some(Duration::from_millis(5)));
    VIEWERS.fetch_add(1, Relaxed);
    let mut seen = 0u64;
    let (tx, rx) = mpsc::channel::<String>();
    loop {
        while let Ok(m) = rx.try_recv() {
            if ws.send(Message::text(m)).is_err() { VIEWERS.fetch_sub(1, Relaxed); return; }
        }
        let msg = {
            let mut g = shared.snap.lock().unwrap();
            if g.0 == seen {
                g = shared.cv.wait_timeout(g, Duration::from_millis(250)).unwrap().0;
            }
            if g.0 != seen { seen = g.0; Some(g.1.clone()) } else { None }
        };
        if let Some(m) = msg {
            if ws.send(Message::text(m)).is_err() {
                break;
            }
        }
        // read side: answers pings and notices the browser closing
        match ws.read() {
            Ok(Message::Close(_)) => break,
            Ok(Message::Text(t)) => {
                // {"scan": "/abs/path"}: on-demand folder breakdown (du depth 2), answered when done
                if let Some(path) = serde_json::from_str::<Value>(t.as_str()).ok().and_then(|v| v["scan"].as_str().map(String::from)) {
                    let p = std::path::Path::new(&path);
                    let ok = p.is_absolute() && p.is_dir() && !p.components().any(|c| matches!(c, std::path::Component::ParentDir));
                    if ok && shared.scans.fetch_add(1, Relaxed) < 3 {
                        let (tx, sh2) = (tx.clone(), shared.clone());
                        thread::spawn(move || {
                            let t0 = Instant::now();
                            // partial totals go out every few seconds so the page fills in while a big folder is walked
                            let (ptx, ppath) = (tx.clone(), path.clone());
                            let partial = move |entries: Vec<(String, u64)>| { let _ = ptx.send(json!({"dir": {"path": ppath, "entries": entries, "partial": true}}).to_string()); };
                            let entries = fast_du(&path, 2, DU_TIMEOUT, Some(&partial));
                            sh2.scans.fetch_sub(1, Relaxed);
                            let _ = tx.send(json!({"dir": {"path": path, "entries": entries, "ms": t0.elapsed().as_millis() as u64}}).to_string());
                        });
                    } else {
                        if ok { shared.scans.fetch_sub(1, Relaxed); }
                        let _ = tx.send(json!({"dir": {"path": path, "entries": [], "error": if ok { "busy" } else { "bad path" }}}).to_string());
                    }
                }
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
    }
    VIEWERS.fetch_sub(1, Relaxed);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let opt = |k: &str, d: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned().unwrap_or(d.to_string());
    let (port, bind) = (opt("--port", "5251"), opt("--bind", "127.0.0.1"));
    let interval_s: f64 = opt("--interval", "1").parse().unwrap_or(1.0);
    let interval = Duration::from_secs_f64(interval_s);
    let disk_bps = opt("--disk-mbps", "3000").parse::<f64>().unwrap_or(3000.0) * 1e6;
    let net_bps_dir = opt("--net-mbps", "1000").parse::<f64>().unwrap_or(1000.0) * 1e6 / 8.0;

    let scan: Arc<Mutex<ScanState>> = Arc::new(Mutex::new(ScanState::default()));
    let scan_root = opt("--scan-root", if cfg!(target_os = "macos") { "/System/Volumes/Data" } else { "/" });
    let scan_every = Duration::from_secs_f64(opt("--scan-minutes", "30").parse::<f64>().unwrap_or(30.0) * 60.0);
    if opt("--scan", "on") != "off" {
        spawn_scanner(scan.clone(), scan_root, scan_every);
    }
    let net: NetMap = Arc::new(Mutex::new(HashMap::new()));
    spawn_nettop(net.clone(), interval_s.round().max(1.0) as u64);
    let cmprs: CmprsMap = Arc::new(Mutex::new(HashMap::new()));
    spawn_cmprs(cmprs.clone());
    let shared = Arc::new(Shared { snap: Mutex::new((0, "{}".into())), cv: Condvar::new(), scans: AtomicUsize::new(0) });
    let mut sp = Sampler { sys: System::new().expect("sysinfo"), disks: Disks::new_with_refreshed_list().expect("disks"), last: Instant::now(), tick: 0, models: vec![], net, cmprs, scan, disk_bps, net_bps_dir };
    sp.sys.refresh_processes(ProcessesToUpdate::All, true);
    thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    let first = sp.snapshot();
    *shared.snap.lock().unwrap() = (1, first);

    let sampler = shared.clone();
    thread::spawn(move || loop {
        if !awake() {
            wait_awake();
            // waking up: the CPU/disk counters span the whole nap, so take a fresh baseline first
            sp.sys.refresh_processes(ProcessesToUpdate::All, true);
            sp.last = Instant::now();
        }
        thread::sleep(interval);
        let j = sp.snapshot();
        let mut g = sampler.snap.lock().unwrap();
        *g = (g.0 + 1, j);
        sampler.cv.notify_all();
    });

    let l = TcpListener::bind(format!("{bind}:{port}")).expect("bind");
    eprintln!("proc-treemap on http://{bind}:{port}/  (every {interval:?}; disk ceiling {:.0} MB/s, net {:.0} Mbit/s per direction)", disk_bps / 1e6, net_bps_dir * 8.0 / 1e6);
    for s in l.incoming().flatten() {
        let sh_ = shared.clone();
        thread::spawn(move || handle(s, sh_));
    }
}
