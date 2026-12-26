/** How a memory came into the chat: memb recalled it, or the agent found, opened, saved or changed it. */
export type Use = 'recalled' | 'found' | 'opened' | 'saved' | 'changed'
export type Touched = { id: number; use: Use; atMs: number }
export type Memory = {
  id: number
  form: string
  title: string
  desc: string
  isActive: boolean
  uses: Use[]
  recalled: number
  /** Only its title was shown, in the list about the project. */
  isListed: boolean
  atMs: number
}
/** Of memb's lessons that the chat began with, how many are broken now. */
export type Attention = { loaded: number; broken: number }
export type Shown = { memories: Memory[]; problem: string | null }

declare module 'claude-code' {
  interface PluginState {
    memb: {
      shown: Shaped<Shown>
      touched: Shaped<Touched[]>
      unfolded: Shaped<string>
      attention: Shaped<Attention>
    }
  }
}
