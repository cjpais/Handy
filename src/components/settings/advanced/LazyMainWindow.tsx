import React from "react";
import { useTranslation } from "react-i18next";
import { ToggleSwitch } from "../../ui/ToggleSwitch";
import { useSettings } from "../../../hooks/useSettings";

interface LazyMainWindowToggleProps {
  descriptionMode?: "inline" | "tooltip";
  grouped?: boolean;
}

export const LazyMainWindowToggle: React.FC<LazyMainWindowToggleProps> =
  React.memo(({ descriptionMode = "tooltip", grouped = false }) => {
    const { t } = useTranslation();
    const { getSetting, updateSetting, isUpdating } = useSettings();

    const enabled = getSetting("lazy_main_window") ?? false;

    return (
      <ToggleSwitch
        checked={enabled}
        onChange={(enabled) => updateSetting("lazy_main_window", enabled)}
        isUpdating={isUpdating("lazy_main_window")}
        label={t("settings.advanced.lazyMainWindow.label")}
        description={t("settings.advanced.lazyMainWindow.description")}
        descriptionMode={descriptionMode}
        grouped={grouped}
      />
    );
  });
