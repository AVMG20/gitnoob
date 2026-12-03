import type { Extension } from '@codemirror/state'
import { hoverTooltip, EditorView, type Tooltip } from '@codemirror/view'
import { highlightingFor, syntaxTree, type Language } from '@codemirror/language'
import { highlightTree } from '@lezer/highlight'
import { snippetLanguage } from './useCodeMirror'

/**
 * What the pointer resting on a name shows, as PhpStorm's quick documentation
 * does: the header of its definition, coloured, the doc comment over it, and
 * where it is. Asked of `quick_info` (symbols.rs), the same index ⌘-click
 * goes through, after the pointer has rested for a moment.
 */

export interface QuickInfo {
  name: string
  kind: string
  path: string
  line: number
  signature: string
  doc: string
  count: number
  /** Where it lives, when the language says: `laravel::config::database`. */
  container?: string
}

/** How long the pointer rests on a name before it is asked about. */
export const QUICK_INFO_DELAY = 650

export interface QuickInfoOptions {
  /** The file's path, for the backend and for the language to colour the header in. */
  path: () => string
  /** Whether names in this file can be looked up at all. */
  enabled: () => boolean
  /** Asks the backend. */
  ask: (offset: number, text: string) => Promise<QuickInfo | null>
  /** Opens a definition at its line. */
  open: (path: string, line: number) => void
}

const NOT_NAMES = /Comment|String|Text$|Content|Escape|Regexp|Template|Number|Integer|Float/

/** The header in the editor's colours, parsed as a fragment of its language. */
function paintSignature(view: EditorView, code: string, language: Language | null, into: HTMLElement) {
  if (!language) {
    into.textContent = code
    return
  }
  const tree = language.parser.parse(code)
  let pos = 0
  const add = (end: number, cls: string) => {
    if (end <= pos) return
    const span = document.createElement('span')
    if (cls) span.className = cls
    span.textContent = code.slice(pos, end)
    into.append(span)
    pos = end
  }
  highlightTree(tree, { style: (tags) => highlightingFor(view.state, tags) }, (from, to, cls) => {
    add(from, '')
    add(to, cls)
  })
  add(code.length, '')
}

/**
 * `code`, [`Name`] and [text](url) inside a line of prose, as text and
 * `<code>` elements: what Rust's and TypeScript's doc comments are written in.
 */
export function paintInline(text: string, into: HTMLElement) {
  const parts = /\[`([^`\]]+)`\](?:\([^)]*\)|\[[^\]]*\])?|`([^`]+)`|\[([^\]]+)\]\([^)]*\)|\*\*([^*]+)\*\*/g
  let at = 0
  for (let found = parts.exec(text); found; found = parts.exec(text)) {
    if (found.index > at) into.append(document.createTextNode(text.slice(at, found.index)))
    const code = found[1] ?? found[2]
    if (code !== undefined) {
      const element = document.createElement('code')
      element.className = 'cm-quick-inline'
      element.textContent = code
      into.append(element)
    } else if (found[3] !== undefined) {
      into.append(document.createTextNode(found[3]))
    } else {
      const strong = document.createElement('strong')
      strong.textContent = found[4] ?? ''
      into.append(strong)
    }
    at = found.index + found[0].length
  }
  if (at < text.length) into.append(document.createTextNode(text.slice(at)))
}

/**
 * The doc comment: `@tags` set apart the way PhpStorm lays them out, and the
 * Markdown Rust's comments are written in, as far as reading it needs:
 * `# Headings`, fenced code (coloured, and Rust's hidden `# ` lines left
 * out), lists, and `code` in a line.
 */
