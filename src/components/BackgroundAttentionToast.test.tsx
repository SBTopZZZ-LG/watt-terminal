import { describe, expect, it } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { BackgroundAttentionToast } from './BackgroundAttentionToast';
import type { BackgroundAttention } from '../lib/chats';

const KINDS: Array<[BackgroundAttention['kind'], string]> = [
  ['approval', 'Approval needed'],
  ['question', 'Question waiting'],
  ['compaction_failed', 'Compaction failed'],
  ['compaction', 'Compacting chat'],
];

describe('BackgroundAttentionToast', () => {
  it('names the chat and gives each attention kind its title and class', () => {
    for (const [kind, title] of KINDS) {
      const html = renderToStaticMarkup(
        <BackgroundAttentionToast label="Chat 3" kind={kind} dock="right" onOpen={() => {}} />,
      );
      expect(html).toContain(`class="background-attention dock-right kind-${kind}"`);
      expect(html).toContain('aria-live="polite"');
      expect(html).toContain('data-tip="Show Chat 3"');
      expect(html).toContain(`<span class="background-attention-title">${title}</span>`);
      expect(html).toContain('<span class="background-attention-label">Chat 3</span>');
    }
  });
});
