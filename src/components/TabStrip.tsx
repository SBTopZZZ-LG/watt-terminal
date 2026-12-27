import { useEffect, useRef, useSyncExternalStore } from 'react';
import type { KeyboardEvent, MouseEvent, WheelEvent } from 'react';
import { borderActive } from '../lib/agentControl';
import { effectiveState } from '../lib/inputState';
import { signalWords } from '../lib/tabSignal';
import { nextTabId } from '../lib/tabKeys';
import { tabs } from '../lib/tabManager';
import type { TabController } from '../lib/tab';
import { chatLabel } from '../lib/chats';
import { isOwnedByChat, TAB_LIMIT_MESSAGE, tabLimitReached } from '../lib/tabStrip';

/** A click or a press on a tab, the "+" or a "×" keeps the focus where it was: the terminal keeps the keys. */
function keepFocus(e: MouseEvent): void {
  e.preventDefault();
}

function focusTab(id: string): void {
  document.querySelector<HTMLElement>(`[data-tab-id="${id}"]`)?.focus();
}

function newTab(visibleToAgent: boolean, chatId: string): void {
  void tabs.createTab(visibleToAgent, chatId).then((tab) => {
    if (tab !== null) {
      void tab.fitToContainer();
      tab.focus();
    }
  });
}

function closeTab(id: string): void {
  void tabs.close(id).then((closed) => {
    if (closed) {
      tabs.active?.focus();
    }
  });
}

interface TabButtonProps {
  tab: TabController;
  selected: boolean;
  canClose: boolean;
  /** The active chat: a dot marks a terminal visible to it. */
  chatId: string;
  /** The chats by slot: slot index + 1 is the chat's display number, `null` a closed chat's freed slot (see chats.ts). */
  chatSlots: readonly (string | null)[];
  onKeyDown: (e: KeyboardEvent<HTMLButtonElement>, id: string) => void;
}

function TabButton({ tab, selected, canClose, chatId, chatSlots, onKeyDown }: TabButtonProps) {
  const s = useSyncExternalStore(tab.subscribe, tab.getSnapshot);
  const label = tabs.label(tab.id) ?? '';
  const ended = effectiveState(s.input) === 'exited';
  const visible = isOwnedByChat(s.owner, chatId);
  // A terminal another chat sees: a muted dot, with that chat's name. An owner that is not a chat made here is not named.
  const otherName = s.owner !== null && !visible && chatSlots.includes(s.owner) ? chatLabel(chatSlots, s.owner) : null;
  // The agent holds this terminal's shell (its turn runs a command here, or it is about to): the tab pulses.
  const controlling = borderActive(s.agentControl);
  const signal = s.signal;
  const signalCls = signal === null ? null : `term-tab-signal is-${signal.kind}${signal.kind === 'attention' && signal.muted ? ' is-muted' : ''}`;
  const baseTitle = visible ? `${label} (visible to the agent)` : label;
  const title = signal === null ? baseTitle : `${baseTitle} · ${signalWords(signal)}`;
  const cls = ['term-tab', selected ? 'is-active' : '', ended ? 'is-ended' : ''].filter((c) => c !== '').join(' ');
  return (
    <div className="term-tab-cell">
      <button
        type="button"
        role="tab"
        aria-selected={selected}
        tabIndex={selected ? 0 : -1}
        data-tab-id={tab.id}
        className={cls}
        data-tip={title}
        {...(signal === null ? {} : { 'aria-label': `${baseTitle}, ${signalWords(signal)}` })}
        onMouseDown={keepFocus}
        onClick={() => {
          // A click acknowledges the tab's signal (attention mutes; error and idle clear). Arrow keys never do.
          tabs.acknowledgeSignal(tab.id);
          tabs.setActive(tab.id);
          tab.focus();
        }}
        onKeyDown={(e) => onKeyDown(e, tab.id)}
      >
        {visible && <span className="term-tab-dot" aria-hidden="true" />}
        {otherName !== null && <span className="term-tab-dot is-other" aria-hidden="true" data-tip={`Visible to ${otherName}`} />}
        {controlling && <span className="term-tab-control" aria-hidden="true" />}
        <span className="term-tab-label">{label}</span>
        {signalCls !== null && <span className={signalCls} aria-hidden="true" />}
        {ended && <span className="term-tab-ended">ended</span>}
      </button>
      {canClose && (
        <button
          type="button"
          className="term-tab-close"
          aria-label={`Close ${label}`}
          data-tip="Close terminal"
          onMouseDown={keepFocus}
          onClick={() => closeTab(tab.id)}
        >
          ×
        </button>
      )}
    </div>
  );
}

