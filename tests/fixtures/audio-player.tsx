import React from "react";
import { createRoot } from "react-dom/client";
import { mockIPC } from "@tauri-apps/api/mocks";
import { emit } from "@tauri-apps/api/event";
import i18n from "i18next";
import { initReactI18next } from "react-i18next";
import {
  AudioPlayer,
  AudioPlayerGroup,
} from "../../src/components/ui/AudioPlayer";

mockIPC(() => undefined, { shouldMockEvents: true });
void i18n.use(initReactI18next).init({
  lng: "en",
  resources: {
    en: { translation: { common: { playbackPosition: "Playback position" } } },
  },
});

function silentWav(): string {
  const samples = 8000 * 30;
  const bytes = new ArrayBuffer(44 + samples * 2);
  const view = new DataView(bytes);
  for (const [offset, value] of [
    [0, "RIFF"],
    [8, "WAVE"],
    [12, "fmt "],
    [36, "data"],
  ] as const) {
    for (let i = 0; i < value.length; i++)
      view.setUint8(offset + i, value.charCodeAt(i));
  }
  view.setUint32(4, bytes.byteLength - 8, true);
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, 8000, true);
  view.setUint32(28, 16000, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  view.setUint32(40, samples * 2, true);
  return URL.createObjectURL(new Blob([bytes], { type: "audio/wav" }));
}

let resolveLoad: ((src: string) => void) | undefined;
function Fixture() {
  return (
    <>
      <AudioPlayerGroup>
        <AudioPlayer src={silentWav()} />
        <AudioPlayer
          onLoadRequest={() =>
            new Promise((resolve) => {
              resolveLoad = resolve;
            })
          }
        />
      </AudioPlayerGroup>
      <button onClick={() => void emit("main-window-hiding")}>
        Hide main window
      </button>
      <button onClick={() => resolveLoad?.(silentWav())}>
        Resolve audio load
      </button>
    </>
  );
}
createRoot(document.getElementById("root")!).render(<Fixture />);
