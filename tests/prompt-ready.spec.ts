import { test, expect } from "@playwright/test";

test("prompt-ready consent shows a safe destination and follows saved settings", async ({
  page,
}) => {
  // Render the actual settings group and store with an in-browser Tauri bridge.
  await page.route("**/src/App.tsx*", (route) =>
    route.fulfill({
      contentType: "application/javascript",
      body: 'export {PostProcessingSettingsApi as default} from "/src/components/settings/post-processing/PostProcessingSettings.tsx";',
    }),
  );
  await page.addInitScript(() => {
    const settings = JSON.parse(
      localStorage.getItem("mockSettings") || "null",
    ) ?? {
      app_language: "en",
      post_process_enabled: true,
      prompt_ready_dictation: false,
      post_process_provider_id: "custom",
      post_process_providers: [
        {
          id: "custom",
          label: "Custom",
          base_url: "http://user:secret@localhost:11434/v1?token=hidden",
          api_format: "openai",
        },
        {
          id: "groq",
          label: "Groq",
          base_url: "https://api.groq.com/openai/v1",
          api_format: "openai",
        },
      ],
      post_process_models: { custom: "local-model", groq: "hosted-model" },
      post_process_api_keys: { custom: "", groq: "" },
    };
    Object.assign(window, {
      __TAURI_OS_PLUGIN_INTERNALS__: { platform: "linux", os_type: "linux" },
      __TAURI_INTERNALS__: {
        transformCallback: () => 1,
        invoke: async (cmd: string, args: Record<string, unknown>) => {
          if (cmd === "get_app_settings") return structuredClone(settings);
          if (cmd === "change_prompt_ready_dictation_setting") {
            if (localStorage.getItem("reject")) throw "write failed";
            settings.prompt_ready_dictation = args.enabled;
          } else if (cmd === "set_post_process_provider") {
            settings.post_process_provider_id = args.providerId;
            settings.prompt_ready_dictation = false;
          } else return [];
          localStorage.setItem("mockSettings", JSON.stringify(settings));
        },
      },
    });
  });
  await page.goto("/");
  const toggle = page.getByRole("checkbox", { name: "Prompt-ready dictation" });
  const explanation = page.getByText(/Send the final text/);
  await expect(explanation).toContainText(
    "Custom · localhost:11434 · local-model",
  );
  await expect(explanation).not.toContainText(/secret|hidden|user:/);
  await expect(toggle).not.toBeChecked();
  await page.evaluate(() => localStorage.setItem("reject", "1"));
  await toggle.press("Space");
  await expect(toggle).not.toBeChecked();
  await page.evaluate(() => localStorage.removeItem("reject"));
  await toggle.press("Space");
  await expect(toggle).toBeChecked();
  await page.reload();
  await expect(toggle).toBeChecked();
  await page.getByRole("button", { name: "Custom" }).click();
  await page.getByText("Groq", { exact: true }).click();
  await expect(toggle).not.toBeChecked();
  await expect(toggle).toBeDisabled();
  await expect(
    page.getByText("Configure a provider and model first."),
  ).toBeVisible();
});
