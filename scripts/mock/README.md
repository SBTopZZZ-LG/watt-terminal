# Watt mock mode

Run `npm run mock` from the repository. This starts a local scripted chat-completions server and `tauri dev`. Stop the launcher to stop the server. The window title says “Watt — Mock Mode” and uses a separate application identifier. Each launch creates a fresh temporary profile; its printed path contains settings, conversations, a separate secret store, shell history and an empty `workspace` directory. The profile remains after exit for inspection. The model is `mock-scenarios`. Send `mock:help` in the agent bar.

The terminal is real: the mock workspace is created but **not selected automatically**. Change into it before testing file or shell tools. Shell commands, startup files, external programs, network access, MCP servers and files are real. Approvals and normal policy still apply. Do not configure real credentials or external providers in the mock profile: a saved default model takes precedence over the launcher's provider. The launcher removes inherited `WATT_*` and `AGENT_TERM_*` settings, but does not sandbox the app or terminal.

| Message | Exercise |
| --- | --- |
| `mock:stream` | Streamed reasoning, Markdown and text |
| `mock:slow` | Slow streaming; try cancellation, chat switching and queued messages |
| `mock:question` | Single and multiple choice question card; answer, skip or cancel |
| `mock:approval` | Real `echo` command; approve, deny, cancel or let approval expire |
| `mock:todo` | Pending, active and completed todo states |
| `mock:terminal` | List terminals, get cwd and screen through real tools |
| `mock:invalid` | Rejected tool arguments and recovery |
| `mock:vision` | Attach an image to trigger an image rejection and retry without it; use a fresh conversation to repeat |
| `mock:tool NAME {"argument":"value"}` | Invoke any named tool with JSON arguments; use existing tool schemas and normal policy |
| `mock:timeout` | Real streaming idle timeout (normally 60 seconds); cancel is also possible |
| `mock:disconnect` | Connection closed without a response |
| `mock:malformed` | Invalid provider response |
| `mock:stream-error` | Partial output followed by provider error |
| `mock:http-400`, `mock:http-429`, `mock:http-500` | HTTP provider failures |
| `mock:usage N` | Report N prompt tokens (positive integer) to drive the context meter and auto-compaction threshold |
| `mock:empty` | Empty reply; the app retries once, then shows the muted empty-reply notice |
| `mock:empty-once` | First reply empty, normal reply on the identical retry (no empty-reply notice) |
| `mock:long` | Long scrolling response |

Replies report prompt usage estimated from request size (all message text, tool call arguments and tools, chars/4) unless `mock:usage N` overrides it, so with a context limit set in Settings the meter fills and automatic compaction can trigger. Summarizer requests get a scripted compacted summary. Put `mock:compact-slow` in a user message (before triggering compaction; it must be present in the conversation text) to make the summarizer wait 8 seconds and watch the compaction loader/wait, or `mock:compact-fail` to get an HTTP 500 and the failure card + Retry compaction. Typing either marker in any user message works.

Scenarios use the last user message and advance from tool results in that turn. Responses pass through Watt's real HTTP, streaming, agent, approval, persistence and UI paths. Other UI actions—history, attachments, tab management, settings and slash commands—can be exercised normally. This catalog is a starting point, not complete coverage of every state or combination: shell, MCP, storage and OS failures require real conditions or separate fixtures. Provider tests run with `npm test` or `npx vitest run scripts/mock/provider.test.mjs`.
