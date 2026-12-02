import { LanguageSupport, StreamLanguage, type StringStream } from '@codemirror/language'

/**
 * `.env` files, which no CodeMirror package colours: `# comments`, an
 * `export ` in front, the `KEY`, the `=`, and the value, quoted or not, with
 * `${VAR}` and `$VAR` picked out where the value is not in single quotes. A
 * double-quoted value can run over several lines.
 *
 * The token names are lezer tags, so the value is a string, the key a
 * variable's definition and the interpolation a special variable, coloured
 * from the Shiki theme like any other language (`SCOPES` in useCodeMirror.ts).
 */

interface EnvState {
  /** What the line expects next. */
  at: 'key' | 'equals' | 'value'
  /** The quote a value is open in, carried to the next line. */
  quote: string | null
}

const INTERPOLATION = /^\$(\{[^}\n]*\}|[A-Za-z_]\w*)/

function inQuote(stream: StringStream, state: EnvState): string {
  const quote = state.quote!
  const expands = quote !== "'"
  if (stream.peek() === quote) {
    stream.next()
    state.quote = null
    return 'string'
  }
  if (expands && stream.match(INTERPOLATION)) return 'variableName.special'
  if (expands && stream.match(/^\\./)) return 'escape'
  const start = stream.pos
  stream.eatWhile((char) => char !== quote && !(expands && (char === '$' || char === '\\')))
  // A `$` that starts nothing, or a `\` at the end of a line.
  if (stream.pos === start) stream.next()
  return 'string'
}

export const envLanguage = StreamLanguage.define<EnvState>({
  name: 'dotenv',
  startState: () => ({ at: 'key', quote: null }),
  copyState: (state) => ({ ...state }),
  token(stream, state) {
    if (state.quote) return inQuote(stream, state)
    if (stream.sol()) state.at = 'key'
    if (stream.eatSpace()) return null
    const char = stream.peek()
    if (state.at === 'key') {
      if (char === '#') {
        stream.skipToEnd()
        return 'comment'
      }
      if (stream.match(/^export(?=[ \t]+[A-Za-z_])/)) return 'keyword'
      if (stream.match(/^[A-Za-z_][\w.-]*/)) {
        state.at = 'equals'
        return 'variableName.definition'
      }
      stream.skipToEnd()
      return null
    }
    if (state.at === 'equals') {
      if (stream.eat('=') || stream.eat(':')) {
        state.at = 'value'
        return 'operator'
      }
      stream.skipToEnd()
      return null
    }
    // The value. A `#` after a space starts a comment; one inside a word
    // (`KEY=a#b`) does not.
    const before = stream.pos > 0 ? stream.string[stream.pos - 1]! : ''
    if (char === '#' && (before === ' ' || before === '\t')) {
      stream.skipToEnd()
      return 'comment'
    }
    if (char === '"' || char === "'" || char === '`') {
      stream.next()
      state.quote = char
      return 'string'
    }
    if (stream.match(INTERPOLATION)) return 'variableName.special'
    const start = stream.pos
    stream.eatWhile((one) => one !== '$' && !/\s/.test(one))
    if (stream.pos === start) stream.next()
    const word = stream.current()
    if (/^(true|false)$/i.test(word)) return 'bool'
    if (/^null$/i.test(word)) return 'null'
    if (/^-?\d+(\.\d+)?$/.test(word)) return 'number'
    return 'string'
  },
  languageData: { commentTokens: { line: '#' } }
})

export function env(): LanguageSupport {
  return new LanguageSupport(envLanguage)
}

/** Whether a file is a `.env`: `.env`, `.env.local`, `.env.example`, `production.env`. */
export function isEnvFile(path: string): boolean {
  const name = path.slice(path.lastIndexOf('/') + 1).toLowerCase()
  return name === '.env' || name.startsWith('.env.') || name.endsWith('.env')
}
