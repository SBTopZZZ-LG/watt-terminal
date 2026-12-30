import { describe, expect, it, vi } from 'vitest';
import {
  backgroundAttention,
  CHAT_SWITCH_PENDING,
  CHAT_SWITCH_SIDE_BUSY,
  CHAT_SWITCH_SWITCHING,
  chatBadges,
  chatCloseRefusal,
  chatLabel,
  chatSelection,
  chatSwitchRefusal,
  emptyRecord,
  nextActiveAfterClose,
  placeChat,
  reduceBackgroundEvent,
  releaseChat,
  restoredChatOrder,
  restoredChats,
  selectChatFromStrip,
} from './chats';
import type { ChatRecord } from './chats';
import { transcriptReducer } from './transcript';
import type { WireEvent } from './types';
import type { QueuedMessage } from './messageQueue';

/** A record whose turn is running: one message sent, not yet done. */
function busyRecord(): ChatRecord {
  const transcript = transcriptReducer(emptyRecord().transcript, { type: 'user_sent', clientId: 1, text: 'go' });
  return { ...emptyRecord(), transcript };
}

function queued(id: number, text: string): QueuedMessage {
  return { id, text, attachments: [] };
}

describe('emptyRecord', () => {
  it('is a chat with no conversation, nothing queued, nothing waiting', () => {
    const r = emptyRecord();
    expect(r.conversationId).toBeNull();
    expect(r.queue).toEqual([]);
    expect(r.agentReq).toBeNull();
    expect(r.transcript.items).toEqual([]);
    expect(chatBadges(r)).toEqual({ busy: false, approval: false, question: false });
  });
});

describe('reduceBackgroundEvent: transcript', () => {
  it('puts an agent event into the chat\'s own transcript', () => {
    const r = reduceBackgroundEvent(emptyRecord(), { type: 'text', text: 'hello' } as WireEvent, 1);
    expect(r.transcript.items.map((i) => i.kind)).toEqual(['agent']);
  });

  it('ends the turn on done, and the badge goes idle', () => {
    const running = busyRecord();
    expect(chatBadges(running).busy).toBe(true);
    const finished = reduceBackgroundEvent(running, { type: 'done' }, 2);
    expect(chatBadges(finished).busy).toBe(false);
  });

  it('shows a pending approval as the approval badge', () => {
    const ev = { type: 'approval_request', call_id: 'a1', name: 'run_command', text: 'ls' } as WireEvent;
    expect(chatBadges(reduceBackgroundEvent(busyRecord(), ev, 2)).approval).toBe(true);
  });

  it('shows a waiting question as the question badge', () => {
    const ev = { type: 'question_request', call_id: 'q1', questions: [] } as WireEvent;
    expect(chatBadges(reduceBackgroundEvent(busyRecord(), ev, 2)).question).toBe(true);
  });

  it('leaves a session event (the terminal\'s own) alone', () => {
    const r = emptyRecord();
    expect(reduceBackgroundEvent(r, { type: 'levels', levels: [] } as unknown as WireEvent, 1)).toBe(r);
  });
});

describe('reduceBackgroundEvent: queue and request', () => {
  it('takes the steered rows out of the queue when the turn injects them', () => {
    const r = { ...busyRecord(), queue: [queued(1, 'a'), queued(2, 'b')] };
    const next = reduceBackgroundEvent(r, { type: 'steer_injected', ids: [1], text: 'a', attachments: [] }, 2);
    expect(next.queue.map((q) => q.id)).toEqual([2]);
  });

  it('makes a steer the turn did not take a plain queued message again', () => {
    const steered: QueuedMessage = { ...queued(1, 'a'), steered: true };
    const next = reduceBackgroundEvent({ ...emptyRecord(), queue: [steered] }, { type: 'steer_returned', ids: [1] }, 2);
    expect(next.queue).toHaveLength(1);
    expect(next.queue[0].steered).toBeFalsy();
  });

  it('sets the shell request from integration_request asking, and closes it on done', () => {
    const asked = reduceBackgroundEvent(emptyRecord(), { type: 'integration_request', call_id: 'c1', phase: 'asking', label: 'bash' }, 1);
    expect(asked.agentReq).toEqual({ kind: 'asking', callId: 'c1', label: 'bash' });
    const ended = reduceBackgroundEvent(asked, { type: 'done' }, 2);
    expect(ended.agentReq).toBeNull();
  });
});

