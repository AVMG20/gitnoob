import {
  EditorSelection,
  EditorState,
  Prec,
  StateEffect,
  StateField,
  countColumn,
  findColumn,
  type Extension,
  type SelectionRange,
  type Transaction
} from '@codemirror/state'
import { EditorView, crosshairCursor, keymap, type Command, type KeyBinding } from '@codemirror/view'
import {
  copyLineDown,
  deleteLine,
  moveLineDown,
  moveLineUp,
  selectParentSyntax,
  toggleBlockComment,
  toggleComment
} from '@codemirror/commands'
import { foldAll, foldCode, foldEffect, foldable, unfoldAll, unfoldCode } from '@codemirror/language'
import { selectNextOccurrence, selectSelectionMatches } from '@codemirror/search'
import { keysFor } from './useShortcuts'

/**
 * The editing keys an IDE has and a text box does not, the way PhpStorm and
 * WebStorm have them where the app has not given the key to something else:
 * several carets, growing the selection by the code's structure, moving and
 * duplicating lines, comments and folding. The keys are written down in
 * `useShortcuts.ts` (group "In the editor"), so the Shortcuts page lists them
 * and can move them; this turns them into CodeMirror's spelling.
 */

// --- growing and shrinking the selection by the syntax tree ----------------------------

/** The selections a grow went from, so a shrink can go back the same way. */
const pushGrown = StateEffect.define<EditorSelection>()
const popGrown = StateEffect.define<null>()

const grownFrom = StateField.define<EditorSelection[]>({
  create: () => [],
  update(value, tr) {
    for (const effect of tr.effects) {
      if (effect.is(pushGrown)) return [...value, effect.value]
      if (effect.is(popGrown)) return value.slice(0, -1)
    }
    // Moved or typed some other way: there is nothing to shrink back to.
    return tr.selection || tr.docChanged ? [] : value
  }
})

/** Grows each selection to the next node of the syntax tree around it. */
export const growSelection: Command = (view) => {
  let next: Transaction | null = null
  selectParentSyntax({ state: view.state, dispatch: (tr) => (next = tr) })
  const grown = (next as Transaction | null)?.selection
  if (!grown) return false
  view.dispatch({
    selection: grown,
    effects: pushGrown.of(view.state.selection),
    scrollIntoView: true,
    userEvent: 'select'
  })
  return true
}

/** Back to the selection before the last grow. */
export const shrinkSelection: Command = (view) => {
  const stack = view.state.field(grownFrom, false) ?? []
  const back = stack[stack.length - 1]
  if (!back) return false
  view.dispatch({ selection: back, effects: popGrown.of(null), scrollIntoView: true, userEvent: 'select' })
  return true
}

// --- several carets ---------------------------------------------------------------------

/**
 * Lets go of the occurrence selected last. "Select next" keeps the first one
 * as the main selection and searches on from the last, wrapping round, so the
 * last one added is the last in the document counting on from the main one.
 */
export const unselectOccurrence: Command = (view) => {
  const selection = view.state.selection
  const count = selection.ranges.length
  if (count < 2) return false
  const last = (selection.mainIndex - 1 + count) % count
  const ranges = selection.ranges.filter((_, index) => index !== last)
  const main = selection.mainIndex > last ? selection.mainIndex - 1 : selection.mainIndex
  view.dispatch({
    selection: EditorSelection.create(ranges, main),
    effects: EditorView.scrollIntoView(ranges[(main - 1 + ranges.length) % ranges.length]!.head),
    userEvent: 'select'
  })
  return true
}

/**
 * Folds the block the caret is in: the one that starts on its line, or else
 * the nearest one above that reaches down past it, as PhpStorm folds from
 * anywhere inside a method. CodeMirror's own only looks at the caret's line.
 */
export const foldAround: Command = (view) => {
  if (foldCode(view)) return true
  const state = view.state
  const head = state.selection.main.head
  const here = state.doc.lineAt(head).number
  for (let number = here - 1, seen = 0; number >= 1 && seen < 5000; number--, seen++) {
    const line = state.doc.line(number)
    const range = foldable(state, line.from, line.to)
    if (!range || range.to < head) continue
    view.dispatch({
      effects: [foldEffect.of(range), EditorView.scrollIntoView(line.from)],
      selection: { anchor: line.to },
      userEvent: 'select'
    })
    return true
  }
  return false
}

/**
 * The selection copied in after itself, or with nothing selected the line
 * copied below it: what ⌘D does in PhpStorm.
 */
export const duplicate: Command = (view) => {
  const state = view.state
  if (state.readOnly) return false
  if (state.selection.ranges.every((range) => range.empty)) return copyLineDown(view)
  view.dispatch(
    state.changeByRange((range) => {
      if (range.empty) {
        const line = state.doc.lineAt(range.head)
        const insert = `${state.lineBreak}${line.text}`
        const shift = insert.length
        return { changes: { from: line.to, insert }, range: EditorSelection.cursor(range.head + shift) }
      }
      const text = state.sliceDoc(range.from, range.to)
      return {
        changes: { from: range.to, insert: text },
        range: EditorSelection.range(range.anchor + text.length, range.head + text.length)
      }
    }),
    { scrollIntoView: true, userEvent: 'input.copyline' }
  )
  return true
}

/** The column a pointer is over, past the end of a short line too. */
function columnAt(view: EditorView, pos: number, x: number) {
  const line = view.state.doc.lineAt(pos)
  const column = countColumn(line.text, view.state.tabSize, pos - line.from)
  if (pos < line.to) return column
  const end = view.coordsAtPos(line.to)
  const past = end ? Math.round((x - end.left) / Math.max(1, view.defaultCharacterWidth)) : 0
  return column + Math.max(0, past)
}