export interface TabStripProps {
  /** The new-tabs setting: a terminal made with "+" joins the chat at once. */
  newTabsVisible: boolean;
  /** The active chat. Its visible terminals get the dot, and "+" assigns to it. */
  chatId: string;
  /** The chats by slot (`null` for a closed chat's freed number): a terminal another chat sees is named by it. */
  chatSlots: readonly (string | null)[];
}

/**
 * The terminal tabs, above the terminals. Each tab shows its title. A dot marks a terminal the chat can see, a pulse one the
 * agent is using; an ended one is dimmed. "+" makes a terminal (aria-disabled at the limit). Arrow keys, Home and End move
 * between tabs, as the WAI-ARIA tabs pattern gives them. A vertical wheel scrolls the row sideways. Right-click (or the Menu
 * key) opens the tab's menu (see ContextMenu.tsx).
 */
export function TabStrip({ newTabsVisible, chatId, chatSlots }: TabStripProps) {
  const { ids, activeId } = useSyncExternalStore(tabs.subscribeStore, tabs.getSnapshot);
  const scroller = useRef<HTMLDivElement>(null);
  const full = tabLimitReached(ids.length);

  // The active tab is kept in view when it changes: a new tab, a switch, a key move.
  useEffect(() => {
    scroller.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [activeId]);

  // The active tab's title arrives late and widens it, and the scroller itself resizes (window, panel): keep it in view.
  useEffect(() => {
    if (typeof ResizeObserver === 'undefined') {
      return;
    }
    const scroll = (el: HTMLElement | null) => {
      el?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
    };
    const ro = new ResizeObserver(() => scroll(scroller.current));
    if (scroller.current !== null) {
      ro.observe(scroller.current);
    }
    const active = scroller.current?.querySelector<HTMLElement>('[aria-selected="true"]') ?? null;
    if (active !== null) {
      ro.observe(active);
    }
    return () => ro.disconnect();
  }, [activeId]);

  const onWheel = (e: WheelEvent<HTMLDivElement>) => {
    if (scroller.current !== null && Math.abs(e.deltaY) >= Math.abs(e.deltaX)) {
      scroller.current.scrollLeft += e.deltaY;
    }
  };

  const onKeyDown = (e: KeyboardEvent<HTMLButtonElement>, id: string) => {
    const next = nextTabId(ids, id, e.key);
    if (next === null) {
      return;
    }
    e.preventDefault();
    tabs.setActive(next);
    focusTab(next);
  };

  return (
    <div className="term-tabs">
      <div className="term-tabs-scroll" role="tablist" aria-label="Terminals" ref={scroller} onWheel={onWheel}>
        {ids.map((id) => {
          const tab = tabs.get(id);
          return tab === undefined ? null : (
            <TabButton key={id} tab={tab} selected={id === activeId} canClose={ids.length > 1} chatId={chatId} chatSlots={chatSlots} onKeyDown={onKeyDown} />
          );
        })}
      </div>
      <button
        type="button"
        className={`term-tab-add${full ? ' is-disabled' : ''}`}
        aria-label="New terminal"
        aria-disabled={full}
        data-tip={full ? TAB_LIMIT_MESSAGE : 'New terminal'}
        onMouseDown={keepFocus}
        onClick={() => {
          if (!full) {
            newTab(newTabsVisible, chatId);
          }
        }}
      >
        +
      </button>
    </div>
  );
}
