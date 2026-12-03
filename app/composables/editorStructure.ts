import type { EditorState, Extension } from '@codemirror/state'
import { EditorView, ViewPlugin, type ViewUpdate } from '@codemirror/view'
import { highlightingFor, syntaxTree } from '@codemirror/language'
import { highlightTree } from '@lezer/highlight'
import type { SyntaxNode } from '@lezer/common'

/**
 * Where the caret is in the code's structure, read off the syntax tree: the
 * class, the method, the function it is inside. The editor uses it twice, the
 * way PhpStorm does: the headers of the blocks scrolled past stay pinned over
 * the code (sticky lines), and the path to the caret is shown under it
 * (breadcrumbs).
 *
 * Every language CodeMirror parses names its nodes its own way, so the list
 * below is the union of them. A node not in it is not a scope.
 */

export type ScopeKind =
  | 'class'
  | 'interface'
  | 'trait'
  | 'enum'
  | 'namespace'
  | 'method'
  | 'function'
  | 'type'
  | 'macro'
  | 'tag'
  | 'rule'
  | 'key'

const SCOPE_NODES: Record<string, ScopeKind> = {
  ClassDeclaration: 'class',
  ClassExpression: 'class',
  ClassDefinition: 'class',
  StructItem: 'class',
  UnionItem: 'class',
  ImplItem: 'class',
  InterfaceDeclaration: 'interface',
  TraitDeclaration: 'trait',
  TraitItem: 'trait',
  EnumDeclaration: 'enum',
  EnumItem: 'enum',
  NamespaceDeclaration: 'namespace',
  ModuleDeclaration: 'namespace',
  ModItem: 'namespace',
  MethodDeclaration: 'method',
  MethodDecl: 'method',
  FunctionDeclaration: 'function',
  FunctionDefinition: 'function',
  FunctionItem: 'function',
  MacroDefinition: 'macro',
  FunctionDecl: 'function',
  FunctionLiteral: 'function',
  FunctionExpression: 'function',
  ArrowFunction: 'function',
  TypeAliasDeclaration: 'type',
  TypeSpec: 'type',
  Element: 'tag',
  RuleSet: 'rule',
  MediaStatement: 'rule',
  Property: 'key',
  Pair: 'key'
}

/** The child that holds a scope's name, in the languages that have one. */
const NAME_NODES = new Set([
  'Name',
  'VariableDefinition',
  'PropertyDefinition',
  'TypeDefinition',
  'BoundIdentifier',
  'TypeIdentifier',
  'DefName',
  'FieldName',
  'VariableName',
  'PropertyName',
  'Key',
  'Identifier'
])

/** One block the caret (or a line) is inside. */
export interface Scope {
  kind: ScopeKind
  /** What it is called, or empty for something nameless (a callback). */
  name: string
  /** The whole block. */
  from: number
  to: number
  /** Where its header is: the name, or the start of the block. */
  head: number
  /** The line of the header, 1-based. */
  line: number
  /** The line the block ends on. */
  endLine: number
}

const squash = (text: string, max = 48) => {
  const one = text.replace(/\s+/g, ' ').trim()
  return one.length > max ? `${one.slice(0, max - 1)}…` : one
}

function childNamed(node: SyntaxNode, names: Set<string> | string): SyntaxNode | null {
  for (let child = node.firstChild; child; child = child.nextSibling) {
    if (typeof names === 'string' ? child.name === names : names.has(child.name)) return child
  }
  return null
}

