# Watt UI: where things are, and how to do each task

Text in curly quotes is exact UI text. Keyboard shortcuts are for Windows and Linux; on macOS use Cmd for Ctrl.

## Where things are
- Window bar: “Minimize”, “Maximize” or “Restore”, and “Close window” control the Watt window; drag the bar to move it and drag an edge to resize it.
- Settings: the “AI settings” dialog. Open it with Ctrl+, (Cmd+, on macOS), the gear button at the end of the status strip (it is labelled “AI settings”), or `/model` with no argument. Its tabs are “Models”, “Approvals”, “MCP”, “Skills”, “Limits”, “Terminal” and “About”.
- Status strip: shows the provider and the model. It has the “Integrate this shell” button when the shell in front is not integrated yet.
- Message box: “Message the agent”. Files are attached with the “Attach files” button.
- Approval chip, above the message box: shows “manual” normally, or “bypass” when approve-all is on for the shell in front. Shift+Tab flips it. The mode is saved per conversation and restored to the local shell when it reopens, including after restarting Watt. A new conversation starts in manual; nested shells still follow their approval settings.
- MCP servers button: “MCP servers”, next to the attach button. It opens a panel with one switch per server.
- Agent panel: its header has the “New conversation” icon button, the “Conversation history” button, the “Full screen chat” button, and the “Agent panel position” group (Dock left and Dock right; the panel docks left or right only). Full screen keeps the terminal's dimensions fixed until it is closed; Escape or selecting a chat tab exits. “Show the agent panel” brings it back when it is hidden.
- Chats: the “Chats” strip above the transcript, shown with two or more chats. Each pill names its chat (Chat 1, Chat 2, …) and shows a dot for “working”, “compacting”, “needs approval” or “has a question”. The shown chat is marked; Arrow keys, Home and End move between pills. The “×” closes a chat (“Stop its turn first” while it runs; “The last chat cannot be closed.” for the last one). “New chat” starts another chat beside this one: it has no terminal until one is assigned, and its transcript says “No terminal is visible to this chat.” While the page stays open, when a chat other than Chat 1 closes, the next new chat takes the lowest free number from Chat 2 on; chats that stay open keep theirs.
- Terminal tabs: the “Terminals” strip above the terminals. A dot marks a terminal the shown chat can see. A hollow dot marks another chat's terminal (its tooltip names the chat). “New terminal” (“+” at the end of the strip) makes a terminal; at 20 tabs it is disabled. The “×” on a tab has the tooltip “Close terminal”. A shell that exited shows “ended”.
- Find in chat: “Find in chat” (Cmd+F on macOS with focus in the agent panel; Ctrl+F on Windows/Linux when focus is not in the terminal). Find in terminal: “Find in terminal” (Cmd+Shift+F on macOS, Ctrl+Shift+F on Windows/Linux, at any time; Cmd+F on macOS while focus is in the terminal also works).
- Todo list: the “Todo list” panel, from todo_write.
- Context meter: opens the “Context breakdown” panel.
- Slash commands typed in the message box: /help lists them with the custom commands. Built in: /new, /stop, /model, /export, /context, /history, /rename, /btw, /compact, /fork, /plan, /review, /init (plus /clear as an alias for /new). There are no slash commands for terminals or chats: use the tab strip, the tab menu and the chat strip.

## Turn an MCP server on or off
1. Quickest: click “MCP servers” next to the attach button. Each server row has a switch labelled with the server's name. Its tooltip says “The agent can use this server” when on, and “Hidden from the agent” when off. The change takes effect on the agent's next step.
2. Or in Settings: “AI settings”, then the “MCP” tab, then the “Enabled” checkbox on that server's row.
A row shows “off”, “connecting…”, its tool count (“1 tool” when there is one, otherwise the count with “tools”), “failed”, or “needs sign-in”. A failed or sign-in row shows its message on hover. A server that is off is not offered to the agent, so its tools are missing for it.

