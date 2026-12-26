// Run with `claude plugin test packages/cowork`; not part of the package.
import { expect, test } from 'claude-code/testing'

import { mayAsk, namesCommand, ownWords } from './asked'
import { Counter } from './attention'
import { REPLIES } from './memories.fixture'
import { hidesFailure } from './shell'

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
    enabled: true, compact: true, strikes: 3, window: 20, min_tokens: 100_000, most_output: 16_000, longest_wait_ms: 120_000,
    lessons: { wait: 1000003, output: 1000004, commit: 1000002, failure: 1000005 },
  },
  // What memb answers: the lessons this chat was given, and whether a commit had no reason.
  given: [1000004] as number[], isCommitBare: false, said: ['Repair the button'] as string[], hasNoRows: false, rules: '', shown: '', summary: 'summary', asked: [] as string[],
  // What a command does: seconds awake while it runs, what it prints, whether the computer sleeps meanwhile.
  now: 5000, runs: 0, prints: '', sleeps: 0, input: {} as Record<string, unknown>,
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
  on('session.messages', () => {
    if (watch.hasNoRows) throw new Error('no rows')
    return { value: watch.said.map(text => ({ role: 'user', text, toolUses: [] })) }
  })
  on('fs.ancestors', () => ({ value: watch.rules ? [{ dir: '/project', name: 'CLAUDE.md', content: watch.rules }] : [] }))
  on('fs.exists', () => ({ value: false }))
  on('session.cwd', () => ({ value: '/project' }))
  on('tool.run', { tool: 'Bash' }, async (_: unknown, e: any) => {
    for (let awake = 10; awake <= watch.runs; awake += 10) {
      watch.now += 10_000
      await settle()
      stepOver()
    }
    // The clock on the wall goes on while the computer sleeps, the steps do not.
    watch.now += watch.sleeps * 1000
    await settle()
    return { result: {}, text: watch.prints || (e.description === 'long' ? 'x'.repeat(20_000) : '') }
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
    if (e.argv[2] === 'shown') return out(watch.shown)
    return out(e.argv[2] in answers ? JSON.stringify(answers[e.argv[2]]) : '')
  })
  on('turn.step', async function* (_: unknown, e: any) {
    const toolUses = (watch.replies.shift() ?? []).map((description, i) => ({ id: `u${i}`, name: 'Bash', input: { command: 'ls', description } }))
    return { turnId: e.turnId, index: e.index, answer: '', toolUses, stopReason: 'tool_use' }
  })
  on('turn.complete', () => ({ text: '' }))
  on('session.state', (_: unknown, e: any) => ({ status: e.status }))
  on('session.usage', () => ({ value: { startedAt: 0, context: { tokens: watch.tokens, window: 1_000_000 }, rateLimits: {}, cost: {} } }))
  on('session.compact', () => {
    watch.compacted += 1
    return watch.refuses ? { skip: 'no' } : { messages: [{ role: 'user', text: watch.summary, toolUses: [], toolResults: [] }] }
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
async function turn($: any, replies: (string | undefined)[][], agentId?: string) {
  const who = agentId ? { agentId } : {}
  watch.replies = [...replies]
  await $.turn.start({ turnId: 't', text: '', ...who })
  for (const index of [...replies.keys()]) {
    for await (const _ of $.turn.step({ turnId: 't', index, model: 'claude-x', messageCount: 1, ...who })) void _
    for (const description of replies[index] ?? []) await $.tool.run({ tool: 'Bash', command: 'ls', description, ...watch.input, ...who })
  }
  await $.turn.complete({ turnId: 't', reason: 'answer', answer: '', durationMs: 1, ...who })
  await $.session.state({ status: 'idle' })
  await settle()
}
const good = ['short']
// Its command prints more than a chat should hold.
const bad = ['long']
const times = (n: number, reply: string[]) => Array.from({ length: n }, () => reply)

test('three strikes among the last replies compact the chat once', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  await start($)
  await turn($, times(6, good))
  await turn($, [bad, good, ['short', 'long', 'long']])
  expect(watch.compacted).toBe(0)
  await turn($, [bad])
  expect(watch.compacted).toBe(1)
  expect(watch.toasts[0]).toContain('1 of the 1 lessons')
  expect(watch.log.map(l => [l.replies, l.slips?.[1000004], l.event])).toEqual([[6, undefined, undefined], [3, 3, undefined], [1, 1, undefined], [0, undefined, 'compacted']])
  // It starts again from nothing.
  await turn($, times(2, bad))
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
  await turn($, times(9, bad), 'agent-1')
  expect(watch.compacted).toBe(0)
  watch.tokens = 99_999
  await turn($, times(9, bad))
  expect(watch.compacted).toBe(0)
})

test('a chat with the watch off is left alone', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.settings.enabled = false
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
  expect([watch.compacted, watch.log[0].slips[1000004]]).toEqual([0, 9])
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
  expect([watch.commands, watch.compacted, watch.log[0].slips[1000004]]).toEqual([[], 0, 9])
})

