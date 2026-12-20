import React, { useCallback, useEffect, useRef, useState } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useTranslation } from "react-i18next";
import { Mic, RefreshCw, Square, Play, Send, Volume2 } from "lucide-react";
import { SettingsGroup, SettingContainer, Textarea } from "@/components/ui";
import { Button } from "@/components/ui/Button";
import { Input } from "@/components/ui/Input";
import { ShortcutInput } from "../ShortcutInput";
import type { VoiceInputStatus } from "@/bindings";
import { useSettings } from "@/hooks/useSettings";
import { notify } from "@/stores/noticeStore";
import { VoiceCanvas } from "./VoiceCanvas";
import {
  voiceApi,
  type HermesHealthStatus,
  type HermesMode,
  type VoiceAecMode,
  type VoiceModeKind,
  type VoiceT3ThreadDto,
  type VoiceUiState,
} from "@/lib/voiceApi";

const k = (name: string) => `settings.voiceMode.${name}`;

const VoiceInputHud: React.FC<{
  state: VoiceUiState | null;
  selectedMicrophone?: string | null;
}> = ({ state, selectedMicrophone }) => {
  const { t } = useTranslation();
  const [input, setInput] = useState<VoiceInputStatus>();
  const isActive = state?.active ?? false;
  const isPaused = state?.conversation_state === "paused";

  useEffect(() => {
    if (!isActive) {
      return;
    }

    let disposed = false;
    let timer: number | undefined;
    const poll = async () => {
      try {
        const next = await voiceApi.getInputStatus();
        if (!disposed) setInput(next);
      } catch {
        if (!disposed) setInput(undefined);
      } finally {
        if (!disposed) timer = window.setTimeout(poll, 80);
      }
    };

    void poll();
    return () => {
      disposed = true;
      window.clearTimeout(timer);
    };
  }, [isActive]);

  const configuredMicrophone =
    selectedMicrophone?.toLowerCase() === "default" ? null : selectedMicrophone;
  const activeMicrophone = isActive
    ? (input ?? state)?.active_microphone
    : null;
  const microphone = activeMicrophone || configuredMicrophone;
  const label =
    microphone && microphone.toLowerCase() !== "default"
      ? microphone
      : t(k("defaultMicrophone"));
  const level =
    isActive && !isPaused && activeMicrophone
      ? ((input ?? state)?.input_level ?? 0)
      : 0;

  return (
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      <span className="inline-flex min-w-0 items-center gap-1.5 rounded-md border border-line-strong bg-wash px-2.5 py-1 text-xs">
        <Mic aria-hidden="true" className="shrink-0" size={14} />
        <span className="shrink-0 font-medium">{t(k("activeMicrophone"))}</span>
        <span className="truncate" title={label}>
          {label}
        </span>
      </span>
      {isActive && (
        <div
          role="meter"
          aria-label={t(k("inputLevel"))}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={Math.round(level * 100)}
          className="h-1.5 w-20 overflow-hidden rounded-full bg-wash"
        >
          <div
            className="h-full origin-left rounded-full bg-accent transition-transform duration-100 motion-reduce:transition-none"
            style={{ transform: `scaleX(${level})` }}
          />
        </div>
      )}
    </div>
  );
};

