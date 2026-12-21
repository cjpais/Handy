import React from "react";
import { useTranslation } from "react-i18next";
import type { HudRenderer } from "@/bindings";
import { useSettings } from "@/hooks/useSettings";
import { useOsType } from "@/hooks/useOsType";
import { Dropdown, type DropdownOption } from "@/components/ui/Dropdown";
import { SettingContainer } from "@/components/ui/SettingContainer";

interface HudRendererSelectorProps {
  descriptionMode?: "tooltip" | "inline";
  grouped?: boolean;
}

export const HudRendererSelector: React.FC<HudRendererSelectorProps> = ({
  descriptionMode = "tooltip",
  grouped = false,
}) => {
  const { t } = useTranslation();
  const { getSetting, updateSetting, isUpdating } = useSettings();
  const osType = useOsType();

  if (osType !== "macos") {
    return null;
  }

  const controlApiEnabled = Boolean(getSetting("control_api_enabled"));
  const selectedRenderer = (
    controlApiEnabled
      ? (getSetting("hud_renderer") ?? "webview")
      : "webview"
  ) as HudRenderer;
  const options: DropdownOption[] = [
    {
      value: "webview",
      label: t("settings.advanced.hudRenderer.options.webview"),
    },
    {
      value: "native_hud",
      label: t("settings.advanced.hudRenderer.options.nativeHud"),
      disabled: !controlApiEnabled,
    },
  ];

  return (
    <SettingContainer
      title={t("settings.advanced.hudRenderer.title")}
      description={t("settings.advanced.hudRenderer.description")}
      descriptionMode={descriptionMode}
      grouped={grouped}
      layout="horizontal"
    >
      <Dropdown
        options={options}
        selectedValue={selectedRenderer}
        onSelect={(value) =>
          updateSetting("hud_renderer", value as HudRenderer)
        }
        disabled={isUpdating("hud_renderer")}
      />
    </SettingContainer>
  );
};
