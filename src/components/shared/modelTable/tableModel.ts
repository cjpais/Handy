import type { TFunction } from "i18next";
import { catalog } from "@handy-computer/models";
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

// MLX models arrive as a whole HF repo snapshot and run on the Python MLX
// engine instead of transcribe.cpp.
export const isMlxModel = (model: ModelInfo): boolean =>
  typeof model.source === "object" && "HuggingFaceSnapshot" in model.source;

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

// MLX families adopt the language scores of the GGUF catalog model with the
// same id (the same model, different runtime), so an MLX row is graded for
// your languages exactly like its GGUF sibling. Only accuracy comes from
// there; its speed stays unmeasured (see TableModel.speedMeasured).
const CATALOG_BY_ID = new Map(
  catalog.models
    .filter((m) => m.role === "asr")
    .map((m) => [m.id.toLowerCase(), m] as const),
);
const MLX_SCORE_ALIASES: Record<string, string> = {
  "sensevoice-small": "sensevoicesmall",
};
const scoreModelForMlx = (family: string) =>
  CATALOG_BY_ID.get(family.toLowerCase()) ??
  CATALOG_BY_ID.get(MLX_SCORE_ALIASES[family.toLowerCase()] ?? "");

/** An app model as the table shows it, joined to its catalog entry by repo. */
export const toTableModel = (info: ModelInfo, t: TFunction): TableModel => {
  const repo = repoIdOf(info);
  const mlx =
    info.mlx_family && info.mlx_quant
      ? { family: info.mlx_family, quant: info.mlx_quant }
      : undefined;
  const model =
    (info.is_custom || !repo ? undefined : CATALOG_BY_REPO.get(repo)) ??
    (mlx ? scoreModelForMlx(mlx.family) : undefined);
  return {
    id: info.id,
    name: getTranslatedModelName(info, t),
    description: getTranslatedModelDescription(info, t),
    languages: info.supported_languages,
    streaming: info.supports_streaming,
    translate: info.supports_translation,
    sizeMb: Number(info.size_mb),
    // The file's own, so a different quant found on disk says so.
    quant: quantOf(info.filename) ?? info.mlx_quant ?? model?.quant ?? null,
    kind: info.is_custom
      ? "custom"
      : isLegacyModel(info)
        ? "legacy"
        : mlx
          ? "catalog"
          : model?.curated
            ? "curated"
            : "catalog",
    // MLX rows use the GGUF catalog entry's language scores, but MLX speed
    // isn't measured in the catalog, so the row shows speed as untested.
    model,
    speedMeasured: !mlx,
    mlx,
  };
};
