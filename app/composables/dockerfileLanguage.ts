import { LanguageSupport, StreamLanguage, type StringStream } from '@codemirror/language'

/**
 * Dockerfiles, which no CodeMirror package we ship colours: `# comments` and
 * `# syntax=` directives, the instruction (`FROM`, `RUN`, `COPY`, any case),
 * its `--flags`, `$VAR` and `${VAR:-default}`, quoted strings, the JSON form
 * of `CMD ["php-fpm"]`, `KEY=value` pairs of `ENV`, `ARG` and `LABEL`, the
 * stage name after `AS`, ports, the `\` that carries an instruction onto the
 * next line, and heredocs (`RUN <<EOF` … `EOF`), whose body is left as text.
 *
 * The token names are lezer tags, coloured from the Shiki theme like any other
 * language (`SCOPES` in useCodeMirror.ts).
 */

interface DockerState {
  /** The instruction the line belongs to, lower case; '' before one is read. */
  instruction: string
  /** Whether the flags right after the instruction are still being read. */
  flags: boolean
  /** A `--flag=` is waiting for its value. */
  value: boolean
  /** The previous word was `AS`, so this one names a stage. */
  stage: boolean
  /** The word that ends a heredoc being read, and the ones still to come. */
  heredocs: string[]
  /** A quote left open at the end of a continued line. */
  quote: string | null
  /** The line ended in `\`, so the next one goes on with the instruction. */
  continued: boolean
}

const INSTRUCTIONS = new Set([
  'add',
  'arg',
  'cmd',
  'copy',
  'entrypoint',
  'env',
  'expose',
  'from',
  'healthcheck',
  'label',
  'maintainer',
  'onbuild',
  'run',
  'shell',
  'stopsignal',
  'user',
  'volume',
  'workdir'
])

/** Instructions that take `KEY=value` pairs. */
const PAIRS = new Set(['arg', 'env', 'label'])

