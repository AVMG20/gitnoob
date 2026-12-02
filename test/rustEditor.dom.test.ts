// @vitest-environment happy-dom
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import { EditorState, type Extension } from '@codemirror/state'
import { EditorView } from '@codemirror/view'
import { ensureSyntaxTree, syntaxTree } from '@codemirror/language'
import { completionStatus, currentCompletions } from '@codemirror/autocomplete'
import { getStyleTags, tags as t, type Tag } from '@lezer/highlight'
import { basics, editorLanguage } from '~/composables/useCodeMirror'
import { crumbsAt } from '~/composables/editorStructure'
import {
  attributeTag,
  classRefTag,
  constantTag,
  docCodeTag,
  docCommentTag,
  docHeadingTag,
  enumMemberTag,
  formatTag,
  lifetimeTag,
  moduleTag,
  parameterTag,
  primitiveTag,
  selfTag,
  semanticMarks,
  tryTag,
  typeParamTag
} from '~/composables/editorSemantics'
import { importable, memberAccess, wantsImport } from '~/composables/useAutocomplete'
import { quickInfoCard } from '~/composables/quickInfo'
import FileEditor from '~/components/FileEditor.vue'
import { useGit } from '~/composables/useGit'
import { openTab, resetTabs, switchTabs, tabId } from '~/composables/useTabs'
import { resetEdits } from '~/composables/useFileEdit'
import { aimAt } from '~/composables/useInvoke'
import { useConfig } from '~/composables/useConfig'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/plugin-dialog', () => ({ ask: vi.fn(async () => true) }))
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined) }))

/**
 * Rust in the editor: the colours RustRover gives that the grammar alone
 * does not (rustLanguage.ts, editorSemantics.ts), the structure under the
 * caret, the hover's Markdown, and what the completion list asks for.
 */

const RUST = `use laravel::config::database::{ConnectionConfig, Database};
use laravel::config::{self, Env};

const MAX: u8 = 3;

/// Builds the database. Uses \`Env\`.
///
/// # Examples
#[config::section]
#[derive(Debug, Clone)]
fn database<'a, T: Into<String>>(env: &'a Env, name: T) -> Result<Database, Error> {
    let mut database = Database::from_env(env)?;
    database.add_connection("sqlite", ConnectionConfig::new("s")).apply_env(env);
    println!("{} {name:?} {{literal}}", MAX);
    let shape = Shape::Circle;
    let found = Some(1);
    Self::new();
    crate::helpers::run();
    Ok(database)
}

enum Shape {
    Circle,
}

impl Display for Shape {
    #[inline]
    fn fmt(&self) -> u8 {
        0
    }
}

macro_rules! square {
    ($x:expr) => { $x * $x };
}
`

let views: EditorView[] = []

afterEach(() => {
  for (const view of views) view.destroy()
  views = []
})

async function editor(doc: string, more: Extension = []) {
  const language = (await editorLanguage('src/main.rs')) ?? []
  const view = new EditorView({
    parent: document.body,
    state: EditorState.create({ doc, extensions: [basics(), language, more] })
  })
  ensureSyntaxTree(view.state, view.state.doc.length, 5000)
  views.push(view)
  return view
}

/** The overlay tags on each piece of text, in order. */
function overlays(view: EditorView) {
  const marks = semanticMarks(view.state, 0, view.state.doc.length)
  return (text: string) =>
    marks.filter((one) => view.state.sliceDoc(one.from, one.to) === text).map((one) => one.tag as Tag)
}

/** The grammar's own tags on the innermost node at `text` (+ `skip`). */
function grammarTags(view: EditorView, text: string, skip = 1, nth = 0) {
  let at = -1
  for (let i = 0; i <= nth; i++) at = RUST.indexOf(text, at + 1)
  const node = syntaxTree(view.state).resolveInner(at + skip, 1)
  return getStyleTags(node)?.tags ?? []
}