export const VoiceModeSettings: React.FC = () => {
  const { t } = useTranslation();
  const { settings } = useSettings();
  const [state, setState] = useState<VoiceUiState | null>(null);
  const [mode, setMode] = useState<VoiceModeKind>("brainstorm");
  const [aecMode, setAecMode] = useState<VoiceAecMode>("web_rtc_aec3");
  const [hermesMode, setHermesMode] = useState<HermesMode>("hybrid");
  const [hermesUrl, setHermesUrl] = useState("");
  const [hermesHealth, setHermesHealth] = useState<HermesHealthStatus | null>(
    null,
  );
  const [testingHermes, setTestingHermes] = useState(false);
  const [t3ThreadId, setT3ThreadId] = useState("");
  const [providerId, setProviderId] = useState("");
  const [model, setModel] = useState("");
  const [workspacePath, setWorkspacePath] = useState("");
  const [planPath, setPlanPath] = useState("");
  const [planTitle, setPlanTitle] = useState("");
  const [threads, setThreads] = useState<VoiceT3ThreadDto[]>([]);
  const [loadingThreads, setLoadingThreads] = useState(false);
  const [busy, setBusy] = useState(false);
  const hydratedRef = useRef(false);

  const [turnInput, setTurnInput] = useState("");
  const [ttsSample, setTtsSample] = useState("");
  const [delegatePrompt, setDelegatePrompt] = useState("");
  const [delegateLabel, setDelegateLabel] = useState("");
  const [useWorktree, setUseWorktree] = useState(true);

  const refresh = useCallback(async () => {
    try {
      const next = await voiceApi.getState();
      setState(next);
      if (!hydratedRef.current) {
        hydratedRef.current = true;
        setMode(next.saved_mode);
        setAecMode(next.saved_aec_mode);
        setHermesMode(next.saved_hermes_mode);
        setHermesUrl(next.saved_hermes_url ?? "");
        setT3ThreadId(next.saved_t3_thread_id ?? "");
        setProviderId(next.saved_provider_id ?? "");
        setModel(next.saved_model ?? "");
        setWorkspacePath(next.saved_workspace_path ?? "");
      }
    } catch (error) {
      console.error("Failed to fetch voice state", error);
    }
  }, []);

  const refreshThreads = useCallback(
    async (silent = false) => {
      setLoadingThreads(true);
      try {
        const list = await voiceApi.listT3Threads(20);
        setThreads(list);
      } catch (error) {
        console.error("Failed to list T3 threads", error);
        if (!silent) {
          notify({ title: t(k("t3LoadFailed")), detail: String(error) });
        }
      } finally {
        setLoadingThreads(false);
      }
    },
    [t],
  );

  useEffect(() => {
    let disposed = false;
    let unlisten: UnlistenFn | undefined;
    let refreshTimer: number | undefined;
    let refreshing = false;
    let refreshPending = false;

    const scheduleRefresh = () => {
      if (disposed || refreshTimer !== undefined) return;
      if (refreshing) {
        refreshPending = true;
        return;
      }

      refreshTimer = window.setTimeout(() => {
        refreshTimer = undefined;
        refreshing = true;
        void refresh().finally(() => {
          refreshing = false;
          if (refreshPending) {
            refreshPending = false;
            scheduleRefresh();
          }
        });
      }, 80);
    };

    void listen("voice-state-changed", scheduleRefresh)
      .then((stopListening) => {
        if (disposed) {
          stopListening();
          return;
        }
        unlisten = stopListening;
      })
      .catch((error) => {
        console.error("Failed to listen for voice state changes", error);
      })
      .finally(scheduleRefresh);

    const fallbackTimer = window.setInterval(scheduleRefresh, 10_000);
    return () => {
      disposed = true;
      unlisten?.();
      window.clearTimeout(refreshTimer);
      window.clearInterval(fallbackTimer);
    };
  }, [refresh]);

  useEffect(() => {
    void refreshThreads(true);
  }, [refreshThreads]);

  const handleToggleConversation = async () => {
    setBusy(true);
    try {
      const next = state?.active
        ? await voiceApi.stopConversation()
        : await voiceApi.startConversation({
            mode,
            aec_mode: aecMode,
            hermes_mode: hermesMode,
            hermes_url: hermesUrl.trim(),
            t3_thread_id: t3ThreadId.trim() || null,
            provider_id: providerId.trim() || null,
            model: model.trim() || null,
            workspace_path: workspacePath.trim() || null,
            plan_path: planPath.trim() || null,
            plan_title: planTitle.trim() || null,
          });
      setState(next);
      setHermesHealth(null);
    } catch (error) {
      notify({ title: t(k("actionFailed")), detail: String(error) });
    } finally {
      setBusy(false);
    }
  };

  const handleTestHermes = async () => {
    setTestingHermes(true);
    try {
      setHermesHealth(await voiceApi.checkHermesStatus(hermesUrl.trim()));
    } catch (error) {
      setHermesHealth({ ok: false, version: null, error: String(error) });
    } finally {
      setTestingHermes(false);
    }
  };

  const handleSendTurn = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = turnInput.trim();
    if (!trimmed) return;
    setBusy(true);
    try {
      const next = await voiceApi.sendTurn(trimmed);
      setState(next);
      setTurnInput("");
    } catch (error) {
      notify({ title: t(k("actionFailed")), detail: String(error) });
    } finally {
      setBusy(false);
    }
  };

  const handleSpeakTest = async () => {
    const text = ttsSample.trim() || t(k("ttsSampleDefault"));
    try {
      await voiceApi.speakTest(text);
      await refresh();
    } catch (error) {
      notify({ title: t(k("actionFailed")), detail: String(error) });
    }
  };

  const handleStopSpeaking = async () => {
    try {
      await voiceApi.stopSpeaking();
      await refresh();
    } catch (error) {
      notify({ title: t(k("actionFailed")), detail: String(error) });
    }
  };

  const handleDelegate = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = delegatePrompt.trim();
    if (!trimmed) return;
    setBusy(true);
    try {
      await voiceApi.delegateTask(
        trimmed,
        delegateLabel.trim() || null,
        useWorktree ? "worktree" : null,
      );
      setDelegatePrompt("");
      setDelegateLabel("");
      await refresh();
    } catch (error) {
      notify({ title: t(k("actionFailed")), detail: String(error) });
    } finally {
      setBusy(false);
    }
  };

  const handleCancelTask = async (taskId: string) => {
    try {
      await voiceApi.cancelTask(taskId);
      await refresh();
    } catch (error) {
      notify({ title: t(k("actionFailed")), detail: String(error) });
    }
  };

  const isActive = state?.active ?? false;
  const currentHermesMode = isActive ? state?.hermes_mode : hermesMode;
  const hermesConnected = isActive ? state?.hermes_connected : hermesHealth?.ok;
  const hermesStatus =
    currentHermesMode === "off"
      ? "hermesOff"
      : hermesConnected
        ? "hermesConnected"
        : hermesHealth || isActive
          ? "hermesUnavailable"
          : "hermesUntested";

  return (
    <div className="max-w-5xl w-full mx-auto space-y-6">
      <VoiceCanvas
        state={state}
        busy={busy}
        selectedT3ThreadId={t3ThreadId}
        onStartOrStop={handleToggleConversation}
        onRefresh={refresh}
      />

      <VoiceInputHud
        key={String(isActive)}
        state={state}
        selectedMicrophone={settings?.selected_microphone}
      />

      <SettingsGroup title={t(k("sessionGroup"))}>
        <ShortcutInput shortcutId="voice_mode" grouped={true} />
        <SettingContainer
          title={t(k("statusLabel"))}
          description={t(k("statusDescription"))}
          grouped
        >
          <div className="flex items-center gap-2">
            <span className="rounded-md border border-line-strong bg-wash px-2.5 py-1 text-xs font-medium">
              {state
                ? `${state.conversation_state} (${state.turn_count})`
                : t(k("loading"))}
            </span>
            <Button
              variant={isActive ? "danger" : "primary"}
              size="sm"
              disabled={busy}
              onClick={handleToggleConversation}
            >
              <span className="inline-flex items-center gap-1.5">
                {isActive ? <Square size={14} /> : <Play size={14} />}
                {isActive ? t(k("stopButton")) : t(k("startButton"))}
              </span>
            </Button>
          </div>
        </SettingContainer>

        <SettingContainer
          title={t(k("modeLabel"))}
          description={t(k("modeDescription"))}
          grouped
        >
          <select
            value={mode}
            disabled={isActive}
            onChange={(e) => setMode(e.target.value as VoiceModeKind)}
            className="rounded-md border border-line-strong bg-wash px-2.5 py-1.5 text-sm"
          >
            <option value="brainstorm">{t(k("modeBrainstorm"))}</option>
            <option value="pair_programming">
              {t(k("modePairProgramming"))}
            </option>
            <option value="background_companion">
              {t(k("modeBackgroundCompanion"))}
            </option>
          </select>
        </SettingContainer>

        <SettingContainer
          title={t(k("aecLabel"))}
          description={t(k("aecDescription"))}
          grouped
        >
          <select
            value={aecMode}
            disabled={isActive}
            onChange={(e) => setAecMode(e.target.value as VoiceAecMode)}
            className="rounded-md border border-line-strong bg-wash px-2.5 py-1.5 text-sm"
          >
            <option value="web_rtc_aec3">{t(k("aecWebRtc"))}</option>
            <option value="bypass">{t(k("aecBypass"))}</option>
          </select>
        </SettingContainer>

        <SettingContainer
          title={t(k("t3ThreadLabel"))}
          description={t(k("t3ThreadDescription"))}
          layout="stacked"
          grouped
        >
          <div className="flex items-center gap-2">
            <select
              value={t3ThreadId}
              disabled={isActive}
              onChange={(e) => setT3ThreadId(e.target.value)}
              className="flex-1 rounded-md border border-line-strong bg-wash px-2.5 py-1.5 text-sm"
            >
              <option value="">{t(k("t3ThreadNone"))}</option>
              {threads.map((thread) => (
                <option key={thread.id} value={thread.id}>
                  {thread.project
                    ? `[${thread.project}] ${thread.title}`
                    : thread.title}
                </option>
              ))}
            </select>
            <Button
              variant="secondary"
              size="sm"
              disabled={loadingThreads || isActive}
              onClick={() => refreshThreads(false)}
            >
              <span className="inline-flex items-center gap-1.5">
                <RefreshCw
                  size={14}
                  className={loadingThreads ? "animate-spin" : ""}
                />
                {t(k("refreshThreads"))}
              </span>
            </Button>
          </div>
        </SettingContainer>

        <div className="px-4 py-2">
          <h3 className="mb-2 text-sm font-medium">{t(k("hermesAgent"))}</h3>
          <div className="grid gap-2">
            <div className="flex flex-wrap items-center gap-2">
              <select
                aria-label={t(k("hermesAgent"))}
                value={hermesMode}
                disabled={isActive || busy}
                onChange={(event) =>
                  setHermesMode(event.target.value as HermesMode)
                }
                className="rounded-md border border-line-strong bg-wash px-2.5 py-1.5 text-sm"
              >
                <option value="hybrid">{t(k("hermesHybrid"))}</option>
                <option value="direct">{t(k("hermesDirect"))}</option>
                <option value="off">{t(k("hermesOff"))}</option>
              </select>
              <span
                role="status"
                className="rounded-full border border-line-strong px-2 py-0.5 text-xs"
              >
                {t(k(hermesStatus))}
                {hermesStatus === "hermesConnected" &&
                  hermesHealth?.version && (
                    <span className="ml-1">{hermesHealth.version}</span>
                  )}
              </span>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Input
                aria-label={t(k("hermesGatewayUrl"))}
                value={hermesUrl}
                disabled={
                  isActive || busy || testingHermes || hermesMode === "off"
                }
                onChange={(event) => {
                  setHermesUrl(event.target.value);
                  setHermesHealth(null);
                }}
                placeholder={t(k("hermesGatewayUrl"))}
              />
              <Button
                variant="secondary"
                size="sm"
                disabled={testingHermes || hermesMode === "off"}
                onClick={handleTestHermes}
              >
                <RefreshCw
                  size={14}
                  className={testingHermes ? "animate-spin" : ""}
                />
                {t(k("hermesTestConnection"))}
              </Button>
            </div>
            {hermesMode !== "off" && hermesHealth?.error && (
              <p className="text-xs text-mid-gray">{hermesHealth.error}</p>
            )}
          </div>
        </div>

        {!t3ThreadId && currentHermesMode !== "direct" && (
          <SettingContainer
            title={t(k("llmProviderLabel"))}
            description={t(k("llmProviderDescription"))}
            layout="stacked"
            grouped
          >
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
              <select
                value={providerId}
                disabled={isActive}
                onChange={(e) => setProviderId(e.target.value)}
                className="rounded-md border border-line-strong bg-wash px-2.5 py-1.5 text-sm"
              >
                <option value="">{t(k("llmProviderDefault"))}</option>
                {(settings?.post_process_providers ?? []).map((provider) => (
                  <option key={provider.id} value={provider.id}>
                    {provider.label}
                  </option>
                ))}
              </select>
              <Input
                value={model}
                disabled={isActive}
                onChange={(e) => setModel(e.target.value)}
                placeholder={t(k("llmModelPlaceholder"))}
              />
            </div>
          </SettingContainer>
        )}

        <SettingContainer
          title={t(k("workspaceLabel"))}
          description={t(k("workspaceDescription"))}
          layout="stacked"
          grouped
        >
          <Input
            value={workspacePath}
            disabled={isActive}
            onChange={(e) => setWorkspacePath(e.target.value)}
            placeholder={t(k("workspacePlaceholder"))}
          />
        </SettingContainer>

        <SettingContainer
          title={t(k("planConfigLabel"))}
          description={t(k("planConfigDescription"))}
          layout="stacked"
          grouped
        >
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <Input
              value={planTitle}
              disabled={isActive}
              onChange={(e) => setPlanTitle(e.target.value)}
              placeholder={t(k("planTitlePlaceholder"))}
            />
            <Input
              value={planPath}
              disabled={isActive}
              onChange={(e) => setPlanPath(e.target.value)}
              placeholder={t(k("planPathPlaceholder"))}
            />
          </div>
        </SettingContainer>

        {state?.last_error && (
          <div className="px-4 py-2 text-xs text-danger">
            {state.last_error}
          </div>
        )}
      </SettingsGroup>

      <SettingsGroup title={t(k("controlsGroup"))}>
        <SettingContainer
          title={t(k("sendTurnLabel"))}
          description={t(k("sendTurnDescription"))}
          layout="stacked"
          grouped
        >
          <form onSubmit={handleSendTurn} className="flex items-center gap-2">
            <Input
              value={turnInput}
              disabled={!isActive || busy}
              onChange={(e) => setTurnInput(e.target.value)}
              placeholder={t(k("sendTurnPlaceholder"))}
              className="flex-1"
            />
            <Button
              type="submit"
              variant="primary"
              size="sm"
              disabled={!isActive || busy || !turnInput.trim()}
            >
              <span className="inline-flex items-center gap-1.5">
                <Send size={14} />
                {t(k("sendTurnButton"))}
              </span>
            </Button>
          </form>
        </SettingContainer>

        <SettingContainer
          title={t(k("ttsTestLabel"))}
          description={
            state?.piper_available
              ? t(k("ttsReadyDescription"))
              : t(k("ttsUnavailableDescription"))
          }
          layout="stacked"
          grouped
        >
          <div className="flex items-center gap-2">
            <Input
              value={ttsSample}
              onChange={(e) => setTtsSample(e.target.value)}
              placeholder={t(k("ttsSampleDefault"))}
              className="flex-1"
            />
            <Button variant="secondary" size="sm" onClick={handleSpeakTest}>
              <span className="inline-flex items-center gap-1.5">
                <Volume2 size={14} />
                {t(k("speakButton"))}
              </span>
            </Button>
            {state?.tts_speaking && (
              <Button variant="danger" size="sm" onClick={handleStopSpeaking}>
                {t(k("stopSpeakingButton"))}
              </Button>
            )}
          </div>
        </SettingContainer>
      </SettingsGroup>

      <SettingsGroup title={t(k("livingPlanGroup"))}>
        <div className="p-4 space-y-2">
          {state?.plan_path && (
            <div className="text-xs text-text-secondary break-all">
              {state.plan_path}
            </div>
          )}
          <pre className="whitespace-pre-wrap rounded-md border border-line-strong bg-wash p-3 text-xs font-mono max-h-64 overflow-y-auto">
            {state?.plan_markdown || t(k("emptyPlan"))}
          </pre>
        </div>
      </SettingsGroup>

      <SettingsGroup title={t(k("delegationGroup"))}>
        <SettingContainer
          title={t(k("delegateLabel"))}
          description={t(k("delegateDescription"))}
          layout="stacked"
          grouped
        >
          <form onSubmit={handleDelegate} className="space-y-2">
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
              <Input
                value={delegateLabel}
                onChange={(e) => setDelegateLabel(e.target.value)}
                placeholder={t(k("delegateLabelPlaceholder"))}
              />
              <label className="flex items-center gap-2 text-xs">
                <input
                  type="checkbox"
                  checked={useWorktree}
                  onChange={(e) => setUseWorktree(e.target.checked)}
                />
                <span>{t(k("delegateWorktree"))}</span>
              </label>
            </div>
            <Textarea
              value={delegatePrompt}
              onChange={(e) => setDelegatePrompt(e.target.value)}
              placeholder={t(k("delegateTaskPlaceholder"))}
              rows={3}
            />
            <div>
              <Button
                type="submit"
                variant="primary"
                size="sm"
                disabled={busy || !delegatePrompt.trim()}
              >
                {t(k("delegateButton"))}
              </Button>
            </div>
          </form>
        </SettingContainer>

        <div className="p-4 space-y-2">
          {state && state.tasks.length > 0 ? (
            state.tasks.map((task) => (
              <div
                key={task.task_id}
                className="flex items-start justify-between gap-3 rounded-md border border-line-strong bg-wash p-3 text-xs"
              >
                <div className="min-w-0 space-y-1">
                  <div className="font-medium">
                    {task.label} · <span>{task.work_state}</span>
                  </div>
                  {task.summary && (
                    <div className="text-text-secondary whitespace-pre-wrap break-words">
                      {task.summary}
                    </div>
                  )}
                </div>
                {task.work_state === "working" && (
                  <Button
                    variant="secondary"
                    size="sm"
                    onClick={() => handleCancelTask(task.task_id)}
                  >
                    {t(k("cancelTaskButton"))}
                  </Button>
                )}
              </div>
            ))
          ) : (
            <div className="text-xs text-text-secondary">{t(k("noTasks"))}</div>
          )}
        </div>
      </SettingsGroup>
    </div>
  );
};
