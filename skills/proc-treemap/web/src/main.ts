import "./style.css";
import * as d3 from "d3";

type Leaf = { name: string; value: number; lv?: number; path?: string };
type Group = { name: string; special?: number; idle?: number; tv?: number; path?: string; members?: string; children: Leaf[] };
type Resource = { id: string; name: string; pct: number; cap: number; children: Group[] };
type Gauge = { id: string; name: string; pct: number; detail: string };
type Snap = { scan?: { root: string; done: number; total: number }; ts: string; ncpu: number; load: string; note: string; resources: Resource[]; gauges: Gauge[] };

const $ = (id: string) => document.getElementById(id)!;
const sev = (p: number) => (p >= 90 ? "var(--crit)" : p >= 70 ? "var(--warn)" : "var(--ok)");
const sevHex = (p: number) => (p >= 90 ? "#d63a2f" : p >= 70 ? "#e0a100" : "#2e9e5b");
// Transition length in ms (default 0.7 s: quick, because the layout itself is kept stable); override with ?anim=<ms>.
const ANIM = Number(new URLSearchParams(location.search).get("anim")) || 700;
const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;
const clean = (n: string) => n.replace(/ \[\d+\]$/, "");

// Every value is "% of that resource's capacity", so one area scale fits all four resources.
// To show native units we convert back with the resource's capacity.
const fmtBytes = (b: number) => (b >= 1e9 ? (b / 1e9).toFixed(1) + " GB/s" : b >= 1e6 ? (b / 1e6).toFixed(1) + " MB/s" : (b / 1e3).toFixed(0) + " KB/s");
const fmtMem = (m: number) => (m >= 1024 ? (m / 1024).toFixed(1) + " GiB" : m.toFixed(0) + " MiB");
const native = (id: string, pct: number, cap: number) => {
  const v = (pct / 100) * cap;
  return id === "cpu" ? (v / 100).toFixed(2) + " cores" : id === "mem" || id === "swap" ? fmtMem(v) : id === "space" ? (v / 1e9).toFixed(0) + " GB" : fmtBytes(v);
};

const palette = [...d3.schemeTableau10, "#6c7a89", "#a0522d"];
const IDLE_BG = "repeating-linear-gradient(45deg,rgba(128,128,128,.30) 0 6px,rgba(128,128,128,.16) 6px 12px)";
const appColor = new Map<string, string>();
const colorOf = (app: string, special?: number) => {
  if (special) return "#555";
  if (!appColor.has(app)) appColor.set(app, palette[appColor.size % palette.length]);
  return appColor.get(app)!;
};

function drawGauges(gs: Gauge[]) {
  const sel = d3.select($("gauges")).selectAll<HTMLDivElement, Gauge>("div.gauge").data(gs, (g) => g.id);
  const enter = sel.enter().append("div").attr("class", "gauge");
  enter.html(`<div class="row"><span class="nm"></span><span class="pc"></span></div><div class="bar"><div class="fill"></div></div><small></small>`);
  enter.merge(sel as any).each(function (g: Gauge) {
    const e = d3.select(this);
    e.select(".nm").text(g.name);
    e.select(".pc").text(g.pct.toFixed(g.pct < 10 ? 1 : 0) + "%").style("color", sev(g.pct));
    e.select<HTMLElement>(".fill").style("width", Math.min(100, g.pct) + "%").style("background-color", sev(g.pct));
    e.select("small").text(g.detail + (g.id === "space" ? "  · click to dig into folders" : ""));
    e.classed("clk", g.id === "space").on("click", g.id === "space" ? () => enterDir(last?.scan?.root ?? "/") : null);
  });
}


