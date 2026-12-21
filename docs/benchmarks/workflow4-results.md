# Workflow 4 context and behavior results

Date: 2026-12-21

Model: DeepSeek Harness `0.2.2-rc.5`, `deepseek-flash`, blank-session runs.

## Measurements

Three values are kept separate:

1. **Definition bytes** are compact canonical UTF-8 JSON for MCP tool definitions. They are deterministic but are not token counts. Raw output is in [workflow4-definitions.json](workflow4-definitions.json).
2. **Provider usage** comes from DeepSeek Harness `assistant/message` usage records. It is the model provider's reported input, output, cache-read, and total values. Raw output is in [workflow4-dsh-model.json](workflow4-dsh-model.json).
3. **Context breakdown** comes from `dsh-token-meter`. `toolsTokens` is the meter's heuristic tool-definition component, not provider billing usage. Provider-anchored `pressureTokens` is recorded separately.

## Tool-definition footprint

| Configuration | MCP tools | Compact definition bytes |
| --- | ---: | ---: |
| Four-tool Gateway | 4 | 1,381 |
| Direct fixture | 100 | 22,893 |
| Reduction | 96 fewer | 21,512 bytes, 93.97% |

Neither MCP server returned additional initialize instructions in this fixture, so combined MCP definition bytes equal the tool bytes.

## Named-tool token comparison

Both runs were instructed to call one known tool once and then produce the final answer.

| Metric | Gateway | Direct 100 | Difference |
| --- | ---: | ---: | ---: |
| `contextBreakdown.toolsTokens` | 5,927 | 10,690 | 4,763 fewer (44.56%) |
| First request prompt tokens | 11,777 | 17,072 | 5,295 fewer (31.02%) |
| Whole turn provider `totalTokens` | 23,905 | 34,286 | 10,381 fewer (30.27%) |
| Tool calls | 1 correct, 0 wrong | 1 correct, 0 wrong | both 100% on this task |

For the first request, prompt tokens equal uncached `inputTokens` plus `cacheReadTokens`. The whole-turn total sums every provider request in the turn, including the final response after the tool result.

## Semantic discovery and behavior

This scenario does not name the raw upstream search tool in the direct prompt. Each scenario was run once, so the results are evidence for this controlled microtask, not a statistically significant error-rate estimate.

| Scenario | Tool path | Task result | Behavior finding | Provider total |
| --- | --- | --- | --- | ---: |
| Direct 100 | `fixture_search` | success | selected the correct tool immediately | 34,171 |
| Gateway without dispatcher | `hub_search` → retry `hub_search` → `hub_inspect` → `hub_call` | success | no wrong or unsafe calls; first query was too specific and returned empty | 60,729 |
| Gateway with dispatcher Skill | `skill` → `hub_search` → `hub_inspect` → `hub_call` | success | concise query avoided a search retry; Skill loading added a meta-tool turn | 63,204 |

Across these five controlled scenarios, the aggregate result is 5/5 successful tasks, 10/10 correct upstream tool calls, 0 wrong-tool calls, and a recorded **tool-selection error rate of 0.0**. The Gateway without the dispatcher made one recoverable search-quality error. Each scenario has only one sample and no statistical confidence interval is claimed; this is behavior evidence, not proof of zero errors in a larger task suite. Machine-readable summaries and aggregate fields are in [workflow4-dsh-behavior.json](workflow4-dsh-behavior.json).

The dispatcher run loaded `mcp-hub-dispatcher` from `<repository>/.agents/skills`, which DeepSeek Harness treats as a project-scoped skill provider. The Skill was not copied into `~/.dsh/skills` or `~/.agents/skills`, so other workspaces do not inherit it by default.

## Conclusion

The context benefit is real: replacing 100 visible definitions with four reduces the tool-definition component by 44.56% in DeepSeek Harness's meter and reduces first-request provider tokens by 31.02% for the same simple named-tool task.

The end-to-end benefit is workload-dependent. For a simple one-shot task where the direct 100-tool catalog has distinct names, direct registration used fewer total tokens because it needed one model decision instead of progressive search, inspection, and invocation. The dispatcher reduced a search retry but itself required an additional model step. Gateway value therefore comes from bounded context, policy control, stable tool names, and scalability across many servers and tools; it should not be marketed as guaranteed whole-turn token savings for every small task.

## Reproduction

```powershell
.\scripts\benchmark-context.ps1
.\scripts\benchmark-dsh-model.ps1
node .\scripts\summarize-dsh-session.mjs <session.v4.jsonl.zstd>
```

The model benchmark requires a configured DeepSeek Harness credential reference and intentionally consumes two short model runs.
