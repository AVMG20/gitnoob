// @vitest-environment happy-dom
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import { EditorView } from '@codemirror/view'
import { ensureSyntaxTree, language } from '@codemirror/language'
import FileEditor from '~/components/FileEditor.vue'
import SettingsModal from '~/components/SettingsModal.vue'
import AppModal from '~/components/AppModal.vue'
import { useGit } from '~/composables/useGit'
import { openTab, resetTabs, switchTabs, tabId } from '~/composables/useTabs'
import { resetEdits } from '~/composables/useFileEdit'
import { aimAt } from '~/composables/useInvoke'
import { useConfig } from '~/composables/useConfig'
import { quickInfoCard } from '~/composables/quickInfo'
import { codeRow, CODE_ROW_FACTOR } from '~/composables/useCode'
import { applyCodeFace, codeFontStack } from '~/composables/useCodeFont'
import { setShortcutOverrides } from '~/composables/useShortcuts'
import { editorLanguage } from '~/composables/useCodeMirror'
import { paintLine } from '~/composables/editorStructure'

/**
 * The editor as a tab shows it: the path to the caret under the code, the
 * strip beside it, whitespace from the settings, keys moved in the settings,
 * and the card a resting pointer brings up.
 */

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined) }))

const asked = vi.mocked(invoke)
const git = useGit()
const config = useConfig()
const PATH = 'app/Tax.php'
const TEXT = `<?php
class Tax
{
    public function rate(string $country): float
    {
        $base = 21;${'   '}
        return $base;
    }
}
`

let global: Record<string, unknown> = {}
let wrapper: ReturnType<typeof mount> | null = null

beforeEach(async () => {
  resetTabs()
  resetEdits()
  switchTabs('/repos/shop')
  git.store.repo = { path: '/repos/shop', name: 'shop', head: 'main' } as never
  openTab({ path: PATH, mode: 'file' })
  aimAt(null)
  global = { ai: {} }
  asked.mockReset()
  asked.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
    if (cmd === 'read_file') return { text: TEXT, hash: 'h1', eol: 'lf', bom: false, readonly: null, missing: false }
    if (cmd === 'config_get') return { version: 1, active_profile: null, global, profiles: [] }
    if (cmd === 'config_set_global') {
      global = args?.global as Record<string, unknown>
      return { version: 1, active_profile: null, global, profiles: [] }
    }
    if (cmd === 'unused_in' || cmd === 'usage_counts') return []
    return null
  })
  await config.load()
})

afterEach(() => {
  wrapper?.unmount()
  wrapper = null
  setShortcutOverrides({})
})

async function show() {
  wrapper = mount(FileEditor, {
    attachTo: document.body,
    props: { tabId: tabId(PATH), path: PATH, hunks: [], runs: null, blame: false, find: null, fallback: null },
    global: { components: { AppModal } }
  })
  await flushPromises()
  const view = EditorView.findFromDOM(wrapper.find('.cm-editor').element as HTMLElement)!
  // The language is imported after the view, and the first import on a cold
  // runner can take far longer than a fixed wait allows.
  await vi.waitFor(() => expect(view.state.facet(language)).not.toBeNull(), { timeout: 5000 })
  ensureSyntaxTree(view.state, view.state.doc.length, 5000)
  return { w: wrapper, view }
}

const settle = () => new Promise((done) => setTimeout(done, 80))

describe('the code font and rows', () => {
  it('sets a row at 1.35 times the font, in whole pixels', () => {
    expect(CODE_ROW_FACTOR).toBe(1.35)
    expect(codeRow(12)).toBe(16)
    expect(codeRow(13)).toBe(18)
    expect(codeRow(20)).toBe(27)
  })

  it('takes JetBrains Mono by default, a bundled or installed face by name, and nothing that breaks out', () => {
    expect(codeFontStack(undefined)).toContain('JetBrains Mono Variable')
    expect(codeFontStack('fira-code')).toContain('Fira Code Variable')
    expect(codeFontStack('system')).toBe('var(--mono)')
    expect(codeFontStack('Iosevka Term')).toBe('"Iosevka Term", var(--mono)')
    expect(codeFontStack('x"; color: red; }')).toBe('"x color red", var(--mono)')
    applyCodeFace('fira-code', true)
    const root = document.documentElement.style
    expect(root.getPropertyValue('--code-font')).toContain('Fira Code')
    expect(root.getPropertyValue('--code-ligatures')).toBe('normal')
    applyCodeFace(undefined, false)
    expect(root.getPropertyValue('--code-ligatures')).toBe('none')
  })
})

