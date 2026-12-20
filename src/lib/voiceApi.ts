import type {
  VoiceInputStatus,
  VoiceSessionRecordSummary,
  VoiceTaskDto,
} from "@/bindings";
import { invoke } from "@tauri-apps/api/core";

export type VoiceModeKind =
  | "brainstorm"
  | "pair_programming"
  | "background_companion";

export type HermesMode = "hybrid" | "direct" | "off";

export interface HermesHealthStatus {
  ok: boolean;
  version: string | null;
  error: string | null;
}

export type VoiceAecMode = "web_rtc_aec3" | "bypass";

export type { VoiceSessionRecordSummary, VoiceTaskDto } from "@/bindings";

export type HermesApprovalDecision = "once" | "session" | "always" | "deny";

export interface VoiceT3ThreadDto {
  id: string;
  title: string;
  project: string | null;
}

export interface VoiceDiagramDto {
  id: string;
  title: string;
  mermaid: string;
  updated_at_ms: number;
}

export interface VoiceTranscriptItemDto {
  id: number;
  role: "user" | "assistant" | string;
  content: string;
  interrupted: boolean;
  tools_used: string[];
  timestamp_ms: number;
}

export interface VoiceUiState {
  active: boolean;
  active_microphone: string | null;
  input_level: number;
  conversation_state: string;
  mode: VoiceModeKind;
  turn_count: number;
  provider_id: string | null;
  model: string | null;
  t3_thread_id: string | null;
  hermes_mode: HermesMode;
  hermes_connected: boolean;
  saved_hermes_mode: HermesMode;
  saved_hermes_url: string | null;
  saved_mode: VoiceModeKind;
  saved_aec_mode: VoiceAecMode;
  saved_t3_thread_id: string | null;
  saved_provider_id: string | null;
  saved_model: string | null;
  saved_workspace_path: string | null;
  tts_state: string;
  tts_speaking: boolean;
  piper_available: boolean;
  tts_model_path: string | null;
  plan_title: string;
  plan_goal: string;
  plan_markdown: string;
  handoff_markdown: string;
  plan_path: string | null;
  tasks: VoiceTaskDto[];
  diagrams: VoiceDiagramDto[];
  transcript: VoiceTranscriptItemDto[];
  last_error: string | null;
}

export interface VoiceStartArgs {
  hermes_mode?: HermesMode;
  hermes_url?: string;
  mode?: VoiceModeKind | null;
  t3_thread_id?: string | null;
  provider_id?: string | null;
  model?: string | null;
  workspace_path?: string | null;
  plan_path?: string | null;
  plan_title?: string | null;
  aec_mode?: VoiceAecMode | null;
}

export const voiceApi = {
  saveSessionRecord: () =>
    invoke<VoiceSessionRecordSummary>("voice_save_session_record"),
  listSessionRecords: (limit = 5) =>
    invoke<VoiceSessionRecordSummary[]>("voice_list_session_records", {
      limit,
    }),
  promoteSessionRecord: (target: "kb" | "wiki", recordId?: string) =>
    invoke<VoiceTaskDto>("voice_promote_session_record", {
      target,
      recordId: recordId ?? null,
    }),
  checkHermesStatus: (hermesUrl: string) =>
    invoke<HermesHealthStatus>("voice_check_hermes_status", { hermesUrl }),
  getInputStatus: () => invoke<VoiceInputStatus>("voice_get_input_status"),
  getState: () => invoke<VoiceUiState>("voice_get_state"),
  startConversation: (args: VoiceStartArgs) =>
    invoke<VoiceUiState>("voice_start_conversation", { args }),
  stopConversation: () => invoke<VoiceUiState>("voice_stop_conversation"),
  pauseConversation: () => invoke<VoiceUiState>("voice_pause_conversation"),
  resumeConversation: () => invoke<VoiceUiState>("voice_resume_conversation"),
  openMainWindow: () => invoke<void>("voice_open_main_window"),
  sendPlanToT3: (threadId?: string | null) =>
    invoke<string>("voice_send_plan_to_t3", { threadId: threadId ?? null }),
  getOverlayPosition: () =>
    invoke<{ x: number; y: number } | null>("voice_get_overlay_position"),
  moveOverlay: (x: number, y: number) =>
    invoke<void>("voice_move_overlay", { x, y }),
  resetOverlayPosition: () => invoke<void>("voice_reset_overlay_position"),
  sendTurn: (text: string) => invoke<VoiceUiState>("voice_send_turn", { text }),
  speakTest: (text: string) => invoke<void>("voice_speak_test", { text }),
  stopSpeaking: () => invoke<void>("voice_stop_speaking"),
  listT3Threads: (limit = 15) =>
    invoke<VoiceT3ThreadDto[]>("voice_list_t3_threads", { limit }),
  delegateTask: (
    task: string,
    label?: string | null,
    isolation?: string | null,
  ) =>
    invoke<VoiceTaskDto>("voice_delegate_task", {
      task,
      label: label ?? null,
      isolation: isolation ?? null,
    }),
  steerHermesTask: (instruction: string, taskId: string | null = null) =>
    invoke<void>("voice_steer_hermes_task", { instruction, taskId }),
  approveHermesTask: (
    decision: HermesApprovalDecision,
    taskId: string | null = null,
    requestId: string | null = null,
  ) =>
    invoke<void>("voice_approve_hermes_task", { decision, taskId, requestId }),
  cancelTask: (taskId: string) => invoke<void>("voice_cancel_task", { taskId }),
};
