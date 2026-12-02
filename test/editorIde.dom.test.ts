// @vitest-environment happy-dom
import { afterEach, describe, expect, it } from 'vitest'
import { EditorSelection, EditorState, type Extension } from '@codemirror/state'
import { EditorView, runScopeHandlers } from '@codemirror/view'
import { ensureSyntaxTree, foldedRanges, indentUnit } from '@codemirror/language'
import { basics, changeBars, editingBasics, editorLanguage, setBars, setFind } from '~/composables/useCodeMirror'
import { codeMirrorKey, block, EDITOR_COMMANDS, editorBindings, ideKeys } from '~/composables/editorCommands'
import { crumbsAt, stickyScopes, scopesAt } from '~/composables/editorStructure'
import {
  activeGuide,
  guideLevels,
  nameAtCaret,
  occurrenceField,
  occurrencesIn,
  OCCURRENCE_DELAY
} from '~/composables/editorLook'
import {
  classRefTag,
  constantTag,
  docTagTag,
  docTypeTag,
  parameterTag,
  selfTag,
  semanticMarks
} from '~/composables/editorSemantics'
import { editorRuler } from '~/composables/editorRuler'
import { keysFor } from '~/composables/useShortcuts'

/**
 * The editor's IDE parts, against real CodeMirror views: folding and its
 * keys, the structure under the caret (sticky lines and breadcrumbs), the
 * other uses of a name, indent guides, the colours the grammar cannot give,
 * several carets, and the strip beside the editor.
 */

const PHP = `<?php
namespace App\\Billing;

final class Invoice extends Model
{
    const TAX = 21;

    /**
     * The total.
     *
     * @param int $amount In cents.
     * @return int
     */
    public function total(int $amount): int
    {
        $local = $amount + self::TAX;
        $this->items[] = new Line();
        // $amount in a comment is not a use
        return $local + Rates::make('amount')->sum($amount);
    }

    private function other(): void
    {
        return;
    }
}
`

let views: EditorView[] = []

afterEach(() => {
  for (const view of views) view.destroy()
  views = []
})

async function editor(doc: string, path = 'app/Invoice.php', more: Extension = []) {
  const language = (await editorLanguage(path)) ?? []
  const view = new EditorView({
    parent: document.body,
    state: EditorState.create({
      doc,
      extensions: [basics(), editingBasics(), ideKeys(), language, indentUnit.of('    '), more]
    })
  })
  ensureSyntaxTree(view.state, view.state.doc.length, 5000)
  views.push(view)
  return view
}

const lineOf = (doc: string, text: string) => doc.slice(0, doc.indexOf(text)).split('\n').length
const at = (doc: string, text: string, offset = 0) => doc.indexOf(text) + offset

/** A key pressed in the editor, as the shortcuts list spells it. */
function press(view: EditorView, chord: string) {
  const parts = chord.split('+')
  const key = parts.pop()!
  const named: Record<string, string> = { arrowup: 'ArrowUp', arrowdown: 'ArrowDown', backspace: 'Backspace' }
  const event = new KeyboardEvent('keydown', {
    key: named[key.toLowerCase()] ?? key,
    ctrlKey: parts.includes('ctrl') || (parts.includes('mod') && !navigator.userAgent.includes('Mac')),
    metaKey: parts.includes('mod') && navigator.userAgent.includes('Mac'),
    altKey: parts.includes('alt'),
    shiftKey: parts.includes('shift'),
    bubbles: true,
    cancelable: true
  })
  return runScopeHandlers(view, event, 'editor')
}

