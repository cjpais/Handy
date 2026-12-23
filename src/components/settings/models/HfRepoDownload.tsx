import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { Loader2 } from "lucide-react";
import { commands } from "@/bindings";
import { Button } from "@/components/ui/Button";
import { Input } from "@/components/ui/Input";
import { useModelStore } from "@/stores/modelStore";
import { pickModel } from "./modelEntries";

/**
 * Add a model by its Hugging Face repo id: an MLX Whisper model
 * (`mlx-community/whisper-large-v3-turbo-q4`) or a repo with a `.gguf` file
 * (`owner/name`, or `owner/name/file.gguf` when the repo holds several).
 * The backend resolves the id into a registry entry, then the model downloads
 * and becomes the model in use, progress and all.
 */
export const HfRepoDownload: React.FC = () => {
  const { t } = useTranslation();
  const [repo, setRepo] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    const value = repo.trim();
    if (!value || busy) return;
    setBusy(true);
    setError(null);
    try {
      const result = await commands.resolveHfRepo(value);
      if (result.status !== "ok") {
        setError(result.error);
        return;
      }
      setRepo("");
      await useModelStore.getState().loadModels();
      pickModel(result.data.id);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form onSubmit={submit} className="flex flex-col gap-[4px]">
      <div className="flex items-center gap-[8px]">
        <Input
          type="text"
          variant="compact"
          className="min-w-0 flex-1"
          value={repo}
          onChange={(e) => {
            setRepo(e.target.value);
            if (error) setError(null);
          }}
          placeholder={t("settings.models.hf.placeholder")}
          aria-label={t("settings.models.hf.label")}
          spellCheck={false}
          autoComplete="off"
          disabled={busy}
        />
        <Button
          type="submit"
          variant="secondary"
          size="md"
          disabled={busy || !repo.trim()}
        >
          {busy ? (
            <Loader2 className="size-[14px] animate-spin" aria-hidden="true" />
          ) : (
            t("settings.models.hf.download")
          )}
        </Button>
      </div>
      <p
        className={`text-small ${error ? "text-error" : "text-ink-3"}`}
        role={error ? "alert" : undefined}
      >
        {error ?? t("settings.models.hf.hint")}
      </p>
    </form>
  );
};
