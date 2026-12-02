<script setup lang="ts">
import { computed, h, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch, type FunctionalComponent } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import {
  ChevronRight,
  ChevronsDown,
  ChevronsDownUp,
  ChevronsUp,
  ClipboardPaste,
  Copy,
  CopyPlus,
  Ellipsis,
  Eye,
  EyeOff,
  FileDiff,
  FilePlus,
  Files,
  FileText,
  FileX,
  Folder,
  FolderClock,
  FolderOpen,
  FolderPlus,
  GitBranch,
  History,
  LocateFixed,
  Minus,
  Palette,
  Pencil,
  Plus,
  Scissors,
  Search,
  Trash2,
  Undo2,
  Users
} from 'lucide-vue-next'
import FileIcon from '~/components/FileIcon.vue'
import { copyText, relativeTime, useGit } from '~/composables/useGit'
import { change } from '~/composables/useFileView'
import { diffMode } from '~/composables/useDiffMode'
import { useContextMenu, type MenuItem } from '~/composables/useContextMenu'
import { useDragDrop } from '~/composables/useDragDrop'
import { useToasts } from '~/composables/useToasts'
import { openTab, useTabs } from '~/composables/useTabs'
import {
  ancestors,
  findFiles,
  listingsHere,
  loadDir,
  reloadOpen,
  rootFailed,
  searchFolderOf,
  treeFolder,
  treeSession,
  treeView,
  type DirEntry,
  type FoundFile
} from '~/composables/useFileTree'
import {
  canPaste,
  carriesFiles,
  clip,
  copyEntries,
  createEntry,
  deleteEntries,
  droppedItems,
  duplicateEntry,
  importDropped,
  joinPath,
  moveEntries,
  nameOf,
  parentOf,
  pasteInto,
  renameEntry,
  topmost,
  treeClipboard,
  within
} from '~/composables/useFileOps'
import {
  filterRows,
  isInside,
  statusLetter,
  stickyRows,
  type StatusMark as Mark,
  type Sticky,
  type TreeRow as Row
} from '~/composables/fileTreeRows'
import { ignoreChoices } from '~/composables/ignoreRules'
import { speedMatch, type SpeedMatch } from '~/composables/speedSearch'
import { openSearch } from '~/composables/useSearch'
import { keyLabel, keysFor } from '~/composables/useShortcuts'
import { FOLDER_COLORS, folderColor, setFolderColor } from '~/composables/useFolderColors'

/**
 * The repository as folders and files, in the sidebar beside the branches.
 *
 * Read one folder at a time, when it is opened, so a repository of any size
 * shows at once. Coloured from the status the right panel already has rather
 * than by walking anything: a changed file's name in its status colour (green
 * new, blue modified, red deleted), and every folder above it in the colour
 * its changes share, so the places with work in them can be found with
 * everything folded.
 */

const git = useGit()
const store = git.store
const tabs = useTabs()
const menu = useContextMenu()
const drag = useDragDrop()

const session = computed(() => treeSession())
const here = computed(() => listingsHere())

const marks = computed(() => {
  const out = new Map<string, Mark>()
  const status = store.status
  if (!status) return out
  const put = (path: string, kind: string, side: 'staged' | 'unstaged') => {
    const mark: Mark = out.get(path) ?? { kind: change(kind), staged: false, unstaged: false }
    mark[side] = true
    if (side === 'unstaged') {
      mark.unstagedKind = change(kind)
      if (kind === 'untracked') mark.untracked = true
    }
    out.set(path, mark)
  }
  for (const entry of status.staged) put(entry.path, entry.kind, 'staged')
  for (const entry of status.unstaged) put(entry.path, entry.kind, 'unstaged')
  for (const path of status.conflicted) {
    out.set(path, { kind: 'clash', staged: false, unstaged: true })
  }
  return out
})

/** Each folder with a change somewhere below it, and the colour its dot takes. */
const folders = computed(() => {
  const out = new Map<string, string>()
  for (const [path, mark] of marks.value) {
    for (const dir of ancestors(path)) {
      const was = out.get(dir)
      if (!was || was === mark.kind) out.set(dir, mark.kind)
      else if (mark.kind === 'clash' || was === 'clash') out.set(dir, 'clash')
      else out.set(dir, 'modified')
    }
  }
  return out
})

/** How many changed files are somewhere under each folder. */
const counts = computed(() => {
  const out = new Map<string, number>()
  for (const path of marks.value.keys()) {
    for (const dir of ancestors(path)) out.set(dir, (out.get(dir) ?? 0) + 1)
  }
  return out
})

type Child = DirEntry & { gone?: boolean }

/**
 * The deleted files the status still lists, by the folder each would be in,
 * and the folders above them that may be gone too. Worked out once per status
 * rather than once per open folder.
 */
const deletedIn = computed(() => {
  const out = new Map<string, Child[]>()
  const seen = new Set<string>()
  for (const [path, mark] of marks.value) {
    if (mark.kind !== 'deleted') continue
    const parts = path.split('/')
    for (let at = 0; at < parts.length; at++) {
      const dir = parts.slice(0, at).join('/')
      const entry = parts.slice(0, at + 1).join('/')
      if (seen.has(entry)) continue
      seen.add(entry)
      const list = out.get(dir) ?? []
      list.push({ name: parts[at]!, path: entry, dir: at < parts.length - 1, ignored: false, link: false, gone: true })
      out.set(dir, list)
    }
  }
  return out
})

/** A folder's entries, with the deleted files the status still lists added back. */
function children(dir: string): Child[] {
  const listed: Child[] = here.value[dir] ?? []
  const deleted = deletedIn.value.get(dir)
  if (!deleted) return listed
  const names = new Set(listed.map((one) => one.name))
  const extra = deleted.filter((one) => !names.has(one.name))
  if (!extra.length) return listed
  return [...listed, ...extra].sort(
    (a, b) => Number(b.dir) - Number(a.dir) || a.name.toLowerCase().localeCompare(b.name.toLowerCase())
  )
}

// --- reading folders
//
// A folder that is opened shows nothing under it until its listing is in, and
// only says "Reading…" when that takes longer than a blink, so opening a
// folder on a local disk never flashes a placeholder.

/** How long a folder may take to read before it says so. */
const SLOW_MS = 150
/** Folders that have been reading for longer than that. */
const slow = reactive(new Set<string>())

async function read(dir: string) {
  const timer = setTimeout(() => slow.add(dir), SLOW_MS)
  try {
    await loadDir(dir)
  } finally {
    clearTimeout(timer)
    slow.delete(dir)
  }
}

const treeRows = computed<Row[]>(() => {
  const out: Row[] = []
  const open = session.value.open
  const visit = (dir: string, depth: number, gone: boolean) => {
    if (!gone && !(dir in here.value)) {
      if (slow.has(dir)) {
        out.push({ key: `${dir}/…`, path: dir, name: 'Reading…', depth, dir: false, ignored: false, link: false, open: false, gone: false, loading: true })
      }
      return
    }
    for (const entry of children(dir)) {
      if (entry.ignored && !treeView.showIgnored) continue
      const isOpen = entry.dir && !!open[entry.path]
      out.push({
        key: entry.path,
        path: entry.path,
        name: entry.name,
        depth,
        dir: entry.dir,
        ignored: entry.ignored,
        link: entry.link,
        open: isOpen,
        gone: !!entry.gone
      })
      if (isOpen) visit(entry.path, depth + 1, !!entry.gone)
    }
  }
  visit('', 0, false)
  return out
})

// --- the filter
//
// The box over the tree narrows the tree itself: the files the finder matches,
// each in its folders, those folders open, the matched letters picked out.
// The ⌘⇧N window is the flat list; this keeps the shape of the project.

/** How many files the filter asks for. More than fit on screen, few enough
    that a one-letter query on a huge project stays quick to draw. */
const FILTER_LIMIT = 300

const found = ref<FoundFile[]>([])
/** The query `found` answers, so "No files match" waits for an answer. */
const answered = ref('')
/** Folders shut by hand while filtering; every other folder is open. */
const filterShut = ref<Set<string>>(new Set())
let filterTimer: ReturnType<typeof setTimeout> | undefined
/** Set once a match was walked to or opened, so clearing the filter shows
    where that file is in the tree. A filter typed and dropped again leaves
    the tree as it was. */
let filterActed = false
/** Set while a reveal clears the filter, which does its own scrolling. */
let revealing = false

const filtering = computed(() => !!session.value.filter.trim())
const foundRows = computed(() => filterRows(found.value, filterShut.value))

const DRAFT = '\u0000draft'

/** A name being typed: a new file or folder in `parent`, or a rename of `path`. */
interface Editing {
  kind: 'file' | 'dir' | 'rename'
  parent: string
  path: string
  name: string
  dir: boolean
}

const editing = ref<Editing | null>(null)

/** The rows on screen, with the one a new name is being typed in. */
const rows = computed<Row[]>(() => {
  const base = filtering.value ? foundRows.value : treeRows.value
  const edit = editing.value
  if (!edit || edit.kind === 'rename' || filtering.value) return base
  const at = edit.parent ? base.findIndex((row) => row.dir && row.path === edit.parent) : -1
  if (edit.parent && at < 0) return base
  const draft: Row = {
    key: DRAFT,
    path: edit.parent,
    name: '',
    depth: at < 0 ? 0 : base[at]!.depth + 1,
    dir: edit.kind === 'dir',
    ignored: false,
    link: false,
    open: false,
    gone: false,
    draft: true
  }
  return [...base.slice(0, at + 1), draft, ...base.slice(at + 1)]
})

/** Where each row is, by key: lookups by key are needed on every keystroke
    and every scrolled pixel, and a search through fifty thousand rows is not. */
const indexOfKey = computed(() => {
  const out = new Map<string, number>()
  rows.value.forEach((row, at) => out.set(row.key, at))
  return out
})

function indexOf(key: string | null) {
  return key === null ? -1 : (indexOfKey.value.get(key) ?? -1)
}

