// @vitest-environment happy-dom
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import FileTree from '~/components/FileTree.vue'
import AppModal from '~/components/AppModal.vue'
import { useGit, type RepoInfo } from '~/composables/useGit'
import { resetTabs, switchTabs, useTabs } from '~/composables/useTabs'
import { resetFileTree, revealInFiles, treeSession, treeView, type DirEntry } from '~/composables/useFileTree'
import { useContextMenu, type MenuItem } from '~/composables/useContextMenu'
import { useDragDrop } from '~/composables/useDragDrop'
import { clearClip, treeClipboard } from '~/composables/useFileOps'
import { useToasts } from '~/composables/useToasts'
import { filterRows, stickyRows, type TreeRow } from '~/composables/fileTreeRows'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined) }))
vi.mock('@tauri-apps/plugin-dialog', () => ({ ask: vi.fn(async () => true) }))

/**
 * The Files tree with more than one row selected, its toolbar, the folders
 * pinned while it scrolls, and how it reads a folder without flashing.
 */

const asked = vi.mocked(invoke)
const git = useGit()
const tabs = useTabs()
const menu = useContextMenu()
const drag = useDragDrop()

const entry = (path: string, dir = false): DirEntry => ({
  name: path.slice(path.lastIndexOf('/') + 1),
  path,
  dir,
  ignored: false,
  link: false
})

const DISK: Record<string, DirEntry[]> = {
  '': [entry('app', true), entry('docs', true), entry('a.txt'), entry('b.txt'), entry('c.txt'), entry('d.txt')],
  app: [entry('app/Http', true), entry('app/one.php'), entry('app/two.php')],
  'app/Http': [entry('app/Http/Kernel.php'), entry('app/Http/Middleware.php'), entry('app/Http/Routes.php')],
  docs: [entry('docs/guide.md')]
}

/** Folders whose listing waits until the test lets it go. */
const held = new Map<string, () => void>()

let calls: { cmd: string; args: Record<string, unknown> }[] = []
let wrapper: ReturnType<typeof mount> | null = null

async function show() {
  wrapper = mount(FileTree, { attachTo: document.body, global: { components: { AppModal } } })
  await flushPromises()
  return wrapper
}

const row = (w: ReturnType<typeof mount>, path: string) => w.find(`.space .row[data-path="${path}"]`)
const listed = (w: ReturnType<typeof mount>) => w.findAll('.space .row').map((one) => one.attributes('data-path'))
const chosen = (w: ReturnType<typeof mount>) =>
  w.findAll('.space .row.selected').map((one) => one.attributes('data-path'))
const called = (cmd: string) => calls.filter((one) => one.cmd === cmd)
const labels = () => menu.state.items.filter((one) => !one.separator).map((one) => one.label)

function item(label: string, items: MenuItem[] = menu.state.items): MenuItem | undefined {
  for (const one of items) {
    if (one.label === label) return one
    const inside = one.children && item(label, one.children)
    if (inside) return inside
  }
  return undefined
}

async function key(w: ReturnType<typeof mount>, key: string, extra: KeyboardEventInit = {}) {
  const list = w.find('.list').element as HTMLElement
  list.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...extra }))
  await flushPromises()
}

beforeEach(() => {
  resetTabs()
  resetFileTree()
  clearClip()
  menu.close()
  drag.end()
  useToasts().clear()
  held.clear()
  calls = []
  asked.mockReset()
  asked.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
    calls.push({ cmd, args: args ?? {} })
    if (cmd === 'list_dir') {
      const path = String(args?.path ?? '')
      if (path.startsWith('slow')) {
        await new Promise<void>((done) => held.set(path, done))
        return [entry(`${path}/late.txt`)]
      }
      const found = DISK[path]
      if (!found) throw new Error('not a folder')
      return found
    }
    if (cmd === 'move_paths') {
      const from = args?.paths as string[]
      return { from, to: from.map((one) => `${args?.dest}/${one.split('/').pop()}`), error: null }
    }
    if (cmd === 'create_path') return args?.path
    if (cmd === 'trash_paths') return 'Moved to the Trash'
    return null
  })
  git.store.repo = { path: '/repos/site', name: 'site', head: 'main' } as RepoInfo
  switchTabs('/repos/site')
  git.store.status = {
    staged: [{ path: 'b.txt', kind: 'modified' }],
    unstaged: [
      { path: 'a.txt', kind: 'modified' },
      { path: 'c.txt', kind: 'untracked' },
      { path: 'app/one.php', kind: 'modified' }
    ],
    conflicted: []
  }
})