describe('backgroundAttention', () => {
  const approval = (callId: string): WireEvent =>
    ({ type: 'approval_request', call_id: callId, name: 'run_command', text: 'ls' }) as WireEvent;
  const question = (callId: string): WireEvent =>
    ({ type: 'question_request', call_id: callId, questions: [] }) as WireEvent;
  const records = (entries: Array<[string, WireEvent]>): Map<string, ChatRecord> =>
    new Map(entries.map(([id, ev]) => [id, reduceBackgroundEvent(busyRecord(), ev, 2)]));

  it('is null when no background chat waits', () => {
    expect(backgroundAttention(['main', 'c2'], records([]), 'main')).toBeNull();
    expect(backgroundAttention(['main', 'c2'], records([['c2', approval('a1')]]), 'c2')).toBeNull();
  });

  it('ignores the shown chat, even with an approval waiting', () => {
    const r = records([
      ['main', approval('a0')],
      ['c2', question('q1')],
    ]);
    expect(backgroundAttention(['main', 'c2'], r, 'main')).toEqual({ chatId: 'c2', label: 'Chat 2', kind: 'question' });
  });

  it('names the first approval in order, skipping the shown chat', () => {
    const r = records([
      ['c2', question('q1')],
      ['c3', approval('a3')],
      ['c4', approval('a4')],
    ]);
    expect(backgroundAttention(['main', 'c2', 'c3', 'c4'], r, 'main')).toEqual({
      chatId: 'c3',
      label: 'Chat 3',
      kind: 'approval',
    });
  });

  it('prefers any approval over an earlier question', () => {
    const r = records([
      ['c2', question('q1')],
      ['c3', approval('a3')],
    ]);
    expect(backgroundAttention(['main', 'c2', 'c3'], r, 'main')?.kind).toBe('approval');
  });

  it('falls back to the first question when no approval waits', () => {
    const r = records([
      ['c2', question('q1')],
      ['c3', question('q3')],
    ]);
    expect(backgroundAttention(['main', 'c2', 'c3'], r, 'main')).toEqual({ chatId: 'c2', label: 'Chat 2', kind: 'question' });
  });

  it('skips null slots (a closed chat\'s freed number) and numbers by slot', () => {
    const r = records([
      ['c3', approval('a3')],
      ['c4', question('q4')],
    ]);
    expect(backgroundAttention(['main', null, 'c3', 'c4'], r, 'main')).toEqual({ chatId: 'c3', label: 'Chat 3', kind: 'approval' });
    expect(backgroundAttention(['main', null, null], r, 'main')).toBeNull();
  });
});

describe('chatLabel', () => {
  const order = ['main', 'c2', 'c3'];

  it('numbers chats by creation order, main first', () => {
    expect(chatLabel(order, 'main')).toBe('Chat 1');
    expect(chatLabel(order, 'c3')).toBe('Chat 3');
  });

  it('falls back to a plain name for an unknown id', () => {
    expect(chatLabel(order, 'nope')).toBe('Chat');
  });

  it('numbers by slot when there are null holes from closed chats', () => {
    const slots = ['main', null, 'c3'];
    expect(chatLabel(slots, 'main')).toBe('Chat 1');
    expect(chatLabel(slots, 'c3')).toBe('Chat 3');
    expect(chatLabel(slots, 'c2')).toBe('Chat');
  });
});

