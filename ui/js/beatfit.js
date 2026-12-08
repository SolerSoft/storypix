// Putting slide changes on the beat. Pure functions, no DOM.
import { computeTimeline, musicSchedule, slideKind } from "./model.js";

// ---------- tidying the detected beats
const STEADY_GAPS = 8; // this many even gaps in a row make a stretch trustworthy
const tolerance = (period) => Math.max(0.045, period * 0.08);
const near = (a, b) => Math.abs(a - b) <= tolerance(b);

/** The song's usual beat period: half of its time has shorter gaps, half longer. */
function mainPeriod(gaps) {
  const sorted = [...gaps].sort((a, b) => a - b);
  let half = sorted.reduce((a, g) => a + g, 0) / 2;
  return sorted.find((g) => (half -= g) <= 0) ?? 0;
}

/** Stretches of evenly spaced beats (not at half or double the usual period). */
function steadyRuns(beats, main) {
  const runs = [];
  for (let a = 0; a < beats.length - 1; ) {
    let b = a + 1;
    let period = beats[b] - beats[a];
    while (b + 1 < beats.length && near(beats[b + 1] - beats[b], period)) {
      b++;
      period = (beats[b] - beats[a]) / (b - a);
    }
    if (b - a >= STEADY_GAPS && !near(period, main / 2) && !near(period, main * 2)) {
      runs.push({ a, b, period });
      a = b;
    } else a++;
  }
  return runs;
}

/**
 * The detected beats made usable: detected beats that keep the song's pulse stay, holes
 * (quiet intros, erratic or double-time passages) are filled at the pulse of the steady
 * stretches around them, and bars are made regular.
 * `down` is the first beat of a bar, `mid` the beat halfway through one.
 * Returns { beats: [{ t, down, mid, filled }], dropped: [t] }.
 */
export function cleanBeats(info) {
  const raw = info?.beats || [];
  const downConf = new Map((info?.downbeats || []).map((t, i) => [t, info.downbeatConf?.[i] ?? 1]));
  const gaps = raw.slice(1).map((t, i) => t - raw[i]);
  const runs = steadyRuns(raw, mainPeriod(gaps));
  const asDetected = (t) => ({ t, down: downConf.has(t), filled: false });
  // no steady pulse anywhere (free time): nothing to go on, use what was detected
  if (!runs.length) return { beats: raw.map(asDetected), dropped: [] };

  const detectedNear = (t, period) => {
    let best = null;
    for (const r of raw) if (best === null || Math.abs(r - t) < Math.abs(best - t)) best = r;
    return Math.abs(best - t) <= Math.max(0.07, period * 0.15) ? best : null;
  };
  const at = (t, period) => {
    const d = detectedNear(t, period);
    return { t: d ?? Math.round(t * 1000) / 1000, filled: d === null };
  };
  // continue the pulse outwards from a beat, up to a limit
  const extend = (from, period, step, limit) => {
    const out = [];
    for (let x = from; ; ) {
      const e = x + step * period;
      if (step < 0 ? e < limit : e > limit) return out;
      const b = at(e, period);
      out.push(b);
      x = b.t;
    }
  };

  const first = runs[0], last = runs[runs.length - 1];
  const grid = extend(raw[first.a], first.period, -1, 0).reverse();
  runs.forEach((run, i) => {
    const prev = runs[i - 1];
    if (prev && run.a > prev.b) {
      const u = raw[prev.b], v = raw[run.a];
      if (Math.abs(prev.period / run.period - 1) > 0.15) {
        // the tempo changes here: don't guess
        for (let k = prev.b + 1; k < run.a; k++) grid.push({ t: raw[k], filled: false });
      } else {
        const period = (prev.period + run.period) / 2;
        const n = Math.max(1, Math.round((v - u) / period));
        for (let k = 1; k < n; k++) grid.push(at(u + (k * (v - u)) / n, period));
      }
    }
    for (let k = prev && prev.b === run.a ? run.a + 1 : run.a; k <= run.b; k++) grid.push({ t: raw[k], filled: false });
  });
  grid.push(...extend(raw[last.b], last.period, 1, info.length ?? raw[raw.length - 1]));

  const kept = new Set(grid.map((b) => b.t));
  return { beats: regularBars(grid, downConf), dropped: raw.filter((t) => !kept.has(t)) };
}