afterEach(() => {
  wrapper?.unmount()
  wrapper = null
  git.store.repo = null
  git.store.status = null
})

describe('selecting more than one row', () => {
  it('adds with ⌘-click, takes a range with ⇧-click, and opens nothing doing either', async () => {
    const w = await show()
    await row(w, 'a.txt').trigger('click')
    expect(tabs.activeTab()?.path).toBe('a.txt')
    await row(w, 'c.txt').trigger('click', { metaKey: true })
    expect(chosen(w)).toEqual(['a.txt', 'c.txt'])
    expect(tabs.state.tabs.map((tab) => tab.path)).toEqual(['a.txt'])
    // ⌘ again takes it back out.
    await row(w, 'c.txt').trigger('click', { metaKey: true })
    expect(chosen(w)).toEqual(['a.txt'])
    // Ctrl does the same off the Mac.
    await row(w, 'd.txt').trigger('click', { ctrlKey: true })
    expect(chosen(w)).toEqual(['a.txt', 'd.txt'])
    // ⇧ takes everything from the anchor, the last row added or taken out.
    await row(w, 'b.txt').trigger('click', { shiftKey: true })
    expect(chosen(w)).toEqual(['b.txt', 'c.txt', 'd.txt'])
    // A plain click is back to one.
    await row(w, 'docs').trigger('click')
    expect(chosen(w)).toEqual(['docs'])
  })

  it('grows with ⇧↓ and ⇧↑, takes every row with ⌘A, and goes back to one on Esc', async () => {
    const w = await show()
    await row(w, 'a.txt').trigger('click')
    await key(w, 'ArrowDown', { shiftKey: true })
    await key(w, 'ArrowDown', { shiftKey: true })
    expect(chosen(w)).toEqual(['a.txt', 'b.txt', 'c.txt'])
    expect(row(w, 'c.txt').classes()).toContain('lead')
    await key(w, 'ArrowUp', { shiftKey: true })
    expect(chosen(w)).toEqual(['a.txt', 'b.txt'])
    await key(w, 'End', { shiftKey: true })
    expect(chosen(w)).toEqual(['a.txt', 'b.txt', 'c.txt', 'd.txt'])
    await key(w, 'a', { metaKey: true })
    expect(chosen(w)).toEqual(listed(w))
    await key(w, 'Escape')
    expect(chosen(w)).toEqual(['d.txt'])
  })

  it('copies, cuts and deletes the whole selection from the keyboard', async () => {
    const w = await show()
    await row(w, 'a.txt').trigger('click')
    await row(w, 'b.txt').trigger('click', { metaKey: true })
    await key(w, 'c', { metaKey: true })
    expect(treeClipboard).toMatchObject({ mode: 'copy', paths: ['a.txt', 'b.txt'] })
    await key(w, 'x', { metaKey: true })
    expect(treeClipboard).toMatchObject({ mode: 'cut', paths: ['a.txt', 'b.txt'] })
    expect(row(w, 'a.txt').classes()).toContain('cut')

    await key(w, 'Backspace', { metaKey: true })
    expect(w.text()).toContain('Delete 2 items?')
    await w.find('.btn-danger').trigger('click')
    await flushPromises()
    expect(called('trash_paths')[0]?.args).toMatchObject({ paths: ['a.txt', 'b.txt'] })
  })

  it('drags the whole selection, and only the row when it was not selected', async () => {
    const w = await show()
    await row(w, 'a.txt').trigger('click')
    await row(w, 'b.txt').trigger('click', { metaKey: true })
    await row(w, 'b.txt').trigger('dragstart')
    await row(w, 'docs').trigger('dragover')
    await row(w, 'docs').trigger('drop')
    await flushPromises()
    expect(called('move_paths')[0]?.args).toMatchObject({ paths: ['a.txt', 'b.txt'], dest: 'docs' })

    await row(w, 'd.txt').trigger('dragstart')
    expect(chosen(w)).toEqual(['d.txt'])
    await row(w, 'docs').trigger('dragover')
    await row(w, 'docs').trigger('drop')
    await flushPromises()
    expect(called('move_paths')[1]?.args).toMatchObject({ paths: ['d.txt'], dest: 'docs' })
  })

  it('gives a selection of many its own menu, and selects a row right-clicked outside it', async () => {
    const w = await show()
    await row(w, 'a.txt').trigger('click')
    await row(w, 'b.txt').trigger('click', { shiftKey: true })
    await row(w, 'c.txt').trigger('click', { metaKey: true })
    await row(w, 'b.txt').trigger('contextmenu')
    expect(chosen(w)).toEqual(['a.txt', 'b.txt', 'c.txt'])
    expect(menu.state.title).toBe('3 items')
    expect(labels()).toEqual(
      expect.arrayContaining(['Open 3 files', 'Stage 2 files', 'Unstage 1 file', 'Discard changes…', 'Cut', 'Copy', 'Delete 3 items…', 'Copy paths'])
    )
    await item('Stage 2 files')!.action!()
    await flushPromises()
    expect(called('stage')[0]?.args.paths).toEqual(['a.txt', 'c.txt'])
    // Stop tracking leaves out the file git does not track yet.
    await row(w, 'b.txt').trigger('contextmenu')
    await item('Stop tracking')!.action!()
    await flushPromises()
    expect(called('untrack_paths')[0]?.args.paths).toEqual(['a.txt', 'b.txt'])
    // Discard leaves the new file alone.
    await row(w, 'b.txt').trigger('contextmenu')
    await item('Discard changes…')!.action!()
    await flushPromises()
    await w.find('.btn-danger').trigger('click')
    await flushPromises()
    expect(called('discard')[0]?.args.paths).toEqual(['a.txt'])

    await row(w, 'd.txt').trigger('contextmenu')
    expect(chosen(w)).toEqual(['d.txt'])
    expect(menu.state.title).toBe('d.txt')
  })

  it('takes a folder in a selection as everything in it for stage', async () => {
    const w = await show()
    await row(w, 'app').trigger('click', { metaKey: true })
    await row(w, 'a.txt').trigger('click', { metaKey: true })
    await row(w, 'a.txt').trigger('contextmenu')
    await item('Stage 2 files')!.action!()
    await flushPromises()
    expect(called('stage')[0]?.args.paths).toEqual(['a.txt', 'app/one.php'])
  })

  it('lets go of the selection on a click in the empty space', async () => {
    const w = await show()
    await row(w, 'a.txt').trigger('click')
    await w.find('.list').trigger('click')
    expect(chosen(w)).toEqual([])
  })

  it('opens the menu from the keyboard with ⇧F10', async () => {
    const w = await show()
    await row(w, 'a.txt').trigger('click')
    await key(w, 'F10', { shiftKey: true })
    expect(menu.state.open).toBe(true)
    expect(menu.state.title).toBe('a.txt')
  })
})

