import { describe, expect, it } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { WindowFrame } from './WindowFrame';

describe('WindowFrame', () => {
  it('renders named window controls, its content, and all resize edges', () => {
    const html = renderToStaticMarkup(<WindowFrame mac={false}><main>Workspace</main></WindowFrame>);
    expect(html).toContain('aria-label="Minimize"');
    expect(html).toContain('aria-label="Maximize"');
    expect(html).toContain('aria-label="Close window"');
    expect(html).toContain('<main>Workspace</main>');
    expect(html.match(/class="window-resize /g)).toHaveLength(8);
  });

  it('marks macOS chrome for left-side controls', () => {
    const html = renderToStaticMarkup(<WindowFrame mac>Workspace</WindowFrame>);
    expect(html).toContain('window-bar is-mac');
    expect(html.indexOf('aria-label="Close window"')).toBeLessThan(html.indexOf('aria-label="Minimize"'));
    expect(html.indexOf('aria-label="Minimize"')).toBeLessThan(html.indexOf('aria-label="Maximize"'));
  });
});
