# Troubleshooting: what to check, and what to tell the user

Read `state` first. It shows what Watt is using right now.

## A tool is missing, or the error says “unavailable”
The error means no tool with that name is offered to you right now. It can be a mistyped name, a tool that never existed, or a tool from an MCP server that is off or not connected. Check `state`, under “MCP servers”, for the server that owns the tool, then tell the user the matching step:
- off (`disabled`): turn it on with the “MCP servers” button and its switch, or in Settings, “MCP”, with the “Enabled” checkbox.
- `not started yet` or `connecting`: it starts with the app or the first turn. Wait a few seconds and try again. The “Starting MCP servers…” loader near the message box shows progress.
- `failed`: quote the failure message from `state`. Tell the user to open Settings, “MCP”, then “Logs” on that server, and then “Restart”.
- `needs_auth`: the server needs a sign-in. The message says how. After it, “Restart”.
- Not listed in `state` at all: the server was removed, or the tool has another name. Do not guess names.
- The tool is set to “Never (hide tools)”: the user changes that server's approval, or that tool's, in Settings, “MCP”.
If the tool is a built-in one that is missing, the shell may have exited. Then the user restarts that tab from its tab menu (“Restart” is offered only for an exited shell), or clicks “Start new session” in the message box.

## An approval was denied, or a call was refused
- Denied by the user: with “Stop” the turn ends; with “Keep working” you get an error for that call and carry on. Do not retry the same command.
- A call shown as “refused” was never asked. Check “Mode” and the deny rules in Settings, “Approvals”. A message that says the tool is disabled means it is turned off (see the MCP steps above).
- A “Remote shells” or nested shell: its commands may ask even when approve-all is on, because approve-all applies to the shell it was switched on in.

## A skill does not show, or does not load
- Not in `state` under `Skills in use`: its folder is not scanned, or its SKILL.md is not valid. Settings, “Skills”, “Warnings” says why.
- `switched off`: the user turns it on with its “Use” checkbox.
- `hidden from the model`: the skill is set to be listed only when asked. The user can see it, but you cannot load it.
- Shadowed: a skill of the same name earlier in the folder order is used instead; it is not listed under `Skills in use` and state only counts the shadowed ones. Settings, “Skills”, “Warnings” says which. The name `watt` is reserved for this built-in skill, so a folder skill with that name is ignored.
- Approval “Ask first”: the user approves a card before the skill loads, once per turn. “Don't ask” loads it with no card.

## settings.json is broken
`state` says `settings.json: broken`, or that Watt runs on the last working copy. The file is not used as it is saved, and the MCP servers and skill folders may not be what the user expects. Tell the user to open Settings (“AI settings”): it shows the reason and the recovery actions. Do not try to repair settings.json yourself, and do not ask the user to paste its contents.

## A fetched model disappeared, or the default model changed
Fetched models refresh at most once a day (checked at launch and while Watt is running). A “Fetched” model the provider no longer lists is removed; a “Custom” model never is. If the removed model was the default, the default switches to the first remaining model on the same provider, else to the first model on any provider. A refresh that removes models shows a “Models refreshed” toast naming them; clicking it opens Settings, “Models”. To keep a model through refreshes, add it with “Add custom model” in the provider editor, or edit a fetched model's id there so it becomes “Custom”. “Fetch models” re-reads the provider's list. If a provider's refresh fails (or returns an empty list), that provider is left unchanged and the refresh is retried at the next check; `state` says when fetched models were last refreshed, and that time only advances when every provider that can be fetched succeeds (providers with no model-list URL or a needed key/header secret missing are skipped).

## The chat has no terminal
Its transcript says “No terminal is visible to this chat.” Assign one with “Make visible to agent” or “Move to this chat” from a terminal tab's menu, or open a new tab. `list_terminals` shows the terminals this chat can see.

## A new tab is not visible to the agent
New tabs are private by default. Assign the tab from its menu, or turn on “New terminals are visible to the agent” in Settings, “Terminal”.

## The wrong project folder is used
The file tools use the `terminal` argument (the default is the chat's first terminal). Project instructions, skills, environment notes and the saved working directory always come from the default terminal. Use `list_terminals` and name the terminal on each call.

## A chat is missing after a reload
A page reload keeps the backend chats. If an extra chat's transcript opens empty, reopen it from “Conversation history”. An app restart starts clean, with one main tab and one main chat.

## Restart or close is refused
The tab's chat turn is busy, the shell is still live (“Restart” is only for an exited shell), or it is the last tab or the last chat (“The last terminal cannot be closed.”, “The last chat cannot be closed.”).

## A tab signal will not go away
Orange is attention (“needs your answer”), blue is idle (“agent finished”), red is error (“agent error”, a failed tool call). Tell the user to click the tab (it mutes attention) or to use “Dismiss signal” from the tab's menu.

## A reply was redone
The chat shows “Command finished: redoing the reply.” when a command you were using finished while you were replying. This is normal: the reply is written again with the command's result. It is not an error. An idle agent is not woken when a command exits. At most three redos happen in one turn.

## Writing a file on a remote shell
write_file and edit_file reach only this machine. On a remote shell, write a multi-line file in one run_command with a quoted heredoc: `cat > file <<'EOF'`, the lines, then `EOF`. Do not chain printf or echo with nested quotes; one missing quote stops the whole line.

## Agent commands and shell history
On a local shell, commands run through run_command are kept out of shell history, in memory and in the history file; commands the user types are kept, including the same text typed right after an agent command. Limits: `su` / `sudo -i` shells are not covered; a shell on another machine (ssh or a container) is not covered, so agent commands there can appear in that shell's history; `send_keys` lines and keys the agent types into a running program are not submitted commands; an agent command that writes history itself (`history -a` / `history -w`) is not covered; and in bash a shell ended by SIGTERM/SIGHUP can leave the last agent line in the history file, or a PowerShell command that continues onto a later line. If the user sees an agent command in a covered local history, or a command they typed missing, that is worth reporting as a bug with the shell name and the exact line.

## A command opened a pager
Commands such as git, less or man can open a pager that holds the shared shell waiting for input. Use a no-pager option when the tool has one (for example `git --no-pager`), or point its pager at `cat`. If a pager is already open, send `q` as send_keys `text`, or `Ctrl-C` via `keys`. For send_keys, ordinary characters such as `y`, `n` or `q` go in `text`, not `keys`; `keys` accepts named keys only (`Enter`, `Tab`, `Ctrl-C`), never angle brackets.

## What to ask the user
- The exact label or message they see, and which “AI settings” tab they are on.
- Whether the approval chip shows “manual” or “bypass”.
- Never ask for an API key, token, password or header value. Say it is typed into the matching field in Settings, and stored there, not in the chat.