describe('Rust colours', () => {
  it('paints calls through a path as calls, and modules apart from types', async () => {
    const view = await editor(RUST)
    expect(grammarTags(view, 'from_env')).toContain(t.function(t.variableName))
    expect(grammarTags(view, 'new("s")')).toContain(t.function(t.variableName))
    expect(grammarTags(view, 'apply_env')).toContain(t.function(t.propertyName))
    expect(grammarTags(view, 'laravel')).toContain(moduleTag)
    const tagOf = overlays(view)
    // Capitalised segments are types, in a `use` list as well as before `::`
    // (where it is a type name already, the grammar says so itself).
    expect(tagOf('Database')).toEqual([classRefTag, classRefTag])
    expect(tagOf('ConnectionConfig')).toEqual([classRefTag, classRefTag])
    // Lower-case segments stay modules: no overlay on them.
    expect(tagOf('laravel')).toEqual([])
  })

  it('tells self, Self, crate and super apart as the language’s own names', async () => {
    const view = await editor(RUST)
    expect(grammarTags(view, 'self, Env', 0)).toContain(selfTag)
    expect(grammarTags(view, 'crate::helpers', 0)).toContain(selfTag)
    expect(grammarTags(view, '&self', 1)).toContain(selfTag)
    expect(overlays(view)('Self')).toEqual([selfTag])
  })

  it('paints attributes, macros, lifetimes and generic parameters', async () => {
    const view = await editor(RUST)
    expect(grammarTags(view, 'section')).toContain(attributeTag)
    expect(grammarTags(view, 'derive')).toContain(attributeTag)
    expect(grammarTags(view, "'a,", 0)).toContain(lifetimeTag)
    expect(grammarTags(view, 'T: Into', 0)).toContain(typeParamTag)
    expect(grammarTags(view, 'square')).toContain(t.definition(t.macroName))
    const tagOf = overlays(view)
    expect(tagOf('#[')).toEqual([attributeTag, attributeTag, attributeTag])
    expect(tagOf('Debug')).toEqual([classRefTag])
    // `T` where it is used is the parameter's colour too.
    expect(tagOf('T')).toEqual([typeParamTag])
    expect(tagOf('u8')).toEqual([primitiveTag, primitiveTag])
  })

  it('paints variants, constants and parameters', async () => {
    const view = await editor(RUST)
    expect(grammarTags(view, 'Circle,', 0)).toContain(enumMemberTag)
    expect(grammarTags(view, 'MAX:', 0)).toContain(constantTag)
    expect(grammarTags(view, 'env: &', 0)).toContain(parameterTag)
    const tagOf = overlays(view)
    expect(tagOf('Circle')).toEqual([enumMemberTag])
    expect(tagOf('Some')).toEqual([enumMemberTag])
    expect(tagOf('Ok')).toEqual([enumMemberTag])
    expect(tagOf('MAX')).toEqual([constantTag])
    expect(tagOf('env')).toEqual([parameterTag, parameterTag])
    expect(tagOf('?')).toEqual([tryTag])
  })

  it('picks out the placeholders of a format string, not an escaped brace', async () => {
    const view = await editor(RUST)
    const tagOf = overlays(view)
    expect(tagOf('{}')).toEqual([formatTag])
    expect(tagOf('{name:?}')).toEqual([formatTag])
    expect(tagOf('{{literal}}')).toEqual([])
    // A plain string is not a format string.
    expect(tagOf('"sqlite"')).toEqual([])
  })

  it('reads a doc comment as Markdown: code and headings', async () => {
    const view = await editor(RUST)
    const tagOf = overlays(view)
    expect(tagOf('/// Builds the database. Uses `Env`.')).toEqual([docCommentTag])
    expect(tagOf('`Env`')).toEqual([docCodeTag])
    expect(tagOf('# Examples')).toEqual([docHeadingTag])
  })
})