async function runFilter() {
  const query = session.value.filter.trim()
  if (!query) {
    found.value = []
    answered.value = ''
    return
  }
  const answer = await findFiles(query, FILTER_LIMIT)
  // Overtaken by a newer search, or by an empty box.
  if (answer === null || session.value.filter.trim() !== query) return
  found.value = answer
  answered.value = query
  filterShut.value = new Set()
  await nextTick()
  if (list.value) list.value.scrollTop = 0
  top.value = 0
  // The best match is the first file in the tree, ready for ↵.
  const first = rows.value.findIndex((row) => !row.dir)
  if (first >= 0) select(first, 'only', false)
}

watch(
  () => session.value.filter,
  (now, was) => {
    clearTimeout(filterTimer)
    const on = !!now.trim()
    const wasOn = !!(was ?? '').trim()
    if (on) {
      if (!wasOn) filterActed = false
      filterTimer = setTimeout(() => void runFilter(), 80)
      return
    }
    const lead = selected.value
    const wasMatch = !!lead && found.value.some((one) => one.path === lead)
    found.value = []
    answered.value = ''
    if (wasOn) void filterEnded(wasMatch && filterActed ? lead : null)
  }
)

/** Back to the whole tree: at the file that was picked, else where it was. */
async function filterEnded(picked: string | null) {
  filterActed = false
  if (revealing) return
  if (picked) {
    await reveal(picked)
    return
  }
  await nextTick()
  if (list.value) {
    list.value.scrollTop = session.value.scroll
    top.value = list.value.scrollTop
  }
}

/** A name with the characters the filter or the speed search matched picked out. */
function pieces(row: Row, at = -1) {
  const speed = speedHits.value.get(at)?.indices
  const hits = speed ?? row.hits
  if (!hits?.length) return [{ text: row.name, hit: false }]
  const hit = new Set(hits)
  const out: { text: string; hit: boolean }[] = []
  for (const [at, char] of [...row.name].entries()) {
    const on = hit.has(at)
    const last = out[out.length - 1]
    if (last && last.hit === on) last.text += char
    else out.push({ text: char, hit: on })
  }
  return out
}

/** ↑ and ↓ in the filter box: from matched file to matched file. */
function stepFound(by: 1 | -1) {
  const files: number[] = []
  rows.value.forEach((row, at) => {
    if (!row.dir && !row.loading && !row.draft) files.push(at)
  })
  if (!files.length) return
  const from = selectedAt.value
  const next =
    by > 0
      ? (files.find((at) => at > from) ?? files[0]!)
      : ([...files].reverse().find((at) => at < from) ?? files[files.length - 1]!)
  filterActed = true
  select(next)
}

function onFilterKey(event: KeyboardEvent) {
  if (event.key === 'Escape') {
    event.preventDefault()
    if (session.value.filter) session.value.filter = ''
    else list.value?.focus({ preventScroll: true })
    return
  }
  if (!filtering.value) {
    // ↓ from an empty box goes down into the tree.
    if (event.key === 'ArrowDown') {
      event.preventDefault()
      list.value?.focus({ preventScroll: true })
    }
    return
  }
  if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
    event.preventDefault()
    stepFound(event.key === 'ArrowDown' ? 1 : -1)
  } else if (event.key === 'Enter') {
    event.preventDefault()
    const row = rows.value[selectedAt.value]
    if (row && !row.dir) open(row, false)
  }
}

// --- the list, drawn a screenful at a time

const ROW = 26
/** The indent: the first level's inset, and one more step per level. A step
    is the chevron's width and the gap after it plus half the icon, less half
    the chevron, so a child's chevron sits under the middle of its folder's
    icon and each guide line runs down from a folder's chevron. */
const BASE = 8
const CHEV = 12
const STEP = 17
/** The most folders pinned over the top of the list while it scrolls. */
const STICKY_MAX = 5

const list = ref<HTMLElement | null>(null)
const space = ref<HTMLElement | null>(null)
const top = ref(0)
const height = ref(0)
let sizer: ResizeObserver | null = null

function indent(depth: number) {
  return BASE + depth * STEP
}

/** Where the guide line of a level runs: under that level's chevron. */
function guideX(level: number) {
  return BASE + level * STEP + CHEV / 2 - 0.5
}

const visible = computed(() => {
  // Before the box has a size (and in tests, where it never does) a
  // screenful is assumed rather than nothing drawn.
  const view = height.value || 800
  const first = Math.max(0, Math.floor(top.value / ROW) - 10)
  const last = Math.min(rows.value.length, Math.ceil((top.value + view) / ROW) + 10)
  return rows.value.slice(first, last).map((row, offset) => {
    const mark = row.dir || row.draft || row.loading ? null : (marks.value.get(row.path) ?? null)
    return { row, at: first + offset, mark, status: mark ? statusLetter(mark) : null }
  })
})

/** The folders pinned over the top of the list, as the scroll stands. */
const sticky = computed<Sticky[]>(() =>
  top.value > 0 ? stickyRows(rows.value, top.value, ROW, STICKY_MAX, (path) => indexOf(path)) : []
)

function onScroll() {
  const box = list.value
  if (!box) return
  top.value = box.scrollTop
  if (!filtering.value) session.value.scroll = box.scrollTop
}

/** How much of the top of the list a row's folders would cover, pinned. */
function covered(index: number) {
  const row = rows.value[index]
  return row ? Math.min(row.depth, STICKY_MAX) * ROW : 0
}

/** Brings a row into view, in the middle when it was off screen. */
function scrollTo(index: number) {
  const box = list.value
  if (!box || index < 0) return
  const y = index * ROW
  const view = box.clientHeight || height.value
  if (y - covered(index) < box.scrollTop || y + ROW > box.scrollTop + view) {
    box.scrollTop = Math.max(0, y - view / 2)
    top.value = box.scrollTop
  }
}

/** Keeps a row on screen with as little scrolling as it takes, clear of the
    folders pinned over the top. */
function keepInView(index: number) {
  const box = list.value
  if (!box || index < 0) return
  const y = index * ROW
  const view = box.clientHeight || height.value
  const cover = covered(index)
  if (y - cover < box.scrollTop) box.scrollTop = Math.max(0, y - cover)
  else if (view && y + ROW > box.scrollTop + view) box.scrollTop = y + ROW - view
  top.value = box.scrollTop
}

/** A pinned folder, clicked: the list scrolls to it, just under its own
    pinned folders, and it is selected. */
function onStickyClick(one: Sticky) {
  const box = list.value
  endQuery()
  if (box) {
    box.scrollTop = Math.max(0, (one.at - Math.min(one.row.depth, STICKY_MAX)) * ROW)
    top.value = box.scrollTop
  }
  select(one.at, 'only', false)
  list.value?.focus({ preventScroll: true })
}

// --- selection
//
// One row or many, as in an IDE: a click selects, ⌘ (Ctrl elsewhere) adds or
// takes away, ⇧ selects a range from the anchor, ⇧↑ ⇧↓ grow it, ⌘A takes
// everything on screen. The lead is the row the keyboard is on. Selection is
// by key, so it survives folding above it; what acts on it is only the rows
// that are still drawn.

/** The row the keyboard is on. */
const selected = ref<string | null>(null)
/** Every row selected, the lead among them. */
const picked = ref<Set<string>>(new Set())
/** Where a ⇧ range starts. */
let anchor: string | null = null
const focused = ref(false)

const selectedAt = computed(() => indexOf(selected.value))

function selectable(row: Row | undefined) {
  return !!row && !row.loading && !row.draft
}

/**
 * Selects a row: `only` it, `toggle` it in or out of the selection, or
 * `extend` the selection from the anchor to it.
 */
function select(index: number, how: 'only' | 'toggle' | 'extend' = 'only', scroll = true) {
  const row = rows.value[index]
  if (!row) return
  if (how === 'toggle') {
    const next = new Set(picked.value)
    if (next.has(row.key)) next.delete(row.key)
    else next.add(row.key)
    picked.value = next
    anchor = row.key
  } else if (how === 'extend') {
    const from = indexOf(anchor)
    const start = from < 0 ? index : from
    const keys = rows.value
      .slice(Math.min(start, index), Math.max(start, index) + 1)
      .filter(selectable)
      .map((one) => one.key)
    picked.value = new Set(keys)
    if (from < 0) anchor = row.key
  } else {
    picked.value = new Set([row.key])
    anchor = row.key
  }
  selected.value = row.key
  if (scroll) keepInView(index)
}

function selectAll() {
  picked.value = new Set(rows.value.filter(selectable).map((row) => row.key))
  if (selectedAt.value < 0 && rows.value.length) selected.value = rows.value[0]!.key
}

function clearSelection() {
  picked.value = new Set()
  selected.value = null
  anchor = null
}

/** The selected rows still drawn, top to bottom. */
const selection = computed<Row[]>(() =>
  [...picked.value]
    .map((key) => indexOf(key))
    .filter((at) => at >= 0)
    .sort((a, b) => a - b)
    .map((at) => rows.value[at]!)
    .filter(selectable)
)

/** What a key acts on: the selection, or the lead when nothing is selected
    (it was just ⌘-clicked out). Rows of deleted files are left out; there is
    nothing on disk to move. */
function acted(): Row[] {
  const lead = rows.value[selectedAt.value]
  const many = selection.value.length ? selection.value : lead ? [lead] : []
  return many.filter((row) => selectable(row) && !row.gone)
}

/** The guide line drawn stronger: the one of the folder the lead is in, or
    of the lead itself when it is an open folder. */
const guideOn = computed(() => {
  const row = rows.value[selectedAt.value]
  if (!row || row.loading) return null
  const dir = row.draft ? row.path : row.dir && row.open ? row.path : parentOf(row.path)
  if (!dir) return null
  return { dir, level: dir.split('/').length - 1 }
})

function guideActive(row: Row, level: number) {
  const on = guideOn.value
  return !!on && on.level === level && isInside(row, on.dir)
}

// --- the keyboard
//
// The tree takes the focus like a list in an IDE: the arrows walk and fold,
// ↵ opens or folds, Space opens a preview tab, Home and End go to the ends,
// ⇧ with any of them grows the selection. Typing a name with the tree focused
// is a speed search over the rows on screen: the letters are marked where they
// match and the selection goes to the best match, without asking the backend
// anything. The filter box over the tree is something else: it asks the
// backend and narrows the tree to what matched.

