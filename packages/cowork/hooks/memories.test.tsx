// Run with `claude plugin test packages/cowork`; not part of the package.
import { expect, test } from 'claude-code/testing'

import { Counter } from './attention'
import { REPLIES } from './memories.fixture'

const PANE = {
  plugin: 'memb', component: 'Pane', requestId: 'memb-nodes', surface: 'terminal',
  props: { title: 'Memories', isFocused: false, bodyColumns: 50, placement: 'dock', scroll: { offset: 0, bodyRows: 20 }, view: {} },
} as const
const out = (stdout: string, exitCode = 0, stderr = '') => ({
  value: { exitCode, stdout, stderr, isStdoutTruncated: false, isStderrTruncated: false },
})
// Every row is one that memb printed, with only the named fields changed.
const REAL = JSON.parse(REPLIES.memories).memories
const row = (id: number, form: string, more = {}) => ({
  ...REAL[0], listed: false, id, form, title: `Memory ${id}`, desc: `Text of ${id}`, ...more,
})

const OPEN = { id: 'memb-nodes', title: 'Memories', isShown: true, isFocused: false, isPlaced: true }
let panes = [OPEN]

const fresh = () => ({
  settings: {
    enabled: true, compact: true, strikes: 3, window: 20, min_tokens: 100_000, mark: '·', most_output: 16_000, longest_wait_ms: 120_000,
    lessons: { mark: 1000001, wait: 1000003, output: 1000004, commit: 1000002 },
  },
  // What memb answers: the lessons this chat was given, and whether a commit had no reason.
  given: [1000001] as number[], isCommitBare: false, asked: [] as string[],
  // What a command does: seconds awake while it runs, what it prints, whether the computer sleeps meanwhile.
  now: 5000, stopReason: 'tool_use', runs: 0, prints: '', sleeps: 0, input: {} as Record<string, unknown>,
  tokens: 300_000, compacted: 0, refuses: false, refusal: 'Compaction blocked by PreCompact hook: not now', toasts: [] as string[], entry: 'cli', commands: [] as string[], answersFirst: false, compact: async () => {}, notes: [] as string[], log: [] as any[], replies: [] as (string | undefined)[][],
})
let watch = fresh()
let stepOver = () => {}

