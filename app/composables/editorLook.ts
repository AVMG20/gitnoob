import {
  StateEffect,
  StateField,
  type EditorState,
  type Extension,
  type Range
} from '@codemirror/state'
import {
  Decoration,
  EditorView,
  ViewPlugin,
  highlightTrailingWhitespace,
  highlightWhitespace,
  type DecorationSet,
  type ViewUpdate
} from '@codemirror/view'
import { codeFolding, foldGutter, getIndentUnit, syntaxTree } from '@codemirror/language'
import { highlightSelectionMatches } from '@codemirror/search'

/**
 * The parts of the editor that are about reading code rather than changing
 * it, set up the way PhpStorm and WebStorm have them: folding, indent guides,
 * the other uses of the name under the caret, whitespace, and the gutter.
 * Every colour is one of the app's variables, so each follows the theme.
 */

// --- folding -------------------------------------------------------------------------

const SVG = 'http://www.w3.org/2000/svg'

/** A chevron, down when the block is open and right when it is folded. */
function foldMarker(open: boolean) {
  const span = document.createElement('span')
  span.className = `cm-fold-marker ${open ? 'open' : 'folded'}`
  span.title = open ? 'Fold' : 'Unfold'
  const svg = document.createElementNS(SVG, 'svg')
  svg.setAttribute('viewBox', '0 0 10 10')
  svg.setAttribute('width', '10')
  svg.setAttribute('height', '10')
  svg.setAttribute('aria-hidden', 'true')
  const path = document.createElementNS(SVG, 'path')
  path.setAttribute('d', open ? 'M2 3.5 L5 6.5 L8 3.5' : 'M3.5 2 L6.5 5 L3.5 8')
  path.setAttribute('fill', 'none')
  path.setAttribute('stroke', 'currentColor')
  path.setAttribute('stroke-width', '1.4')
  path.setAttribute('stroke-linecap', 'round')
  path.setAttribute('stroke-linejoin', 'round')
  svg.append(path)
  span.append(svg)
  return span
}

/** How many lines a fold hides, for the placeholder's tooltip. */
function foldedLines(state: EditorState, range: { from: number; to: number }) {
  return state.doc.lineAt(range.to).number - state.doc.lineAt(range.from).number + 1
}

/**
 * Folding as an IDE has it: a chevron beside every block that folds, shown
 * while the pointer is over the gutter, and always beside a folded one. What
 * is folded becomes a `⋯` pill that unfolds on a click.
 */
export function folding(): Extension {
  return [
    codeFolding({
      preparePlaceholder: (state, range) => foldedLines(state, range),
      placeholderDOM(_view, onclick, lines: number) {
        const pill = document.createElement('span')
        pill.className = 'cm-foldPlaceholder'
        pill.textContent = '⋯'
        pill.title = `${lines} lines folded — click to unfold`
        pill.setAttribute('aria-label', `${lines} lines folded`)
        pill.onclick = onclick
        return pill
      }
    }),
    foldGutter({ markerDOM: foldMarker })
  ]
}

// --- indent guides -------------------------------------------------------------------

/** How deep each line is indented, in columns; null for a blank line. */
function indentColumns(text: string, tabSize: number): number | null {
  let column = 0
  for (const char of text) {
    if (char === ' ') column++
    else if (char === '\t') column += tabSize - (column % tabSize)
    else return column
  }
  return null
}

/**
 * The guides of each line from `first` to `last`, as levels: a line indented
 * three units deep has guides at 0, 1 and 2. A blank line takes the depth of
 * the shallower of the lines around it, so a guide runs on through the empty
 * line in the middle of a method.
 */
export function guideLevels(state: EditorState, first: number, last: number): Map<number, number> {
  const unit = Math.max(1, getIndentUnit(state))
  const tab = state.tabSize
  const doc = state.doc
  const depth = (number: number) => indentColumns(doc.line(number).text, tab)
  const levels = new Map<number, number>()
  // A blank line needs the next non-blank one below, which can be off screen.
  const below = (from: number) => {
    for (let n = from, seen = 0; n <= doc.lines && seen < 400; n++, seen++) {
      const d = depth(n)
      if (d !== null) return d
    }
    return 0
  }
  const above = (from: number) => {
    for (let n = from, seen = 0; n >= 1 && seen < 400; n--, seen++) {
      const d = depth(n)
      if (d !== null) return d
    }
    return 0
  }
  for (let number = first; number <= last; number++) {
    let columns = depth(number)
    if (columns === null) columns = Math.min(above(number - 1), below(number + 1))
    levels.set(number, Math.floor(columns / unit))
  }
  return levels
}

