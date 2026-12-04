import React from "react";
import { useTranslation } from "react-i18next";
import { useOsType } from "../../hooks/useOsType";
import { useSettings } from "../../hooks/useSettings";
import { ToggleSwitch } from "../ui/ToggleSwitch";

interface ContextMenuSaveTxtProps {
  descriptionMode?: "inline" | "tooltip";
  grouped?: boolean;
}

// A .txt next to each file sent from the right-click menu. Shown only while
// that menu entry is on.
export const ContextMenuSaveTxt: React.FC<ContextMenuSaveTxtProps> = React.memo(
  ({ descriptionMode = "tooltip", grouped = false }) => {
    const { t } = useTranslation();
    const { getSetting, updateSetting, isUpdating } = useSettings();
    const osType = useOsType();

    const menuEnabled = getSetting("context_menu_enabled") ?? true;
    const enabled = getSetting("context_menu_save_txt") ?? true;

    if (osType === "unknown" || !menuEnabled) {
      return null;
    }

    return (
      <ToggleSwitch
        checked={enabled}
        onChange={(enabled) => updateSetting("context_menu_save_txt", enabled)}
        isUpdating={isUpdating("context_menu_save_txt")}
        label={t("settings.advanced.contextMenuSaveTxt.label")}
        description={t("settings.advanced.contextMenuSaveTxt.description")}
        descriptionMode={descriptionMode}
        grouped={grouped}
      />
    );
  },
);