describe('Rust structure', () => {
  it('names impl blocks, methods under attributes, and macros', async () => {
    const view = await editor(RUST)
    const crumbs = (text: string) =>
      crumbsAt(view.state, RUST.indexOf(text)).map((one) => `${one.kind}:${one.name}`)
    expect(crumbs('0\n')).toEqual(['class:impl Display for Shape', 'method:fmt'])
    expect(crumbs('$x * $x')).toEqual(['macro:square!'])
    expect(crumbs('let shape')).toEqual(['function:database'])
  })
})

describe('Rust completion helpers', () => {
  it('opens members after a dot or two colons, not after a number', () => {
    expect(memberAccess('src/main.rs', 'database.')).toBe('.')
    expect(memberAccess('src/main.rs', 'build()?.ap')).toBe('.')
    expect(memberAccess('src/main.rs', 'Shape::Ci')).toBe('::')
    expect(memberAccess('src/main.rs', 'Vec::<u8>::')).toBe('::')
    expect(memberAccess('src/main.rs', 'let x = 1.')).toBe(null)
    expect(memberAccess('src/main.rs', '0..')).toBe(null)
  })

  it('imports a workspace type, not a name already in scope', () => {
    expect(importable('src/main.rs', { name: 'Greeter', kind: 'class', path: 'src/foo.rs' })).toBe(true)
    expect(importable('src/main.rs', { name: 'database', kind: 'variable', path: 'local' })).toBe(false)
    expect(importable('src/main.rs', { name: 'Env', kind: 'class', path: 'laravel::config::Env' })).toBe(false)
  })

  it('adds no use line inside a use or mod line, or after a path', async () => {
    const language = (await editorLanguage('src/main.rs')) ?? []
    const at = (text: string) => {
      const state = EditorState.create({ doc: text.replace('|', ''), extensions: [language] })
      return wantsImport(state, text.indexOf('|'))
    }
    expect(at('fn main() {\n    |Gre\n}')).toBe(true)
    expect(at('use crate::foo::|Gre')).toBe(false)
    expect(at('pub use |Gre')).toBe(false)
    expect(at('fn main() { foo::|Gre }')).toBe(false)
  })
})

describe('the Rust hover', () => {
  it('shows where it lives, and the docs as Markdown with coloured code', async () => {
    const view = await editor(RUST)
    const card = quickInfoCard(
      view,
      {
        name: 'from_env',
        kind: 'method',
        path: 'core/src/database.rs',
        line: 12,
        signature: 'impl Database\npub fn from_env(env: &Env) -> Self',
        doc: 'Reads `DB_*` from the environment.\n\n# Examples\n\n```\n# use core::Env;\nlet db = Database::from_env(&env);\n```\n\n- one\n- two',
        count: 1,
        container: 'core::database'
      },
      null,
      () => undefined
    )
    expect(card.querySelector('.cm-quick-container')?.textContent).toBe('core::database')
    expect(card.querySelector('.cm-quick-inline')?.textContent).toBe('DB_*')
    expect(card.querySelector('.cm-quick-heading')?.textContent).toBe('Examples')
    const block = card.querySelector('.cm-quick-block')?.textContent ?? ''
    // rustdoc's hidden `# ` lines are left out.
    expect(block).toBe('let db = Database::from_env(&env);')
    expect([...card.querySelectorAll('.cm-quick-item')].map((one) => one.textContent)).toEqual(['• one', '• two'])
  })
})

// --- the list, in a Rust file in the editor ------------------------------------------

const asked = vi.mocked(invoke)
const git = useGit()
const PATH = 'src/main.rs'
const TAB = tabId(PATH)
const SOURCE = 'use crate::foo::Shape;\n\nfn main() {\n    let database = make();\n    \n}\n'
const INSIDE = SOURCE.indexOf('    \n}') + 4
let calls: { cmd: string; args: Record<string, unknown> }[] = []
let wrapper: ReturnType<typeof mount> | null = null

