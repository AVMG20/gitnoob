<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import type { Mark } from '~/composables/useCode'

/**
 * Where the changes are in the whole file, drawn beside the scrollbar.
 *
 * The gutter marks tell you what a line is once you have scrolled to it; this
 * says where to scroll.
 *
 * Handed the marks rather than reading them off the page. It used to find them
 * with a `querySelectorAll` over the rendered rows, which was neat while every
 * line of the file was drawn and became wrong the moment only the ones on
 * screen were: a strip that can only mark what you are already looking at has
 * nothing to say. They come from the same model the rows are drawn from, so the
 * two cannot disagree.
 */
const props = defineProps<{
  container: HTMLElement | null
  /** Every change in the file, in fractions of its height. */
  marks: Mark[]
  /**
   * The one mark being worked on, drawn brighter and wider than the rest.
   *
   * The resolver walks from conflict to conflict, and the strip is the only
   * thing on screen that can say where that is in the file as a whole.
   */
  active?: number | null
  /** What the strip is pointing at, for the tooltip. */
  hint?: string
  /**
   * The height the marks are fractions of, when it is not the box's whole
   * scroll height: the editor leaves room under the last line to scroll it up
   * to the top, and that room is not part of the file.
   */
  extent?: number
}>()

const view = ref({ top: 0, height: 1 })
const strip = ref<HTMLElement | null>(null)

/**
 * The box's scroll extent, read when it changes rather than on every scroll.
 *
 * `scrollHeight` and `clientHeight` both force the layout the scroll just
 * invalidated to be computed again, and the rows are laid out at `max-content`
 * width, so computing it is not cheap. Neither can change without the box
 * resizing or its content being replaced, and both come back through here.
 */
let metrics = { height: 0, view: 0 }
let tracking = false
let observer: ResizeObserver | null = null

function remeasure() {
  const box = props.container
  if (!box) {
    metrics = { height: 0, view: 0 }
    return
  }
  metrics = { height: props.extent || box.scrollHeight, view: box.clientHeight }
  track()
}

/** Which slice of the file is on screen, so the strip says where you are. */
function track() {
  const box = props.container
  if (!box || !metrics.height) return
  const height = Math.min(1, metrics.view / metrics.height)
  view.value = {
    // Past the end of the file (the editor scrolls its last line to the
    // top) the window stops at the bottom of the strip.
    top: Math.min(box.scrollTop / metrics.height, 1 - height),
    height
  }
}

/** Scroll events outrun frames; the strip only has to be right once a frame. */
function onScroll() {
  if (tracking) return
  tracking = true
  requestAnimationFrame(() => {
    tracking = false
    track()
  })
}

/** A click anywhere on the strip goes to that part of the file. */
function jump(event: MouseEvent) {
  const box = props.container
  const rect = strip.value?.getBoundingClientRect()
  if (!box || !rect) return
  const at = (event.clientY - rect.top) / rect.height
  box.scrollTo({ top: at * (props.extent || box.scrollHeight) - box.clientHeight / 2, behavior: 'smooth' })
}

const style = (mark: Mark) => ({
  top: `${mark.top * 100}%`,
  // Anything less than a couple of pixels is invisible, and a one-line change
  // is exactly the one worth finding.
  height: `max(2.5px, ${mark.height * 100}%)`
})

const anything = computed(() => props.marks.length > 0)

function watchBox(box: HTMLElement | null, old?: HTMLElement | null) {
  old?.removeEventListener('scroll', onScroll)
  observer?.disconnect()
  observer = null
  if (!box) return
  box.addEventListener('scroll', onScroll, { passive: true })
  observer = new ResizeObserver(remeasure)
  observer.observe(box)
  remeasure()
}

watch(() => props.container, (box, old) => watchBox(box, old))
// The rows are placed from the model, so the height follows the marks changing.
watch(() => props.marks, () => requestAnimationFrame(remeasure))
watch(() => props.extent, () => remeasure())

onMounted(() => watchBox(props.container))
onBeforeUnmount(() => {
  props.container?.removeEventListener('scroll', onScroll)
  observer?.disconnect()
})
</script>

<template>
  <div
    ref="strip"
    class="ruler"
    :class="{ bare: !anything }"
    :title="props.hint ?? 'Where the changes are — click to go there'"
    @click="jump"
  >
    <span class="view" :style="{ top: `${view.top * 100}%`, height: `${view.height * 100}%` }" />
    <span
      v-for="(mark, index) in props.marks"
      :key="index"
      class="mark"
      :class="[mark.kind, { now: index === props.active }]"
      :style="style(mark)"
    />
  </div>
</template>

<style scoped>
.ruler {
  position: relative;
  flex: none;
  width: 12px;
  cursor: pointer;
  border-left: 1px solid var(--line);
}

/* Nothing to point at: the strip stays as a plain edge rather than a control
   that does nothing. */
.ruler.bare {
  cursor: default;
}

.mark {
  position: absolute;
  left: 3px;
  right: 3px;
  min-height: 2px;
  border-radius: 1px;
}

.mark.added {
  background: var(--green);
}

.mark.changed {
  background: var(--accent);
}

.mark.removed {
  background: var(--red);
}

.mark.gone {
  background: var(--text-faint);
}

/* The editor's: find hits and the other uses of the name under the caret on
   the right half, so a change under them still shows on the left; the caret
   as a thin line across. */
.mark.find,
.mark.findNow,
.mark.occurrence {
  left: auto;
  right: 2px;
  width: 4px;
}

.mark.find {
  background: var(--warning);
  opacity: 0.75;
}

.mark.findNow {
  background: var(--warning);
  right: 1px;
  width: 6px;
}

.mark.occurrence {
  background: var(--info);
  opacity: 0.85;
}

.mark.caret {
  left: 1px;
  right: 1px;
  min-height: 2px;
  height: 2px !important;
  background: var(--text-dim);
}

/* The resolver's three: still to look at, decided, and set to be dropped. */
.mark.open {
  background: var(--amber);
}

.mark.settled {
  background: var(--green);
}

.mark.dropped {
  background: var(--red);
}

/* The one being worked on: the full width of the strip, and outlined so it
   reads as the current place even where it sits among a run of its neighbours. */
.mark.now {
  left: 1px;
  right: 1px;
  box-shadow: 0 0 0 1.5px var(--text);
}

/* Where you are now, drawn behind the marks so it never hides one. */
.view {
  position: absolute;
  left: 0;
  right: 0;
  min-height: 6px;
  background: var(--bg-raised);
  border-radius: 3px;
}
</style>
