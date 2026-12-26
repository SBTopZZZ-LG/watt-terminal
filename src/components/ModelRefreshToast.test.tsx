import { describe, expect, it } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { ModelRefreshToast } from './ModelRefreshToast';
import type { RemovedModel } from '../lib/types';

const NOOP = () => undefined;
const removed: RemovedModel[] = [
  { provider_id: 'acme', model_id: 'gone/one' },
  { provider_id: 'acme', model_id: 'gone/two' },
];

describe('ModelRefreshToast', () => {
  it('is a clickable button naming the removed models', () => {
    const out = renderToStaticMarkup(<ModelRefreshToast removed={removed} onOpen={NOOP} />);
    expect(out).toContain('<button type="button" class="model-refresh-toast" aria-live="polite">');
    expect(out).toContain('<span class="model-refresh-toast-title">Models refreshed</span>');
    expect(out).toContain('<span class="model-refresh-toast-text">Removed: acme/gone/one, acme/gone/two</span>');
  });

  it('truncates a long removed list', () => {
    const many: RemovedModel[] = ['a', 'b', 'c', 'd', 'e'].map((model_id) => ({ provider_id: 'acme', model_id }));
    const out = renderToStaticMarkup(<ModelRefreshToast removed={many} onOpen={NOOP} />);
    expect(out).toContain('Removed: acme/a, acme/b, acme/c and 2 more');
  });

  it('renders nothing when nothing was removed', () => {
    expect(renderToStaticMarkup(<ModelRefreshToast removed={[]} onOpen={NOOP} />)).toBe('');
  });
});
