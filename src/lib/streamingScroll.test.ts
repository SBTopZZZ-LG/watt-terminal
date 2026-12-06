import { describe, expect, it } from 'vitest';
import { isStreamingScroll } from './streamingScroll';

function fakeTarget(selector: string | null) {
  return {
    closest: (query: string) => (query === '.transcript-body, .thinking-text' && selector === '.transcript-body, .thinking-text' ? {} : null),
  };
}

describe('isStreamingScroll', () => {
  it('returns true for the transcript and reasoning selector', () => {
    expect(isStreamingScroll(fakeTarget('.transcript-body, .thinking-text') as unknown as EventTarget)).toBe(true);
  });

  it('returns false for other scroll containers', () => {
    expect(isStreamingScroll(fakeTarget('.term-tabs-scroll') as unknown as EventTarget)).toBe(false);
  });

  it('returns false for null', () => {
    expect(isStreamingScroll(null)).toBe(false);
  });
});