describe('the toolbar', () => {
  it('makes a new file in the selected folder, or the folder of the selected file', async () => {
    const w = await show()
    await row(w, 'app').trigger('click')
    await flushPromises()
    await row(w, 'app/one.php').trigger('click')
    await w.find('button[aria-label="New file"]').trigger('click')
    await flushPromises()
    const box = w.find('input.edit')
    expect(box.exists()).toBe(true)
    await box.setValue('three.php')
    await box.trigger('keydown', { key: 'Enter' })
    await flushPromises()
    expect(called('create_path')[0]?.args).toMatchObject({ path: 'app/three.php', dir: false })

    await w.find('.list').trigger('click')
    await w.find('button[aria-label="New folder"]').trigger('click')
    await flushPromises()
    await w.find('input.edit').setValue('lib')
    await w.find('input.edit').trigger('keydown', { key: 'Enter' })
    await flushPromises()
    expect(called('create_path')[1]?.args).toMatchObject({ path: 'lib', dir: true })
  })

  it('collapses every folder, keeping the selection on the top one it was in', async () => {
    const w = await show()
    revealInFiles('app/Http/Kernel.php')
    await flushPromises()
    expect(chosen(w)).toEqual(['app/Http/Kernel.php'])
    await w.find('button[aria-label="Collapse all"]').trigger('click')
    await flushPromises()
    expect(treeSession().open).toEqual({})
    expect(chosen(w)).toEqual(['app'])
  })

  it('shows the eye pressed while ignored files are listed', async () => {
    const w = await show()
    const eye = w.find('button[aria-label="Show ignored files"]')
    expect(eye.attributes('aria-pressed')).toBe('true')
    expect(eye.attributes('title')).toContain('shown')
    await eye.trigger('click')
    expect(treeView.showIgnored).toBe(false)
    expect(eye.attributes('aria-pressed')).toBe('false')
    expect(eye.attributes('title')).toContain('hidden')
  })

  it('puts Git items in a submenu on a folder too', async () => {
    const w = await show()
    await row(w, 'app').trigger('contextmenu')
    expect(labels()).toContain('Git')
    expect(labels()).not.toContain('Folder history')
    expect(item('Git')!.children!.map((one) => one.label)).toContain('Folder history')
  })
})

