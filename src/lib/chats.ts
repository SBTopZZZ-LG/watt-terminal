// The agent panel's chats as pure rules: what a chat keeps while another one is shown, how an event for a chat that is not
// shown reduces into its record, the badges the strip shows, the names, and the chat a close moves to. The App holds the
// shown chat's state and swaps it with a record when the user switches (see App.tsx switchChat).

import { agentRequestAfter } from './integrate';
import type { AgentRequest } from './integrate';
import { removeInjected, unsteer } from './messageQueue';
import type { QueuedMessage } from './messageQueue';
import { isSessionEvent } from './tabState';
import { neighbourAfterClose } from './tabStrip';
import { EMPTY_TRANSCRIPT, firstPendingApproval, isBusy, transcriptReducer } from './transcript';
import type { Transcript } from './transcript';
import type { AgentEvent, ChatInfo, WireEvent } from './types';

/**
 * What one chat keeps while another one is shown: its transcript, its conversation, its queued messages, a question or an
 * integration request still waiting, and the approve-all flags (the backend holds them per chat; kept so they show at once).
 * Not kept, on purpose: the suggestions (dropped on a switch; saved ones come back through the conversation), the draft (keyed
 * per chat, see App), and the queue's ids (they are unique across chats already).
 */
export interface ChatRecord {
  transcript: Transcript;
  conversationId: string | null;
  queue: QueuedMessage[];
  agentReq: AgentRequest | null;
  autoApprove: boolean;
  autoSuspended: boolean;
}

/** A chat with no conversation yet: an empty transcript, nothing queued, nothing waiting. */
export function emptyRecord(): ChatRecord {
  return {
    transcript: EMPTY_TRANSCRIPT,
    conversationId: null,
    queue: [],
    agentReq: null,
    autoApprove: false,
    autoSuspended: false,
  };
}

/**
 * The record of a chat that is not shown, after one of its events. The same reduction the shown chat gets (App's handleEvent):
 * agent events go through transcriptReducer; a steer moves the queue; the request for the shell and the end of a turn update
 * the request. `terminal` is the title of the terminal an approval names (the caller reads the registry). Session events are
 * the terminal's own, not the chat's, so they leave the record as it is.
 */
export function reduceBackgroundEvent(record: ChatRecord, ev: WireEvent, at: number, terminal: string | null = null): ChatRecord {
  if (isSessionEvent(ev)) {
    return record;
  }
  switch (ev.type) {
    case 'integration_request':
      return { ...record, agentReq: agentRequestAfter(record.agentReq, ev) };
    case 'done':
      return {
        ...record,
        agentReq: agentRequestAfter(record.agentReq, ev),
        transcript: transcriptReducer(record.transcript, { type: 'agent_event', event: ev, at }),
      };
    case 'steer_injected':
      // The turn took these: their rows leave the queue, and the transcript shows them at that step (as the shown chat does).
      return {
        ...record,
        queue: removeInjected(record.queue, ev.ids),
        transcript: transcriptReducer(record.transcript, { type: 'agent_event', event: ev, at }),
      };
    case 'steer_returned':
      return { ...record, queue: unsteer(record.queue, ev.ids) };
    case 'approval_request':
      return {
        ...record,
        transcript: transcriptReducer(record.transcript, { type: 'agent_event', event: ev, at, terminal: terminal ?? undefined }),
      };
    default:
      return { ...record, transcript: transcriptReducer(record.transcript, { type: 'agent_event', event: ev, at }) };
  }
}

/** What the strip shows for a chat: busy (a turn runs), compacting, approval and question. */
export interface ChatBadges {
  busy: boolean;
  compacting: boolean;
  approval: boolean;
  question: boolean;
}

/** A background chat needing attention, for the attention toast. */
export interface BackgroundAttention {
  chatId: string;
  label: string;
  kind: 'approval' | 'question' | 'compaction_failed' | 'compaction';
}

/** The order in which attention kinds win, across every hidden chat: approval > question > failed compaction > compaction. */
const ATTENTION_RANK: Record<BackgroundAttention['kind'], number> = {
  approval: 0,
  question: 1,
  compaction_failed: 2,
  compaction: 3,
};

