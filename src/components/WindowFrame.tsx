import { isTauri } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { useEffect, useState } from 'react';
import type { MouseEvent, ReactNode } from 'react';
import wattMark from '../assets/watt-mark.png';
import { IS_MAC } from '../lib/platform';

const EDGES = [
  ['north', 'North'], ['south', 'South'], ['east', 'East'], ['west', 'West'],
  ['north-east', 'NorthEast'], ['north-west', 'NorthWest'],
  ['south-east', 'SouthEast'], ['south-west', 'SouthWest'],
] as const;

/** Native window operations are unavailable in browser previews. */
function windowAction(action: (win: ReturnType<typeof getCurrentWindow>) => Promise<unknown>): void {
  if (!isTauri()) return;
  void action(getCurrentWindow()).catch((error: unknown) => console.error('Window action failed:', error));
}

export function WindowFrame({ children, mac = IS_MAC }: { children: ReactNode; mac?: boolean }) {
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    if (!isTauri()) return;
    const win = getCurrentWindow();
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const refresh = () => {
      void win.isMaximized().then((value) => {
        if (!disposed) setMaximized(value);
      }).catch((error: unknown) => console.error('Window state failed:', error));
    };
    refresh();
    void win.onResized(refresh).then((stop) => {
      if (disposed) stop();
      else unlisten = stop;
    }).catch((error: unknown) => console.error('Window resize listener failed:', error));
    return () => { disposed = true; unlisten?.(); };
  }, []);

  const drag = (event: MouseEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    windowAction((win) => event.detail === 2 ? win.toggleMaximize() : win.startDragging());
  };
  const controls = {
    minimize: { label: 'Minimize', run: () => windowAction((win) => win.minimize()) },
    maximize: { label: maximized ? 'Restore' : 'Maximize', run: () => windowAction((win) => win.toggleMaximize()) },
    close: { label: 'Close window', run: () => windowAction((win) => win.close()) },
  };
  const order: (keyof typeof controls)[] = mac ? ['close', 'minimize', 'maximize'] : ['minimize', 'maximize', 'close'];

  return (
    <div className={`window-frame${maximized ? ' is-maximized' : ''}`}>
      <header className={`window-bar${mac ? ' is-mac' : ''}`}>
        <div className="window-drag" onMouseDown={drag}>
          <img src={wattMark} alt="" draggable={false} />
          <span className="window-brand">WATT</span>
          <span className="window-caption">TERMINAL</span>
          <span className="window-bar-rule" aria-hidden="true" />
        </div>
        <div className="window-controls">
          {order.map((name) => (
            <button key={name} type="button" className={`window-control window-${name}`}
              aria-label={controls[name].label} data-tip={controls[name].label} onClick={controls[name].run}>
              <svg viewBox="0 0 16 16" aria-hidden="true">
                {name === 'minimize' ? <path d="M3 8h10" /> : name === 'close' ? <path d="M4 4l8 8M12 4l-8 8" />
                  : maximized ? <path d="M5 5V3h8v8h-2M3 5h8v8H3z" /> : <path d="M3 3h10v10H3z" />}
              </svg>
            </button>
          ))}
        </div>
      </header>
      {children}
      {!maximized && EDGES.map(([name, direction]) => (
        <div key={name} className={`window-resize is-${name}`} aria-hidden="true"
          onMouseDown={(event) => {
            if (event.button === 0) windowAction((win) => win.startResizeDragging(direction));
          }} />
      ))}
    </div>
  );
}
