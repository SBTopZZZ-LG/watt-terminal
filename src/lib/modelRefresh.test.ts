import { describe, expect, it } from 'vitest';
import {
  MODEL_REFRESH_CHECK_MS,
  MODEL_REFRESH_TOAST_MS,
  REMOVED_MODELS_LIMIT,
  formatRemovedModels,
  modelRefreshToast,
  removedModelLabel,
} from './modelRefresh';
import type { RemovedModel } from './types';

const removed = (...modelIds: string[]): RemovedModel[] => modelIds.map((model_id) => ({ provider_id: 'acme', model_id }));

describe('removedModelLabel', () => {
  it('is provider/model', () => {
    expect(removedModelLabel({ provider_id: 'acme', model_id: 'big/one' })).toBe('acme/big/one');
  });
});

describe('formatRemovedModels', () => {
  it('is empty when nothing was removed', () => {
    expect(formatRemovedModels([])).toBe('');
  });

  it('names up to the limit, then counts the rest', () => {
    expect(REMOVED_MODELS_LIMIT).toBe(3);
    expect(formatRemovedModels(removed('a'))).toBe('acme/a');
    expect(formatRemovedModels(removed('a', 'b', 'c'))).toBe('acme/a, acme/b, acme/c');
    expect(formatRemovedModels(removed('a', 'b', 'c', 'd'))).toBe('acme/a, acme/b, acme/c and 1 more');
    expect(formatRemovedModels(removed('a', 'b', 'c', 'd', 'e'))).toBe('acme/a, acme/b, acme/c and 2 more');
  });
});

describe('modelRefreshToast', () => {
  it('is null when nothing was removed', () => {
    expect(modelRefreshToast([])).toBeNull();
  });

  it('titles the toast and names the removed models, truncated', () => {
    expect(modelRefreshToast(removed('a', 'b'))).toEqual({ title: 'Models refreshed', text: 'Removed: acme/a, acme/b' });
    expect(modelRefreshToast(removed('a', 'b', 'c', 'd', 'e'))).toEqual({
      title: 'Models refreshed',
      text: 'Removed: acme/a, acme/b, acme/c and 2 more',
    });
  });
});

describe('timeouts', () => {
  it('the toast stays up briefly, and the check runs hourly', () => {
    expect(MODEL_REFRESH_TOAST_MS).toBe(10_000);
    expect(MODEL_REFRESH_CHECK_MS).toBe(3_600_000);
  });
});
