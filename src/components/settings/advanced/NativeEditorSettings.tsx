import React, { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Input } from "../../ui/Input";
import { SettingContainer } from "../../ui/SettingContainer";
import { ToggleSwitch } from "../../ui/ToggleSwitch";
import { useSettings } from "../../../hooks/useSettings";

interface NativeEditorSettingsProps {
  descriptionMode?: "inline" | "tooltip";
  grouped?: boolean;
}

export const NativeEditorSettings: React.FC<NativeEditorSettingsProps> = ({
  descriptionMode = "tooltip",
  grouped = false,
}) => {
  const { t } = useTranslation();
  const { getSetting, updateSetting, isUpdating } = useSettings();

  const enabled = getSetting("native_editor_enabled") ?? false;
  const compatPort = getSetting("native_editor_compat_port") ?? 61966;
  const [portDraft, setPortDraft] = useState(String(compatPort));

  useEffect(() => {
    setPortDraft(String(compatPort));
  }, [compatPort]);

  const commitPort = () => {
    const trimmed = portDraft.trim();
    if (!/^\d+$/.test(trimmed)) {
      setPortDraft(String(compatPort));
      return;
    }
    const port = Number(trimmed);
    if (!Number.isInteger(port) || port < 0 || port > 65535) {
      setPortDraft(String(compatPort));
      return;
    }
    if (port !== compatPort) {
      void updateSetting("native_editor_compat_port", port);
    } else {
      setPortDraft(String(port));
    }
  };

  return (
    <>
      <ToggleSwitch
        checked={enabled}
        onChange={(enabled) => updateSetting("native_editor_enabled", enabled)}
        isUpdating={isUpdating("native_editor_enabled")}
        label={t("settings.advanced.nativeEditor.toggle.label")}
        description={t("settings.advanced.nativeEditor.toggle.description")}
        descriptionMode={descriptionMode}
        grouped={grouped}
      />

      {enabled && (
        <SettingContainer
          title={t("settings.advanced.nativeEditor.compatPort.title")}
          description={t(
            "settings.advanced.nativeEditor.compatPort.description",
          )}
          descriptionMode={descriptionMode}
          grouped={grouped}
          layout="horizontal"
        >
          <Input
            type="number"
            min={0}
            max={65535}
            step={1}
            value={portDraft}
            onChange={(event) => setPortDraft(event.target.value)}
            onBlur={commitPort}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.currentTarget.blur();
              }
            }}
            disabled={isUpdating("native_editor_compat_port")}
            aria-label={t("settings.advanced.nativeEditor.compatPort.title")}
            className="w-28"
          />
        </SettingContainer>
      )}
    </>
  );
};