## Add an MCP server
Settings, then “MCP”, then “Add server”. Pick a preset in “Preset” (for example “Custom” or “You.com (free, no key)”), or use the “Form” tab or the “Paste JSON” tab. Fill it in, then click “Add server”. Secret values are typed into the form's value fields, never into the chat.

## Edit, restart, read the logs, or remove a server
Settings, then “MCP”. Each row has “Edit”, “Restart”, “Logs” and “Remove”. Changes are saved with “Save server”. “Logs” shows the last lines the server printed, redacted.

## Add a provider and its models
Settings, then “Models”, then “Providers”, then “Add provider”: choose a preset or “Blank provider”. In the provider editor: “Headers” (“Add header”), then “Models” (“Fetch models” to read the list from the provider, or “Add custom model”), then “Save provider”. “Delete provider” removes it. Its API key is typed in the editor and stored in the secret store (the OS keychain or credential manager, or the opt-in file store where configured). It is never shown again.

Each model row shows “Fetched” or “Custom”. A fetched model came from the provider's list; a custom model was added or edited by hand. Model ids are edited inline in the row: editing a fetched model's id turns it “Custom”, and refreshes then leave it alone. Renaming the default model keeps the default on it, under its new id.

Fetched models refresh themselves at most once a day: the check runs at launch and while Watt is running (hourly, and when the window is focused or comes back into view). A refresh adds new provider models and updates existing fetched ones, and removes fetched models the provider no longer lists; custom models stay. If the default model is removed that way, the default switches to the first remaining model on the same provider, else to the first model on any provider, else to none. When a refresh removes models, a “Models refreshed” toast names up to three removed models (and how many more when there are more); click it to open Settings on the “Models” tab. If a provider's refresh fails, or returns an empty list, that provider is left unchanged and the refresh is retried at the next check; the daily timestamp only advances when every provider that can be fetched succeeds (a provider with no model-list URL, or a needed key or header secret missing, is skipped). “Fetch models” in the editor does the same update for that one provider by hand, and its note names any models it removed.

## Change the default model
Settings, then “Models”, then “Default model”: choose the “Model”, and then a “Variant” if the model has one. “None (mock agent)” turns the agent off. The choice is used for new messages. `/model provider/model[#variant]` switches it from the message box. Editing the default model's id in its provider editor keeps the default on it, under the new id.

## Change the context limit
Settings, then “Models”, then “Global context limit”: type the “Tokens” value. Empty means no limit. “Clear” removes it.

Under it, “Compact older context automatically” is on by default and saves as soon as you change it. When the context nears the model's limit, older messages are summarised in the background and the chat carries on with the summary; the loader reads “Compacting chat...” while a step waits for it, and the transcript notes “Older context was compacted into a summary.” If a compaction fails, a message explains why and offers “Retry compaction”; sending a message instead continues with older context left out of requests to make room. With the box off, older context is only trimmed out of requests, never rewritten. The `state` skill's `Automatic compaction: on|off` line shows the saved setting.

## Approvals
Settings, then “Approvals”:
- “Mode”: “Manual” asks for every command. “Regex rules” lets the “Allow rules” and “Deny rules” decide. A deny rule wins over an allow rule.
- “When I deny a call”: “Keep working” sends the agent an error for that call and it carries on. “Stop” ends the turn. Saved as soon as you change it.
- “Remote shells”: “Treat SSH and nested shells like local” is off by default, so allow rules ask in those shells. Applies when you save approvals.
- “Let the agent integrate shells without asking” is off by default. Saved as soon as you change it.
- “Mode”, the rules and “Remote shells” save with “Save approvals” (“Undo changes” discards draft edits). “Try a command” and “Check” test the saved settings without running anything.
Approve-all is the approval chip above (manual or bypass). Approval cards in the chat show “Approve (Enter)” and “Deny (Esc)”; an approval toast shows “Approve”, “Deny” and “Show”.
An approval card names the terminal it is for (a `Terminal 1 · title` form), even in a single-terminal chat. Approve-all follows the terminal tab in front (the shell on top): another shell's commands still ask (see “Remote shells”).

