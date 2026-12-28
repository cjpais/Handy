import React, { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ToggleSwitch } from "../ui/ToggleSwitch";
import { useSettings } from "../../hooks/useSettings";
import { useOsType } from "../../hooks/useOsType";
import { commands } from "@/bindings";

interface StartHiddenProps {
  descriptionMode?: "inline" | "tooltip";
  grouped?: boolean;
}

export const StartHidden: React.FC<StartHiddenProps> = React.memo(
  ({ descriptionMode = "tooltip", grouped = false }) => {
    const { t } = useTranslation();
    const osType = useOsType();
    const { getSetting, updateSetting, isUpdating } = useSettings();
    const [noTrayFlag, setNoTrayFlag] = useState(false);

    useEffect(() => {
      commands.isNoTrayFlagSet().then(setNoTrayFlag);
    }, []);

    // Windows/Linux without a tray: closing quits, so there's nothing to start
    // hidden into. Shown off; the saved value is kept for when the tray returns.
    const trayEnabled = (getSetting("show_tray_icon") ?? true) && !noTrayFlag;
    const unavailable = osType !== "macos" && !trayEnabled;
    const startHidden = !unavailable && (getSetting("start_hidden") ?? false);

    return (
      <ToggleSwitch
        checked={startHidden}
        onChange={(enabled) => updateSetting("start_hidden", enabled)}
        disabled={unavailable}
        isUpdating={isUpdating("start_hidden")}
        label={t("settings.advanced.startHidden.label")}
        description={
          unavailable
            ? t("settings.advanced.startHidden.needsTray")
            : t("settings.advanced.startHidden.description")
        }
        descriptionMode={descriptionMode}
        grouped={grouped}
        tooltipPosition="bottom"
      />
    );
  },
);
