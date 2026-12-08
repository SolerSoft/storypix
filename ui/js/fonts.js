// The text box Font menu: the usual favourites plus every font installed on this computer.
import { api } from "./backend.js";
import { h } from "./ui.js";
import { FONTS, fontLabel } from "./model.js";
import { IS_MAC } from "./platform.js";

// Symbol and icon fonts would turn their own names into pictures, so the menu leaves these plain.
const SYMBOLS = /wingdings|webdings|^symbol$|symbol 7|symbols|dingbats|marlett|mt extra|ms outlook|reference specialty|mdl2|icons/i;

let installed = [];
let loading = null;
let ctx;

// A font the webview can find measures the same whichever fallback follows it.
// Several samples, because some decorative fonts only have a few characters.
function drawable(name) {
  ctx ||= document.createElement("canvas").getContext("2d");
  const width = (fallback, text) => { ctx.font = `72px "${name}", ${fallback}`; return ctx.measureText(text).width; };
  return ["mmmmmmmm", "MMMMMMMM", "iiiiiiii", "00000000"].some((text) => {
    const w = width("monospace", text);
    return w === width("serif", text) && w === width("cursive", text);
  });
}

// Some fonts (e.g. "Britannic Bold") are filed under a shorter family name, so
// the listed name only works after loading the font by its full name.
async function usable(name) {
  if (drawable(name)) return true;
  try {
    document.fonts.add(await new FontFace(name, `local("${name}")`).load());
    return true;
  } catch { return false; }
}

/** Reads the installed fonts (once). Names the app can't draw with are left out. */
export function loadFonts() {
  loading ||= (async () => {
    try {
      const names = await api.listFonts();
      const ok = await Promise.all(names.map(usable));
      installed = names.filter((_, i) => ok[i]);
    } catch (e) { console.warn("Couldn't list installed fonts", e); }
  })();
  return loading;
}

/** The <select> for a text box, each name shown in its own font. A font this computer doesn't have is marked as such. */
export function fontSelect(value, onchange) {
  const missing = (f) => installed.length > 0 && !installed.includes(f) && !(IS_MAC && f === "Segoe UI") && !drawable(f);
  const option = (f) => {
    const gone = missing(f);
    const style = gone || SYMBOLS.test(f) ? null : { fontFamily: `"${f}", system-ui` };
    return h("option", { value: f, selected: f === value, style }, gone ? `${fontLabel(f)} (not installed)` : fontLabel(f));
  };
  const top = FONTS.includes(value) || installed.includes(value) ? FONTS : [...FONTS, value];
  const rest = installed.filter((f) => !top.includes(f));
  // the <legend> is the heading in the styled list; the label is for the plain system menu
  const group = (label, fonts) => h("optgroup", { label }, h("legend", {}, label), fonts.map(option));
  const s = h("select", { class: "font-select", onchange: () => onchange(s.value) },
    rest.length ? [group("Favourites", top), group("More installed fonts", rest)] : top.map(option));
  return s;
}
