import { describe, expect, it } from 'vitest';
import {
  backgroundAttention,
  CHAT_SWITCH_PENDING,
  CHAT_SWITCH_SIDE_BUSY,
  CHAT_SWITCH_SWITCHING,
  chatBadges,
  chatCloseRefusal,
  chatLabel,
  chatSwitchRefusal,
  chatsResetByDelete,
  emptyRecord,
  nextActiveAfterClose,
  placeChat,
  reduceBackgroundEvent,
  releaseChat,
  restoredChatOrder,
  restoredChats,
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
    expect(chatBadges(r)).toEqual({ busy: false, compacting: false, approval: false, question: false });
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

  it('tracks compaction for a hidden chat, and a turn ending does not clear it', () => {
    const running = reduceBackgroundEvent(busyRecord(), { type: 'compaction', phase: 'running' }, 2);
    expect(running.transcript.compaction).toBe('running');
    expect(chatBadges(running).compacting).toBe(true);
    expect(chatBadges(running).busy).toBe(true);
    const waiting = reduceBackgroundEvent(running, { type: 'compaction', phase: 'waiting' }, 3);
    expect(waiting.transcript.compaction).toBe('waiting');
    const afterDone = reduceBackgroundEvent(waiting, { type: 'done' }, 4);
    expect(afterDone.transcript.compaction).toBe('waiting');
    const failed = reduceBackgroundEvent(afterDone, { type: 'compaction', phase: 'failed', message: 'timed out' }, 5);
    expect(failed.transcript.compaction).toBe('failed');
    expect(failed.transcript.items[failed.transcript.items.length - 1]).toEqual({ id: 2, kind: 'compaction_failed', message: 'timed out' });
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

  it('prioritises approval > question > failed compaction > compaction, naming the chat by slot', () => {
    const compaction = (phase: string, message?: string): WireEvent =>
      ({ type: 'compaction', phase, ...(message !== undefined ? { message } : {}) }) as WireEvent;
    const rec = (events: WireEvent[]): ChatRecord =>
      events.reduce((r, ev, i) => reduceBackgroundEvent(r, ev, i + 1), emptyRecord());
    const map = new Map<string, ChatRecord>([
      ['c2', rec([compaction('running')])],
      ['c3', rec([compaction('failed', 'timed out')])],
      ['c4', rec([question('q4')])],
    ]);
    expect(backgroundAttention(['main', 'c2', 'c3', 'c4'], map, 'main')).toEqual({ chatId: 'c4', label: 'Chat 4', kind: 'question' });
    map.delete('c4');
    expect(backgroundAttention(['main', 'c2', 'c3'], map, 'main')).toEqual({ chatId: 'c3', label: 'Chat 3', kind: 'compaction_failed' });
    map.delete('c3');
    expect(backgroundAttention(['main', 'c2'], map, 'main')).toEqual({ chatId: 'c2', label: 'Chat 2', kind: 'compaction' });
    map.set('c5', rec([approval('a5')]));
    expect(backgroundAttention(['main', 'c2', 'c5'], map, 'main')).toEqual({ chatId: 'c5', label: 'Chat 3', kind: 'approval' });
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

  it('seeds running and failed compaction phases from ChatInfo', () => {
    const { records } = restoredChats([
      { id: 'main', conversation_id: 'ses_main', compaction: null },
      { id: 'c2', conversation_id: 'ses_two', compaction: { phase: 'running' } },
      { id: 'c3', conversation_id: 'ses_three', compaction: { phase: 'failed', message: 'Summarizer timed out.' } },
    ]);
    expect(records.get('main')!.transcript.compaction).toBeNull();
    expect(records.get('c2')!.transcript.compaction).toBe('running');
    expect(records.get('c2')!.transcript.items).toEqual([]);
    expect(records.get('c3')!.transcript.compaction).toBe('failed');
    expect(records.get('c3')!.transcript.items).toEqual([{ id: 1, kind: 'compaction_failed', message: 'Summarizer timed out.' }]);
  });
});

describe('chatsResetByDelete', () => {
  it('resets hidden chats in resetIds to emptyRecord and leaves the rest and the input map untouched', () => {
    const main = busyRecord();
    const c2 = busyRecord();
    const c3 = busyRecord();
    const records = new Map<string, ChatRecord>([['main', main], ['c2', c2], ['c3', c3]]);
    const result = chatsResetByDelete(records, ['c2'], 'main');
    expect(result.shownReset).toBe(false);
    expect(result.records).not.toBe(records);
    expect(result.records.size).toBe(3);
    expect(result.records.get('main')).toBe(main);
    expect(result.records.get('c3')).toBe(c3);
    expect(result.records.get('c2')).toEqual(emptyRecord());
    expect(records.get('c2')).toBe(c2);
  });

  it('flags the shown chat as reset without changing its record here', () => {
    const main = busyRecord();
    const c2 = busyRecord();
    const records = new Map<string, ChatRecord>([['main', main], ['c2', c2]]);
    const result = chatsResetByDelete(records, ['main'], 'main');
    expect(result.shownReset).toBe(true);
    expect(result.records.get('main')).toBe(main);
    expect(result.records.get('c2')).toBe(c2);
  });

  it('handles a delete that resets several chats, and one that resets none', () => {
    const records = new Map<string, ChatRecord>([['main', busyRecord()], ['c2', busyRecord()], ['c3', busyRecord()]]);
    const all = chatsResetByDelete(records, ['main', 'c2', 'c3', 'unknown'], 'main');
    expect(all.shownReset).toBe(true);
    expect(all.records.size).toBe(3);
    expect(all.records.get('c2')).toEqual(emptyRecord());
    expect(all.records.get('c3')).toEqual(emptyRecord());
    const none = chatsResetByDelete(records, [], 'main');
    expect(none.shownReset).toBe(false);
    expect(none.records.get('main')).toBe(records.get('main'));
    expect(none.records.get('c2')).toBe(records.get('c2'));
  });
});
