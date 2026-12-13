import React, { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Trash2 } from "lucide-react";
import type { TextReplacementRule } from "@/bindings";

import { Dropdown, SettingContainer } from "@/components/ui";
import { Button } from "../../ui/Button";
import { Input } from "../../ui/Input";
import { Switch } from "../../ui/Switch";
import { useSettings } from "../../../hooks/useSettings";

const emptyRule = (): TextReplacementRule => ({
  find: "",
  replacement: "",
  regex: false,
  enabled: true,
});

const autoNewlineRule = (): TextReplacementRule => ({
  find: "([.!?])\\s+",
  replacement: "$1\\n",
  regex: true,
  enabled: true,
});

const sentenceNewlineRules = (): TextReplacementRule[] =>
  [
    [".", ".\\n"],
    ["?", "?\\n"],
    ["!", "!\\n"],
  ].map(([find, replacement]) => ({
    find,
    replacement,
    regex: false,
    enabled: true,
  }));

export const TextReplacementSettings: React.FC = () => {
  const { t } = useTranslation();
  const { getSetting, updateSetting, isUpdating } = useSettings();
  const savedRules = getSetting("text_replacements") || [];
  const savedJson = JSON.stringify(savedRules);
  const [draftRules, setDraftRules] =
    useState<TextReplacementRule[]>(savedRules);
  const lastSavedJson = useRef(savedJson);

  // Settings load async and saving rewrites the saved value; resync the draft
  // only when the saved value changes underneath an untouched draft.
  useEffect(() => {
    if (savedJson === lastSavedJson.current) return;
    const userEdited = JSON.stringify(draftRules) !== lastSavedJson.current;
    lastSavedJson.current = savedJson;
    if (!userEdited) {
      setDraftRules(savedRules);
    }
  }, [savedJson, savedRules, draftRules]);

  const isDirty = JSON.stringify(draftRules) !== savedJson;
  const updating = isUpdating("text_replacements");

  const updateRule = (index: number, patch: Partial<TextReplacementRule>) => {
    setDraftRules((rules) =>
      rules.map((rule, i) => (i === index ? { ...rule, ...patch } : rule)),
    );
  };

  const removeRule = (index: number) => {
    setDraftRules((rules) => rules.filter((_, i) => i !== index));
  };

  const handleSave = () => {
    updateSetting("text_replacements", draftRules);
  };

  return (
    <SettingContainer
      title={t("settings.postProcessing.textReplacements.rulesTitle")}
      description={t("settings.postProcessing.textReplacements.description")}
      descriptionMode="tooltip"
      layout="stacked"
      grouped={true}
    >
      <div className="space-y-3">
        <div className="space-y-2 text-sm text-white">
          <p>{t("settings.postProcessing.textReplacements.howToUse")}</p>
          <p>{t("settings.postProcessing.textReplacements.howToExample")}</p>
        </div>

        {draftRules.length === 0 && (
          <p className="text-sm text-ink-3">
            {t("settings.postProcessing.textReplacements.empty")}
          </p>
        )}

        {draftRules.map((rule, index) => (
          <div key={index} className="flex flex-wrap items-center gap-2">
            <Switch
              checked={rule.enabled ?? true}
              onChange={(enabled) => updateRule(index, { enabled })}
              disabled={updating}
              ariaLabel={t("settings.postProcessing.textReplacements.enabled")}
            />
            <Input
              type="text"
              value={rule.find}
              onChange={(e) => updateRule(index, { find: e.target.value })}
              placeholder={t(
                "settings.postProcessing.textReplacements.findPlaceholder",
              )}
              variant="compact"
              disabled={updating}
              className="flex-1 min-w-[150px]"
            />
            <Input
              type="text"
              value={rule.replacement}
              onChange={(e) =>
                updateRule(index, { replacement: e.target.value })
              }
              placeholder={t(
                "settings.postProcessing.textReplacements.replacementPlaceholder",
              )}
              variant="compact"
              disabled={updating}
              className="flex-1 min-w-[150px]"
            />
            <Dropdown
              options={[
                {
                  value: "normal",
                  label: t("settings.postProcessing.textReplacements.normal"),
                },
                {
                  value: "regex",
                  label: t("settings.postProcessing.textReplacements.regex"),
                },
              ]}
              selectedValue={rule.regex ? "regex" : "normal"}
              onSelect={(value) =>
                updateRule(index, { regex: value === "regex" })
              }
              disabled={updating}
            />
            <Button
              onClick={() => removeRule(index)}
              variant="secondary"
              size="md"
              disabled={updating}
              aria-label={t(
                "settings.postProcessing.textReplacements.deleteRule",
              )}
              className="shrink-0"
            >
              <Trash2 size={16} />
            </Button>
          </div>
        ))}

        <div className="flex flex-wrap gap-2 pt-1">
          <Button
            onClick={() => setDraftRules((rules) => [...rules, emptyRule()])}
            variant="secondary"
            size="md"
            disabled={updating}
          >
            {t("settings.postProcessing.textReplacements.addRule")}
          </Button>
          <Button
            onClick={() =>
              setDraftRules((rules) => [...rules, autoNewlineRule()])
            }
            variant="secondary"
            size="md"
            disabled={updating}
          >
            {t("settings.postProcessing.textReplacements.autoNewlinePreset")}
          </Button>
          <Button
            onClick={() =>
              setDraftRules((rules) => [...rules, ...sentenceNewlineRules()])
            }
            variant="secondary"
            size="md"
            disabled={updating}
          >
            {t(
              "settings.postProcessing.textReplacements.sentenceNewlinePreset",
            )}
          </Button>
        </div>

        <p className="text-sm font-semibold text-white">
          {t("settings.postProcessing.textReplacements.presetWarning")}
        </p>

        <div className="flex justify-end pt-1">
          <Button
            onClick={handleSave}
            variant="primary"
            size="md"
            disabled={!isDirty || updating}
          >
            {t("settings.postProcessing.textReplacements.save")}
          </Button>
        </div>
      </div>
    </SettingContainer>
  );
};