function engine(on: any, answer: (argv: string[]) => ReturnType<typeof out>) {
  panes = [OPEN]
  watch = fresh()
  on('command.register', () => ({ value: { command: 'memb-nodes' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('process.hookEnv', () => ({ value: { CLAUDE_PLUGIN_ROOT: 'C:/p' } }))
  // A step of a running command ends when the command has run that long. The longest wait for a compaction is
  // over at once, or never when one is still to come.
  on('clock.sleep', async (_: unknown, e: any) => {
    if (e.ms === 10_000) await new Promise<void>(done => { stepOver = done })
    else if (watch.answersFirst) await new Promise(() => {})
    return { value: undefined }
  })
  on('clock.now', () => ({ value: watch.now }))
  on('session.cwd', () => ({ value: '/project' }))
  on('tool.run', { tool: 'Bash' }, async () => {
    for (let awake = 10; awake <= watch.runs; awake += 10) {
      watch.now += 10_000
      await settle()
      stepOver()
    }
    // The clock on the wall goes on while the computer sleeps, the steps do not.
    watch.now += watch.sleeps * 1000
    await settle()
    return { result: {}, text: watch.prints }
  })
  on('session.id', () => ({ value: 'abc' }))
  on('session.start', (_: unknown, e: any) => ({ cwd: e.cwd }))
  on('turn.start', (_: unknown, e: any) => ({ turnId: e.turnId }))
  on('ui.panes', () => ({ value: panes }))
  on('tool.call', (_: unknown, e: any) => ({ result: [], text: (REPLIES as any)[(e.pocket === 'Handbook' ? 'handbook_' : '') + e.tool.split('__').pop()] }))
  // Reads of the pane only; the watch over a long chat asks for its settings and keeps numbers.
  on('process.run', (_: unknown, e: any) => {
    if (e.argv[1] !== 'attention') return answer(e.argv)
    if (e.argv[2] === 'record') watch.log.push(JSON.parse(e.argv[3]))
    if (e.argv[2] === 'commit') watch.asked.push(e.argv[3])
    const answers: Record<string, unknown> = { settings: watch.settings, loaded: watch.given, commit: watch.isCommitBare }
    return out(e.argv[2] in answers ? JSON.stringify(answers[e.argv[2]]) : '')
  })
  on('turn.step', async function* (_: unknown, e: any) {
    const toolUses = (watch.replies.shift() ?? []).map((description, i) => ({ id: `u${i}`, name: 'Bash', input: { command: 'ls', description } }))
    return { turnId: e.turnId, index: e.index, answer: '', toolUses, stopReason: watch.stopReason }
  })
  on('turn.complete', () => ({ text: '' }))
  on('session.state', (_: unknown, e: any) => ({ status: e.status }))
  on('session.usage', () => ({ value: { startedAt: 0, context: { tokens: watch.tokens, window: 1_000_000 }, rateLimits: {}, cost: {} } }))
  on('session.compact', () => {
    watch.compacted += 1
    return watch.refuses ? { skip: 'no' } : { messages: [{ role: 'user', text: 'summary', toolUses: [], toolResults: [] }] }
  })
  on('ui.log', (_: unknown, e: any) => { watch.notes.push(e.text ?? e.message ?? ''); return { value: undefined } })
  on('env.get', (_: unknown, e: any) => ({ value: e.name === 'CLAUDE_CODE_ENTRYPOINT' ? watch.entry : undefined }))
  // evidence/compact-in-the-app holds what Claude Code did. memb must not depend on the order, so both are tried.
  on('command.run', async (_: unknown, e: any) => {
    watch.commands.push(e.command)
    if (watch.refuses) return { text: watch.refusal }
    if (watch.answersFirst) void settle().then(watch.compact)
    else await watch.compact()
    return {}
  })
  on('ui.toast', (_: unknown, e: any) => { watch.toasts.push(e.text ?? e.message ?? ''); return { value: undefined } })
}

async function until(find: () => Promise<unknown>) {
  for (let i = 0; i < 300; i++) {
    const found = await find()
    if (found) return found
    await Promise.resolve()
  }
  return null
}

const start = ($: any, isInteractive = true) => {
  watch.compact = () => $.session.compact({ trigger: 'manual', messages: [{ role: 'user', text: 'all of it', toolUses: [], toolResults: [] }] })
  return $.session.start({ cwd: '/', surface: 'terminal', isInteractive })
}

test('memories are grouped by type and unfold, titles about the project stay apart', async ($, on) => {
  const asked: string[][] = []
  engine(on, argv => {
    asked.push(argv)
    return out(JSON.stringify({ memories: [row(7, 'fact', { recalled: 2, last_ms: 9 }), row(1, 'lesson'), row(3, 'claim'), row(20, 'fact', { listed: true })] }))
  })
  await start($)
  panes = []
  await $.tool.call({ tool: 'mcp__plugin_memb_memb__search', query: 'x' } as any)
  expect(asked.length).toBe(0)
  const ui = await $.ui.mount(PANE)
  const text = (t: RegExp) => until(() => ui.find({ type: 'Text', text: t }))
  expect(await text(/3 memories/)).toBeTruthy()
  expect(asked[0]).toEqual(['C:/p/server/memb.exe', 'inspect', 'memories', 'cc_abc', '2,1,3'])
  for (const group of [/LESSON \(1\)/, /FACT \(1\)/, /CLAIM \(1\)/]) expect(await text(group)).toBeTruthy()
  expect(await ui.find({ type: 'Text', text: /Memory 20/ })).toBeFalsy()
  await ui.press({ key: 'node-7' } as any)
  expect(await text(/Text of 7/)).toBeTruthy()
  expect(await text(/recalled 2x/)).toBeTruthy()
  await ui.press({ key: 'listed' } as any)
  expect(await text(/fact #20 Memory 20/)).toBeTruthy()
  await ui.unmount()
})

test('what memb really prints is shown as it is', async ($, on) => {
  engine(on, () => out(REPLIES.memories))
  await start($)
  for (const verb of ['inspect', 'retract']) await $.tool.call({ tool: `mcp__plugin_memb_memb__${verb}` } as any)
  const ui = await $.ui.mount(PANE)
  const text = (t: RegExp) => until(() => ui.find({ type: 'Text', text: t }))
  expect(await text(/FACT \(2\)/)).toBeTruthy()
  await ui.press({ key: 'node-2' } as any)
  expect(await text(/Always hcx\./)).toBeTruthy()
  expect(await text(/^opened$/)).toBeTruthy()
  await ui.press({ key: 'node-4' } as any)
  expect(await text(/changed, no longer active/)).toBeTruthy()
  await ui.press({ key: 'listed' } as any)
  expect(await text(/claim #5 hcx is required by the audit team/)).toBeTruthy()
  await ui.unmount()
})

test('a saved memory counts, one of another pocket or one like it does not', async ($, on) => {
  let last: string[] = []
  engine(on, argv => { last = argv; return out('{"memories":[]}') })
  await start($)
  await $.tool.call({ tool: 'mcp__plugin_memb_memb__remember', pocket: 'other' } as any)
  const ui = await $.ui.mount(PANE)
  expect(await until(() => ui.find({ type: 'Text', text: /No memories used/ }))).toBeTruthy()
  expect(last.length).toBe(4)
  expect(REPLIES.remember).toContain('"close_to":{"nodes":[{"id":2')
  await $.tool.call({ tool: 'mcp__plugin_memb_memb__remember' } as any)
  expect(await until(async () => last[4] === '4')).toBeTruthy()
  await ui.unmount()
})

test('a lesson of the Handbook counts like a memory', async ($, on) => {
  let last: string[] = []
  engine(on, argv => { last = argv; return out('{"memories":[]}') })
  await start($)
  const ui = await $.ui.mount(PANE)
  await $.tool.call({ tool: 'mcp__plugin_memb_memb__inspect', pocket: 'Handbook' } as any)
  expect(await until(async () => last[4] === '1000002')).toBeTruthy()
  await $.tool.call({ tool: 'mcp__plugin_memb_memb__inspect' } as any)
  expect(await until(async () => last[4]?.split(',').sort().join() === '1000002,2')).toBeTruthy()
  await ui.unmount()
})

test('memb\'s real replies are understood, each use once', async ($, on) => {
  let last: string[] = []
  engine(on, argv => { last = argv; return out('{"memories":[]}') })
  await start($)
  const ui = await $.ui.mount(PANE)
  const used = async (verb: string, ids: string) => {
    await $.tool.call({ tool: `mcp__plugin_memb_memb__${verb}` } as any)
    expect(await until(async () => last[4]?.split(',').sort().join() === ids)).toBeTruthy()
  }
  await used('inspect', '2')
  await used('search', '1,2,3')
  await used('update', '1,2,3')
  await used('retract', '1,2,3,4')
  for (let i = 0; i < 3; i++) await used('search', '1,2,3,4')
  await ui.unmount()
})

test('only an open pane reads', async ($, on) => {
  let count = 0
  engine(on, () => { count++; return out('{"memories":[]}') })
  await start($)
  const ui = await $.ui.mount(PANE)
  expect(await until(async () => count === 1)).toBeTruthy()
  const use = async () => {
    await $.turn.start({ turnId: 't', text: '' } as any)
    await $.tool.call({ tool: 'mcp__plugin_memb_memb__inspect' } as any)
  }
  await use()
  expect(await until(async () => count > 1)).toBeTruthy()
  await until(async () => false)
  panes = []
  const before = count
  await use()
  await until(async () => false)
  expect(count).toBe(before)
  await ui.unmount()
})

test('a memb that fails says why', async ($, on) => {
  engine(on, () => out('', 1, 'memb: inspect failed: the store is busy\nmore'))
  await start($)
  const ui = await $.ui.mount(PANE)
  expect(await until(() => ui.find({ type: 'Text', text: /did not answer \(memb: inspect failed: the store is busy\)/ }))).toBeTruthy()
  await ui.unmount()
})

test('an answer that cannot be read says why', async ($, on) => {
  engine(on, () => out('not json'))
  await start($)
  const ui = await $.ui.mount(PANE)
  expect(await until(() => ui.find({ type: 'Text', text: /could not be read \(.+\)/ }))).toBeTruthy()
  await ui.unmount()
})

const settle = () => until(async () => false)

/** One turn: each entry is a reply, by the descriptions of its commands. */
async function turn($: any, replies: (string | undefined)[][], agentId?: string, said = '') {
  const who = agentId ? { agentId } : {}
  watch.replies = [...replies]
  await $.turn.start({ turnId: 't', text: said, ...who })
  for (const index of [...replies.keys()]) {
    for await (const _ of $.turn.step({ turnId: 't', index, model: 'claude-x', messageCount: 1, ...who })) void _
    for (const description of replies[index] ?? []) await $.tool.run({ tool: 'Bash', command: 'ls', description, ...watch.input, ...who })
  }
  await $.turn.complete({ turnId: 't', reason: 'answer', answer: '', durationMs: 1, ...who })
  await $.session.state({ status: 'idle' })
  await settle()
}
const good = ['List files ·']
const bad = ['List files']
const times = (n: number, reply: string[]) => Array.from({ length: n }, () => reply)

test('three strikes among the last replies compact the chat once', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  await start($)
  await turn($, times(6, good))
  await turn($, [bad, good, ['A ·', 'B', 'C']])
  expect(watch.compacted).toBe(0)
  await turn($, [bad])
  expect(watch.compacted).toBe(1)
  expect(watch.toasts[0]).toContain('1 of the 1 lessons')
  expect(watch.log.map(l => [l.replies, l.missed, l.event])).toEqual([[6, 0, undefined], [3, 2, undefined], [1, 1, undefined], [0, 0, 'compacted']])
  // It starts again: three more alone are not enough before the mark was taken up again.
  await turn($, times(3, bad))
  expect(watch.compacted).toBe(1)
})

test('strikes go by themselves, and one by one', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  await start($)
  await turn($, [...times(5, good), bad, ...times(9, good), bad, ...times(10, good)])
  // The first is 20 replies back and gone, the second still counts.
  await turn($, [bad])
  expect(watch.compacted).toBe(0)
  await turn($, [bad])
  expect(watch.compacted).toBe(1)
})

test('nothing else is a strike', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  await start($)
  await turn($, times(6, good))
  await turn($, [[undefined as any], [undefined as any], [undefined as any], [undefined as any]])
  await turn($, times(9, bad), 'agent-1')
  expect(watch.compacted).toBe(0)
  watch.tokens = 99_999
  await turn($, times(9, bad))
  expect(watch.compacted).toBe(0)
})

test('an agent that never took up the mark is left alone, and so is a chat with the watch off', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  await start($)
  await turn($, times(9, bad))
  expect(watch.compacted).toBe(0)
  watch.settings.enabled = false
  watch.log = []
  await start($)
  await turn($, [...times(6, good), ...times(9, bad)])
  expect([watch.compacted, watch.log.length]).toEqual([0, 0])
})

test('a refused compaction is written down and not repeated by itself', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.refuses = true
  await start($)
  await turn($, [...times(6, good), ...times(3, bad)])
  expect(watch.log[watch.log.length - 1].event).toBe('failed')
  await $.session.state({ status: 'idle' })
  await settle()
  expect(watch.compacted).toBe(1)
  expect(watch.toasts.length).toBe(0)
})

test('a scripted chat is counted and never compacted', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  await start($, false)
  await turn($, [...times(6, good), ...times(9, bad)])
  expect([watch.compacted, watch.log[0].missed]).toEqual([0, 9])
})

// The app and the editors run Claude Code without a terminal: it says that nobody is at the prompt, and
// refuses the direct way.
for (const entry of ['claude-desktop', 'claude-vscode']) {
  test(`a chat in ${entry} is compacted by the command`, async ($, on) => {
    engine(on, () => out('{"memories":[]}'))
    watch.entry = entry
    await start($, false)
    await turn($, [...times(6, good), ...times(3, bad)])
    expect([watch.commands, watch.compacted]).toEqual([['compact'], 1])
    expect(watch.log[watch.log.length - 1].event).toBe('compacted')
    expect(watch.toasts[0]).toContain('1 of the 1 lessons')
  })
}

test('a compaction that ends after the command has answered counts too', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.entry = 'claude-desktop'
  watch.answersFirst = true
  await start($, false)
  await turn($, [...times(6, good), ...times(3, bad)])
  expect(await until(async () => watch.toasts.length > 0)).toBeTruthy()
  expect([watch.compacted, watch.toasts.length, watch.log[watch.log.length - 1].event]).toEqual([1, 1, 'compacted'])
})

test('a refusal without a word still leaves a reason in the log', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.entry = 'claude-desktop'
  watch.refuses = true
  watch.refusal = ''
  await start($, false)
  await turn($, [...times(6, good), ...times(3, bad)])
  expect(watch.notes.join()).toContain('/compact compacted nothing')
})

