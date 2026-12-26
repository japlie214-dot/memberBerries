// Whether the agent still follows the lessons memb gave it at the start of the chat. Each lesson has a
// hook here that sees a slip from a fact: a character, a time, a size, a commit. A lesson with `strikes`
// slips among the last `window` replies is broken. When half of the lessons a chat was given are broken,
// rounded up, its early instructions no longer count: it is compacted once it is idle, and they come back.
//
// A slip may be missed. It is never counted when it is not certain.
export type Settings = {
  enabled: boolean; compact: boolean; strikes: number; window: number; min_tokens: number
  mark: string; most_output: number; longest_wait_ms: number
  lessons: { mark: number; wait: number; output: number; commit: number }
}

// An agent that never took up the mark says nothing about the length of the chat.
const PROVEN = 5
// Dots that look like the mark: the agent meant it.
const LOOKALIKES = '·•‧∙⋅・･'
// A command that runs is counted in steps of this length. A computer that sleeps does not step on, so only
// time in which it was awake counts; the last step may hide a sleep, so there is one more than needed.
export const STEP_MS = 10_000

export class Counter {
  /** The lessons this chat was given and has not lost to a compaction; null: not asked yet. */
  loaded: number[] | null = null
  /** Replies with a finished shell command. */
  private replies = 0
  private slips = new Map<number, number[]>()
  private kept = 0
  private turn = { replies: 0, missed: 0, slips: {} as Record<string, number> }
  /** The person wrote about the mark, perhaps that it should go. Their word counts more. */
  private isMarkTheirs = false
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

  /** What the person wrote. */
  hears(text: string): void {
    if ([...LOOKALIKES].some(dot => text.includes(dot)) || /\bmiddle dot\b/i.test(text)) this.isMarkTheirs = true
  }

  /** One finished reply, by the descriptions of its shell commands; several are still one reply. */
  reply(descriptions: unknown[]): void {
    const said = descriptions.map(d => (typeof d === 'string' ? d.trim() : '')).filter(d => d !== '')
    if (descriptions.length > 0) this.replies += 1
    if (said.length === 0) return
    const missed = said.some(d => ![...d].slice(-2).some(c => LOOKALIKES.includes(c)))
    this.turn.replies += 1
    if (!missed) this.kept += 1
    else if (!this.isMarkTheirs) {
      this.turn.missed += 1
      this.slip(this.settings.lessons.mark)
    }
  }

  /** A slip against a lesson counts only when this chat was given it. */
  slip(lesson: number): void {
    if (!this.loaded?.includes(lesson)) return
    this.slips.set(lesson, [...(this.slips.get(lesson) ?? []), this.replies].slice(-this.settings.window))
    this.turn.slips[lesson] = (this.turn.slips[lesson] ?? 0) + 1
  }

  /** Whether this turn has anything for the log. */
  hasNews(): boolean {
    return this.turn.replies > 0 || Object.keys(this.turn.slips).length > 0
  }

  /** The lessons of the start, and those of them that are broken now. The one about commits comes later in a chat. */
  state(): { loaded: number; broken: number } {
    const { strikes, window, lessons } = this.settings
    const start = (this.loaded ?? []).filter(id => id !== lessons.commit)
    const broken = start.filter(id => {
      if (id === lessons.mark && this.kept < PROVEN) return false
      return (this.slips.get(id) ?? []).filter(at => at > this.replies - window).length >= strikes
    })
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
  take(): { replies: number; missed: number; slips?: Record<string, number> } {
    const { slips, ...seen } = this.turn
    this.turn = { replies: 0, missed: 0, slips: {} }
    return Object.keys(slips).length > 0 ? { ...seen, slips } : seen
  }

  startOver(): void {
    this.slips.clear()
    this.loaded = null
    this.kept = 0
    this.due = null
  }
}