## Skills
Settings, then “Skills”:
- “Skill folders”: “Add folder” opens the sheet “Add skill folder”, where “Browse…” opens a folder picker. Each row has “Edit” and “Remove”; “Reset to defaults” restores the default folders. The “watt config” folder is locked.
- “Loading a skill”: “Ask first” shows a card before a skill loads the first time in a turn. “Don't ask” loads it with no card. Each skill row has its own select: “Global default” (with the current global level in parentheses), “Ask first” or “Don't ask”; its “Use” checkbox switches it off.
- The built-in “watt” skill is listed with the tag “Built in”. It has no switch and no select: “Always available”.
- Relative skill folders are read from the folder of the chat's default (first) terminal, not the terminal named on a call.
- “Warnings” at the bottom lists skills that were skipped, and why.

## Limits
Settings, then “Limits”: “Model calls per turn”, “Polling calls per turn”, “Commands per turn” and “Wait time per turn (minutes)”. Each is checked as it is typed. “Unlimited” removes the model-call cap after a confirm (“Turn on unlimited model calls?”, with “Turn on unlimited”); the other limits still apply.

## Terminal tab
Settings, then “Terminal”:
- “Hide command separators and agent labels in the terminal” (a checkbox).
- “Queued messages”: “Send them together, at the agent's next step (default)” or “Send them one at a time, one per step”. A message typed while the agent works goes in at its next step; one it does not take is sent when the turn ends.
- “New terminals are visible to the agent” (a checkbox): “Off: a new tab is private to you until you assign it. On: new tabs join the current chat automatically.” Applies at once, saved in UI state, not in settings.json.
- “Reasoning”, under “How reasoning blocks show in the agent”: “Collapsed”, “Auto” or “Expanded”. A reasoning block's header reads “Reasoning” while it streams, then “Thought for” the seconds; the activity line under the reply reads “Thinking” while the agent is thinking. Reasoning is kept with the reply: it is still there after a reload or after switching conversation. For supported providers, Watt can also replay provider reasoning to the same endpoint and model, including after a reload; the visible copy is redacted. Older conversations may lack replay data. Stored reasoning without timings just reads “Thought”.
- “Suggested prompts”: “Suggest follow-up prompts after each reply”.
- “Notifications”: notify when the agent is done or needs the user while Watt is in the background.
- “Developer”: “Enable the layout inspector”.

## Conversations
- New conversation: the “New conversation” icon in the agent panel header. It starts a new conversation in the shown chat; the old one stays in “Conversation history”.
- New chat (“New chat” in the transcript header) is different: another chat beside this one, each with its own transcript, conversation and terminals. Switching chats keeps the other chat's work. A background approval, question, or compaction needing attention raises an “Approval needed”, “Question waiting”, “Compaction failed”, or “Compacting chat” toast naming the chat (click it to open), and an OS notification while Watt is unfocused for approvals and questions. A chat with a running turn cannot close (“Stop its turn first”); the last chat cannot close (“The last chat cannot be closed.”).
- A page reload re-adopts the backend chats and tabs. An app restart starts clean, with one main tab and one main chat. After a reload, an extra chat whose transcript was never loaded opens empty until it is reopened from “Conversation history”.
- `/fork` copies the conversation to a new one and switches to it. `/compact` summarizes it into a new one; the old one stays in history. `/btw <question>` asks a side question that is not stored.

