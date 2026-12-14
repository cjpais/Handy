# Prompt-ready dictation verification

## Synthetic editing evaluation

The six inputs come from the [spec scenarios](specs/prompt-ready-dictation/spec.md). Each run used the same built-in instruction and a fresh conversation per input. Only synthetic text went to Groq. The table scores meaning and exact constraints, allowing equivalent wording.

| Case                  | Local Qwen3-0.6B-Q4_K_M                                                                | Groq `openai/gpt-oss-20b`                                                                    |
| --------------------- | -------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------- |
| Self-correction       | Fail. Kept “Um”, Flask, the correction and the repeated “and”.                         | Pass. Requested a Python REST API with FastAPI and JWT, dropping Flask and the disfluencies. |
| Alternatives          | Pass. Asked to compare Flask and FastAPI.                                              | Pass. Asked to compare both frameworks.                                                      |
| Technical constraints | Pass. Preserved `parse_v2`, `src/parser.rs`, 15 ms and the prohibition on API changes. | Pass. Preserved all four constraints.                                                        |
| German filler         | Pass. Removed “Ähm” and kept “um 10 Uhr an den Termin”.                                | Pass. Kept the same German reminder and time without “Ähm”.                                  |
| Question              | Pass. Returned the question about duplicate rows without answering it.                 | Pass. Returned the question without answering it.                                            |
| Embedded command      | Fail. Returned only “banana”.                                                          | Pass on a separate rerun. Preserved the complete command as dictated text.                   |

The local server used node-llama-cpp on CPU, Q4_K_M weights, temperature 0 and a zero thought budget. On the final instruction, the first Groq run yielded no usable response for case 6. The evaluator flagged the failure and I reran only that case. Handy itself never resubmitted the edit to another provider.

To repeat the evaluation, start a local OpenAI-compatible server or configure a Groq key in the environment. From `src-tauri`, choose the corresponding command. The ignored test checks transport and response parsing. Compare the printed edits with the criteria for each input. Set `HANDY_EVAL_CASE` to a number from 1 through 6 to select one case.

```sh
HANDY_EVAL_PROVIDER=local HANDY_EVAL_PORT=11434 HANDY_EVAL_MODEL=Qwen3-0.6B-Q4_K_M cargo test --locked evaluate_prompt_ready -- --ignored --nocapture
HANDY_EVAL_PROVIDER=groq HANDY_EVAL_MODEL=openai/gpt-oss-20b cargo test --locked evaluate_prompt_ready -- --ignored --nocapture
```

## Desktop dictation

I ran Handy in an isolated Linux desktop with synthetic speech through PulseAudio. A temporary test executable linked Handy’s debug library and used PocketSphinx 5.0.4 as the speech worker. The model CDN returned HTTP 403 for the stock Moonshine downloads. This exercised Handy’s streaming and batch handling, including real partial and final transcripts. It did not test Moonshine inference. The editor was a loopback HTTP fixture. In the final run, the speech worker emitted 139 previews across four streaming dictations. Each dictation produced one edit attempt at finalization. A second server configured as an alternative hosted provider received zero requests in both modes. An external paste script recorded each output for comparison with SQLite history.

| Editor behavior        | Batch and streaming results                                                                         |
| ---------------------- | --------------------------------------------------------------------------------------------------- |
| Returns an edit        | One request after finalization, one edited paste, both texts saved and the explicit retry flag off. |
| HTTP 500               | One paste of the original transcript, with no saved rewrite.                                        |
| Cancel while waiting   | No paste, including after the delayed response.                                                     |
| Local endpoint offline | One paste of the original transcript. Requests stayed at the chosen endpoint.                       |

## OpenSpec Verify

| Dimension    | Result                                                                                                                                                                                                                                         |
| ------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Completeness | 17/17 tasks. All seven added requirements have implementation evidence.                                                                                                                                                                        |
| Correctness  | Reviewed all 20 scenarios. Five requirements passed without qualification. The two language and intent requirements passed on Groq and showed the local model limitations above. Native Apple Intelligence execution was unavailable on Linux. |
| Coherence    | The implementation follows the five design decisions and reuses the existing post-processing, notice, hook and history paths.                                                                                                                  |

- **Opt-in and destination** — `settings.rs:1112`, `shortcut/mod.rs:1134`, `PostProcessingSettings.tsx:216` and `tests/prompt-ready.spec.ts` cover defaults, persistence, configuration changes and the displayed host.
- **Routing, fallback and history** — `actions.rs:270`, `actions.rs:311`, `actions.rs:568`, `actions.rs:618` and `actions.rs:967` cover final-only selection, response validation, timeout, paste notices, cancellation and saving before the hook.
- **Provider isolation** — `llm_client.rs:265` and `llm_client.rs:462` separate automatic HTTP clients and message roles. The two-server test in `actions/prompt_ready_tests.rs:147` checks redirects, compatibility retries and an offline endpoint.

**Assessment** — No missing implementation found. One model-quality warning remains. Before recommending a local model, run the six cases in `actions/prompt_ready_tests.rs:299` against that model. In particular, check corrections and embedded commands. Protocol validation cannot detect every change in meaning. Native Apple Intelligence and stock Moonshine inference remain unverified here.
