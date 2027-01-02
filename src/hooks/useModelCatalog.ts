import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import type { ModelInfo } from "@/bindings";
import { useModelStore } from "@/stores/modelStore";
import {
  isSystemModel,
  toSystemCatalogModel,
} from "@/components/shared/modelTable/tableModel";
import {
  CURATED_ASR,
  groupModels,
  picksFor,
  type CatalogModel,
} from "@/lib/models/catalog";
import { makeGrading } from "@/lib/models/grading";
import { repoIdOf } from "@/lib/models/retired";
import { useMachineTier } from "./useMachineTier";

/**
 * The app's models joined to the catalog by repo, with the picks, groups and
 * grades for these languages on this machine. Shared by onboarding and the
 * Models page; only curated models the app can download, and any the system
 * provides, are offered.
 */
export const useModelCatalog = (languages: string[]) => {
  const { t } = useTranslation();
  const tier = useMachineTier();
  const infos = useModelStore((s) => s.models);

  const infoByRepo = useMemo(() => {
    const map = new Map<string, ModelInfo>();
    for (const info of infos) {
      // A system model has no repo, so its id stands in for one.
      const repo = isSystemModel(info) ? info.id : repoIdOf(info);
      if (repo && !info.is_custom && !map.has(repo)) map.set(repo, info);
    }
    return map;
  }, [infos]);

  const infoFor = (model: CatalogModel) => infoByRepo.get(model.repository);

  const offered = useMemo(
    () => [
      ...CURATED_ASR.filter((m) => infoByRepo.has(m.repository)),
      ...infos.filter(isSystemModel).map((i) => toSystemCatalogModel(i, t)),
    ],
    [infoByRepo, infos, t],
  );

  // Keyed by the codes: callers may pass a new array every render.
  const langsKey = languages.join();
  const langs = useMemo(
    () => (langsKey ? langsKey.split(",") : []),
    [langsKey],
  );

  const picks = useMemo(
    () => picksFor(langs, (m) => infoByRepo.has(m.repository)),
    [langs, infoByRepo],
  );

  const groups = useMemo(
    () => groupModels(langs, tier, offered, picks),
    [langs, tier, offered, picks],
  );

  const grading = useMemo(
    () => makeGrading(langs, tier, picks),
    [langs, tier, picks],
  );

  /** A catalog model for a ModelInfo id (the backend's), if it's offered. */
  const catalogFor = (infoId: string): CatalogModel | undefined =>
    offered.find((m) => infoByRepo.get(m.repository)?.id === infoId);

  return { tier, offered, picks, groups, grading, infoFor, catalogFor };
};