test('a command that compacted nothing is not called a compaction', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.entry = 'claude-desktop'
  watch.refuses = true
  await start($, false)
  await turn($, [...times(6, good), ...times(3, bad)])
  expect([watch.compacted, watch.toasts.length, watch.log[watch.log.length - 1].event]).toEqual([0, 0, 'failed'])
  expect(watch.notes.join()).toContain('Compaction blocked by PreCompact hook')
})

test('a script that uses Claude Code is counted and never compacted', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.entry = 'sdk-cli'
  await start($, false)
  await turn($, [...times(6, good), ...times(9, bad)])
  expect([watch.commands, watch.compacted, watch.log[0].missed]).toEqual([[], 0, 9])
})

const ALL = [1000001, 1000003, 1000004]
const slipsOf = (lesson: number) => watch.log.reduce((sum, l) => sum + (l.slips?.[lesson] ?? 0), 0)
/** One command after another, each with what it was asked, how it ran and what it printed. */
async function commands($: any, n: number, how: Partial<typeof watch>) {
  Object.assign(watch, how)
  await turn($, times(n, good))
}

test('a command that was given over two minutes and took them is a slip', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.given = ALL
  await start($)
  await commands($, 1, { input: { timeout: 600_000 }, runs: 130 })
  expect(slipsOf(1000003)).toBe(1)
})

