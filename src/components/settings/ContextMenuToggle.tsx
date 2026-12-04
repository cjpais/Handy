import React from "react";
import { useTranslation } from "react-i18next";
import { useOsType } from "../../hooks/useOsType";
import { useSettings } from "../../hooks/useSettings";
import { ToggleSwitch } from "../ui/ToggleSwitch";

interface ContextMenuToggleProps {
  descriptionMode?: "inline" | "tooltip";
  grouped?: boolean;
}

// "Extract text with Handy" in the file manager's right-click menu.
export const ContextMenuToggle: React.FC<ContextMenuToggleProps> = React.memo(
  ({ descriptionMode = "tooltip", grouped = false }) => {
    const { t } = useTranslation();
    const { getSetting, updateSetting, isUpdating } = useSettings();
    const osType = useOsType();

    const enabled = getSetting("context_menu_enabled") ?? true;

    if (osType === "unknown") {
      return null;
    }

    const description = t("settings.advanced.contextMenu.description");
    const hint =
      osType === "macos"
        ? t("settings.advanced.contextMenu.macHint")
        : osType === "linux"
          ? t("settings.advanced.contextMenu.linuxHint")
          : null;

    return (
      <ToggleSwitch
        checked={enabled}
        onChange={(enabled) => updateSetting("context_menu_enabled", enabled)}
        isUpdating={isUpdating("context_menu_enabled")}
        label={t("settings.advanced.contextMenu.label")}
        description={hint ? `${description} ${hint}` : description}
        descriptionMode={descriptionMode}
        grouped={grouped}
      />
    );
  },
);
