import { reactive, watch } from 'vue'

const KEY = 'gitnoob.layout'

const limits = {
  sidebar: [180, 460],
  panel: [280, 720],
  result: [40, 1200],
  console: [96, 640],
  search: [220, 1400],
  staged: [46, 4000]
} as const

/** `staged` at 0 means no size of its own yet: the two lists share the
    height evenly, as they did before the edge between them could move. */
const DEFAULTS = { sidebar: 252, panel: 400, result: 260, console: 220, search: 440, staged: 0 }

export type Edge = keyof typeof DEFAULTS

/** The edges that move up and down rather than side to side. */
const ROWS: Edge[] = ['result', 'console', 'staged']

export const isRow = (side: Edge) => ROWS.includes(side)

const layout = reactive({
  sidebar: 252,
  panel: 400,
  /** How tall the resolver keeps the result pane. */
  result: 260,
  /** How tall the console is when it is open. */
  console: 220,
  /** How wide the search window keeps its list, beside the preview. */
  search: 440,
  /** How tall the right panel keeps its Staged list; 0 shares the height
      evenly with Unstaged. */
  staged: 0,
  /** Which edge is being dragged, if any. */
  dragging: null as Edge | null
})

try {
  const saved = JSON.parse(localStorage.getItem(KEY) ?? '{}')
  if (typeof saved.sidebar === 'number') layout.sidebar = saved.sidebar
  if (typeof saved.panel === 'number') layout.panel = saved.panel
  if (typeof saved.result === 'number') layout.result = saved.result
  if (typeof saved.console === 'number') layout.console = saved.console
  if (typeof saved.search === 'number') layout.search = saved.search
  if (typeof saved.staged === 'number') layout.staged = saved.staged
} catch {
  // A missing or unreadable preference just means the defaults.
}

watch(
  () => [layout.sidebar, layout.panel, layout.result, layout.console, layout.search, layout.staged],
  () => {
    try {
      localStorage.setItem(
        KEY,
        JSON.stringify({
          sidebar: layout.sidebar,
          panel: layout.panel,
          result: layout.result,
          console: layout.console,
          search: layout.search,
          staged: layout.staged
        })
      )
    } catch {
      // Private windows can refuse to store; the layout still works this session.
    }
  }
)

const clamp = (value: number, [min, max]: readonly [number, number]) =>
  Math.min(max, Math.max(min, value))

export function usePanes() {
  /** Starts a drag; `side` says which edge moved and which way it grows. */
  function start(event: PointerEvent, side: Edge) {
    event.preventDefault()
    // The result pane, the console and the Staged list move up and down, and
    // all grow as the pointer goes up — as the right panel grows when it goes left.
    const down = isRow(side)
    const from = down ? event.clientY : event.clientX
    // An edge with no size of its own yet starts from the pane after it, as
    // it is drawn: the Staged list while it still shares the height evenly.
    const next = (event.currentTarget as HTMLElement | null)?.nextElementSibling
    const startSize = layout[side] || Math.round(next?.getBoundingClientRect().height ?? 0)
    layout.dragging = side

    const move = (moved: PointerEvent) => {
      const at = down ? moved.clientY : moved.clientX
      // The sidebar and the search list grow as the pointer goes right.
      const delta = side === 'sidebar' || side === 'search' ? at - from : from - at
      layout[side] = clamp(startSize + delta, limits[side])
    }
    const stop = () => {
      layout.dragging = null
      window.removeEventListener('pointermove', move)
      window.removeEventListener('pointerup', stop)
      document.body.style.cursor = ''
      document.body.style.userSelect = ''
    }

    document.body.style.cursor = down ? 'row-resize' : 'col-resize'
    document.body.style.userSelect = 'none'
    window.addEventListener('pointermove', move)
    window.addEventListener('pointerup', stop)
  }

  function reset(side: Edge) {
    layout[side] = DEFAULTS[side]
  }

  return { layout, start, reset }
}
