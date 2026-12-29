import { expect, test } from "@playwright/test";

test("cancelling a touch seek restores playback position and keyboard seeking", async ({
  page,
}) => {
  await page.goto("/tests/audio-player.html");
  const slider = page.getByRole("slider");
  const audio = page.locator("audio");
  await audio.evaluate((element: HTMLAudioElement) => {
    Object.defineProperty(element, "duration", { value: 60 });
    element.dispatchEvent(new Event("loadedmetadata"));
  });
  await slider.fill("10");
  await expect(audio).toHaveJSProperty("currentTime", 10);

  await slider.dispatchEvent("touchstart");
  await slider.fill("30");
  await expect(audio).toHaveJSProperty("currentTime", 10);
  await slider.dispatchEvent("touchcancel");
  await expect(slider).toHaveValue("10");

  await slider.press("End");
  await expect(audio).toHaveJSProperty("currentTime", 60);
});
