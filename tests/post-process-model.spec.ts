import { expect, test, type Page } from "@playwright/test";

const modelGuidance =
  "Provide the model identifier expected by your custom endpoint.";

async function openSettings(
  page: Page,
  model: string,
  provider = "custom",
  enabled = true,
) {
  await page.addInitScript(
    ({ model, provider, enabled }) => {
      const settings = {
        app_language: "en",
        onboarding_completed: true,
        post_process_enabled: enabled,
        post_process_provider_id: provider,
        post_process_providers: [
          {
            id: provider,
            label: provider === "custom" ? "Custom" : "OpenAI",
            base_url: "http://127.0.0.1:11434/v1",
            api_format: "openai",
          },
        ],
        post_process_models: { [provider]: model },
        post_process_prompts: [
          { id: "clean", name: "Clean up", prompt: "Polish: ${output}" },
        ],
        post_process_selected_prompt_id: "clean",
      };
      Object.assign(window, {
        __TAURI_OS_PLUGIN_INTERNALS__: { platform: "windows" },
        __TAURI_INTERNALS__: {
          metadata: {
            currentWindow: { label: "main" },
            currentWebview: { windowLabel: "main", label: "main" },
          },
          transformCallback: () => 1,
          unregisterCallback: () => {},
          invoke: async (command: string, args: { model: string }) => {
            switch (command) {
              case "get_app_settings":
              case "get_default_settings":
                return settings;
              case "change_post_process_model_setting":
                settings.post_process_models[provider] = args.model;
                return;
              default:
                return [];
            }
          },
        },
      });
    },
    { model, provider, enabled },
  );
  await page.goto("/");
}

for (const [label, model] of [
  ["empty", ""],
  ["whitespace-only", " \t "],
]) {
  test(`shows guidance for a custom model that is ${label}`, async ({
    page,
  }) => {
    await openSettings(page, model);
    await page.getByTitle("Post Process", { exact: true }).click();
    const guidance = page.getByText(modelGuidance, { exact: true });
    await expect(guidance).toBeVisible();
    const input = page.getByRole("combobox");
    await input.fill("mock-model");
    await input.press("Enter");
    await expect(page.getByText("mock-model", { exact: true })).toBeVisible();
    await expect(guidance).toBeHidden();
  });
}

test("other providers keep their usual model guidance", async ({ page }) => {
  await openSettings(page, "", "openai");
  await page.getByTitle("Post Process", { exact: true }).click();
  await expect(
    page.getByRole("heading", { name: "Model", exact: true }),
  ).toBeVisible();
  await expect(page.getByText(modelGuidance, { exact: true })).toBeHidden();
});

test("disabled post-processing has no model warning", async ({ page }) => {
  await openSettings(page, "", "custom", false);
  await expect(page.getByTitle("General", { exact: true })).toBeVisible();
  await expect(page.getByTitle("Post Process", { exact: true })).toBeHidden();
  await expect(page.getByText(modelGuidance, { exact: true })).toBeHidden();
});