// ---- stable layout ---------------------------------------------------------------------------
// Raw per-second values are noisy; sorting by them every tick reshuffles the whole map. So values
// are smoothed (EMA), vanished cells decay instead of popping out, and sibling order only changes
// when a cell is clearly (30%) bigger than the one before it.
const ALPHA = 0.15, HYST = 1.3;
// Apps under FOLD_IN % of a resource merge into one "other small" cell (and only leave it above
// FOLD_OUT), so the long tail of tiny cells can't jitter the layout.
const FOLD_IN = 0.35, FOLD_OUT = 0.55;
const folded = new Set<string>();
const hist = new Map<string, number[]>(); // key -> recent samples, for the line charts
const HIST_MAX = 180;
const OPTS: Record<string, boolean> = { idle: false, swap: false, space: false };
try { Object.assign(OPTS, JSON.parse(localStorage.getItem("proc-treemap-opts") || "{}")); } catch {}
// Area snapping with hysteresis: a block's area is its value rounded to a step on a log scale, and only
// moves to another step once the value is clearly (HYST of a step) past it, so a value hovering at a
// boundary can't flip back and forth. Resource blocks use coarse x2 steps (Disk I/O and Network are
// bursty), apps x2; leaves are scaled proportionally inside their app so they never move the app.
const MIN_SHARE = 0.07; // every visible resource block gets at least this share of the map
const levels = new Map<string, number>();
function snap(key: string, total: number, step: number, hyst = 0.7): number {
  const x = Math.log(Math.max(total, 1e-6)) / Math.log(step), cur = levels.get(key);
  const lvl = cur === undefined || Math.abs(x - cur) > hyst ? Math.round(x) : cur;
  levels.set(key, lvl);
  return Math.pow(step, lvl);
}
const ema = new Map<string, number>();
const metaAll = new Map<string, { rid: string; app: string; name: string; special?: number; path?: string; gpath?: string }>();
const orders = new Map<string, string[]>();
const normName = (n: string) => n.replace(/^\d+ small procs$/, "small procs");

function stableOrder(pk: string, items: Map<string, number>): string[] {
  const prev = (orders.get(pk) ?? []).filter((n) => items.has(n));
  const known = new Set(prev);
  const list = prev.concat([...items.keys()].filter((n) => !known.has(n)));
  for (let pass = 0, swapped = true; swapped && pass < list.length; pass++) {
    swapped = false;
    for (let i = 1; i < list.length; i++) {
      if (items.get(list[i])! > items.get(list[i - 1])! * HYST) { [list[i - 1], list[i]] = [list[i], list[i - 1]]; swapped = true; }
    }
  }
  orders.set(pk, list);
  return list;
}

function stabilize(S: Snap): Resource[] {
  const seen = new Set<string>();
  for (const r of S.resources) for (const g of r.children) {
    if (g.idle) continue;
    for (const l of g.children) {
      const name = normName(l.name), key = `${r.id}\u0001${g.name}\u0001${name}`;
      const prev = ema.get(key);
      ema.set(key, prev === undefined ? l.value : prev + (l.value - prev) * ALPHA);
      metaAll.set(key, { rid: r.id, app: g.name, name, special: g.special, path: l.path, gpath: g.path });
      seen.add(key);
    }
  }
  for (const [key, v] of ema) if (!seen.has(key)) { const nv = v * (1 - ALPHA); if (nv < 0.01) { ema.delete(key); metaAll.delete(key); } else ema.set(key, nv); }
  return S.resources.map((r) => {
    const byApp = new Map<string, Map<string, number>>(), special = new Map<string, number | undefined>(), gpaths = new Map<string, string | undefined>(), lpaths = new Map<string, string | undefined>();
    for (const [key, v] of ema) {
      const m = metaAll.get(key)!; if (m.rid !== r.id) continue;
      if (!byApp.has(m.app)) byApp.set(m.app, new Map());
      byApp.get(m.app)!.set(m.name, v); special.set(m.app, m.special); gpaths.set(m.app, m.gpath); lpaths.set(`${m.app}\u0001${m.name}`, m.path);
    }
    const appTotals = new Map([...byApp].map(([a, items]) => [a, [...items.values()].reduce((x, y) => x + y, 0)]));
    let smallSum = 0;
    const smallList: [string, number][] = [];
    for (const [app, t] of [...appTotals]) {
      const k = r.id + "/" + app, now = special.get(app) ? false : folded.has(k) ? t < FOLD_OUT : t < FOLD_IN;
      if (now) { folded.add(k); smallSum += t; smallList.push([app, t]); appTotals.delete(app); byApp.delete(app); } else folded.delete(k);
    }
    if (smallSum > 0) { byApp.set("other small", new Map([["other small", smallSum]])); appTotals.set("other small", smallSum); special.set("other small", 1); }
    let used = 0;
    const children: Group[] = stableOrder(r.id, appTotals).map((app) => {
      const items = byApp.get(app)!;
      const leaves = stableOrder(`${r.id}/${app}`, items).map((name) => { used += items.get(name)!; return { name, value: items.get(name)!, path: lpaths.get(`${app}\u0001${name}`) }; });
      const members = app === "other small" ? smallList.sort((a, b) => b[1] - a[1]).slice(0, 25).map(([n, v]) => `${n} ${v.toFixed(2)}%`).join("\n") + (smallList.length > 25 ? `\n… and ${smallList.length - 25} more` : "") : undefined;
      return { name: app, special: special.get(app), tv: appTotals.get(app)!, path: gpaths.get(app), members, children: leaves };
    });
    const idle = Math.max(0, 100 - used);
    if (idle > 0) children.push({ name: "idle", idle: 1, tv: idle, children: [{ name: "idle", value: idle }] });
    return { ...r, children };
  });
}

