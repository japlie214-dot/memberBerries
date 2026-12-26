// The pane of /memb-nodes: the memories this chat used, by type, kept up to date while it is open.
// Also the watch over a long chat (see attention.ts); a plugin has one module, so both are here.
import { atom, read, update } from 'claude-code'
import type { EngineInterface, Register } from 'claude-code'

import { mayAsk, namesCommand, ownWords, SUBJECTS, type Subject } from './asked'
import { Counter, STEP_MS } from './attention'
import { hidesFailure } from './shell'
import type { Settings } from './attention'
import type { Attention, Memory, Shown, Touched, Use } from '../types'

const PANE = 'memb-nodes'
const NONE: Shown = { memories: [], problem: null }
const shown = atom({ plugin: 'memb', key: 'shown' } as const, NONE, { shape: 'shown-1' })
const touched = atom({ plugin: 'memb', key: 'touched' } as const, [] as Touched[], { shape: 'touched-1' })
// What is unfolded: a memory's id, or LISTED.
const unfolded = atom({ plugin: 'memb', key: 'unfolded' } as const, '', { shape: 'unfolded-1' })
const LISTED = 'listed'
const attention = atom({ plugin: 'memb', key: 'attention' } as const, { loaded: 0, broken: 0 } as Attention, { shape: 'attention-2' })

// The order of the groups; a form of another name comes after these.
const FORMS = ['lesson', 'fact', 'claim', 'topic']
const USES: Record<string, Use> = {
  search: 'found', inspect: 'opened', remember: 'saved', update: 'changed', supersede: 'changed', retract: 'changed',
}
// Far more different memories than a chat uses; the oldest go first.
const MOST = 2000
const SHELLS = ['Bash', 'PowerShell']
// A real one takes about half a minute.
const LONGEST_COMPACTION_MS = 10 * 60_000
// Where a person reads along although Claude Code has no terminal: its app and its editors.
const APPS = ['claude-desktop', 'claude-desktop-3p', 'claude-vscode']

type Row = {
  id: number; form: string; title: string; desc: string; active: boolean
  recalled: number; last_ms: number; listed: boolean
}

