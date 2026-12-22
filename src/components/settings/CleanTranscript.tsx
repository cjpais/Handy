import React from "react";
import { useTranslation } from "react-i18next";
import { ToggleSwitch } from "../ui/ToggleSwitch";
import { useSettings } from "../../hooks/useSettings";

interface CleanTranscriptProps {
  descriptionMode?: "inline" | "tooltip";
  grouped?: boolean;
}

export const CleanTranscript: React.FC<CleanTranscriptProps> = React.memo(
  ({ descriptionMode = "tooltip", grouped = false }) => {
    const { t } = useTranslation();
    const { getSetting, updateSetting, isUpdating } = useSettings();

    const cleanTranscript = getSetting("clean_transcript") || false;

    return (
      <ToggleSwitch
        checked={cleanTranscript}
        onChange={(enabled) => updateSetting("clean_transcript", enabled)}
        isUpdating={isUpdating("clean_transcript")}
        label={t("settings.modelSettings.cleanTranscript.label")}
        description={t("settings.modelSettings.cleanTranscript.description")}
        descriptionMode={descriptionMode}
        grouped={grouped}
      />
    );
  },
);