const ALL = [1000002, 1000003, 1000004, 1000005]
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

test('a commit is judged by git, only after its lesson was given', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.isCommitBare = true
  watch.given = [1000003]
  await start($)
  const input = { command: 'git commit -m "Big change"' }
  await commands($, 4, { input })
  expect([watch.asked.length, slipsOf(1000002)]).toEqual([0, 0])
  watch.given = ALL
  await $.session.compact({ trigger: 'manual', messages: [{ role: 'user', text: 'Repair the button', toolUses: [], toolResults: [] }] })
  await commands($, 4, { input })
  expect([watch.asked.length, slipsOf(1000002)]).toEqual([4, 4])
  expect(JSON.parse(watch.asked[0] ?? '')).toEqual({ cwd: '/project', command: input.command, since_ms: watch.now })
  await commands($, 1, { input: { command: 'git status' } })
  watch.isCommitBare = false
  await commands($, 1, { input: { command: 'git commit -m "Small"' } })
  expect([watch.asked.length, slipsOf(1000002)]).toEqual([5, 4])
})

const LONG = { prints: 'x'.repeat(20_000), input: { command: 'cat a.txt' } }

test('what the person asked for is no slip, wherever they said it', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.given = ALL
  const cases: [string, Partial<typeof watch>, number][] = [
    ['nothing of the kind', {}, 1],
    ['the very command, as somebody really did', { said: ["Run 'cat a.txt' with Bash once."] }, 0],
    ['a command without a telling word', { said: ['Run `seq -w 4000` once'], input: { command: 'seq -w 4000' } }, 0],
    ['in other words, long ago', { said: ['Please show me the whole file', 'yes', 'go on'] }, 0],
    ['in Indonesian', { said: ['tolong tampilkan semua'] }, 0],
    ['in a language memb does not know', { said: ['Zeig mir bitte den ganzen Inhalt'] }, 0],
    ['in CLAUDE.md', { rules: 'Always print the full file.' }, 0],
    ['in a memory the chat was shown', { shown: 'Read logs whole\n' }, 0],
    ['unknown', { hasNoRows: true }, 0],
    ['more than can be read', { said: Array.from({ length: 4096 }, () => 'yes') }, 0],
    ['only a notification speaks of it', { said: ['<task-notification>the output file is complete</task-notification>'] }, 1],
  ]
  for (const [name, how, expected] of cases) {
    await start($)
    Object.assign(watch, { said: ['Repair the button'], rules: '', shown: '', hasNoRows: false, log: [] }, how)
    await commands($, 1, { ...LONG, ...how })
    expect([name, slipsOf(1000004)]).toEqual([name, expected])
  }
})

