// The per-terminal tab signals: raise, clear and acknowledge rules, and priority (attention wins, idle fills only
// an empty tab).

import { describe, expect, it } from 'vitest';
import { acknowledge, afterDone, clearAttention, clearChat, raiseAttention, raiseError, raiseIdle, signalWords } from './tabSignal';
import type { TabSignal } from './tabSignal';

const ATTENTION: TabSignal = { kind: 'attention', chat: 'main', callId: 'a1', muted: false };
const MUTED: TabSignal = { kind: 'attention', chat: 'main', callId: 'a1', muted: true };
const ERROR: TabSignal = { kind: 'error', chat: 'main' };
const IDLE: TabSignal = { kind: 'idle', chat: 'main' };

describe('raiseAttention', () => {
  it('raises attention on an empty tab', () => {
    expect(raiseAttention(null, 'main', 'a1')).toEqual({ kind: 'attention', chat: 'main', callId: 'a1', muted: false });
  });

  it('keeps the current signal for the same chat and call (mute included)', () => {
    expect(raiseAttention(ATTENTION, 'main', 'a1')).toBe(ATTENTION);
    expect(raiseAttention(MUTED, 'main', 'a1')).toBe(MUTED);
  });

  it('replaces any signal for a new call, a new chat, or another kind', () => {
    expect(raiseAttention(ATTENTION, 'main', 'a2')).toEqual({ kind: 'attention', chat: 'main', callId: 'a2', muted: false });
    expect(raiseAttention(ATTENTION, 'c2', 'a1')).toEqual({ kind: 'attention', chat: 'c2', callId: 'a1', muted: false });
    expect(raiseAttention(ERROR, 'main', 'a1')).toEqual({ kind: 'attention', chat: 'main', callId: 'a1', muted: false });
    expect(raiseAttention(IDLE, 'main', 'a1')).toEqual({ kind: 'attention', chat: 'main', callId: 'a1', muted: false });
  });
});

describe('raiseError', () => {
  it('raises error on an empty or idle tab', () => {
    expect(raiseError(null, 'main')).toEqual(ERROR);
    expect(raiseError(IDLE, 'main')).toEqual(ERROR);
  });

  it('never downgrades an attention, whatever chat it is for', () => {
    expect(raiseError(ATTENTION, 'main')).toBe(ATTENTION);
    expect(raiseError(ATTENTION, 'c2')).toBe(ATTENTION);
    expect(raiseError(MUTED, 'main')).toBe(MUTED);
  });

  it('replaces an error, even for another chat', () => {
    expect(raiseError(ERROR, 'c2')).toEqual({ kind: 'error', chat: 'c2' });
  });
});

describe('raiseIdle', () => {
  it('fills only an empty tab', () => {
    expect(raiseIdle(null, 'main')).toEqual(IDLE);
  });

  it('leaves every signal alone', () => {
    expect(raiseIdle(ATTENTION, 'main')).toBe(ATTENTION);
    expect(raiseIdle(ERROR, 'main')).toBe(ERROR);
    expect(raiseIdle(IDLE, 'main')).toBe(IDLE);
    expect(raiseIdle(ERROR, 'c2')).toBe(ERROR);
  });
});

describe('clearAttention', () => {
  it('clears attention of the chat, by call when one is given', () => {
    expect(clearAttention(ATTENTION, 'main')).toBeNull();
    expect(clearAttention(ATTENTION, 'main', 'a1')).toBeNull();
    expect(clearAttention(ATTENTION, 'main', 'a2')).toBe(ATTENTION);
    expect(clearAttention(ATTENTION, 'c2')).toBe(ATTENTION);
  });

  it('leaves error and idle alone, and null alone', () => {
    expect(clearAttention(ERROR, 'main')).toBe(ERROR);
    expect(clearAttention(IDLE, 'main')).toBe(IDLE);
    expect(clearAttention(null, 'main')).toBeNull();
  });
});

describe('afterDone', () => {
  it('clears attention of the chat; error and idle survive', () => {
    expect(afterDone(ATTENTION, 'main')).toBeNull();
    expect(afterDone(ATTENTION, 'c2')).toBe(ATTENTION);
    expect(afterDone(ERROR, 'main')).toBe(ERROR);
    expect(afterDone(IDLE, 'main')).toBe(IDLE);
    expect(afterDone(null, 'main')).toBeNull();
  });
});

describe('acknowledge', () => {
  it('mutes attention, and keeps an already muted one', () => {
    expect(acknowledge(ATTENTION)).toEqual({ ...ATTENTION, muted: true });
    expect(acknowledge(MUTED)).toBe(MUTED);
  });

  it('clears error, idle and null', () => {
    expect(acknowledge(ERROR)).toBeNull();
    expect(acknowledge(IDLE)).toBeNull();
    expect(acknowledge(null)).toBeNull();
  });
});

describe('signalWords', () => {
  it('names each kind for the tab title', () => {
    expect(signalWords(ATTENTION)).toBe('needs your answer');
    expect(signalWords(ERROR)).toBe('agent error');
    expect(signalWords(IDLE)).toBe('agent finished');
  });
});

describe('clearChat', () => {
  it('clears any signal of the chat, and leaves the others', () => {
    expect(clearChat(ATTENTION, 'main')).toBeNull();
    expect(clearChat(ERROR, 'main')).toBeNull();
    expect(clearChat(IDLE, 'main')).toBeNull();
    expect(clearChat(ATTENTION, 'c2')).toBe(ATTENTION);
    expect(clearChat(null, 'main')).toBeNull();
  });
});
