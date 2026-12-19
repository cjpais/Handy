import { type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import {
  SettingContainer,
  SettingsGroup,
  Slider,
  Textarea,
  ToggleSwitch,
} from "@/components/ui";
import { Input } from "@/components/ui/Input";
import { useSettings } from "@/hooks/useSettings";

const keepValue = () => {};

function AutomationGroup({
  title,
  children,
}: {
  title: string;
  children: ReactNode;
}) {
  const { t } = useTranslation();

  return (
    <SettingsGroup title={title}>
      <div className="px-4 py-2">
        <span className="inline-block rounded-md bg-wash px-2 py-1 text-xs text-ink-3">
          {t("settings.automation.external")}
        </span>
      </div>
      {children}
    </SettingsGroup>
  );
}

function StatusToggle({ label, checked }: { label: string; checked: boolean }) {
  const { t } = useTranslation();

  return (
    <ToggleSwitch
      label={label}
      description={t("settings.automation.external")}
      checked={checked}
      onChange={keepValue}
      disabled
      grouped
    />
  );
}

function Detail({ label, value }: { label: string; value: string }) {
  return (
    <div>
      <dt className="text-xs text-ink-3">{label}</dt>
      <dd className="whitespace-pre-wrap wrap-anywhere">{value}</dd>
    </div>
  );
}

export function AutomationSettings() {
  const { t, i18n } = useTranslation();
  const { settings } = useSettings();
  const percent = new Intl.NumberFormat(i18n.resolvedLanguage, {
    style: "percent",
    maximumFractionDigits: 0,
  });

  if (!settings) {
    return null;
  }

  const profiles = settings.app_profiles ?? [];
  const rules = settings.replacement_rules ?? [];
  const unset = t("settings.automation.unset");
  const external = t("settings.automation.external");

  return (
    <div className="max-w-3xl w-full mx-auto space-y-6">
      <AutomationGroup title={t("settings.automation.control")}>
        <StatusToggle
          label={t("settings.automation.controlEnabled")}
          checked={settings.control_api_enabled ?? true}
        />
        <SettingContainer
          title={t("settings.automation.port")}
          description={t("settings.automation.discovery")}
          descriptionMode="inline"
          grouped
        >
          <Input
            aria-label={t("settings.automation.port")}
            className="w-24"
            variant="compact"
            value={settings.control_api_port ?? ""}
            readOnly
          />
        </SettingContainer>
      </AutomationGroup>

      <AutomationGroup title={t("settings.automation.audio")}>
        <StatusToggle
          label={t("settings.automation.ducking")}
          checked={settings.audio_ducking_enabled ?? false}
        />
        <Slider
          label={t("settings.automation.duckingLevel")}
          description={external}
          value={(settings.audio_ducking_level ?? 0.2) * 100}
          onChange={keepValue}
          min={0}
          max={100}
          step={1}
          formatValue={(value) => percent.format(value / 100)}
          disabled
          grouped
        />
        <StatusToggle
          label={t("settings.automation.pauseMedia")}
          checked={settings.pause_media_while_recording ?? false}
        />
        <StatusToggle
          label={t("settings.automation.silenceGate")}
          checked={settings.silence_gate_enabled ?? true}
        />
      </AutomationGroup>

      <AutomationGroup title={t("settings.automation.processing")}>
        <StatusToggle
          label={t("settings.automation.contextAware")}
          checked={settings.context_aware_post_processing ?? false}
        />
        <StatusToggle
          label={t("settings.automation.recentHistory")}
          checked={settings.include_recent_history_context ?? false}
        />
        <StatusToggle
          label={t("settings.automation.redactSecrets")}
          checked={settings.redact_secrets_before_llm ?? true}
        />
        <StatusToggle
          label={t("settings.automation.ramOnly")}
          checked={settings.privacy_mode_ram_only ?? false}
        />
        <StatusToggle
          label={t("settings.automation.partialSend")}
          checked={settings.mid_recording_partial_send ?? false}
        />
        <SettingContainer
          title={t("settings.automation.partialPause")}
          description={external}
          grouped
        >
          <Input
            aria-label={t("settings.automation.partialPause")}
            className="w-24"
            variant="compact"
            value={settings.partial_send_pause_ms ?? ""}
            readOnly
          />
        </SettingContainer>
        <SettingContainer
          title={t("settings.automation.editPrompt")}
          description={external}
          layout="stacked"
          grouped
        >
          <Textarea
            aria-label={t("settings.automation.editPrompt")}
            className="w-full"
            value={settings.edit_mode_prompt ?? ""}
            readOnly
          />
        </SettingContainer>
      </AutomationGroup>

      <AutomationGroup title={t("settings.automation.profiles")}>
        <StatusToggle
          label={t("settings.automation.profilesEnabled")}
          checked={settings.app_profiles_enabled ?? true}
        />
        {profiles.length === 0 && (
          <p className="px-4 py-2 text-sm text-ink-3">
            {t("settings.automation.noProfiles")}
          </p>
        )}
        {profiles.map((profile) => (
          <SettingContainer
            key={profile.id}
            title={profile.name}
            description={external}
            layout="stacked"
            grouped
          >
            <dl className="grid grid-cols-2 gap-2 text-sm">
              <Detail
                label={t("settings.automation.bundleIds")}
                value={profile.app_bundle_ids?.join(", ") || unset}
              />
              <Detail
                label={t("settings.automation.appNames")}
                value={profile.app_name_patterns?.join(", ") || unset}
              />
              <Detail
                label={t("settings.automation.languageOverride")}
                value={profile.selected_language ?? unset}
              />
              <Detail
                label={t("settings.automation.promptOverride")}
                value={
                  settings.post_process_prompts?.find(
                    (prompt) => prompt.id === profile.post_process_prompt_id,
                  )?.name ??
                  profile.post_process_prompt_id ??
                  unset
                }
              />
            </dl>
            <StatusToggle
              label={t("settings.automation.enabled")}
              checked={profile.enabled ?? true}
            />
          </SettingContainer>
        ))}
      </AutomationGroup>

      <AutomationGroup title={t("settings.automation.rules")}>
        {rules.length === 0 && (
          <p className="px-4 py-2 text-sm text-ink-3">
            {t("settings.automation.noRules")}
          </p>
        )}
        {rules.map((rule) => (
          <div key={rule.id} className="py-2">
            <dl className="grid grid-cols-2 gap-2 px-4 text-sm">
              <Detail
                label={t("settings.automation.pattern")}
                value={rule.pattern}
              />
              <Detail
                label={t("settings.automation.replacement")}
                value={
                  rule.replacement || t("settings.automation.emptyReplacement")
                }
              />
            </dl>
            <StatusToggle
              label={t("settings.automation.regex")}
              checked={rule.is_regex ?? false}
            />
            <StatusToggle
              label={t("settings.automation.caseSensitive")}
              checked={rule.case_sensitive ?? false}
            />
            <StatusToggle
              label={t("settings.automation.enabled")}
              checked={rule.enabled ?? true}
            />
          </div>
        ))}
      </AutomationGroup>
    </div>
  );
}
