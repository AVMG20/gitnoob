<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { relativeTime, type BlameRun, type FileDiff } from '~/composables/useGit'
import { blameMenu, blameTooltip, openBlamePopup } from '~/composables/blame'
import { highlightWhole, languageFor } from '~/composables/useHighlight'
import { codeRow, markedLines, wasRuns, windowOf, type Line } from '~/composables/useCode'
import { useContextMenu } from '~/composables/useContextMenu'
import { tint } from '~/composables/useAvatars'
import { markHtml, type FindMarks } from '~/composables/useFind'
import { detectIndent, languageIndent } from '~/composables/indentation'

const props = defineProps<{
  diff: FileDiff | null
  /** The whole file as it stands on the side being shown. */
  text: string | null
  /** The file has been deleted, so what is shown is the copy git still has. */
  gone?: boolean
  loading?: boolean
  error?: string | null
  /** Where the box that scrolls this is scrolled to, and how tall it is. */
  top?: number
  view?: number
  /** Who last touched each line, drawn beside the numbers when it is asked for. */
  runs?: BlameRun[]
  blame?: boolean
  blameLoading?: boolean
  blameError?: string | null
  /** What the find box is looking for, marked in the lines it is found on. */
  find?: FindMarks | null
}>()

const emit = defineEmits<{ (event: 'toggle-blame'): void }>()

const menu = useContextMenu()

const language = computed(() => (props.diff ? languageFor(props.diff.path) : null))

const lines = computed(() => markedLines(props.text, props.diff?.hunks ?? []))

const counts = computed(() => ({
  marked: lines.value.filter((line) => line.mark).length,
  gaps: lines.value.filter((line) => line.removed.length).length
}))

// --- what it was before
//
// The marks are the only record in this view of what the file used to say, so
// they answer for it: clicking one shows the lines it stands in for. The panel
// is anchored to the mark rather than to the pointer, the way an editor does
// it, so the old text lands beside the new and the two can be read together.
//
// A run of changed lines answers as one. Three rewritten lines are one edit,
// not three, so the run is one bar, lit and clicked as a whole, and one panel
// holding all three of the lines it replaced — which is the only form in which
// they can be read against the three that took their place.
//
// The panel still hangs from the line that was clicked rather than from the
// run's first or last, because only the clicked line is certainly on screen:
// the rows outside the view are not drawn, and a panel anchored to one of them
// would be a click that did nothing.
const open = ref<{ line: number; kind: 'was' | 'gone' } | null>(null)

/** The run each changed line belongs to, keyed by every line in it. */
const changed = computed(() => wasRuns(lines.value))

const runAtLine = (line: Line) => changed.value.get(line.number)

/** The run a line number is in, for the two refs that hold one by its line. */
const runAtNumber = (number: number | undefined) =>
  number === undefined ? undefined : changed.value.get(number)

/** The bar the pointer is over, which lights the whole run rather than a row. */
const hovered = ref<number | null>(null)

/** Whether two lines are the same change, which is what the bar is drawn as. */
const sameRun = (line: Line, other: number | undefined) => {
  const run = runAtLine(line)
  return !!run && run === runAtNumber(other)
}

/** True for every line of an open or hovered run: the bar lights as one. */
const isLit = (line: Line) =>
  sameRun(line, hovered.value ?? undefined) ||
  (open.value?.kind === 'was' && sameRun(line, open.value.line))

const isOpen = (line: Line, kind: 'was' | 'gone') =>
  open.value?.line === line.number && open.value.kind === kind

/** A click anywhere in a run opens the run; a second one anywhere closes it. */
function show(line: Line, kind: 'was' | 'gone') {
  const same =
    open.value?.kind === kind &&
    (kind === 'gone' ? open.value.line === line.number : sameRun(line, open.value.line))
  open.value = same ? null : { line: line.number, kind }
}

/**
 * Where a bar starts and ends, which is what rounds its ends.
 *
 * Read off the marks rather than off the change runs, so a block of added
 * lines is capped the same way a rewritten one is: what makes a bar one bar is
 * that the line above or below it does not carry the same mark.
 */
const capTop = (line: Line) => !!line.mark && lines.value[line.number - 2]?.mark !== line.mark
const capBottom = (line: Line) => !!line.mark && lines.value[line.number]?.mark !== line.mark

function wasHint(line: Line) {
  const run = runAtLine(line)
  if (!run) return ''
  const count = run.end - run.start + 1
  return count === 1
    ? 'Click to see what this line said before'
    : `Click to see what these ${count} lines said before`
}

