//! proc-treemap: serves the treemap page and streams process snapshots over SSE.
//!
//!   proc-treemap [--port 5251] [--interval 1] [--bind 127.0.0.1]
//!
//! GET /            page (embedded assets/index.html)
//! GET /events      text/event-stream, one JSON snapshot per interval
//! GET /data.json   latest snapshot (also what the page falls back to)
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

const INDEX: &str = include_str!("../../assets/index.html");
const ALIASES: [(&str, &str); 5] = [
    ("Chrome", "Google Chrome"),
    ("ChatGPT", "ChatGPT"),
    ("OrbStack", "OrbStack"),
    ("com.docker.virtualization", "OrbStack"),
    ("Virtualization.VirtualMachine", "OrbStack"),
];

struct Shared {
    snap: Mutex<(u64, String)>, // (sequence, json)
    cv: Condvar,
    clients: AtomicUsize,
}

fn sh(cmd: &str, args: &[&str]) -> String {
    Command::new(cmd).args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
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

fn tree(procs: &[(String, String, f64, f64)], cpu: bool, extra: Vec<Value>) -> Value {
    let floor = if cpu { 5.0 } else { 20.0 };
    let mut groups: HashMap<&str, Vec<(String, f64)>> = HashMap::new();
    for (app, label, c, m) in procs {
        let v = if cpu { *c } else { *m };
        if v > 0.0 {
            groups.entry(app).or_default().push((label.clone(), v));
        }
    }
    let mut kids: Vec<Value> = groups
        .into_iter()
        .map(|(app, mut v)| {
            v.sort_by(|a, b| b.1.total_cmp(&a.1));
            let mut cells: Vec<Value> = v.iter().filter(|x| x.1 >= floor).map(|x| json!({"name": x.0, "value": x.1})).collect();
            let small: Vec<_> = v.iter().filter(|x| x.1 < floor).collect();
            if !small.is_empty() {
                cells.push(json!({"name": format!("{} small procs", small.len()), "value": small.iter().map(|x| x.1).sum::<f64>()}));
            }
            json!({"name": app, "children": cells})
        })
        .collect();
    kids.extend(extra);
    json!({"name": "root", "children": kids})
}

/// (mem_total, swap_total, swap_used, [(label, MiB)], note) in MiB
fn memory(sys: &System, rss_mib: f64) -> (f64, f64, f64, Vec<(String, f64)>, String) {
    let mem_total = sys.total_memory() as f64 / 1048576.0;
    let (swap_total, swap_used) = (sys.total_swap() as f64 / 1048576.0, sys.used_swap() as f64 / 1048576.0);
    let mut note;
    let mut extra: Vec<(String, f64)>;
    if cfg!(target_os = "macos") {
        let page: f64 = sh("sysctl", &["-n", "hw.pagesize"]).trim().parse().unwrap_or(16384.0);
        let vs = sh("vm_stat", &[]);
        let get = |k: &str| -> f64 {
            vs.lines().find(|l| l.contains(k)).and_then(|l| l.rsplit(':').next()).and_then(|v| v.trim().trim_end_matches('.').parse::<f64>().ok()).unwrap_or(0.0) * page / 1048576.0
        };
        extra = vec![("wired".into(), get("Pages wired down")), ("compressor".into(), get("Pages occupied by compressor"))];
        note = "Grey blocks are not any process's RSS. Wired = kernel + GPU/Metal (e.g. loaded model weights); compressor = compressed pages.".to_string();
    } else {
        let used = mem_total - sys.available_memory() as f64 / 1048576.0;
        extra = vec![("kernel/cache".into(), (used - rss_mib).max(0.0))];
        note = "Grey block = kernel, slab and page cache, which no process's RSS accounts for.".to_string();
    }
    // Models loaded in ollama live in wired/GPU memory, not in RSS.
    let models: Vec<String> = sh("ollama", &["ps"]).lines().skip(1).filter_map(|l| l.split_whitespace().next().map(String::from)).collect();
    if !models.is_empty() {
        extra[0].0 += &format!(" (incl. ollama: {})", models.join(", "));
        note += &format!(" Ollama currently has {} loaded.", models.join(", "));
    }
    (mem_total, swap_total, swap_used, extra, note)
}

fn snapshot(sys: &mut System) -> String {
    sys.refresh_memory();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::everything());
    let mut procs = Vec::new();
    for (pid, p) in sys.processes() {
        let name = p.name().to_string_lossy().into_owned();
        let path = p.exe().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
        let app = app_of(&path, &name);
        let exe = path.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(&name);
        let exe: String = exe.chars().take(40).collect();
        procs.push((app, format!("{} [{}]", exe, pid.as_u32()), p.cpu_usage() as f64, p.memory() as f64 / 1048576.0));
    }
    let rss: f64 = procs.iter().map(|p| p.3).sum();
    let cpu_total: f64 = procs.iter().map(|p| p.2).sum();
    let (mem_total, swap_total, swap_used, extra, note) = memory(sys, rss);
    let mem_extra = extra.iter().map(|(l, m)| json!({"name": l, "children": [{"name": l, "value": m}], "special": 1})).collect();
    let la = System::load_average().unwrap_or(sysinfo::LoadAvg { one: 0.0, five: 0.0, fifteen: 0.0 });
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    json!({
        "cpu": tree(&procs, true, vec![]), "mem": tree(&procs, false, mem_extra),
        "ts": sh("date", &["+%F %T"]).trim(), "epoch": ts,
        "ncpu": thread::available_parallelism().map(|n| n.get()).unwrap_or(1), "mem_total": mem_total, "swap_total": swap_total, "swap_used": swap_used,
        "load": format!("{:.1} {:.1} {:.1}", la.one, la.five, la.fifteen),
        "extra": extra.iter().map(|(l, m)| json!({"label": l, "mib": m})).collect::<Vec<_>>(),
        "rss": rss, "cpu_total": cpu_total, "note": note,
    })
    .to_string()
}

