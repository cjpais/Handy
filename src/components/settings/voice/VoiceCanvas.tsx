import React, { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  Copy,
  GitBranch,
  Pause,
  Play,
  Send,
  Sparkles,
  Square,
  Wrench,
} from "lucide-react";
import { listen } from "@tauri-apps/api/event";
import { Button } from "@/components/ui/Button";
import { Input } from "@/components/ui/Input";
import { notify } from "@/stores/noticeStore";
import {
  voiceApi,
  type VoiceSessionRecordSummary,
  type VoiceUiState,
} from "@/lib/voiceApi";
import "./VoiceCanvas.css";

const k = (name: string) => `settings.voiceMode.${name}`;
const MermaidDiagram = React.lazy(() =>
  import("./MermaidDiagram").then((module) => ({
    default: module.MermaidDiagram,
  })),
);

interface VoiceCanvasProps {
  state: VoiceUiState | null;
  busy: boolean;
  selectedT3ThreadId: string;
  onStartOrStop: () => Promise<void>;
  onRefresh: () => Promise<void>;
}

export const VoiceCanvas: React.FC<VoiceCanvasProps> = ({
  state,
  busy,
  selectedT3ThreadId,
  onStartOrStop,
  onRefresh,
}) => {
  const { t } = useTranslation();
  const [rightTab, setRightTab] = useState<"diagrams" | "plan">("diagrams");
  const [activeDiagramIdx, setActiveDiagramIdx] = useState(0);
  const [turnInput, setTurnInput] = useState("");
  const [sending, setSending] = useState(false);
  const [sendingToT3, setSendingToT3] = useState(false);
  const [sendingApproval, setSendingApproval] = useState(false);
  const [micLevel, setMicLevel] = useState(0);
  const [records, setRecords] = useState<VoiceSessionRecordSummary[]>([]);
  const [savingRecord, setSavingRecord] = useState(false);
  const chatEndRef = useRef<HTMLDivElement>(null);
  const prevDiagramCountRef = useRef(0);

  const isActive = state?.active ?? false;
  const convState = state?.conversation_state ?? "off";
  const diagrams = state?.diagrams ?? [];
  const transcript = state?.transcript ?? [];
  const liveTasks = (state?.tasks ?? []).filter(
    (task) =>
      task.work_state === "working" && (task.progress || task.pending_approval),
  );

  useEffect(() => {
    let disposed = false;
    const refresh = () => {
      void voiceApi.listSessionRecords().then(
        (newRecords) => {
          if (!disposed) setRecords(newRecords);
        },
        (error: unknown) => {
          if (!disposed) {
            notify({ title: t(k("actionFailed")), detail: String(error) });
          }
        },
      );
    };
    const listener = listen("voice-archive-changed", refresh);
    refresh();
    return () => {
      disposed = true;
      void listener.then((unlisten) => unlisten());
    };
  }, [isActive, t]);

  const handleSaveRecord = async (target: "archive" | "kb" | "wiki") => {
    setSavingRecord(true);
    try {
      if (target === "archive") {
        const record = await voiceApi.saveSessionRecord();
        notify({ title: t(k("recordSaved")), detail: record.filename });
      } else {
        await voiceApi.promoteSessionRecord(target);
        notify({ title: t(k("promotionStarted")) });
      }
    } catch (error) {
      notify({ title: t(k("actionFailed")), detail: String(error) });
    } finally {
      setSavingRecord(false);
    }
  };

  // Subscribe to live mic-level events so the shimmering orb breathes with your voice.
  useEffect(() => {
    if (!isActive) {
      setMicLevel(0);
      return;
    }
    let unlisten: (() => void) | undefined;
    listen<number[]>("mic-level", (event) => {
      const levels = event.payload;
      if (Array.isArray(levels) && levels.length > 0) {
        const avg = levels.reduce((a, b) => a + b, 0) / levels.length;
        setMicLevel(Math.min(1, Math.max(0, avg * 1.4)));
      }
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  }, [isActive]);

  // Auto-scroll transcript when new turns arrive.
  useEffect(() => {
    chatEndRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [transcript.length]);

  // Auto-focus Diagrams tab when the Voice Brain draws a new diagram.
  useEffect(() => {
    if (diagrams.length > prevDiagramCountRef.current) {
      setRightTab("diagrams");
      setActiveDiagramIdx(diagrams.length - 1);
    }
    prevDiagramCountRef.current = diagrams.length;
  }, [diagrams.length]);

  const safeDiagramIdx =
    diagrams.length > 0 ? Math.min(activeDiagramIdx, diagrams.length - 1) : 0;
  const currentDiagram = diagrams[safeDiagramIdx] ?? null;

  const handleOrbClick = async () => {
    if (busy) return;
    try {
      if (!isActive) {
        await onStartOrStop();
        return;
      }
      if (convState === "speaking" || state?.tts_speaking) {
        await voiceApi.stopSpeaking();
      } else if (convState === "paused") {
        await voiceApi.resumeConversation();
      } else {
        await voiceApi.pauseConversation();
      }
      await onRefresh();
    } catch (error) {
      notify({ title: t(k("actionFailed")), detail: String(error) });
    }
  };

  const handleSendTurn = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = turnInput.trim();
    if (!trimmed || !isActive) return;
    setSending(true);
    try {
      await voiceApi.sendTurn(trimmed);
      setTurnInput("");
      await onRefresh();
    } catch (error) {
      notify({ title: t(k("actionFailed")), detail: String(error) });
    } finally {
      setSending(false);
    }
  };

  const handleHermesApproval = async (
    taskId: string,
    approvalId: string,
    decision: "once" | "deny",
  ) => {
    setSendingApproval(true);
    try {
      await voiceApi.approveHermesTask(decision, taskId, approvalId);
      await onRefresh();
    } catch (error) {
      notify({ title: t(k("actionFailed")), detail: String(error) });
    } finally {
      setSendingApproval(false);
    }
  };

  const handleCopyHandoff = async () => {
    const md = state?.handoff_markdown || state?.plan_markdown || "";
    if (!md.trim()) return;
    try {
      await navigator.clipboard.writeText(md);
      notify({ title: t(k("copiedHandoff")) });
    } catch (error) {
      notify({ title: t(k("actionFailed")), detail: String(error) });
    }
  };

  const handleSendPlanToT3 = async () => {
    setSendingToT3(true);
    try {
      const msg = await voiceApi.sendPlanToT3(
        selectedT3ThreadId.trim() || state?.t3_thread_id || null,
      );
      notify({ title: t(k("sentToT3")), detail: msg });
    } catch (error) {
      notify({ title: t(k("actionFailed")), detail: String(error) });
    } finally {
      setSendingToT3(false);
    }
  };

  const orbScale = convState === "listening" ? 1 + micLevel * 0.16 : 1;

  return (
    <div className="rounded-xl border border-line-strong bg-wash/60 overflow-hidden">
      {/* Interactive Shimmering Live Orb Header */}
      <div className="flex flex-wrap items-center justify-between gap-4 border-b border-line-strong px-4 py-3">
        <div className="flex items-center gap-3.5 min-w-0">
          <button
            type="button"
            onClick={handleOrbClick}
            title={t(k("orbClickHint"))}
            className={`voice-canvas-orb-wrap voice-canvas-orb--${convState}`}
          >
            <span
              className="voice-canvas-orb-halo"
              style={{ transform: `scale(${orbScale})` }}
            />
            <span className="voice-canvas-orb-ring" />
            <span
              className="voice-canvas-orb-core"
              style={{ transform: `scale(${orbScale})` }}
            />
          </button>

          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <span className="text-sm font-semibold">
                {t(k("canvasTitle"))}
              </span>
              <span className="rounded-full border border-line-strong bg-wash px-2 py-0.5 text-[11px] font-medium capitalize">
                {convState}
              </span>
              {state?.provider_id && (
                <span className="text-[11px] text-text-secondary truncate">
                  {state.provider_id}
                  {state.model ? ` · ${state.model}` : ""}
                </span>
              )}
            </div>
            <div className="text-xs text-text-secondary mt-0.5">
              {isActive ? t(k("canvasActiveHint")) : t(k("canvasIdleHint"))}
            </div>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {isActive && (
            <Button
              variant="secondary"
              size="sm"
              disabled={busy}
              onClick={handleOrbClick}
            >
              <span className="inline-flex items-center gap-1.5">
                {convState === "paused" ? (
                  <Play size={13} />
                ) : (
                  <Pause size={13} />
                )}
                {convState === "paused"
                  ? t(k("resumeButton"))
                  : t(k("pauseButton"))}
              </span>
            </Button>
          )}
          <Button
            variant={isActive ? "danger" : "primary"}
            size="sm"
            disabled={busy}
            onClick={onStartOrStop}
          >
            <span className="inline-flex items-center gap-1.5">
              {isActive ? <Square size={13} /> : <Play size={13} />}
              {isActive ? t(k("stopButton")) : t(k("startButton"))}
            </span>
          </Button>
          <Button
            variant="secondary"
            size="sm"
            onClick={handleCopyHandoff}
            disabled={!state?.handoff_markdown && !state?.plan_markdown}
          >
            <span className="inline-flex items-center gap-1.5">
              <Copy size={13} />
              {t(k("copyHandoffButton"))}
            </span>
          </Button>
          <Button
            variant="secondary"
            size="sm"
            disabled={sendingToT3}
            onClick={handleSendPlanToT3}
          >
            <span className="inline-flex items-center gap-1.5">
              <GitBranch size={13} />
              {t(k("sendToT3Button"))}
            </span>
          </Button>
        </div>
      </div>

      <div className="flex flex-wrap items-center gap-x-4 gap-y-2 border-b border-line-strong px-4 py-2">
        <div className="flex flex-wrap gap-2">
          {(
            [
              ["archive", "saveRecordButton"],
              ["kb", "saveToKbButton"],
              ["wiki", "saveToWikiButton"],
            ] as const
          ).map(([target, label]) => (
            <Button
              key={target}
              variant="secondary"
              size="sm"
              disabled={!state || busy || savingRecord}
              onClick={() => void handleSaveRecord(target)}
            >
              {t(k(label))}
            </Button>
          ))}
        </div>
        {records.length > 0 && (
          <details className="min-w-0 text-xs text-text-secondary">
            <summary className="cursor-pointer">
              {t(k("recentSessions"))}
            </summary>
            <ul className="mt-1 space-y-1">
              {records.map((record) => (
                <li key={record.id} title={record.path} className="break-all">
                  {record.title} ·{" "}
                  {new Date(record.created_at_ms).toLocaleString()}
                </li>
              ))}
            </ul>
          </details>
        )}
      </div>

      {liveTasks.length > 0 && (
        <ul className="space-y-2 border-b border-line-strong px-4 py-3">
          {liveTasks.map(
            ({
              task_id: taskId,
              label,
              progress,
              pending_approval: approval,
            }) => {
              const approvalId = approval?.request_id;
              return (
                <li key={taskId} className="min-w-0 space-y-2 text-xs">
                  <div className="flex flex-wrap items-baseline gap-x-2">
                    <span className="font-medium break-all">{label}</span>
                    {progress && (
                      <span className="text-text-secondary break-all">
                        {progress}
                      </span>
                    )}
                  </div>
                  {approval && (
                    <div className="space-y-2 rounded-md border border-line-strong bg-wash p-3">
                      <p className="font-medium" role="status">
                        {t(k("hermesApprovalRequired"))}
                      </p>
                      {approval.description && (
                        <p className="break-words">{approval.description}</p>
                      )}
                      {approval.command &&
                        approval.command !== approval.description && (
                          <pre className="whitespace-pre-wrap break-all">
                            {approval.command}
                          </pre>
                        )}
                      {approvalId && (
                        <div className="flex gap-2">
                          {approval.choices.includes("once") && (
                            <Button
                              size="sm"
                              variant="secondary"
                              disabled={sendingApproval}
                              onClick={() =>
                                handleHermesApproval(taskId, approvalId, "once")
                              }
                            >
                              {t(k("hermesApproveOnce"))}
                            </Button>
                          )}
                          {approval.choices.includes("deny") && (
                            <Button
                              size="sm"
                              variant="secondary"
                              disabled={sendingApproval}
                              onClick={() =>
                                handleHermesApproval(taskId, approvalId, "deny")
                              }
                            >
                              {t(k("hermesDeny"))}
                            </Button>
                          )}
                        </div>
                      )}
                    </div>
                  )}
                </li>
              );
            },
          )}
        </ul>
      )}

      {/* 2-Pane Interactive Workspace */}
      <div className="grid grid-cols-1 lg:grid-cols-2 divide-y lg:divide-y-0 lg:divide-x divide-line-strong">
        {/* Left Pane: Persistent Live Chat */}
        <div className="flex flex-col h-[360px]">
          <div className="flex items-center justify-between px-4 py-2 border-b border-line-strong/60 text-xs font-medium text-text-secondary">
            <span>{t(k("transcriptPaneTitle"))}</span>
            <span>{transcript.length}</span>
          </div>

          <div className="flex-1 overflow-y-auto p-4 space-y-3">
            {transcript.length === 0 ? (
              <div className="h-full flex items-center justify-center text-center text-xs text-text-secondary px-6">
                {t(k("transcriptEmpty"))}
              </div>
            ) : (
              transcript.map((item) => {
                const isUser = item.role === "user";
                return (
                  <div
                    key={item.id}
                    className={`voice-chat-bubble-enter flex flex-col ${
                      isUser ? "items-end" : "items-start"
                    }`}
                  >
                    <div
                      className={`max-w-[88%] rounded-xl px-3 py-2 text-xs leading-relaxed ${
                        isUser
                          ? "bg-accent/20 border border-accent/30"
                          : "bg-wash border border-line-strong"
                      }`}
                    >
                      <p className="whitespace-pre-wrap break-words">
                        {item.content}
                      </p>
                      {item.tools_used.length > 0 && (
                        <div className="mt-1.5 flex flex-wrap gap-1">
                          {item.tools_used.map((tool) => (
                            <span
                              key={tool}
                              className="inline-flex items-center gap-1 rounded-full border border-line-strong bg-black/15 px-2 py-0.5 text-[10px] text-text-secondary"
                            >
                              <Wrench size={9} />
                              {tool}
                            </span>
                          ))}
                        </div>
                      )}
                      {item.interrupted && (
                        <div className="mt-1 text-[10px] italic text-text-secondary">
                          {t(k("interruptedTag"))}
                        </div>
                      )}
                    </div>
                  </div>
                );
              })
            )}
            <div ref={chatEndRef} />
          </div>

          <form
            onSubmit={handleSendTurn}
            className="flex items-center gap-2 border-t border-line-strong/60 p-3"
          >
            <Input
              value={turnInput}
              disabled={!isActive || sending}
              onChange={(e) => setTurnInput(e.target.value)}
              placeholder={t(k("sendTurnPlaceholder"))}
              className="flex-1"
            />
            <Button
              type="submit"
              variant="primary"
              size="sm"
              disabled={!isActive || sending || !turnInput.trim()}
            >
              <Send size={13} />
            </Button>
          </form>
        </div>

        {/* Right Pane: Live Mermaid Diagrams & Living Plan */}
        <div className="flex flex-col h-[360px]">
          <div className="flex items-center justify-between px-4 py-1.5 border-b border-line-strong/60">
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                onClick={() => setRightTab("diagrams")}
                className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-xs font-medium transition-colors ${
                  rightTab === "diagrams"
                    ? "bg-accent/20 text-text"
                    : "text-text-secondary hover:text-text"
                }`}
              >
                <Sparkles size={12} />
                {t(k("diagramsTab"))} ({diagrams.length})
              </button>
              <button
                type="button"
                onClick={() => setRightTab("plan")}
                className={`rounded-md px-2.5 py-1 text-xs font-medium transition-colors ${
                  rightTab === "plan"
                    ? "bg-accent/20 text-text"
                    : "text-text-secondary hover:text-text"
                }`}
              >
                {t(k("planTab"))}
              </button>
            </div>

            {rightTab === "diagrams" && currentDiagram && (
              <button
                type="button"
                onClick={async () => {
                  await navigator.clipboard.writeText(currentDiagram.mermaid);
                  notify({ title: t(k("copiedMermaid")) });
                }}
                className="inline-flex items-center gap-1 text-[11px] text-text-secondary hover:text-text"
              >
                <Copy size={11} />
                {t(k("copyMermaid"))}
              </button>
            )}
          </div>

          <div className="flex-1 overflow-y-auto p-4">
            {rightTab === "diagrams" ? (
              currentDiagram ? (
                <div className="space-y-3">
                  {diagrams.length > 1 && (
                    <div className="flex flex-wrap gap-1.5">
                      {diagrams.map((d, idx) => (
                        <button
                          key={d.id}
                          type="button"
                          onClick={() => setActiveDiagramIdx(idx)}
                          className={`rounded-full border px-2.5 py-0.5 text-[11px] transition-colors ${
                            idx === safeDiagramIdx
                              ? "border-accent bg-accent/20 font-medium"
                              : "border-line-strong bg-wash text-text-secondary"
                          }`}
                        >
                          {d.title}
                        </button>
                      ))}
                    </div>
                  )}
                  <div className="text-xs font-semibold">
                    {currentDiagram.title}
                  </div>
                  <React.Suspense
                    fallback={
                      <p className="text-xs text-text-secondary">
                        {t(k("loading"))}
                      </p>
                    }
                  >
                    <MermaidDiagram source={currentDiagram.mermaid} />
                  </React.Suspense>
                </div>
              ) : (
                <div className="h-full flex flex-col items-center justify-center text-center text-xs text-text-secondary px-6 gap-2">
                  <Sparkles size={20} className="opacity-50" />
                  <p>{t(k("diagramsEmpty"))}</p>
                </div>
              )
            ) : (
              <div className="space-y-2">
                {state?.plan_path && (
                  <div className="text-[11px] text-text-secondary break-all">
                    {state.plan_path}
                  </div>
                )}
                <pre className="whitespace-pre-wrap rounded-md border border-line-strong bg-wash p-3 text-xs font-mono">
                  {state?.plan_markdown || t(k("emptyPlan"))}
                </pre>
              </div>
            )}
          </div>
        </div>
      </div>

      {state?.last_error && (
        <div className="border-t border-line-strong px-4 py-2 text-xs text-danger">
          {state.last_error}
        </div>
      )}
    </div>
  );
};