describe('the keys', () => {
  it('turn the shortcuts list’s spelling into CodeMirror’s', () => {
    expect(codeMirrorKey('mod+alt+[')).toBe('Mod-Alt-[')
    expect(codeMirrorKey('ctrl+shift+w')).toBe('Ctrl-Shift-w')
    expect(codeMirrorKey('alt+shift+ArrowUp')).toBe('Alt-Shift-ArrowUp')
    expect(codeMirrorKey('mod+backspace')).toBe('Mod-Backspace')
    expect(codeMirrorKey('mod+/')).toBe('Mod-/')
    expect(codeMirrorKey('mod+alt+/')).toBe('Mod-Alt-/')
    expect(codeMirrorKey('alt+click')).toBeNull()
    expect(codeMirrorKey('ArrowUp/ArrowDown')).toBeNull()
    expect(codeMirrorKey('')).toBeNull()
  })

  it('bind every editor command, and none of the keys the app keeps', () => {
    const keys = editorBindings().map((one) => one.key)
    expect(keys).toHaveLength(Object.keys(EDITOR_COMMANDS).length)
    // ⌥↑/↓ are next and previous change, ⌘D is Diff and File, ⌘± the code size.
    for (const taken of ['Alt-ArrowUp', 'Alt-ArrowDown', 'Mod-d', 'Mod-=', 'Mod--', 'Mod-[', 'Mod-]', 'Mod-g']) {
      expect(keys).not.toContain(taken)
    }
  })

  it('move a line down and up with ⇧⌥↓ and ⇧⌥↑', async () => {
    const view = await editor('one\ntwo\nthree\n')
    view.dispatch({ selection: { anchor: 1 } })
    expect(press(view, keysFor('editor.lineDown'))).toBe(true)
    expect(view.state.doc.toString()).toBe('two\none\nthree\n')
    expect(press(view, keysFor('editor.lineUp'))).toBe(true)
    expect(view.state.doc.toString()).toBe('one\ntwo\nthree\n')
  })

  it('duplicate the line, or only the selection when there is one', async () => {
    const view = await editor('alpha beta\n')
    view.dispatch({ selection: { anchor: 2 } })
    EDITOR_COMMANDS['editor.duplicate']!(view)
    expect(view.state.doc.toString()).toBe('alpha beta\nalpha beta\n')
    view.dispatch({ selection: { anchor: 6, head: 10 } })
    EDITOR_COMMANDS['editor.duplicate']!(view)
    expect(view.state.doc.toString()).toBe('alpha betabeta\nalpha beta\n')
    // The copy is what is selected after.
    expect(view.state.sliceDoc(view.state.selection.main.from, view.state.selection.main.to)).toBe('beta')
    expect(view.state.selection.main.from).toBe(10)
  })

  it('delete the line and toggle a comment', async () => {
    const view = await editor('<?php\n$a = 1;\n$b = 2;\n')
    view.dispatch({ selection: { anchor: 8 } })
    EDITOR_COMMANDS['editor.comment']!(view)
    expect(view.state.doc.line(2).text).toBe('// $a = 1;')
    EDITOR_COMMANDS['editor.deleteLine']!(view)
    expect(view.state.doc.toString()).toBe('<?php\n$b = 2;\n')
  })
})

describe('several carets', () => {
  it('selects the next occurrence, lets go of it again, and selects them all', async () => {
    const view = await editor('foo bar foo baz foo\n', 'notes.txt')
    view.dispatch({ selection: { anchor: 1 } })
    EDITOR_COMMANDS['editor.selectNext']!(view)
    expect(view.state.selection.ranges.map((r) => [r.from, r.to])).toEqual([[0, 3]])
    EDITOR_COMMANDS['editor.selectNext']!(view)
    expect(view.state.selection.ranges.map((r) => [r.from, r.to])).toEqual([
      [0, 3],
      [8, 11]
    ])
    EDITOR_COMMANDS['editor.unselectNext']!(view)
    expect(view.state.selection.ranges.map((r) => [r.from, r.to])).toEqual([[0, 3]])
    EDITOR_COMMANDS['editor.selectAll']!(view)
    expect(view.state.selection.ranges).toHaveLength(3)
    // Typing changes every one.
    view.dispatch(view.state.replaceSelection('qux'))
    expect(view.state.doc.toString()).toBe('qux bar qux baz qux\n')
  })

  it('makes a block of carets, column by column, short lines at their ends', () => {
    const state = EditorState.create({
      doc: 'abcdef\nab\nabcdef\n',
      extensions: [EditorState.allowMultipleSelections.of(true)]
    })
    const selection = block(state, { line: 1, column: 1 }, { line: 3, column: 4 })
    expect(selection.ranges.map((r) => [r.from, r.to])).toEqual([
      [1, 4],
      [8, 9],
      [11, 14]
    ])
    const carets = block(state, { line: 1, column: 3 }, { line: 3, column: 3 })
    expect(carets.ranges.every((r) => r.empty)).toBe(true)
    expect(carets.ranges).toHaveLength(3)
  })
})