/** Where the keyboard starts: where it was, else the open file, else the top. */
function startAt() {
  if (selectedAt.value >= 0) return selectedAt.value
  const open = rows.value.findIndex((row) => row.path === current.value && !row.dir)
  return open >= 0 ? open : 0
}

const query = ref('')
/** The last character typed matched nothing: the overlay says so in red. */
const missed = ref(false)
let idleTimer: ReturnType<typeof setTimeout> | undefined

/** Every row the speed search matches, by index. */
const speedHits = computed(() => {
  const out = new Map<number, SpeedMatch>()
  if (!query.value) return out
  rows.value.forEach((row, at) => {
    if (row.loading) return
    const match = speedMatch(row.name, query.value)
    if (match) out.set(at, match)
  })
  return out
})

function endQuery() {
  clearTimeout(idleTimer)
  query.value = ''
  missed.value = false
}

function touchQuery() {
  clearTimeout(idleTimer)
  idleTimer = setTimeout(endQuery, 5000)
}

/** The query changed: to the best match at or after the selection, wrapping. */
function jumpToMatch(next: string) {
  const from = Math.max(0, startAt())
  let best: { at: number; tier: number; distance: number } | null = null
  const count = rows.value.length
  rows.value.forEach((row, at) => {
    if (row.loading) return
    const match = speedMatch(row.name, next)
    if (!match) return
    const distance = (at - from + count) % count
    if (!best || match.tier > best.tier || (match.tier === best.tier && distance < best.distance)) {
      best = { at, tier: match.tier, distance }
    }
  })
  const found = best as { at: number } | null
  if (!found) {
    // Nothing has it: the letter stays, in red, and the selection stays put.
    query.value = next
    missed.value = true
    touchQuery()
    return
  }
  query.value = next
  missed.value = false
  select(found.at)
  touchQuery()
}

/** ↑ and ↓ during a speed search: the matches only, round and round. */
function stepMatch(by: 1 | -1) {
  const hits = [...speedHits.value.keys()]
  if (!hits.length) return
  const from = selectedAt.value
  const ahead = by > 0 ? hits.find((at) => at > from) ?? hits[0]! : [...hits].reverse().find((at) => at < from) ?? hits[hits.length - 1]!
  select(ahead)
  touchQuery()
}

/** The folder something lands in when this row is the target: itself for a
    folder, the one it is in for a file. */
function folderFor(row: Row | null | undefined): string {
  if (!row) return ''
  if (row.draft) return row.path
  return row.dir && !row.gone ? row.path : parentOf(row.path)
}

/** What the keys that change files do, on the selection. True if one did. */
function editKey(event: KeyboardEvent): boolean {
  if (query.value || event.altKey) return false
  const mod = event.metaKey || event.ctrlKey
  const row = rows.value[selectedAt.value]
  const usable = !!row && !row.loading && !row.draft && !row.gone
  if (event.key === 'F2' && !mod) {
    if (usable) void startRename(row!)
    return true
  }
  if (event.key === 'Delete' || (mod && event.key === 'Backspace')) {
    const targets = acted()
    if (targets.length) askDelete(targets)
    return true
  }
  if (!mod || event.shiftKey) return false
  switch (event.key.toLowerCase()) {
    case 'a':
      selectAll()
      return true
    case 'c':
    case 'x': {
      const paths = acted().map((one) => one.path)
      if (paths.length) clip(event.key.toLowerCase() === 'x' ? 'cut' : 'copy', paths)
      return true
    }
    case 'v':
      void pasteInto(folderFor(row))
      return true
  }
  return false
}

/** Opens a row's menu from the keyboard, under the row. */
function menuFromKeys(at: number) {
  const row = rows.value[at]
  const el = list.value?.querySelector<HTMLElement>(`#tree-row-${at}`)
  if (!row || !el) return
  const box = el.getBoundingClientRect()
  const indentPx = indent(row.depth) + CHEV
  onMenu(new MouseEvent('contextmenu', { clientX: box.left + indentPx, clientY: box.bottom }), row)
}

function onTreeKey(event: KeyboardEvent) {
  // Keys in the filter box, or anything else that takes text, are its own.
  if (event.target !== list.value) return
  if (editKey(event)) {
    event.preventDefault()
    event.stopPropagation()
    return
  }
  if (event.metaKey || event.ctrlKey || event.altKey) return
  const count = rows.value.length
  if (!count) return
  const at = startAt()
  const row = rows.value[at]
  const how = event.shiftKey ? 'extend' : 'only'
  let handled = true
  if (filtering.value) filterActed = true
  switch (event.key) {
    case 'ArrowDown':
      if (query.value) stepMatch(1)
      else select(selectedAt.value < 0 ? at : Math.min(count - 1, at + 1), how)
      break
    case 'ArrowUp':
      if (query.value) stepMatch(-1)
      else select(selectedAt.value < 0 ? at : Math.max(0, at - 1), how)
      break
    case 'ArrowRight':
      endQuery()
      if (row?.dir && !row.open) void toggle(row)
      else if (row?.dir) select(at + 1 < count && rows.value[at + 1]!.depth > row.depth ? at + 1 : at)
      else select(at)
      break
    case 'ArrowLeft': {
      endQuery()
      if (row?.dir && row.open) {
        void toggle(row)
        select(at)
        break
      }
      // A file, or a shut folder: up to the folder it is in.
      const parent = row ? (row.draft ? row.path : parentOf(row.path)) : ''
      const up = parent ? indexOf(parent) : -1
      select(up >= 0 ? up : at)
      break
    }
    case 'Home':
      endQuery()
      select(0, how)
      break
    case 'End':
      endQuery()
      select(count - 1, how)
      break
    case 'PageDown':
    case 'PageUp': {
      endQuery()
      const page = Math.max(1, Math.floor((list.value?.clientHeight || height.value || 800) / ROW) - 1)
      select(Math.min(count - 1, Math.max(0, at + (event.key === 'PageDown' ? page : -page))), how)
      break
    }
    case 'Enter':
      endQuery()
      if (row) {
        select(at)
        if (row.dir) void toggle(row)
        else open(row, false)
      }
      break
    case 'ContextMenu':
      endQuery()
      menuFromKeys(at)
      break
    case 'F10':
      if (!event.shiftKey) {
        handled = false
        break
      }
      endQuery()
      menuFromKeys(at)
      break
    case 'Escape':
      // The first Esc ends the speed search, then a selection of many goes
      // back to the one row, then the filter goes; the next is the window's.
      if (query.value) endQuery()
      else if (picked.value.size > 1) select(at)
      else if (filtering.value) session.value.filter = ''
      else handled = false
      break
    case 'Backspace':
      if (!query.value) {
        handled = false
        break
      }
      if (query.value.length > 1) jumpToMatch(query.value.slice(0, -1))
      else endQuery()
      break
    case '*':
      // Opens everything in the folder, as in the IDEs; inside a speed search
      // it is only another character.
      if (query.value) {
        jumpToMatch(query.value + '*')
        break
      }
      if (row) select(at)
      if (row?.dir && !row.loading) void expandAll(row)
      break
    case ' ':
      if (query.value) {
        jumpToMatch(query.value + ' ')
        break
      }
      if (row) {
        select(at)
        if (row.dir) void toggle(row)
        else open(row, true)
      }
      break
    default:
      if (event.key.length === 1) jumpToMatch(query.value + event.key)
      else handled = false
  }
  if (handled) {
    event.preventDefault()
    // Nothing else hears it: not the viewer's ↑ ↓ and Esc, not a shortcut.
    event.stopPropagation()
  }
}

function onTreeFocus() {
  focused.value = true
  if (selectedAt.value < 0 && rows.value.length) select(startAt(), 'only', false)
}

function onTreeBlur() {
  focused.value = false
  endQuery()
}

// The folder ⌘⇧F searches inside, while the tree has the focus: the
// selected folder, or for a file in a dependency or one git ignores the
// folder it is in, which a search of the whole project would leave out.
watch(
  () => {
    const row = focused.value ? rows.value[selectedAt.value] : undefined
    if (!row || row.loading || row.draft) return null
    return searchFolderOf(row.path, row.dir, row.ignored)
  },
  (dir) => {
    treeFolder.dir = dir
  },
  { immediate: true }
)

onBeforeUnmount(() => {
  treeFolder.dir = null
})

// --- opening things

/** The file on screen, when it is one from the work tree. */
const current = computed(() => {
  const tab = tabs.activeTab()
  return tab && !tab.commit ? tab.path : null
})

/**
 * Opens or shuts a folder. Shutting one shuts everything open inside it, so
 * opening it again shows it folded. Opening one that holds a single path of
 * folders down to a single file opens the whole path, as `Setup/Patch/Data`
 * with one file at the bottom would otherwise take three clicks to reach.
 *
 * While filtering, folders open and shut in the filter's tree only.
 */
async function toggle(row: Row) {
  if (filtering.value && !row.draft) {
    const next = new Set(filterShut.value)
    if (next.has(row.path)) next.delete(row.path)
    else next.add(row.path)
    filterShut.value = next
    return
  }
  const open = session.value.open
  if (open[row.path]) {
    shut(row.path)
    return
  }
  open[row.path] = true
  if (row.gone) return
  if (!(row.path in here.value)) await read(row.path)
  await followChain(row.path)
}

/** Shuts a folder and every folder open inside it. */
function shut(path: string) {
  const open = session.value.open
  delete open[path]
  const inside = `${path}/`
  for (const dir of Object.keys(open)) {
    if (dir.startsWith(inside)) delete open[dir]
  }
}

/** How deep a single path of folders is followed before giving up. */
const CHAIN_LIMIT = 32

/**
 * Opens the folders below a just-opened one when each holds exactly one thing
 * and the last of them holds exactly one file. Anything else (two entries
 * anywhere on the way, an empty folder, a link) leaves it as it was.
 */
