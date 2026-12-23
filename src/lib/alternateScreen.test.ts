import { expect, it } from 'vitest';
import pkg from '@xterm/headless';
import { trackAlternateScreen } from './alternateScreen';

it('tracks alternate screen changes while a terminal is hidden', async () => {
  const terminal = new pkg.Terminal({ cols: 80, rows: 24, allowProposedApi: true });
  const states: boolean[] = [];
  const sub = trackAlternateScreen(terminal.buffer, (active) => states.push(active));
  const write = (data: string) => new Promise<void>((resolve) => terminal.write(data, resolve));
  await write('\x1b[?1049h');
  await write('\x1b[?1049l');
  expect(states).toEqual([false, true, false]);
  sub.dispose();
  terminal.dispose();
});