const VARIABLE = /^\$(?:\{[^}\n]*\}|[A-Za-z_]\w*)/
const HEREDOC = /^<<-?(["']?)([A-Za-z_]\w*)\1/

function inQuote(stream: StringStream, state: DockerState): string {
  const quote = state.quote!
  if (stream.peek() === quote) {
    stream.next()
    state.quote = null
    return 'string'
  }
  if (quote === '"') {
    if (stream.match(VARIABLE)) return 'variableName.special'
    if (stream.match(/^\\./)) return 'escape'
  }
  const start = stream.pos
  stream.eatWhile((char) => char !== quote && !(quote === '"' && (char === '$' || char === '\\')))
  if (stream.pos === start) stream.next()
  return 'string'
}

export const dockerfileLanguage = StreamLanguage.define<DockerState>({
  name: 'dockerfile',
  startState: () => ({
    instruction: '',
    flags: false,
    value: false,
    stage: false,
    heredocs: [],
    quote: null,
    continued: false
  }),
  copyState: (state) => ({ ...state, heredocs: [...state.heredocs] }),
  token(stream, state) {
    if (stream.sol()) {
      // A heredoc's body runs to the line holding only its word.
      const ending = state.heredocs[0]
      if (ending && !state.continued) {
        if (stream.match(new RegExp(`^\\s*${ending}\\s*$`))) {
          state.heredocs.shift()
          if (!state.heredocs.length) state.instruction = ''
          return 'keyword'
        }
        stream.skipToEnd()
        return 'string'
      }
      if (!state.continued) {
        state.instruction = ''
        state.quote = null
      }
      const going = state.continued
      state.continued = false
      // A comment line, even in the middle of a continued `RUN`, which goes
      // on after it.
      if (stream.match(/^\s*#/)) {
        stream.skipToEnd()
        state.continued = going
        return /^\s*#\s*(syntax|escape|check)\s*=/i.test(stream.string) && !state.instruction ? 'meta' : 'comment'
      }
    }
    if (state.quote) return inQuote(stream, state)
    if (stream.eatSpace()) return null

    // `\` at the end of a line: the instruction goes on below.
    if (stream.match(/^\\\s*$/)) {
      state.continued = true
      return 'escape'
    }

    if (!state.instruction) {
      const word = stream.match(/^[A-Za-z]+/) as RegExpMatchArray | null
      if (word && INSTRUCTIONS.has(word[0].toLowerCase())) {
        state.instruction = word[0].toLowerCase()
        state.flags = true
        state.value = false
        state.stage = false
        return 'keyword'
      }
      stream.skipToEnd()
      return null
    }

    // `ONBUILD RUN …`, `HEALTHCHECK CMD …`: the instruction after it.
    if ((state.instruction === 'onbuild' || state.instruction === 'healthcheck') && !state.flags) {
      const word = stream.match(/^[A-Za-z]+(?=\s|$)/, false) as RegExpMatchArray | null
      if (word && (INSTRUCTIONS.has(word[0].toLowerCase()) || /^none$/i.test(word[0]))) {
        stream.match(word[0])
        state.instruction = word[0].toLowerCase()
        state.flags = true
        return 'keyword'
      }
    }

    // `--from=build`, `--chown=www-data`, `--mount=type=cache,target=/root`.
    if (state.flags) {
      // A space ends a flag's value.
      if (/\s/.test(stream.string.charAt(stream.pos - 1))) state.value = false
      if (stream.match(/^--[A-Za-z][\w-]*/)) {
        state.value = stream.peek() === '='
        return 'attributeName'
      }
      if (state.value) {
        if (stream.match(/^=/)) return 'operator'
        // The flag's value, up to the next space.
        if (stream.match(VARIABLE)) return 'variableName.special'
        stream.eatWhile((char) => !/[\s$]/.test(char))
        if (stream.current()) return 'string'
      }
      state.flags = false
    }

    const heredoc = stream.match(HEREDOC) as RegExpMatchArray | null
    if (heredoc) {
      state.heredocs.push(heredoc[2]!)
      return 'keyword'
    }
    if (stream.match(VARIABLE)) return 'variableName.special'
    const char = stream.peek()!
    if (char === '"' || char === "'") {
      stream.next()
      state.quote = char
      return 'string'
    }
    if (char === '[' || char === ']') {
      stream.next()
      return 'squareBracket'
    }
    if (char === ',') {
      stream.next()
      return 'separator'
    }

    if (state.instruction === 'from') {
      if (stream.match(/^as(?=\s)/i)) {
        state.stage = true
        return 'keyword'
      }
      if (state.stage && stream.match(/^[\w.-]+/)) {
        state.stage = false
        return 'typeName'
      }
    }
    if (PAIRS.has(state.instruction)) {
      if (stream.match(/^[A-Za-z_][\w.-]*(?==)/)) return 'propertyName'
      if (stream.match(/^=/)) return 'operator'
      // `ENV KEY value`, the old form: the first word is the key.
      if (stream.string.slice(0, stream.start).trim().split(/\s+/).length === 1 && stream.match(/^[A-Za-z_][\w.-]*(?=\s)/)) {
        return 'propertyName'
      }
    }
    if ((state.instruction === 'expose' || state.instruction === 'stopsignal') && stream.match(/^\d+(?:-\d+)?(?:\/(?:tcp|udp))?(?=\s|$)/)) {
      return 'number'
    }
    if (state.instruction === 'run' || state.instruction === 'cmd' || state.instruction === 'entrypoint') {
      if (stream.match(/^(?:&&|\|\||[|;])/)) return 'operator'
    }
    stream.eatWhile((one) => !/[\s"'$\\,[\]]/.test(one) && !(one === '=' && PAIRS.has(state.instruction)))
    if (!stream.current()) stream.next()
    return null
  },
  languageData: { commentTokens: { line: '#' } }
})

/** Dockerfiles go by name: `Dockerfile`, `Dockerfile.prod`, `api.dockerfile`, `Containerfile`. */
export function isDockerfile(name: string) {
  const file = name.toLowerCase()
  return (
    file === 'dockerfile' ||
    file === 'containerfile' ||
    file.startsWith('dockerfile.') ||
    file.startsWith('containerfile.') ||
    file.endsWith('.dockerfile') ||
    file.endsWith('.containerfile')
  )
}

export function dockerfile(): LanguageSupport {
  return new LanguageSupport(dockerfileLanguage)
}
