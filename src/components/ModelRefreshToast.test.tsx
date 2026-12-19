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
  it('is a clickable button naming the removed models, docked left', () => {
    const out = renderToStaticMarkup(<ModelRefreshToast removed={removed} dock="left" onOpen={NOOP} />);
    expect(out).toContain('<button type="button" class="model-refresh-toast dock-left" aria-live="polite">');
    expect(out).toContain('<span class="model-refresh-toast-title">Models refreshed</span>');
    expect(out).toContain('<span class="model-refresh-toast-text">Removed: acme/gone/one, acme/gone/two</span>');
  });

  it('docks right', () => {
    const out = renderToStaticMarkup(<ModelRefreshToast removed={removed} dock="right" onOpen={NOOP} />);
    expect(out).toContain('model-refresh-toast dock-right');
  });

  it('truncates a long removed list', () => {
    const many: RemovedModel[] = ['a', 'b', 'c', 'd', 'e'].map((model_id) => ({ provider_id: 'acme', model_id }));
    const out = renderToStaticMarkup(<ModelRefreshToast removed={many} dock="right" onOpen={NOOP} />);
    expect(out).toContain('Removed: acme/a, acme/b, acme/c and 2 more');
  });

  it('renders nothing when nothing was removed', () => {
    expect(renderToStaticMarkup(<ModelRefreshToast removed={[]} dock="left" onOpen={NOOP} />)).toBe('');
  });
});
