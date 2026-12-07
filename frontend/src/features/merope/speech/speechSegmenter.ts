import type { MeropeSpeechSource } from '@myriad/figure/speech'
import { getDefaultLocale } from '../../../i18n'
import { speakableText } from './speakableText'

export type SpeechInterruptMode = 'queue' | 'replace' | 'interrupt'

export interface SpeechSegment {
  segmentId: string
  sequence: number
  text: string
  messageId: string
  generation: number
  source?: MeropeSpeechSource
  interrupt: SpeechInterruptMode
  locale?: string
}

const CJK_SENTENCE_END = /[。！？!?…]/
const MAX_CHARS = 120
const MIN_CHARS = 4
/**
 * How much has to come before a comma for the first segment to end there,
 * in rough syllables (`spokenWeight`): she starts speaking sooner, but not
 * with a clipped two-syllable fragment ("Hi,", "好的，").
 */
const MIN_COMMA_WEIGHT = 4

export class SpeechSegmenter {
  private raw = ''
  private spokenOffset = 0
  private sequence = 0
  private readonly messageId: string
  private readonly generation: number
  private readonly locale: string

  constructor(
    messageId: string,
    generation = 0,
    locale = getDefaultLocale(),
    private readonly source: MeropeSpeechSource = 'reply',
  ) {
    this.messageId = messageId
    this.generation = generation
    this.locale = locale
  }

  push(
    token: string,
    interrupt: SpeechInterruptMode = 'queue',
  ): SpeechSegment[] {
    this.raw += token
    return this.flush(false, interrupt)
  }

  end(interrupt: SpeechInterruptMode = 'queue'): SpeechSegment[] {
    return this.flush(true, interrupt)
  }

  private flush(
    force: boolean,
    interrupt: SpeechInterruptMode,
  ): SpeechSegment[] {
    const spoken = speakableText(
      this.raw.slice(0, stableRawEnd(this.raw, force)),
    )
    const sealed = force || blockFenceOpen(this.raw)
    while (
      this.spokenOffset < spoken.length &&
      /\s/.test(spoken[this.spokenOffset]!)
    ) {
      this.spokenOffset += 1
    }
    const remaining = spoken.slice(this.spokenOffset)
    const cut = nextCut(remaining, sealed, this.sequence === 0)
    if (cut <= 0) {
      if (force) {
        this.raw = ''
        this.spokenOffset = 0
      }
      return []
    }
    const text = remaining.slice(0, cut).trim()
    this.spokenOffset += cut
    if (!text) return force ? this.flush(true, interrupt) : []
    this.sequence += 1
    const segment: SpeechSegment = {
      segmentId: `${this.messageId}:${this.sequence}`,
      sequence: this.sequence,
      text,
      messageId: this.messageId,
      generation: this.generation,
      source: this.source,
      interrupt,
      ...(this.locale ? { locale: this.locale } : {}),
    }
    const more = this.flush(force, force ? 'queue' : interrupt)
    if (more.length > 0) return [segment, ...more]
    return [segment]
  }
}

function stableRawEnd(raw: string, force: boolean): number {
  let end = raw.length
  const code = openCode(raw)
  if (code.fence >= 0) end = code.fence
  else if (code.tick >= 0) end = code.tick
  if (force) return end
  const prose = openProseStart(raw)
  if (prose >= 0 && prose < end) end = prose
  return end
}

function blockFenceOpen(raw: string): boolean {
  const fence = openCode(raw).fence
  return fence === 0 || (fence > 0 && raw[fence - 1] === '\n')
}

function openCode(raw: string): { fence: number; tick: number } {
  let index = 0
  let fence = -1
  let tick = -1
  while (index < raw.length) {
    if (raw.startsWith('```', index)) {
      fence = fence >= 0 ? -1 : index
      index += 3
      continue
    }
    if (fence >= 0) {
      index += 1
      continue
    }
    if (raw[index] === '`') tick = tick >= 0 ? -1 : index
    index += 1
  }
  return { fence, tick }
}

function openProseStart(raw: string): number {
  let end = -1
  const link = openLinkStart(raw)
  if (link >= 0) end = link
  const tag = openTagStart(raw)
  if (tag >= 0 && (end < 0 || tag < end)) end = tag
  const url = TRAILING_URL.exec(raw)?.index ?? -1
  if (url >= 0 && (end < 0 || url < end)) end = url
  return end
}

const TRAILING_URL = /(?:\bwww|\bhttp)\S*$/i

function openLinkStart(raw: string): number {
  for (let i = 0; i < raw.length; i++) {
    if (raw[i] !== '[') continue
    const close = raw.indexOf(']', i)
    if (close < 0 || close + 1 >= raw.length) return i
    if (raw[close + 1] !== '(') {
      i = close
      continue
    }
    const paren = raw.indexOf(')', close)
    if (paren < 0) return i
    i = paren
  }
  return -1
}

function openTagStart(raw: string): number {
  const at = raw.lastIndexOf('<')
  if (at < 0 || raw.includes('>', at)) return -1
  const next = raw[at + 1]
  if (next && !/[a-z/]/i.test(next)) return -1
  return at
}