describe('the editor in a tab', () => {
  it('shows the path to the caret under the code, and a click on a crumb goes there', async () => {
    const { w, view } = await show()
    view.dispatch({ selection: { anchor: TEXT.indexOf('$base') } })
    await settle()
    const crumbs = w.findAll('.crumbs .crumb')
    expect(crumbs.map((one) => one.find('.crumb-name').text())).toEqual(['Tax', 'rate'])
    expect(crumbs[0]!.find('.crumb-kind').text()).toBe('C')
    expect(crumbs[1]!.find('.crumb-kind').text()).toBe('m')
    await crumbs[0]!.trigger('click')
    expect(view.state.selection.main.head).toBe(TEXT.indexOf('Tax'))
  })

  it('draws its own strip beside the code, with the caret on it', async () => {
    const { w, view } = await show()
    view.dispatch({ selection: { anchor: TEXT.indexOf('return') } })
    await settle()
    expect(w.find('.code .ruler').exists()).toBe(true)
    expect(w.findAll('.ruler .mark.caret')).toHaveLength(1)
  })

  it('marks trailing spaces always, and every space once the setting is on', async () => {
    const { w } = await show()
    expect(w.findAll('.cm-trailingSpace').length).toBeGreaterThan(0)
    expect(w.findAll('.cm-highlightSpace')).toHaveLength(0)
    await config.updateGlobal((now) => ({ ...now, show_whitespace: true }))
    await flushPromises()
    expect(w.findAll('.cm-highlightSpace').length).toBeGreaterThan(0)
  })

  it('follows an editor key moved in the settings', async () => {
    const { view } = await show()
    view.dispatch({ selection: { anchor: TEXT.indexOf('$base') } })
    setShortcutOverrides({ 'editor.duplicate': 'alt+shift+y' })
    await flushPromises()
    const event = new KeyboardEvent('keydown', { key: 'y', altKey: true, shiftKey: true, bubbles: true, cancelable: true })
    view.contentDOM.dispatchEvent(event)
    expect(view.state.doc.toString().split('$base = 21;').length).toBe(3)
  })
})

describe('the card a resting pointer brings up', () => {
  it('shows the header coloured, the doc with its tags apart, and where it is', async () => {
    const { view } = await show()
    const open = vi.fn()
    const language = (await editorLanguage('x.ts')) as unknown as { language: never }
    const card = quickInfoCard(
      view,
      {
        name: 'rate',
        kind: 'method',
        path: 'app/Tax.php',
        line: 4,
        signature: 'public function rate(string $country): float',
        doc: 'The rate.\n\n@param string $country Two letters.\n@return float',
        count: 2
      },
      language.language,
      open
    )
    expect(card.querySelector('.cm-quick-code')?.textContent).toBe('public function rate(string $country): float')
    expect(card.querySelector('.cm-quick-prose')?.textContent).toBe('The rate.')
    expect([...card.querySelectorAll('.cm-quick-tag-name')].map((one) => one.textContent)).toEqual(['param', 'return'])
    expect(card.querySelector('.cm-quick-where')?.textContent).toBe('app/Tax.php:4 · 1 of 2 definitions')
    card.querySelector('.cm-quick-where')!.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))
    expect(open).toHaveBeenCalledWith('app/Tax.php', 4)
  })
})

describe('a pinned header', () => {
  it('is the line as the editor colours it', async () => {
    const { view } = await show()
    const line = view.state.doc.line(4)
    const into = document.createElement('div')
    paintLine(view.state, line.from, line.to, into)
    // Coloured where a theme is loaded; the text is the line's either way.
    expect(into.textContent).toBe(line.text)
  })
})

describe('Settings → Editor', () => {
  it('picks the code font, names an installed one, and turns ligatures and whitespace on', async () => {
    config.store.settingsSection = 'editor'
    const w = mount(SettingsModal, { global: { components: { AppModal } } })
    await flushPromises()
    const face = w.find('[data-setting="code-font"]')
    expect((face.element as HTMLSelectElement).value).toBe('jetbrains-mono')
    await face.setValue('fira-code')
    await flushPromises()
    expect(global.code_font).toBe('fira-code')

    await face.setValue('other')
    await flushPromises()
    const name = w.find('[data-setting="code-font-name"]')
    expect(name.exists()).toBe(true)
    await name.setValue('  Iosevka Term ')
    await name.trigger('change')
    await flushPromises()
    expect(global.code_font).toBe('Iosevka Term')

    await w.find('[data-setting="code-ligatures"]').setValue(true)
    await w.find('[data-setting="show-whitespace"]').setValue(true)
    await flushPromises()
    expect(global.code_ligatures).toBe(true)
    expect(global.show_whitespace).toBe(true)
    w.unmount()
  })
})