function paintDoc(
  doc: string,
  into: HTMLElement,
  code?: (text: string, lang: string, into: HTMLElement) => void,
  rust = false,
  go = false
) {
  const lines = (go ? goDocMarkdown(doc) : doc).split('\n')
  const prose: string[] = []
  const flush = () => {
    if (!prose.length) return
    const p = document.createElement('p')
    p.className = 'cm-quick-prose'
    paintInline(prose.join(' '), p)
    into.append(p)
    prose.length = 0
  }
  for (let at = 0; at < lines.length; at++) {
    const line = lines[at]!
    const trimmed = line.trim()
    const fence = /^(```|~~~)\s*([\w+-]*)/.exec(trimmed)
    if (fence) {
      flush()
      const lang = fence[2] || (rust ? 'rust' : go ? 'go' : '')
      const body: string[] = []
      for (at++; at < lines.length && !lines[at]!.trim().startsWith(fence[1]!); at++) body.push(lines[at]!)
      const kept = lang === 'rust' || /^(ignore|no_run|should_panic|compile_fail|edition\d+)/.test(lang)
        ? body.filter((one) => !/^\s*#(\s|$)/.test(one))
        : body
      const pre = document.createElement('pre')
      pre.className = 'cm-quick-block'
      if (code) code(kept.join('\n'), lang, pre)
      else pre.textContent = kept.join('\n')
      into.append(pre)
      continue
    }
    if (!trimmed) {
      flush()
      continue
    }
    const heading = rust || go ? /^#{1,6}\s+(.*)$/.exec(trimmed) : null
    if (heading) {
      flush()
      const h = document.createElement('div')
      h.className = 'cm-quick-heading'
      paintInline(heading[1]!, h)
      into.append(h)
      continue
    }
    const item = /^([-*+]|\d+\.)\s+(.*)$/.exec(trimmed)
    if (item && (rust || item[1] !== '*')) {
      flush()
      const row = document.createElement('div')
      row.className = 'cm-quick-item'
      paintInline(`• ${item[2]}`, row)
      into.append(row)
      continue
    }
    const tag = /^@(\w[\w-]*)\s*(.*)$/.exec(trimmed)
    if (!tag) {
      prose.push(trimmed)
      continue
    }
    flush()
    const row = document.createElement('div')
    row.className = 'cm-quick-tag'
    const name = document.createElement('span')
    name.className = 'cm-quick-tag-name'
    name.textContent = tag[1]!
    const rest = document.createElement('span')
    rest.className = 'cm-quick-tag-text'
    rest.textContent = tag[2] ?? ''
    row.append(name, rest)
    into.append(row)
  }
  flush()
}

/**
 * A Go doc comment as the Markdown `paintDoc` reads: indented lines are a
 * code block, and a doc link (`[Name]`, `[*Response]`, `[http.Handler]`)
 * is code in a line.
 */
export function goDocMarkdown(doc: string): string {
  const out: string[] = []
  let block = false
  for (const line of doc.split('\n')) {
    const indented = /^(\t| {2,})\S/.test(line)
    if (indented && !block) {
      out.push('```go')
      block = true
    } else if (!indented && block && line.trim()) {
      out.push('```')
      block = false
    }
    if (block) {
      out.push(line.replace(/^(\t| {1,4})/, ''))
      continue
    }
    out.push(line.replace(/\[(\*?[A-Za-z_][\w.]*)\]/g, '`$1`'))
  }
  if (block) {
    while (out.length && !out[out.length - 1]!.trim()) out.pop()
    out.push('```')
  }
  return out.join('\n')
}

/** The card itself. */
export function quickInfoCard(
  view: EditorView,
  info: QuickInfo,
  language: Language | null,
  open: (path: string, line: number) => void
): HTMLElement {
  const card = document.createElement('div')
  card.className = 'cm-quick'
  if (info.container) {
    const container = document.createElement('div')
    container.className = 'cm-quick-container'
    container.textContent = info.container
    card.append(container)
  }
  const code = document.createElement('pre')
  code.className = 'cm-quick-code'
  paintSignature(view, info.signature || info.name, language, code)
  card.append(code)
  if (info.doc) {
    const doc = document.createElement('div')
    doc.className = 'cm-quick-doc'
    // Code in the docs is coloured as the file is, when it is in its language.
    const rust = /\.rs$/i.test(info.path)
    const go = /\.go$/i.test(info.path)
    const paintCode = (text: string, lang: string, into: HTMLElement) => {
      const same = !lang || lang === 'rust' ? rust : lang === 'go' ? go : false
      paintSignature(view, text, same ? language : null, into)
    }
    paintDoc(info.doc, doc, paintCode, rust, go)
    card.append(doc)
  }
  const where = document.createElement('button')
  where.type = 'button'
  where.className = 'cm-quick-where'
  const more = info.count > 1 ? ` · 1 of ${info.count} definitions` : ''
  where.textContent = `${info.path}:${info.line}${more}`
  where.title = 'Go to the definition'
  where.addEventListener('mousedown', (event) => {
    event.preventDefault()
    open(info.path, info.line)
  })
  card.append(where)
  return card
}