/** Marks downbeats a whole bar apart, following where the model mostly put them. */
function regularBars(grid, downConf) {
  const marks = grid.map((b, i) => ({ i, w: downConf.get(b.t) })).filter((m) => m.w !== undefined);
  const counts = new Map();
  for (let k = 1; k < marks.length; k++) {
    const n = marks[k].i - marks[k - 1].i;
    if (n >= 2) counts.set(n, (counts.get(n) || 0) + 1);
  }
  const bar = [...counts].sort((a, b) => b[1] - a[1])[0]?.[0];
  if (!bar) return grid.map((b) => ({ ...b, down: downConf.has(b.t) }));
  let phase = null;
  return grid.map((b, i) => {
    if (i % bar === 0) {
      const votes = new Array(bar).fill(0);
      for (const m of marks) if (Math.abs(m.i - i) <= bar * 4) votes[m.i % bar] += m.w;
      const best = votes.indexOf(Math.max(...votes));
      // only move the bar line on clear evidence (a short bar in the song)
      if (votes[best] > 0 && (phase === null || votes[best] > votes[phase] * 1.5)) phase = best;
    }
    const mid = phase !== null && bar % 2 === 0 && i % bar === (phase + bar / 2) % bar;
    return { ...b, down: i % bar === phase, mid };
  });
}

/** The tempo of the tidied beats, for display: { bpm, min, max }, or null if there's no pulse. */
export function tempoOf(info) {
  const t = cleanBeats(info).beats.map((b) => b.t);
  // over 8 beats: single gaps are only measured to 20 ms
  const bpms = t.slice(8).map((x, i) => 480 / (x - t[i])).sort((a, b) => a - b);
  const at = (p) => Math.round(bpms[Math.round(p * (bpms.length - 1))]);
  return bpms.length ? { bpm: at(0.5), min: at(0.1), max: at(0.9) } : null;
}

// ---------- beats in show time
/** Every beat of the soundtrack as the show plays it: [{ t, down, mid, filled }]. */
export function beatClock(project, mediaById) {
  const items = musicSchedule(project, mediaById).items;
  // where two songs crossfade, the first one's beat leads until halfway
  const handover = items.map((it, i) => {
    const prev = items[i - 1];
    const prevEnd = prev ? prev.start + prev.len : 0;
    return prev && prevEnd > it.start ? (prevEnd + it.start) / 2 : it.start;
  });
  const clock = [];
  items.forEach((it, i) => {
    const from = handover[i];
    const to = i + 1 < items.length ? handover[i + 1] : it.start + it.len;
    for (const b of cleanBeats(it.media.beats).beats) {
      const t = it.start + b.t - it.track.trimStart;
      if (b.t >= it.track.trimStart && t >= from && t < to) clock.push({ ...b, t });
    }
  });
  return clock;
}

// ---------- moving the slide changes
const MIN_VISIBLE = 1.0; // seconds a slide is fully on screen
const VIDEO_TRANS = [0.3, 1.5]; // range used to land the change after a video
const round3 = (x) => Math.round(x * 1000) / 1000;

const nearest = (list, value, key) => list.reduce((a, b) => (Math.abs(key(b) - value) < Math.abs(key(a) - value) ? b : a));
const transitionOf = (prev, s) => (s.transition.kind === "cut" ? 0 : Math.max(0, Math.min(s.transition.duration, s.duration / 2, prev.duration / 2)));
const minDuration = (ideal, trIn, trOut) => Math.max(ideal * 0.6, Math.min(trIn + trOut + MIN_VISIBLE, ideal), trIn * 2, trOut * 2);

/** The beat to use for a change that would ideally happen at `aim` on a slide `len` long. */
function pickBeat(clock, aim, len, earliest, latest) {
  // The start or middle of a bar first, then any beat. Bar starts alone are too far apart: neighbouring
  // slides would get one bar or two. Filled-in beats only where nothing was heard.
  for (const [filled, strong, reach] of [[false, true, 0.25], [false, false, 0.4], [true, true, 0.25], [true, false, 0.4]]) {
    const fits = clock.filter((b) => b.filled === filled && (b.down || b.mid || !strong) && Math.abs(b.t - aim) <= len * reach && b.t >= earliest && b.t <= latest);
    if (fits.length) return nearest(fits, aim, (b) => b.t).t;
  }
  return null;
}

