import { describe, expect, it } from 'vitest'
import { highlightTree, tagHighlighter, tags as t } from '@lezer/highlight'
import { dockerfileLanguage } from '~/composables/dockerfileLanguage'
import { snippetLanguage } from '~/composables/useCodeMirror'
import { labelFor, languageFor } from '~/composables/useHighlight'

/** The coloured tokens of a Dockerfile, as `[text, kind]` pairs. */
function tokens(text: string): [string, string][] {
  const highlighter = tagHighlighter([
    { tag: t.comment, class: 'comment' },
    { tag: t.meta, class: 'meta' },
    { tag: t.keyword, class: 'keyword' },
    { tag: t.attributeName, class: 'flag' },
    { tag: t.typeName, class: 'stage' },
    { tag: t.propertyName, class: 'key' },
    { tag: t.operator, class: 'operator' },
    { tag: t.string, class: 'string' },
    { tag: t.escape, class: 'escape' },
    { tag: t.special(t.variableName), class: 'variable' },
    { tag: t.number, class: 'number' }
  ])
  const out: [string, string][] = []
  highlightTree(dockerfileLanguage.parser.parse(text), highlighter, (from, to, kind) => {
    out.push([text.slice(from, to), kind])
  })
  return out
}

const of = (out: [string, string][], kind: string) => out.filter(([, one]) => one === kind).map(([text]) => text)

describe('Dockerfile', () => {
  it('colours instructions, stages, flags, comments and directives', () => {
    const out = tokens(
      '# syntax=docker/dockerfile:1\n# build the app\nFROM node:20-alpine AS build\nWORKDIR /app\ncopy --from=build --chown=node /app/dist ./dist\nEXPOSE 8080 53/udp\n'
    )
    expect(of(out, 'meta')).toEqual(['# syntax=docker/dockerfile:1'])
    expect(of(out, 'comment')).toEqual(['# build the app'])
    expect(of(out, 'keyword')).toEqual(['FROM', 'AS', 'WORKDIR', 'copy', 'EXPOSE'])
    expect(of(out, 'stage')).toEqual(['build'])
    expect(of(out, 'flag')).toEqual(['--from', '--chown'])
    expect(of(out, 'string')).toEqual(['build', 'node'])
    expect(of(out, 'number')).toEqual(['8080', '53/udp'])
  })

  it('reads ENV, ARG and LABEL pairs with variables', () => {
    const out = tokens('ARG PHP_VERSION=8.3\nENV PATH="/app/bin:${PATH}" APP_ENV=prod\nENV LEGACY value\n')
    expect(of(out, 'key')).toEqual(['PHP_VERSION', 'PATH', 'APP_ENV', 'LEGACY'])
    expect(of(out, 'variable')).toEqual(['${PATH}'])
  })

  it('carries an instruction over `\\` lines and keeps comments inside it', () => {
    const out = tokens('RUN apt-get update \\\n    # the tools\n    && apt-get install -y git\nUSER app\n')
    expect(of(out, 'escape')).toEqual(['\\'])
    expect(of(out, 'comment')).toEqual(['    # the tools'])
    expect(of(out, 'operator')).toEqual(['&&'])
    expect(of(out, 'keyword')).toEqual(['RUN', 'USER'])
  })

  it('reads the JSON form and heredocs', () => {
    const out = tokens('CMD ["php-fpm", "-F"]\nRUN <<EOF\nFROM is not an instruction here\nEOF\nUSER app\n')
    expect(of(out, 'string')).toEqual(['"php-fpm"', '"-F"', 'FROM is not an instruction here'])
    expect(of(out, 'keyword')).toEqual(['CMD', 'RUN', '<<EOF', 'EOF', 'USER'])
  })

  it('is used for every Dockerfile name, in the editor and the diff', async () => {
    for (const path of ['Dockerfile', 'docker/Dockerfile.prod', 'api.dockerfile', 'Containerfile']) {
      expect((await snippetLanguage(path))?.name).toBe('dockerfile')
      expect(languageFor(path)).toBe('docker')
    }
    expect(labelFor('docker/Dockerfile.prod')).toBe('dockerfile')
    expect(labelFor('api.dockerfile')).toBe('dockerfile')
    expect((await snippetLanguage('docker-compose.yml'))?.name).toBe('yaml')
  })
})
