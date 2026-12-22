import React, { useEffect } from "react";
import { useTranslation } from "react-i18next";
import { commands } from "@/bindings";
import { Button } from "@/components/ui/Button";
import { useSettings } from "@/hooks/useSettings";
import {
  needsFullAccess,
  useCopiesOnly,
  useInputAccessStore,
} from "@/stores/inputAccessStore";

/** Shown until macOS lets Handy paste: what happens for now, and the way back. */
const AutoPasteBanner: React.FC<{ onSetUp: () => void }> = ({ onSetUp }) => {
  const { t } = useTranslation();
  const { getSetting } = useSettings();
  const copiesOnly = useCopiesOnly();
  const refresh = useInputAccessStore((s) => s.refresh);

  // Access can also change in System Settings, with this window behind it.
  useEffect(() => {
    const check = () => refresh().catch(console.error);
    check();
    window.addEventListener("focus", check);
    return () => window.removeEventListener("focus", check);
  }, [refresh]);

  // Nothing to switch over unless it was missing first.
  useEffect(() => {
    if (!copiesOnly) return;
    return () => {
      if (useInputAccessStore.getState().access !== "full") return;
      commands.initializeEnigo().catch(console.error);
      commands.initializeShortcuts().catch(console.error);
    };
  }, [copiesOnly]);

  if (!copiesOnly) return null;

  const shortcut = getSetting("bindings")?.transcribe?.current_binding ?? "";
  const dead =
    getSetting("keyboard_implementation") === "handy_keys" &&
    needsFullAccess(shortcut);
  return (
    <div className="flex w-full items-center gap-3 rounded-lg bg-warning-wash px-3 py-2.5">
      <div className="min-w-0 flex-1 text-sm leading-5">
        <p className="font-medium">{t("autoPasteBanner.title")}</p>
        <p className="text-ink-2">
          {t(dead ? "autoPasteBanner.deadShortcut" : "autoPasteBanner.copies")}
        </p>
      </div>
      <Button onClick={onSetUp} className="shrink-0">
        {t("autoPasteBanner.finish")}
      </Button>
    </div>
  );
};

export default AutoPasteBanner;