describe('placeChat / releaseChat', () => {
  it('appends when no slot is free, main first', () => {
    expect(placeChat(['main'], 'c2')).toEqual(['main', 'c2']);
    expect(placeChat(['main', 'c2'], 'c3')).toEqual(['main', 'c2', 'c3']);
  });

  it('reuses Chat 2 after it closes, even with Chat 3 present, and survivors keep their numbers', () => {
    let slots = placeChat(placeChat(['main'], 'c2'), 'c3');
    slots = releaseChat(slots, 'c2');
    expect(slots).toEqual(['main', null, 'c3']);
    expect(chatLabel(slots, 'c3')).toBe('Chat 3');
    slots = placeChat(slots, 'c4');
    expect(slots).toEqual(['main', 'c4', 'c3']);
    expect(chatLabel(slots, 'c4')).toBe('Chat 2');
    expect(chatLabel(slots, 'c3')).toBe('Chat 3');
    expect(chatLabel(slots, 'main')).toBe('Chat 1');
  });

  it('uses the lowest free slot when several are free', () => {
    const slots = placeChat(['main', null, 'c3', null], 'c4');
    expect(slots).toEqual(['main', 'c4', 'c3', null]);
    expect(placeChat(slots, 'c5')).toEqual(['main', 'c4', 'c3', 'c5']);
  });

  it('never reuses slot 0 (main / Chat 1)', () => {
    expect(placeChat([null, 'c2'], 'c3')).toEqual([null, 'c2', 'c3']);
    expect(chatLabel(placeChat([null, 'c2'], 'c3'), 'c3')).toBe('Chat 3');
  });

  it('keeps survivors in place when a middle chat closes', () => {
    const slots = releaseChat(['main', 'c2', 'c3', 'c4'], 'c3');
    expect(slots).toEqual(['main', 'c2', null, 'c4']);
    expect(chatLabel(slots, 'c4')).toBe('Chat 4');
    expect(chatLabel(slots, 'c2')).toBe('Chat 2');
  });

  it('leaves the slots unchanged for an unknown release, and does not mutate its input', () => {
    const slots = ['main', 'c2'];
    expect(releaseChat(slots, 'nope')).toEqual(['main', 'c2']);
    const placed = placeChat(slots, 'c3');
    const released = releaseChat(slots, 'c2');
    expect(slots).toEqual(['main', 'c2']);
    expect(placed).not.toBe(slots);
    expect(released).not.toBe(slots);
  });

  it('repeats the reuse over a close/new sequence', () => {
    let slots: (string | null)[] = ['main'];
    slots = placeChat(slots, 'c2'); // Chat 2
    slots = placeChat(slots, 'c3'); // Chat 3
    slots = releaseChat(slots, 'c2'); // Chat 2 free
    slots = placeChat(slots, 'c4'); // Chat 2 again
    slots = releaseChat(slots, 'c4'); // Chat 2 free again
    slots = placeChat(slots, 'c5'); // Chat 2 again
    expect(slots).toEqual(['main', 'c5', 'c3']);
    expect(chatLabel(slots, 'c5')).toBe('Chat 2');
    expect(chatLabel(slots, 'c3')).toBe('Chat 3');
  });
});

describe('nextActiveAfterClose', () => {
  it('moves to the right neighbour, else the left one', () => {
    expect(nextActiveAfterClose(['main', 'c2', 'c3'], 'c2')).toBe('c3');
    expect(nextActiveAfterClose(['main', 'c2', 'c3'], 'c3')).toBe('c2');
  });

  it('is null when no other chat is left, or the id is unknown', () => {
    expect(nextActiveAfterClose(['main'], 'main')).toBeNull();
    expect(nextActiveAfterClose(['main', 'c2'], 'zz')).toBeNull();
  });
});

describe('chatSwitchRefusal', () => {
  const calm = { sideBusy: false, switching: false, pending: false };

  it('allows a switch when nothing is in flight (a running turn does not block it)', () => {
    expect(chatSwitchRefusal(calm)).toBeNull();
  });

  it('refuses while a side command, a conversation switch, or a send is in flight', () => {
    expect(chatSwitchRefusal({ ...calm, sideBusy: true })).toBe(CHAT_SWITCH_SIDE_BUSY);
    expect(chatSwitchRefusal({ ...calm, switching: true })).toBe(CHAT_SWITCH_SWITCHING);
    expect(chatSwitchRefusal({ ...calm, pending: true })).toBe(CHAT_SWITCH_PENDING);
  });
});

