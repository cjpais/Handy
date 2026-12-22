import React from "react";
import { useTranslation } from "react-i18next";
import { useSettings } from "../../../hooks/useSettings";
import { Button } from "../../ui/Button";
import { SettingContainer } from "../../ui/SettingContainer";
import { Textarea } from "../../ui/Textarea";

export const QwenContextPrompt: React.FC = () => {
  const { t } = useTranslation();
  const { getSetting, updateSetting } = useSettings();
  const prompt = getSetting("qwen_context_prompt");

  if (prompt === undefined) return null;

  const title = t("settings.modelSettings.contextPrompt.title");
  const description = t("settings.modelSettings.contextPrompt.description");

  return (
    <SettingContainer
      title={title}
      description={description}
      descriptionMode="inline"
      layout="stacked"
      grouped={true}
    >
      <div className="flex items-start gap-2">
        <Textarea
          aria-label={title}
          aria-description={description}
          placeholder={t("settings.modelSettings.contextPrompt.placeholder")}
          variant="compact"
          className="min-w-0 flex-1"
          value={prompt}
          onChange={(e) => updateSetting("qwen_context_prompt", e.target.value)}
        />
        <Button
          type="button"
          variant="secondary"
          size="sm"
          disabled={prompt === ""}
          onClick={() => updateSetting("qwen_context_prompt", "")}
        >
          {t("common.clear")}
        </Button>
      </div>
    </SettingContainer>
  );
};
