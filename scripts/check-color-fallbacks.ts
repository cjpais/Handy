// Old WebKit (macOS 10.15–12) has no color-mix(), so every token built with it
// has a precomputed copy in an `@supports not (color: color-mix(...))` block.
// This resolves both versions in every theme and fails if they differ or a
// color-mix() token has no copy.
import fs from "fs";
import path from "path";
import { fileURLToPath } from "url";

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), "..");
// In import order: the overlay imports theme.css first.
const FILES = ["src/styles/theme.css", "src/overlay/RecordingOverlay.css"];
// The fallback may differ in alpha by this much.
const ALPHA_SLACK: Record<string, number> = {
  "--s-surface": 0.02, // opaque instead of 98%
};

type Theme = "light" | "dark";
interface Decl {
  name: string;
  value: string;
  fallback: boolean; // inside @supports not (... color-mix ...)
  osDark: boolean; // inside @media (prefers-color-scheme: dark)
  attr: Theme | null; // :root[data-theme="..."]
}

// --- Parse :root custom properties, with the conditions they sit under.
function parse(css: string, decls: Decl[]) {
  css = css.replace(/\/\*[\s\S]*?\*\//g, "");
  let i = 0;
  const walk = (ctx: Omit<Decl, "name" | "value">, sel: string | null) => {
    let buf = "";
    while (i < css.length) {
      const ch = css[i++];
      if (ch === "{") {
        const prelude = buf.trim();
        buf = "";
        const next = { ...ctx };
        let nextSel: string | null = null;
        if (/^@supports not\b.*color-mix/.test(prelude)) next.fallback = true;
        else if (/^@media.*prefers-color-scheme:\s*dark/.test(prelude))
          next.osDark = true;
        else if (prelude === ":root") nextSel = ":root";
        else {
          const m = prelude.match(/^:root\[data-theme="(light|dark)"\]$/);
          if (m) {
            next.attr = m[1] as Theme;
            nextSel = ":root";
          }
        }
        walk(next, prelude.startsWith("@") ? sel : nextSel);
      } else if (ch === "}") {
        flush(buf, ctx, sel);
        return;
      } else if (ch === ";") {
        flush(buf, ctx, sel);
        buf = "";
      } else buf += ch;
    }
  };
  const flush = (
    text: string,
    ctx: Omit<Decl, "name" | "value">,
    sel: string | null,
  ) => {
    const m = text.trim().match(/^(--[\w-]+)\s*:\s*([\s\S]+)$/);
    if (sel === ":root" && m)
      decls.push({ name: m[1], value: m[2].trim(), ...ctx });
  };
  walk({ fallback: false, osDark: false, attr: null }, null);
}

// --- Cascade: specificity, then source order.
function cascade(decls: Decl[], os: Theme, attr: Theme | null, fb: boolean) {
  const map = new Map<string, string>();
  const applies = (d: Decl) =>
    (fb || !d.fallback) &&
    (!d.osDark || os === "dark") &&
    (d.attr === null || d.attr === attr);
  for (const spec of [false, true])
    for (const d of decls)
      if (applies(d) && (d.attr !== null) === spec) map.set(d.name, d.value);
  return map;
}

// --- Values.
type RGBA = [number, number, number, number];
const COLOR_RE =
  /#[0-9a-f]{3,8}\b|rgba?\([^()]*\)|\b(?:transparent|black|white)\b/gi;

function toRGBA(s: string): RGBA {
  s = s.trim().toLowerCase();
  if (s === "transparent") return [0, 0, 0, 0];
  if (s === "black") return [0, 0, 0, 1];
  if (s === "white") return [255, 255, 255, 1];
  if (s.startsWith("#")) {
    let h = s.slice(1);
    if (h.length <= 4) h = [...h].map((c) => c + c).join("");
    const n = (k: number) => parseInt(h.slice(k, k + 2), 16);
    return [n(0), n(2), n(4), h.length === 8 ? n(6) / 255 : 1];
  }
  const p = s
    .match(/\(([^)]*)\)/)![1]
    .split(/[\s,/]+/)
    .filter(Boolean);
  return [+p[0], +p[1], +p[2], p[3] === undefined ? 1 : +p[3]];
}

function splitTop(s: string): string[] {
  const out: string[] = [];
  let depth = 0;
  let cur = "";
  for (const ch of s) {
    if (ch === "(") depth++;
    if (ch === ")") depth--;
    if (ch === "," && depth === 0) {
      out.push(cur.trim());
      cur = "";
    } else cur += ch;
  }
  out.push(cur.trim());
  return out;
}

