# stanley50z/Handy fork

The [fork's `custom` branch](https://github.com/stanley50z/Handy/tree/custom) carries our patches on top of [upstream Handy's `main`](https://github.com/cjpais/Handy/tree/main). Use `upstream/main` as the baseline. The fork's `origin/main` can lag behind.

Commit or push only when the current request asks for it. Before pushing, verify that `git remote get-url --push origin` points to `stanley50z/Handy`. Always push to that fork. Treat `upstream` as read-only. Only prepare an upstream PR on explicit request and follow the [submission rules](AGENTS.md#github-workflow-for-ai-coding-assistants).

## When the user proposes a feature or fix

Search upstream [issues](https://github.com/cjpais/Handy/issues) and [pull requests](https://github.com/cjpais/Handy/pulls), open and closed, and [discussions](https://github.com/cjpais/Handy/discussions), where Handy collects feature requests. Check the relevant code on upstream `main` and `custom`. Read candidate PR diffs before deciding what they cover.

Report what you found **before writing code**, even if nothing matched. Link each relevant item, explain what it covers and recommend the smallest change. For closed items, say why they closed. Quote the maintainer's reason when available. If an issue became a discussion, link and track the discussion instead. Use the same reporting rules during syncs.

If the user asked a question, answer it and stop. If they asked for implementation, continue within that request.

## Patch policy

- **Already on `custom`.** Explain how to use it. Identify any remaining gap.
- **Merged upstream.** Bring the change in by rebasing `custom` onto the latest `upstream/main`. Preserve unrelated fork work. Avoid a separate cherry-pick or reimplementation.
- **An unmerged PR covers the request.** Take its diff as is, as one squashed patch with a `Fork-Upstream-PR: <number>` trailer. Keep no parallel implementation. An open PR can replace an existing local patch only if it covers the whole patch.
- **No suitable PR.** Implement only the missing behavior locally. Use a `Fork-Tracking:` trailer with links to related upstream issues or discussions. If none exist, record that and keep the work local.

Every new patch commit gets a `Fork-Verify:` trailer with the commands or concrete steps that check its behavior. Record the checks in the handoff if the change stays uncommitted. Older patches may lack trailers. Inspect their diffs and verify them too.

## Syncing with upstream

Fetch `upstream` and inspect the fork patches before rebasing. This lists the patches and their trailers even when upstream has advanced.

```sh
git fetch upstream
git log --reverse --format='%h %s%n%(trailers)' upstream/main..custom
```

Compare each patch with current upstream behavior, even if upstream solved the problem differently. Give a verdict for each patch. During the rebase, drop patches upstream fully covers, keep only the missing parts of partial matches and preserve the rest. Refresh imported PRs that gained commits. Report open PRs that could fully replace local work.

Run each patch's verification steps on the resulting branch and report the results. Follow [AGENTS.md](AGENTS.md) for Handy's checks. If the user authorizes pushing a rewritten `custom` branch, use `git push --force-with-lease origin custom`.

For a requested installer, follow [BUILD.md](BUILD.md) and run `bun run tauri build` on the target platform. Verify the fresh artifact exists and link it in the reply. Leave installation to the user unless requested.
