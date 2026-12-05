import type { Dock } from '../lib/panelLayout';

interface BackgroundAttentionToastProps {
  label: string;
  kind: 'approval' | 'question';
  dock: Dock;
  onOpen(): void;
}

/**
 * The background-chat toast: a fixed overlay shown while a chat that is not shown waits for the user (an approval or
 * a question). Clicking it shows that chat. The toast is the in-app path while Watt has focus; the desktop
 * notification only fires when it does not (see App handleBackground).
 */
export function BackgroundAttentionToast({ label, kind, dock, onOpen }: BackgroundAttentionToastProps) {
  return (
    <button type="button" className={`background-attention dock-${dock} kind-${kind}`} aria-live="polite" data-tip={`Show ${label}`} onClick={onOpen}>
      <span className="background-attention-title">{kind === 'approval' ? 'Approval needed' : 'Question waiting'}</span>
      <span className="background-attention-label">{label}</span>
    </button>
  );
}