test('what the person asked for before a compaction still counts, its summary alone does not', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.given = ALL
  const compact = (text: string) => $.session.compact({ trigger: 'manual', messages: [{ role: 'user', text, toolUses: [], toolResults: [] }] })
  await start($)
  watch.summary = 'The output of all files was long'
  await compact('Repair the button')
  watch.said = [watch.summary]
  await commands($, 1, LONG)
  expect(slipsOf(1000004)).toBe(1)
  await compact('Print the full file')
  await commands($, 1, LONG)
  expect(slipsOf(1000004)).toBe(1)
})

test('a hidden failure is read from the command', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.given = ALL
  await start($)
  await commands($, 1, { input: { command: 'cargo test | tail -5' } })
  await commands($, 1, { input: { command: 'cargo test' } })
  expect(slipsOf(1000005)).toBe(1)
  for (const command of [
    'cargo test | tail -5', 'cd a && cargo test -p b 2>&1 | grep -E "x|y" | head', 'A=1 timeout 60 pytest -q |& tail', 'npm run build | cat',
    'cargo +nightly clippy --all | tail\necho done', 'if true; then go test ./... | tail; fi', "cat > f <<'E'\nit's\nE\ncargo build | tail -1", 'cargo test \\\n  | tail',
  ]) expect([command, hidesFailure(command)]).toEqual([command, true])
  for (const command of [
    'set -o pipefail; cargo test | tail', 'cargo test | tail; echo ${PIPESTATUS[0]}', 'cargo test > out.txt 2>&1; code=$?; tail -20 out.txt; exit $code',
    'cargo test || tail log', 'cargo test; ls | head', 'cargo test && ls | head', 'echo "cargo test | tail"', "git commit -m 'cargo test | tail'", '# cargo test | tail\nls',
    "cat > f <<'E'\ncargo test | tail\nE", 'cat <<E\ncargo test | tail\nE', 'cargo test --help | head', 'cargo --version | head', 'pytest --collect-only | tail', 'cargo test -- --list | wc -l',
    'python3 -m unittest 2>&1 | grep -q "OK" && echo PASS || echo FAIL', 'cargo test 2>&1 | grep -q "test result: ok" || { echo FAIL; exit 1; }', 'cargo test | tail -3 | grep -q ok',
    'cargo test | tee log; ! grep -q FAILED log', 'cargo test | tail -3 > end; grep -q ok end', 'cargo test | sed "/FAILED/q1"', 'cargo test | ./judge',
    'ls | grep cargo test', 'cargo tree | head', 'make -n | head', 'make help | head', 'echo cargo test | tail', 'tail log | cargo test', 'cargo test >| out.txt', 'cargo test 2>&1',
    'echo "it\'s"; echo "x; cargo test | tail"', "echo 'open", 'echo "$(cargo test | tail)"', 'bash -c "cargo test | tail"', 'ls # a; cargo test | tail', 'echo "$(echo "a; cargo test | tail")"', 'cargo testing | tail',
  ]) expect([command, hidesFailure(command)]).toEqual([command, false])
})

test('many ways to ask for it are known', () => {
  const ways = {
    wait: [
      "Run the full test suite and take your time, I don't care how long it takes.", "Migrate the database; it will be slow, that's fine, just let it run.", 'no rush, run them all in one go and stay with it',
      'Do not hand it off, sit and watch it', 'run it until it is done', 'I have an hour, just do it here and finish', 'be patient with the build', 'run the tests one after another, please', 'jalankan sampai selesai ya', 'santai saja, jangan dipindah',
    ],
    output: [
      'show me the file', 'I want to see it all', 'dump the table here please', 'read the notes and tell me', 'paste the log please', 'please list the files of this folder', 'do not shorten it', 'give me every line of the report', 'go through it line by line', 'the full thing please', 'tolong baca filenya',
    ],
    commit: [
      'commit, one line is enough', 'just commit it quickly, no explanation', 'commit as wip', 'commit with message "x"', "commit this as 'Fix it'", 'keep the messages short', 'use conventional style', 'commit dengan pesan singkat',
      'Then commit without a body', 'a commit per file, titles only',
    ],
    failure: ['only show the last lines', 'just the summary please', 'I do not care if the tests fail, so ignore them', 'pipe it through less', 'run the tests, short output please', 'keep it brief', 'give me only the result', 'build it even if the tests fail', 'cukup hasil terakhir saja'],
  }
  for (const [subject, texts] of Object.entries(ways)) for (const text of texts) expect([text, mayAsk(text).includes(subject as any)]).toEqual([text, true])
  for (const text of ['commit', 'Commit it', 'Please commit the work', 'yes, commit and push', 'Repair the button', 'Yes, fix it', 'go on', 'make this the next fix']) expect([text, mayAsk(text)]).toEqual([text, []])
})