describe('chat selection', () => {
  const idle = { sideBusy: false, switching: false, pending: false };

  it('accepts a different chat only when switching is allowed', () => {
    expect(chatSelection('a', 'b', idle)).toEqual({ kind: 'switch' });
    expect(chatSelection('a', 'b', { ...idle, sideBusy: true })).toEqual({ kind: 'refused', reason: CHAT_SWITCH_SIDE_BUSY });
    expect(chatSelection('a', 'b', { ...idle, switching: true })).toEqual({ kind: 'refused', reason: CHAT_SWITCH_SWITCHING });
    expect(chatSelection('a', 'b', { ...idle, pending: true })).toEqual({ kind: 'refused', reason: CHAT_SWITCH_PENDING });
  });

  it('accepts the current chat even when a different chat is blocked', () => {
    expect(chatSelection('a', 'a', { sideBusy: true, switching: true, pending: true })).toEqual({ kind: 'current' });
  });

  it('exits fullscreen only after the selection is accepted', () => {
    const calls: string[] = [];
    const exit = vi.fn(() => { calls.push('exit'); });
    const refused = vi.fn((id: string) => { calls.push(id); return false; });
    selectChatFromStrip('b', true, refused, exit);
    expect(calls).toEqual(['b']);
    expect(exit).not.toHaveBeenCalled();
    const accepted = vi.fn((id: string) => { calls.push(id); return true; });
    selectChatFromStrip('a', true, accepted, exit);
    expect(calls).toEqual(['b', 'a', 'exit']);
    selectChatFromStrip('b', false, accepted, exit);
    expect(exit).toHaveBeenCalledTimes(1);
  });
});

describe('chatCloseRefusal', () => {
  it('never closes the last chat', () => {
    expect(chatCloseRefusal('Chat 1', { count: 1, busy: false })).toBe('The last chat cannot be closed.');
  });

  it('refuses a busy chat, naming it', () => {
    expect(chatCloseRefusal('Chat 2', { count: 2, busy: true })).toBe('Chat 2 is busy. Stop its turn first, then close it.');
  });

  it('allows an idle chat when others exist', () => {
    expect(chatCloseRefusal('Chat 2', { count: 2, busy: false })).toBeNull();
  });
});

describe('restoredChatOrder', () => {
  it('puts main first, then cN by number', () => {
    expect(restoredChatOrder(['c10', 'main', 'c2', 'c1'])).toEqual(['main', 'c1', 'c2', 'c10']);
  });

  it('handles the small cases', () => {
    expect(restoredChatOrder(['c2', 'main'])).toEqual(['main', 'c2']);
    expect(restoredChatOrder([])).toEqual([]);
    expect(restoredChatOrder(['main'])).toEqual(['main']);
  });

  it('keeps non-cN ids after the numbered ones in input order', () => {
    expect(restoredChatOrder(['x', 'c1', 'main', 'y'])).toEqual(['main', 'c1', 'x', 'y']);
  });
});

describe('restoredChats', () => {
  it('seeds nothing from an empty list', () => {
    const { order, records } = restoredChats([]);
    expect(order).toEqual([]);
    expect(records.size).toBe(0);
  });

  it('orders the chats and seeds each record with the live conversation id', () => {
    const { order, records } = restoredChats([
      { id: 'c10', conversation_id: 'ses_ten' },
      { id: 'main', conversation_id: 'ses_main' },
      { id: 'c2', conversation_id: 'ses_two' },
    ]);
    expect(order).toEqual(['main', 'c2', 'c10']);
    expect(records.get('c2')!.conversationId).toBe('ses_two');
    expect(records.get('c2')!.transcript.items).toEqual([]);
    expect(records.get('main')!.conversationId).toBe('ses_main');
  });
});
