// Whether the agent still follows what it was told at the start of the chat. memb asks for a mark at
// the end of every shell command's description. Of the last `window` replies that ran one, `strikes`
// without it mean that the early instructions no longer count: the chat is compacted once it is idle,
// and the lessons come back. Each strike goes by itself when enough newer replies followed it.
export type Settings = { enabled: boolean; strikes: number; window: number; min_tokens: number; mark: string }

// An agent that never took up the mark says nothing about the length of the chat.
const PROVEN = 5

export class Counter {
  /** Of the last replies that ran a described command, oldest first: whether the mark was missing. */
  private recent: boolean[] = []
  private kept = 0
  private turn = { replies: 0, missed: 0 }
  model = ''
  /** The length at which a compaction became due. */
  due: number | null = null

  /** Hears how the next compaction ends, whoever asked for it: true when it took place. */
  heard: ((tookPlace: boolean) => void) | null = null

  constructor(readonly settings: Settings, readonly canCompact: boolean, readonly hasTerminal: boolean) {}

  /** One finished reply, by the descriptions of its shell commands; several are still one reply. */
  reply(descriptions: unknown[]): void {
    const said = descriptions.map(d => (typeof d === 'string' ? d.trim() : '')).filter(d => d !== '')
    if (said.length === 0) return
    const missed = said.some(d => !d.endsWith(this.settings.mark))
    this.recent = [...this.recent, missed].slice(-this.settings.window)
    this.turn.replies += 1
    if (missed) this.turn.missed += 1
    else this.kept += 1
  }

  /** Whether this turn ran any described command. */
  hasNews(): boolean {
    return this.turn.replies > 0
  }

  last(): { seen: number; missed: number } {
    return { seen: this.recent.length, missed: this.recent.filter(Boolean).length }
  }

  /** Judges the turn that ended at this length of the chat. */
  judge(tokens: number): void {
    if (!this.canCompact) return
    const { strikes, min_tokens } = this.settings
    if (this.last().missed >= strikes && this.kept >= PROVEN && tokens >= min_tokens) this.due = tokens
  }

  /** What was seen since the last time, for the log. */
  take(): { replies: number; missed: number } {
    const seen = this.turn
    this.turn = { replies: 0, missed: 0 }
    return seen
  }

  startOver(): void {
    this.recent = []
    this.kept = 0
    this.due = null
  }
}