fn handle(mut s: TcpStream, sh_: Arc<Shared>) {
    let mut line = String::new();
    if BufReader::new(&s).read_line(&mut line).is_err() {
        return;
    }
    let path = line.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("/").to_string();
    let _ = s.set_nodelay(true);
    match path.as_str() {
        "/events" => {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nX-Accel-Buffering: no\r\nConnection: keep-alive\r\n\r\n");
            sh_.clients.fetch_add(1, Relaxed);
            let mut seen = 0;
            loop {
                let mut g = sh_.snap.lock().unwrap();
                while g.0 == seen {
                    g = sh_.cv.wait_timeout(g, Duration::from_secs(15)).unwrap().0;
                    if g.0 == seen {
                        // keep-alive comment; also detects closed peers
                        drop(g);
                        if s.write_all(b": ping\n\n").is_err() { sh_.clients.fetch_sub(1, Relaxed); return; }
                        g = sh_.snap.lock().unwrap();
                    }
                }
                seen = g.0;
                let msg = format!("data: {}\n\n", g.1);
                drop(g);
                if s.write_all(msg.as_bytes()).is_err() {
                    break;
                }
            }
            sh_.clients.fetch_sub(1, Relaxed);
        }
        "/data.json" => {
            let body = sh_.snap.lock().unwrap().1.clone();
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
        }
        "/" | "/index.html" => {
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", INDEX.len(), INDEX);
        }
        _ => {
            let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let opt = |k: &str, d: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned().unwrap_or(d.to_string());
    let (port, bind) = (opt("--port", "5251"), opt("--bind", "127.0.0.1"));
    let interval = Duration::from_secs_f64(opt("--interval", "1").parse().unwrap_or(2.0));

    let shared = Arc::new(Shared { snap: Mutex::new((0, "{}".into())), cv: Condvar::new(), clients: AtomicUsize::new(0) });
    let mut sys = System::new().expect("sysinfo");
    let first = { sys.refresh_processes(ProcessesToUpdate::All, true); thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL); snapshot(&mut sys) };
    *shared.snap.lock().unwrap() = (1, first);

    let sampler = shared.clone();
    thread::spawn(move || loop {
        thread::sleep(interval);
        let j = snapshot(&mut sys);
        let mut g = sampler.snap.lock().unwrap();
        *g = (g.0 + 1, j);
        sampler.cv.notify_all();
    });

    let l = TcpListener::bind(format!("{bind}:{port}")).expect("bind");
    eprintln!("proc-treemap on http://{bind}:{port}/  (every {interval:?})");
    for s in l.incoming().flatten() {
        let sh_ = shared.clone();
        thread::spawn(move || handle(s, sh_));
    }
}
