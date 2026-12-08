// Beat detection jobs (one at a time) and the dialogs around them.
import { api, listen } from "./backend.js";
import { h, modal, confirmBox, toast } from "./ui.js";

let job = null; // { n, songs, p: Map<id, 0..1>, results: Map<id, info>, errors, onUpdate, resolve }
let lastJob = Date.now() % 1e9; // so events from before a reload are never mistaken for ours
let listening = null;

export const hasBeats = (m) => Array.isArray(m?.beats?.beats);
export const detecting = () => job;
export const overallProgress = (j) => j.songs.reduce((a, s) => a + (j.p.get(s.id) || 0), 0) / j.songs.length;

function finish(j, cancelled = false) {
  if (job !== j) return;
  job = null;
  j.resolve({ results: j.results, errors: j.errors, cancelled });
}

function ensureListeners() {
  const on = (name, fn) => listen(name, (e) => { if (job && e.job === job.n) fn(job, e); });
  return (listening ||= Promise.all([
    on("beats-progress", (j, e) => { j.p.set(e.id, e.p); j.onUpdate?.(j, e.id); }),
    on("beats-result", (j, e) => { j.results.set(e.id, e.beats); j.p.set(e.id, 1); j.onUpdate?.(j, e.id); }),
    on("beats-error", (j, e) => { j.errors.push({ id: e.id, msg: e.msg }); j.p.set(e.id, 1); j.onUpdate?.(j, e.id); }),
    on("beats-done", (j) => finish(j)),
  ]));
}

/**
 * Detects the beats of songs ([{ id, path }]). Resolves to { results, errors, cancelled },
 * or null if a detection is already running.
 */
export function runDetection(songs, { force = false, onUpdate } = {}) {
  if (job) return Promise.resolve(null);
  const j = (job = { n: ++lastJob, songs, p: new Map(), results: new Map(), errors: [], onUpdate });
  const done = new Promise((resolve) => { j.resolve = resolve; });
  ensureListeners()
    .then(() => job === j && api.detectBeats(j.n, songs.map(({ id, path }) => ({ id, path })), force))
    .catch((e) => { j.errors.push({ id: songs[0].id, msg: String(e?.message || e) }); finish(j); });
  return done;
}

export function cancelDetection() {
  if (!job) return;
  api.cancelBeats(job.n).catch(() => {});
  finish(job, true);
}

export function reportErrors(songs, errors) {
  if (!errors.length) return;
  const name = songs.find((s) => s.id === errors[0].id)?.name || "a song";
  toast(`Couldn't detect the beat of ${name}: ${errors[0].msg}`, "warn");
}

/** Asks, then detects with a progress dialog. Resolves to null if the user says no. */
export async function askToDetect(songs) {
  if (job) { toast("Beat detection is already running", "warn"); return null; }
  const count = songs.length === 1 ? "1 song" : `${songs.length} songs`;
  if (!(await confirmBox("Detect the beat?", `Detect the beat for ${count} now?`, "Detect"))) return null;

  const label = h("p", {}, "");
  const fill = h("div", { class: "bar-fill" });
  let close = () => {};
  modal({
    title: "Detecting the beat", closable: false,
    body: h("div", {}, label, h("div", { class: "bar" }, fill)),
    buttons: [{ label: "Cancel", value: "cancel" }],
    onMount: (_, c) => { close = c; },
  }).then((v) => { if (v === "cancel") cancelDetection(); });

  const show = (j) => {
    const i = Math.min(songs.length - 1, j.results.size + j.errors.length);
    label.textContent = `${songs.length > 1 ? `Song ${i + 1} of ${songs.length}: ` : ""}${songs[i].name || ""}`;
    fill.style.width = `${Math.round(overallProgress(j) * 100)}%`;
  };
  const run = runDetection(songs, { onUpdate: show });
  show(job);
  const res = await run;
  close(null);
  reportErrors(songs, res.errors);
  return res;
}