async function followChain(top: string) {
  const open = session.value.open
  const chain: string[] = []
  let dir = top
  for (let step = 0; ; step++) {
    if (step >= CHAIN_LIMIT) return
    if (!(dir in here.value)) await read(dir)
    const inside = children(dir)
    if (inside.length !== 1) return
    const only = inside[0]!
    if (!only.dir) break
    if (only.link || only.gone) return
    chain.push(only.path)
    dir = only.path
  }
  // Shut again while the folders below were being read: it stays shut.
  if (!open[top]) return
  for (const one of chain) open[one] = true
}

/** The most folders "Open all inside" opens, so a vendor tree cannot stall it. */
const EXPAND_LIMIT = 500

/**
 * Opens a folder and every folder in it, all the way down. Ignored folders
 * inside are left shut unless the folder itself is ignored, and links are
 * never followed, so it cannot run in circles.
 */
async function expandAll(row: Row) {
  if (filtering.value) {
    // The filter's tree is all open already but for what was shut by hand.
    const next = new Set([...filterShut.value].filter((dir) => !within(row.path, dir)))
    filterShut.value = next
    return
  }
  const open = session.value.open
  const keepIgnored = row.ignored
  const gone = new Set<string>(row.gone ? [row.path] : [])
  let budget = EXPAND_LIMIT
  let level = [row.path]
  let cut = false
  while (level.length) {
    for (const dir of level) open[dir] = true
    budget -= level.length
    await Promise.all(
      level.filter((dir) => !gone.has(dir) && !(dir in here.value)).map((dir) => read(dir))
    )
    const next: string[] = []
    for (const dir of level) {
      if (!open[dir]) continue
      for (const one of children(dir)) {
        if (!one.dir || one.link || (one.ignored && !keepIgnored)) continue
        if (one.gone) gone.add(one.path)
        next.push(one.path)
      }
    }
    if (next.length > budget) cut = true
    level = next.slice(0, Math.max(0, budget))
  }
  if (cut) git.note(`Opened the first ${EXPAND_LIMIT} folders in ${row.path}`)
}

/**
 * Opens a file: a preview tab on a single click, a kept one on a double.
 * From the tree it is the file that is wanted, so File mode; a deleted file
 * has no file left and opens on its diff.
 */
function open(row: Row, preview: boolean) {
  if (row.loading || isEditing(row)) return
  if (row.dir) {
    if (!preview) return
    void toggle(row)
    return
  }
  if (filtering.value) filterActed = true
  const mark = marks.value.get(row.path)
  if (row.gone) {
    openTab({ path: row.path, mode: 'diff', side: sideOf(mark) }, { preview })
    return
  }
  openTab({ path: row.path, mode: 'file', side: sideOf(mark) }, { preview })
}

/** The side a file's changes are on: a file with only staged ones reads from
    the index, so its bar and its tally are about what is really there. */
function sideOf(mark: Mark | undefined): 'staged' | 'unstaged' {
  return mark && mark.staged && !mark.unstaged ? 'staged' : 'unstaged'
}

/**
 * A click on a row. ⌘ or Ctrl adds it to the selection or takes it out, ⇧
 * selects the range to it; neither opens anything. The second click of a
 * double click on a folder is not a second toggle: that opened it and shut it
 * again.
 */
function onClick(event: MouseEvent, row: Row) {
  if (isEditing(row)) return
  endQuery()
  const at = indexOf(row.key)
  if (filtering.value) filterActed = true
  // Selected before the focus moves, so taking the focus does not select a
  // row of its own first.
  if (event.shiftKey) select(at, 'extend', false)
  else if (event.metaKey || event.ctrlKey) select(at, 'toggle', false)
  else select(at, 'only', false)
  list.value?.focus({ preventScroll: true })
  if (event.shiftKey || event.metaKey || event.ctrlKey) return
  if (row.dir && event.detail > 1) return
  open(row, true)
}

/** A click on the empty space under the rows lets go of the selection. */
function onListClick(event: MouseEvent) {
  if (event.target === list.value || event.target === space.value) clearSelection()
}

/**
 * Opens every folder down to a path, puts it on screen and selects it. Asked
 * for (Reveal in Files, a file looked for, Select opened file), it clears the
 * filter first so the file can be seen; following the tab on screen leaves a
 * filter alone.
 */
async function reveal(path: string, clearFilter = true) {
  if (filtering.value) {
    if (!clearFilter) return
    revealing = true
    session.value.filter = ''
    await nextTick()
    revealing = false
  }
  const open = session.value.open
  const dirs = ancestors(path)
  for (const dir of dirs) open[dir] = true
  await Promise.all(dirs.filter((dir) => !(dir in here.value)).map((dir) => read(dir)))
  if (filtering.value) return
  await nextTick()
  const at = rows.value.findIndex((row) => row.path === path && !row.draft && !row.loading)
  if (at < 0) return
  select(at, 'only', false)
  scrollTo(at)
}

/** The locate button: the file on screen, found in the tree. */
async function selectOpened() {
  const path = current.value
  if (!path) return
  await reveal(path)
  list.value?.focus({ preventScroll: true })
}

// The tab on screen is followed only with "Always select opened file" on, as
// in PhpStorm; otherwise the tree stays as it was left and only marks the
// open file where it already shows.
watch(current, (path) => {
  if (path && treeView.selectOpened) void reveal(path, false)
})

watch(
  () => treeView.selectOpened,
  (on) => {
    if (on && current.value) void reveal(current.value, false)
  }
)

/** A reveal asked for and not acted on yet, taken. */
function takeReveal(): string | null {
  const now = session.value
  const asked = now.reveal
  if (!asked || now.revealDone === asked.seq) return null
  now.revealDone = asked.seq
  return asked.path
}

watch(
  () => session.value.reveal?.seq,
  () => {
    const path = takeReveal()
    if (path) void reveal(path)
  }
)

// --- naming: new files and folders, renames

/** Whether this row is the one a name is being typed in. */
function isEditing(row: Row) {
  const edit = editing.value
  if (!edit) return false
  if (row.draft) return true
  return edit.kind === 'rename' && row.path === edit.path
}

/** Puts the name box on screen and the caret in it, the name picked out. */
async function focusEdit() {
  await nextTick()
  const at = rows.value.findIndex((row) => isEditing(row))
  if (at >= 0) scrollTo(at)
  await nextTick()
  const box = list.value?.querySelector<HTMLInputElement>('input.edit')
  if (!box) return
  box.focus({ preventScroll: true })
  // A rename picks out the name and leaves the extension, as Finder does.
  const dot = box.value.lastIndexOf('.')
  if (editing.value?.kind === 'rename' && !editing.value.dir && dot > 0) box.setSelectionRange(0, dot)
  else box.select()
}

/** Starts naming a new file or folder inside `parent` (`''` is the root). */
async function startCreate(parent: string, dir: boolean) {
  endQuery()
  if (filtering.value) {
    revealing = true
    session.value.filter = ''
    await nextTick()
    revealing = false
  }
  if (parent) {
    const open = session.value.open
    const dirs = [...ancestors(parent), parent]
    for (const one of dirs) open[one] = true
    await Promise.all(dirs.filter((one) => !(one in here.value)).map((one) => read(one)))
  }
  editing.value = { kind: dir ? 'dir' : 'file', parent, path: '', name: '', dir }
  await focusEdit()
}

/** Where the toolbar's New file and New folder put it: in the selected
    folder, or the folder of the selected file, else the root. */
function createHere(dir: boolean) {
  const row = filtering.value ? undefined : rows.value[selectedAt.value]
  void startCreate(row && !row.loading ? folderFor(row) : '', dir)
}

async function startRename(row: Row) {
  if (row.loading || row.draft || row.gone) return
  endQuery()
  editing.value = {
    kind: 'rename',
    parent: parentOf(row.path),
    path: row.path,
    name: nameOf(row.path),
    dir: row.dir
  }
  await focusEdit()
}

// The row being renamed, or the folder a name is typed in, gone from under
// the box (a checkout, a reload): there is nothing left to name.
watch(rows, (now) => {
  if (editing.value && !settling && !now.some((row) => isEditing(row))) editing.value = null
})

/** Set while a name is being acted on, so the blur that follows Enter does
    not act on it twice. */
let settling = false

async function commitEdit() {
  const edit = editing.value
  if (!edit || settling) return
  const name = edit.name.trim().replace(/^\/+|\/+$/g, '')
  if (!name || (edit.kind === 'rename' && name === nameOf(edit.path))) {
    cancelEdit()
    return
  }
  settling = true
  editing.value = null
  try {
    const done =
      edit.kind === 'rename'
        ? await renameEntry(edit.path, joinPath(edit.parent, name))
        : await createEntry(edit.parent, name, edit.kind === 'dir')
    if (done === null) {
      // Refused (taken, not a name): the box comes back with what was typed.
      editing.value = { ...edit, name }
      await focusEdit()
      return
    }
    await nextTick()
    const at = rows.value.findIndex((row) => row.path === done && !row.draft)
    if (at >= 0) select(at)
    if (edit.kind !== 'file') list.value?.focus({ preventScroll: true })
  } finally {
    settling = false
  }
}

function cancelEdit() {
  editing.value = null
  list.value?.focus({ preventScroll: true })
}

function onEditKey(event: KeyboardEvent) {
  // The tree's own keys (speed search, arrows) are not for the name box.
  event.stopPropagation()
  if (event.key === 'Enter') {
    event.preventDefault()
    void commitEdit()
  } else if (event.key === 'Escape') {
    event.preventDefault()
    cancelEdit()
  }
}

// --- dragging, inside the tree and in from outside

/** The folder a drag would drop into, `''` for the root; null for none. */
const dropAt = ref<string | null>(null)
let springTimer: ReturnType<typeof setTimeout> | undefined

function onDragStart(event: DragEvent, row: Row) {
  if (row.loading || row.draft || row.gone || isEditing(row)) {
    event.preventDefault()
    return
  }
  // A selected row takes the rest of the selection with it; any other row
  // becomes the selection, as in Finder.
  let paths = [row.path]
  if (picked.value.has(row.key)) {
    const many = selection.value.filter((one) => !one.gone).map((one) => one.path)
    if (many.length > 1) paths = topmost(many)
  } else {
    select(indexOf(row.key), 'only', false)
  }
  drag.begin(event, { kind: 'tree', paths })
  // ⌥ while dropping copies rather than moves.
  if (event.dataTransfer) event.dataTransfer.effectAllowed = 'copyMove'
}