/** The old lines, coloured as a piece so a block comment reads as one. */
function paintOld(text: string[]) {
  return highlightWhole(text.join('\n'), language.value)
}

function onKey(event: KeyboardEvent) {
  if (event.key === 'Escape' && open.value) open.value = null
}

/** Anywhere but the panel and the mark that opened it closes it. */
function onDown(event: MouseEvent) {
  const target = event.target as HTMLElement | null
  if (target?.closest('.gutter, .before')) return
  open.value = null
}

onMounted(() => {
  window.addEventListener('keydown', onKey)
  window.addEventListener('mousedown', onDown)
})

onUnmounted(() => {
  window.removeEventListener('keydown', onKey)
  window.removeEventListener('mousedown', onDown)
})

/**
 * The file coloured in one pass, one entry per line.
 *
 * Whole rather than line by line, which is what the diff view has to settle
 * for: with the file in hand, a block comment reads as a comment throughout and
 * the script inside a single-file component reads as script.
 */
const painted = computed(() =>
  props.text === null ? [] : highlightWhole(props.text, language.value)
)

/** A line's colour, with whatever the find box is looking for marked in it. */
function paint(at: number) {
  const html = painted.value[at - 1] ?? ''
  const find = props.find
  if (!find?.query) return html
  return markHtml(html, find.query, find.matchCase, find.row === at - 1 ? find.nth : null)
}

// --- indent guides
//
// The editor's faint line down each indent level, drawn the same way: a
// background on the line's text, one layer per level.
const guideUnit = computed(() => {
  const found = (props.text ? detectIndent(props.text) : null) ?? languageIndent(props.diff?.path ?? '')
  return found ? (found.tabs ? 4 : Math.max(1, found.size)) : 4
})

/** How many guides each line has: blank lines take the shallower of their neighbours. */
const guides = computed(() => {
  const unit = guideUnit.value
  const depths = source.value.map((text) => {
    let column = 0
    for (const char of text) {
      if (char === ' ') column++
      else if (char === '\t') column += 4 - (column % 4)
      else return column
    }
    return null
  })
  const out: number[] = new Array(depths.length).fill(0)
  let previous = 0
  for (let at = 0; at < depths.length; at++) {
    const own = depths[at]
    if (own !== null && own !== undefined) {
      previous = own
      out[at] = Math.floor(own / unit)
      continue
    }
    let next = 0
    for (let ahead = at + 1; ahead < depths.length && ahead < at + 400; ahead++) {
      const found = depths[ahead]
      if (found !== null && found !== undefined) {
        next = found
        break
      }
    }
    out[at] = Math.floor(Math.min(previous, next) / unit)
  }
  return out
})

function guideStyle(number: number) {
  const levels = guides.value[number - 1] ?? 0
  if (!levels) return undefined
  const unit = guideUnit.value
  const layers = Array.from({ length: levels }, () => 'linear-gradient(var(--fv-guide), var(--fv-guide))')
  const places = Array.from({ length: levels }, (_, level) => `calc(6px + ${level * unit}ch) 0`)
  return { backgroundImage: layers.join(', '), backgroundPosition: places.join(', ') }
}

// --- only what is on screen
const shown = computed(() => windowOf(lines.value.length, props.top ?? 0, props.view ?? 0))
const visible = computed(() => lines.value.slice(shown.value.first, shown.value.last))

/**
 * A hidden copy of the longest line, which is what holds the view open
 * sideways.
 *
 * A row is as wide as its own content, so with only a screenful of them drawn
 * the width of the whole view would be the width of whatever happened to be on
 * screen — and it would change under the pointer while scrolling, taking the
 * horizontal scrollbar with it. One row carrying the longest line, laid out and
 * not painted, keeps it still. Measured in characters because the font is
 * monospace, so the longest line is a matter of counting rather than of asking
 * the engine.
 */
const source = computed(() => (props.text === null ? [] : props.text.split('\n')))

const longest = computed(() => {
  let found = ''
  for (const text of source.value) if (text.length > found.length) found = text
  return found
})

// --- who touched what
//
// A column rather than a view of its own: the file is the thing being read
// either way, and the question "who wrote this" is asked about a line you are
// already looking at. Turned on from the numbers it sits against, and the
// answer is remembered for every file after.
const runs = computed(() => props.runs ?? [])

/** The run each line belongs to, so a window into the middle still knows. */
const runOf = computed(() => {
  const map: BlameRun[] = []
  for (const run of runs.value) {
    for (let at = 0; at < run.lines; at++) map[run.start + at - 1] = run
  }
  return map
})

