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
   * They chose to paste for themselves, so launching doesn't ask again. Full
   * access ends it: losing that later is a new situation.
   */
  skipped: boolean;
  refresh: () => Promise<InputAccess>;
  skip: () => void;
}

export const useInputAccessStore = create<InputAccessStore>()((set, get) => ({
  access: null,
  skipped: readSkipped(),

  refresh: async () => {
    const access = await commands.getInputAccess();
    if (get().access !== access) set({ access });
    if (access === "full" && get().skipped) {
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

/** Handy copies instead of pasting, and only simple shortcuts work. */
export const useCopiesOnly = () =>
  useInputAccessStore((s) => s.access !== null && s.access !== "full");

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
