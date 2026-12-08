// Music tab: soundtrack playlist + audio settings.
import { h, toast, slider, timeInput, confirmBox } from "./ui.js";
import { app, change, emit, addMediaItems, beginGesture, gestureUpdate, endGesture, currentIndex } from "./state.js";
import { api } from "./backend.js";
import { assets } from "./assets.js";
import { uid, fmtTime, computeTimeline, musicSchedule, slideKind } from "./model.js";

import { beatAlign, lengthsOf, restoreLengths, tempoOf } from "./beatfit.js";
import { hasBeats, detecting, overallProgress, runDetection, cancelDetection, reportErrors, askToDetect } from "./beats.js";

let previewAudio = null;

export async function addMusicFiles(paths) {
  if (!paths?.length) return;
  const res = await api.importFiles(paths);
  const items = await addMediaItems(res.items.filter((m) => m.kind === "audio"));
  if (!items.length) { toast("No music files found", "warn"); return; }
  change((p) => { for (const m of items) p.music.push({ id: uid("a"), mediaId: m.id, trimStart: 0, trimEnd: null, volume: 1, delay: 0 }); });
  toast(`Added ${items.length} song(s)`, "ok");
}

/** Scale photo slide durations so the show length matches `target` seconds. */
export function fitShowTo(p, target) {
  const mb = app.mediaById;
  const flexible = p.slides.filter((s) => !slideKind(p, s, mb).hasVideo);
  if (!flexible.length) return false;
  for (let it = 0; it < 8; it++) {
    const tl = computeTimeline(p);
    const flexSum = flexible.reduce((a, s) => a + s.duration, 0);
    const rest = tl.total - flexSum;
    const f = (target - rest) / flexSum;
    if (!isFinite(f) || f <= 0) return false;
    for (const s of flexible) s.duration = Math.min(20, Math.max(1.5, Math.round(s.duration * f * 100) / 100));
    if (Math.abs(computeTimeline(p).total - target) < 0.05) break;
  }
  return true;
}

function saveBeats(results, alsoDo) {
  if (!results.size && !alsoDo) return;
  change((p) => {
    for (const m of p.media) if (results.has(m.id)) m.beats = results.get(m.id);
    alsoDo?.(p);
  });
}

const songsWithoutBeats = () => [...new Set(app.project.music.map((t) => app.mediaById.get(t.mediaId)))].filter((m) => m && !hasBeats(m));

/** Offers to detect any missing beats. True once every song in the show has them. */
async function ensureBeats(alsoDo) {
  const missing = songsWithoutBeats();
  if (!missing.length) { if (alsoDo) change(alsoDo); return true; }
  const res = await askToDetect(missing);
  if (!res) return false;
  const all = missing.every((m) => res.results.has(m.id));
  saveBeats(res.results, all ? alsoDo : null);
  return all;
}

async function detectSong(m) {
  const again = hasBeats(m);
  if (again && !(await confirmBox("Detect the beat again?", `The beat of "${m.name}" has already been detected.`, "Detect again"))) return;
  const run = runDetection([m], {
    force: again,
    onUpdate: (j) => {
      const row = document.querySelector(`.music-beat[data-media="${m.id}"]`);
      if (!row) return;
      const pct = `${Math.round(overallProgress(j) * 100)}%`;
      row.querySelector(".bar-fill").style.width = pct;
      row.querySelector(".beat-pct").textContent = pct;
    },
  });
  emit("beats");
  const res = await run;
  if (!res) return;
  saveBeats(res.results);
  emit("beats");
  reportErrors([m], res.errors);
}

function beatRow(m) {
  const job = detecting();
  const row = (...children) => h("div", { class: "music-beat", "data-media": m.id }, h("span", { class: "muted" }, "Beat"), ...children);
  if (job?.songs.some((s) => s.id === m.id)) {
    const pct = `${Math.round((job.p.get(m.id) || 0) * 100)}%`;
    return row(
      h("div", { class: "bar" }, h("div", { class: "bar-fill", style: { width: pct } })),
      h("span", { class: "beat-pct muted" }, pct),
      h("button", { class: "btn small", onclick: () => { cancelDetection(); emit("beats"); } }, "Cancel"));
  }
  let text = "Unknown";
  if (hasBeats(m)) {
    const t = tempoOf(m.beats);
    text = !t ? "No steady beat" : t.max - t.min > t.bpm * 0.08 ? `≈ ${t.min}–${t.max} BPM` : `${t.bpm} BPM`;
  }
  return row(
    h("span", { class: "beat-value" }, text),
    h("button", { class: "btn small", disabled: !!job, title: "Find the beats in this song, so slides can change on them", onclick: () => detectSong(m) }, "Detect"));
}

