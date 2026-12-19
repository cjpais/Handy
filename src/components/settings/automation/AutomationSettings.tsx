import { useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import {
  commands,
  type AppSettings,
  type AutomationItemChange,
} from "@/bindings";
import {
  SettingContainer,
  SettingsGroup,
  Slider,
  Textarea,
  ToggleSwitch,
} from "@/components/ui";
import { Button } from "@/components/ui/Button";
import { Input } from "@/components/ui/Input";
import { useSettings } from "@/hooks/useSettings";
import { notify } from "@/stores/noticeStore";

const key = (name: string) => `settings.automation.${name}`;
const field = (form: FormData, name: string) => String(form.get(name) ?? "");
const list = (form: FormData, name: string) =>
  field(form, name)
    .split(",")
    .map((value) => value.trim())
    .filter(Boolean);
const optional = (form: FormData, name: string) =>
  field(form, name).trim() || null;
const override = (form: FormData, name: string) => {
  const value = field(form, name);
  return value === "" ? null : value === "true";
};

function Field({ name, children }: { name: string; children: ReactNode }) {
  const { t } = useTranslation();
  return (
    <label className="grid min-w-0 gap-1 text-sm">
      <span>{t(key(name))}</span>
      {children}
    </label>
  );
}

function Override({ name, value }: { name: string; value?: boolean | null }) {
  const { t } = useTranslation();
  return (
    <Field name={name}>
      <select
        name={name}
        defaultValue={String(value ?? "")}
        className="rounded-md border border-line-strong bg-wash p-1"
      >
        <option value="">{t(key("inherit"))}</option>
        <option value="true">{t(key("on"))}</option>
        <option value="false">{t(key("off"))}</option>
      </select>
    </Field>
  );
}

function ItemEditor({
  title,
  enabled,
  onSave,
  onDelete,
  onEnable,
  children,
}: {
  title?: string;
  enabled?: boolean;
  onSave: (form: FormData) => AutomationItemChange;
  onDelete?: AutomationItemChange;
  onEnable?: (enabled: boolean) => AutomationItemChange;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const [pending, setPending] = useState(false);
  const change = async (mutation: AutomationItemChange) => {
    setPending(true);
    try {
      const result = await commands.updateAutomationItem(mutation);
      if (result.status === "error") throw new Error(result.error);
      return true;
    } catch (error) {
      console.error(error);
      notify({ title: t(key("saveFailed")) });
      return false;
    } finally {
      setPending(false);
    }
  };

  return (
    <details className="border-t border-line px-4 py-3">
      <summary className="cursor-pointer break-all text-sm font-medium">
        {title ?? t(key("add"))}
      </summary>
      {onEnable && (
        <ToggleSwitch
          label={t(key("enabled"))}
          description=""
          checked={enabled ?? true}
          onChange={(checked) => void change(onEnable(checked))}
          disabled={pending}
          grouped
        />
      )}
      <form
        className="mt-3"
        onSubmit={async (event) => {
          event.preventDefault();
          const form = event.currentTarget;
          if ((await change(onSave(new FormData(form)))) && !onDelete)
            form.reset();
        }}
      >
        <fieldset disabled={pending} className="grid gap-3">
          {children}
          <div className="flex gap-2">
            <Button size="sm" type="submit">
              {t(key(onDelete ? "save" : "add"))}
            </Button>
            {onDelete && (
              <Button
                size="sm"
                type="button"
                variant="danger-ghost"
                onClick={() => void change(onDelete)}
              >
                {t("common.delete")}
              </Button>
            )}
          </div>
        </fieldset>
      </form>
    </details>
  );
}

function AutomationItems({ settings }: { settings: AppSettings }) {
  const { t } = useTranslation();
  const profiles = settings.app_profiles ?? [];
  const rules = settings.replacement_rules ?? [];
  const snippets = settings.voice_snippets ?? [];

  return (
    <>
      <SettingsGroup title={t(key("snippets"))}>
        {!snippets.length && (
          <p className="px-4 py-2 text-sm text-ink-3">{t(key("noSnippets"))}</p>
        )}
        {[...snippets, undefined].map((item) => (
          <ItemEditor
            key={
              item
                ? JSON.stringify([item.id, item.trigger, item.expansion])
                : "new"
            }
            title={item?.trigger}
            enabled={item?.enabled}
            onEnable={
              item &&
              ((enabled) => ({ set_snippet_enabled: { id: item.id, enabled } }))
            }
            onDelete={item && { delete_snippet: item.id }}
            onSave={(form) => ({
              upsert_snippet: {
                id: item?.id ?? crypto.randomUUID(),
                trigger: field(form, "trigger").trim(),
                expansion: field(form, "expansion"),
                enabled: item?.enabled ?? true,
              },
            })}
          >
            <Field name="trigger">
              <Input name="trigger" defaultValue={item?.trigger} required />
            </Field>
            <Field name="expansion">
              <Textarea name="expansion" defaultValue={item?.expansion} />
            </Field>
          </ItemEditor>
        ))}
      </SettingsGroup>

      <SettingsGroup title={t(key("profiles"))}>
        <AutomationToggle
          setting="app_profiles_enabled"
          label="profilesEnabled"
          fallback
        />
        {!profiles.length && (
          <p className="px-4 py-2 text-sm text-ink-3">{t(key("noProfiles"))}</p>
        )}
        {[...profiles, undefined].map((item) => (
          <ItemEditor
            key={item ? JSON.stringify({ ...item, enabled: undefined }) : "new"}
            title={item?.name}
            enabled={item?.enabled}
            onEnable={
              item &&
              ((enabled) => ({ set_profile_enabled: { id: item.id, enabled } }))
            }
            onDelete={item && { delete_profile: item.id }}
            onSave={(form) => ({
              upsert_profile: {
                id: item?.id ?? crypto.randomUUID(),
                name: field(form, "name").trim(),
                enabled: item?.enabled ?? true,
                app_bundle_ids: list(form, "bundleIds"),
                app_name_patterns: list(form, "appNames"),
                selected_language: optional(form, "languageOverride"),
                post_process_prompt_id: optional(form, "promptOverride"),
                post_process_enabled: override(form, "postProcessOverride"),
                auto_submit: override(form, "autoSubmitOverride"),
                custom_words: list(form, "customWords"),
              },
            })}
          >
            <Field name="name">
              <Input name="name" defaultValue={item?.name} required />
            </Field>
            <div className="grid gap-3 sm:grid-cols-2">
              <Field name="bundleIds">
                <Input
                  name="bundleIds"
                  defaultValue={item?.app_bundle_ids?.join(", ")}
                />
              </Field>
              <Field name="appNames">
                <Input
                  name="appNames"
                  defaultValue={item?.app_name_patterns?.join(", ")}
                />
              </Field>
              <Field name="languageOverride">
                <Input
                  name="languageOverride"
                  defaultValue={item?.selected_language ?? ""}
                />
              </Field>
              <Field name="promptOverride">
                <select
                  name="promptOverride"
                  defaultValue={item?.post_process_prompt_id ?? ""}
                  className="rounded-md border border-line-strong bg-wash p-1"
                >
                  <option value="">{t(key("inherit"))}</option>
                  {item?.post_process_prompt_id &&
                    !settings.post_process_prompts?.some(
                      (prompt) => prompt.id === item.post_process_prompt_id,
                    ) && (
                      <option value={item.post_process_prompt_id}>
                        {item.post_process_prompt_id}
                      </option>
                    )}
                  {settings.post_process_prompts?.map((prompt) => (
                    <option key={prompt.id} value={prompt.id}>
                      {prompt.name}
                    </option>
                  ))}
                </select>
              </Field>
              <Override
                name="postProcessOverride"
                value={item?.post_process_enabled}
              />
              <Override name="autoSubmitOverride" value={item?.auto_submit} />
            </div>
            <Field name="customWords">
              <Input
                name="customWords"
                defaultValue={item?.custom_words?.join(", ")}
              />
            </Field>
          </ItemEditor>
        ))}
      </SettingsGroup>

      <SettingsGroup title={t(key("rules"))}>
        {!rules.length && (
          <p className="px-4 py-2 text-sm text-ink-3">{t(key("noRules"))}</p>
        )}
        {[...rules, undefined].map((item) => (
          <ItemEditor
            key={item ? JSON.stringify({ ...item, enabled: undefined }) : "new"}
            title={item?.pattern}
            enabled={item?.enabled}
            onEnable={
              item &&
              ((enabled) => ({
                set_replacement_enabled: { id: item.id, enabled },
              }))
            }
            onDelete={item && { delete_replacement: item.id }}
            onSave={(form) => ({
              upsert_replacement: {
                id: item?.id ?? crypto.randomUUID(),
                pattern: field(form, "pattern"),
                replacement: field(form, "replacement"),
                is_regex: form.has("regex"),
                case_sensitive: form.has("caseSensitive"),
                enabled: item?.enabled ?? true,
              },
            })}
          >
            <Field name="pattern">
              <Input name="pattern" defaultValue={item?.pattern} required />
            </Field>
            <Field name="replacement">
              <Textarea name="replacement" defaultValue={item?.replacement} />
            </Field>
            {(["regex", "caseSensitive"] as const).map((name) => (
              <label key={name} className="flex items-center gap-2 text-sm">
                <input
                  type="checkbox"
                  name={name}
                  defaultChecked={
                    name === "regex" ? item?.is_regex : item?.case_sensitive
                  }
                />
                {t(key(name))}
              </label>
            ))}
          </ItemEditor>
        ))}
      </SettingsGroup>
    </>
  );
}

type BooleanSetting = {
  [K in keyof AppSettings]-?: AppSettings[K] extends boolean | undefined
    ? K
    : never;
}[keyof AppSettings];

function AutomationToggle({
  setting,
  label,
  fallback = false,
}: {
  setting: BooleanSetting;
  label: string;
  fallback?: boolean;
}) {
  const { t } = useTranslation();
  const { settings, updateSetting, isUpdating } = useSettings();
  return (
    <ToggleSwitch
      label={t(key(label))}
      description=""
      checked={settings?.[setting] ?? fallback}
      onChange={(checked) => void updateSetting(setting, checked)}
      disabled={isUpdating(setting)}
      grouped
    />
  );
}

function DuckingLevel({ saved }: { saved: number }) {
  const { t, i18n } = useTranslation();
  const { updateSetting, isUpdating } = useSettings();
  const [level, setLevel] = useState(Math.round(saved * 100));
  const percent = new Intl.NumberFormat(i18n.resolvedLanguage, {
    style: "percent",
    maximumFractionDigits: 0,
  });

  return (
    <div className="pb-2">
      <Slider
        label={t(key("duckingLevel"))}
        description={t(key("duckingLevelDescription"))}
        value={level}
        onChange={setLevel}
        min={0}
        max={100}
        step={1}
        formatValue={(value) => percent.format(value / 100)}
        grouped
      />
      {level !== Math.round(saved * 100) && (
        <div className="px-4">
          <Button
            size="sm"
            disabled={isUpdating("audio_ducking_level")}
            onClick={() =>
              void updateSetting("audio_ducking_level", level / 100)
            }
          >
            {t(key("save"))}
          </Button>
        </div>
      )}
    </div>
  );
}

export function AutomationSettings() {
  const { t } = useTranslation();
  const { settings, updateSetting, isUpdating } = useSettings();
  if (!settings) return null;

  return (
    <div className="mx-auto w-full max-w-3xl space-y-6">
      <SettingsGroup title={t(key("control"))}>
        <AutomationToggle
          setting="control_api_enabled"
          label="controlEnabled"
          fallback
        />
        <SettingContainer
          title={t(key("port"))}
          description={t(key("discovery"))}
          descriptionMode="inline"
          grouped
        >
          <Input
            aria-label={t(key("port"))}
            className="w-24"
            variant="compact"
            value={settings.control_api_port ?? ""}
            readOnly
          />
        </SettingContainer>
      </SettingsGroup>

      <SettingsGroup title={t(key("audio"))}>
        <AutomationToggle setting="audio_ducking_enabled" label="ducking" />
        <DuckingLevel
          key={settings.audio_ducking_level}
          saved={settings.audio_ducking_level ?? 0.2}
        />
        <AutomationToggle
          setting="pause_media_while_recording"
          label="pauseMedia"
        />
        <AutomationToggle
          setting="silence_gate_enabled"
          label="silenceGate"
          fallback
        />
      </SettingsGroup>

      <SettingsGroup title={t(key("processing"))}>
        <AutomationToggle
          setting="context_aware_post_processing"
          label="contextAware"
        />
        <AutomationToggle
          setting="include_recent_history_context"
          label="recentHistory"
        />
        <AutomationToggle
          setting="redact_secrets_before_llm"
          label="redactSecrets"
          fallback
        />
        <AutomationToggle setting="privacy_mode_ram_only" label="ramOnly" />
        <AutomationToggle
          setting="mid_recording_partial_send"
          label="partialSend"
        />
        <form
          key={settings.partial_send_pause_ms}
          onSubmit={(event) => {
            event.preventDefault();
            void updateSetting(
              "partial_send_pause_ms",
              Number(field(new FormData(event.currentTarget), "pause")),
            );
          }}
        >
          <SettingContainer
            title={t(key("partialPause"))}
            description=""
            grouped
          >
            <div className="flex gap-2">
              <Input
                aria-label={t(key("partialPause"))}
                name="pause"
                type="number"
                min={1}
                max={4294967295}
                required
                className="w-24"
                variant="compact"
                defaultValue={settings.partial_send_pause_ms ?? 1200}
              />
              <Button
                size="sm"
                type="submit"
                disabled={isUpdating("partial_send_pause_ms")}
              >
                {t(key("save"))}
              </Button>
            </div>
          </SettingContainer>
        </form>
        <form
          key={settings.edit_mode_prompt}
          onSubmit={(event) => {
            event.preventDefault();
            void updateSetting(
              "edit_mode_prompt",
              field(new FormData(event.currentTarget), "prompt"),
            );
          }}
        >
          <SettingContainer
            title={t(key("editPrompt"))}
            description=""
            layout="stacked"
            grouped
          >
            <div className="grid justify-items-start gap-2">
              <Textarea
                aria-label={t(key("editPrompt"))}
                name="prompt"
                className="w-full"
                defaultValue={settings.edit_mode_prompt ?? ""}
              />
              <Button
                size="sm"
                type="submit"
                disabled={isUpdating("edit_mode_prompt")}
              >
                {t(key("save"))}
              </Button>
            </div>
          </SettingContainer>
        </form>
      </SettingsGroup>
      <AutomationItems settings={settings} />
    </div>
  );
}
