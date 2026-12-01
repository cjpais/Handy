import { expect, test } from "@playwright/test";

test("recording pill opens the preset picker only while listening", async ({
  page,
}) => {
  let opened = 0;
  await page.exposeFunction("openPicker", () => {
    opened++;
    return [
      42,
      "transcribe",
      [
        ["transcribe", "Plain Dictation"],
        ["prompt:agent", "AI Agent Prompt"],
      ],
    ];
  });
  await page.setViewportSize({ width: 266, height: 110 });
  await page.addInitScript(() => {
    const callbacks = new Map<number, (event: { payload: string }) => void>();
    let name: string | null = null;
    Object.assign(window, {
      __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
      __TAURI_INTERNALS__: {
        transformCallback(fn: (event: { payload: string }) => void) {
          const id = callbacks.size + 1;
          callbacks.set(id, fn);
          return id;
        },
        invoke(
          command: string,
          args: {
            event: string;
            handler: number;
            session?: number;
            binding?: string;
          },
        ) {
          if (command === "recording_prompt_name") return Promise.resolve(name);
          if (
            command === "plugin:event|listen" &&
            args.event === "recording-preset-changed"
          ) {
            window.addEventListener("test-preset", () => {
              name = "AI Agent Prompt";
              callbacks.get(args.handler)?.({ payload: "" });
            });
          }
          if (command === "get_app_settings")
            return Promise.resolve({
              post_process_enabled:
                !sessionStorage.getItem("disableProcessing"),
              app_language: "en",
            });
          if (
            command === "plugin:event|listen" &&
            args.event === "show-overlay"
          ) {
            window.addEventListener("test-overlay", (e) =>
              callbacks.get(args.handler)?.({
                payload: (e as CustomEvent<string>).detail,
              }),
            );
          }
          if (
            command === "finish_recording_preset_menu" &&
            args.session === 42 &&
            args.binding === "prompt:agent"
          ) {
            window.dispatchEvent(new Event("test-preset"));
          }
          if (command === "show_recording_preset_menu")
            return (
              window as unknown as { openPicker(): Promise<void> }
            ).openPicker();
          return Promise.resolve(1);
        },
      },
    });
  });
  await page.goto("/src/overlay/index.html");
  const picker = page.getByRole("button", { name: /Use for This Recording/ });
  await expect(async () => {
    await page.evaluate(() =>
      window.dispatchEvent(
        new CustomEvent("test-overlay", { detail: "recording" }),
      ),
    );
    await expect(picker).toBeVisible({ timeout: 300 });
  }).toPass({ timeout: 5000 });
  await expect(picker).toHaveText("Plain Dictation");
  await picker.click();
  await expect.poll(() => opened).toBe(1);
  await expect(picker).toBeVisible();
  await expect(picker).toHaveAttribute("aria-expanded", "true");
  await expect(page.locator(".scard .swave")).toBeVisible();
  await page.getByRole("menuitemradio", { name: "AI Agent Prompt" }).click();
  await expect(page.getByRole("menu")).toHaveCount(0);
  await expect(picker).toHaveText("AI Agent Prompt");
  await expect
    .poll(() =>
      page
        .locator(".preset-name")
        .evaluate((el) => el.scrollWidth <= el.clientWidth),
    )
    .toBe(true);

  await page.evaluate(() =>
    window.dispatchEvent(
      new CustomEvent("test-overlay", { detail: "streaming" }),
    ),
  );
  await expect(picker).toHaveText("AI Agent Prompt");
  await page.evaluate(() =>
    window.dispatchEvent(
      new CustomEvent("test-overlay", { detail: "processing" }),
    ),
  );
  await expect(picker).toHaveCount(0);
  await page.evaluate(() => {
    sessionStorage.setItem("disableProcessing", "1");
    window.dispatchEvent(
      new CustomEvent("test-overlay", { detail: "recording" }),
    );
  });
  await expect(page.locator(".scard.compact .sdot")).toBeVisible();
  await expect(picker).toHaveCount(0);
});