function onDragEnd() {
  drag.end()
  dropAt.value = null
  clearTimeout(springTimer)
}

/** Whether what is dragged may land in `dest`. */
function droppable(event: DragEvent, dest: string) {
  const payload = drag.state.payload
  if (payload?.kind === 'tree') {
    if (payload.paths.some((path) => within(path, dest) && path !== dest)) return false
    if (payload.paths.some((path) => path === dest)) return false
    // Moving a file into the folder it is in is nothing; copying it is a duplicate.
    return event.altKey || payload.paths.some((path) => parentOf(path) !== dest)
  }
  return !payload && carriesFiles(event.dataTransfer)
}

function onDragOver(event: DragEvent, row: Row | null) {
  // A row answers for itself, yes or no: a refusal must not fall through to
  // the list underneath, which would take it as a drop on the root.
  if (row) event.stopPropagation()
  const dest = folderFor(row)
  if (row?.loading || editing.value || !droppable(event, dest)) {
    dropAt.value = null
    clearTimeout(springTimer)
    return
  }
  event.preventDefault()
  if (event.dataTransfer) {
    event.dataTransfer.dropEffect = drag.state.payload && !event.altKey ? 'move' : 'copy'
  }
  if (dropAt.value === dest) return
  dropAt.value = dest
  // Held over a shut folder, it opens, so a drop can go deeper.
  clearTimeout(springTimer)
  if (row?.dir && !row.open && !row.gone && !row.draft) {
    springTimer = setTimeout(() => {
      if (dropAt.value === row.path) void toggle(row)
    }, 700)
  }
}

function onDragLeave(event: DragEvent) {
  const box = list.value
  const entering = event.relatedTarget as Node | null
  if (box && entering && box.contains(entering)) return
  dropAt.value = null
  clearTimeout(springTimer)
}

async function onDrop(event: DragEvent, row: Row | null) {
  if (row) event.stopPropagation()
  const dest = folderFor(row)
  dropAt.value = null
  clearTimeout(springTimer)
  if (row?.loading || editing.value || !droppable(event, dest)) {
    drag.end()
    return
  }
  const ours = drag.take(['tree'])
  if (ours) {
    event.preventDefault()
    event.stopPropagation()
    if (event.altKey) await copyEntries(ours.paths, dest)
    else await moveEntries(ours.paths, dest)
    return
  }
  if (!carriesFiles(event.dataTransfer)) return
  event.preventDefault()
  event.stopPropagation()
  // Read now: the list is emptied once this handler returns.
  const items = droppedItems(event.dataTransfer)
  if (items.length) await importDropped(items, dest)
}

function isCut(row: Row) {
  return (
    treeClipboard.mode === 'cut' &&
    treeClipboard.repo === store.repo?.path &&
    treeClipboard.paths.includes(row.path)
  )
}

// --- menus

/** Asked first: what the tree is about to throw away. */
const confirming = ref<{ title: string; text: string; act: string; run: () => unknown } | null>(
  null
)

/** The row whose menu is open. */
const menuRow = ref<string | null>(null)

watch(
  () => menu.state.open,
  (open) => {
    if (!open) menuRow.value = null
  }
)

const TRASH = typeof navigator !== 'undefined' && navigator.userAgent.includes('Windows') ? 'Recycle Bin' : 'Trash'

function plural(count: number, word: string) {
  return `${count} ${word}${count === 1 ? '' : 's'}`
}

async function history(event: MouseEvent, path: string, folder = false) {
  const commits = await git.fileHistory(path, 31, folder)
  if (!commits?.length) {
    git.note(`No commits touch ${path} yet`)
    return
  }
  const items: MenuItem[] = commits.slice(0, 30).map((one) => ({
    label: one.summary || one.short,
    hint: `${one.short} · ${relativeTime(one.time)}`,
    // A file opens on what that commit did to it; a folder's commit is
    // shown in the graph, with every file it touched.
    action: () => (folder ? git.revealCommit(one.oid) : openTab({ path, commit: one.oid, mode: 'diff' }))
  }))
  menu.show(event, items, folder ? `${path}/` : path)
}

function askDelete(targets: Row[]) {
  const paths = targets.map((row) => row.path)
  const one = targets.length === 1 ? targets[0]! : null
  const what = one ? (one.dir ? `${one.path}/ and everything in it` : one.path) : `${paths.length} items`
  confirming.value = {
    title: one ? `Delete ${one.name}?` : `Delete ${paths.length} items?`,
    text: `${what} ${one ? 'goes' : 'go'} to the ${TRASH}. What git tracks shows up as deleted, so discarding brings it back; undo in the history menu brings back the rest too, except what git ignores, which only the ${TRASH} keeps.`,
    act: `Move to ${TRASH}`,
    run: () => deleteEntries(paths)
  }
}

function pasteLabel() {
  const waiting = canPaste() ? treeClipboard.paths : []
  if (!waiting.length) return 'Paste'
  return waiting.length === 1 ? `Paste ${nameOf(waiting[0]!)}` : `Paste ${waiting.length} items`
}

/** New, cut, copy, paste, duplicate, rename, delete: the same for any row. */
function editItems(row: Row): MenuItem[] {
  const here = folderFor(row)
  return [
    { label: 'New file…', icon: FilePlus, action: () => startCreate(here, false) },
    { label: 'New folder…', icon: FolderPlus, action: () => startCreate(here, true) },
    { separator: true, label: '' },
    { label: 'Cut', icon: Scissors, hint: keyLabel('mod+x'), disabled: row.gone, action: () => clip('cut', [row.path]) },
    { label: 'Copy', icon: Files, hint: keyLabel('mod+c'), disabled: row.gone, action: () => clip('copy', [row.path]) },
    {
      label: pasteLabel(),
      icon: ClipboardPaste,
      hint: keyLabel('mod+v'),
      disabled: !canPaste(),
      action: () => pasteInto(here)
    },
    { label: 'Duplicate', icon: CopyPlus, disabled: row.gone, action: () => duplicateEntry(row.path) },
    { label: 'Rename…', icon: Pencil, hint: 'F2', disabled: row.gone, action: () => startRename(row) },
    {
      label: 'Delete…',
      icon: Trash2,
      hint: keyLabel('mod+backspace'),
      danger: true,
      disabled: row.gone,
      action: () => askDelete([row])
    }
  ]
}

async function ignore(pattern: string, local: boolean, row: Row, tracked: boolean) {
  const said = await git.addToGitignore(pattern, local)
  if (said === null) return
  git.note(said)
  if (tracked) {
    useToasts().offer(said, [{ label: 'Stop tracking', run: () => untrack([row.path]) }],
      `Git still tracks ${row.path}, and a rule only keeps out what it does not track yet.`)
  } else useToasts().info(said)
}

async function untrack(paths: string[]) {
  const said = await git.untrackPaths(paths)
  if (said !== null) useToasts().info(said)
}

/** Add to .gitignore, and Stop tracking when git tracks it. */
function ignoreItems(row: Row, tracked: boolean): MenuItem[] {
  const items: MenuItem[] = []
  if (!row.ignored && !row.gone) {
    const choices = ignoreChoices(row.path, row.dir)
    const children: MenuItem[] = choices.map((one) => ({
      label: one.label,
      hint: one.pattern,
      action: () => ignore(one.pattern, false, row, tracked)
    }))
    children.push(
      { separator: true, label: '' },
      {
        label: 'Only on this machine',
        hint: '.git/info/exclude',
        action: () => ignore(choices[0]!.pattern, true, row, tracked)
      }
    )
    items.push({ label: 'Add to .gitignore', icon: EyeOff, children })
  }
  if (tracked && !row.gone) {
    items.push({ label: 'Stop tracking', icon: FileX, hint: 'keep on disk', action: () => untrack([row.path]) })
  }
  return items
}

/** The less used git items, folded into one submenu so the menu stays short. */
function gitMenu(first: MenuItem[], rest: MenuItem[]): MenuItem {
  const children = rest.length ? [...first, { separator: true, label: '' }, ...rest] : first
  return { label: 'Git', icon: GitBranch, children }
}

/** Whether git has never seen a file: the status lists it as untracked. */
function isUntracked(path: string) {
  return (store.status?.unstaged ?? []).some((one) => one.path === path && one.kind === 'untracked')
}

/** Stage, Unstage and Discard for what the status lists under some paths:
    the files themselves, or what is inside the folders among them. */
function changesIn(paths: string[]) {
  const status = store.status
  const conflicted = new Set(status?.conflicted ?? [])
  const inside = (path: string) => !conflicted.has(path) && paths.some((one) => within(one, path))
  const unique = (list: string[]) => [...new Set(list)]
  const unstaged = (status?.unstaged ?? []).filter((one) => inside(one.path))
  return {
    stage: unique(unstaged.map((one) => one.path)),
    unstage: unique((status?.staged ?? []).filter((one) => inside(one.path)).map((one) => one.path)),
    discard: unique(unstaged.filter((one) => change(one.kind) !== 'added').map((one) => one.path))
  }
}

/** Stage, Unstage and Discard as menu items, counted. */
function changeItems(changes: ReturnType<typeof changesIn>, where: string): MenuItem[] {
  const items: MenuItem[] = []
  if (changes.stage.length) {
    items.push({
      label: `Stage ${plural(changes.stage.length, 'file')}`,
      icon: Plus,
      action: () => git.stage(changes.stage)
    })
  }
  if (changes.unstage.length) {
    items.push({
      label: `Unstage ${plural(changes.unstage.length, 'file')}`,
      icon: Minus,
      action: () => git.unstage(changes.unstage)
    })
  }
  if (changes.discard.length) {
    items.push({
      label: 'Discard changes…',
      icon: Undo2,
      danger: true,
      action: () => {
        confirming.value = {
          title: `Discard the changes in ${where}?`,
          text: `The unstaged changes to ${plural(changes.discard.length, 'file')} in ${where} go back to what is staged or committed. New files stay, and anything staged stays staged. Undo in the history menu brings them back.`,
          act: 'Discard',
          run: () => git.discard(changes.discard)
        }
      }
    })
  }
  return items
}