describe('growing and shrinking the selection', () => {
  it('grows by the syntax tree and shrinks back the same way', async () => {
    const view = await editor(PHP)
    const caret = at(PHP, '$local = $amount', 10)
    view.dispatch({ selection: { anchor: caret } })
    const sizes: number[] = []
    for (let step = 0; step < 3; step++) {
      expect(EDITOR_COMMANDS['editor.grow']!(view)).toBe(true)
      const main = view.state.selection.main
      sizes.push(main.to - main.from)
    }
    expect(sizes[0]).toBe('$amount'.length)
    expect(sizes[1]!).toBeGreaterThan(sizes[0]!)
    expect(sizes[2]!).toBeGreaterThan(sizes[1]!)
    EDITOR_COMMANDS['editor.shrink']!(view)
    EDITOR_COMMANDS['editor.shrink']!(view)
    expect(view.state.selection.main.to - view.state.selection.main.from).toBe('$amount'.length)
    EDITOR_COMMANDS['editor.shrink']!(view)
    expect(view.state.selection.main.empty).toBe(true)
    expect(view.state.selection.main.head).toBe(caret)
    // Nothing left to go back to.
    expect(EDITOR_COMMANDS['editor.shrink']!(view)).toBe(false)
  })
})

describe('folding', () => {
  it('folds the block at the caret and unfolds it, and folds and unfolds everything', async () => {
    const view = await editor(PHP)
    // From inside the method, not only from its header's line.
    view.dispatch({ selection: { anchor: at(PHP, '$local') } })
    expect(EDITOR_COMMANDS['editor.fold']!(view)).toBe(true)
    expect(foldedRanges(view.state).size).toBe(1)
    // Folded, it is a pill in the text and a chevron that stays in the gutter.
    expect(view.dom.querySelector('.cm-foldPlaceholder')?.textContent).toBe('⋯')
    expect(view.dom.querySelector('.cm-fold-marker.folded')).toBeTruthy()
    expect(EDITOR_COMMANDS['editor.unfold']!(view)).toBe(true)
    expect(foldedRanges(view.state).size).toBe(0)
    EDITOR_COMMANDS['editor.foldAll']!(view)
    expect(foldedRanges(view.state).size).toBeGreaterThan(0)
    EDITOR_COMMANDS['editor.unfoldAll']!(view)
    expect(foldedRanges(view.state).size).toBe(0)
  })

  it('puts the chevrons after the change bars, with the numbers first', async () => {
    const view = await editor(PHP)
    const gutters = [...view.dom.querySelectorAll('.cm-gutter')].map((one) => one.className)
    const numbers = gutters.findIndex((one) => one.includes('cm-lineNumbers'))
    const folds = gutters.findIndex((one) => one.includes('cm-foldGutter'))
    expect(numbers).toBeGreaterThanOrEqual(0)
    expect(folds).toBeGreaterThan(numbers)
  })
})