const view = (full: Resource[]) => full
  .filter((r) => (r.id !== "swap" || OPTS.swap) && (r.id !== "space" || OPTS.space))
  .map((r) => ({ ...r, children: r.children.filter((g) => OPTS.idle || !g.idle) }))
  .filter((r) => r.children.length);

function record(S: Snap, full: Resource[]) {
  const alive = new Set<string>();
  const push = (k: string, v: number) => { alive.add(k); const a = hist.get(k) ?? []; a.push(v); if (a.length > HIST_MAX) a.shift(); hist.set(k, a); };
  for (const r of S.resources) push("r:" + r.id, r.pct);
  for (const r of full) for (const g of r.children) if (!g.idle) push(`a:${r.id}/${g.name}`, g.tv ?? 0);
  for (const k of hist.keys()) if (!alive.has(k)) hist.delete(k);
}

// Which cells get a line chart: resource headers and app blocks that are big enough.
type Spark = { hs: number[]; max: number; x: number; y: number; w: number; h: number };
function sparkFor(d: any): Spark | null {
  const w = d.x1 - d.x0, h = d.y1 - d.y0;
  if (d.depth === 1) {
    const hs = hist.get("r:" + d.data.id);
    return w >= 300 && h >= 60 && hs && hs.length > 3 ? { hs, max: 100, x: d.x1 - 158, y: d.y0 + 2, w: 150, h: 16 } : null;
  }
  if (d.depth === 2 && !d.data.idle && d.parent.data.id !== "space" && w >= 170 && h >= 90) {
    const hs = hist.get(`a:${d.parent.data.id}/${d.data.name}`);
    if (!hs || hs.length <= 3) return null;
    const sh = Math.min(64, h * 0.4);
    return { hs, max: Math.max(...hs) * 1.15 || 1, x: d.x0 + 4, y: d.y1 - sh - 4, w: w - 8, h: sh };
  }
  return null;
}

