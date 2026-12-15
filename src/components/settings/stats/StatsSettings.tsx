import React, { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { commands, events, type DictationStats } from "@/bindings";

// Words per minute for an average typist, the baseline behind "time saved".
const TYPING_WPM = 40;

function compact(n: number): string {
  return n >= 1000
    ? `${(n / 1000).toFixed(n >= 10000 ? 0 : 1)}k`
    : String(Math.round(n));
}

function duration(seconds: number): string {
  if (seconds < 60) return `${Math.round(seconds)}s`;
  const minutes = seconds / 60;
  if (minutes < 60) return `${Math.round(minutes)}m`;
  return `${(minutes / 60).toFixed(1)}h`;
}

const StatCard: React.FC<{
  label: string;
  value: string;
  sub?: string;
}> = ({ label, value, sub }) => (
  <div className="bg-background border border-line rounded-lg px-4 py-3 flex flex-col gap-1">
    <span className="text-xs font-medium text-ink-3 uppercase tracking-wide">
      {label}
    </span>
    <span className="text-3xl font-semibold leading-none tracking-tight">
      {value}
    </span>
    {sub && <span className="text-xs text-ink-2 mt-1">{sub}</span>}
  </div>
);

export const StatsSettings: React.FC = () => {
  const { t } = useTranslation();
  const [stats, setStats] = useState<DictationStats | null>(null);

  const load = useCallback(async () => {
    try {
      const result = await commands.getDictationStats();
      if (result.status === "ok") setStats(result.data);
    } catch (error) {
      console.error("Failed to load dictation stats:", error);
    }
  }, []);

  useEffect(() => {
    void load();
    const unlisten = events.historyUpdatePayload.listen(() => {
      void load();
    });
    const timer = window.setInterval(() => void load(), 15000);
    return () => {
      unlisten.then((fn) => fn());
      window.clearInterval(timer);
    };
  }, [load]);

  const savedSeconds = stats
    ? Math.max(0, (stats.total_words / TYPING_WPM) * 60 - stats.total_seconds)
    : 0;
  const maxDay = Math.max(1, ...(stats?.week ?? []).map((d) => d.words));
  const estimated = stats ? stats.total_count - stats.measured_count : 0;

  return (
    <div className="max-w-3xl w-full mx-auto space-y-6">
      <div className="space-y-2">
        <h2 className="px-4 text-xs font-medium text-ink-3 uppercase tracking-wide">
          {t("settings.stats.title")}
        </h2>

        <div className="grid grid-cols-2 gap-3">
          <StatCard
            label={t("settings.stats.wordsToday")}
            value={compact(stats?.today_words ?? 0)}
            sub={
              stats && stats.today_count > 0
                ? t("settings.stats.dictations", {
                    n: stats.today_count,
                    time: duration(stats.today_seconds),
                  })
                : t("settings.stats.empty")
            }
          />
          <StatCard
            label={t("settings.stats.streak")}
            value={`${stats?.streak ?? 0}`}
            sub={
              (stats?.streak ?? 0) > 0
                ? t("settings.stats.keepGoing")
                : t("settings.stats.startStreak")
            }
          />
          <StatCard
            label={t("settings.stats.avgWpm")}
            value={`${Math.round(stats?.avg_wpm ?? 0)}`}
            sub={t("settings.stats.allTime", {
              words: compact(stats?.total_words ?? 0),
              n: stats?.total_count ?? 0,
            })}
          />
          <StatCard
            label={t("settings.stats.timeSaved")}
            value={duration(savedSeconds)}
            sub={t("settings.stats.vsTyping", { wpm: TYPING_WPM })}
          />
        </div>

        <div className="bg-background border border-line rounded-lg p-4">
          <div className="text-xs font-medium text-ink-3 uppercase tracking-wide mb-4">
            {t("settings.stats.last7Days")}
          </div>
          <div className="flex items-end gap-2 h-32">
            {(stats?.week ?? []).map((day, index, all) => {
              const isToday = index === all.length - 1;
              const height = Math.max(
                4,
                Math.round((day.words / maxDay) * 100),
              );
              return (
                <div
                  key={day.date}
                  className="flex-1 h-full flex flex-col justify-end items-center gap-2"
                  title={`${day.date}: ${day.words}`}
                >
                  <span className="text-[11px] text-ink-2">
                    {day.words > 0 ? compact(day.words) : ""}
                  </span>
                  <div
                    className={`w-full rounded-t-md transition-[height] duration-300 ${
                      isToday ? "bg-logo-primary" : "bg-logo-primary/40"
                    }`}
                    style={{ height: `${height}%` }}
                  />
                  <span>
                    <span className="text-[11px] text-ink-3">{day.label}</span>
                  </span>
                </div>
              );
            })}
          </div>
        </div>

        {estimated > 0 && (
          <p className="px-4 text-xs text-ink-3">
            {t("settings.stats.estimatedNote", { n: estimated })}
          </p>
        )}
      </div>
    </div>
  );
};