/**
 * The guide the caret's block hangs from, and the lines it runs down: the
 * one drawn stronger. On a line that opens a block (the next line goes
 * deeper) it is that block's; anywhere else it is the block the line is in.
 */
export function activeGuide(state: EditorState): { level: number; first: number; last: number } | null {
  const doc = state.doc
  const unit = Math.max(1, getIndentUnit(state))
  const tab = state.tabSize
  const line = doc.lineAt(state.selection.main.head).number
  const levelOf = (number: number) => {
    const columns = indentColumns(doc.line(number).text, tab)
    return columns === null ? null : Math.floor(columns / unit)
  }
  const nextFilled = (from: number, step: 1 | -1) => {
    for (let n = from; n >= 1 && n <= doc.lines; n += step) if (levelOf(n) !== null) return n
    return null
  }
  const here = levelOf(line) ?? Math.min(levelOf(nextFilled(line, -1) ?? line) ?? 0, levelOf(nextFilled(line, 1) ?? line) ?? 0)
  const after = nextFilled(line + 1, 1)
  const opens = after !== null && (levelOf(after) ?? 0) > here && levelOf(line) !== null
  const level = opens ? here : here - 1
  if (level < 0) return null
  // The run of lines deeper than the guide, around the caret.
  let first = opens ? line + 1 : line
  let last = first
  while (first > 1) {
    const level2 = levelOf(first - 1)
    if (level2 !== null && level2 <= level) break
    first--
  }
  while (last < doc.lines) {
    const level2 = levelOf(last + 1)
    if (level2 !== null && level2 <= level) break
    last++
  }
  // Blank lines at either end belong to nothing.
  while (first < last && levelOf(first) === null) first++
  while (last > first && levelOf(last) === null) last--
  return { level, first, last }
}

function guideDecorations(view: EditorView): DecorationSet {
  const state = view.state
  const unit = Math.max(1, getIndentUnit(state))
  const active = activeGuide(state)
  const marks: Range<Decoration>[] = []
  for (const { from, to } of view.visibleRanges) {
    const first = state.doc.lineAt(from).number
    const last = state.doc.lineAt(to).number
    for (const [number, levels] of guideLevels(state, first, last)) {
      if (levels <= 0) continue
      const images: string[] = []
      const places: string[] = []
      for (let level = 0; level < levels; level++) {
        const strong = active && active.level === level && number >= active.first && number <= active.last
        const colour = strong ? 'var(--cm-guide-active)' : 'var(--cm-guide)'
        images.push(`linear-gradient(${colour}, ${colour})`)
        places.push(`calc(var(--cm-line-pad, 6px) + ${level * unit}ch) 0`)
      }
      // Longhands only: the shorthand would reset the colour the current
      // line and a jump's landing paint the line with.
      const style =
        `background-image: ${images.join(', ')}; background-position: ${places.join(', ')}; ` +
        'background-size: 1px 100%; background-repeat: no-repeat'
      marks.push(
        Decoration.line({ attributes: { class: 'cm-guided', style } }).range(state.doc.line(number).from)
      )
    }
  }
  return Decoration.set(marks, true)
}

/**
 * A faint line down each indent level, and the one for the block the caret
 * is in a little stronger. Drawn as backgrounds of the lines on screen.
 */
export const indentGuides: Extension = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet
    constructor(view: EditorView) {
      this.decorations = guideDecorations(view)
    }
    update(update: ViewUpdate) {
      if (
        update.docChanged ||
        update.viewportChanged ||
        update.selectionSet ||
        update.transactions.some((tr) => tr.reconfigured)
      ) {
        this.decorations = guideDecorations(update.view)
      }
    }
  },
  { decorations: (plugin) => plugin.decorations }
)

// --- the other uses of the name under the caret ----------------------------------------

/**
 * Nodes whose words are not names: what is said in a string or a comment. A
 * stream language (`.env`) names its nodes in lower case.
 */
const NOT_CODE = /Comment|String|Text$|Content|Escape|Regexp|Template|^comment|^string/