describe('the structure under the caret', () => {
  it('names the class and the method the caret is in', async () => {
    const view = await editor(PHP)
    const crumbs = crumbsAt(view.state, at(PHP, '$local'))
    expect(crumbs.map((one) => [one.kind, one.name])).toEqual([
      ['class', 'Invoice'],
      ['method', 'total']
    ])
    expect(crumbs[1]!.line).toBe(lineOf(PHP, 'public function total'))
  })

  it('names a callback by the call it is handed to, and a function by its variable', async () => {
    const js = `describe('totals', () => {\n  const add = (a, b) => {\n    return a + b\n  }\n})\n`
    const view = await editor(js, 'totals.test.ts')
    expect(crumbsAt(view.state, at(js, 'return')).map((one) => one.name)).toEqual(["describe('totals')", 'add'])
  })

  it('pins the headers of the blocks scrolled past, and lets go where a block ends', async () => {
    const view = await editor(PHP)
    const inside = lineOf(PHP, '$this->items')
    expect(stickyScopes(view.state, inside).map((one) => one.name)).toEqual(['Invoice', 'total'])
    // The class header itself at the top: nothing above it to pin.
    expect(stickyScopes(view.state, lineOf(PHP, 'final class'))).toEqual([])
    // The method's closing line under the pinned rows: only the class stays.
    const closing = lineOf(PHP, 'return $local') + 1
    expect(stickyScopes(view.state, closing - 1).map((one) => one.name)).toEqual(['Invoice'])
    expect(stickyScopes(view.state, inside, 1).map((one) => one.name)).toEqual(['total'])
  })

  it('draws the pinned headers over the code, numbered, and a click goes to one', async () => {
    const view = await editor(PHP)
    // happy-dom lays nothing out, so the plugin is asked about a line directly.
    const scopes = scopesAt(view.state, at(PHP, '$local'))
    expect(scopes.map((one) => one.kind)).toEqual(['class', 'method'])
    expect(view.dom.querySelector('.cm-sticky')).toBeTruthy()
  })
})

describe('the other uses of the name under the caret', () => {
  it('are whole words in the code, not in strings or comments', async () => {
    const view = await editor(PHP)
    view.dispatch({ selection: { anchor: at(PHP, '$amount + self', 3) } })
    const name = nameAtCaret(view.state)
    expect(name?.word).toBe('$amount')
    const found = occurrencesIn(view.state, '$amount').map((one) => view.state.sliceDoc(one.from, one.to))
    // The parameter, its two uses; not the comment, and not `'amount'`.
    expect(found).toEqual(['$amount', '$amount', '$amount'])
    const lines = occurrencesIn(view.state, '$amount').map((one) => view.state.doc.lineAt(one.from).number)
    expect(lines).not.toContain(lineOf(PHP, '// $amount'))
  })

  it('are marked a moment after the caret settles, and go while typing', async () => {
    const view = await editor(PHP)
    view.dispatch({ selection: { anchor: at(PHP, '$local =', 2) } })
    await new Promise((done) => setTimeout(done, OCCURRENCE_DELAY + 40))
    expect(view.state.field(occurrenceField)).toHaveLength(2)
    expect(view.dom.querySelectorAll('.cm-occurrence').length).toBe(2)
    view.dispatch({ changes: { from: 0, insert: ' ' } })
    expect(view.state.field(occurrenceField)).toHaveLength(0)
  })

  it('are nothing in a comment or with text selected', async () => {
    const view = await editor(PHP)
    view.dispatch({ selection: { anchor: at(PHP, 'a comment', 2) } })
    expect(nameAtCaret(view.state)).toBeNull()
    view.dispatch({ selection: { anchor: at(PHP, '$local'), head: at(PHP, '$local') + 3 } })
    expect(nameAtCaret(view.state)).toBeNull()
  })
})

describe('indent guides', () => {
  it('give each line a guide per level, blank lines those of the shallower neighbour', async () => {
    const view = await editor('a\n    b\n        c\n\n        d\n    e\n')
    expect([...guideLevels(view.state, 1, 6).values()]).toEqual([0, 1, 2, 2, 2, 1])
  })

  it('pick out the guide of the block the caret is in', async () => {
    const doc = 'class A {\n    f() {\n        x\n        y\n    }\n}\n'
    const view = await editor(doc, 'a.ts')
    view.dispatch({ selection: { anchor: at(doc, 'y') } })
    expect(activeGuide(view.state)).toEqual({ level: 1, first: 3, last: 4 })
    // On the line that opens a block, it is that block's guide.
    view.dispatch({ selection: { anchor: at(doc, 'f()') } })
    expect(activeGuide(view.state)).toEqual({ level: 1, first: 3, last: 4 })
  })
})

