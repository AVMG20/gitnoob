// @vitest-environment happy-dom
import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, h } from 'vue'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import FileTree from '~/components/FileTree.vue'
import SearchModal from '~/components/SearchModal.vue'
import AppModal from '~/components/AppModal.vue'
import { useGit, type RepoInfo } from '~/composables/useGit'
import { resetTabs, switchTabs } from '~/composables/useTabs'
import { resetFileTree, searchFolderOf, treeFolder, type DirEntry } from '~/composables/useFileTree'
import { openSearch, resetSearch, search, takeDone } from '~/composables/useSearch'
import { useShortcuts } from '~/composables/useShortcuts'
import { useContextMenu, type MenuItem } from '~/composables/useContextMenu'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined) }))

/**
 * From the Files tree into the search window: ⌘⇧F with a folder selected,
 * or a file in vendor/ or one git ignores, searches inside that folder, all
 * of it, whatever the two source toggles say. The toggles say their keys.
 */

const asked = vi.mocked(invoke)
const git = useGit()
const menu = useContextMenu()
const isMac = navigator.userAgent.includes('Mac')

const entry = (path: string, dir = false, ignored = false): DirEntry => ({
  name: path.slice(path.lastIndexOf('/') + 1),
  path,
  dir,
  ignored,
  link: false
})

const DISK: Record<string, DirEntry[]> = {
  '': [
    entry('app', true),
    entry('generated', true, true),
    entry('node_modules', true, true),
    entry('vendor', true, true),
    entry('.env', false, true),
    entry('composer.json')
  ],
  app: [entry('app/etc', true)],
  'app/etc': [entry('app/etc/config.php'), entry('app/etc/env.php', false, true)],
  vendor: [entry('vendor/magento', true, true), entry('vendor/autoload.php', false, true)],
  'vendor/magento': [entry('vendor/magento/module-quote', true, true)],
  'vendor/magento/module-quote': [entry('vendor/magento/module-quote/Model', true, true)],
  'vendor/magento/module-quote/Model': [entry('vendor/magento/module-quote/Model/Quote.php', false, true)]
}

/** The tree with ⌘⇧F bound the way the window binds it. */
const Host = defineComponent({
  setup() {
    useShortcuts({ 'search.text': () => openSearch('text', false, treeFolder.dir) })
    return () => h(FileTree)
  }
})

let wrappers: ReturnType<typeof mount>[] = []

async function showTree() {
  const w = mount(Host, { attachTo: document.body, global: { components: { AppModal } } })
  wrappers.push(w)
  await flushPromises()
  return w
}

async function showSearch() {
  const w = mount(SearchModal, { attachTo: document.body, global: { components: { AppModal } } })
  wrappers.push(w)
  await flushPromises()
  return w
}

const row = (w: ReturnType<typeof mount>, path: string) => w.find(`.space .row[data-path="${path}"]`)

/** A click on a row, the way a mouse gives it: the list takes the focus on the way down. */
async function click(w: ReturnType<typeof mount>, path: string) {
  const list = w.find('.list').element as HTMLElement
  list.focus()
  list.dispatchEvent(new FocusEvent('focus'))
  await row(w, path).trigger('click')
  await flushPromises()
}

/** ⌘⇧F (Ctrl+Shift+F elsewhere), pressed with the focus where it is. */
async function searchKey() {
  const target = (document.activeElement as HTMLElement | null) ?? document.body
  target.dispatchEvent(
    new KeyboardEvent('keydown', {
      key: 'F',
      code: 'KeyF',
      shiftKey: true,
      metaKey: isMac,
      ctrlKey: !isMac,
      bubbles: true,
      cancelable: true
    })
  )
  await flushPromises()
}

function item(label: string, items: MenuItem[] = menu.state.items): MenuItem | undefined {
  for (const one of items) {
    if (one.label === label) return one
    const inside = one.children && item(label, one.children)
    if (inside) return inside
  }
  return undefined
}

const wait = (ms: number) => new Promise((done) => setTimeout(done, ms))
const lastSearch = () => asked.mock.calls.filter(([cmd]) => cmd === 'search_text').at(-1)?.[1] as
  | { options: Record<string, unknown> }
  | undefined

beforeEach(() => {
  localStorage.removeItem('gitnoob.searchSources')
  resetTabs()
  resetFileTree()
  resetSearch()
  menu.close()
  asked.mockReset()
  asked.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
    if (cmd === 'list_dir') return DISK[String(args?.path ?? '')] ?? []
    if (cmd === 'find_files') return []
    return null
  })
  git.store.repo = { path: '/repos/shop', name: 'shop', head: 'main' } as RepoInfo
  switchTabs('/repos/shop')
  git.store.status = { staged: [], unstaged: [], conflicted: [] }
})

afterEach(() => {
  for (const one of wrappers) one.unmount()
  wrappers = []
  menu.close()
  git.store.repo = null
  git.store.status = null
})

describe('the folder ⌘⇧F searches, from a row of the tree', () => {
  it('is the folder itself, a file’s package in a dependency, and an ignored file’s folder', () => {
    expect(searchFolderOf('vendor', true, true)).toBe('vendor')
    expect(searchFolderOf('app/code', true, false)).toBe('app/code')
    expect(searchFolderOf('vendor/magento/module-quote/Model/Quote.php', false, true)).toBe('vendor/magento/module-quote')
    expect(searchFolderOf('vendor/autoload.php', false, true)).toBe('vendor')
    expect(searchFolderOf('node_modules/vue/dist/vue.js', false, true)).toBe('node_modules/vue')
    expect(searchFolderOf('node_modules/@vue/runtime-core/index.js', false, true)).toBe('node_modules/@vue/runtime-core')
    expect(searchFolderOf('app/etc/env.php', false, true)).toBe('app/etc')
    // The whole project has these already.
    expect(searchFolderOf('app/etc/config.php', false, false)).toBeNull()
    expect(searchFolderOf('.env', false, true)).toBeNull()
  })
})

