import "./style.css";
import * as d3 from "d3";

type Leaf = { name: string; value: number };
type Group = { name: string; special?: number; idle?: number; children: Leaf[] };
type Resource = { id: string; name: string; pct: number; cap: number; children: Group[] };
type Gauge = { id: string; name: string; pct: number; detail: string };
type Snap = { ts: string; ncpu: number; load: string; note: string; resources: Resource[]; gauges: Gauge[] };

const $ = (id: string) => document.getElementById(id)!;
const sev = (p: number) => (p >= 90 ? "var(--crit)" : p >= 70 ? "var(--warn)" : "var(--ok)");
const sevHex = (p: number) => (p >= 90 ? "#d63a2f" : p >= 70 ? "#e0a100" : "#2e9e5b");
// Transition length in ms (default 4 s, slower than the 1 s sampling so cells drift); override with ?anim=<ms>.
const ANIM = Number(new URLSearchParams(location.search).get("anim")) || 4000;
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
    e.select("small").text(g.detail);
  });
}

// Cells are keyed by resource/app/process, so each keeps its identity between frames and animates
// to its new position. Samples arrive ~1/s and each animation lasts ANIM ms (4 s default) with a linear ease, so a
// retargeted cell keeps moving at a steady pace instead of restarting.
function drawTreemap(S: Snap, dur: number) {
  const el = $("tm");
  const W = el.clientWidth, H = el.clientHeight;
  const root = {
    name: "root",
    children: S.resources.map((r) => ({ ...r, kind: "r", children: r.children.map((g) => ({ ...g, kind: "a", rid: r.id, children: g.children.map((l) => ({ ...l, kind: "p", rid: r.id })) })) })),
  };
  const h = d3.hierarchy<any>(root).sum((d) => d.value || 0).sort((a, b) => b.value! - a.value!);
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
    return w > 46 && hh > 26 ? clean(d.data.name) + "\n" + native(rid(d), d.value, cap(d)) : "";
  };
  const t = d3.transition().duration(reduce ? 0 : dur).ease(d3.easeLinear);
  const geo = (s: any) => s.style("left", (d: any) => d.x0 + "px").style("top", (d: any) => d.y0 + "px")
    .style("width", (d: any) => Math.max(0, d.x1 - d.x0) + "px").style("height", (d: any) => Math.max(0, d.y1 - d.y0) + "px").style("background", bg);
  d3.select(el).selectAll<HTMLDivElement, any>("div.n").data(nodes, key).join(
    (enter) => { const e = enter.append("div").attr("class", (d: any) => "n " + ["", "r", "a", "p"][d.depth] + (d.data.idle || d.parent?.data.idle ? " idle" : "")).style("opacity", 0); e.append("div").attr("class", "lbl"); geo(e); e.transition(t).style("opacity", 1); return e; },
    (update) => { update.transition(t).call(geo); return update; },
    (exit) => exit.transition(t).style("opacity", 0).remove(),
  ).order().attr("title", (d: any) => `${clean(d.data.name)} — ${d.value!.toFixed(2)}% of ${S.resources.find((r) => r.id === rid(d))!.name}`).select(".lbl").text(text);
}

let last: Snap | undefined, live = false, first = true;
function render(S: Snap, dur = ANIM) {
  last = S;
  $("ts").textContent = `${live ? "● LIVE" : "Snapshot"} ${S.ts} · ${S.ncpu} cores · load ${S.load}`;
  $("note").textContent = S.note + " Area = % of that resource's capacity; red frame = near its limit.";
  drawGauges(S.gauges);
  drawTreemap(S, first ? 0 : dur);
  first = false;
}
let rt: number;
addEventListener("resize", () => { clearTimeout(rt); rt = window.setTimeout(() => last && drawTreemap(last, 0), 100); });

// Realtime over a WebSocket (same origin, relative to the page so it works under a path prefix);
// reconnects with backoff, and falls back to a one-shot data.json if it never connects.
function connect(retry = 0) {
  const url = new URL("ws", location.href); url.protocol = url.protocol.replace("http", "ws");
  const ws = new WebSocket(url);
  ws.onmessage = (e) => { live = true; retry = 0; render(JSON.parse(e.data)); };
  ws.onclose = () => { live = false; if (last) render(last, 0); setTimeout(() => connect(retry + 1), Math.min(10000, 500 * 2 ** retry)); };
  if (retry === 2 && !last) fetch("data.json").then((r) => r.json()).then((s) => render(s)).catch(() => {});
}
connect();
