import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useTranslation } from "react-i18next";
import { notify } from "@/stores/noticeStore";
import { commands } from "@/bindings";
import { SECURE_INPUT_HELP_URL } from "@/components/SecureInputWarning";
import { useSettings } from "@/hooks/useSettings";
import {
  getKeyName,
  MODIFIERS,
  normalizeKey,
  type OSType,
} from "@/lib/utils/keyboard";

interface HandyKeysEvent {
  modifiers: string[];
  key: string | null;
  is_key_down: boolean;
  hotkey_string: string;
}

// Refcount of active shortcut captures in this document. While it is above
// zero the body carries data-keyboard-capture, which is the stand-down
// signal the App.tsx close-chord handler checks. The refcount lives at
// module level so overlapping captures cannot clear each other's marker.
let openCaptureMarkers = 0;
const changeCaptureMarkers = (delta: number) => {
  openCaptureMarkers = Math.max(0, openCaptureMarkers + delta);
  if (openCaptureMarkers > 0) document.body.dataset.keyboardCapture = "true";
  else delete document.body.dataset.keyboardCapture;
};

/**
 * Records a new binding via handy-keys events, or this window's key events
 * with all bindings suspended. `inert` records without saving;
 * `escapeCancels` makes Escape exit instead of recording.
 */