// Cells are keyed by resource/app/process, so each keeps its identity between frames and animates
// to its new position. Samples arrive ~1/s and each animation lasts ANIM ms (0.7 s default).
function drawTreemap(S: Snap, R: Resource[], dur: number) {
  const el = $("tm");
  const W = el.clientWidth, H = el.clientHeight;
  const root = {
    name: "root",
    children: ((): any[] => {
      // pass 1: snapped area per resource; pass 2: nobody gets less than MIN_SHARE of the total, so a
      // quiet Disk I/O or Network block stays visible (its label still shows the true percentage)
      const prep = R.map((r) => {
        const apps = r.children.map((g) => { const t = g.children.reduce((b, l) => b + l.value, 0); return { g, k: t > 0 ? snap(`a:${r.id}/${g.name}`, t, 2, 0.8) / t : 0 }; });
        const tot = apps.reduce((a, x) => a + x.k * x.g.children.reduce((b, l) => b + l.value, 0), 0);
        return { r, apps, tot, area: tot > 0 ? snap("r:" + r.id, tot, 2) : 0 };
      });
      const floor = MIN_SHARE * prep.reduce((a, p) => a + p.area, 0);
      return prep.map(({ r, apps, tot, area }) => {
        const kr = tot > 0 ? Math.max(area, floor) / tot : 1;
        return { ...r, kind: "r", children: apps.map(({ g, k }) => ({ ...g, kind: "a", rid: r.id, children: g.children.map((l) => ({ ...l, lv: l.value * k * kr, kind: "p", rid: r.id })) })) };
      });
    })(),
  };
  const h = d3.hierarchy<any>(root).sum((d) => d.lv ?? 0); // snapped area (see snap()); no sort: sibling order comes from stabilize()
  const big = (d: any) => d.x1 - d.x0 > 70 && d.y1 - d.y0 > 36;
  d3.treemap<any>().size([W, H]).tile(d3.treemapSquarify).round(false).paddingInner(1)
    .paddingTop((d) => (d.depth === 1 ? (d.y1 - d.y0 > 40 ? 20 : 3) : d.depth === 2 && big(d) ? 14 : 0))
    .paddingLeft((d) => (d.depth === 1 ? 3 : 0)).paddingRight((d) => (d.depth === 1 ? 3 : 0)).paddingBottom((d) => (d.depth === 1 ? 3 : 0))(h);

  const nodes = h.descendants().filter((d) => d.depth > 0);
  const rid = (d: any) => (d.depth === 1 ? d.data.id : d.data.rid);
  const key = (d: any) => (d.depth === 1 ? "r:" + d.data.id : d.depth === 2 ? `a:${d.data.rid}/${d.data.name}` : `p:${d.data.rid}/${d.parent.data.name}/${d.data.name}`);
  const bg = (d: any) => {
    if (d.depth === 1) return sevHex(d.data.pct);
    if (d.data.idle || d.parent.data.idle) return IDLE_BG;
    const app = d.depth === 2 ? d : d.parent;
    const c = d3.color(colorOf(app.data.name, app.data.special))!;
    return d.depth === 2 ? c.formatHex() : (c as d3.RGBColor).darker(Math.min(app.children!.indexOf(d), 6) * 0.12).formatHex();
  };
  const cap = (d: any) => S.resources.find((r) => r.id === rid(d))!.cap;
  const text = (d: any) => {
    const w = d.x1 - d.x0, hh = d.y1 - d.y0;
    if (d.depth === 1) return hh > 40 && w > 90 ? `${d.data.name}  ${d.data.pct.toFixed(d.data.pct < 10 ? 1 : 0)}%  ·  ${native(d.data.id, d.data.pct, d.data.cap)}` : "";
    if (d.depth === 2) return big(d) && !d.data.idle ? clean(d.data.name) : "";
    return w > 46 && hh > 26 ? clean(d.data.name) + "\n" + native(rid(d), d.data.value, cap(d)) : "";
  };
  const t = d3.transition().duration(reduce ? 0 : dur).ease(d3.easeLinear);
  const geo = (s: any) => s.style("left", (d: any) => d.x0 + "px").style("top", (d: any) => d.y0 + "px")
    .style("width", (d: any) => Math.max(0, d.x1 - d.x0) + "px").style("height", (d: any) => Math.max(0, d.y1 - d.y0) + "px").style("background", bg);
  d3.select(el).selectAll<HTMLDivElement, any>("div.n").data(nodes, key).join(
    (enter) => { const e = enter.append("div").attr("class", (d: any) => "n " + ["", "r", "a", "p"][d.depth] + (d.data.idle || d.parent?.data.idle ? " idle" : "") + (rid(d) === "space" ? " clk" : "")).style("opacity", 0); e.append("div").attr("class", "lbl"); geo(e); e.transition(t).style("opacity", 1); return e; },
    (update) => { update.transition(t).call(geo); return update; },
    (exit) => exit.transition(t).style("opacity", 0).remove(),
  ).order().attr("title", (d: any) => { const v = d.depth === 1 ? d.data.pct : d.depth === 2 ? d.data.tv : d.data.value; const mem = (d.depth === 3 ? d.parent.data.members : d.data.members) as string | undefined; return `${clean(d.data.name)} — ${v.toFixed(2)}% of ${S.resources.find((r) => r.id === rid(d))!.name}` + (mem ? `\nmerged apps:\n${mem}` : ""); }).select(".lbl").text(text);

  // line charts: one overlay layer, so they sit above the cells; viewBox scaling keeps them glued to
  // their cell while it moves
  const specs = nodes.map((d) => ({ d, sp: sparkFor(d) })).filter((x): x is { d: any; sp: Spark } => !!x.sp);
  const pos = (s: any) => s.style("left", (x: any) => x.sp.x + "px").style("top", (x: any) => x.sp.y + "px").style("width", (x: any) => x.sp.w + "px").style("height", (x: any) => x.sp.h + "px");
  d3.select($("sp")).selectAll<HTMLDivElement, any>("div.sp").data(specs, (x: any) => key(x.d)).join(
    (enter) => { const e = enter.append("div").attr("class", "sp"); e.html('<svg viewBox="0 0 100 40" preserveAspectRatio="none"><path class="ar"/><path class="ln"/></svg>'); pos(e); return e; },
    (update) => { update.transition(t).call(pos); return update; },
    (exit) => exit.remove(),
  ).each(function (x: any) {
    const n = x.sp.hs.length, pts = x.sp.hs.map((v: number, i: number) => `${((i / (n - 1)) * 100).toFixed(2)},${(39 - Math.min(1, v / x.sp.max) * 37).toFixed(2)}`);
    this.querySelector(".ln")!.setAttribute("d", "M" + pts.join("L"));
    this.querySelector(".ar")!.setAttribute("d", `M0,40L${pts.join("L")}L100,40Z`);
  });
}

