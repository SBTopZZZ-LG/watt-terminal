/**
 * A scroll inside the transcript or a reasoning block is the agent streaming text, not the user moving the page.
 * Menus and tooltips stay open through it; outside presses, Escape, blur and resize still close them.
 */
export function isStreamingScroll(target: EventTarget | null): boolean {
  const el = target as (EventTarget & { closest?: (selector: string) => unknown }) | null;
  return typeof el?.closest === 'function' && el.closest('.transcript-body, .thinking-text') !== null;
}
