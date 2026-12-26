// What Claude Code 2.1.358 really did when the mod ran `/compact`, used by memories.test.tsx. Recorded on
// 2026-12-26 on Linux in a chat started as the Claude app starts it: `claude -p --input-format stream-json
// --output-format stream-json`, CLAUDE_CODE_ENTRYPOINT=claude-desktop, a scratch profile, and a stand-in model
// on 127.0.0.1 that kept the mark five times and left it out three times. The mod wrote each step with
// `$.ui.log`; `at` is that line's `written_at`. The command answers only after the compaction has ended.
export const RECORDED = {
  // The model wrote its summary at once.
  fast: {
    steps: [
      { at: '10:53:46.628', step: 'command.run called' },
      { at: '10:53:46.634', step: 'session.compact begins, trigger manual' },
      { at: '10:53:46.744', step: 'session.compact ends, compacted' },
      { at: '10:53:46.748', step: 'command.run answered' },
    ],
    boundary: { trigger: 'manual', pre_tokens: 120020, post_tokens: 3919, duration_ms: 66 },
    answer: {},
  },
  // The model took 24 seconds, about as long as a real one does.
  slow: {
    steps: [
      { at: '10:53:46.633', step: 'command.run called' },
      { at: '10:53:46.640', step: 'session.compact begins, trigger manual' },
      { at: '10:54:10.801', step: 'session.compact ends, compacted' },
      { at: '10:54:10.806', step: 'command.run answered' },
    ],
    boundary: { trigger: 'manual', pre_tokens: 120020, post_tokens: 3919, duration_ms: 24103 },
    answer: {},
  },
  // A PreCompact hook refused it.
  blocked: {
    steps: [
      { at: '10:53:46.632', step: 'command.run called' },
      { at: '10:53:46.639', step: 'session.compact begins, trigger manual' },
      { at: '10:53:46.643', step: 'session.compact ends, skipped' },
      { at: '10:53:46.647', step: 'command.run answered' },
    ],
    answer: { text: 'Compaction blocked by PreCompact hook: [echo not now >&2; exit 2]: not now' },
  },
}
