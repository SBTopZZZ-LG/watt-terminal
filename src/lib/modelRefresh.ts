// Pure helpers for the all-provider model-list refresh (refresh_models_if_due): the removed-models list as shown in
// the toast and the manual-fetch note. Nothing here calls the backend or the DOM.

import type { RemovedModel } from './types';

/** How many removed model names the toast names before it counts the rest. */
export const REMOVED_MODELS_LIMIT = 3;

/** How long the "Models refreshed" toast stays up, in ms. */
export const MODEL_REFRESH_TOAST_MS = 10_000;

/** How often the app re-checks whether a daily model refresh is due, in ms (the backend enforces the day). */
export const MODEL_REFRESH_CHECK_MS = 3_600_000;

/** One removed model as a short label: `provider/model`, never a bare id that another provider may share. */
export function removedModelLabel(removed: RemovedModel): string {
  return `${removed.provider_id}/${removed.model_id}`;
}

/**
 * The removed models as one truncated list: `a, b, c` up to REMOVED_MODELS_LIMIT names, then `and N more`.
 * Empty when nothing was removed.
 */
export function formatRemovedModels(removed: readonly RemovedModel[]): string {
  if (removed.length === 0) {
    return '';
  }
  const shown = removed.slice(0, REMOVED_MODELS_LIMIT).map(removedModelLabel);
  const rest = removed.length - shown.length;
  return rest > 0 ? `${shown.join(', ')} and ${rest} more` : shown.join(', ');
}

/** The toast for a refresh that removed models, or null when nothing was removed (no toast then). */
export function modelRefreshToast(removed: readonly RemovedModel[]): { title: string; text: string } | null {
  if (removed.length === 0) {
    return null;
  }
  return { title: 'Models refreshed', text: `Removed: ${formatRemovedModels(removed)}` };
}