const runAt = (number: number) => runOf.value[number - 1]

/** True on the first line of a run: the only row that draws the chip. */
const heads = (number: number) => {
  const run = runAt(number)
  return !!run && run.start === number
}

/**
 * How old a run is, on a scale of nothing to one.
 *
 * The oldest line in the file is the far end of the scale rather than some
 * fixed number of years: a file written last month and a file written in 2014
 * both want their earliest lines to read as the earliest, and a fixed scale
 * would paint one of them entirely one colour.
 */
const ages = computed(() => {
  const times = runs.value.filter((run) => !run.uncommitted).map((run) => run.time)
  const newest = Math.max(...times, 0)
  const oldest = Math.min(...times, newest)
  return { oldest, span: newest - oldest }
})

function ageOf(run: BlameRun | undefined) {
  if (!run || run.uncommitted) return 1
  const { oldest, span } = ages.value
  return span > 0 ? (run.time - oldest) / span : 1
}

/** Newer lines stand out; older ones fade into the page. */
function chipStyle(run: BlameRun | undefined) {
  return { opacity: `${0.45 + ageOf(run) * 0.55}` }
}

function faceStyle(run: BlameRun | undefined) {
  return {
    background: run?.uncommitted ? 'var(--text-faint)' : tint(run?.email || run?.author || '')
  }
}

function when(run: BlameRun | undefined) {
  if (!run) return ''
  return run.uncommitted ? 'now' : relativeTime(run.time)
}

function title(run: BlameRun | undefined) {
  return run ? blameTooltip(run) : ''
}

/** A chip opens the commit that put the line there, beside the chip. */
function openCommit(run: BlameRun | undefined, event: MouseEvent) {
  const chip = event.currentTarget as HTMLElement | null
  openBlamePopup(run, props.diff?.path ?? '', chip, chip)
}

/**
 * The numbers answer for the column beside them: right-click turns it on or
 * off. On the column itself the menu also has the commit's hash.
 */
function onNumbers(event: MouseEvent, run?: BlameRun) {
  menu.show(event, blameMenu(!!props.blame, () => emit('toggle-blame'), run))
}

</script>

