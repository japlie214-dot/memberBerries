// Run with `claude plugin test packages/cowork`; not part of the package.
import { expect, test } from 'claude-code/testing'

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

function engine(on: any, answer: (argv: string[]) => ReturnType<typeof out>) {
  panes = [OPEN]
  on('command.register', () => ({ value: { command: 'memb-nodes' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('process.hookEnv', () => ({ value: { CLAUDE_PLUGIN_ROOT: 'C:/p' } }))
  on('clock.now', () => ({ value: 5000 }))
  on('session.id', () => ({ value: 'abc' }))
  on('session.start', (_: unknown, e: any) => ({ cwd: e.cwd }))
  on('turn.start', (_: unknown, e: any) => ({ turnId: e.turnId }))
  on('ui.panes', () => ({ value: panes }))
  on('tool.call', (_: unknown, e: any) => ({ result: [], text: (REPLIES as any)[e.tool.split('__').pop()] }))
  on('process.run', (_: unknown, e: any) => answer(e.argv))
}

async function until(find: () => Promise<unknown>) {
  for (let i = 0; i < 300; i++) {
    const found = await find()
    if (found) return found
    await Promise.resolve()
  }
  return null
}

const start = ($: any) => $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })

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