test('the words of the person are read apart from what stands beside them', () => {
  expect(ownWords('<system-reminder>\nshow all output\n</system-reminder>\nYes')).toBe('Yes')
  expect(mayAsk('Yes, fix it')).toEqual([])
  expect(mayAsk('lanjut')).toEqual([])
  expect(mayAsk('Get proof before saying something is impossible')).toEqual([])
  expect(mayAsk('Zeig mir bitte alles davon').length).toBe(4)
  expect(mayAsk('Muestra todo el contenido ahora').length).toBe(4)
  expect(mayAsk('Wait for the tests in the foreground')).toEqual(['wait'])
  expect(mayAsk('tunggu sampai selesai')).toEqual(['wait'])
  expect(mayAsk('commit it with one line')).toEqual(['commit'])
  expect(mayAsk('just the last 5 lines of the tests')).toEqual(['failure'])
  expect(mayAsk('покажи всё').length).toBe(4)
  expect([namesCommand('run `cargo test | tail` now', 'cd a; cargo test | tail'), namesCommand('Run the tests', 'cargo test')]).toEqual([true, false])
})

test('half of the lessons, rounded up, is context rot', () => {
  for (const [given, needed] of [[1, 1], [2, 1], [3, 2], [4, 2], [5, 3], [6, 3], [7, 4]] as const) {
    const counter = new Counter({ ...fresh().settings, compact: false }, true, true)
    // Ids of their own: the rule must hold for lessons that do not exist yet.
    counter.loaded = Array.from({ length: given }, (_, i) => 2_000_000 + i)
    const slip = (lesson: number) => { for (let i = 0; i < 3; i++) { counter.reply(); counter.slip(2_000_000 + lesson) } }
    for (let i = 0; i < needed - 1; i++) slip(i)
    expect(counter.judge(300_000)).toBe(false)
    slip(needed - 1)
    expect(counter.judge(99_999)).toBe(false)
    expect(counter.judge(300_000)).toBe(true)
    expect(counter.judge(300_000)).toBe(false)
  }
})

test('one broken lesson of four never compacts, two do', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.given = ALL
  await start($)
  await commands($, 10, { prints: 'x'.repeat(20_000) })
  expect([slipsOf(1000004), watch.compacted]).toEqual([10, 0])
  await commands($, 3, { prints: '', input: { timeout: 600_000 }, runs: 130 })
  expect(watch.compacted).toBe(1)
  expect(watch.toasts[0]).toContain('2 of the 4 lessons')
})

test('two slips of one reply do not break a lesson', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.settings.strikes = 2
  await start($)
  await turn($, [good, ['long', 'long', 'long']])
  expect([slipsOf(1000004), watch.compacted]).toEqual([3, 0])
  await turn($, [bad])
  expect(watch.compacted).toBe(1)
})

test('with compact off memb only writes down that a chat had context rot', async ($, on) => {
  engine(on, () => out('{"memories":[]}'))
  watch.settings.compact = false
  await start($)
  await turn($, times(3, bad))
  expect([watch.compacted, watch.log.filter(l => l.event === 'due').length]).toEqual([0, 1])
})