describe('how the tree is drawn', () => {
  it('draws a guide per level, the one of the selected row’s folder stronger', async () => {
    const w = await show()
    revealInFiles('app/Http/Kernel.php')
    await flushPromises()
    expect(row(w, 'app').findAll('.guide')).toHaveLength(0)
    expect(row(w, 'app/Http').findAll('.guide')).toHaveLength(1)
    const kernel = row(w, 'app/Http/Kernel.php').findAll('.guide')
    expect(kernel).toHaveLength(2)
    expect(kernel.map((one) => one.classes().includes('active'))).toEqual([false, true])
    // A child's chevron sits under its folder's icon: each level is one step.
    const pad = (path: string) => parseFloat((row(w, path).element as HTMLElement).style.paddingLeft)
    expect(pad('app/Http') - pad('app')).toBe(pad('app/Http/Kernel.php') - pad('app/Http'))
    expect(row(w, 'app/one.php').findAll('.guide.active')).toHaveLength(0)
  })

  it('gives the open file one style: selected when clicked, a quiet mark when not', async () => {
    const w = await show()
    await row(w, 'a.txt').trigger('click')
    expect(row(w, 'a.txt').classes()).toEqual(expect.arrayContaining(['on', 'selected']))
    await row(w, 'b.txt').trigger('click', { metaKey: true })
    await row(w, 'a.txt').trigger('click', { metaKey: true })
    expect(row(w, 'a.txt').classes()).toContain('on')
    expect(row(w, 'a.txt').classes()).not.toContain('selected')
  })

  it('shows the full path on a name that is cut off, and nothing on one that is not', async () => {
    const w = await show()
    const name = row(w, 'a.txt').find('.name').element as HTMLElement
    Object.defineProperty(name, 'scrollWidth', { configurable: true, value: 200 })
    Object.defineProperty(name, 'clientWidth', { configurable: true, value: 80 })
    await row(w, 'a.txt').trigger('mouseenter')
    expect(row(w, 'a.txt').attributes('title')).toBe('a.txt')
    await row(w, 'b.txt').trigger('mouseenter')
    expect(row(w, 'b.txt').attributes('title') ?? '').toBe('')
  })

  it('opens a fast folder without a Reading… row, and says so on a slow one', async () => {
    DISK[''] = [...DISK['']!, entry('slow', true)]
    try {
      const w = await show()
      await row(w, 'docs').trigger('click')
      await flushPromises()
      expect(w.text()).not.toContain('Reading')
      expect(listed(w)).toContain('docs/guide.md')

      await row(w, 'slow').trigger('click')
      await flushPromises()
      expect(row(w, 'slow').attributes('aria-expanded')).toBe('true')
      expect(w.text()).not.toContain('Reading')
      await new Promise((done) => setTimeout(done, 200))
      await flushPromises()
      expect(w.text()).toContain('Reading')
      held.get('slow')!()
      await flushPromises()
      expect(w.text()).not.toContain('Reading')
      expect(listed(w)).toContain('slow/late.txt')
    } finally {
      DISK[''] = DISK['']!.filter((one) => one.path !== 'slow')
    }
  })

  it('pins the folders of the top row while scrolling, and scrolls to one clicked', async () => {
    const w = await show()
    revealInFiles('app/Http/Kernel.php')
    await flushPromises()
    const list = w.find('.list').element as HTMLElement
    // Rows: app, app/Http, its three files, app/one.php, app/two.php …;
    // Kernel.php at the top, Middleware.php under it.
    list.scrollTop = 2 * 26
    list.dispatchEvent(new Event('scroll'))
    await flushPromises()
    expect(w.findAll('.sticky .row').map((one) => one.attributes('data-stuck'))).toEqual(['app', 'app/Http'])
    // Further down, inside app only, app/Http is let go.
    list.scrollTop = 5 * 26
    list.dispatchEvent(new Event('scroll'))
    await flushPromises()
    expect(w.findAll('.sticky .row').map((one) => one.attributes('data-stuck'))).toEqual(['app'])

    await w.find('.sticky .row').trigger('click')
    await flushPromises()
    expect(list.scrollTop).toBe(0)
    expect(chosen(w)).toEqual(['app'])
  })
})

