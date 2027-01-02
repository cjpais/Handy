import { test, expect } from "@playwright/test";

test("closing the main window pauses history audio, without preventing manual replay", async ({
  page,
}) => {
  await page.goto("/tests/fixtures/audio-player.html");
  const audio = page.locator("audio").first();
  await page.getByRole("button", { name: "Play", exact: true }).first().click();
  await expect
    .poll(() => audio.evaluate((el) => (el as HTMLAudioElement).paused))
    .toBe(false);
  await page.getByRole("button", { name: "Hide main window" }).click();
  await expect
    .poll(() => audio.evaluate((el) => (el as HTMLAudioElement).paused))
    .toBe(true);
  await page.getByRole("button", { name: "Play", exact: true }).first().click();
  await expect
    .poll(() => audio.evaluate((el) => (el as HTMLAudioElement).paused))
    .toBe(false);
});

test("a pending recording load cannot begin playback after the main window closes", async ({
  page,
}) => {
  await page.goto("/tests/fixtures/audio-player.html");
  const audio = page.locator("audio").nth(1);
  await page.getByRole("button", { name: "Play", exact: true }).nth(1).click();
  await page.getByRole("button", { name: "Hide main window" }).click();
  await audio.evaluate((el) => {
    el.addEventListener("play", () => el.setAttribute("data-played", "true"));
  });
  await page.getByRole("button", { name: "Resolve audio load" }).click();
  await expect.poll(() => audio.getAttribute("src")).toMatch(/^blob:/);
  await expect
    .poll(() => audio.evaluate((el) => (el as HTMLAudioElement).readyState))
    .toBeGreaterThanOrEqual(2);
  await expect(audio).not.toHaveAttribute("data-played", "true");
  await expect
    .poll(() => audio.evaluate((el) => (el as HTMLAudioElement).paused))
    .toBe(true);
  // A deliberate play action after reopening is still supported.
  await page.getByRole("button", { name: "Play", exact: true }).nth(1).click();
  await expect
    .poll(() => audio.evaluate((el) => (el as HTMLAudioElement).paused))
    .toBe(false);
});

test("replaying a different recording does not revive a cancelled load", async ({
  page,
}) => {
  await page.goto("/tests/fixtures/audio-player.html");
  const first = page.locator("audio").first();
  const second = page.locator("audio").nth(1);
  await page.getByRole("button", { name: "Play", exact: true }).nth(1).click();
  await page.getByRole("button", { name: "Hide main window" }).click();
  await page.getByRole("button", { name: "Play", exact: true }).first().click();
  await expect
    .poll(() => first.evaluate((el) => (el as HTMLAudioElement).paused))
    .toBe(false);
  await second.evaluate((el) =>
    el.addEventListener("play", () => el.setAttribute("data-played", "true")),
  );
  await page.getByRole("button", { name: "Resolve audio load" }).click();
  await expect
    .poll(() => second.evaluate((el) => (el as HTMLAudioElement).readyState))
    .toBeGreaterThanOrEqual(2);
  await expect(second).not.toHaveAttribute("data-played", "true");
  await expect
    .poll(() => first.evaluate((el) => (el as HTMLAudioElement).paused))
    .toBe(false);
});

test("multiple close and reopen cycles preserve manual playback and one active recording", async ({
  page,
}) => {
  await page.goto("/tests/fixtures/audio-player.html");
  const first = page.locator("audio").first();
  const second = page.locator("audio").nth(1);
  const firstButton = page
    .locator("audio")
    .first()
    .locator("..")
    .getByRole("button");
  const secondButton = page
    .locator("audio")
    .nth(1)
    .locator("..")
    .getByRole("button");
  const hide = page.getByRole("button", { name: "Hide main window" });

  for (let cycle = 0; cycle < 2; cycle++) {
    await firstButton.click();
    await expect
      .poll(() => first.evaluate((el) => (el as HTMLAudioElement).paused))
      .toBe(false);
    await hide.click();
    await expect
      .poll(() => first.evaluate((el) => (el as HTMLAudioElement).paused))
      .toBe(true);
  }
  await firstButton.click();
  await expect
    .poll(() => first.evaluate((el) => (el as HTMLAudioElement).paused))
    .toBe(false);
  await secondButton.click();
  await page.getByRole("button", { name: "Resolve audio load" }).click();
  await expect
    .poll(() => second.evaluate((el) => (el as HTMLAudioElement).paused))
    .toBe(false);
  await expect
    .poll(() => first.evaluate((el) => (el as HTMLAudioElement).paused))
    .toBe(true);
  await hide.click();
  await expect
    .poll(() => second.evaluate((el) => (el as HTMLAudioElement).paused))
    .toBe(true);
});
