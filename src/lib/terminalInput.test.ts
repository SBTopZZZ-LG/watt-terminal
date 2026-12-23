import { describe, expect, it } from 'vitest';
import pkg from '@xterm/headless';
import { routeTerminalInput } from './terminalInput';

describe('terminal input routing', () => {
  it('forwards xterm cursor reports from a hidden terminal to its own session', async () => {
    const terminal = new pkg.Terminal({ cols: 80, rows: 24 });
    const sent: Array<[string, string]> = [];
    terminal.onData((data) => {
      if (routeTerminalInput(data, false, false)) sent.push(['hidden', data]);
    });
    await new Promise<void>((resolve) => terminal.write('\x1b[5;12H\x1b[6n', resolve));
    expect(sent).toEqual([['hidden', '\x1b[5;12R']]);
    terminal.dispose();
  });

  it('allows replies while keyboard control is elsewhere', () => {
    for (const reply of ['\x1b[?1;2c', '\x1b[0n', '\x1b[?25;1$y', '\x1b[8;24;80t', '\x1b[I', '\x1b]11;rgb:0000/0000/0000\x1b\\', '\x1b[1;1R\x1b[O']) {
      expect(routeTerminalInput(reply, false, false)).toBe(true);
    }
  });

  it('only forwards ordinary input from the active terminal with keyboard control', () => {
    for (const input of ['hello', '\x1b[A', '\x1b[31m', '\x1b[1;1Rhello', '\x1b]0;title\x07']) {
      expect(routeTerminalInput(input, false, true)).toBe(false);
      expect(routeTerminalInput(input, true, false)).toBe(false);
      expect(routeTerminalInput(input, true, true)).toBe(true);
    }
  });
});