/** The word under the caret when it is a name in the code, not text in a comment. */
export function nameAtCaret(state: EditorState): { from: number; to: number; word: string } | null {
  const range = state.selection.main
  if (!range.empty || state.selection.ranges.length > 1) return null
  const word = state.wordAt(range.head)
  if (!word) return null
  const text = state.sliceDoc(word.from, word.to)
  if (!/[\p{L}_$]/u.test(text) || /^\d/.test(text)) return null
  const tree = syntaxTree(state)
  // A plain-text file has no tree to ask: every word is a name there.
  if (tree.length) {
    const node = tree.resolveInner(word.from, 1)
    if (NOT_CODE.test(node.name) || NOT_CODE.test(node.parent?.name ?? '')) return null
  }
  return { from: word.from, to: word.to, word: text }
}

/** At most this many are marked, so a name used everywhere costs nothing much. */
export const OCCURRENCES_MAX = 2000

/**
 * Every use of the word in the document, as whole words by the language's
 * own idea of a word character (`$` is one in PHP), and not in strings or
 * comments.
 */
export function occurrencesIn(state: EditorState, word: string): { from: number; to: number }[] {
  const text = state.doc.toString()
  const isWord = state.charCategorizer(0)
  const tree = syntaxTree(state)
  const out: { from: number; to: number }[] = []
  let at = text.indexOf(word)
  while (at >= 0 && out.length < OCCURRENCES_MAX) {
    const end = at + word.length
    const before = at > 0 ? text[at - 1]! : ''
    const after = end < text.length ? text[end]! : ''
    const whole = (!before || isWord(before) !== 0) && (!after || isWord(after) !== 0)
    if (whole) {
      const node = tree.length ? tree.resolveInner(at, 1) : null
      if (!node || !(NOT_CODE.test(node.name) || NOT_CODE.test(node.parent?.name ?? ''))) {
        out.push({ from: at, to: end })
      }
    }
    at = text.indexOf(word, end)
  }
  return out
}

/** The uses of the name under the caret, worked out a moment after it settles. */
export const setOccurrences = StateEffect.define<{ from: number; to: number }[]>()

export const occurrenceField = StateField.define<{ from: number; to: number }[]>({
  create: () => [],
  update(value, tr) {
    for (const effect of tr.effects) if (effect.is(setOccurrences)) return effect.value
    if (!value.length) return value
    // Typing changes the name: the marks go until it is asked again.
    if (tr.docChanged) return []
    return value
  }
})

const occurrenceMark = Decoration.mark({ class: 'cm-occurrence' })

const occurrenceDecorations = EditorView.decorations.compute([occurrenceField], (state) => {
  const all = state.field(occurrenceField)
  // One use is the one under the caret: nothing else to point at.
  if (all.length < 2) return Decoration.none
  return Decoration.set(
    all.map((one) => occurrenceMark.range(one.from, one.to)),
    true
  )
})

/** How long the caret rests before the other uses are marked. */
export const OCCURRENCE_DELAY = 120

const occurrenceFinder = ViewPlugin.fromClass(
  class {
    timer: ReturnType<typeof setTimeout> | undefined
    asked = ''
    constructor(readonly view: EditorView) {
      this.schedule()
    }
    update(update: ViewUpdate) {
      if (update.selectionSet || update.docChanged || syntaxTree(update.state) !== syntaxTree(update.startState)) {
        this.schedule()
      }
    }
    schedule() {
      clearTimeout(this.timer)
      this.timer = setTimeout(() => this.run(), OCCURRENCE_DELAY)
    }
    run() {
      const state = this.view.state
      const name = nameAtCaret(state)
      const found = name ? occurrencesIn(state, name.word) : []
      const key = found.map((one) => one.from).join(',')
      if (key === this.asked && key === state.field(occurrenceField).map((one) => one.from).join(',')) return
      this.asked = key
      this.view.dispatch({ effects: setOccurrences.of(found) })
    }
    destroy() {
      clearTimeout(this.timer)
    }
  }
)

/**
 * The other uses of the name under the caret, as PhpStorm marks them; and
 * with a word selected, the same word elsewhere. Neither looks like a find
 * hit, which is amber.
 */
export const nameOccurrences: Extension = [
  occurrenceField,
  occurrenceDecorations,
  occurrenceFinder,
  highlightSelectionMatches({ wholeWords: true, minSelectionLength: 2, highlightWordAroundCursor: false })
]

// --- whitespace ----------------------------------------------------------------------

