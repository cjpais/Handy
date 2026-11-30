import React, { useEffect, useState } from "react";
import { Plus, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { PostProcessHeader } from "@/bindings";
import { Input } from "../../ui/Input";

interface HeadersFieldProps {
  headers: PostProcessHeader[];
  onCommit: (headers: PostProcessHeader[]) => void;
  disabled: boolean;
}

/**
 * Editor for the custom provider's extra request headers.
 *
 * Rows are kept as a local draft so typing is not interrupted by settings
 * refreshes; the whole list is committed on blur, add, or remove. Fully empty
 * rows are dropped before committing (the backend also tolerates them).
 */
export const HeadersField: React.FC<HeadersFieldProps> = React.memo(
  ({ headers, onCommit, disabled }) => {
    const { t } = useTranslation();
    const [drafts, setDrafts] = useState<PostProcessHeader[]>(headers);

    // Sync with prop changes
    useEffect(() => {
      setDrafts(headers);
    }, [headers]);

    const commit = (next: PostProcessHeader[]) => {
      setDrafts(next);
      const cleaned = next.filter(
        (header) => header.name.trim() !== "" || header.value !== "",
      );
      onCommit(cleaned);
    };

    const update = (index: number, patch: Partial<PostProcessHeader>) => {
      setDrafts(
        drafts.map((header, i) =>
          i === index ? { ...header, ...patch } : header,
        ),
      );
    };

    const removeRow = (index: number) => {
      commit(drafts.filter((_, i) => i !== index));
    };

    const addRow = () => {
      commit([...drafts, { name: "", value: "" }]);
    };

    return (
      <div className="flex w-full flex-col gap-2">
        {drafts.map((header, index) => (
          <div key={index} className="flex items-center gap-2">
            <Input
              type="text"
              value={header.name}
              onChange={(event) => update(index, { name: event.target.value })}
              onBlur={() => commit(drafts)}
              placeholder={t(
                "settings.postProcessing.api.headers.namePlaceholder",
              )}
              variant="compact"
              disabled={disabled}
              className="min-w-[180px]"
              aria-label={t(
                "settings.postProcessing.api.headers.namePlaceholder",
              )}
            />
            <Input
              type="text"
              value={header.value}
              onChange={(event) => update(index, { value: event.target.value })}
              onBlur={() => commit(drafts)}
              placeholder={t(
                "settings.postProcessing.api.headers.valuePlaceholder",
              )}
              variant="compact"
              disabled={disabled}
              className="flex-1 min-w-[220px]"
              aria-label={t(
                "settings.postProcessing.api.headers.valuePlaceholder",
              )}
            />
            <button
              type="button"
              onClick={() => removeRow(index)}
              disabled={disabled}
              aria-label={t("settings.postProcessing.api.headers.remove")}
              className="flex h-9 w-9 shrink-0 items-center justify-center rounded-md text-secondary hover:bg-wash hover:text-primary disabled:cursor-not-allowed disabled:opacity-50"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        ))}
        <button
          type="button"
          onClick={addRow}
          disabled={disabled}
          className="flex items-center gap-1.5 self-start rounded-md text-sm text-secondary hover:text-primary disabled:cursor-not-allowed disabled:opacity-50"
        >
          <Plus className="h-4 w-4" />
          {t("settings.postProcessing.api.headers.add")}
        </button>
      </div>
    );
  },
);

HeadersField.displayName = "HeadersField";
