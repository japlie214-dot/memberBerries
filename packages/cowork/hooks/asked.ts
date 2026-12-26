// Whether the person may have asked for what a lesson of memb warns about. Their word goes before a
// lesson, so then it is no slip. Broad on purpose: a word too many only means that a slip is missed.
export type Subject = 'wait' | 'output' | 'commit' | 'failure'
export const SUBJECTS: readonly Subject[] = ['wait', 'output', 'commit', 'failure']

const WORDS: Record<Subject, RegExp> = {
  wait: /foreground|background|time ?-?outs?\b|\bwait|\bblock|\bsleep\b|\b(minutes?|hours?|long|longer|slow|slowly|patient|patience|rush|hurry|until|till|finish\w*|stay|sit|watch|monitor|synchronous\w*|in front|directly|one (by|after))\b|\b(take|have|got) (your|all the|some|plenty of) time\b|\blet it (run|go|work|be)\b|\b(do not|don'?t|never|without) (stop\w*|leav\w*|mov\w*|hand\w*)|tunggu|menit|\bjam\b|latar|sampai|selesai|\blama\b|sabar|santai|pelan/i,
  output: /\boutputs?\b|\bprint|\bcat\b|\b(see|check|give|paste|want|open|look)\b[^.\n]{0,30}\blogs?\b|\bread\b|\b(all|whole|entire|entirety|full|fully|raw|everything|verbatim|verbose|details?|detailed|dump|quote|copy|list)\b|\b(complete|every)\b[^.\n]{0,20}\b(text|contents?|files?|lines?|results?|pages?|code|list)\b|\bshow\b|word (for|by) word|line by line|truncat|uncut|\b(do not|don'?t|never|without) (skip|shorten|summari|cut|leav)\w*|semua|seluruh|lengkap|tampilkan|cetak|\bisi\b|\bbaca|\blihat|rinci/i,
  // Whoever says more about a commit than that there shall be one may say how.
  commit: /\bcommit(?!\W*$)(?!(ted)?( it| this| that| them| the work| your work| the changes| and push( it)?)*\W*$)|\bmessages?\b[^.\n]{0,40}\b(short|brief|simple|one|line)|\b(short|brief|simple|one[- ]line)\b[^.\n]{0,40}\bmessages?\b|conventional|\bpesan\b/im,
  failure: /\btail\b|\bhead\b|\bgrep\b|\bpipe|exit (code|status)|ignore|\b(first|last|only|just)\b[^.\n]{0,20}\b(lines?|results?|summary|errors?|failures?|failed|end|outcome)\b|\b(short|shorten|summar\w+|filter|brief|briefly|quiet|quietly)\b|\b(don'?t|doesn'?t|not|never) (care|matter|mind)\b|no matter|even if|abaikan|ringkas|singkat|hanya|terakhir/i,
}
/** Words that show a language whose requests the lists above know: English and Indonesian. */
const KNOWN = /\b(the|to|of|it|its|for|and|you|your|this|that|with|please|make|yes|not|are|how|what|we|my|let|if|use|from|now|does|can|by|or|be|when|where|which|who|only|first|before|after|than|they|them|their|there|should|must|never|always|every|more|has|have|about|into|without|yang|dan|ini|itu|untuk|tidak|bisa|saya|kamu|jangan|sudah|tolong)\b/i

/** What the person themself wrote: without what Claude Code and the app put beside it. */
export function ownWords(text: string): string {
  return text
    .replace(/<(system-reminder|task-notification|local-command-\w+|side-sessions-event|ci-monitor-event|bash-stdout|bash-stderr)\b[\s\S]*?<\/\1>/g, ' ')
    .replace(/^\[SYSTEM NOTIFICATION[^\n]*\n(?:[^\n]+\n?)*/gm, ' ')
    .trim()
}

/** What a text may ask for. One in a language memb does not know may ask for anything. */
export function mayAsk(text: string): Subject[] {
  const words = text.split(/\s+/).filter(word => /\p{L}{2}/u.test(word))
  const isForeign = /[^\p{ASCII}\p{P}\p{S}\p{M}\p{Z}\p{N}]/u.test(text) || (words.length >= 4 && !KNOWN.test(text))
  return isForeign ? [...SUBJECTS] : SUBJECTS.filter(subject => WORDS[subject].test(text))
}

/** Whether the person named this very command, or a part of it that they put in quotes. */
export function namesCommand(text: string, command: string): boolean {
  const flat = (s: string) => s.replace(/\s+/g, ' ').trim()
  const said = flat(text)
  const ran = flat(command)
  if (ran.length >= 2 && said.includes(ran)) return true
  return [...said.matchAll(/["'`]([^"'`]{3,})["'`]/g)].some(quoted => ran.includes((quoted[1] ?? '').trim()))
}
