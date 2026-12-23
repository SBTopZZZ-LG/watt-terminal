// xterm emits both keyboard input and terminal-generated replies through onData.
// Keep this in step with the backend's core/term_reply.rs classification.
const REPLY = /^(?:(?:\x1b\[(?:[IO]|(?:[?>]?[\d;]*\d[\d;]*[c]|\??[\d;]*\d[\d;]*n|[\d;]*\d[\d;]*[Rt]|\?[\d;]*\d[\d;]*\$y)))|(?:\x1b\](?:4|10|11);[\x20-\x7e]*(?:\x07|\x1b\\)))+$/;

/** Replies must reach their own PTY even while its tab or keyboard route is inactive. */
export function routeTerminalInput(data: string, active: boolean, keysToPty: boolean): boolean {
  return REPLY.test(data) || (active && keysToPty);
}