/** `first`: the message's first segment, which may also end at a comma. */
function nextCut(text: string, force: boolean, first: boolean): number {
  if (!text) return 0
  if (first) {
    const window = text.slice(0, MAX_CHARS)
    const comma = firstCommaCut(window)
    const end = firstSentenceEndAtLeast(window, MIN_CHARS)
    if (comma > 0 && (end < MIN_CHARS || comma < end)) return comma
  }
  if (text.length >= MAX_CHARS) {
    const window = text.slice(0, MAX_CHARS)
    const end = lastSentenceEnd(window)
    if (end >= MIN_CHARS) return end
    const space = window.lastIndexOf(' ')
    return space >= MIN_CHARS ? space : MAX_CHARS
  }
  const end = firstSentenceEndAtLeast(text, MIN_CHARS)
  if (end >= MIN_CHARS) return end
  const newline = firstNewlineAtLeast(text, MIN_CHARS)
  if (newline >= MIN_CHARS) return newline
  return force ? text.length : 0
}

function firstSentenceEndAtLeast(text: string, minChars: number): number {
  for (let i = 0; i < text.length; i++) {
    const end = sentenceEndAfter(text, i)
    if (end >= minChars) return end
  }
  return -1
}

/**
 * Just past the first comma (`，`, or `,` already followed by whitespace, so
 * a streamed "1,000" is never cut) with at least `MIN_COMMA_WEIGHT`
 * before it, on the first line; -1 if none. Not a cut: `、` (it only
 * separates the items of a list), a comma between numbers ("1, 2", and
 * one after a number until what follows it is seen), or
 * one inside brackets not yet closed ("[1, 2]", "（比如，").
 */
function firstCommaCut(text: string): number {
  let open = 0
  for (let i = 0; i < text.length; i++) {
    const ch = text[i]!
    if (ch === '\n') return -1
    if ('([（【'.includes(ch)) open += 1
    else if (')]）】'.includes(ch)) open = Math.max(0, open - 1)
    if (ch !== '，' && ch !== ',') continue
    if (open > 0) continue
    if (ch === ',' && !/\s/.test(text[i + 1] ?? '')) continue
    const next = text.slice(i + 1).match(/\S/u)?.[0]
    // After a number, wait to see that no number follows.
    if (/\d/.test(text[i - 1] ?? '') && (!next || /\d/.test(next))) continue
    if (spokenWeight(text.slice(0, i)) < MIN_COMMA_WEIGHT) continue
    let end = i + 1
    while (end < text.length && /[”’"')\]]/.test(text[end]!)) end += 1
    return end
  }
  return -1
}

/**
 * Rough syllables in `text`: one for each Han or kana character, two for
 * each run of Latin letters or digits (a word); punctuation and spaces
 * count nothing.
 */
function spokenWeight(text: string): number {
  const cjk =
    text.match(/[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]/gu)
      ?.length ?? 0
  const words = text.match(/[a-z0-9]+/gi)?.length ?? 0
  return cjk + 2 * words
}

function firstNewlineAtLeast(text: string, minChars: number): number {
  for (let i = 0; i < text.length; i++) {
    if (text[i] === '\n' && i + 1 >= minChars) return i + 1
  }
  return -1
}

function lastSentenceEnd(text: string): number {
  for (let i = text.length - 1; i >= 0; i--) {
    const end = sentenceEndAfter(text, i)
    if (end > 0) return end
  }
  return -1
}

const PERIOD_ABBREVIATIONS = new Set([
  'mr',
  'mrs',
  'ms',
  'dr',
  'prof',
  'st',
  'jr',
  'sr',
  'vs',
  'inc',
  'ltd',
  'fig',
  'no',
])

/** ASCII `.` needs a following space and is not a decimal. */
function sentenceEndAfter(text: string, index: number): number {
  const ch = text[index]
  if (!ch) return -1
  if (CJK_SENTENCE_END.test(ch)) {
    let end = index + 1
    while (end < text.length && /[”’"')\]]/.test(text[end]!)) end += 1
    return end
  }
  if (ch !== '.') return -1
  const prev = text[index - 1]
  const next = text[index + 1]
  if (prev && /\d/.test(prev) && next && /\d/.test(next)) return -1
  if (next && !/\s/.test(next) && !/[”’"')\]]/.test(next)) return -1
  let end = index + 1
  while (end < text.length && /[”’"')\]]/.test(text[end]!)) end += 1
  if (isPeriodAbbreviation(text, index)) return -1
  const first = text.slice(end).match(/\S/u)?.[0]
  if (first && !looksLikeSentenceStart(first)) return -1
  return end
}

function isPeriodAbbreviation(text: string, periodIndex: number): boolean {
  let start = periodIndex - 1
  while (start >= 0 && /[A-Z]/i.test(text[start]!)) start -= 1
  const word = text.slice(start + 1, periodIndex)
  return PERIOD_ABBREVIATIONS.has(word.toLowerCase())
}

function looksLikeSentenceStart(ch: string): boolean {
  return (
    /\p{Lu}/u.test(ch) ||
    /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]/u.test(ch)
  )
}
