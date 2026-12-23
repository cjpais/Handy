import type { TFunction } from "i18next";
import { catalog, type CatalogModel } from "@handy-computer/models";
import type { ModelInfo } from "@/bindings";
import { repoIdOf } from "@/lib/models/retired";
import {
  getTranslatedModelDescription,
  getTranslatedModelName,
} from "@/lib/utils/modelTranslation";
import type { TableModel } from "./context";

// Legacy (Url-sourced .bin) models still run from disk but aren't offered.
export const isLegacyModel = (model: ModelInfo): boolean =>
  typeof model.source === "object" && "Url" in model.source;

// Provided and managed by the OS: nothing for Handy to download or delete.
export const isSystemModel = (model: ModelInfo): boolean =>
  model.source === "System";

/**
 * A system model in the catalog's shape, so it can sit beside the catalog's own
 * and show which languages it lacks. The catalog has no results for it, so it's
 * never graded or a pick.
 */
export const toSystemCatalogModel = (
  info: ModelInfo,
  t: TFunction,
): CatalogModel => ({
  id: info.id,
  name: getTranslatedModelName(info, t),
  description: getTranslatedModelDescription(info, t),
  repository: info.id,
  revision: "",
  previousRevisions: [],
  license: "other",
  family: "",
  parameters: null,
  languages: info.supported_languages,
  capabilities: {
    streaming: info.supports_streaming,
    translate: info.supports_translation,
    languageDetection: info.supports_language_detection,
    timestamps: false,
  },
  quant: "",
  role: "asr",
  curated: false,
  files: {},
});

// Extract a GGUF quantization label from a filename, if present (e.g. "Q8_0").
const quantOf = (filename: string): string | null => {
  const match = filename.match(
    /[._-](IQ\d+_\w+|Q\d+(?:_\w+)?|F16|BF16|F32)\.gguf$/i,
  );
  return match ? match[1].toUpperCase() : null;
};

const CATALOG_BY_REPO = new Map(
  catalog.models
    .filter((m) => m.role === "asr")
    .map((m) => [m.repository, m] as const),
);

/** An app model as the table shows it, joined to its catalog entry by repo. */
export const toTableModel = (info: ModelInfo, t: TFunction): TableModel => {
  const repo = repoIdOf(info);
  const model = isSystemModel(info)
    ? toSystemCatalogModel(info, t)
    : info.is_custom || !repo
      ? undefined
      : CATALOG_BY_REPO.get(repo);
  return {
    id: info.id,
    name: getTranslatedModelName(info, t),
    description: getTranslatedModelDescription(info, t),
    languages: info.supported_languages,
    streaming: info.supports_streaming,
    translate: info.supports_translation,
    sizeMb: Number(info.size_mb),
    // The file's own, so a different quant found on disk says so.
    quant: (quantOf(info.filename) ?? model?.quant) || null,
    kind: info.is_custom
      ? "custom"
      : isLegacyModel(info)
        ? "legacy"
        : isSystemModel(info)
          ? "system"
          : model?.curated
            ? "curated"
            : "catalog",
    model,
  };
};
