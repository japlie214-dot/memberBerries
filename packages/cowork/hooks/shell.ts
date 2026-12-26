// Whether a command hides that a test, a build or a linter failed: it runs into another command without
// `pipefail`, so the shell answers with the exit code of the last one, and that one only shows text: it
// answers the same whatever it reads. Read from the command alone.
// What is not plainly so is false: an unknown program, a shell text that is hard to read.

/** The command without its quoted texts, comments and here-documents; null when it is not surely readable. */
export function bare(command: string): string | null {
  let out = ''
  const waiting: { word: string; isIndented: boolean }[] = []
  for (let i = 0; i < command.length; ) {
    const c = command.charAt(i)
    if (c === '\\') {
      out += command.charAt(i + 1) === '\n' ? ' ' : '_'
      i += 2
    } else if (c === "'") {
      const end = command.indexOf("'", i + 1)
      // `$'…'` may hold an escaped quote.
      if (end < 0 || out.endsWith('$')) return null
      out += '_'
      i = end + 1
    } else if (c === '"') {
      let j = i + 1
      for (; j < command.length && command.charAt(j) !== '"'; j++) {
        // A command inside a text has quotes of its own.
        if (command.charAt(j) === '`' || command.startsWith('$(', j)) return null
        if (command.charAt(j) === '\\') j += 1
      }
      if (j >= command.length) return null
      out += '_'
      i = j + 1
    } else if (c === '`') {
      return null
    } else if (c === '#' && /(^|[\s;&|(])$/.test(out)) {
      const end = command.indexOf('\n', i)
      i = end < 0 ? command.length : end
    } else if (command.startsWith('<<<', i)) {
      out += ' '
      i += 3
    } else if (command.startsWith('<<', i)) {
      const found = /^<<(-?)[ \t]*(?:'([^'\n]+)'|"([^"\n]+)"|\\?([\w.-]+))/.exec(command.slice(i))
      if (!found) return null
      waiting.push({ word: found[2] ?? found[3] ?? found[4] ?? '', isIndented: found[1] === '-' })
      out += ' '
      i += found[0].length
    } else if (c === '\n' && waiting.length > 0) {
      i += 1
      for (const { word, isIndented } of waiting.splice(0)) {
        for (let isIn = true; isIn; ) {
          if (i >= command.length) return null
          const end = command.indexOf('\n', i)
          const line = command.slice(i, end < 0 ? command.length : end)
          i = end < 0 ? command.length : end + 1
          isIn = (isIndented ? line.replace(/^\t+/, '') : line) !== word
        }
      }
      out += '\n'
    } else {
      out += c
      i += 1
    }
  }
  return out
}

const BEFORE = String.raw`^\s*(?:(?:then|do|else|time|nice|if|while|until|!|\(|\{|command|env|timeout\s+[\d.]+[smh]?|[A-Za-z_]\w*=[^\s;|&()]*)\s*)*`
const CHECKS = String.raw`(?:cargo(?:\s+\+\S+)?\s+(?:test|build|check|clippy)|pytest|python3?\s+-m\s+(?:pytest|unittest)|(?:npm|pnpm|yarn)\s+(?:test|run\s+(?:test|build|lint))|npx\s+(?:jest|vitest|tsc|eslint)|go\s+(?:test|build|vet)|make\s+(?:test|check|build|lint))`
const CHECK = new RegExp(BEFORE + CHECKS + String.raw`(?=\s|$|\d?>)`)
/** Asked for help, a version, a list or a rehearsal, the program checks nothing. */
const IS_NO_CHECK = /\s(?:--?h(?:elp)?|--?version|-V|--?list|--collect-only|--co|--dry-run|-n|--showConfig|--fixtures|--markers)(?=\s|=|$)/

/** Programs whose exit code says nothing about what they read. `grep` is none: `… | grep -q ok` reports a failure. */
const ONLY_SHOWS = /^\s*(?:tail|head|cat|cut|sort|uniq|wc|nl|tr|fold|column)(?=\s|$)/

export function hidesFailure(command: string): boolean {
  // Whoever takes care of the exit codes in any way knows about them.
  if (/pipefail|pipestatus|\bset\b|\bsetopt\b|\beval\b|\balias\b/i.test(command)) return false
  const text = bare(command)
  if (text === null) return false
  // `>|` and `>&` are no pipes; `|&` is one.
  return text
    .replace(/>\|/g, '> ')
    .replace(/&>|>&/g, '> ')
    .replace(/\|&/g, '|')
    .split(/&&|\|\||[;&\n]/)
    .some(part => {
      const programs = part.split('|')
      const last = programs[programs.length - 1] ?? ''
      // Kept in a file, the text may be looked at by the next command.
      if (!ONLY_SHOWS.test(last) || last.includes('>')) return false
      return programs.slice(0, -1).some(one => CHECK.test(one) && !IS_NO_CHECK.test(one))
    })
}