<template>
  <div class="file" data-code-view :class="{ waiting: props.blame && props.blameLoading }">
    <p v-if="props.loading" class="note dim">Loading file…</p>
    <p v-else-if="props.error" class="note dim">{{ props.error }}</p>
    <p v-else-if="props.diff?.binary" class="note dim">Binary file — nothing to read.</p>
    <p v-else-if="props.text === null" class="note dim">Select a file.</p>

    <template v-else>
      <!-- A deletion has no file left to show, so this is the copy git kept.
           Said plainly, because a page of code for a file that is not there
           any more reads as a bug otherwise. -->
      <p v-if="props.gone" class="note dim">
        Deleted — this is the copy git still has, as it was before it went.
      </p>
      <p v-else-if="!counts.marked && !counts.gaps" class="note dim">
        Nothing changed in this file — it is shown as it stands.
      </p>
      <!-- Blame is a column of this view, so when it cannot be read the file
           is still here to read; it says so and stays out of the way. -->
      <p v-if="props.blame && props.blameError" class="note dim">{{ props.blameError }}</p>
      <!-- Not painted, and no height of its own; it is here to be measured. -->
      <div class="line gauge" aria-hidden="true">
        <span v-if="props.blame" class="chip"><span class="who">MMMMMMMMMMMM</span></span>
        <span class="no">{{ lines.length }}</span>
        <span class="gutter" />
        <span class="text">{{ longest }}</span>
      </div>

      <div
        class="lines"
        :style="{
          paddingTop: `${shown.first * codeRow()}px`,
          paddingBottom: `${(lines.length - shown.last) * codeRow()}px`
        }"
      >
      <div v-for="line in visible" :key="line.number" class="line" :class="line.mark ?? ''">
        <!-- One chip per run, on the line the run starts at. The rest of the
             run carries the rule down its left instead, which is what ties the
             lines to the chip above them. -->
        <template v-if="props.blame">
          <button
            v-if="heads(line.number)"
            class="chip"
            :style="chipStyle(runAt(line.number))"
            :title="title(runAt(line.number))"
            :disabled="runAt(line.number)?.uncommitted"
            @click="openCommit(runAt(line.number), $event)"
            @contextmenu="onNumbers($event, runAt(line.number))"
          >
            <span class="face" :style="faceStyle(runAt(line.number))" />
            <span class="who truncate">{{
              runAt(line.number)?.uncommitted ? 'Not committed yet' : runAt(line.number)?.author
            }}</span>
            <span class="ago">{{ when(runAt(line.number)) }}</span>
          </button>
          <span
            v-else
            class="chip rule"
            :title="title(runAt(line.number))"
            @contextmenu="onNumbers($event, runAt(line.number))"
          />
        </template>
        <span class="no" @contextmenu="onNumbers">{{ line.number }}</span>
        <!-- The bar an editor draws between the numbers and the code: solid
             where a line is new or changed, and a wedge where lines were taken
             out and nothing put in their place, since a removal has no line of
             its own to colour. Both answer a click with what used to be there;
             a line that is new has nothing to answer with, so it stays a mark. -->
        <span
          class="gutter"
          :class="{
            live: line.was.length,
            lit: isLit(line),
            head: capTop(line),
            tail: capBottom(line)
          }"
          :title="wasHint(line)"
          @click="line.was.length && show(line, 'was')"
          @mouseenter="hovered = runAtLine(line)?.start ?? null"
          @mouseleave="hovered = null"
        >
          <span
            v-if="line.removed.length"
            class="gone"
            :class="{ shown: isOpen(line, 'gone') }"
            :title="`${line.removed.length} ${
              line.removed.length === 1 ? 'line' : 'lines'
            } deleted here — click to read them`"
            @click.stop="show(line, 'gone')"
          />

          <!-- The deleted lines sit above the one that took their place, which
               is where they were. -->
          <span v-if="isOpen(line, 'gone')" class="before gone-at">
            <span class="before-head">
              {{ line.removed.length }} deleted
              {{ line.removed.length === 1 ? 'line' : 'lines' }}
            </span>
            <span class="before-body">
              <span
                v-for="(html, at) in paintOld(line.removed)"
                :key="at"
                class="before-line"
                v-html="html || ' '"
              />
            </span>
          </span>

          <!-- No heading on this one: the code is the answer, and a label
               over three lines of it is in the way of reading them. -->
          <span v-if="isOpen(line, 'was')" class="before was-at">
            <span class="before-body">
              <span
                v-for="(html, at) in paintOld(runAtLine(line)?.was ?? [])"
                :key="at"
                class="before-line"
                v-html="html || ' '"
              />
            </span>
          </span>
        </span>
        <span class="text" :style="guideStyle(line.number)" v-html="paint(line.number)" />
      </div>
      </div>
    </template>
  </div>
</template>

<style scoped>
.file {
  --fv-guide: color-mix(in srgb, var(--text-faint) 22%, transparent);
  font-family: var(--code-font);
  font-variant-ligatures: var(--code-ligatures);
  font-size: var(--code-size, 12px);
  line-height: var(--code-row, 16px);
}

.note {
  font-family: var(--font);
  padding: 16px;
  color: var(--text-dim);
}

.line {
  display: flex;
  align-items: flex-start;
  white-space: pre;
  height: var(--code-row, 16px);
}

/* Wide enough for the longest line in the file and tall enough for none of it,
   so the view keeps one width whichever rows are drawn in it. */
.gauge {
  width: max-content;
  height: 0;
  overflow: hidden;
  visibility: hidden;
  pointer-events: none;
}

/* The blame column: wide enough for a name and a date, and no wider — the code
   is what the eye should land on. It sits outside the numbers, so turning it on
   pushes nothing about the file around but its left edge. */
.chip {
  display: flex;
  align-items: center;
  gap: 5px;
  flex: none;
  width: 178px;
  height: var(--code-row, 16px);
  padding: 0 8px 0 6px;
  font-family: var(--font);
  font-size: 11px;
  line-height: var(--code-row, 16px);
  color: var(--text-dim);
  text-align: left;
  border-right: 1px solid var(--line-soft);
  /* The rule that ties a run together, drawn where the chip's own left edge
     would be. */
  box-shadow: inset 2px 0 0 var(--line-soft);
}

button.chip {
  box-shadow: inset 2px 0 0 var(--line);
}

button.chip:hover:not(:disabled) {
  background: var(--bg-hover);
  color: var(--text);
  box-shadow: inset 2px 0 0 var(--accent);
}

button.chip:disabled {
  cursor: default;
  box-shadow: inset 2px 0 0 var(--accent);
}

.chip.rule {
  cursor: default;
}

/* While the history is still being walked there are no chips yet, only the
   rules between them; faded, so the column reads as an answer on its way
   rather than as an answer of nothing. */
.file.waiting .chip {
  opacity: 0.4;
}

.face {
  flex: none;
  width: 8px;
  height: 8px;
  border-radius: var(--radius-pill);
}

.who {
  flex: 1;
  min-width: 0;
}

.ago {
  flex: none;
  font-size: 10px;
  color: var(--text-faint);
}

/* Only when the blame column stands to its left do the numbers need air on
   that side; without it they keep the width they always had. */
.chip + .no {
  padding-left: 9px;
}

/* Between the numbers and the code, where an editor puts it: the mark belongs
   to the line it sits against, not to the edge of the window. */
.gutter {
  position: relative;
  flex: none;
  width: 3px;
  align-self: stretch;
  margin: 0 2px;
}

/* Three pixels is a mark, not a target. The bar keeps its width and takes its
   clicks from a few pixels either side of it, which costs no layout. */
.gutter.live {
  cursor: pointer;
}

.gutter.live::before {
  content: '';
  position: absolute;
  inset: 0 -4px;
}

/* Lit as a run, not as a row: hovering or opening any line of a rewritten
   block brightens the whole bar, which is what says the block is one thing. */
.gutter.lit {
  filter: brightness(1.35);
}

/* Only the ends of a run are rounded, so the lines between them run together
   into one bar rather than reading as a column of separate ticks. */
.gutter.head {
  border-top-left-radius: 2px;
  border-top-right-radius: 2px;
}

.gutter.tail {
  border-bottom-left-radius: 2px;
  border-bottom-right-radius: 2px;
}

.line.added .gutter {
  background: var(--green);
}

/* A deleted run has no line of its own to mark, only the seam below. */

/* A changed line is not a new one, and colouring both the same makes a rewrite
   look like a fresh file. */
.line.changed .gutter {
  background: var(--accent);
}

/* Sits on the seam between two lines rather than beside one of them. */
.gone {
  position: absolute;
  left: 0;
  top: -2px;
  width: 100%;
  height: 4px;
  background: var(--text-faint);
  border-radius: 1px;
  cursor: pointer;
  /* Above the change bar's own hit area, so the seam keeps its clicks. */
  z-index: 2;
}

.gone::after {
  /* The clickable part, wider than the wedge and invisible. */
  content: '';
  position: absolute;
  inset: -3px -4px;
}

.gone:hover,
.gone.shown {
  background: var(--text-dim);
}

/* What used to be there. Anchored to the mark, drawn over the code to its
   right, and never taller than a third of the window — anything longer scrolls
   inside itself rather than pushing the file around. */
.before {
  position: absolute;
  left: 11px;
  z-index: 6;
  display: block;
  min-width: 260px;
  max-width: 62vw;
  max-height: 34vh;
  overflow: auto;
  border-left: 3px solid var(--red-soft);
  border-radius: var(--radius-sm);
  background: var(--bg);
  box-shadow: var(--shadow-pop);
  cursor: auto;
}

/* The old text lands where it belongs against the new: what a line used to say
   sits directly under the line that says it now, and lines that were taken out
   sit above the line they used to sit above. Neither covers the code it is
   there to be compared with. */
.was-at {
  top: calc(100% - 2px);
}

.gone-at {
  bottom: calc(100% - 2px);
}

.before-head {
  display: block;
  position: sticky;
  top: 0;
  padding: 5px 10px;
  font-family: var(--font);
  font-size: 11px;
  font-weight: 600;
  color: var(--text-dim);
  background: var(--surface);
  border-bottom: 1px solid var(--line-soft);
}

.before-body {
  display: block;
  padding: 4px 0;
}

.before-line {
  display: block;
  padding: 0 10px;
  white-space: pre;
}

/* Set as the editor's gutter is: the numbers, the bar, room where the editor
   has its fold chevrons, and a hairline before the code. */
.no {
  flex: none;
  width: 48px;
  padding-right: 4px;
  text-align: right;
  color: var(--text-faint);
  user-select: none;
  cursor: context-menu;
}

/* Never wrapped. Every row is exactly one line tall, because that is what the
   list scrolling this counts in — so a line long enough to wrap drew its
   second half on top of the row below. Long lines run off to the right
   instead, where the hidden gauge above has already made room for them. */
.text {
  flex: 1;
  margin-left: 16px;
  padding-left: 6px;
  padding-right: 16px;
  white-space: pre;
  border-left: 1px solid color-mix(in srgb, var(--line-soft) 55%, transparent);
  background-size: 1px 100%;
  background-repeat: no-repeat;
}
</style>