export const useShortcutCapture = (
  bindingId: string,
  osType: OSType,
  {
    onDone,
    inert = false,
    escapeCancels = false,
  }: { onDone?: () => void; inert?: boolean; escapeCancels?: boolean } = {},
) => {
  const { t } = useTranslation();
  const { getSetting, updateBinding } = useSettings();
  const handyKeys =
    !inert && getSetting("keyboard_implementation") === "handy_keys";
  const [capturing, setCapturing] = useState(false);
  const [partial, setPartial] = useState("");
  const onDoneRef = useRef(onDone);
  onDoneRef.current = onDone;

  // What the capture holds in the backend, released on end or unmount.
  const held = useRef<"handyKeys" | "bindings" | null>(null);
  // True while a start() roundtrip is in flight, so a second invocation
  // cannot start a parallel attempt.
  const starting = useRef(false);
  // Marker acquisitions made by this instance, given back in `release`.
  const markers = useRef(0);
  // Bumped on every accepted start attempt. Recording-effect closures
  // snapshot it, and a late commit from an older capture must not end (and
  // release into) a newer one.
  const captureGen = useRef(0);
  const release = useCallback(async () => {
    const was = held.current;
    held.current = null;
    // Snapshot and clear this instance's ownership up front: an overlapping
    // release or a same-instance restart during teardown then cannot steal
    // or double-spend these markers.
    const owned = markers.current;
    markers.current = 0;
    if (was === "handyKeys")
      await commands.stopHandyKeysRecording().catch(console.error);
    else if (was === "bindings")
      await commands.resumeAllBindings().catch(console.error);
    // Give them back only after backend teardown settles, so the close
    // chord stays disabled while the recorder is stopping or bindings are
    // being resumed.
    if (owned) changeCaptureMarkers(-owned);
  }, []);
  useEffect(
    () => () => {
      release();
    },
    [release],
  );

  const finish = useCallback(async () => {
    setCapturing(false);
    setPartial("");
    await release();
    onDoneRef.current?.();
  }, [release]);

  const commit = useCallback(
    async (binding: string, gen: number) => {
      try {
        if (!inert) await updateBinding(bindingId, binding);
      } catch (error) {
        console.error("Failed to change binding:", error);
        notify({
          title: t("settings.general.shortcut.errors.set", {
            error: String(error),
          }),
        });
      }
      // The save may settle after this capture was cancelled and a newer
      // one started; only the current generation may end the capture.
      if (captureGen.current === gen) await finish();
    },
    [bindingId, finish, inert, t, updateBinding],
  );

  /**
   * Start recording a new value for this binding. Resolves `true` when a
   * capture is active or an attempt is in flight; a duplicate call while
   * another attempt is pending also resolves `true`, and that attempt may
   * still fail and notify. Resolves `false` when refused: a capture is
   * already active, or handy-keys refused the backend start (e.g. macOS
   * Secure Input is on; the error is notified). Callers like the Demo
   * screen replay their playback on `false`.
   */
  const start = useCallback(async () => {
    // An attempt already in flight is about to record, or has failed and
    // notified: report started so callers do not treat the duplicate click
    // as a refusal of their own attempt (the Demo screen replays playback
    // on false).
    if (starting.current) return true;
    if (held.current) return false;
    starting.current = true;
    captureGen.current += 1;
    // Stand the close chord down BEFORE the recorder may start: the chord
    // handler in App.tsx sits on `document` and runs ahead of this hook's
    // bubble-phase recorder listeners, and in handy-keys mode the recorder
    // consumes backend events while the chord still reaches this document.
    // Taking the marker synchronously here (not in an effect) closes the
    // startup race.
    changeCaptureMarkers(1);
    markers.current += 1;
    if (handyKeys) {
      // Refused while macOS Secure Input is on (no key events would arrive);
      // the backend also shows the warning banner the notice points at.
      const result = await commands
        .startHandyKeysRecording(bindingId)
        .catch((error) => ({ status: "error" as const, error: String(error) }));
      if (result.status === "error") {
        // A pending unmount's release() may already have given these
        // markers back; only return what this attempt still holds.
        if (markers.current) {
          changeCaptureMarkers(-markers.current);
          markers.current = 0;
        }
        starting.current = false;
        if (String(result.error).includes("secure-input-active")) {
          notify({
            title: t("secureInput.recorderBlocked"),
            action: {
              label: t("secureInput.learnMore"),
              onClick: () => openUrl(SECURE_INPUT_HELP_URL),
            },
          });
        } else {
          notify({
            title: t("settings.general.shortcut.errors.set", {
              error: result.error,
            }),
          });
        }
        return false;
      }
      held.current = "handyKeys";
    } else if (!inert) {
      await commands.suspendAllBindings().catch(console.error);
      held.current = "bindings";
    }
    starting.current = false;
    setPartial("");
    setCapturing(true);
    return true;
  }, [bindingId, handyKeys, inert, t]);

  const cancel = useCallback(() => {
    if (capturing) finish();
  }, [capturing, finish]);

  useEffect(() => {
    if (!capturing || !escapeCancels) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      finish();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [capturing, escapeCancels, finish]);

  // handy-keys: the backend reports keys while recording.
  useEffect(() => {
    if (!capturing || !handyKeys) return;
    const gen = captureGen.current;
    let keyed = "";
    let modifierOnly = "";
    let stopped = false;
    const pending = listen<HandyKeysEvent>("handy-keys-event", (event) => {
      if (stopped) return;
      const { hotkey_string, is_key_down, key, modifiers } = event.payload;
      if (is_key_down && hotkey_string) {
        if (key) keyed = hotkey_string;
        else modifierOnly = hotkey_string;
        setPartial(hotkey_string);
      } else if (!is_key_down && key) {
        // Commit the keyed combo, never bare modifiers (that overwrote bindings).
        const binding = keyed || hotkey_string;
        if (binding) {
          stopped = true;
          commit(binding, gen);
        }
      } else if (!is_key_down && !key && !modifiers.length && !keyed) {
        if (modifierOnly) {
          stopped = true;
          commit(modifierOnly, gen);
        }
      }
    });
    return () => {
      stopped = true;
      pending.then((unlisten) => unlisten());
    };
  }, [capturing, handyKeys, commit]);

  // Tauri shortcuts: this window's own key events.
  useEffect(() => {
    if (!capturing || handyKeys) return;
    const gen = captureGen.current;
    const pressed = new Set<string>();
    const recorded: string[] = [];
    const onDown = (e: KeyboardEvent) => {
      if (escapeCancels && e.key === "Escape") return;
      e.preventDefault();
      const key = normalizeKey(getKeyName(e, osType));
      pressed.add(key);
      if (!recorded.includes(key)) recorded.push(key);
      setPartial(recorded.join("+"));
    };
    const onUp = (e: KeyboardEvent) => {
      e.preventDefault();
      pressed.delete(normalizeKey(getKeyName(e, osType)));
      if (pressed.size || !recorded.length) return;
      const sorted = [...recorded].sort(
        (a, b) => +!MODIFIERS.includes(a) - +!MODIFIERS.includes(b),
      );
      commit(sorted.join("+"), gen);
    };
    window.addEventListener("keydown", onDown);
    window.addEventListener("keyup", onUp);
    return () => {
      window.removeEventListener("keydown", onDown);
      window.removeEventListener("keyup", onUp);
    };
  }, [capturing, handyKeys, commit, escapeCancels, osType]);

  return { capturing, partial, start, cancel };
};