async function fitToMusic() {
  const align = app.project.settings.alignToBeat;
  if (align && !(await ensureBeats())) return;
  const total = musicSchedule(app.project, app.mediaById).total;
  let ok = false, beat = null;
  change((p) => {
    restoreLengths(p); // start from the lengths before any earlier alignment
    const before = lengthsOf(p);
    ok = fitShowTo(p, total);
    if (ok && align) beat = beatAlign(p, app.mediaById, before);
  });
  const onBeat = beat ? ` ${beat.onBeat} of ${beat.changes} slide changes are on the beat.` : "";
  toast(ok ? `Photo slide timings adjusted so the show runs ${fmtTime(total)}.${onBeat}` : "Couldn't fit — try removing some videos", ok ? "ok" : "warn");
}

export function renderMusicPanel(body) {
  const p = app.project, s = p.settings;
  const sched = musicSchedule(p, app.mediaById);
  const showLen = computeTimeline(p).total;
  const list = h("div", { class: "music-list" });
  p.music.forEach((t, i) => {
    const m = app.mediaById.get(t.mediaId);
    if (!m) return;
    const it = sched.items.find((x) => x.track === t);
    const len = Math.max(0, Math.min(t.trimEnd ?? m.duration, m.duration) - t.trimStart);

    const move = (d) => change((p) => { const a = p.music; const [x] = a.splice(i, 1); a.splice(Math.max(0, Math.min(a.length, i + d)), 0, x); });
    list.append(h("div", { class: "music-card" },
      h("div", { class: "music-head" },
        h("span", { class: "music-num" }, i + 1),
        h("span", { class: "music-name", title: m.path }, m.name.replace(/\.[^.]+$/, "")),
        h("span", { class: "muted" }, fmtTime(len)),
        h("button", { class: "icon-btn", title: "Move up", disabled: i === 0, onclick: () => move(-1) }, "↑"),
        h("button", { class: "icon-btn", title: "Move down", disabled: i === p.music.length - 1, onclick: () => move(1) }, "↓"),
        h("button", { class: "icon-btn danger", title: "Remove from show", onclick: () => change((p) => p.music.splice(i, 1)) }, "✕")),
      h("div", { class: "music-grid" },
        h("span", { class: "muted" }, "Skip the first"),
        timeInput({ value: t.trimStart, max: Math.max(0, m.duration - 1), title: "Start the song this far in (skip its intro). Type seconds or m:ss", onset: (v) => change(() => { t.trimStart = Math.min(v, (t.trimEnd ?? m.duration) - 1); }) }),
        h("button", { class: "icon-btn", title: "Listen from here", onclick: (e) => togglePreview(m, t, e.currentTarget) }, "▶"),
        h("span", { class: "muted" }, "Stop the song at"),
        timeInput({ value: t.trimEnd, allowEmpty: true, placeholder: "the end", max: m.duration, title: "Leave empty to play to the end", onset: (v) => change(() => { t.trimEnd = v === null || v >= m.duration - 0.05 ? null : Math.max(t.trimStart + 1, v); }) }),
        h("span", {}),
        h("span", { class: "muted" }, "Starts in the show at"),
        timeInput({ value: it ? it.start : 0, title: "When this song begins, measured from the start of the show", onset: (v) => change(() => { t.delay = Math.max(0, Math.round((v - (it ? it.base : 0)) * 10) / 10); }) }),
        h("button", { class: "icon-btn", title: "Start this song when the selected slide starts", onclick: () => {
          const idx = currentIndex();
          if (idx < 0) return toast("Select a slide in the storyboard first", "warn");
          const at = computeTimeline(p).starts[idx];
          change(() => { t.delay = Math.max(0, Math.round((at - (it ? it.base : 0)) * 10) / 10); });
          toast(`Song ${i + 1} now starts with slide ${idx + 1} (${fmtTime(at)})`, "ok");
        } }, "⇤")),
      beatRow(m),
      t.delay > 0 ? h("div", { class: "muted small" }, i === 0 ? `Silent for the first ${t.delay}s of the show (videos' own sound still plays).` : `${t.delay}s gap after the previous song.`,
        " ", h("a", { href: "#", onclick: (e) => { e.preventDefault(); change(() => { t.delay = 0; }); } }, "Remove")) : null,
      slider({ label: "Volume", min: 0, max: 1.5, step: 0.05, value: t.volume, fmt: (v) => `${Math.round(v * 100)}%`,
        oninput: (v) => { beginGesture(); t.volume = v; gestureUpdate(); }, onchange: () => endGesture() })));
  });
  if (!p.music.length) list.append(h("div", { class: "empty small" }, h("div", { class: "big" }, "🎵"), h("p", {}, "No music yet. Add one or more songs; they play one after another with a smooth crossfade.")));

  const diff = sched.total - showLen;
  let status = null;
  if (p.music.length && p.slides.length) {
    if (Math.abs(diff) < 1.5) status = h("div", { class: "note ok" }, "✓ The show and the music finish together.");
    else if (diff > 0) status = h("div", { class: "note" }, `Music is ${fmtTime(diff)} longer than the show; it will fade out when the show ends.`);
    else status = h("div", { class: "note warn" }, `The show is ${fmtTime(-diff)} longer than the music, so the end will be silent. Add another song or use "Fit show to music".`);
  }
  body.append(
    h("div", { class: "lib-tools" },
      h("button", { class: "btn primary", onclick: async () => addMusicFiles(await api.pickFiles("audio")) }, "＋ Add music")),
    list,
    h("div", { class: "music-summary" },
      h("div", { class: "kv" }, h("span", {}, "Music ends at"), h("b", {}, fmtTime(sched.total))),
      h("div", { class: "kv" }, h("span", {}, "Show length"), h("b", {}, fmtTime(showLen))),
      status,
      h("button", { class: "btn", disabled: !p.music.length || !p.slides.length, onclick: fitToMusic }, "⇔ Fit show to music"),
      h("label", { class: "row check", title: "Fit show to music also moves every slide change onto a beat of the song" },
        h("input", { type: "checkbox", checked: s.alignToBeat, disabled: !p.music.length, onchange: async (e) => {
          const box = e.target, on = box.checked;
          const set = (p) => { p.settings.alignToBeat = on; };
          if (!on) change(set);
          else if (!(await ensureBeats(set))) box.checked = false;
        } }),
        "Align to the beat")),
    h("h3", { class: "section" }, "Sound settings"),
    h("div", { class: "props-group" },
      slider({ label: "Music volume", min: 0, max: 1.5, step: 0.05, value: s.musicVolume, fmt: (v) => `${Math.round(v * 100)}%`, oninput: (v) => { beginGesture(); s.musicVolume = v; gestureUpdate(); }, onchange: endGesture }),
      slider({ label: "Song crossfade", min: 0, max: 6, step: 0.5, value: s.musicCrossfade, fmt: (v) => `${v}s`, oninput: (v) => { beginGesture(); s.musicCrossfade = v; gestureUpdate(); }, onchange: endGesture }),
      h("label", { class: "row check" }, h("input", { type: "checkbox", checked: s.autoDuck, onchange: (e) => change(() => { s.autoDuck = e.target.checked; }) }), "Lower the music when a video's sound is playing"),
      slider({ label: "Lower music to", min: 0, max: 0.8, step: 0.05, value: s.duckLevel, fmt: (v) => `${Math.round(v * 100)}%`, oninput: (v) => { beginGesture(); s.duckLevel = v; gestureUpdate(); }, onchange: endGesture }),
      slider({ label: "Fade out at end", min: 0, max: 8, step: 0.5, value: s.endFade, fmt: (v) => `${v}s`, oninput: (v) => { beginGesture(); s.endFade = v; gestureUpdate(); }, onchange: endGesture }),
      h("p", { class: "muted small" }, "You can also lower the music for a single slide in its settings (right panel)."))
  );
}

function togglePreview(m, t, btn) {
  if (previewAudio) {
    previewAudio.pause();
    const was = previewAudio._id;
    previewAudio = null;
    document.querySelectorAll(".music-card .icon-btn.playing").forEach((b) => { b.classList.remove("playing"); b.textContent = "▶"; });
    if (was === t.id) return;
  }
  const a = new Audio(assets.audioSrc(m));
  a._id = t.id;
  a.currentTime = t.trimStart;
  a.volume = Math.min(1, t.volume * app.project.settings.musicVolume);
  a.play().catch(() => toast("Can't play this file in preview (it will still export)", "warn"));
  previewAudio = a;
  btn.classList.add("playing");
  btn.textContent = "■";
}
