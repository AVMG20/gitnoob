import type { FoundFile } from './useFileTree'

/**
 * The pure parts of the Files tree: what a row is, the letter a changed file
 * shows, the tree the filter narrows to, and which folders stay pinned over
 * the top of the list while it scrolls. Kept out of `FileTree.vue` so they can
 * be read, and tested, without the component around them.
 */

/** One line of the tree, as drawn. */
export interface TreeRow {
  key: string
  path: string
  name: string
  depth: number
  dir: boolean
  ignored: boolean
  link: boolean
  open: boolean
  /** Deleted: in the status, no longer on disk. */
  gone: boolean
  /** A placeholder while a folder is being read. */
  loading?: boolean
  /** The characters of the name the filter matched. */
  hits?: number[]
  /** The row a new file or folder is being named in. */
  draft?: boolean
}

/** What the status says about one file. */
export interface StatusMark {
  kind: string
  staged: boolean
  unstaged: boolean
  /** What the unstaged change is, when there is one: a file staged as new
      and edited since is `added` over all and `modified` here. */
  unstagedKind?: string
  /** Not tracked yet: git has never seen it. */
  untracked?: boolean
}

const LETTERS: Record<string, string> = { added: 'A', modified: 'M', deleted: 'D', renamed: 'R' }
const WORDS: Record<string, string> = {
  added: 'Added',
  modified: 'Modified',
  deleted: 'Deleted',
  renamed: 'Renamed'
}

/**
 * The letter at the end of a changed file's row, as VS Code has it: M, A, D,
 * R, U for untracked and C for a conflict, and a title that also says how
 * much of it is staged.
 */
export function statusLetter(mark: StatusMark): { letter: string; title: string } {
  if (mark.kind === 'clash') return { letter: 'C', title: 'Conflicted' }
  if (mark.untracked && !mark.staged) return { letter: 'U', title: 'Untracked, not staged' }
  const where = mark.staged && mark.unstaged ? 'partly staged' : mark.staged ? 'staged' : 'not staged'
  return { letter: LETTERS[mark.kind] ?? 'M', title: `${WORDS[mark.kind] ?? 'Modified'}, ${where}` }
}

/** Folders before files, then by name without regard to case. */
function byName(a: { dir: boolean; name: string }, b: { dir: boolean; name: string }) {
  return Number(b.dir) - Number(a.dir) || a.name.toLowerCase().localeCompare(b.name.toLowerCase())
}

interface Node {
  name: string
  path: string
  dir: boolean
  hits: number[]
  children: Map<string, Node>
}

/**
 * The tree the filter shows: each matched file inside its folders, every
 * folder on the way open unless it was shut by hand, and the characters the
 * finder matched picked out in whichever part of the path they fell in.
 */
export function filterRows(found: FoundFile[], shut: ReadonlySet<string> = new Set()): TreeRow[] {
  const root: Node = { name: '', path: '', dir: true, hits: [], children: new Map() }
  for (const file of found) {
    const parts = file.path.split('/')
    let node = root
    let start = 0
    parts.forEach((name, at) => {
      const dir = at < parts.length - 1
      const path = parts.slice(0, at + 1).join('/')
      let next = node.children.get(name)
      if (!next) {
        const end = start + name.length
        const hits = file.indices.filter((one) => one >= start && one < end).map((one) => one - start)
        next = { name, path, dir, hits, children: new Map() }
        node.children.set(name, next)
      }
      node = next
      start += name.length + 1
    })
  }
  const out: TreeRow[] = []
  const visit = (node: Node, depth: number) => {
    for (const child of [...node.children.values()].sort(byName)) {
      const open = child.dir && !shut.has(child.path)
      out.push({
        key: child.path,
        path: child.path,
        name: child.name,
        depth,
        dir: child.dir,
        ignored: false,
        link: false,
        open,
        gone: false,
        hits: child.hits
      })
      if (open) visit(child, depth + 1)
    }
  }
  visit(root, 0)
  return out
}

/** The path a row stands for when asking what folder it is in. A draft row
    carries the folder it is in as its path, so it is given a name inside it. */
function inner(row: TreeRow) {
  return row.draft ? `${row.path}/\u0000` : row.path
}

/** Whether a row is somewhere inside the folder `dir`. */
export function isInside(row: TreeRow, dir: string) {
  return inner(row).startsWith(`${dir}/`)
}

/** A folder pinned over the top of the list, and where it is drawn. */
export interface Sticky {
  row: TreeRow
  /** Its index in the rows. */
  at: number
  /** Its top, from the top of the list's box. */
  y: number
}

/**
 * The folders to pin over the top of the list at a scroll position, as VS
 * Code's sticky scroll does: the folders the top row is in, outermost first,
 * each taking a row's height, at most `max` of them. A folder whose last row
 * is scrolling out from under it is pushed up by the next one rather than
 * covering it.
 *
 * `indexOfDir` finds a folder's row by path; it is a lookup kept per list, so
 * this costs a few steps however long the list is.
 */
export function stickyRows(
  rows: TreeRow[],
  scrollTop: number,
  height: number,
  max: number,
  indexOfDir: (path: string) => number
): Sticky[] {
  const out: Sticky[] = []
  while (out.length < max) {
    const slot = out.length
    const under = rows[Math.floor((scrollTop + slot * height) / height)]
    if (!under || under.depth <= slot || under.loading) break
    const parts = inner(under).split('/')
    const dir = parts.slice(0, slot + 1).join('/')
    const at = indexOfDir(dir)
    if (at < 0) break
    const row = rows[at]!
    // The first row past this folder, if it has come up into its slot.
    let y = slot * height
    const bottom = Math.floor((scrollTop + (slot + 1) * height - 1) / height)
    const next = rows[bottom]
    if (next && !isInside(next, dir)) {
      y = bottom * height - scrollTop - height
      out.push({ row, at, y })
      break
    }
    out.push({ row, at, y })
  }
  return out
}
