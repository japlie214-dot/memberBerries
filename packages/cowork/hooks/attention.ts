// Whether the agent still follows the lessons memb gave it at the start of the chat. Each lesson has a
// hook here that sees a slip from a fact: a time, a size, a commit, a command. A lesson with `strikes`
// slips among the last `window` replies is broken. When half of the lessons a chat was given are broken,
// rounded up, its early instructions no longer count: it is compacted once it is idle, and they come back.
//
// A slip may be missed. It is never counted when it is not certain.
import type { Subject } from './asked'

export type Settings = {
  enabled: boolean; compact: boolean; strikes: number; window: number; min_tokens: number
  most_output: number; longest_wait_ms: number
  lessons: { wait: number; output: number; commit: number; failure: number }
}

// A command that runs is counted in steps of this length. A computer that sleeps does not step on, so only
// time in which it was awake counts; the last step may hide a sleep, so there is one more than needed.
export const STEP_MS = 10_000

export class Counter {
  /** The lessons this chat was given and has not lost to a compaction; null: not asked yet. */
  loaded: number[] | null = null
  /** Replies with a finished shell command. */
  private replies = 0
  private slips = new Map<number, number[]>()
  private turn = { replies: 0, slips: {} as Record<string, number> }
  /** What the person may have asked for in this chat. Kept over a compaction, for their words are gone then. */
  readonly asked = new Set<Subject>()
  /** What compactions put in place of the chat after all that was said in it had been looked at. */
  readonly summaries = new Set<string>()
  /** The person's instruction files were looked at. */
  hasReadFiles = false
  model = ''
  /** The length at which the chat had context rot. */
  due: number | null = null
  /** Hears how the next compaction ends, whoever asked for it: true when it took place. */
  heard: ((tookPlace: boolean) => void) | null = null

  constructor(readonly settings: Settings, readonly canCompact: boolean, readonly hasTerminal: boolean) {}

  /** So many steps a command must have run to be surely over the limit. */
  get steps(): number {
    return Math.ceil(this.settings.longest_wait_ms / STEP_MS) + 1
  }

  /** One finished reply that ran shell commands; several are still one reply. */
  reply(): void {
    this.replies += 1
    this.turn.replies += 1
  }

  /** A slip against a lesson counts only when this chat was given it. */
  slip(lesson: number): void {
    if (!this.loaded?.includes(lesson)) return
    const at = this.slips.get(lesson) ?? []
    // Two commands of one reply are one decision, so they cannot break a lesson alone.
    if (at[at.length - 1] !== this.replies) this.slips.set(lesson, [...at, this.replies].slice(-this.settings.window))
    this.turn.slips[lesson] = (this.turn.slips[lesson] ?? 0) + 1
  }

  /** Whether this turn has anything for the log. */
  hasNews(): boolean {
    return this.turn.replies > 0 || Object.keys(this.turn.slips).length > 0
  }

  /** The lessons this chat was given, and those of them that are broken now. */
  state(): { loaded: number; broken: number } {
    const { strikes, window } = this.settings
    const start = this.loaded ?? []
    const broken = start.filter(id => (this.slips.get(id) ?? []).filter(at => at > this.replies - window).length >= strikes)
    return { loaded: start.length, broken: broken.length }
  }

  /** Judges the turn that ended at this length of the chat; true when context rot is new. */
  judge(tokens: number): boolean {
    const { loaded, broken } = this.state()
    const hasRot = loaded > 0 && broken >= Math.ceil(loaded / 2) && tokens >= this.settings.min_tokens
    if (!hasRot || !this.canCompact) return false
    if (this.settings.compact) {
      this.due = tokens
      return false
    }
    // Only counting: written down once, then the slips start again as after a compaction.
    this.slips.clear()
    return true
  }

  /** What was seen since the last time, for the log. */
  take(): { replies: number; slips?: Record<string, number> } {
    const { slips, ...seen } = this.turn
    this.turn = { replies: 0, slips: {} }
    return Object.keys(slips).length > 0 ? { ...seen, slips } : seen
  }

  startOver(): void {
    this.slips.clear()
    this.loaded = null
    this.due = null
  }
}
