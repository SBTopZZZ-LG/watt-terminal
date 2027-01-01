import type { Dock } from '../lib/panelLayout';

import type { BackgroundAttention } from '../lib/chats';

interface BackgroundAttentionToastProps {
  label: string;
  kind: BackgroundAttention['kind'];
  dock: Dock;
  onOpen(): void;
}

/** The heading of each attention kind. */
const TITLES: Record<BackgroundAttention['kind'], string> = {
  approval: 'Approval needed',
  question: 'Question waiting',
  compaction_failed: 'Compaction failed',
  compaction: 'Compacting chat',
};

/**
 * The background-chat toast: a fixed overlay shown while a chat that is not shown waits for the user (an approval,
 * a question, or a compaction needing attention). Clicking it shows that chat. The toast is the in-app path while Watt
 * has focus; the desktop notification only fires when it does not (see App handleBackground).
 */
export function BackgroundAttentionToast({ label, kind, dock, onOpen }: BackgroundAttentionToastProps) {
  return (
    <button type="button" className={`background-attention dock-${dock} kind-${kind}`} aria-live="polite" data-tip={`Show ${label}`} onClick={onOpen}>
      <span className="background-attention-title">{TITLES[kind]}</span>
      <span className="background-attention-label">{label}</span>
    </button>
  );
}