test('nobody is blamed for a wait that was none', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.given = ALL
  await start($)
  const long = { timeout: 600_000 }
  // Quick after all; two minutes at most; no longer time asked for; asked for exactly the limit.
  await commands($, 1, { input: long, runs: 60 })
  await commands($, 1, { input: long, runs: 120 })
  await commands($, 1, { input: {}, runs: 300 })
  await commands($, 1, { input: { timeout: 120_000 }, runs: 300 })
  await commands($, 1, { input: { ...long, run_in_background: true }, runs: 300 })
  // The computer slept for an hour while a short command ran.
  await commands($, 1, { input: long, runs: 30, sleeps: 3600 })
  // A subagent was never given the lesson.
  Object.assign(watch, { input: long, runs: 300, sleeps: 0 })
  await turn($, [good], 'agent-1')
  // What was seen is written with the next turn of the chat itself.
  await commands($, 1, { input: {}, runs: 0 })
  expect(slipsOf(1000003)).toBe(0)
})

test('over 16,000 characters is a slip, counted as a person counts them', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.given = ALL
  await start($)
  await commands($, 1, { prints: 'x'.repeat(16_000) })
  // Each of these is one character and two units of a string.
  await commands($, 1, { prints: '\u{1F347}'.repeat(16_000) })
  expect(slipsOf(1000004)).toBe(0)
  await commands($, 1, { prints: 'x'.repeat(16_001) })
  expect(slipsOf(1000004)).toBe(1)
})