// ---------- remembering the lengths from before alignment
// Rounding to the beat must not be mistaken for a length the user chose: it would travel with a
// moved slide and steer the next fit. So an aligned slide carries
// beatFit: { from, set, trFrom, trSet }: what each length was, and what alignment made it.
// A length that no longer equals `set` has been edited since, and the edit wins.

export const lengthsOf = (project) => project.slides.map((s) => ({ duration: s.duration, transition: s.transition.duration }));

/** Puts lengths that nobody has edited since they were aligned back to what they were. */
export function restoreLengths(project) {
  for (const s of project.slides) {
    const fit = s.beatFit;
    if (!fit) continue;
    if (s.duration === fit.set) s.duration = fit.from;
    if (s.transition.duration === fit.trSet) s.transition.duration = fit.trFrom;
    delete s.beatFit;
  }
}

function rememberLengths(project, before) {
  project.slides.forEach((s, i) => {
    const was = before[i], fit = {};
    if (s.duration !== was.duration) Object.assign(fit, { from: was.duration, set: s.duration });
    if (s.transition.duration !== was.transition) Object.assign(fit, { trFrom: was.transition, trSet: s.transition.duration });
    if (Object.keys(fit).length) s.beatFit = fit;
    else delete s.beatFit;
  });
}

/**
 * Moves the slide changes of an already-timed show onto the beat, changing `project`.
 * A change is the moment the next slide starts to appear. Videos keep their length (the
 * transition after them is adjusted instead) and the show keeps its overall length.
 * `before` is lengthsOf() the show ahead of any timing for this fit, to be remembered.
 * Returns { onBeat, changes }.
 */
export function beatAlign(project, mediaById, before = lengthsOf(project)) {
  const slides = project.slides;
  const changes = Math.max(0, slides.length - 1);
  const clock = beatClock(project, mediaById);
  if (!clock.length || !changes) return { onBeat: 0, changes };

  const { starts: aims, total } = computeTimeline(project);
  const lengths = slides.map((s) => s.duration);
  const video = slides.map((s) => slideKind(project, s, mediaById).hasVideo);

  let start = 0; // of the slide being timed
  let trIn = 0; // its incoming transition
  for (let i = 1; i < slides.length; i++) {
    const prev = slides[i - 1], next = slides[i];
    let trOut = transitionOf(prev, next);
    if (video[i - 1]) {
      const end = start + prev.duration;
      const max = Math.min(VIDEO_TRANS[1], prev.duration / 2, next.duration / 2);
      const fits = next.transition.kind === "cut" ? [] : clock.filter((b) => end - b.t >= VIDEO_TRANS[0] && end - b.t <= max);
      if (fits.length) {
        const bars = fits.filter((b) => b.down);
        trOut = round3(end - nearest(bars.length ? bars : fits, end - trOut, (b) => b.t).t);
        next.transition.duration = trOut;
      }
    } else {
      const len = lengths[i - 1];
      // The transitions must fit in the slide. Beyond that, keep it a reasonable time on
      // screen, but never by running later than planned (that would pile up over the show).
      const earliest = start + Math.max(Math.max(trIn, trOut) * 2 - trOut, Math.min(minDuration(len, trIn, trOut) - trOut, aims[i] - start));
      // leave the last slide its share of time before the show ends
      const latest = i === changes && !video[i] ? total - minDuration(lengths[i], trOut, 0) : Infinity;
      const beat = pickBeat(clock, aims[i], len, earliest, latest) ?? Math.max(earliest, Math.min(aims[i], latest));
      prev.duration = round3(beat - start + trOut);
    }
    start += prev.duration - trOut;
    trIn = trOut;
  }
  if (!video[changes]) slides[changes].duration = round3(Math.max(total - start, trIn * 2, MIN_VISIBLE));

  rememberLengths(project, before);

  const after = computeTimeline(project).starts.slice(1);
  return { onBeat: after.filter((t) => clock.some((b) => Math.abs(b.t - t) < 0.02)).length, changes };
}
