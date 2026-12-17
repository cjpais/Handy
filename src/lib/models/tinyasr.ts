import type { ModelInfo } from "@/bindings";

// FLEURS error percentages (WER or CER) from the same revision as the packs.
// https://github.com/dkaraush/tinyasr/blob/fe093cb214523821999dc66caca0a5ba0d87c07e/benchmark.html
// Only the pack listed for each language in the upstream README was scored.
// Do not transfer scores to other packs or combine separate Kurdish dialects.
const FLEURS: Record<string, Record<string, number>> = {
  "tinyasr-am": { am: 17.79 },
  "tinyasr-ar": { ar: 5.03 },
  "tinyasr-be": { be: 10.58 },
  "tinyasr-bg-sr-hr-bs-sl-mk": {
    bg: 9.24,
    sr: 6.42,
    hr: 8.67,
    bs: 8.21,
    sl: 10.29,
    mk: 6.04,
  },
  "tinyasr-bn": { bn: 14.45 },
  "tinyasr-el": { el: 10.61 },
  "tinyasr-en-es-it-pt": { es: 5.74, it: 4.88, pt: 6.53 },
  "tinyasr-en-km": { km: 8.63 },
  "tinyasr-en-ru-uk": { en: 7.77, ru: 5.11, uk: 6.55 },
  "tinyasr-fa": { fa: 5.48 },
  "tinyasr-fr-de": { fr: 8.82, de: 7.67 },
  "tinyasr-gu-bn-pa-si-or-as": { gu: 17.56, pa: 16.56, or: 19.67, as: 19.53 },
  "tinyasr-he": { he: 20.33 },
  "tinyasr-hi-mr-ur": { hi: 10.37, mr: 18.16, ur: 13.1 },
  "tinyasr-hu-fi-et": { hu: 13.56, fi: 9.06, et: 9.65 },
  "tinyasr-id-ms": { id: 5.89, ms: 8.49 },
  "tinyasr-ja": { ja: 7.71 },
  "tinyasr-ka-hy": { ka: 13.23, hy: 13.51 },
  "tinyasr-kk-ky": { kk: 7.87, ky: 10.38 },
  "tinyasr-ko": { ko: 5.51 },
  "tinyasr-lt-lv": { lt: 12.08, lv: 6.82 },
  "tinyasr-mn": { mn: 11.89 },
  "tinyasr-my": { my: 6.77 },
  "tinyasr-nl-sv-no-da-is-af": {
    nl: 11.35,
    sv: 14.52,
    nb: 9.51,
    da: 16.8,
    is: 10.76,
    af: 18.8,
  },
  "tinyasr-pl-cs-sk": { pl: 6.98, cs: 7.5, sk: 5.61 },
  "tinyasr-ro-sq": { ro: 10.92 },
  "tinyasr-ta-te-kn-ml": { ta: 25.0, te: 21.22, kn: 19.01, ml: 18.71 },
  "tinyasr-tg": { tg: 11.81 },
  "tinyasr-th-lo": { th: 8.67, lo: 15.0 },
  "tinyasr-tr-az": { tr: 7.55, az: 10.56 },
  "tinyasr-uz": { uz: 10.05 },
  "tinyasr-vi": { vi: 6.78 },
  "tinyasr-yue": { yue: 11.06 },
  "tinyasr-zh": { zh: 9.97 },
};

export function tinyAsrGrades(
  info: Pick<ModelInfo, "source" | "id" | "supported_languages">,
) {
  if (
    typeof info.source !== "object" ||
    !("Url" in info.source) ||
    !info.id.startsWith("tinyasr-")
  )
    return undefined;
  return {
    id: info.id,
    languages: info.supported_languages,
    fleurs: FLEURS[info.id] ?? {},
  };
}