test('a chat that was never given a lesson, or cannot tell, breaks none', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.given = []
  await start($)
  await commands($, 5, { input: { timeout: 600_000 }, runs: 300, prints: 'x'.repeat(20_000) })
  await turn($, times(9, bad))
  watch.given = 'unknown' as any
  await turn($, times(9, bad))
  expect(watch.log.every(l => l.slips === undefined)).toBeTruthy()
  expect(watch.compacted).toBe(0)
})

test('a dot that looks like the mark, a cut reply and the person\'s own word about it are no slips', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.given = ALL
  await start($)
  await turn($, times(6, good))
  await turn($, [['List files •'], ['List files ·.'], ['List files ⋅']])
  watch.stopReason = 'max_tokens'
  await turn($, times(3, bad))
  watch.stopReason = 'tool_use'
  expect(slipsOf(1000001)).toBe(0)
  await turn($, [bad])
  expect(slipsOf(1000001)).toBe(1)
  await turn($, times(5, bad), undefined, 'please stop writing · after everything')
  expect(slipsOf(1000001)).toBe(1)
})

test('a commit is judged by git, only after its lesson was given, and is no sign of context rot', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.isCommitBare = true
  watch.given = ALL
  await start($)
  await commands($, 4, { input: { command: 'git commit -m "Big change"' } })
  expect([watch.asked.length, slipsOf(1000002)]).toEqual([0, 0])
  watch.given = [...ALL, 1000002]
  // The lesson comes in the middle of a chat, with a message about a commit.
  const before = watch.compacted
  // One of the three is broken; the commits must not make it two.
  await commands($, 3, { input: {}, prints: 'x'.repeat(20_000) })
  watch.prints = ''
  await commands($, 4, { input: { command: 'git commit -m "Big change"' } })
  expect([watch.asked.length, slipsOf(1000002), watch.compacted]).toEqual([4, 4, before])
  expect(JSON.parse(watch.asked[0] ?? '')).toEqual({ cwd: '/project', command: 'git commit -m "Big change"', since_ms: watch.now })
  await commands($, 1, { input: { command: 'git status' } })
  watch.isCommitBare = false
  await commands($, 1, { input: { command: 'git commit -m "Small"' } })
  expect([watch.asked.length, slipsOf(1000002)]).toEqual([5, 4])
})