describe('the rows the tree is drawn from', () => {
  const r = (path: string, depth: number, dir = false): TreeRow => ({
    key: path,
    path,
    name: path.split('/').pop()!,
    depth,
    dir,
    ignored: false,
    link: false,
    open: dir,
    gone: false
  })

  it('builds the filter’s tree: folders first, open, hits split by part of the path', () => {
    const rows = filterRows([
      { path: 'src/b.ts', score: 1, indices: [0, 4] },
      { path: 'README.md', score: 1, indices: [0] },
      { path: 'src/lib/a.ts', score: 1, indices: [8] }
    ])
    expect(rows.map((one) => [one.path, one.depth, one.open])).toEqual([
      ['src', 0, true],
      ['src/lib', 1, true],
      ['src/lib/a.ts', 2, false],
      ['src/b.ts', 1, false],
      ['README.md', 0, false]
    ])
    expect(rows[0]!.hits).toEqual([0])
    expect(rows[3]!.hits).toEqual([0])
    expect(rows[2]!.hits).toEqual([0])
    expect(filterRows([{ path: 'src/b.ts', score: 1, indices: [] }], new Set(['src'])).map((one) => one.path)).toEqual(['src'])
  })

  it('pushes a pinned folder up as the next one comes in under it', () => {
    const rows = [r('a', 0, true), r('a/x', 1), r('a/y', 1), r('b', 0, true), r('b/z', 1)]
    const at = (path: string) => rows.findIndex((one) => one.path === path)
    expect(stickyRows(rows, 0, 26, 5, at)).toEqual([])
    expect(stickyRows(rows, 26, 26, 5, at)).toEqual([{ row: rows[0], at: 0, y: 0 }])
    // Half way into a/y: b is coming up under the pinned a and pushes it.
    expect(stickyRows(rows, 2 * 26 + 13, 26, 5, at)).toEqual([{ row: rows[0], at: 0, y: -13 }])
    expect(stickyRows(rows, 4 * 26, 26, 5, at)).toEqual([{ row: rows[3], at: 3, y: 0 }])
  })
})