/**
 * The background chat the toast names: the first non-shown chat in `slots` by attention priority — approval, then
 * question, then a failed compaction, then a running/waiting compaction; ties go to the earliest slot. Null slots (a
 * closed chat's freed number) are skipped. Null when no background chat needs attention. The shown chat's own cards
 * have their toasts already, so it is never named.
 */
export function backgroundAttention(
  slots: readonly (string | null)[],
  records: ReadonlyMap<string, ChatRecord>,
  shown: string,
): BackgroundAttention | null {
  let best: BackgroundAttention | null = null;
  for (const id of slots) {
    if (id === null || id === shown) {
      continue;
    }
    const record = records.get(id);
    if (record === undefined) {
      continue;
    }
    const badges = chatBadges(record);
    let kind: BackgroundAttention['kind'] | null = null;
    if (badges.approval) {
      kind = 'approval';
    } else if (badges.question) {
      kind = 'question';
    } else if (record.transcript.compaction === 'failed') {
      kind = 'compaction_failed';
    } else if (badges.compacting) {
      kind = 'compaction';
    }
    if (kind !== null && (best === null || ATTENTION_RANK[kind] < ATTENTION_RANK[best.kind])) {
      best = { chatId: id, label: chatLabel(slots, id), kind };
    }
  }
  return best;
}

/** The badges of a chat, from its transcript. The same reads as the App's busy, approval and question flags. */
export function chatBadges(record: Pick<ChatRecord, 'transcript'>): ChatBadges {
  return {
    busy: isBusy(record.transcript),
    compacting: record.transcript.compaction === 'running' || record.transcript.compaction === 'waiting',
    approval: firstPendingApproval(record.transcript) !== null,
    question: record.transcript.items.some((i) => i.kind === 'question' && i.state === 'pending'),
  };
}

/**
 * "Chat N": N is the chat's slot in `slots` (index + 1; `main` first in slot 0). Slots are the display numbers, not the
 * backend ids: a closed chat's slot is freed (`null`, see releaseChat) and the next new chat reuses the lowest free
 * slot (see placeChat), while every chat that stays keeps its slot and so its name.
 */
export function chatLabel(slots: readonly (string | null)[], id: string): string {
  const at = slots.indexOf(id);
  return at === -1 ? 'Chat' : `Chat ${at + 1}`;
}

/**
 * The slots with `id` placed in the lowest free (`null`) slot from index 1 on, else appended. Slot 0 is reserved for
 * main (Chat 1) and is never reused. Returns a new array; `slots` is unchanged.
 */
export function placeChat(slots: readonly (string | null)[], id: string): (string | null)[] {
  const at = slots.indexOf(null, 1);
  if (at === -1) {
    return [...slots, id];
  }
  const next = [...slots];
  next[at] = id;
  return next;
}

/**
 * The slots with `id`'s slot freed (`null`), so the next new chat can reuse that number. The other chats keep their
 * slots and numbers. Returns a new array; `slots` is unchanged. An unknown id leaves the slots as they were.
 */
export function releaseChat(slots: readonly (string | null)[], id: string): (string | null)[] {
  const at = slots.indexOf(id);
  if (at === -1) {
    return [...slots];
  }
  const next = [...slots];
  next[at] = null;
  return next;
}

/** The chat shown after `closedId` closes: its right neighbour in `ids` (the strip's order), else its left one. Null when none is left. */
export function nextActiveAfterClose(ids: readonly string[], closedId: string): string | null {
  return neighbourAfterClose(ids, closedId);
}

/** What stops a switch of the shown chat now (its text is kept by the caller), or null when it may switch. */
export interface ChatSwitchState {
  /** A side command runs in the shown chat (`/btw`, `/compact`, ...): its answer would land in the chat switched to. */
  sideBusy: boolean;
  /** An open or a new conversation is in flight (the App's `switching` ref). */
  switching: boolean;
  /** A send, a queued message, or a command is in flight in the shown chat: its result would land in the chat switched to. */
  pending: boolean;
}

export const CHAT_SWITCH_SIDE_BUSY = 'A side command is still running. Wait for it to finish, or stop it first.';
export const CHAT_SWITCH_SWITCHING = 'A conversation is already being opened or cleared. Try again in a moment.';
export const CHAT_SWITCH_PENDING = 'A message is still being sent. Try the chat again in a moment.';

