import React, { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { commands, type ModelInfo, type ModelPerf } from "@/bindings";
import { useModelStore } from "@/stores/modelStore";
import { Tag } from "@/components/shared/Tag";
import { Button } from "../../ui/Button";

/** "12.3 s" or "2 min 5 s" for longer totals. */
const formatSpeech = (
  secs: number,
  units: { short: string; min: string },
): string => {
  if (!Number.isFinite(secs) || secs <= 0) return `0 ${units.short}`;
  if (secs >= 60) {
    const minutes = Math.floor(secs / 60);
    const rest = Math.round(secs % 60);
    return `${minutes} ${units.min} ${rest} ${units.short}`;
  }
  return `${secs.toFixed(1)} ${units.short}`;
};

/** Milliseconds as seconds: 459 -> "0.46 s". */
const formatSeconds = (ms: number) => `${(ms / 1000).toFixed(2)} s`;

/** Real-time speed: seconds of speech per second of compute. */
const realtimeSpeed = (audioSecs: number, computeSecs: number) =>
  computeSecs > 0 ? audioSecs / computeSecs : 0;

interface PerformanceEntry {
  id: string;
  name: string;
  perf?: ModelPerf;
}

/**
 * The Performance page: how fast each model runs on this computer.
 *
 * Two numbers per model, each in its own labelled box:
 * - "Your dictations": the all-time average speed of the user's own
 *   transcriptions with that model (recorded automatically by the backend).
 * - "Benchmark": an explicit measurement on a fixed built-in speech clip.
 */
export const PerformanceSettings: React.FC = () => {
  const { t } = useTranslation();
  const models = useModelStore((s) => s.models);
  const currentModel = useModelStore((s) => s.currentModel);
  const [perf, setPerf] = useState<ModelPerf[]>([]);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    const result = await commands.getModelPerformance();
    if (result.status === "ok") {
      setPerf(result.data);
    } else {
      setError(result.error);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const entries = useMemo<PerformanceEntry[]>(() => {
    const perfById = new Map(perf.map((row) => [row.model_id, row]));
    // `mlx_quant` labels a quantization on ModelInfo when the MLX branch is
    // present; read it defensively so this page also builds on its own.
    type WithMlxQuant = ModelInfo & { mlx_quant?: string | null };
    const list: PerformanceEntry[] = models
      .filter((model) => model.is_downloaded)
      .map((model) => {
        const quant = (model as WithMlxQuant).mlx_quant;
        return {
          id: model.id,
          name: quant ? `${model.name} · ${quant}` : model.name,
          perf: perfById.get(model.id),
        };
      });
    // Models that were measured earlier but are no longer in the registry
    // (removed, or a deleted download) still have their numbers.
    const known = new Set(list.map((entry) => entry.id));
    for (const row of perf) {
      if (!known.has(row.model_id)) {
        list.push({ id: row.model_id, name: row.model_id, perf: row });
      }
    }
    // The model in use first, then most recently measured.
    list.sort((a, b) => {
      const activeDiff =
        Number(b.id === currentModel) - Number(a.id === currentModel);
      if (activeDiff !== 0) return activeDiff;
      return (b.perf?.updated_at ?? 0) - (a.perf?.updated_at ?? 0);
    });
    return list;
  }, [models, perf, currentModel]);

  const benchmark = async (modelId: string) => {
    setBusyId(modelId);
    setError(null);
    try {
      const result = await commands.benchmarkModel(modelId, 3);
      if (result.status === "error") {
        setError(t("settings.performance.error", { error: result.error }));
      }
    } catch (e) {
      setError(
        t("settings.performance.error", {
          error: e instanceof Error ? e.message : String(e),
        }),
      );
    } finally {
      setBusyId(null);
      await load();
    }
  };

  const reset = async () => {
    const result = await commands.clearModelPerformance();
    if (result.status === "error") {
      setError(result.error);
    }
    await load();
  };

  return (
    <div className="max-w-3xl w-full mx-auto space-y-4">
      <div className="px-4 space-y-1">
        <h2 className="text-xs font-medium text-ink-3 uppercase tracking-wide">
          {t("settings.performance.title")}
        </h2>
        <p className="text-xs text-ink-3 leading-relaxed">
          {t("settings.performance.description")}
        </p>
      </div>

      {entries.length === 0 ? (
        <p className="px-4 text-sm text-ink-3">
          {t("settings.performance.empty")}
        </p>
      ) : (
        <>
          <p className="px-4 text-xs text-ink-3 leading-relaxed">
            {t("settings.performance.benchmarkNote")}
          </p>
          <div className="space-y-3">
            {entries.map((entry) => (
              <PerformanceCard
                key={entry.id}
                entry={entry}
                active={entry.id === currentModel}
                busy={busyId === entry.id}
                disabled={busyId !== null}
                onBenchmark={() => void benchmark(entry.id)}
              />
            ))}
          </div>
        </>
      )}

      {error && <p className="px-4 text-xs text-error">{error}</p>}

      {perf.length > 0 && (
        <div className="flex justify-end px-4">
          <Button variant="ghost" size="sm" onClick={() => void reset()}>
            {t("settings.performance.reset")}
          </Button>
        </div>
      )}
    </div>
  );
};

interface PerformanceCardProps {
  entry: PerformanceEntry;
  active: boolean;
  busy: boolean;
  disabled: boolean;
  onBenchmark: () => void;
}

const PerformanceCard: React.FC<PerformanceCardProps> = ({
  entry,
  active,
  busy,
  disabled,
  onBenchmark,
}) => {
  const { t, i18n } = useTranslation();
  const { perf } = entry;
  const benchmark = perf?.benchmark;
  const hasDictations = !!perf && perf.run_count > 0 && perf.compute_secs > 0;
  const dictationSpeed = perf
    ? realtimeSpeed(perf.audio_secs, perf.compute_secs)
    : 0;
  const benchSpeed = benchmark
    ? realtimeSpeed(benchmark.audio_secs, benchmark.avg_ms / 1000)
    : 0;

  return (
    <section className="bg-background border border-line rounded-xl p-4 space-y-3">
      <header className="flex items-center gap-2">
        <h3 className="min-w-0 truncate text-sm font-semibold">{entry.name}</h3>
        {active && <Tag>{t("settings.performance.inUse")}</Tag>}
        <div className="ms-auto shrink-0">
          <Button
            variant="secondary"
            size="sm"
            onClick={onBenchmark}
            disabled={disabled}
          >
            {busy
              ? t("settings.performance.benchmarking")
              : t("settings.performance.benchmark")}
          </Button>
        </div>
      </header>

      <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
        {/* Speed from the user's own transcriptions. */}
        <StatBox title={t("settings.performance.yourDictations")}>
          {hasDictations && perf ? (
            <>
              <BigSpeed value={dictationSpeed} />
              <StatRow
                label={t("settings.performance.transcriptions")}
                value={String(perf.run_count)}
              />
              <StatRow
                label={t("settings.performance.totalSpeech")}
                value={formatSpeech(perf.audio_secs, {
                  short: t("settings.performance.unitSeconds"),
                  min: t("settings.performance.unitMinutes"),
                })}
              />
            </>
          ) : (
            <p className="pt-1 text-xs text-ink-3 leading-relaxed">
              {t("settings.performance.noDictations")}
            </p>
          )}
        </StatBox>

        {/* The explicit benchmark. */}
        <StatBox title={t("settings.performance.benchmarkSection")}>
          {benchmark ? (
            <>
              <BigSpeed value={benchSpeed} />
              <StatRow
                label={t("settings.performance.fastestRun")}
                value={formatSeconds(benchmark.best_ms)}
              />
              <StatRow
                label={t("settings.performance.averageRun")}
                value={formatSeconds(benchmark.avg_ms)}
              />
              <StatRow
                label={t("settings.performance.modelLoad")}
                value={
                  benchmark.load_ms !== null
                    ? formatSeconds(benchmark.load_ms)
                    : t("settings.performance.alreadyLoaded")
                }
              />
              {benchmark.device && (
                <StatRow
                  label={t("settings.performance.hardware")}
                  value={benchmark.device}
                />
              )}
              <StatRow
                label={t("settings.performance.measured")}
                value={new Date(benchmark.at).toLocaleString(i18n.language)}
              />
            </>
          ) : (
            <p className="pt-1 text-xs text-ink-3 leading-relaxed">
              {t("settings.performance.benchmarkHint")}
            </p>
          )}
        </StatBox>
      </div>
    </section>
  );
};

const StatBox: React.FC<{ title: string; children: React.ReactNode }> = ({
  title,
  children,
}) => (
  <div className="rounded-lg border border-line bg-wash px-3 py-2.5 space-y-1.5">
    <div className="text-[11px] font-medium uppercase tracking-wide text-ink-3">
      {title}
    </div>
    {children}
  </div>
);

const BigSpeed: React.FC<{ value: number }> = ({ value }) => {
  const { t } = useTranslation();
  return (
    <div className="flex items-baseline gap-1.5 pb-0.5">
      <span className="text-2xl font-semibold tabular-nums leading-none">
        {value.toFixed(1)}×
      </span>
      <span className="text-xs text-ink-3">
        {t("settings.performance.fasterThanRealtime")}
      </span>
    </div>
  );
};

const StatRow: React.FC<{ label: string; value: string }> = ({
  label,
  value,
}) => (
  <div className="flex items-baseline justify-between gap-2 text-xs">
    <span className="shrink-0 text-ink-3">{label}</span>
    <span className="truncate text-end tabular-nums text-ink-2">{value}</span>
  </div>
);
