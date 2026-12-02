import type { EditorView } from '@codemirror/view'
import type { Mark } from './useCode'
import { barsIn, findRangesIn, hitRangesIn } from './useCodeMirror'
import { occurrenceField } from './editorLook'

/**
 * The strip beside the editor, as PhpStorm's right-hand one: where the changes
 * are, the find box's matches, the other uses of the name under the caret, and
 * the caret itself, each placed where its line is in the whole file.
 *
 * Read off the view's own line heights, so a usage count over a function or a
 * folded block moves the marks with the lines, and against the height of the
 * document rather than of what scrolls: the room `scrollPastEnd` leaves under
 * the last line is not part of the file.
 */

export interface RulerModel {
  marks: Mark[]
  /** The height the marks are fractions of, in px from the top of the scroller. */
  extent: number
}

/** A run of the same kind touching the one before it is one mark. */
function add(into: Mark[], kind: Mark['kind'], top: number, height: number) {
  const last = into[into.length - 1]
  if (last && last.kind === kind && top <= last.top + last.height + 1.5) {
    last.height = Math.max(last.height, top + height - last.top)
  } else {
    into.push({ kind, top, height })
  }
}

export function editorRuler(view: EditorView): RulerModel {
  const state = view.state
  const pad = view.documentPadding.top
  const extent = pad + view.lineBlockAt(state.doc.length).bottom
  if (extent <= 0) return { marks: [], extent: 0 }
  const lineBox = (pos: number) => {
    const block = view.lineBlockAt(pos)
    return { top: pad + block.top, height: Math.max(1, block.height) }
  }
  const byKind = new Map<Mark['kind'], Mark[]>()
  const put = (kind: Mark['kind'], top: number, height: number) => {
    if (!byKind.has(kind)) byKind.set(kind, [])
    add(byKind.get(kind)!, kind, top, height)
  }

  for (const bar of barsIn(state)) {
    if (bar.line > state.doc.lines) continue
    const box = lineBox(state.doc.line(bar.line).from)
    if (bar.kind === 'removed') put('gone', box.top - 2, 4)
    else put(bar.kind, box.top, box.height)
  }
  for (const hit of [...findRangesIn(state), ...hitRangesIn(state)]) {
    const box = lineBox(hit.from)
    put(hit.now ? 'findNow' : 'find', box.top, box.height)
  }
  const uses = state.field(occurrenceField, false) ?? []
  if (uses.length > 1) {
    for (const use of uses) {
      const box = lineBox(use.from)
      put('occurrence', box.top, box.height)
    }
  }
  const caret = lineBox(state.selection.main.head)
  put('caret', caret.top + caret.height / 2 - 1, 2)

  // Drawn in this order: changes under everything, the caret on top.
  const order: Mark['kind'][] = ['added', 'changed', 'gone', 'occurrence', 'find', 'findNow', 'caret']
  const marks: Mark[] = []
  for (const kind of order) {
    for (const mark of byKind.get(kind) ?? []) {
      marks.push({ kind, top: mark.top / extent, height: mark.height / extent })
    }
  }
  return { marks, extent }
}
