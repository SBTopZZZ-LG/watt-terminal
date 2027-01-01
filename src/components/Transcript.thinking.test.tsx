import { describe, expect, it } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { activityLabel, EMPTY_TRANSCRIPT, transcriptReducer } from '../lib/transcript';
import type { CompactionPhase, TranscriptAction } from '../lib/transcript';
import { Transcript } from './Transcript';

function render(actions: TranscriptAction[], busy: boolean, compaction: CompactionPhase = null, onRetryCompaction?: () => void): string {
  const t = actions.reduce(transcriptReducer, EMPTY_TRANSCRIPT);
  return renderToStaticMarkup(
    <Transcript
      items={t.items}
      busy={busy}
      thinking={t.thinking}
      compaction={compaction}
      onRetryCompaction={onRetryCompaction}
      open
      onToggle={() => {}}
      onApprove={() => {}}
      onAnswerQuestions={() => {}}
      onNewConversation={() => {}}
    />,
  );
}

const reasoning = (text: string): TranscriptAction => ({ type: 'agent_event', event: { type: 'reasoning_delta', text } });
const thinking = (active: boolean): TranscriptAction => ({ type: 'agent_event', event: { type: 'thinking', active } });

describe('Transcript: reasoning and the activity line', () => {
  it('a streamed reasoning block shows in the body', () => {
    const out = render([thinking(true), reasoning('Checking the cwd')], true);
    expect(out).toContain('Checking the cwd');
    expect(out).toContain('Reasoning');
  });

  it('the activity line is shown only while busy', () => {
    const busy = render([thinking(true)], true);
    expect(busy).toMatch(/class="agent-activity-row" role="status"/);
    expect(busy).toContain('<span>Thinking</span>');
    expect(busy).toContain('braille-spinner');
    expect(render([], false)).not.toContain('agent-activity');
  });

  it('the old header thinking marker is gone', () => {
    expect(render([thinking(true)], true)).not.toContain('thinking...');
    expect(activityLabel(EMPTY_TRANSCRIPT)).toBe('Working');
  });

  it('shows the loader row while compaction runs or waits with no turn in flight', () => {
    expect(render([], false, 'running')).toMatch(/class="agent-activity-row" role="status"/);
    expect(render([], false, 'running')).toContain('<span>Compacting chat...</span>');
    expect(render([], false, 'waiting')).toContain('<span>Compacting chat...</span>');
    expect(render([thinking(true)], true, 'running')).toContain('<span>Thinking · Compacting chat...</span>');
    expect(render([], false, 'failed')).not.toContain('agent-activity-row');
  });

  it('renders the failure message and the Retry compaction button', () => {
    const failed: TranscriptAction[] = [{ type: 'agent_event', event: { type: 'compaction', phase: 'failed', message: 'Summarizer timed out.' } }];
    const out = render(failed, false, 'failed', () => {});
    expect(out).toContain('notice compaction-failed');
    expect(out).toContain('Summarizer timed out.');
    expect(out).toContain('<button type="button" class="approve">Retry compaction</button>');
    expect(render(failed, false, 'failed')).not.toContain('Retry compaction');
  });
});
