import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import type { TranscriptItem } from '../lib/transcript';
import type { ThinkingMode } from '../lib/types';
import { ThinkingBlock, ThinkingModeContext } from './ThinkingBlock';
// @ts-expect-error type error without @types/node package
import { readFileSync } from 'node:fs';

type ThinkingItem = Extract<TranscriptItem, { kind: 'thinking' }>;

const streaming: ThinkingItem = { id: 1, kind: 'thinking', text: 'Weighing <b>options</b>', streaming: true, startedAt: 0 };
const ended: ThinkingItem = { id: 1, kind: 'thinking', text: 'Done.', streaming: false, startedAt: 1000, endedAt: 5000 };

function html(item: ThinkingItem, mode: ThinkingMode): string {
  return renderToStaticMarkup(
    <ThinkingModeContext.Provider value={mode}>
      <ThinkingBlock item={item} />
    </ThinkingModeContext.Provider>,
  );
}

describe('ThinkingBlock', () => {
  it('keeps normal weight through blue, then makes longer thinking progressively heavier', () => {
    const css = readFileSync(new URL('../App.css', import.meta.url), 'utf8') as string;
    const keyframes = css.match(/@keyframes reasoning-tone\s*\{([\s\S]*?)\n\}/)?.[1] ?? '';
    expect(keyframes).toMatch(/33%\s*\{[^}]*font-weight:\s*400/);
    expect(keyframes).toMatch(/33\.01%\s*\{[^}]*font-weight:\s*500/);
    expect(keyframes).toMatch(/100%\s*\{[^}]*font-weight:\s*600/);
    expect(css).toMatch(/\.thinking\.has-tone,\s*\.agent-activity-row\.has-tone\s*\{\s*animation:\s*reasoning-tone/);
  });
  it('resumes the elapsed tone after mounting a still-streaming background chat', () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(45_000);
      expect(html({ ...streaming, startedAt: 10_000 }, 'auto')).toContain('animation-delay:-35000ms;animation-play-state:running');
    } finally { vi.useRealTimers(); }
  });

  it('freezes the completed tone at the end time rather than the time it is rendered', () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(100_000);
      expect(html({ ...ended, startedAt: 1_000, endedAt: 61_000 }, 'auto')).toContain('animation-delay:-60000ms;animation-play-state:paused');
    } finally { vi.useRealTimers(); }
  });
  it('auto while streaming: open, with the static Reasoning label and no spinner', () => {
    const out = html(streaming, 'auto');
    expect(out).toContain('aria-expanded="true"');
    expect(out).not.toContain('braille-spinner');
    expect(out).toContain('Reasoning');
    expect(out).not.toContain('inert');
  });

  it('text is escaped plain text, not markup', () => {
    const out = html(streaming, 'auto');
    expect(out).toContain('Weighing &lt;b&gt;options&lt;/b&gt;');
    expect(out).not.toContain('<b>');
  });

  it('collapsed while streaming: closed and inert, with Reasoning and no spinner', () => {
    const out = html(streaming, 'collapsed');
    expect(out).toContain('aria-expanded="false"');
    expect(out).toContain('inert=""');
    expect(out).toContain('Reasoning');
    expect(out).not.toContain('braille-spinner');
  });

  it('after the reasoning ends: the duration label and no spinner', () => {
    const out = html(ended, 'auto');
    expect(out).toContain('Thought for 4s');
    expect(out).toContain('aria-expanded="false"');
    expect(out).not.toContain('braille-spinner');
  });

  it('expanded stays open after the end', () => {
    const out = html(ended, 'expanded');
    expect(out).toContain('aria-expanded="true"');
    expect(out).not.toContain('inert');
    expect(out).toContain('Done.');
  });
});