// Inner end of the parenthesis group that starts at `open`.
function closeOf(s: string, open: number): number {
  let depth = 0;
  for (let j = open; j < s.length; j++) {
    if (s[j] === "(") depth++;
    if (s[j] === ")" && --depth === 0) return j;
  }
  throw new Error(`Unbalanced parentheses in ${s}`);
}

function resolve(
  value: string,
  vars: Map<string, string>,
  seen: string[] = [],
): string {
  let out = value;
  for (let k; (k = out.indexOf("var(")) !== -1; ) {
    const end = closeOf(out, k + 3);
    const [name, def] = splitTop(out.slice(k + 4, end));
    if (seen.includes(name)) throw new Error(`Cycle: ${[...seen, name]}`);
    const raw = vars.get(name) ?? def;
    if (raw === undefined) throw new Error(`Undefined ${name}`);
    out =
      out.slice(0, k) +
      resolve(raw, vars, [...seen, name]) +
      out.slice(end + 1);
  }
  return out;
}

// color-mix() in srgb, premultiplied alpha, as CSS Color 5 specifies.
function evalMixes(s: string): string {
  for (let k; (k = s.lastIndexOf("color-mix(")) !== -1; ) {
    const end = closeOf(s, k + 9);
    const [space, ...args] = splitTop(s.slice(k + 10, end));
    if (space !== "in srgb") throw new Error(`Unsupported: ${space}`);
    const parts = args.map((a) => {
      const m = a.match(/^([\s\S]*?)\s+([\d.]+)%$/);
      return { c: toRGBA(m ? m[1] : a), p: m ? +m[2] / 100 : null };
    });
    const [a, b] = parts;
    const pa = a.p ?? 1 - (b.p ?? 0.5);
    const pb = b.p ?? 1 - pa;
    const alpha = a.c[3] * pa + b.c[3] * pb;
    const ch = (i: number) =>
      alpha ? (a.c[i] * a.c[3] * pa + b.c[i] * b.c[3] * pb) / alpha : 0;
    const n = (x: number) => +x.toFixed(3);
    s = `${s.slice(0, k)}rgba(${n(ch(0))}, ${n(ch(1))}, ${n(ch(2))}, ${n(alpha)})${s.slice(end + 1)}`;
  }
  return s;
}

function shape(s: string) {
  const colors = (s.match(COLOR_RE) ?? []).map(toRGBA);
  const rest = s
    .replace(COLOR_RE, "<c>")
    .replace(/\s+/g, " ")
    .replace(/\s*([(),])\s*/g, "$1")
    .trim();
  return { colors, rest };
}

function same(a: string, b: string, slack: number) {
  const x = shape(a);
  const y = shape(b);
  if (x.rest !== y.rest || x.colors.length !== y.colors.length) return false;
  return x.colors.every((c, i) => {
    const d = y.colors[i];
    if (Math.abs(c[3] - d[3]) > 0.01 + slack) return false;
    if (c[3] < 0.01 && d[3] < 0.01) return true;
    return [0, 1, 2].every((j) => Math.abs(c[j] - d[j]) <= 1);
  });
}

// --- Check.
const decls: Decl[] = [];
for (const f of FILES)
  parse(fs.readFileSync(path.join(root, f), "utf8"), decls);

const failures = new Map<string, string>(); // one per token
for (const os of ["light", "dark"] as Theme[])
  for (const attr of [null, "light", "dark"] as (Theme | null)[]) {
    const normal = cascade(decls, os, attr, false);
    const old = cascade(decls, os, attr, true);
    const where = `OS ${os}, data-theme ${attr ?? "unset"}`;
    for (const name of normal.keys()) {
      const before = resolve(normal.get(name)!, normal);
      if (!before.includes("color-mix(")) continue;
      const after = resolve(old.get(name)!, old);
      if (failures.has(name)) continue;
      if (after.includes("color-mix("))
        failures.set(name, `${name}: uses color-mix() but has no fallback`);
      else if (!same(evalMixes(before), after, ALPHA_SLACK[name] ?? 0))
        failures.set(
          name,
          `${name} (${where}): fallback is ${after}, color-mix() gives ${evalMixes(before)}`,
        );
    }
  }

if (failures.size) {
  console.error("color-mix() fallbacks out of sync:\n");
  for (const f of failures.values()) console.error(`  ${f}`);
  console.error(
    `\nUpdate the @supports not (color: color-mix(...)) blocks in ${FILES.join(", ")}.`,
  );
  process.exit(1);
}
console.log("✓ color-mix() fallbacks match");