/** Spaces and tabs drawn when Settings → Editor asks; trailing ones are marked always. */
export function whitespace(all: boolean): Extension {
  return all ? [highlightTrailingWhitespace(), highlightWhitespace()] : highlightTrailingWhitespace()
}

// --- the look --------------------------------------------------------------------------

/**
 * What this file adds to the editor's look, and the finer points an IDE gets
 * right and a text box does not: the caret, the selection's corners, the
 * current line when the editor is not focused, the gutter.
 */
export const editorLook = EditorView.theme({
  '&': {
    '--cm-guide': 'color-mix(in srgb, var(--text-faint) 22%, transparent)',
    '--cm-guide-active': 'color-mix(in srgb, var(--text-faint) 60%, transparent)',
    '--cm-line-pad': '6px'
  },
  // Rounded a little, so a selection reads as a shape and not as a smear.
  '.cm-selectionBackground': { borderRadius: '3px' },
  '.cm-foldGutter': { width: '14px' },
  '.cm-foldGutter .cm-gutterElement': {
    display: 'flex',
    alignItems: 'center',
    justifyContent: 'center',
    padding: '0'
  },
  '.cm-fold-marker': {
    display: 'inline-flex',
    alignItems: 'center',
    justifyContent: 'center',
    width: '12px',
    height: '12px',
    borderRadius: '3px',
    color: 'var(--text-faint)',
    cursor: 'pointer',
    opacity: '0',
    transition: 'opacity 120ms ease'
  },
  '.cm-gutters:hover .cm-fold-marker, .cm-fold-marker.folded': { opacity: '1' },
  '.cm-fold-marker:hover': { color: 'var(--text)', backgroundColor: 'var(--hover)' },
  '.cm-fold-marker.folded': { color: 'var(--text-dim)' },
  '.cm-foldPlaceholder': {
    display: 'inline-block',
    margin: '0 2px',
    padding: '0 6px',
    lineHeight: 'calc(var(--code-row, 16px) - 4px)',
    border: '1px solid var(--line)',
    borderRadius: '4px',
    backgroundColor: 'color-mix(in srgb, var(--hover) 70%, transparent)',
    color: 'var(--text-dim)',
    fontFamily: 'var(--font)',
    fontSize: 'calc(var(--code-size, 12px) - 1px)',
    cursor: 'pointer',
    verticalAlign: 'baseline'
  },
  '.cm-foldPlaceholder:hover': { color: 'var(--text)', borderColor: 'var(--text-faint)' },
  // The name under the caret's other uses: a quiet tint, no outline, so a
  // find hit (amber, outlined) still stands out over it.
  '.cm-occurrence': {
    backgroundColor: 'color-mix(in srgb, var(--info) 16%, transparent)',
    borderRadius: '2px'
  },
  '.cm-selectionMatch': {
    backgroundColor: 'color-mix(in srgb, var(--accent) 12%, transparent)',
    outline: '1px solid color-mix(in srgb, var(--accent) 40%, transparent)',
    borderRadius: '2px'
  },
  '.cm-selectionMatch-main': { outline: 'none', backgroundColor: 'transparent' },
  // Whitespace: trailing spaces a faint wash, and with the setting on, a dot
  // per space and a line per tab.
  '.cm-trailingSpace': { backgroundColor: 'color-mix(in srgb, var(--red) 12%, transparent)' },
  '.cm-highlightSpace': {
    backgroundImage: 'radial-gradient(circle at 50% 55%, var(--text-faint) 12%, transparent 16%)',
    opacity: '0.7'
  },
  '.cm-highlightTab': {
    backgroundImage: 'linear-gradient(var(--text-faint), var(--text-faint))',
    backgroundSize: 'calc(100% - 6px) 1px',
    backgroundPosition: '3px 55%',
    backgroundRepeat: 'no-repeat',
    opacity: '0.7'
  },
  // Tooltips (a lint note, the hover card) in the app's colours.
  '.cm-tooltip': {
    backgroundColor: 'var(--canvas)',
    color: 'var(--text)',
    border: '1px solid var(--line)',
    borderRadius: '6px',
    boxShadow: 'var(--shadow-pop)'
  },
  '.cm-tooltip .cm-tooltip-arrow:before': { borderTopColor: 'var(--line)', borderBottomColor: 'var(--line)' },
  '.cm-tooltip .cm-tooltip-arrow:after': { borderTopColor: 'var(--canvas)', borderBottomColor: 'var(--canvas)' }
})