function fileMenu(event: MouseEvent, row: Row) {
  const mark = marks.value.get(row.path)
  const conflicted = mark?.kind === 'clash'
  const items: MenuItem[] = [
    { label: 'Open', icon: FileText, action: () => open(row, false) },
    {
      label: 'Open diff',
      icon: FileDiff,
      disabled: !mark,
      hint: mark ? undefined : 'no changes',
      action: () =>
        openTab({ path: row.path, mode: 'diff', side: mark?.unstaged ? 'unstaged' : 'staged' })
    },
    { separator: true, label: '' }
  ]
  if (mark?.unstaged && !conflicted) {
    items.push({ label: 'Stage', icon: Plus, action: () => git.stage([row.path]) })
  }
  if (mark?.staged) {
    items.push({ label: 'Unstage', icon: Minus, action: () => git.unstage([row.path]) })
  }
  if (mark?.unstaged && !conflicted && mark.unstagedKind !== 'added') {
    items.push({
      label: 'Discard changes…',
      icon: Undo2,
      danger: true,
      action: () => {
        confirming.value = {
          title: 'Discard these changes?',
          text: `The unstaged changes to ${row.path} go back to what is staged or committed. Anything staged stays staged.`,
          act: 'Discard',
          run: () => git.discard([row.path])
        }
      }
    })
  }
  if (items[items.length - 1]?.separator !== true) items.push({ separator: true, label: '' })
  items.push(...editItems(row), { separator: true, label: '' })
  items.push(
    gitMenu(
      [
        { label: 'File history', icon: History, action: () => history(event, row.path) },
        {
          label: 'Blame',
          icon: Users,
          disabled: row.gone,
          action: () => {
            openTab({ path: row.path, mode: 'file', side: sideOf(mark) })
            diffMode.blame = true
          }
        }
      ],
      ignoreItems(row, !isUntracked(row.path) && !row.ignored)
    ),
    { separator: true, label: '' },
    { label: 'Copy path', icon: Copy, action: () => copyText(row.path, 'Path') },
    { label: git.revealLabel, icon: FolderOpen, disabled: row.gone, action: () => git.reveal(row.path) }
  )
  menu.show(event, items, row.path)
}

/** A round swatch of a colour, where a menu item has its icon. */
function swatch(hex: string | null): FunctionalComponent {
  return () =>
    h('span', {
      class: 'icon',
      style: {
        display: 'inline-block',
        width: '12px',
        height: '12px',
        margin: '1px',
        borderRadius: '50%',
        boxSizing: 'border-box',
        background: hex ?? 'transparent',
        border: hex ? 'none' : '1.5px solid currentColor'
      }
    })
}

function dirMenu(event: MouseEvent, row: Row) {
  const repo = store.repo?.path
  const now = folderColor(repo, row.path)?.id ?? null
  const colors: MenuItem[] = FOLDER_COLORS.map((one) => ({
    label: one.label,
    icon: swatch(one.hex),
    hint: one.id === now ? '✓' : undefined,
    action: () => setFolderColor(repo, row.path, one.id)
  }))
  colors.push(
    { separator: true, label: '' },
    {
      label: 'No colour',
      icon: swatch(null),
      disabled: now === null,
      action: () => setFolderColor(repo, row.path, null)
    }
  )
  const items: MenuItem[] = [
    { label: row.open ? 'Close' : 'Open', icon: Folder, action: () => toggle(row) },
    { label: 'Open all inside', icon: ChevronsDown, hint: '*', action: () => expandAll(row) },
    {
      label: 'Close all inside',
      icon: ChevronsUp,
      disabled: !row.open,
      action: () => (filtering.value ? toggle(row) : shut(row.path))
    },
    {
      label: 'Search in folder…',
      icon: Search,
      hint: keyLabel(keysFor('search.text')),
      action: () => openSearch('text', false, row.path)
    },
    { separator: true, label: '' },
    ...changeItems(changesIn([row.path]), `${row.path}/`)
  ]
  if (items[items.length - 1]?.separator !== true) items.push({ separator: true, label: '' })
  items.push(
    ...editItems(row),
    { separator: true, label: '' },
    // Whether git tracks anything in the folder is not known here; the
    // backend says so when it does not.
    gitMenu(
      [{ label: 'Folder history', icon: FolderClock, action: () => history(event, row.path, true) }],
      ignoreItems(row, !row.ignored)
    ),
    { label: 'Colour', icon: Palette, children: colors },
    { separator: true, label: '' },
    { label: 'Copy path', icon: Copy, action: () => copyText(row.path, 'Path') },
    { label: git.revealLabel, icon: FolderOpen, disabled: row.gone, action: () => git.reveal(row.path) }
  )
  menu.show(event, items, `${row.path}/`)
}

/** The menu for a selection of more than one row: what can be done to all
    of them at once. */
function manyMenu(event: MouseEvent, chosen: Row[]) {
  const paths = chosen.map((row) => row.path)
  const usable = chosen.filter((row) => !row.gone)
  const files = chosen.filter((row) => !row.dir)
  const tracked = usable.filter((row) => !row.ignored && (row.dir || !isUntracked(row.path)))
  const items: MenuItem[] = []
  if (files.length) {
    items.push(
      {
        label: `Open ${plural(files.length, 'file')}`,
        icon: FileText,
        action: () => files.forEach((row) => open(row, false))
      },
      { separator: true, label: '' }
    )
  }
  const changes = changeItems(changesIn(paths), plural(chosen.length, 'item'))
  if (changes.length) items.push(...changes, { separator: true, label: '' })
  const moving = topmost(usable.map((row) => row.path))
  items.push(
    { label: 'Cut', icon: Scissors, hint: keyLabel('mod+x'), disabled: !moving.length, action: () => clip('cut', moving) },
    { label: 'Copy', icon: Files, hint: keyLabel('mod+c'), disabled: !moving.length, action: () => clip('copy', moving) },
    {
      label: `Delete ${plural(usable.length, 'item')}…`,
      icon: Trash2,
      hint: keyLabel('mod+backspace'),
      danger: true,
      disabled: !usable.length,
      action: () => askDelete(usable)
    }
  )
  if (tracked.length) {
    items.push(
      { separator: true, label: '' },
      gitMenu(
        [
          {
            label: 'Stop tracking',
            icon: FileX,
            hint: 'keep on disk',
            action: () => untrack(tracked.map((row) => row.path))
          }
        ],
        []
      )
    )
  }
  items.push(
    { separator: true, label: '' },
    { label: 'Copy paths', icon: Copy, action: () => copyText(paths.join('\n'), 'Paths') }
  )
  menu.show(event, items, plural(chosen.length, 'item'))
}

/**
 * A right click on a row. Inside a selection of many it is the selection's
 * menu; anywhere else the row is selected first, so what the menu is about is
 * the row that shows as selected.
 */
function onMenu(event: MouseEvent, row: Row) {
  if (row.loading || row.draft || isEditing(row)) {
    // Not the root's menu either.
    event.preventDefault()
    event.stopPropagation()
    return
  }
  endQuery()
  const at = indexOf(row.key)
  if (!picked.value.has(row.key)) select(at, 'only', false)
  else selected.value = row.key
  const chosen = selection.value
  if (chosen.length > 1) manyMenu(event, chosen)
  else if (row.dir) dirMenu(event, row)
  else fileMenu(event, row)
  menuRow.value = row.key
}

/** Shuts every folder, keeping the selection on the top folder it was in. */
function closeAll() {
  const lead = rows.value[selectedAt.value]
  if (filtering.value) {
    filterShut.value = new Set(rows.value.filter((row) => row.dir).map((row) => row.path))
  } else {
    for (const dir of Object.keys(session.value.open)) delete session.value.open[dir]
  }
  if (!lead || lead.loading) return
  const topDir = lead.path.split('/')[0]!
  void nextTick(() => {
    const at = indexOf(topDir)
    if (at >= 0) select(at, 'only', false)
    if (list.value) {
      list.value.scrollTop = Math.max(0, Math.min(list.value.scrollTop, at * ROW))
      top.value = list.value.scrollTop
    }
  })
}

function viewItems(): MenuItem[] {
  return [
    {
      label: 'Show ignored files',
      icon: treeView.showIgnored ? Eye : EyeOff,
      hint: treeView.showIgnored ? '✓' : undefined,
      action: () => (treeView.showIgnored = !treeView.showIgnored)
    },
    {
      label: 'Always select opened file',
      icon: LocateFixed,
      hint: treeView.selectOpened ? '✓' : undefined,
      action: () => (treeView.selectOpened = !treeView.selectOpened)
    }
  ]
}

/** The menu of the empty space under the rows: the root folder's. */
function onListMenu(event: MouseEvent) {
  if (editing.value) return
  menu.show(
    event,
    [
      { label: 'New file…', icon: FilePlus, action: () => startCreate('', false) },
      { label: 'New folder…', icon: FolderPlus, action: () => startCreate('', true) },
      {
        label: pasteLabel(),
        icon: ClipboardPaste,
        hint: keyLabel('mod+v'),
        disabled: !canPaste(),
        action: () => pasteInto('')
      },
      { separator: true, label: '' },
      ...viewItems(),
      { separator: true, label: '' },
      { label: 'Close all folders', icon: ChevronsDownUp, action: closeAll }
    ],
    store.repo?.name ?? 'Files'
  )
}

/** The toolbar's ⋯: how the tree is drawn. */
function onViewMenu(event: MouseEvent) {
  const button = event.currentTarget as HTMLElement | null
  const box = button?.getBoundingClientRect()
  const at = box ? new MouseEvent('click', { clientX: box.left, clientY: box.bottom + 2 }) : event
  menu.show(at, viewItems(), 'View')
}

async function confirm() {
  const asked = confirming.value
  confirming.value = null
  await asked?.run()
}

// --- keeping up with the disk

let unlisten: UnlistenFn | undefined
let gone = false
let reloadTimer: ReturnType<typeof setTimeout> | undefined