/** The hover, for the editor's own extensions. */
export function quickInfo(options: QuickInfoOptions): Extension {
  let last: { key: string; answer: Promise<QuickInfo | null> } | null = null
  const source = async (view: EditorView, pos: number, side: -1 | 1): Promise<Tooltip | null> => {
    if (!options.enabled()) return null
    const word = view.state.wordAt(pos)
    if (!word) return null
    const tree = syntaxTree(view.state)
    if (tree.length) {
      const node = tree.resolveInner(pos, side)
      if (NOT_NAMES.test(node.name) || NOT_NAMES.test(node.parent?.name ?? '')) return null
    }
    const text = view.state.doc.toString()
    // The same name under a pointer that moved a pixel is not asked twice.
    const key = `${word.from}:${word.to}:${view.state.doc.length}:${text.length ? text.charCodeAt(word.from) : 0}`
    if (!last || last.key !== key) last = { key, answer: options.ask(word.from, text).catch(() => null) }
    const [info, language] = await Promise.all([last.answer, snippetLanguage(options.path())])
    if (!info) return null
    return {
      pos: word.from,
      end: word.to,
      above: true,
      create: (editor) => ({ dom: quickInfoCard(editor, info, language, options.open) })
    }
  }
  return [hoverTooltip(source, { hoverTime: QUICK_INFO_DELAY }), quickInfoLook]
}

const quickInfoLook = EditorView.theme({
  '.cm-tooltip-hover': { zIndex: '40' },
  '.cm-quick': {
    maxWidth: 'min(560px, 70vw)',
    maxHeight: '320px',
    overflow: 'auto',
    padding: '0',
    fontFamily: 'var(--font)',
    fontSize: '12px',
    color: 'var(--text)'
  },
  '.cm-quick-code': {
    margin: '0',
    padding: '8px 10px',
    fontFamily: 'var(--code-font)',
    fontVariantLigatures: 'var(--code-ligatures)',
    fontSize: 'var(--code-size, 12px)',
    lineHeight: 'var(--code-row, 16px)',
    whiteSpace: 'pre-wrap',
    borderBottom: '1px solid var(--line-soft)',
    backgroundColor: 'var(--bg)'
  },
  '.cm-quick-doc': { padding: '6px 10px 2px', lineHeight: '1.45' },
  '.cm-quick-container': {
    padding: '6px 10px 0',
    color: 'var(--text-faint)',
    fontFamily: 'var(--code-font)',
    fontSize: 'calc(var(--code-size, 12px) - 1px)',
    backgroundColor: 'var(--bg)'
  },
  '.cm-quick-heading': { margin: '6px 0 4px', fontWeight: '600', color: 'var(--text)' },
  '.cm-quick-item': { margin: '0 0 3px', paddingLeft: '4px' },
  '.cm-quick-inline': {
    fontFamily: 'var(--code-font)',
    fontSize: 'calc(var(--code-size, 12px) - 1px)',
    padding: '0 3px',
    borderRadius: '3px',
    backgroundColor: 'color-mix(in srgb, var(--text-faint) 14%, transparent)'
  },
  '.cm-quick-block': {
    margin: '2px 0 8px',
    padding: '6px 8px',
    borderRadius: '4px',
    fontFamily: 'var(--code-font)',
    fontVariantLigatures: 'var(--code-ligatures)',
    fontSize: 'calc(var(--code-size, 12px) - 1px)',
    lineHeight: 'var(--code-row, 16px)',
    whiteSpace: 'pre-wrap',
    backgroundColor: 'var(--bg)'
  },
  '.cm-quick-prose': { margin: '0 0 6px' },
  '.cm-quick-tag': { display: 'flex', gap: '8px', margin: '0 0 4px' },
  '.cm-quick-tag-name': {
    flex: 'none',
    minWidth: '52px',
    color: 'var(--text-dim)',
    fontWeight: '600'
  },
  '.cm-quick-tag-text': { fontFamily: 'var(--code-font)', fontSize: 'calc(var(--code-size, 12px) - 1px)' },
  '.cm-quick-where': {
    display: 'block',
    width: '100%',
    padding: '5px 10px',
    border: 'none',
    borderTop: '1px solid var(--line-soft)',
    background: 'var(--surface)',
    color: 'var(--text-dim)',
    fontFamily: 'var(--font)',
    fontSize: '11px',
    textAlign: 'left',
    cursor: 'pointer'
  },
  '.cm-quick-where:hover': { color: 'var(--primary)' }
})