## Terminals and chats
- Up to 20 tabs. “+” or Ctrl+Shift+T (Cmd on macOS) opens one; click a tab or press Ctrl+Tab / Ctrl+Shift+Tab to move between tabs; “×” or Ctrl+Shift+W (Cmd on macOS) closes one, never the last tab (“The last terminal cannot be closed.”). A new tab is private to the user until assigned, unless “New terminals are visible to the agent” is on.
- Right-click a tab for its menu: “Make visible to agent” (or “Move to this chat” for another chat's terminal, “Hide from agent” for a visible one), then “Restart” (only for an exited shell; disabled for a live one), “Dismiss signal” (only with a signal), then “Close” (disabled for the last tab). Restart and close are refused while the tab's chat turn is busy.
- A tab signal is orange attention (“needs your answer”), blue idle (“agent finished”) or red error (“agent error”, a failed tool call). Clicking the tab mutes attention; “Dismiss signal” clears it. Signals also clear when the chat answers, on a tool result, at turn end, and on owner change, restart or close.
- Commands the agent runs with run_command are kept out of the local shell history (zsh, bash and PowerShell, in memory and in the history file). Commands you type yourself stay in history, including the same text typed right after an agent command. This does not cover `su` / `sudo -i`, a shell on another machine (ssh or a container), `send_keys` lines, keys the agent types into a running program, an agent command that writes the history file itself (`history -a` / `history -w`), or, in PowerShell, a command that continues onto a later line, or, in bash, a shell ended by SIGTERM/SIGHUP before the last line can be cleaned up.
- The tabs a chat sees are that chat's terminals only. Each chat has its own transcript, conversation and terminals; images and skills follow the shown chat. The shell tools and the six file tools take a `terminal` argument naming the terminal; the default is the chat's first terminal. Each file call reads or writes in the named terminal's project folder, but project instructions, skills, environment notes and the saved working directory still come from the default terminal. File results are not tagged with a terminal.

## Terminal, chat and tab menus
- Right-click in the terminal: “Copy” with a selection, “Paste” when the terminal accepts paste, “Select all”, “Find in terminal”, “Clear terminal” at an idle prompt off the alternate screen while the agent is not running a turn, and “Scroll to bottom”.
- Right-click in the chat: “Copy”, “Copy message” on a message, “Select all”, “Find in chat”, plus “Copy code”, “Copy input”, “Copy output”, “Copy JSON” and “Copy link” on the matching part. A text field's menu has “Cut”, “Copy”, “Paste” and “Select all”; a chip has “Copy value”.
- Right-click a terminal tab: the assignment (“Make visible to agent” / “Move to this chat” / “Hide from agent”), “Restart” (only for an exited shell), “Dismiss signal” (only with a signal), and “Close” (not the last tab).

## Shortcuts
- Ctrl+, (Cmd+,): open “AI settings”.
- Ctrl+F: find in the focus zone when focus is not in the terminal; Ctrl+Shift+F: find in the terminal (in the terminal on Windows/Linux, Ctrl+F goes to the shell). On macOS use Cmd+F and Cmd+Shift+F; Cmd+F also finds in the terminal when focus is there.
- Cmd+K on macOS, Ctrl+Shift+K on Windows/Linux: clear the terminal scrollback at an idle prompt.
- Ctrl+= , Ctrl+- and Ctrl+0: zoom in, out and reset.
- Shift+Tab in the message box: flip approve-all.
- Ctrl+Shift+T: new terminal (never past 20). Ctrl+Shift+W: close the active terminal (never the last one). Ctrl+Tab / Ctrl+Shift+Tab: next / previous terminal. In the chat strip, Arrow keys, Home and End move between chats.

## Attachments and images
Image thumbnails, in the message box and in sent messages, open a full-size view. Close it with the “Close image” button, Esc, or a click outside the image. If the file is gone the view says “Full image unavailable.” Text-file chips do not open anything.

## Where the config lives
The `Config folder` and `Data folder` lines of `state` give the paths. Settings are in settings.json in the config folder. You cannot read that file: ask the user to open Settings to see or change it. `state` also says whether “New terminals are visible to the agent”. It does not list the tabs or the chats: use `list_terminals` for the terminals this chat can see.
