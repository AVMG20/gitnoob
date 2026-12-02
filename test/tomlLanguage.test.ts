import { describe, expect, it } from 'vitest'
import { highlightTree, tagHighlighter, tags as t } from '@lezer/highlight'
import { tomlLanguage } from '~/composables/tomlLanguage'
import { snippetLanguage } from '~/composables/useCodeMirror'
import { languageFor } from '~/composables/useHighlight'

/** The coloured tokens of a TOML text, as `[text, kind]` pairs. */
function tokens(text: string): [string, string][] {
  const highlighter = tagHighlighter([
    { tag: t.comment, class: 'comment' },
    { tag: t.typeName, class: 'table' },
    { tag: t.propertyName, class: 'key' },
    { tag: t.operator, class: 'operator' },
    { tag: t.string, class: 'string' },
    { tag: t.escape, class: 'escape' },
    { tag: t.bool, class: 'bool' },
    { tag: t.number, class: 'number' }
  ])
  const out: [string, string][] = []
  highlightTree(tomlLanguage.parser.parse(text), highlighter, (from, to, kind) => {
    const last = out[out.length - 1]
    if (last && last[1] === kind && kind === 'string' && text.slice(from - last[0].length, from) === last[0]) {
      last[0] += text.slice(from, to)
    } else out.push([text.slice(from, to), kind])
  })
  return out
}

describe('TOML', () => {
  it('colours headers, keys, values and comments', () => {
    expect(tokens('[package]\nname = "gitnoob" # the app\nedition = 2021\npublish = false\n')).toEqual([
      ['package', 'table'],
      ['name', 'key'],
      ['=', 'operator'],
      ['"gitnoob"', 'string'],
      ['# the app', 'comment'],
      ['edition', 'key'],
      ['=', 'operator'],
      ['2021', 'number'],
      ['publish', 'key'],
      ['=', 'operator'],
      ['false', 'bool']
    ])
  })

  it('reads dotted headers, inline tables and arrays over several lines', () => {
    const out = tokens(
      '[[bin]]\n[target.\'cfg(unix)\'.dependencies]\nserde = { version = "1", features = [\n  "derive",\n] }\n'
    )
    expect(out.filter(([, kind]) => kind === 'table').map(([text]) => text)).toEqual(['bin', 'target', "'cfg(unix)'", 'dependencies'])
    expect(out.filter(([, kind]) => kind === 'key').map(([text]) => text)).toEqual(['serde', 'version', 'features'])
    expect(out.filter(([, kind]) => kind === 'string').map(([text]) => text)).toEqual(['"1"', '"derive"'])
  })

  it('keeps a multi-line string open across lines, with escapes in basic strings only', () => {
    const out = tokens('a = """\nline \\n\n"""\nb = \'C:\\path\'\n')
    expect(out).toContainEqual(['\\n', 'escape'])
    expect(out).toContainEqual(["'C:\\path'", 'string'])
    expect(out.filter(([, kind]) => kind === 'key').map(([text]) => text)).toEqual(['a', 'b'])
  })

  it('colours dates and numbers in other bases', () => {
    const out = tokens('when = 1979-05-27T07:32:00Z\nmask = 0o755\nbig = 1_000\n')
    expect(out.filter(([, kind]) => kind === 'number').map(([text]) => text)).toEqual([
      '1979-05-27T07:32:00Z',
      '0o755',
      '1_000'
    ])
  })
})

describe('lock files', () => {
  it('are coloured in the language each is written in, in the editor and the diff', async () => {
    expect((await snippetLanguage('Cargo.lock'))?.name).toBe('toml')
    expect((await snippetLanguage('composer.lock'))?.name).toBe('json')
    expect((await snippetLanguage('src/poetry.lock'))?.name).toBe('toml')
    expect((await snippetLanguage('pyproject.toml'))?.name).toBe('toml')
    expect(languageFor('composer.lock')).toBe('json')
    expect(languageFor('yarn.lock')).toBe('yaml')
    expect(languageFor('Cargo.lock')).toBe('toml')
  })
})