export function chatSwitchRefusal(s: ChatSwitchState): string | null {
  if (s.sideBusy) {
    return CHAT_SWITCH_SIDE_BUSY;
  }
  if (s.switching) {
    return CHAT_SWITCH_SWITCHING;
  }
  if (s.pending) {
    return CHAT_SWITCH_PENDING;
  }
  return null;
}

/** Why a chat cannot close now (the last one never closes; a busy one is refused by the backend too), or null when it can. */
export function chatCloseRefusal(label: string, s: { count: number; busy: boolean }): string | null {
  if (s.count <= 1) {
    return 'The last chat cannot be closed.';
  }
  if (s.busy) {
    return `${label} is busy. Stop its turn first, then close it.`;
  }
  return null;
}

/** One chat a reloaded page re-adopts: its id, the backend's live conversation id, and any active compaction. */
export type RestoredChat = Pick<ChatInfo, 'id' | 'conversation_id' | 'compaction'>;

/** The synthetic compaction event that seeds a restored chat's transcript from `list_chats`, or null when idle. */
export function restoredCompactionEvent(info: Pick<RestoredChat, 'compaction'>): Extract<AgentEvent, { type: 'compaction' }> | null {
  const c = info.compaction;
  if (c === undefined || c === null) {
    return null;
  }
  return c.phase === 'running'
    ? { type: 'compaction', phase: 'running' }
    : { type: 'compaction', phase: 'failed', message: c.message };
}

/** A restored chat's transcript seeded with its compaction phase (running, or failed with its message and retry item). */
export function restoredCompactionTranscript(info: Pick<RestoredChat, 'compaction'>): Transcript {
  const event = restoredCompactionEvent(info);
  return event === null ? EMPTY_TRANSCRIPT : transcriptReducer(EMPTY_TRANSCRIPT, { type: 'agent_event', event });
}

/**
 * The order a reloaded page shows the backend's chats in: main first when live, then cN by their number (creation
 * order), then any other ids in the order given. The backend lists chats by id text, where c10 sorts before c2.
 */
export function restoredChatOrder(ids: readonly string[]): string[] {
  const rest = ids.filter((id) => id !== 'main');
  const numbered: Array<{ id: string; n: number }> = [];
  const others: string[] = [];
  for (const id of rest) {
    const m = /^c(\d+)$/.exec(id);
    if (m !== null) {
      numbered.push({ id, n: Number(m[1]) });
    } else {
      others.push(id);
    }
  }
  // Array.prototype.sort is stable: equal keys keep their input order.
  numbered.sort((a, b) => a.n - b.n);
  const ordered = [...numbered.map((e) => e.id), ...others];
  return ids.includes('main') ? ['main', ...ordered] : ordered;
}

/** The order and the seeded records a reloaded page takes from the backend's list_chats (see restoredChatOrder). */
export function restoredChats(infos: readonly RestoredChat[]): { order: string[]; records: Map<string, ChatRecord> } {
  const order = restoredChatOrder(infos.map((i) => i.id));
  const records = new Map<string, ChatRecord>();
  for (const info of infos) {
    records.set(info.id, { ...emptyRecord(), conversationId: info.conversation_id, transcript: restoredCompactionTranscript(info) });
  }
  return { order, records };
}

/**
 * Applies the `reset_chats` of a saved-conversation delete to the hidden chats' records. `shownReset` says the shown chat's
 * live conversation was reset (its own state is reset by the caller); every other chat in `resetIds` gets an empty record,
 * since a deleted live conversation was replaced by a new one on the backend. Other records are untouched, and no record
 * is dropped. Returns a new map without changing `records`.
 */
export function chatsResetByDelete(
  records: ReadonlyMap<string, ChatRecord>,
  resetIds: readonly string[],
  shown: string,
): { shownReset: boolean; records: Map<string, ChatRecord> } {
  const next = new Map(records);
  let shownReset = false;
  for (const id of resetIds) {
    if (id === shown) {
      shownReset = true;
    } else if (next.has(id)) {
      next.set(id, emptyRecord());
    }
  }
  return { shownReset, records: next };
}