/** Carets or selections in a block, from one column of one line to one of another. */
export function block(state: EditorState, from: { line: number; column: number }, to: { line: number; column: number }) {
  const ranges: SelectionRange[] = []
  const low = Math.min(from.column, to.column)
  const high = Math.max(from.column, to.column)
  const step = from.line <= to.line ? 1 : -1
  for (let number = from.line; ; number += step) {
    const line = state.doc.line(number)
    const start = findColumn(line.text, low, state.tabSize)
    const end = findColumn(line.text, high, state.tabSize)
    // A line too short for the block gets a caret at its end.
    const left = line.from + Math.min(start, line.length)
    const right = line.from + Math.min(end, line.length)
    ranges.push(from.column <= to.column ? EditorSelection.range(left, right) : EditorSelection.range(right, left))
    if (number === to.line) break
  }
  return EditorSelection.create(ranges, ranges.length - 1)
}

/**
 * ⌥ and the mouse. A click adds a caret, or takes away one that is there
 * already; a drag selects a block, column by column. What PhpStorm does with
 * ⇧⌥-click and ⌥-drag, with or without the ⇧.
 */
const altMouse = EditorView.mouseSelectionStyle.of((view, event) => {
  if (event.button !== 0 || !event.altKey || event.metaKey || event.ctrlKey) return null
  let start = view.posAtCoords({ x: event.clientX, y: event.clientY }, false)
  const startLine = view.state.doc.lineAt(start).number
  const startColumn = columnAt(view, start, event.clientX)
  const x0 = event.clientX
  const y0 = event.clientY
  let before = view.state.selection
  let moved = false
  return {
    get(current) {
      if (!moved && Math.abs(current.clientX - x0) + Math.abs(current.clientY - y0) > 4) moved = true
      if (!moved) {
        const there = before.ranges.findIndex((range) => range.empty && range.head === start)
        if (there >= 0 && before.ranges.length > 1) {
          const ranges = before.ranges.filter((_, index) => index !== there)
          return EditorSelection.create(ranges, ranges.length - 1)
        }
        return before.addRange(EditorSelection.cursor(start))
      }
      const end = view.posAtCoords({ x: current.clientX, y: current.clientY }, false)
      return block(
        view.state,
        { line: startLine, column: startColumn },
        { line: view.state.doc.lineAt(end).number, column: columnAt(view, end, current.clientX) }
      )
    },
    update(update) {
      if (!update.docChanged) return
      start = update.changes.mapPos(start)
      before = before.map(update.changes)
    }
  }
})

/** Several carets and selections at once, and the mouse that makes them. */
export const multipleCarets: Extension = [
  EditorState.allowMultipleSelections.of(true),
  altMouse,
  crosshairCursor({ key: 'Alt' })
]

// --- the keys ---------------------------------------------------------------------------

/** The editor's own shortcuts, by the id `useShortcuts.ts` lists them under. */
export const EDITOR_COMMANDS: Record<string, Command> = {
  'editor.fold': foldAround,
  'editor.unfold': unfoldCode,
  'editor.foldAll': foldAll,
  'editor.unfoldAll': unfoldAll,
  'editor.selectNext': selectNextOccurrence,
  'editor.unselectNext': unselectOccurrence,
  'editor.selectAll': selectSelectionMatches,
  'editor.grow': growSelection,
  'editor.shrink': shrinkSelection,
  'editor.lineUp': moveLineUp,
  'editor.lineDown': moveLineDown,
  'editor.deleteLine': deleteLine,
  'editor.duplicate': duplicate,
  'editor.comment': toggleComment,
  'editor.blockComment': toggleBlockComment
}

const KEY_NAMES: Record<string, string> = {
  arrowup: 'ArrowUp',
  arrowdown: 'ArrowDown',
  arrowleft: 'ArrowLeft',
  arrowright: 'ArrowRight',
  backspace: 'Backspace',
  delete: 'Delete',
  enter: 'Enter',
  escape: 'Escape',
  home: 'Home',
  end: 'End',
  pageup: 'PageUp',
  pagedown: 'PageDown',
  tab: 'Tab',
  space: 'Space'
}

const MODIFIERS: Record<string, string> = { mod: 'Mod', ctrl: 'Ctrl', alt: 'Alt', shift: 'Shift' }

/**
 * A chord as the shortcuts list spells it (`mod+alt+[`) in CodeMirror's
 * spelling (`Mod-Alt-[`). Null for what is not one key (a click, a drag).
 */
export function codeMirrorKey(chord: string): string | null {
  // `a/b` is two keys written as one row; a chord ending in `+/` is the slash key.
  if (!chord || /click|drag/.test(chord) || chord.replace(/\+\/$/, '').includes('/')) return null
  const parts = chord.split('+')
  let key = parts.pop() ?? ''
  if (!key) return null
  const modifiers: string[] = []
  for (const part of parts) {
    const name = MODIFIERS[part.toLowerCase()]
    if (!name) return null
    modifiers.push(name)
  }
  key = key.length === 1 ? key.toLowerCase() : (KEY_NAMES[key.toLowerCase()] ?? key)
  return [...modifiers, key].join('-')
}

/** The bindings, from the keys the shortcuts list has for them now. */
export function editorBindings(): KeyBinding[] {
  const out: KeyBinding[] = []
  for (const [id, run] of Object.entries(EDITOR_COMMANDS)) {
    const key = codeMirrorKey(keysFor(id))
    if (key) out.push({ key, run, preventDefault: true })
  }
  return out
}

/**
 * The keys, ahead of CodeMirror's own (⇧⌥↑ is copy-line there and move-line
 * here, as in PhpStorm), and the state the grow and shrink keys keep.
 */
export function ideKeys(): Extension {
  return [grownFrom, Prec.high(keymap.of(editorBindings()))]
}