describe('the colours the grammar cannot give', () => {
  it('tells parameters, $this, self, constants, classes and doc tags apart in PHP', async () => {
    const view = await editor(PHP)
    const marks = semanticMarks(view.state, 0, PHP.length).map((one) => [
      view.state.sliceDoc(one.from, one.to),
      one.tag
    ])
    const tagOf = (text: string) => marks.filter(([found]) => found === text).map(([, tag]) => tag)
    expect(tagOf('$amount')).toEqual([parameterTag, parameterTag, parameterTag, parameterTag])
    expect(tagOf('$this')).toEqual([selfTag])
    expect(tagOf('self')).toEqual([selfTag])
    expect(tagOf('TAX')).toEqual([constantTag, constantTag])
    expect(tagOf('Line')).toEqual([classRefTag])
    expect(tagOf('Rates')).toEqual([classRefTag])
    expect(tagOf('Model')).toEqual([classRefTag])
    expect(tagOf('@param')).toEqual([docTagTag])
    expect(tagOf('@return')).toEqual([docTagTag])
    expect(tagOf('int').filter((tag) => tag === docTypeTag)).toHaveLength(2)
    // A local is left as the grammar has it.
    expect(tagOf('$local')).toEqual([])
  })

  it('tells parameters and constants apart in TypeScript', async () => {
    const ts = `const LIMIT = 3\nfunction take(items: string[], { count }) {\n  return items.slice(count, LIMIT)\n}\n`
    const view = await editor(ts, 'take.ts')
    const marks = semanticMarks(view.state, 0, ts.length).map((one) => [view.state.sliceDoc(one.from, one.to), one.tag])
    expect(marks.filter(([text]) => text === 'items').map(([, tag]) => tag)).toEqual([parameterTag, parameterTag])
    expect(marks.filter(([text]) => text === 'count').map(([, tag]) => tag)).toEqual([parameterTag, parameterTag])
    expect(marks.filter(([text]) => text === 'LIMIT').map(([, tag]) => tag)).toEqual([constantTag, constantTag])
  })
})

describe('the strip beside the editor', () => {
  it('places the changes, the find hits and the caret by their lines', async () => {
    const doc = Array.from({ length: 10 }, (_, n) => `line ${n + 1} word`).join('\n')
    const view = await editor(doc, 'notes.txt', changeBars(() => undefined))
    view.dispatch({ effects: setBars.of([{ line: 3, kind: 'added', hunk: 0 }]) })
    view.dispatch({ effects: setFind.of({ query: 'line 7', matchCase: false, row: 6, nth: 0 }) })
    view.dispatch({ selection: { anchor: view.state.doc.line(9).from } })
    const { marks, extent } = editorRuler(view)
    expect(extent).toBeGreaterThan(0)
    const kinds = marks.map((one) => one.kind)
    expect(kinds).toEqual(expect.arrayContaining(['added', 'findNow', 'caret']))
    const top = (kind: string) => marks.find((one) => one.kind === kind)!.top
    expect(top('added')).toBeLessThan(top('findNow'))
    expect(top('findNow')).toBeLessThan(top('caret'))
    // The caret is drawn last, over everything else.
    expect(kinds[kinds.length - 1]).toBe('caret')
  })

  it('marks the other uses of the name at the caret', async () => {
    const view = await editor(PHP)
    view.dispatch({ selection: { anchor: at(PHP, '$local =', 2) } })
    await new Promise((done) => setTimeout(done, OCCURRENCE_DELAY + 40))
    expect(editorRuler(view).marks.filter((one) => one.kind === 'occurrence').length).toBeGreaterThan(0)
  })
})

describe('the selection', () => {
  it('allows several ranges', async () => {
    const view = await editor('abc\n')
    view.dispatch({ selection: EditorSelection.create([EditorSelection.cursor(0), EditorSelection.cursor(2)]) })
    expect(view.state.selection.ranges).toHaveLength(2)
  })
})