// ---- disk space: drill into folders ----------------------------------------------------------
// The server scans slowly in the background for the main view; clicking a disk-space cell asks it
// (over the same WebSocket) for a `du` of that folder, two levels deep, and shows it here.
type Entry = [string, number];
const dirCache = new Map<string, Entry[]>();
let dirPath: string | null = null, sock: WebSocket | undefined, dirPartial = false;
const fmtKB = (kb: number) => (kb >= 1048576 ? (kb / 1048576).toFixed(1) + " GB" : kb >= 1024 ? (kb / 1024).toFixed(0) + " MB" : kb + " KB");
const parentOf = (p: string) => p.slice(0, p.lastIndexOf("/")) || "/";
const baseOf = (p: string) => p.slice(p.lastIndexOf("/") + 1) || p;

function crumbs(path: string) {
  const root = last?.scan?.root ?? "/", el = $("crumbs");
  el.hidden = false; el.textContent = "";
  const add = (label: string, go: () => void) => { if (el.childNodes.length) el.append(Object.assign(document.createElement("span"), { textContent: "›" })); const b = document.createElement("button"); b.textContent = label; b.onclick = go; el.append(b); };
  add("◀ Resources", leaveDir);
  add("Disk space", () => enterDir(root));
  let acc = root;
  for (const seg of path.startsWith(root) ? path.slice(root.length).split("/").filter(Boolean) : path.split("/").filter(Boolean)) { acc += (acc.endsWith("/") ? "" : "/") + seg; const a = acc; add(seg, () => enterDir(a)); }
  if (dirPartial && dirPath === path) el.append(Object.assign(document.createElement("span"), { textContent: "  ⏳ still scanning, totals are partial" }));
}
// The root view comes from the server's background scan (already done per folder), not a fresh du.
function rootEntries(S: Snap): Entry[] {
  const r = S.resources.find((x) => x.id === "space"); if (!r || !S.scan) return [];
  const kb = (pct: number) => Math.round((pct / 100) * r.cap / 1024), out: Entry[] = []; let total = 0;
  for (const g of r.children) {
    if (!g.path) continue;
    const gk = kb(g.children.reduce((a, l) => a + l.value, 0)); total += gk; out.push([g.path, gk]);
    for (const l of g.children) if (l.path && l.path !== g.path) out.push([l.path, kb(l.value)]);
  }
  return [[S.scan.root, total] as Entry].concat(out);
}
let scanSeen = -1;
function enterDir(path: string) {
  path = path.replace(/(.)\/$/, "$1"); dirPath = path; dirPartial = false;
  $("tm").hidden = true; $("fm").hidden = false; crumbs(path);
  if (path === last?.scan?.root && last) { dirCache.set(path, rootEntries(last)); scanSeen = last.scan.done; return drawDir(path); }
  if (dirCache.has(path)) return drawDir(path);
  $("fm").innerHTML = `<div class="busy">Scanning ${path} …<br>(du, two levels deep; big folders can take a few minutes)</div>`;
  sock?.send(JSON.stringify({ scan: path }));
}
function leaveDir() { dirPath = null; $("crumbs").hidden = true; $("fm").hidden = true; $("tm").hidden = false; if (last) drawTreemap(last, view(lastFull), 0); }
function drawDir(path: string) {
  const entries = dirCache.get(path) ?? [], el = $("fm");
  const total = entries.find((e) => e[0] === path)?.[1] ?? 0;
  const d1 = entries.filter((e) => parentOf(e[0]) === path && e[0] !== path);
  if (!d1.length && !total) { el.innerHTML = `<div class="busy">Nothing to show here (empty, or no permission).</div>`; return; }
  const kids = d1.map((e) => ({ name: baseOf(e[0]), path: e[0], kb: e[1], children: [] as any[] }));
  for (const e of entries) { const k = kids.find((k) => k.path === parentOf(e[0]) && e[0] !== k.path); if (k) k.children.push({ name: baseOf(e[0]), path: e[0], value: e[1] }); }
  const root: any = { name: path, children: kids.map((k) => { const rest = k.kb - k.children.reduce((a: number, c: any) => a + c.value, 0); const ch = k.children.concat(rest > 0 ? [{ name: "(files)", path: k.path, value: rest }] : []); return { name: k.name, path: k.path, children: ch.length ? ch : [{ name: k.name, path: k.path, value: k.kb }] }; }) };
  const direct = total - d1.reduce((a, e) => a + e[1], 0);
  if (direct > 0) root.children.push({ name: "(files here)", path, children: [{ name: "(files here)", path, value: direct }] });
  el.innerHTML = "";
  const W = el.clientWidth, H = el.clientHeight;
  const h = d3.hierarchy<any>(root).sum((d) => d.value || 0).sort((a, b) => b.value! - a.value!);
  d3.treemap<any>().size([W, H]).tile(d3.treemapSquarify).paddingInner(1).paddingTop((d) => (d.depth === 1 && d.y1 - d.y0 > 36 ? 16 : 0))(h);
  const colors = new Map<string, string>();
  d3.select(el).selectAll("div.n").data(h.descendants().filter((d) => d.depth > 0)).join("div")
    .attr("class", (d) => "n " + (d.depth === 1 ? "a" : "p"))
    .style("left", (d) => d.x0 + "px").style("top", (d) => d.y0 + "px").style("width", (d) => d.x1 - d.x0 + "px").style("height", (d) => d.y1 - d.y0 + "px")
    .style("background", (d) => { const g = d.depth === 1 ? d : d.parent!; if (!colors.has(g.data.name)) colors.set(g.data.name, palette[colors.size % palette.length]); const c = d3.color(colors.get(g.data.name)!)!; return d.depth === 1 ? c.formatHex() : (c as d3.RGBColor).darker(0.25).formatHex(); })
    .attr("title", (d) => `${d.data.path} — ${fmtKB(d.value!)}`)
    .on("click", (_e, d: any) => { if (d.data.path && d.data.path !== path && d.data.name !== "(files)" && d.data.name !== "(files here)") enterDir(d.data.path); })
    .append("div").attr("class", "lbl").text((d) => { const w = d.x1 - d.x0, hh = d.y1 - d.y0; return d.depth === 1 ? (w > 60 && hh > 36 ? `${d.data.name}  ${fmtKB(d.value!)}` : "") : w > 56 && hh > 28 ? `${d.data.name}\n${fmtKB(d.value!)}` : ""; });
}
$("tm").addEventListener("click", (e) => {
  const n = (e.target as HTMLElement).closest(".n.clk") as any;
  if (!n) return;
  const d: any = d3.select(n).datum();
  enterDir(d.data.path ?? last?.scan?.root ?? "/");
});