const wait = (ms: number) => new Promise((done) => setTimeout(done, ms))
const settle = () => wait(260).then(flushPromises)
const labels = (view: EditorView) => currentCompletions(view.state).map((one) => one.label)
const editorOf = (w: ReturnType<typeof mount>) => EditorView.findFromDOM(w.find('.cm-editor').element as HTMLElement)!

function typeAt(view: EditorView, text: string, at = view.state.selection.main.head) {
  view.dispatch({ changes: { from: at, insert: text }, selection: { anchor: at + text.length }, userEvent: 'input.type' })
}

describe('the Rust list in the editor', () => {
  beforeEach(async () => {
    resetTabs()
    resetEdits()
    switchTabs('/repos/app')
    git.store.repo = { path: '/repos/app', name: 'app', head: 'main' } as never
    openTab({ path: PATH, mode: 'file' })
    calls = []
    aimAt(null)
    asked.mockReset()
    asked.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      calls.push({ cmd, args: args ?? {} })
      if (cmd === 'read_file') return { text: SOURCE, hash: 'h1', eol: 'lf', bom: false, readonly: null, missing: false }
      if (cmd === 'complete_members') {
        const offset = Number(args?.offset)
        return {
          receiver: 'Database',
          access: 'instance',
          from: offset,
          items: [
            { name: 'apply_env', kind: 'method', static: false, visibility: 'public', signature: '(&mut self) -> &mut Self', summary: null, class: 'Database', inherited: false },
            { name: 'connections', kind: 'property', static: false, visibility: 'public', signature: 'Vec<Connection>', summary: null, class: 'Database', inherited: false }
          ]
        }
      }
      if (cmd === 'complete_symbols') {
        return String(args?.prefix).startsWith('Gre')
          ? [
              { name: 'Greeting', kind: 'variable', path: 'local' },
              { name: 'Greeter', kind: 'class', path: 'src/foo.rs' }
            ]
          : []
      }
      if (cmd === 'complete_import') return { offset: SOURCE.indexOf('\n\nfn main'), text: '\nuse crate::foo::Greeter;' }
      if (cmd === 'config_get') return { global: { usage_counts: false }, profiles: [] }
      if (cmd === 'unused_in' || cmd === 'usage_counts') return []
      return null
    })
    await useConfig().load()
  })

  afterEach(() => {
    wrapper?.unmount()
    wrapper = null
    git.store.repo = null
  })

  async function show() {
    wrapper = mount(FileEditor, {
      attachTo: document.body,
      props: { tabId: TAB, path: PATH, hunks: [], runs: null, blame: false, find: null, fallback: null }
    })
    await flushPromises()
    await wait(80)
    await flushPromises()
    return editorOf(wrapper)
  }

  it('lists a value’s fields and methods after a dot', async () => {
    const view = await show()
    typeAt(view, 'database.', INSIDE)
    await settle()
    expect(completionStatus(view.state)).toBe('active')
    expect(labels(view)).toEqual(expect.arrayContaining(['apply_env', 'connections']))
  })

  it('asks for names in scope with the text, and adds the use line for a workspace type', async () => {
    const view = await show()
    typeAt(view, 'Gre', INSIDE)
    await settle()
    const call = calls.find((one) => one.cmd === 'complete_symbols')!
    expect(call.args).toMatchObject({ path: PATH, offset: INSIDE + 3 })
    expect(String(call.args.text)).toContain('let database')
    expect(labels(view)).toEqual(expect.arrayContaining(['Greeting', 'Greeter']))
    const at = labels(view).indexOf('Greeter')
    for (let i = 0; i < at; i++) {
      view.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }))
    }
    view.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    await flushPromises()
    await wait(20)
    expect(view.state.doc.toString()).toContain('use crate::foo::Shape;\nuse crate::foo::Greeter;')
    expect(view.state.doc.toString()).toContain('    Greeter\n}')
  })
})
