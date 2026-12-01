import { expect, test } from "@playwright/test";

test("test a saved prompt, display a provider failure, and retry", async ({
  page,
}) => {
  let attempts = 0;
  const samples: string[] = [];
  await page.exposeFunction("runSample", (sample: string) => {
    samples.push(sample);
    if (++attempts === 1) throw new Error("Provider is unavailable");
    return "Meet on Thursday.";
  });
  await page.addInitScript(() => {
    const settings = {
      onboarding_completed: true,
      app_language: "en",
      post_process_enabled: true,
      post_process_selected_prompt_id: "cleanup",
      post_process_prompts: [
        { id: "cleanup", name: "Cleanup", prompt: "Clean ${output}" },
      ],
    };
    Object.assign(window, {
      __TAURI_OS_PLUGIN_INTERNALS__: { platform: "linux", os_type: "linux" },
      __TAURI_INTERNALS__: {
        metadata: {
          currentWindow: { label: "main" },
          currentWebview: { label: "main" },
        },
        transformCallback: () => 1,
        unregisterCallback: () => {},
        invoke: async (command: string, args: { sample: string }) => {
          if (
            command === "get_app_settings" ||
            command === "get_default_settings"
          )
            return settings;
          if (command === "test_post_process_prompt") {
            return (
              window as unknown as { runSample(s: string): Promise<string> }
            ).runSample(args.sample);
          }
          return [];
        },
      },
    });
  });

  await page.goto("/");
  await page.getByText("Post Process", { exact: true }).click();
  const sample = page.getByLabel(
    "Sample text to send to the selected provider",
  );
  const run = page.getByRole("button", { name: "Test prompt" });
  await sample.fill("  ");
  await expect(run).toBeDisabled();
  await sample.fill("Meet Tuesday, actually Thursday.");
  await run.click();
  await expect(
    page.getByRole("status").filter({ hasText: "Provider is unavailable" }),
  ).toBeVisible();
  await run.click();
  await expect(
    page.getByText("Meet on Thursday.", { exact: true }),
  ).toBeVisible();
  await expect(page.getByText(/Provider is unavailable/)).toHaveCount(0);
  expect(samples).toEqual([
    "Meet Tuesday, actually Thursday.",
    "Meet Tuesday, actually Thursday.",
  ]);
});