let last: Snap | undefined, lastFull: Resource[] = [], live = false, first = true;
function render(S: Snap, dur = ANIM) {
  last = S;
  $("ts").textContent = `${live ? "● LIVE" : "Snapshot"} ${S.ts} · ${S.ncpu} cores · load ${S.load}`;
  $("note").textContent = S.note + " Area = % of that resource's capacity; red frame = near its limit.";
  drawGauges(S.gauges);
  lastFull = stabilize(S);
  record(S, lastFull);
  if (dirPath === null) drawTreemap(S, view(lastFull), first ? 0 : dur);
  else if (S.scan && dirPath === S.scan.root && S.scan.done !== scanSeen) { scanSeen = S.scan.done; dirCache.set(dirPath, rootEntries(S)); drawDir(dirPath); }
  first = false;
}
let rt: number;
addEventListener("resize", () => { clearTimeout(rt); rt = window.setTimeout(() => { if (dirPath !== null) drawDir(dirPath); else if (last) drawTreemap(last, view(lastFull), 0); }, 100); });

// Realtime over a WebSocket (same origin, relative to the page so it works under a path prefix);
// reconnects with backoff, and falls back to a one-shot data.json if it never connects.
function connect(retry = 0) {
  const url = new URL("ws", location.href); url.protocol = url.protocol.replace("http", "ws");
  const ws = new WebSocket(url); sock = ws;
  ws.onmessage = (e) => {
    const m = JSON.parse(e.data);
    if (m.dir) { if (m.dir.error) { $("fm").innerHTML = `<div class="busy">Scan refused: ${m.dir.error}. Try again in a moment.</div>`; return; } dirCache.set(m.dir.path, m.dir.entries); dirPartial = !!m.dir.partial; if (dirPath === m.dir.path) { drawDir(m.dir.path); crumbs(m.dir.path); } return; }
    live = true; retry = 0; render(m);
  };
  ws.onclose = () => { live = false; if (last) render(last, 0); setTimeout(() => connect(retry + 1), Math.min(10000, 500 * 2 ** retry)); };
  if (retry === 2 && !last) fetch("data.json").then((r) => r.json()).then((s) => render(s)).catch(() => {});
}
// "Show" switches in the top bar (idle headroom, swap, disk space); remembered per browser
document.querySelectorAll<HTMLInputElement>("#opts input").forEach((cb) => {
  cb.checked = !!OPTS[cb.dataset.o!];
  cb.onchange = () => {
    OPTS[cb.dataset.o!] = cb.checked;
    try { localStorage.setItem("proc-treemap-opts", JSON.stringify(OPTS)); } catch {}
    if (last) drawTreemap(last, view(lastFull), 400);
  };
});
connect();