describe('⌘⇧F from the Files tree', () => {
  it('searches all of vendor/ after a click on it, with the toggles off', async () => {
    const tree = await showTree()
    await click(tree, 'vendor')
    expect(treeFolder.dir).toBe('vendor')
    await searchKey()
    expect(search.open).toBe(true)
    expect(search.text.scope).toBe('vendor')
    // The window lists the dependencies ahead of the first keystroke.
    expect(asked).toHaveBeenCalledWith('search_prepare', { ignored: false, dependencies: true })

    const w = await showSearch()
    const chip = w.find('[data-testid="search-scope"]')
    expect(chip.text()).toContain('vendor/')
    expect(chip.find('[data-testid="search-scope-all"]').text()).toBe('all files')
    expect(chip.attributes('title')).toContain('everything inside vendor/, dependencies included, whatever the toggles say')
    // The toggles have no say inside the folder, and say so.
    const deps = w.find('[data-option="deps"]')
    expect(deps.attributes('aria-pressed')).toBe('false')
    expect(deps.classes()).toContain('moot')
    expect(deps.attributes('title')).toContain('everything in vendor/ is searched')

    await w.find('.search input[type="text"]').setValue('getQuote')
    await wait(150)
    await flushPromises()
    expect(lastSearch()?.options).toMatchObject({ scope: 'vendor', ignored: false, dependencies: false })
  })

  it('searches a file’s package when the file is in vendor/', async () => {
    const tree = await showTree()
    await click(tree, 'vendor')
    // A single path of folders down to one file opens whole.
    await click(tree, 'vendor/magento')
    await click(tree, 'vendor/magento/module-quote/Model/Quote.php')
    expect(treeFolder.dir).toBe('vendor/magento/module-quote')
    await searchKey()
    expect(search.text.scope).toBe('vendor/magento/module-quote')
  })

  it('searches the folder of an ignored file, and the whole project from a project file', async () => {
    const tree = await showTree()
    await click(tree, 'app')
    await click(tree, 'app/etc')
    await click(tree, 'app/etc/env.php')
    expect(treeFolder.dir).toBe('app/etc')
    await click(tree, 'app/etc/config.php')
    expect(treeFolder.dir).toBeNull()
    await searchKey()
    expect(search.open).toBe(true)
    expect(search.text.scope).toBe('')
  })

  it('forgets the folder once the tree lets go of the focus', async () => {
    const tree = await showTree()
    await click(tree, 'vendor')
    const list = tree.find('.list').element as HTMLElement
    list.blur()
    list.dispatchEvent(new FocusEvent('blur'))
    await flushPromises()
    expect(treeFolder.dir).toBeNull()
  })

  it('offers "Search in folder…" on vendor/, node_modules/ and a folder git ignores', async () => {
    const tree = await showTree()
    for (const folder of ['vendor', 'node_modules', 'generated', 'app']) {
      await row(tree, folder).trigger('contextmenu')
      await flushPromises()
      const searchIn = item('Search in folder…')
      expect(searchIn, folder).toBeDefined()
      searchIn!.action!()
      expect(search.open).toBe(true)
      expect(search.text.scope).toBe(folder)
      menu.close()
      search.open = false
    }
  })
})

describe('the source toggles', () => {
  it('flip with ⌥G and ⌥D in both modes and say their keys', async () => {
    openSearch('text')
    const w = await showSearch()
    const box = w.find('.search input[type="text"]').element
    const alt = (code: string) =>
      box.dispatchEvent(new KeyboardEvent('keydown', { key: '©', code, altKey: true, bubbles: true, cancelable: true }))
    expect(w.find('[data-option="ignored"]').attributes('title')).toMatch(/G\)/)
    expect(w.find('[data-option="deps"]').attributes('title')).toMatch(/D\)/)
    alt('KeyG')
    await flushPromises()
    expect(search.text.ignored).toBe(true)
    alt('KeyD')
    await flushPromises()
    expect(search.text.deps).toBe(true)
    expect(asked).toHaveBeenCalledWith('search_prepare', { ignored: true, dependencies: true })
    openSearch('files')
    await flushPromises()
    const before = search.files.deps
    alt('KeyD')
    await flushPromises()
    expect(search.files.deps).toBe(!before)
  })

  it('offers what was left out when a search finds nothing', async () => {
    openSearch('text')
    const w = await showSearch()
    await w.find('.search input[type="text"]').setValue('DB_PASSWORD')
    await wait(150)
    await flushPromises()
    takeDone({ request: search.request, matches: 0, files: 0, more: 0, searched: 10, cancelled: false, error: null })
    await flushPromises()
    const offer = w.find('[data-testid="search-left-out"]')
    expect(offer.text()).toContain('files git ignores')
    expect(offer.text()).toContain('dependencies')
    await offer.find('[data-source="ignored"]').trigger('click')
    expect(search.text.ignored).toBe(true)
    await wait(150)
    await flushPromises()
    expect(lastSearch()?.options).toMatchObject({ ignored: true })
  })
})
