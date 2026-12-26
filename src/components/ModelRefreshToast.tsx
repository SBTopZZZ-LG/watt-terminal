import { modelRefreshToast } from '../lib/modelRefresh';
import type { RemovedModel } from '../lib/types';

interface ModelRefreshToastProps {
  removed: RemovedModel[];
  onOpen(): void;
}

/**
 * The "Models refreshed" toast: a clickable overlay shown when a model refresh removed models. Clicking it
 * opens Settings on the Models tab. It never takes focus on its own; it dismisses itself after a timeout in App.
 */
export function ModelRefreshToast({ removed, onOpen }: ModelRefreshToastProps) {
  const toast = modelRefreshToast(removed);
  if (toast === null) {
    return null;
  }
  return (
    <button type="button" className="model-refresh-toast" aria-live="polite" onClick={onOpen}>
      <span className="model-refresh-toast-title">{toast.title}</span>
      <span className="model-refresh-toast-text">{toast.text}</span>
    </button>
  );
}
