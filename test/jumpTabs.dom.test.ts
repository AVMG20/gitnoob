// @vitest-environment happy-dom
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import FileTabs from '~/components/FileTabs.vue'
import { useGit, type RepoInfo } from '~/composables/useGit'
import { openTab, resetTabs, switchTabs, tabId, useTabs } from '~/composables/useTabs'
import { openLocation } from '~/composables/useSymbols'
import { navFrom, resetNav } from '~/composables/useNavButtons'
import { setSaveState } from '~/composables/useFileEdit'
import { resetFileTree } from '~/composables/useFileTree'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }))
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined) }))

/**
 * A tab a jump opened (⌘-click, the usages popup, a search result) closes
 * again when you go back out of it, unless you kept it or changed it, and
 * forward opens it again where it was.
 */

const git = useGit()
const tabs = useTabs()
const REPO = '/repos/shop'
const HOME = 'app/Checkout.php'
const VENDOR = 'vendor/magento/module-quote/Model/Quote.php'
const OTHER = 'node_modules/vue/index.js'

let wrapper: ReturnType<typeof mount> | null = null

async function show() {
  wrapper = mount(FileTabs, { attachTo: document.body })
  await flushPromises()
  return wrapper
}

const open = () => tabs.state.tabs.map((tab) => tab.path)
const active = () => tabs.activeTab()?.path ?? null
const ftab = (w: ReturnType<typeof mount>, path: string) => w.find(`.ftab[data-path="${path}"]`)

/** The window as it stands before the jump: one file kept open, caret on line 12. */
function startAtHome() {
  openTab({ path: HOME, mode: 'file' }, { line: 12 })
}

function jump(path: string, line: number) {
  openLocation({ path, line, column: 0, kind: 'method', text: '' })
}

beforeEach(() => {
  resetTabs()
  resetFileTree()
  resetNav()
  git.store.repo = { path: REPO, name: 'shop', head: 'main' } as RepoInfo
  switchTabs(REPO)
  git.store.status = { staged: [], unstaged: [], conflicted: [] }
})

afterEach(() => {
  wrapper?.unmount()
  wrapper = null
  git.store.repo = null
})

describe('a tab a jump opened', () => {
  it('closes when the mouse goes back out of it, and back lands where the jump started', async () => {
    startAtHome()
    jump(VENDOR, 40)
    expect(tabs.activeTab()).toMatchObject({ path: VENDOR, preview: true, jumped: true, line: 40 })
    expect(navFrom('back', 'native')).toBe(true)
    expect(open()).toEqual([HOME])
    expect(tabs.activeTab()).toMatchObject({ path: HOME, line: 12 })
  })

  it('closes on the tab strip’s back arrow too', async () => {
    startAtHome()
    jump(VENDOR, 40)
    const w = await show()
    await w.find('[data-testid="nav-back"]').trigger('click')
    expect(open()).toEqual([HOME])
    expect(active()).toBe(HOME)
  })

  it('stays when it was edited, even once the edit is saved', async () => {
    startAtHome()
    jump(VENDOR, 40)
    setSaveState(REPO, tabId(VENDOR), 'unsaved')
    setSaveState(REPO, tabId(VENDOR), 'saved')
    expect(tabs.activeTab()).toMatchObject({ path: VENDOR, preview: false, dirty: false })
    tabs.goBack()
    expect(open()).toEqual([HOME, VENDOR])
    expect(active()).toBe(HOME)
  })

  it('stays when its tab was double-clicked to keep it', async () => {
    startAtHome()
    jump(VENDOR, 40)
    const w = await show()
    expect(ftab(w, VENDOR).classes()).toContain('preview')
    expect(ftab(w, VENDOR).attributes('title')).toContain('back closes it')
    await ftab(w, VENDOR).trigger('dblclick')
    expect(ftab(w, VENDOR).classes()).not.toContain('preview')
    await w.find('[data-testid="nav-back"]').trigger('click')
    expect(open()).toEqual([HOME, VENDOR])
    expect(active()).toBe(HOME)
  })

  it('stays when the file was opened for keeps (a double click in the tree) after the jump', () => {
    startAtHome()
    jump(VENDOR, 40)
    openTab({ path: VENDOR, mode: 'file' })
    tabs.goBack()
    expect(open()).toEqual([HOME, VENDOR])
  })

  it('never closes a tab that was open before the jump', () => {
    // Kept open earlier, then the jump lands in it.
    openTab({ path: VENDOR, mode: 'file' })
    startAtHome()
    jump(VENDOR, 40)
    expect(tabs.state.tabs).toHaveLength(2)
    tabs.goBack()
    expect(open()).toEqual([VENDOR, HOME])
    expect(active()).toBe(HOME)
  })

  it('never closes, or takes the place of, a preview you opened yourself', () => {
    openTab({ path: HOME, mode: 'file' }, { preview: true })
    jump(VENDOR, 40)
    expect(open()).toEqual([HOME, VENDOR])
    tabs.goBack()
    expect(open()).toEqual([HOME])
    expect(tabs.activeTab()).toMatchObject({ path: HOME, preview: true })
  })

  it('leaves open a jump’s tab it had opened before, when a later jump came back to it', () => {
    startAtHome()
    jump(VENDOR, 40)
    tabs.selectTab(tabId(HOME))
    jump(VENDOR, 80)
    tabs.goBack()
    expect(open()).toEqual([HOME, VENDOR])
    expect(active()).toBe(HOME)
  })

  it('opens again on forward, at the same line, as a jump’s tab once more', async () => {
    startAtHome()
    jump(VENDOR, 40)
    tabs.activeTab()!.line = 44
    tabs.goBack()
    expect(open()).toEqual([HOME])
    expect(navFrom('forward', 'page')).toBe(true)
    expect(open()).toEqual([HOME, VENDOR])
    expect(tabs.activeTab()).toMatchObject({ path: VENDOR, preview: true, jumped: true, line: 44 })
    expect(tabs.state.landing).toMatchObject({ tab: tabId(VENDOR), line: 44 })
    // And back closes it again.
    tabs.goBack()
    expect(open()).toEqual([HOME])
  })

  it('is not kept by moving the caret or scrolling', () => {
    startAtHome()
    jump(VENDOR, 40)
    const tab = tabs.activeTab()!
    tab.line = 90
    tab.caret = 1234
    tab.scrollTop = 800
    tabs.goBack()
    expect(open()).toEqual([HOME])
  })

  it('stays open while back steps through jumps inside it', () => {
    startAtHome()
    jump(VENDOR, 40)
    jump(VENDOR, 120)
    tabs.goBack()
    expect(tabs.activeTab()).toMatchObject({ path: VENDOR, line: 40 })
    tabs.goBack()
    expect(open()).toEqual([HOME])
    expect(active()).toBe(HOME)
  })

  it('takes the place of the last jump’s tab, and back unwinds them one at a time', () => {
    startAtHome()
    jump(VENDOR, 40)
    jump(OTHER, 7)
    // One tab for the chain, not one per step.
    expect(open()).toEqual([HOME, OTHER])
    tabs.goBack()
    expect(open()).toEqual([HOME, VENDOR])
    expect(tabs.activeTab()).toMatchObject({ path: VENDOR, preview: true, jumped: true, line: 40 })
    tabs.goBack()
    expect(open()).toEqual([HOME])
    expect(active()).toBe(HOME)
    tabs.goForward()
    tabs.goForward()
    expect(tabs.activeTab()).toMatchObject({ path: OTHER, jumped: true, line: 7 })
  })
})