test('half of the lessons, rounded up, is context rot', () => {
  for (const [given, needed] of [[1, 1], [2, 1], [3, 2], [4, 2], [5, 3], [6, 3], [7, 4]] as const) {
    const counter = new Counter({ ...fresh().settings, compact: false }, true, true)
    // Ids of their own: the rule must hold for lessons that do not exist yet.
    counter.loaded = Array.from({ length: given }, (_, i) => 2_000_000 + i)
    const slip = (lesson: number) => { for (let i = 0; i < 3; i++) counter.slip(2_000_000 + lesson) }
    for (let i = 0; i < needed - 1; i++) slip(i)
    expect(counter.judge(300_000)).toBe(false)
    slip(needed - 1)
    expect(counter.judge(99_999)).toBe(false)
    expect(counter.judge(300_000)).toBe(true)
    expect(counter.judge(300_000)).toBe(false)
  }
})

test('one broken lesson of three never compacts, two do', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.given = ALL
  await start($)
  await commands($, 10, { prints: 'x'.repeat(20_000) })
  expect([slipsOf(1000004), watch.compacted]).toEqual([10, 0])
  await turn($, times(3, bad))
  expect(watch.compacted).toBe(1)
  expect(watch.toasts[0]).toContain('2 of the 3 lessons')
})

test('out of the box memb only writes down that a chat had context rot', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.given = ALL
  watch.settings.compact = false
  await start($)
  await commands($, 6, { prints: 'x'.repeat(20_000) })
  await turn($, times(3, bad))
  expect([watch.compacted, watch.log.filter(l => l.event === 'due').length]).toEqual([0, 1])
})