/** Re-reads the open folders once a burst of changes has settled. */
function soon() {
  clearTimeout(reloadTimer)
  reloadTimer = setTimeout(() => void reloadOpen(), 150)
}

// Another project: its own folders, read if they have not been.
watch(
  () => store.repo?.path,
  () => void start()
)

async function start() {
  if (!store.repo) return
  await read('')
  const open = Object.keys(session.value.open)
  await Promise.all(open.filter((dir) => !(dir in here.value)).map((dir) => read(dir)))
  await nextTick()
  if (list.value) {
    list.value.scrollTop = session.value.scroll
    top.value = list.value.scrollTop
  }
  if (session.value.filter.trim()) void runFilter()
  // A file asked for before the tree was on screen ("Reveal in Files" with
  // the branches showing) comes before the one that happens to be open.
  const asked = takeReveal()
  if (asked) void reveal(asked)
  else if (current.value && treeView.selectOpened) void reveal(current.value, false)
}

const failed = computed(() => !!store.repo && !!rootFailed[store.repo.path])
/** The top folder has been read, so an empty list means an empty folder. */
const rootRead = computed(() => '' in here.value)

onMounted(async () => {
  const box = list.value
  if (box) {
    height.value = box.clientHeight
    sizer = new ResizeObserver(() => {
      height.value = box.clientHeight
    })
    sizer.observe(box)
  }
  void start()
  const off = await listen<{ work_tree: boolean }>('repo-changed', ({ payload }) => {
    if (payload.work_tree) soon()
  }).catch(() => undefined)
  if (gone) off?.()
  else unlisten = off
})

onBeforeUnmount(() => {
  gone = true
  sizer?.disconnect()
  unlisten?.()
  clearTimeout(filterTimer)
  clearTimeout(reloadTimer)
  clearTimeout(idleTimer)
  clearTimeout(springTimer)
})

/** The colour a folder was given, as styles for its row. */
function tint(row: Row) {
  if (!row.dir || row.loading) return undefined
  const color = folderColor(store.repo?.path, row.path)
  return color ? { '--folder-color': color.hex } : undefined
}

/** How many changed files a folder holds, 0 for a file. */
function countOf(row: Row) {
  return row.dir && !row.draft ? (counts.value.get(row.path) ?? 0) : 0
}

/** A file's status colour, for its name. Folders keep the plain text colour. */
/**
 * The colour a row's name takes: a file's change, and for a folder the change
 * the files inside it share (blue once they differ), as the JetBrains IDEs do.
 * Colour only: no letters or dots, which made a busy tree look noisy.
 */
function tone(row: Row) {
  if (row.draft) return ''
  if (row.dir) return folders.value.get(row.path) ?? ''
  return marks.value.get(row.path)?.kind ?? ''
}

/** The full path as a tooltip, only on a row whose name is cut off. */
function onEnter(event: MouseEvent, row: Row) {
  const el = event.currentTarget as HTMLElement
  const name = el.querySelector<HTMLElement>('.name')
  const cut = !!name && name.scrollWidth > name.clientWidth
  el.title = cut && !row.loading && !row.draft ? row.path : ''
}
</script>

<template>
  <div class="tree-pane" :class="{ focused }">
    <!-- The project's name and the tree's tools, quiet until used. -->
    <div class="head">
      <span class="title" :title="store.repo?.path" @contextmenu="onListMenu">{{ store.repo?.name ?? 'Files' }}</span>
      <div class="tools" role="toolbar" aria-label="Files">
        <button type="button" class="tool" title="New file…" aria-label="New file" @click="createHere(false)">
          <FilePlus :size="14" />
        </button>
        <button type="button" class="tool" title="New folder…" aria-label="New folder" @click="createHere(true)">
          <FolderPlus :size="14" />
        </button>
        <button
          type="button"
          class="tool"
          title="Select opened file"
          aria-label="Select opened file"
          :disabled="!current"
          @click="selectOpened"
        >
          <LocateFixed :size="14" />
        </button>
        <button type="button" class="tool" title="Collapse all" aria-label="Collapse all" @click="closeAll">
          <ChevronsDownUp :size="14" />
        </button>
        <!-- Pressed while ignored files are listed; the eye says which. -->
        <button
          type="button"
          class="tool"
          :aria-pressed="treeView.showIgnored"
          :title="treeView.showIgnored ? 'Ignored files are shown: click to hide them' : 'Ignored files are hidden: click to show them'"
          aria-label="Show ignored files"
          @click="treeView.showIgnored = !treeView.showIgnored"
        >
          <Eye v-if="treeView.showIgnored" :size="14" />
          <EyeOff v-else :size="14" />
        </button>
        <button type="button" class="tool" title="View options" aria-label="View options" @click="onViewMenu">
          <Ellipsis :size="14" />
        </button>
      </div>
    </div>

    <div class="filter">
      <Search :size="13" class="faint" />
      <input
        v-model="session.filter"
        type="search"
        placeholder="Filter files"
        spellcheck="false"
        @keydown="onFilterKey"
      />
    </div>

    <div class="list-wrap">
    <!-- The speed search: what has been typed, over the rows, moving none. -->
    <div v-if="query" class="speed" :class="{ missed }" role="status" aria-live="polite">
      <Search :size="11" />
      <span class="typed">{{ query }}</span>
    </div>
    <div
      ref="list"
      class="list"
      :class="{ 'drop-root': dropAt === '' }"
      role="tree"
      tabindex="0"
      aria-label="Files"
      aria-multiselectable="true"
      :aria-activedescendant="selectedAt >= 0 ? `tree-row-${selectedAt}` : undefined"
      @scroll.passive="onScroll"
      @keydown="onTreeKey"
      @focus="onTreeFocus"
      @blur="onTreeBlur"
      @click="onListClick"
      @contextmenu="onListMenu"
      @dragover="onDragOver($event, null)"
      @dragleave="onDragLeave"
      @drop="onDrop($event, null)"
    >
      <!-- The folders the top row is in, pinned while the list scrolls.
           Sticky at the top of the scroll box, so they stay put while the
           rows under them move; drawn from the same rows. -->
      <div v-if="sticky.length" class="sticky">
        <div
          v-for="(one, slot) in sticky"
          :key="one.row.key"
          class="row dir stuck"
          :class="{
            last: slot === sticky.length - 1,
            tinted: !!tint(one.row),
            ignored: one.row.ignored
          }"
          :style="{ top: `${one.y}px`, zIndex: STICKY_MAX - slot, paddingLeft: `${indent(one.row.depth) + 6}px`, ...tint(one.row) }"
          :data-stuck="one.row.path"
          :title="one.row.path"
          @click.stop="onStickyClick(one)"
          @contextmenu.stop="onMenu($event, one.row)"
        >
          <span
            v-for="level in one.row.depth"
            :key="level"
            class="guide"
            :style="{ left: `${guideX(level - 1) + 6}px` }"
          />
          <span class="chev-box"><ChevronRight :size="12" class="chev down" /></span>
          <FileIcon :path="one.row.path" folder open />
          <span class="name">{{ one.row.name }}</span>
        </div>
      </div>
      <div ref="space" class="space" :style="{ height: `${rows.length * ROW}px` }">
        <div
          v-for="{ row, at, mark, status } in visible"
          :key="row.key"
          class="row"
          role="treeitem"
          :class="[
            tone(row),
            {
              dir: row.dir,
              ignored: row.ignored,
              gone: row.gone,
              loading: row.loading,
              on: !row.dir && row.path === current,
              selected: picked.has(row.key) && !row.loading,
              lead: row.key === selected && picked.size > 1,
              matched: speedHits.has(at),
              tinted: !!tint(row),
              draft: row.draft,
              editing: isEditing(row),
              'menu-on': row.key === menuRow,
              drop: row.dir && !row.loading && !row.draft && row.path === dropAt,
              cut: isCut(row)
            }
          ]"
          :style="{ top: `${at * ROW}px`, paddingLeft: `${indent(row.depth)}px`, ...tint(row) }"
          :id="`tree-row-${at}`"
          :data-path="row.path"
          :aria-level="row.depth + 1"
          :aria-expanded="row.dir ? row.open : undefined"
          :aria-selected="picked.has(row.key)"
          @mouseenter="onEnter($event, row)"
          @click.stop="onClick($event, row)"
          :draggable="!row.loading && !row.draft && !row.gone && !isEditing(row)"
          @dblclick="open(row, false)"
          @contextmenu="onMenu($event, row)"
          @dragstart="onDragStart($event, row)"
          @dragend="onDragEnd"
          @dragover="onDragOver($event, row)"
          @drop="onDrop($event, row)"
        >
          <span
            v-for="level in row.depth"
            :key="level"
            class="guide"
            :class="{ active: guideActive(row, level - 1) }"
            :style="{ left: `${guideX(level - 1)}px` }"
          />
          <span class="chev-box">
            <ChevronRight v-if="row.dir" :size="12" class="chev" :class="{ down: row.open }" />
          </span>
          <FileIcon
            v-if="!row.loading"
            :path="row.draft ? editing?.name || 'untitled' : row.path"
            :folder="row.dir"
            :open="row.open"
          />
          <span v-else class="icon-space" />
          <input
            v-if="editing && isEditing(row)"
            v-model="editing.name"
            class="edit"
            spellcheck="false"
            autocomplete="off"
            :aria-label="editing.kind === 'rename' ? `New name for ${editing.path}` : editing.kind === 'dir' ? 'Folder name' : 'File name'"
            :placeholder="editing.kind === 'dir' ? 'Folder name' : editing.kind === 'file' ? 'File name, or path/to/file' : ''"
            @keydown="onEditKey"
            @blur="commitEdit"
            @click.stop
            @dblclick.stop
            @mousedown.stop
          />
          <span v-else class="name">
            <template v-for="(piece, index) in pieces(row, at)" :key="index">
              <mark v-if="piece.hit && query" class="speed-hit">{{ piece.text }}</mark>
              <b v-else-if="piece.hit">{{ piece.text }}</b>
              <template v-else>{{ piece.text }}</template>
            </template>
          </span>
          <span v-if="row.link" class="tag">link</span>
          <span v-if="mark && status" class="sr-only">{{ status.title }}</span>
          <span v-else-if="countOf(row)" class="sr-only">{{ plural(countOf(row), 'changed file') }} inside</span>
        </div>
      </div>
      <p v-if="filtering && answered && !found.length" class="empty">No files match “{{ answered }}”.</p>
      <p v-else-if="!filtering && failed" class="empty">
        Could not read this folder.
        <button class="again" @click="read('')">Try again</button>
      </p>
      <p v-else-if="!filtering && rootRead && !rows.length" class="empty">
        No files here yet.
        <button class="again" @click="startCreate('', false)">New file</button>
      </p>
    </div>
    </div>

    <AppModal
      v-if="confirming"
      :title="confirming.title"
      :width="420"
      @close="confirming = null"
    >
      <p class="ask">{{ confirming.text }}</p>
      <template #footer>
        <button class="btn btn-ghost" @click="confirming = null">Cancel</button>
        <button class="btn btn-danger" @click="confirm">{{ confirming.act }}</button>
      </template>
    </AppModal>
  </div>
