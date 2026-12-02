import { describe, expect, it } from 'vitest'
import { highlightTree, tagHighlighter, tags as t } from '@lezer/highlight'
import { envLanguage, isEnvFile } from '~/composables/envLanguage'
import { editorLanguage, snippetLanguage } from '~/composables/useCodeMirror'

/** The tokens of a `.env` text, as `[text, kind]` pairs. */
function tokens(text: string): [string, string][] {
  const highlighter = tagHighlighter([
    { tag: t.comment, class: 'comment' },
    { tag: t.keyword, class: 'keyword' },
    { tag: t.definition(t.variableName), class: 'key' },
    { tag: t.operator, class: 'operator' },
    { tag: t.string, class: 'string' },
    { tag: t.special(t.variableName), class: 'interpolation' },
    { tag: t.escape, class: 'escape' },
    { tag: t.bool, class: 'bool' },
    { tag: t.number, class: 'number' }
  ])
  const out: [string, string][] = []
  highlightTree(envLanguage.parser.parse(text), highlighter, (from, to, kind) => {
    const last = out[out.length - 1]
    // A run the parser hands over in pieces is one token here.
    if (last && last[1] === kind && text.slice(from - last[0].length, from) === last[0] && kind === 'string') {
      last[0] += text.slice(from, to)
    } else out.push([text.slice(from, to), kind])
  })
  return out
}

describe('.env files', () => {
  it('are recognised by name, whatever follows the .env', () => {
    for (const path of ['.env', 'app/.env.local', '.env.example', '.env.production', 'docker/production.env']) {
      expect(isEnvFile(path), path).toBe(true)
    }
    for (const path of ['.envrc', 'environment.ts', 'env.json', '.envoy']) expect(isEnvFile(path), path).toBe(false)
  })

  it('load the language in the editor and for search snippets, and leave .env.json to JSON', async () => {
    expect(await editorLanguage('.env.local')).not.toBeNull()
    expect((await snippetLanguage('.env.example'))?.name).toBe('dotenv')
    expect((await snippetLanguage('config/prod.env'))?.name).toBe('dotenv')
    expect((await snippetLanguage('.env.json'))?.name).toBe('json')
  })

  it('colour comments, export, keys, the equals sign and values', () => {
    expect(tokens('# Mail settings\nexport MAIL_HOST=smtp.example.com\n')).toEqual([
      ['# Mail settings', 'comment'],
      ['export', 'keyword'],
      ['MAIL_HOST', 'key'],
      ['=', 'operator'],
      ['smtp.example.com', 'string']
    ])
  })

  it('pick out ${VAR} and $VAR in double quotes and bare values, not in single quotes', () => {
    expect(tokens('URL="http://${HOST}:$PORT/x\\n"\n')).toEqual([
      ['URL', 'key'],
      ['=', 'operator'],
      ['"http://', 'string'],
      ['${HOST}', 'interpolation'],
      [':', 'string'],
      ['$PORT', 'interpolation'],
      ['/x', 'string'],
      ['\\n', 'escape'],
      ['"', 'string']
    ])
    expect(tokens("RAW='${HOST}'\n").map(([, kind]) => kind)).toEqual(['key', 'operator', 'string'])
    expect(tokens('PATH=$HOME/bin\n')).toEqual([
      ['PATH', 'key'],
      ['=', 'operator'],
      ['$HOME', 'interpolation'],
      ['/bin', 'string']
    ])
  })

  it('carry a quoted value over lines, and tell a trailing comment from a # in a value', () => {
    const kinds = tokens('KEY="one\ntwo"\nNEXT=1\n')
    expect(kinds.find(([text]) => text.includes('two'))?.[1]).toBe('string')
    expect(kinds).toContainEqual(['NEXT', 'key'])
    expect(kinds).toContainEqual(['1', 'number'])
    expect(tokens('A=b#c # note\n')).toEqual([
      ['A', 'key'],
      ['=', 'operator'],
      ['b#c', 'string'],
      ['# note', 'comment']
    ])
    expect(tokens('DEBUG=true\n')).toContainEqual(['true', 'bool'])
  })
})
