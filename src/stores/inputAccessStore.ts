import { create } from "zustand";
import { commands, type InputAccess } from "@/bindings";
import { MODIFIERS } from "@/lib/utils/keyboard";

const SKIPPED_KEY = "handy.autoPasteSkipped";

const readSkipped = () => {
  try {
    return localStorage.getItem(SKIPPED_KEY) === "true";
  } catch {
    return false;
  }
};

const writeSkipped = (skipped: boolean) => {
  try {
    if (skipped) localStorage.setItem(SKIPPED_KEY, "true");
    else localStorage.removeItem(SKIPPED_KEY);
  } catch {
    // localStorage unavailable: setup asks again next time, nothing worse
  }
};

interface InputAccessStore {
  /** Whether Handy may use any shortcut and paste. `null` until first read. */
  access: InputAccess | null;
  /**
   * The shortcuts started without full access, which has since arrived; they
   * get it at the next launch.
   */
  needsRelaunch: boolean;
  /**
   * They chose to paste for themselves, so launching doesn't ask again. A
   * grant ends it: losing that later is a new situation.
   */
  skipped: boolean;
  refresh: () => Promise<InputAccess>;
  skip: () => void;
}

export const useInputAccessStore = create<InputAccessStore>()((set, get) => ({
  access: null,
  needsRelaunch: false,
  skipped: readSkipped(),

  refresh: async () => {
    const [access, needsRelaunch] = await Promise.all([
      commands.getInputAccess(),
      commands.shortcutsNeedRelaunch(),
    ]);
    if (get().access !== access) set({ access });
    if (get().needsRelaunch !== needsRelaunch) set({ needsRelaunch });
    if (access !== "none" && get().skipped) {
      writeSkipped(false);
      set({ skipped: false });
    }
    return access;
  },

  skip: () => {
    writeSkipped(true);
    set({ skipped: true });
  },
}));

/** Handy copies instead of pasting, into every app. */
export const useCopiesOnly = () =>
  useInputAccessStore((s) => s.access === "none");

/**
 * Shortcuts go through the system's own hotkeys (see `needsFullAccess`), until
 * full access and, if it came while Handy ran, a relaunch.
 */
export const useSystemHotkeysOnly = () =>
  useInputAccessStore(
    (s) => s.access !== null && (s.access !== "full" || s.needsRelaunch),
  );

/**
 * Without full access only the system's own hotkeys work, and those need a main
 * key and can't use fn or the mouse.
 */
export const needsFullAccess = (binding: string) => {
  const keys = binding.toLowerCase().split("+");
  return (
    keys.some((key) => key === "fn" || key.startsWith("mouse")) ||
    keys.every((key) => MODIFIERS.includes(key.replace(/_(left|right)$/, "")))
  );
};
