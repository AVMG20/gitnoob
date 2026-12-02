import { LanguageSupport, StreamLanguage, type StringStream } from '@codemirror/language'

/**
 * TOML, which no CodeMirror package colours: `# comments`, `[table]` and
 * `[[array]]` headers, keys (bare, quoted and dotted), the `=`, and values:
 * basic and literal strings on one line or over several, numbers in every
 * base, booleans, dates and times, arrays and inline tables. An array can run
 * over several lines, so the brackets that are open are carried line to line.
 *
 * The token names are lezer tags, coloured from the Shiki theme like any other
 * language (`SCOPES` in useCodeMirror.ts): a key is a property, as JSON's are,
 * and a header a type, so tables stand out the way sections do in PhpStorm.
 */

interface TomlState {
  /** What comes next: a key, or a value after its `=`. */
  at: 'key' | 'value'
  /** The brackets open in a value, innermost last: `[` arrays, `{` inline tables. */
  open: string
  /** The string a value is in, carried to the next line for `"""` and `'''`. */
  quote: string | null
}

const BARE_KEY = /^[A-Za-z0-9_-]+/
const QUOTED_KEY = /^("(?:[^"\\\n]|\\.)*"|'[^'\n]*')/
const DATE = /^\d{4}-\d{2}-\d{2}(?:[Tt ]\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:[Zz]|[+-]\d{2}:\d{2})?)?(?![\w:.-])/
const TIME = /^\d{2}:\d{2}:\d{2}(?:\.\d+)?(?![\w:.-])/
const NUMBER =
  /^[+-]?(?:0x[0-9A-Fa-f_]+|0o[0-7_]+|0b[01_]+|inf|nan|\d[\d_]*(?:\.[\d_]+)?(?:[eE][+-]?[\d_]+)?)(?![\w.-])/

function inString(stream: StringStream, state: TomlState): string {
  const quote = state.quote!
  const basic = quote[0] === '"'
  if (stream.match(quote)) {
    // A closing `"""` may have one or two more quotes in front of it that
    // belong to the text: `""""a""""` ends on the last three.
    if (quote.length === 3) stream.match(quote[0]!.repeat(2)) || stream.match(quote[0]!)
    state.quote = null
    return 'string'
  }
  if (basic && stream.match(/^\\(?:u[0-9A-Fa-f]{4}|U[0-9A-Fa-f]{8}|.|$)/)) return 'escape'
  const start = stream.pos
  stream.eatWhile((char) => char !== quote[0] && !(basic && char === '\\'))
  if (stream.pos === start) stream.next()
  return 'string'
}

/** After a value, a `,` or a closing bracket: what the next token is. */
function afterComma(state: TomlState) {
  state.at = state.open.endsWith('{') ? 'key' : 'value'
}

export const tomlLanguage = StreamLanguage.define<TomlState>({
  name: 'toml',
  startState: () => ({ at: 'key', open: '', quote: null }),
  copyState: (state) => ({ ...state }),
  token(stream, state) {
    if (stream.sol()) {
      // A one-line string left open ends with its line; `"""` does not.
      if (state.quote && state.quote.length === 1) state.quote = null
      if (!state.quote) {
        if (!state.open) state.at = 'key'
        else afterComma(state)
      }
    }
    if (state.quote) return inString(stream, state)
    if (stream.eatSpace()) return null
    const char = stream.peek()!
    if (char === '#') {
      stream.skipToEnd()
      return 'comment'
    }

    if (state.at === 'key') {
      // A table header, only at the top level: `[server]`, `[[bin]]`.
      if (!state.open && char === '[') {
        stream.match(/^\[\[?/)
        state.at = 'key'
        return 'squareBracket'
      }
      if (!state.open && char === ']') {
        stream.match(/^\]\]?/)
        return 'squareBracket'
      }
      if (char === '.') {
        stream.next()
        return 'punctuation'
      }
      if (char === '=') {
        stream.next()
        state.at = 'value'
        return 'operator'
      }
      if (char === '}' && state.open.endsWith('{')) {
        stream.next()
        state.open = state.open.slice(0, -1)
        state.at = 'value'
        return 'brace'
      }
      if (char === ',' && state.open.endsWith('{')) {
        stream.next()
        return 'separator'
      }
      if (stream.match(BARE_KEY) || stream.match(QUOTED_KEY)) {
        // A header's name is the table; anything else is a key in one.
        return isHeader(stream) ? 'typeName' : 'propertyName'
      }
      stream.next()
      return null
    }

    // A value.
    if (stream.match('"""') || stream.match("'''")) {
      state.quote = stream.current()
      return 'string'
    }
    if (char === '"' || char === "'") {
      stream.next()
      state.quote = char
      return 'string'
    }
    if (char === '[') {
      stream.next()
      state.open += '['
      return 'squareBracket'
    }
    if (char === '{') {
      stream.next()
      state.open += '{'
      state.at = 'key'
      return 'brace'
    }
    if (char === ']' || char === '}') {
      stream.next()
      state.open = state.open.slice(0, -1)
      return char === ']' ? 'squareBracket' : 'brace'
    }
    if (char === ',') {
      stream.next()
      afterComma(state)
      return 'separator'
    }
    if (stream.match(/^(?:true|false)(?![\w-])/)) return 'bool'
    if (stream.match(DATE) || stream.match(TIME)) return 'number'
    if (stream.match(NUMBER)) return 'number'
    stream.eatWhile((one) => !/[\s,\]}#]/.test(one))
    if (!stream.current()) stream.next()
    return null
  },
  languageData: { commentTokens: { line: '#' } }
})

/** Whether the key just read is inside a `[header]`: the line starts with `[`. */
function isHeader(stream: StringStream) {
  return /^\s*\[/.test(stream.string) && !/=/.test(stream.string.slice(0, stream.start))
}

export function toml(): LanguageSupport {
  return new LanguageSupport(tomlLanguage)
}
