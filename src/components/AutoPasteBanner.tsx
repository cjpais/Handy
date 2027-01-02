import React, { useEffect } from "react";
import { useTranslation } from "react-i18next";
import { relaunch } from "@tauri-apps/plugin-process";
import { commands } from "@/bindings";
import { Button } from "@/components/ui/Button";
import { useSettings } from "@/hooks/useSettings";
import {
  needsFullAccess,
  useInputAccessStore,
} from "@/stores/inputAccessStore";

/**
 * Shown until macOS lets Handy paste everywhere: what happens for now, and the
 * way there.
 */
const AutoPasteBanner: React.FC<{ onSetUp: () => void }> = ({ onSetUp }) => {
  const { t } = useTranslation();
  const { getSetting } = useSettings();
  const access = useInputAccessStore((s) => s.access);
  const needsRelaunch = useInputAccessStore((s) => s.needsRelaunch);
  const refresh = useInputAccessStore((s) => s.refresh);

  // Access can also change in System Settings, with this window behind it.
  useEffect(() => {
    const check = () => refresh().catch(console.error);
    check();
    window.addEventListener("focus", check);
    return () => window.removeEventListener("focus", check);
  }, [refresh]);

  // Pasting needs Enigo, which can only start once something is granted.
  useEffect(() => {
    if (access === "limited" || access === "full")
      commands.initializeEnigo().catch(console.error);
  }, [access]);

  if (access === null || (access === "full" && !needsRelaunch)) return null;

  if (needsRelaunch)
    return (
      <Banner
        tone="neutral"
        title={t("autoPasteBanner.relaunchTitle")}
        body={t("autoPasteBanner.relaunchBody")}
        action={t("autoPasteBanner.relaunch")}
        onAction={() => relaunch().catch(console.error)}
      />
    );

  const shortcut = getSetting("bindings")?.transcribe?.current_binding ?? "";
  const dead =
    getSetting("keyboard_implementation") === "handy_keys" &&
    needsFullAccess(shortcut);
  const chosenApps = access === "limited";
  return (
    <Banner
      tone={chosenApps ? "neutral" : "warning"}
      title={t(
        chosenApps
          ? "autoPasteBanner.chosenAppsTitle"
          : "autoPasteBanner.title",
      )}
      body={t(
        dead
          ? "autoPasteBanner.deadShortcut"
          : chosenApps
            ? "autoPasteBanner.chosenApps"
            : "autoPasteBanner.copies",
      )}
      action={t(
        chosenApps
          ? "autoPasteBanner.pasteEverywhere"
          : "autoPasteBanner.finish",
      )}
      onAction={onSetUp}
    />
  );
};

const Banner: React.FC<{
  tone: "warning" | "neutral";
  title: string;
  body: string;
  action: string;
  onAction: () => void;
}> = ({ tone, title, body, action, onAction }) => (
  <div
    className={`flex w-full items-center gap-3 rounded-lg px-3 py-2.5 ${
      tone === "warning" ? "bg-warning-wash" : "bg-wash"
    }`}
  >
    <div className="min-w-0 flex-1 text-sm leading-5">
      <p className="font-medium">{title}</p>
      <p className="text-ink-2">{body}</p>
    </div>
    <Button onClick={onAction} className="shrink-0">
      {action}
    </Button>
  </div>
);

export default AutoPasteBanner;
