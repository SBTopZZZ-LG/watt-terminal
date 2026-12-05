// Per-terminal tab signals: the agent needs the user (attention, flashing orange), the agent finished
// (idle, blue), or a tool call failed (error, red). Pure: the TabManager and the App reduce events into these,
// and TabStrip renders them. Attention wins over error; idle only fills an empty tab.

export type TabSignal =
  | { kind: 'attention'; chat: string; callId: string; muted: boolean }
  | { kind: 'error'; chat: string }
  | { kind: 'idle'; chat: string };

export type TabSignalKind = TabSignal['kind'];

/** Attention for (chat, callId). The same pair keeps the current signal (and its mute); anything else replaces it. */
export function raiseAttention(cur: TabSignal | null, chat: string, callId: string): TabSignal {
  if (cur?.kind === 'attention' && cur.chat === chat && cur.callId === callId) {
    return cur;
  }
  return { kind: 'attention', chat, callId, muted: false };
}

/** Error for a chat. Never downgrades an attention, whatever chat it is for. */
export function raiseError(cur: TabSignal | null, chat: string): TabSignal {
  if (cur?.kind === 'attention') {
    return cur;
  }
  return { kind: 'error', chat };
}

/** Idle for a chat. Only fills an empty tab; error and attention survive. */
export function raiseIdle(cur: TabSignal | null, chat: string): TabSignal {
  if (cur === null) {
    return { kind: 'idle', chat };
  }
  return cur;
}

/** Clears an attention for the chat (and the call, when given). Error and idle survive. */
export function clearAttention(cur: TabSignal | null, chat: string, callId?: string): TabSignal | null {
  if (cur?.kind === 'attention' && cur.chat === chat && (callId === undefined || cur.callId === callId)) {
    return null;
  }
  return cur;
}

/** The turn ended: attention for the chat goes, error and idle survive. */
export function afterDone(cur: TabSignal | null, chat: string): TabSignal | null {
  if (cur?.kind === 'attention' && cur.chat === chat) {
    return null;
  }
  return cur;
}

/** A tab click: attention mutes, error and idle clear. */
export function acknowledge(cur: TabSignal | null): TabSignal | null {
  if (cur === null) {
    return null;
  }
  if (cur.kind === 'attention') {
    return cur.muted ? cur : { ...cur, muted: true };
  }
  return null;
}

/** The words a tab's title and aria label use for its signal. */
export function signalWords(s: TabSignal): string {
  switch (s.kind) {
    case 'attention':
      return 'needs your answer';
    case 'error':
      return 'agent error';
    case 'idle':
      return 'agent finished';
  }
}

/** Clears any signal of the chat (a send, a new conversation, a close). */
export function clearChat(cur: TabSignal | null, chat: string): TabSignal | null {
  if (cur !== null && cur.chat === chat) {
    return null;
  }
  return cur;
}