</template>

<style scoped>
.tree-pane {
  /* The indent guides: faint, and the one of the folder the selection is in
     a little stronger, as in VS Code. */
  --guide: color-mix(in oklab, var(--line) 80%, transparent);
  --guide-on: color-mix(in oklab, var(--text-faint) 60%, transparent);
  /* The selection: clear while the tree has the focus, quieter when not. */
  --pick: color-mix(in oklab, var(--accent) 22%, transparent);
  --pick-idle: var(--bg-active);
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  grid-template-rows: auto auto minmax(0, 1fr);
  min-height: 0;
}

/* The project's name, and the tools at the end of the same line. */
.head {
  display: flex;
  align-items: center;
  gap: 4px;
  height: 26px;
  margin: 6px 8px 0 14px;
}

.title {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 11.5px;
  font-weight: 600;
  color: var(--text-dim);
  user-select: none;
}

.tools {
  flex: none;
  display: flex;
  align-items: center;
  gap: 1px;
}

/* The same small square buttons the branch list has beside its headings. */
.tool {
  display: grid;
  place-items: center;
  width: 22px;
  height: 22px;
  border-radius: var(--radius-sm);
  color: var(--text-faint);
}

.tool:hover:not(:disabled) {
  color: var(--text);
  background: var(--bg-hover);
}

.tool:disabled {
  opacity: 0.35;
}

/* The same field as the branch filter, so switching lists moves nothing. */
.filter {
  display: flex;
  align-items: center;
  gap: 6px;
  height: var(--control-h);
  margin: 4px 8px;
  padding: 0 8px;
  background: var(--bg);
  border: 1px solid var(--line);
  border-radius: var(--radius);
  color: var(--text-faint);
}

.filter:focus-within {
  border-color: var(--ring);
  box-shadow: var(--focus);
}

.filter input {
  flex: 1;
  min-width: 0;
  border: none;
  background: none;
  padding: 0;
  font-size: 12.5px;
}

.list-wrap {
  position: relative;
  display: grid;
  grid-template-rows: minmax(0, 1fr);
  min-height: 0;
}

.list {
  position: relative;
  min-height: 0;
  overflow: auto;
  padding-bottom: 10px;
  outline: none;
}

/* Where a drag would land: the whole list, for the root. */
.list.drop-root {
  background: color-mix(in oklab, var(--accent) 16%, transparent);
}

.list.drop-root {
  box-shadow: inset 0 0 0 1px var(--ring);
}

/* Cut, waiting for a paste. */
.row.cut {
  opacity: 0.5;
}

/* The name box, in a row's place, the size of the name it stands for. */
.edit {
  flex: 1;
  min-width: 0;
  height: 20px;
  padding: 0 4px;
  margin-left: -4px;
  font: inherit;
  font-size: 12.5px;
  color: var(--text);
  background: var(--bg);
  border: 1px solid var(--ring);
  border-radius: var(--radius-sm);
  box-shadow: var(--focus);
  user-select: text;
}

/* The speed search's query, small, over the top of the rows. */
.speed {
  position: absolute;
  z-index: 10;
  top: 2px;
  left: 8px;
  display: flex;
  align-items: center;
  gap: 4px;
  max-width: calc(100% - 16px);
  height: 20px;
  padding: 0 6px;
  font-size: 11.5px;
  color: var(--text);
  background: var(--bg);
  border: 1px solid var(--ring);
  border-radius: var(--radius-sm);
  box-shadow: var(--shadow-pop);
  pointer-events: none;
}

.speed .typed {
  overflow: hidden;
  white-space: pre;
  text-overflow: ellipsis;
}

.speed.missed {
  color: var(--danger);
  border-color: var(--danger);
}

/* The search window's mark, on the letters the speed search matched. */
.name mark.speed-hit {
  background: var(--warning-bg);
  color: inherit;
  border-radius: 2px;
}

.space {
  position: relative;
}

.row {
  position: absolute;
  left: 6px;
  right: 6px;
  display: flex;
  align-items: center;
  gap: 4px;
  /* The height and the inset of a row in the branch list, so switching
     between the two lists moves nothing. */
  height: 26px;
  padding-right: 8px;
  font-size: 12.5px;
  color: var(--text);
  border-radius: var(--radius-sm);
  white-space: nowrap;
  cursor: default;
  user-select: none;
}

.row:hover {
  background: var(--bg-hover);
}

.row :deep(.file-icon) {
  flex: none;
  margin-right: 2px;
}

/* One line per level, down from the chevron of the folder it belongs to.
   Drawn on each row, so they join up into lines however the rows are cut. */
.guide {
  position: absolute;
  top: 0;
  bottom: 0;
  width: 1px;
  background: var(--guide);
  pointer-events: none;
}

.guide.active {
  background: var(--guide-on);
}

/* A folder given a colour: its icon in it, and a wash of it behind the row,
   mixed with the theme's text so it reads on light and dark alike. */
.row.tinted {
  background: color-mix(in oklab, var(--folder-color) 12%, transparent);
}

.row.tinted:hover {
  background: color-mix(in oklab, var(--folder-color) 20%, transparent);
}

.row.tinted :deep(.file-icon) {
  color: color-mix(in oklab, var(--folder-color) 80%, var(--fg));
}

/* The open file, when it is not what is selected: a quiet mark, so it can be
   found without being taken for the selection. */
.row.on:not(.selected) {
  background: color-mix(in oklab, var(--bg-active) 55%, transparent);
}

.row.on:not(.selected):hover {
  background: var(--bg-hover);
}

/* The selection: one fill, stronger while the tree has the focus. Nothing
   else about the row changes, so the name never shifts. */
.row.selected,
.row.selected:hover {
  background: var(--pick-idle);
}

.tree-pane.focused .row.selected,
.tree-pane:focus-within .row.selected {
  background: var(--pick);
}

/* Where a drag would land: a folder, over whatever else the row shows. */
.tree-pane .list .row.drop {
  background: color-mix(in oklab, var(--accent) 16%, transparent);
}

/* In a selection of many, the row the keyboard is on gets a ring. */
.list:focus .row.lead {
  box-shadow: inset 0 0 0 1px var(--ring);
}

/* The row whose menu is open, when the menu is not about the selection. */
.row.menu-on:not(.selected) {
  box-shadow: inset 0 0 0 1px var(--ring);
}

.chev-box {
  flex: none;
  display: grid;
  place-items: center;
  width: 12px;
  height: 12px;
}

.chev {
  color: var(--text-faint);
  transition: transform 0.12s ease-out;
}

.row.dir:hover .chev {
  color: var(--text-dim);
}

.chev.down {
  transform: rotate(90deg);
}

/* Where an icon would be, on the row that stands in for a folder being read. */
.icon-space {
  flex: none;
  width: 14px;
}

.again {
  color: var(--accent-soft);
  text-decoration: underline;
}

.name {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
}

/* The letters the filter matched. */
.name b {
  font-weight: inherit;
  color: var(--accent-soft);
  text-decoration: underline;
  text-decoration-color: color-mix(in oklab, var(--accent-soft) 45%, transparent);
  text-underline-offset: 2px;
}

.tag {
  flex: none;
  margin-left: auto;
  font-size: 10.5px;
  color: var(--text-faint);
}

/* A change on the name only: green for new, blue for modified (the same blue
   as the editor's change bars), red for deleted. */
.row.modified {
  color: var(--accent-soft);
}

.row.added {
  color: var(--green-soft);
}

.row.deleted {
  color: var(--red);
}

.row.renamed {
  color: var(--purple);
}

.row.clash {
  color: var(--amber-soft);
}

.row.gone .name {
  text-decoration: line-through;
}

/* What git ignores: the name and the icon faded, the row itself (and its
   hover and selection) as any other. */
.row.ignored .name,
.row.ignored .chev-box,
.row.ignored :deep(.file-icon) {
  opacity: 0.5;
}

.row.loading {
  color: var(--text-faint);
  font-style: italic;
}

/* Read by screen readers in place of the colour. */
.sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip-path: inset(50%);
  white-space: nowrap;
}

/* The pinned folders: edge to edge on the sidebar's own ground, so the rows
   passing under them do not show through, the last with a line under it.
   Their padding and guides are 6px more, for the inset they do not have. */
.sticky {
  position: sticky;
  top: 0;
  z-index: 5;
  height: 0;
}

.row.stuck {
  left: 0;
  right: 0;
  padding-right: 14px;
  border-radius: 0;
  background: var(--canvas);
  cursor: pointer;
}

.row.stuck:hover {
  background: linear-gradient(var(--bg-hover), var(--bg-hover)), var(--canvas);
}

.row.stuck.tinted {
  background:
    linear-gradient(
      color-mix(in oklab, var(--folder-color) 12%, transparent),
      color-mix(in oklab, var(--folder-color) 12%, transparent)
    ),
    var(--canvas);
}

.row.stuck.last {
  box-shadow: 0 1px 0 var(--line), 0 4px 6px -4px var(--shadow-strong);
}

.empty {
  padding: 8px 14px;
  font-size: 12px;
  color: var(--text-faint);
}

.ask {
  margin: 0;
  overflow-wrap: anywhere;
}
</style>