/** The name node of a scope, and the name as it reads. */
function nameOf(node: SyntaxNode, state: EditorState): { name: string; at: SyntaxNode | null } {
  const text = (one: SyntaxNode | null) => (one ? state.sliceDoc(one.from, one.to) : '')
  switch (node.name) {
    case 'Element': {
      const open = childNamed(node, 'OpenTag') ?? childNamed(node, 'SelfClosingTag')
      const tag = open ? childNamed(open, 'TagName') : null
      return { name: text(tag), at: tag ?? open }
    }
    case 'MacroDefinition': {
      const id = childNamed(node, 'Identifier')
      return { name: id ? `${text(id)}!` : 'macro_rules!', at: id }
    }
    case 'MethodDecl': {
      // Go: `func (s *Server) Handle` reads as `Server.Handle`.
      const method = childNamed(node, 'FieldName')
      const receiver = childNamed(node, 'Parameters')
      let owner = ''
      receiver?.toTree().iterate({
        enter(ref) {
          if (owner) return false
          if (ref.name === 'TypeName') owner = state.sliceDoc(receiver.from + ref.from, receiver.from + ref.to)
        }
      })
      return { name: owner ? `${owner}.${text(method)}` : text(method), at: method }
    }
    case 'RuleSet':
    case 'MediaStatement':
    case 'ImplItem': {
      // The selector, `@media …`, `impl Trait for Type`: what comes before
      // the block, all of it.
      const body = childNamed(node, new Set(['Block', 'DeclarationList']))
      return { name: squash(state.sliceDoc(node.from, body ? body.from : node.to)), at: null }
    }
  }
  const named = childNamed(node, NAME_NODES)
  if (named) return { name: text(named).replace(/^["']|["']$/g, ''), at: named }
  // A function with no name of its own takes the one it is given: the
  // variable or the key it is assigned to, or the call it is handed to
  // (`it('saves', () => …)` reads as `it('saves')`).
  const parent = node.parent
  if (!parent) return { name: '', at: null }
  if (parent.name === 'VarDecl' || parent.name === 'VarSpec') {
    const own = childNamed(parent, 'DefName')
    if (own && own.from < node.from) return { name: text(own), at: own }
  }
  if (parent.name === 'VariableDeclaration' || parent.name === 'Property') {
    const own = childNamed(parent, new Set(['VariableDefinition', 'PropertyDefinition']))
    if (own && own.from < node.from) return { name: text(own), at: own }
  }
  if (parent.name === 'ArgList' && parent.parent?.name === 'CallExpression') {
    const call = parent.parent
    const callee = call.firstChild
    const label = childNamed(parent, 'String')
    if (callee && callee.name !== 'ArgList') {
      const head = squash(text(callee), 32)
      return { name: label && label.from < node.from ? `${head}(${squash(text(label), 40)})` : head, at: null }
    }
  }
  return { name: '', at: null }
}

/**
 * The blocks around `pos`, outermost first. A Python `def` inside a class is a
 * method; a block on one line counts only when it has a name.
 */
export function scopesAt(state: EditorState, pos: number, side: -1 | 1 = 1): Scope[] {
  const out: Scope[] = []
  const doc = state.doc
  let node: SyntaxNode | null = syntaxTree(state).resolveInner(Math.max(0, Math.min(pos, doc.length)), side)
  for (; node; node = node.parent) {
    let kind = SCOPE_NODES[node.name]
    if (!kind) continue
    const { name, at } = nameOf(node, state)
    const head = at ? at.from : node.from
    const line = doc.lineAt(head).number
    const endLine = doc.lineAt(node.to).number
    if (endLine === line && !name) continue
    // A JSON or YAML key, or a JavaScript property, is only structure when it
    // holds a block of its own.
    if (kind === 'key' && endLine === line) continue
    // Go: `type X struct` is a class, `type X interface` an interface.
    if (node.name === 'TypeSpec') {
      if (childNamed(node, 'StructType')) kind = 'class'
      else if (childNamed(node, 'InterfaceType')) kind = 'interface'
    }
    if (kind === 'function') {
      // Rust wraps an item with attributes in an `AttributeItem`; the block
      // it is in is above that.
      let list = node.parent
      if (list?.name === 'AttributeItem') list = list.parent
      const owner = list?.parent ? SCOPE_NODES[list.parent.name] : undefined
      if (owner === 'class' || owner === 'trait' || owner === 'interface') kind = 'method'
    }
    out.unshift({ kind, name, from: node.from, to: node.to, head, line, endLine })
  }
  return out
}

/** Where a line's text starts, past its indentation: what the line is about. */
function lineStart(state: EditorState, number: number) {
  const line = state.doc.line(number)
  const indent = /^\s*/.exec(line.text)?.[0].length ?? 0
  return line.from + Math.min(indent, line.length)
}

/**
 * The headers to pin over the code when `topLine` is the first line in view:
 * every block that line sits in whose header has scrolled out above it, at
 * most `max` of them, innermost kept. The pinned rows cover the lines under
 * them, so the answer is asked again of the first line they leave showing.
 * A block whose last line has reached the row it would be pinned on lets go.
 */
export function stickyScopes(state: EditorState, topLine: number, max = 4): Scope[] {
  const lines = state.doc.lines
  if (topLine < 1 || topLine > lines || max <= 0) return []
  let shown: Scope[] = []
  for (let pass = 0; pass < 3; pass++) {
    const covered = Math.min(lines, topLine + shown.length)
    const around = scopesAt(state, lineStart(state, covered))
      .filter((scope) => scope.line < covered)
      .slice(-max)
    const next: Scope[] = []
    for (const scope of around) {
      if (scope.endLine > topLine + next.length) next.push(scope)
    }
    const settled = next.length === shown.length
    shown = next
    if (settled) break
  }
  return shown
}

// --- sticky lines --------------------------------------------------------------------

/** How many headers can be pinned at once. */
export const STICKY_MAX = 4

/** Fills `into` with a line of the document, coloured as the editor colours it. */
export function paintLine(state: EditorState, from: number, to: number, into: HTMLElement) {
  let pos = from
  const add = (end: number, cls: string) => {
    if (end <= pos) return
    const span = document.createElement('span')
    if (cls) span.className = cls
    span.textContent = state.sliceDoc(pos, end)
    into.append(span)
    pos = end
  }
  highlightTree(
    syntaxTree(state),
    { style: (tags) => highlightingFor(state, tags) },
    (start, end, cls) => {
      add(start, '')
      add(end, cls)
    },
    from,
    to
  )
  add(to, '')
}

/** The first line whose most is in view at the top of the scroller. */
function topLineOf(view: EditorView) {
  const y = view.scrollDOM.scrollTop - view.documentPadding.top
  if (y <= 0) return 1
  const block = view.lineBlockAtHeight(y)
  let number = view.state.doc.lineAt(block.from).number
  if (block.bottom - y < block.height / 2 && number < view.state.doc.lines) number++
  return number
}

class StickyLines {
  dom: HTMLElement
  shown = ''
  scopes: Scope[] = []
  frame = 0

  constructor(readonly view: EditorView) {
    this.dom = document.createElement('div')
    this.dom.className = 'cm-sticky'
    this.dom.setAttribute('aria-hidden', 'true')
    this.dom.style.display = 'none'
    this.dom.addEventListener('mousedown', (event) => {
      const row = (event.target as HTMLElement | null)?.closest?.('.cm-sticky-line') as HTMLElement | null
      if (!row || event.button !== 0) return
      event.preventDefault()
      this.jump(Number(row.dataset.index))
    })
    // The rows sit over the scroller, not in it: the wheel over them is
    // handed on, so the code scrolls wherever the pointer is.
    this.dom.addEventListener(
      'wheel',
      (event) => {
        const unit = event.deltaMode === 1 ? view.defaultLineHeight : event.deltaMode === 2 ? view.scrollDOM.clientHeight : 1
        view.scrollDOM.scrollBy({ top: event.deltaY * unit, left: event.deltaX * unit })
        event.preventDefault()
      },
      { passive: false }
    )
    view.dom.appendChild(this.dom)
    this.onScroll = this.onScroll.bind(this)
    view.scrollDOM.addEventListener('scroll', this.onScroll, { passive: true })
    this.schedule()
  }

  onScroll() {
    this.schedule()
  }

  schedule() {
    if (this.frame) return
    const run = () => {
      this.frame = 0
      this.view.requestMeasure({
        key: this,
        read: (view) => ({
          top: topLineOf(view),
          gutter: (view.dom.querySelector('.cm-gutters') as HTMLElement | null)?.offsetWidth ?? 0,
          numbers: (() => {
            const column = view.dom.querySelector('.cm-lineNumbers') as HTMLElement | null
            return column ? column.offsetLeft + column.offsetWidth : 0
          })(),
          offset: view.contentDOM.getBoundingClientRect().left - view.dom.getBoundingClientRect().left,
          scrollbar: view.scrollDOM.offsetWidth - view.scrollDOM.clientWidth,
          above: view.scrollDOM.offsetTop
        }),
        write: (measured) => this.draw(measured)
      })
    }
    this.frame = typeof requestAnimationFrame === 'function' ? requestAnimationFrame(run) : 0
    if (!this.frame) run()
  }

  update(update: ViewUpdate) {
    if (
      update.docChanged ||
      update.viewportChanged ||
      update.geometryChanged ||
      syntaxTree(update.state) !== syntaxTree(update.startState) ||
      update.transactions.some((tr) => tr.reconfigured)
    ) {
      this.shown = ''
      this.schedule()
    }
  }

  draw(at: { top: number; gutter: number; numbers: number; offset: number; scrollbar: number; above: number }) {
    const state = this.view.state
    const scopes = stickyScopes(state, at.top, STICKY_MAX)
    this.scopes = scopes
    const key = `${scopes.map((scope) => `${scope.line}:${scope.from}`).join(',')}|${at.gutter}|${Math.round(at.offset)}`
    this.dom.style.top = `${at.above}px`
    this.dom.style.right = `${at.scrollbar}px`
    if (key === this.shown) return
    this.shown = key
    this.dom.textContent = ''
    this.dom.style.display = scopes.length ? '' : 'none'
    this.dom.style.tabSize = String(state.tabSize)
    scopes.forEach((scope, index) => {
      const line = state.doc.line(scope.line)
      const row = document.createElement('div')
      row.className = 'cm-sticky-line'
      row.dataset.index = String(index)
      row.dataset.line = String(scope.line)
      row.title = `Line ${scope.line} — click to go there`
      const number = document.createElement('span')
      number.className = 'cm-sticky-no'
      // Under the line numbers, then the width of the bars and fold markers.
      const numbers = at.numbers || at.gutter
      number.style.width = `${numbers}px`
      number.style.marginRight = `${Math.max(0, at.gutter - numbers)}px`
      number.textContent = String(scope.line)
      const code = document.createElement('span')
      code.className = 'cm-sticky-code'
      const inner = document.createElement('span')
      inner.className = 'cm-sticky-text'
      inner.style.transform = `translateX(${Math.round(at.offset - at.gutter)}px)`
      paintLine(state, line.from, line.to, inner)
      code.append(inner)
      row.append(number, code)
      this.dom.append(row)
    })
  }

  /** The header clicked, put just under the headers that stay pinned over it. */
  jump(index: number) {
    const scope = this.scopes[index]
    if (!scope) return
    const view = this.view
    const row = view.defaultLineHeight
    view.dispatch({
      selection: { anchor: scope.head },
      effects: EditorView.scrollIntoView(scope.head, { y: 'start', yMargin: index * row + 2 }),
      userEvent: 'select'
    })
    view.focus()
  }

  destroy() {
    if (this.frame && typeof cancelAnimationFrame === 'function') cancelAnimationFrame(this.frame)
    this.view.scrollDOM.removeEventListener('scroll', this.onScroll)
    this.dom.remove()
  }
}

/** The headers of the blocks scrolled past, pinned over the top of the code. */
export const stickyLines: Extension = ViewPlugin.fromClass(StickyLines)

// --- breadcrumbs ---------------------------------------------------------------------

export interface Crumb {
  kind: ScopeKind
  name: string
  /** Where a click goes: the header. */
  head: number
  line: number
}

/** The path to `pos`, for the bar under the editor: named blocks only. */
export function crumbsAt(state: EditorState, pos: number): Crumb[] {
  return scopesAt(state, pos)
    .filter((scope) => scope.name)
    .map((scope) => ({ kind: scope.kind, name: scope.name, head: scope.head, line: scope.line }))
}

/** A letter per kind, as the completion list marks them. */
export const KIND_LETTER: Record<ScopeKind, string> = {
  class: 'C',
  interface: 'I',
  trait: 'T',
  enum: 'E',
  namespace: 'n',
  method: 'm',
  function: 'f',
  type: 't',
  macro: '!',
  tag: '<>',
  rule: '#',
  key: 'k'
}

export const stickyLook = EditorView.theme({
  '.cm-sticky': {
    position: 'absolute',
    left: '0',
    zIndex: '205',
    pointerEvents: 'auto',
    backgroundColor: 'var(--bg)',
    boxShadow: '0 1px 0 var(--line-soft), 0 6px 8px -6px var(--shadow-strong)',
    fontFamily: 'var(--code-font)',
    fontVariantLigatures: 'var(--code-ligatures)',
    lineHeight: 'var(--code-row, 16px)',
    overflow: 'hidden'
  },
  '.cm-sticky-line': {
    display: 'flex',
    height: 'var(--code-row, 16px)',
    cursor: 'pointer',
    whiteSpace: 'pre'
  },
  '.cm-sticky-line:hover': { backgroundColor: 'color-mix(in srgb, var(--hover) 70%, var(--bg))' },
  '.cm-sticky-no': {
    flex: 'none',
    boxSizing: 'border-box',
    paddingRight: '4px',
    textAlign: 'right',
    color: 'var(--text-faint)',
    backgroundColor: 'inherit'
  },
  '.cm-sticky-code': { flex: '1', minWidth: '0', overflow: 'hidden' },
  '.cm-sticky-text': { display: 'inline-block', paddingLeft: '6px' }
})
