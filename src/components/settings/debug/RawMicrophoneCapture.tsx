import React from "react";
import { useTranslation } from "react-i18next";
import { ToggleSwitch } from "../../ui/ToggleSwitch";
import { useSettings } from "../../../hooks/useSettings";
import { useOsType } from "../../../hooks/useOsType";

interface RawMicrophoneCaptureProps {
  descriptionMode?: "inline" | "tooltip";
  grouped?: boolean;
}

export const RawMicrophoneCapture: React.FC<RawMicrophoneCaptureProps> = ({
  descriptionMode = "tooltip",
  grouped = false,
}) => {
  const { t } = useTranslation();
  const { getSetting, updateSetting, isUpdating } = useSettings();
  const osType = useOsType();

  // Raw streams are a WASAPI option; other platforms ignore the setting.
  if (osType !== "windows") {
    return null;
  }

  return (
    <ToggleSwitch
      checked={getSetting("raw_microphone_capture") ?? true}
      onChange={(enabled) => updateSetting("raw_microphone_capture", enabled)}
      isUpdating={isUpdating("raw_microphone_capture")}
      label={t("settings.debug.rawMicrophoneCapture.title")}
      description={t("settings.debug.rawMicrophoneCapture.description")}
      descriptionMode={descriptionMode}
      grouped={grouped}
    />
  );
};
