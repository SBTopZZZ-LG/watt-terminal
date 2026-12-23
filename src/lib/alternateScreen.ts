interface BufferState {
  type: 'normal' | 'alternate';
}

/** Keep each tab's state current even while it is hidden. */
export function trackAlternateScreen(
  buffer: { active: BufferState; onBufferChange(listener: (state: BufferState) => void): { dispose(): void } },
  onChange: (active: boolean) => void,
): { dispose(): void } {
  onChange(buffer.active.type === 'alternate');
  return buffer.onBufferChange((state) => onChange(state.type === 'alternate'));
}