/** The memories a memb tool's answer is about: those a search lists, or the one that was read or written. */
function idsIn(verb: string, text: string): number[] {
  if (verb === 'search') return [...text.matchAll(/^#(\d+) [\w-]+ · /gm)].map(m => Number(m[1]))
  const one = /^\s*\{(?:"node":\{"id"|"retracted_root"):(\d+)/.exec(text)
  return one ? [Number(one[1])] : []
}

function groups(memories: Memory[]): [string, Memory[]][] {
  const found = new Map<string, Memory[]>(FORMS.map(form => [form, []]))
  for (const m of memories) found.set(m.form, [...(found.get(m.form) ?? []), m])
  return [...found].filter(([, list]) => list.length > 0)
}

/** What went wrong, in memb's own words where it gave any. */
function trouble(what: string, detail: string): string {
  const line = detail.trim().split('\n')[0]?.trim() ?? ''
  return `${what}${line ? ` (${line.slice(0, 200)})` : ''}. Run "memb doctor".`
}

async function collect($: EngineInterface): Promise<Shown> {
  const mine = new Map<number, { uses: Set<Use>; atMs: number }>()
  for (const { id, use, atMs } of await read($, touched)) {
    const have = mine.get(id) ?? { uses: new Set<Use>(), atMs: 0 }
    have.uses.add(use)
    have.atMs = Math.max(have.atMs, atMs)
    mine.set(id, have)
  }
  const root = (await $.process.hookEnv()).CLAUDE_PLUGIN_ROOT ?? ''
  const ids = mine.size > 0 ? [[...mine.keys()].join(',')] : []
  const answer = await $.process.run(
    [`${root}/server/memb.exe`, 'inspect', 'memories', `cc_${await $.session.id()}`, ...ids],
    { timeoutMs: 10_000 },
  )
  if (answer.exitCode !== 0) return { memories: [], problem: trouble('memb did not answer', answer.stderr) }

  const rows = (JSON.parse(answer.stdout) as { memories: Row[] }).memories
  const memories = rows.map((row): Memory => {
    const own = mine.get(row.id)
    return {
      id: row.id, form: row.form, title: row.title, desc: row.desc, isActive: row.active,
      uses: [...(row.recalled > 0 ? (['recalled'] as const) : []), ...(own?.uses ?? [])],
      recalled: row.recalled, isListed: row.listed, atMs: Math.max(row.last_ms, own?.atMs ?? 0),
    }
  })
  return { memories: memories.sort((a, b) => b.atMs - a.atMs || b.id - a.id), problem: null }
}

let running: Promise<void> | null = null
let isStale = false

async function readAgain($: EngineInterface): Promise<void> {
  try {
    while (isStale) {
      isStale = false
      let now: Shown
      try {
        now = await collect($)
      } catch (error) {
        now = { memories: [], problem: trouble('memb could not be read', error instanceof Error ? error.message : String(error)) }
      }
      await update($, shown, before => (now.problem ? { ...before, problem: now.problem } : now))
    }
  } finally {
    running = null
  }
}

/** Reads again; a call while one runs makes it run once more, so the last state is never missed. */
function refresh($: EngineInterface): Promise<void> {
  isStale = true
  running ??= readAgain($)
  return running
}

/** Nobody pays for a pane that is not open: only the tool calls are noted then. */
async function refreshOpen($: EngineInterface): Promise<void> {
  try {
    if ((await $.ui.panes()).some(pane => pane.id === PANE)) await refresh($)
  } catch {
    // The next turn or tool call tries again.
  }
}

async function askMemb($: EngineInterface, args: string[]): Promise<string> {
  const root = (await $.process.hookEnv()).CLAUDE_PLUGIN_ROOT ?? ''
  const answer = await $.process.run([`${root}/server/memb.exe`, 'attention', ...args], { timeoutMs: 10_000 })
  if (answer.exitCode !== 0) throw new Error(answer.stderr)
  return answer.stdout
}

/** Keeps the numbers of the last turn for `memb attention report`. */
async function record($: EngineInterface, counter: Counter, tokens: number, event?: 'due' | 'compacted' | 'failed'): Promise<void> {
  const seen = { ...counter.take(), model: counter.model, tokens, event }
  try {
    await askMemb($, ['record', JSON.stringify({ ...seen, session: await $.session.id() })])
  } catch {
    // Only the owner's statistics miss it.
  }
}

async function judge($: EngineInterface, counter: Counter): Promise<void> {
  if (!counter.hasNews()) return
  try {
    const tokens = (await $.session.usage()).context.tokens ?? 0
    const now = counter.state()
    const isDue = counter.judge(tokens)
    await update($, attention, () => now)
    void record($, counter, tokens, isDue ? 'due' : undefined)
  } catch {
    // The next turn looks again.
  }
}

/** The lessons are given again after a compaction, so the count starts again too. */
async function startOver($: EngineInterface, counter: Counter): Promise<void> {
  counter.startOver()
  await update($, attention, () => ({ loaded: 0, broken: 0 }))
}

async function compactFor($: EngineInterface, counter: Counter, tokens: number): Promise<void> {
  const { loaded, broken } = counter.state()
  counter.due = null
  try {
    if (counter.hasTerminal) {
      const result = await $.session.compact()
      if ('skip' in result) throw new Error(String(result.skip))
      await startOver($, counter)
    } else {
      // Without a terminal Claude Code refuses that call and takes `/compact`. Only the compaction
      // itself tells how it ended, before or after the command answers; the answer has at most the reason.
      let end: boolean | null = null
      const ended = new Promise<boolean>(resolve => {
        counter.heard = tookPlace => resolve((end = tookPlace))
      })
      const { text } = await $.command.run({ command: 'compact' })
      const tookPlace = end ?? (await Promise.race([ended, $.clock.sleep(LONGEST_COMPACTION_MS).then(() => false)]))
      if (!tookPlace) throw new Error(text || '/compact compacted nothing')
    }
    await record($, counter, tokens, 'compacted')
    await $.ui.toast(`memb compacted the chat: ${broken} of the ${loaded} lessons it began with were no longer followed`)
  } catch (error) {
    counter.heard = null
    $.ui.log(`compaction refused: ${error instanceof Error ? error.message : String(error)}`)
    await record($, counter, tokens, 'failed')
  }
}

/** Asks memb which lessons this chat was given. Unknown means that nothing is counted. */
async function learnLoaded($: EngineInterface, counter: Counter): Promise<void> {
  if ((counter.loaded ?? []).length > 0) return
  try {
    counter.loaded = JSON.parse(await askMemb($, ['loaded', `cc_${await $.session.id()}`])) as number[]
  } catch {
    counter.loaded = null
  }
}

type Said = { role: string; text: string }
// More rows than this Claude Code does not hand out, so an older one may be missing.
const MOST_ROWS = 4096

/** Notes what the person may have asked for in these rows of the chat, and returns their texts. */
function hearPerson(counter: Counter, rows: readonly Said[]): string[] {
  const said = rows
    .filter(row => row.role === 'user' && !counter.summaries.has(row.text))
    .map(row => ownWords(row.text))
  for (const text of said) for (const subject of mayAsk(text)) counter.asked.add(subject)
  return said
}

/** The person's standing words: the memories this chat was shown, and CLAUDE.md and the like. */
async function hearRules($: EngineInterface, counter: Counter): Promise<void> {
  const texts = (await askMemb($, ['shown', `cc_${await $.session.id()}`])).split('\n')
  if (!counter.hasReadFiles) {
    const names = ['CLAUDE.md', 'CLAUDE.local.md', '.claude/CLAUDE.md', 'AGENTS.md']
    for (const file of await $.fs.ancestors({ names })) texts.push(file.content)
    const home = (await $.env.get('CLAUDE_CONFIG_DIR')) || `${(await $.env.get('HOME')) || (await $.env.get('USERPROFILE'))}/.claude`
    if (await $.fs.exists(`${home}/CLAUDE.md`)) texts.push(await $.fs.read(`${home}/CLAUDE.md`))
  }
  for (const text of texts) for (const subject of mayAsk(text)) counter.asked.add(subject)
  counter.hasReadFiles = true
}

/** Whether the person may have asked for this. When that cannot be found out, they may have. */
async function isTheirs($: EngineInterface, counter: Counter, subject: Subject, command: string): Promise<boolean> {
  try {
    const rows = await $.session.messages()
    if (!Array.isArray(rows) || rows.length >= MOST_ROWS) return true
    const said = hearPerson(counter, rows)
    await hearRules($, counter)
    return counter.asked.has(subject) || said.some(text => namesCommand(text, command))
  } catch {
    return true
  }
}

/** Counts the time a command runs, in steps, until `isOver`. */
async function countSteps($: EngineInterface, most: number, run: { steps: number; isOver: boolean }): Promise<void> {
  try {
    while (!run.isOver && run.steps < most) {
      await $.clock.sleep(STEP_MS)
      if (!run.isOver) run.steps += 1
    }
  } catch {
    // Without a clock the time is unknown, and nothing is counted.
  }
}

type Shell = { command?: unknown; timeout?: unknown; run_in_background?: unknown }

/** Whether the command asked for more time than the lesson allows a command that is waited for. */
function isLongWait(counter: Counter, input: Shell): boolean {
  return input.run_in_background !== true && typeof input.timeout === 'number' && input.timeout > counter.settings.longest_wait_ms
}

/** A command has ended: its slips, from what it did. */
async function judgeCommand($: EngineInterface, counter: Counter, input: Shell, steps: number, startedMs: number, text: string): Promise<void> {
  const { lessons, most_output } = counter.settings
  const command = typeof input.command === 'string' ? input.command : ''
  const slip = async (subject: Subject): Promise<void> => {
    if (counter.loaded?.includes(lessons[subject]) && !(await isTheirs($, counter, subject, command))) counter.slip(lessons[subject])
  }
  try {
    if (steps >= counter.steps) await slip('wait')
    // Characters as a person counts them; the length of a string counts some of them twice.
    if (text.length > most_output && [...text].length > most_output) await slip('output')
    if (hidesFailure(command)) await slip('failure')
    if (counter.loaded?.includes(lessons.commit) && /\bcommit\b/.test(command) && command.length < 20_000) {
      const ran = { cwd: await $.session.cwd(), command, since_ms: startedMs }
      if ((await askMemb($, ['commit', JSON.stringify(ran)])).trim() === 'true') await slip('commit')
    }
  } catch {
    // What cannot be seen is not counted.
  }
}

/** Runs one shell command and sees what it did. The command and its answer stay as they are. */
async function watchCommand<R extends { text?: string }>($: EngineInterface, counter: Counter, input: Shell, go: () => Promise<R>): Promise<R> {
  const run = { steps: 0, isOver: false }
  let startedMs = Number.MAX_SAFE_INTEGER
  try {
    await learnLoaded($, counter)
    startedMs = await $.clock.now()
    if (isLongWait(counter, input)) void countSteps($, counter.steps, run)
  } catch {
    // Then the command runs unwatched.
  }
  try {
    const ran = await go()
    run.isOver = true
    await judgeCommand($, counter, input, run.steps, startedMs, ran.text ?? '')
    return ran
  } finally {
    run.isOver = true
  }
}

export const register: Register = on => {
  let counter: Counter | null = null
  let isDrawn = false

  on('session.start', async ($, e, next) => {
    await $.command.register({ name: PANE, description: 'Show the memories used in this chat in a pane' })
    try {
      const settings = JSON.parse(await askMemb($, ['settings'])) as Settings
      // Claude Code calls the app "not interactive", like a script (`claude -p`). A script is only counted.
      const isApp = APPS.includes((await $.env.get('CLAUDE_CODE_ENTRYPOINT')) ?? '')
      counter = settings.enabled ? new Counter(settings, e.isInteractive || isApp, e.isInteractive) : null
    } catch {
      counter = null
    }
    return next(e)
  })

  // The reply streams through untouched.
  on('turn.step', async function* ($, e, next) {
    const reply = yield* next(e)
    if (counter && !e.agentId) {
      counter.model = e.model
      if (reply.toolUses.some(use => SHELLS.includes(use.name))) counter.reply()
    }
    return reply
  })

  // After the person allowed the command, so the time they took is not its time.
  on('tool.run', { tool: 'Bash' }, ($, e, next) => (counter && !e.agentId ? watchCommand($, counter, e, () => next(e)) : next(e)))
  on('tool.run', { tool: 'PowerShell' }, ($, e, next) => (counter && !e.agentId ? watchCommand($, counter, e, () => next(e)) : next(e)))

  on('turn.complete', async ($, e, next) => {
    const done = await next(e)
    if (counter && !e.agentId) await judge($, counter)
    return done
  })

  // Only an idle chat can be compacted.
  on('session.state', ($, e, next) => {
    if (counter && counter.due !== null && e.status === 'idle') void compactFor($, counter, counter.due)
    return next(e)
  })

  // Also when the person or Claude Code itself compacts.
  on('session.compact', async ($, e, next) => {
    // The person's own words are gone afterwards.
    const isMain = counter && !e.agentId && e.trigger !== 'precompute'
    if (counter && isMain) {
      hearPerson(counter, e.messages)
      // memb forgets then what the chat was shown.
      await hearRules($, counter).catch(() => { for (const subject of SUBJECTS) counter?.asked.add(subject) })
    }
    const result = await next(e)
    if (counter && isMain) {
      const tookPlace = !('skip' in result)
      if (!('skip' in result) && e.messages.length < MOST_ROWS) {
        const before = new Set(e.messages.map(row => row.text))
        for (const row of result.messages) if (row.role === 'user' && !before.has(row.text)) counter.summaries.add(row.text)
      }
      if (tookPlace) await startOver($, counter)
      counter.heard?.(tookPlace)
      counter.heard = null
    }
    return result
  })

  on('command.run', { command: 'memb-nodes' }, async $ => {
    isDrawn = true
    await $.ui.open({ id: PANE, title: 'Memories in this chat' })
    void refresh($)
    return { text: 'Memories pane opened.' }
  })

  // memb's prompt hook has recorded its recall when the turn starts. Nothing waits for the reading.
  on('turn.start', ($, e, next) => {
    if (!e.agentId) void refreshOpen($)
    return next(e)
  })

  on('tool.call', async ($, e, next) => {
    const ran = await next(e)
    const verb = /^mcp__(?:plugin_memb_)?memb__(\w+)$/.exec(e.tool)?.[1] ?? ''
    const use = USES[verb]
    const { pocket } = e as unknown as { pocket?: unknown }
    if (!use || ran.deny !== undefined || (pocket !== undefined && pocket !== 'memory' && pocket !== 'Handbook')) return ran
    try {
      const ids = idsIn(verb, ran.text ?? '')
      if (ids.length > 0) {
        const atMs = await $.clock.now()
        await update($, touched, list => [
          ...list.filter(t => t.use !== use || !ids.includes(t.id)),
          ...ids.map(id => ({ id, use, atMs })),
        ].slice(-MOST))
        void refreshOpen($)
      }
    } catch {
      // The pane may miss one; the tool's answer must not.
    }
    return ran
  })

  on('ui.render', { component: 'Pane', requestId: PANE }, async ($, e) => {
    // A pane that outlived a reload has not read yet.
    if (!isDrawn) {
      isDrawn = true
      void refresh($)
    }
    const { Box, Button, Text } = $.ui.resolve(e)
    const { memories, problem } = await read($, shown)
    const open = await read($, unfolded)
    const { loaded, broken } = await read($, attention)
    const used = memories.filter(m => m.uses.length > 0)
    const listed = memories.filter(m => m.uses.length === 0 && m.isListed)
    const toggle = (what: string) => () => update($, unfolded, was => (was === what ? '' : what))

    return (
      <Box flexDirection="column">
        {problem && <Text color="warning">{problem}</Text>}
        {!problem && memories.length === 0 && <Text dimColor>No memories used in this chat yet.</Text>}
        {used.length > 0 && (
          <Text dimColor>
            {used.length} {used.length === 1 ? 'memory' : 'memories'}, newest first in each group
          </Text>
        )}
        {loaded > 0 && (
          <Text dimColor>
            {loaded - broken} of the {loaded} lessons this chat began with are followed
          </Text>
        )}
        {groups(used).map(([form, list]) => (
          <Box key={`form-${form}`} flexDirection="column" marginTop={1}>
            <Text bold>
              {form.toUpperCase()} ({list.length})
            </Text>
            {list.map(m => (
              <Box key={`row-${m.id}`} flexDirection="column">
                <Button
                  key={`node-${m.id}`}
                  plain
                  label={`${open === String(m.id) ? '-' : '+'} ${m.form} #${m.id} ${m.title}`}
                  onPress={toggle(String(m.id))}
                />
                {open === String(m.id) && (
                  <Box flexDirection="column" paddingLeft={2}>
                    <Text>{m.desc}</Text>
                    <Text dimColor>
                      {m.uses.map(use => (use === 'recalled' && m.recalled > 1 ? `recalled ${m.recalled}x` : use)).join(', ')}
                      {m.isActive ? '' : ', no longer active'}
                    </Text>
                  </Box>
                )}
              </Box>
            ))}
          </Box>
        ))}
        {listed.length > 0 && (
          <Box flexDirection="column" marginTop={1}>
            <Button
              key={LISTED}
              plain
              label={`${open === LISTED ? '-' : '+'} ABOUT THIS PROJECT, title only (${listed.length})`}
              onPress={toggle(LISTED)}
            />
            {open === LISTED && listed.map(m => <Text key={`listed-${m.id}`}>  {m.form} #{m.id} {m.title}</Text>)}
          </Box>
        )}
      </Box>
    )
  })
}
