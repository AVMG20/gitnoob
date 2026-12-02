<script setup lang="ts">
import { computed } from 'vue'
import ReviewThread from './ReviewThread.vue'
import CommentBox from './CommentBox.vue'
import { useReview } from '~/composables/useReview'
import type { Pending, RFileWithDiff, Thread } from '~/composables/useReview'
import type { DiffLine } from '~/composables/useGit'
import { highlightLine, highlightWhole, languageFor } from '~/composables/useHighlight'
import { renderMarkdown } from '~/composables/useMd'

const props = defineProps<{
  file: RFileWithDiff
}>()

const review = useReview()
const store = review.store

const language = computed(() => languageFor(props.file.path))

function lineClass(origin: string) {
  if (origin === '+') return 'add'
  if (origin === '-') return 'del'
  // Git's "\ No newline at end of file": a remark about the lines around it
  // rather than a line of either file, and drawn as one.
  if (origin === '\\') return 'eof'
  return 'ctx'
}

/**
 * Each hunk coloured as a block, keyed by the line numbers it covers.
 *
 * A review is read against a pull request rather than a checkout, so there is
 * no file on disk to colour from the way the local diff view does. A hunk is
 * the most context there is — but it is far more than a line: a block comment,
 * a string that runs on, and a `<script>` block whose opening tag is inside the
 * hunk all come out right, where one line at a time none of them could.
 *
 * Both sides are coloured, so a `-` line is read as the language too rather
 * than being the one kind of line left plain.
 */
const painted = computed(() => {
  const lang = language.value
  const byNew = new Map<number, string>()
  const byOld = new Map<number, string>()
  if (!lang) return { byNew, byOld }
  for (const hunk of props.file.hunks) {
    const sides = hunk.lines.filter((line) => line.origin !== '\\')
    for (const [pick, into] of [
      [(line: DiffLine) => line.new_lineno, byNew] as const,
      [(line: DiffLine) => line.old_lineno, byOld] as const
    ]) {
      const lines = sides.filter((line) => pick(line) !== null)
      if (!lines.length) continue
      const html = highlightWhole(lines.map((line) => line.content).join('\n'), lang)
      lines.forEach((line, at) => into.set(pick(line)!, html[at] ?? ''))
    }
  }
  return { byNew, byOld }
})

/**
 * The threads standing on a line, either side of it.
 *
 * A remark anchors to the new file's numbering where it has one, and to the
 * old file's where the line it was about has since gone — which is the only
 * place an old-side thread can be drawn at all.
 */
function threadsFor(line: DiffLine): Thread[] {
  const out: Thread[] = []
  if (line.new_lineno !== null) out.push(...review.threadsAt(props.file.path, 'new', line.new_lineno))
  if (line.old_lineno !== null) out.push(...review.threadsAt(props.file.path, 'old', line.old_lineno))
  return out
}

/** The held-back remark standing on this line, when there is one. */
function pendingHere(line: DiffLine): Pending | null {
  const at = line.new_lineno ?? line.old_lineno
  if (at === null) return null
  return review.pendingAt(props.file.path, line.new_lineno !== null ? 'new' : 'old', at)
}

/** Opens a held-back remark back up in the box it was written in. */
function edit(line: DiffLine) {
  const held = pendingHere(line)
  if (!held) return
  store.drafts.lines[draftKey(line)] = held.body
  review.dropPending(held)
  review.beginDraft(held.path, held.line, held.side)
}

/** The "\\ No newline at end of file" remark, which is nobody's line to answer. */
const marker = (line: DiffLine) => line.origin === '\\'

/**
 * A line's text as HTML. The remark is git talking rather than the file, so it
 * is escaped and left alone instead of being coloured as whatever language
 * this is.
 */
const body = (line: DiffLine) => {
  if (marker(line)) return highlightLine(line.content, null)
  const { byNew, byOld } = painted.value
  // A context line is in both; the new side is the one the review is against.
  const found =
    (line.new_lineno !== null ? byNew.get(line.new_lineno) : undefined) ??
    (line.old_lineno !== null ? byOld.get(line.old_lineno) : undefined)
  return found ?? highlightLine(line.content, language.value)
}

function draftHere(line: DiffLine) {
  const draft = store.draft
  if (!draft || draft.path !== props.file.path) return false
  return draft.side === 'new' ? draft.line === line.new_lineno : draft.line === line.old_lineno
}

function begin(line: DiffLine) {
  const at = line.new_lineno ?? line.old_lineno
  if (at === null) return
  review.beginDraft(props.file.path, at, line.new_lineno !== null ? 'new' : 'old')
}

/** The store keeps the open reply box as a number; this is its toggle. */
function toggleReply(id: number) {
  store.replyingTo = store.replyingTo === id ? null : id
}

function locate(thread: Thread) {
  if (!thread.root.path) return
  store.tab = 'files'
  store.selectedPath = thread.root.path
}

/** Where the kept text of this line's half-written remark lives. */
function draftKey(line: DiffLine) {
  const at = line.new_lineno ?? line.old_lineno
  return at === null ? '' : review.lineDraftKey(props.file.path, line.new_lineno !== null ? 'new' : 'old', at)
}
</script>

<template>
  <section class="file" data-testid="review-diff" :data-file="props.file.path">

    <div class="diff" data-code-view>
      <p v-if="props.file.binary || !props.file.hunks.length" class="note dim">
        No text diff for this file.
      </p>

      <template v-else>
        <div v-for="(hunk, index) in props.file.hunks" :key="index" class="hunk">
          <div class="hunk-head mono truncate">{{ hunk.header }}</div>
          <template
            v-for="(line, at) in hunk.lines"
            :key="`${at}:${line.origin}${line.old_lineno}-${line.new_lineno}`"
          >
            <div
              class="diff-line"
              :class="lineClass(line.origin)"
              :data-line="marker(line) ? null : (line.new_lineno ?? line.old_lineno ?? '')"
              :data-side="marker(line) ? null : line.new_lineno !== null ? 'new' : 'old'"
            >
              <span class="no">{{ line.old_lineno ?? '' }}</span>
              <span class="no">{{ line.new_lineno ?? '' }}</span>
              <span class="sign">{{ line.origin === ' ' ? '' : line.origin }}</span>
              <span class="text" v-html="body(line)" />
              <button
                v-if="!marker(line)"
                class="line-add"
                title="Comment on this line"
                @click="begin(line)"
              >
                +
              </button>
            </div>

            <div v-if="draftHere(line)" class="line-extra">
              <CommentBox
                v-model="store.drafts.lines[draftKey(line)]"
                compact
                autofocus
                :busy="store.sending"
                send-label="Add to review"
                second-label="Comment now"
                placeholder="Comment on this line…"
                @update:model-value="review.saveDrafts()"
                @send="review.queueDraft"
                @second="review.sendDraft"
                @cancel="review.cancelDraft"
              />
            </div>

            <!-- Written, and waiting for the verdict that will carry it. -->
            <div v-if="pendingHere(line)" class="line-extra">
              <div class="pending" data-testid="pending-remark">
                <div class="pending-head">
                  <span class="chip">Pending</span>
                  <span class="faint">goes out with your review</span>
                  <span class="grow" />
                  <button class="quiet" title="Edit this remark" @click="edit(line)">Edit</button>
                  <button
                    class="quiet"
                    data-testid="pending-drop"
                    title="Take this remark back"
                    @click="review.dropPending(pendingHere(line)!)"
                  >
                    Discard
                  </button>
                </div>
                <div class="md-body" v-html="renderMarkdown(pendingHere(line)!.body)" />
              </div>
            </div>

            <div v-for="thread in threadsFor(line)" :key="thread.key" class="line-extra">
              <ReviewThread
                :thread="thread"
                :busy="store.sending"
                :reply-to="store.replyingTo"
                @reply="review.reply"
                @toggle-reply="toggleReply"
                @locate="locate"
                @resolve="review.resolveThread"
              />
            </div>
          </template>
        </div>
      </template>
    </div>

</section>
</template>

<style scoped>
.file {
  min-width: 0;
  display: flex;
  flex-direction: column;
}

.note {
  margin: 0;
  padding: 10px 12px;
}

/* Only the diff scrolls sideways, so the head and the threads under a line
   stay put however long a line runs. */
.diff {
  overflow-x: auto;
}

.hunk {
  min-width: 0;
}

.hunk-head {
  position: sticky;
  /* Flush with the top of the patch. The offset here used to clear the file's
     own head; that head is the page's file bar now, and since `.diff` scrolls
     sideways it is also this header's scroll port — so any offset was drawn as
     a gap above the header and the header itself over the first two lines. */
  top: 0;
  z-index: 2;
  padding: 5px 14px;
  color: var(--text-faint);
  background: var(--surface);
  border-top: 1px solid var(--line-soft);
  border-bottom: 1px solid var(--line-soft);
  font-family: var(--code-font);
  font-variant-ligatures: var(--code-ligatures);
  font-size: 11px;
}

.diff-line {
  position: relative;
  display: grid;
  grid-template-columns: 42px 42px 14px minmax(0, 1fr);
  align-items: center;
  width: max-content;
  min-width: 100%;
  height: var(--code-row, 16px);
  font-family: var(--code-font);
  font-variant-ligatures: var(--code-ligatures);
  font-size: var(--code-size, 12px);
  line-height: var(--code-row, 16px);
  white-space: pre;
}

.diff-line .no {
  padding-right: 8px;
  text-align: right;
  color: var(--text-faint);
  user-select: none;
}

.diff-line .sign {
  text-align: center;
  user-select: none;
}

.diff-line .text {
  padding-right: 10px;
  tab-size: 4;
}

.diff-line.add {
  background: var(--success-bg);
}

.diff-line.add .sign {
  color: var(--success-soft);
}

.diff-line.del {
  background: var(--danger-bg);
}

.diff-line.eof,
.diff-line.eof .sign {
  color: var(--text-faint);
  font-style: italic;
}

.diff-line.del .sign {
  color: var(--danger-soft);
}

/* The review's whole gesture: a small blue square with a plus that surfaces on
   the line under the pointer, as a forge draws it. It sits in the gutter, on
   the edge between the line numbers and the code, where the pointer already is
   when you are reading a line by its number. It used to be at the far end of
   the row, which on a wide window was a trip across the screen for every
   comment. Laid over the row rather than given a column of its own, so the
   code does not move sideways to make room for it: centred on the line
   between the second number column (42 + 42) and the sign. */
.line-add {
  position: absolute;
  top: 0;
  left: 75px;
  z-index: 1;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 18px;
  height: 18px;
  border-radius: var(--radius-sm);
  background: var(--accent);
  color: var(--on-accent);
  font-size: 13px;
  font-weight: 600;
  line-height: 1;
  opacity: 0;
  transform: scale(0.8);
  transition: opacity 0.1s, transform 0.1s;
}

.diff-line:hover .line-add {
  opacity: 1;
  transform: scale(1);
}

.line-add:hover {
  background: var(--accent-hover);
}

/* What stands under a line — the threads already there, and the one being
   written — indented to sit under the code column rather than under the
   numbers, and pinned to it when the patch is scrolled sideways. */
.pending {
  padding: 8px 12px;
  border-radius: var(--radius);
  background: var(--warning-bg);
  border: 1px solid var(--warning-line);
}

.pending-head {
  display: flex;
  align-items: center;
  gap: 7px;
  font-size: 11px;
  color: var(--text-faint);
}

.pending-head .grow {
  flex: 1;
}

.pending .chip {
  padding: 1px 6px;
  border-radius: var(--radius-sm);
  background: var(--bg);
  color: var(--warning-soft);
  font-size: 10.5px;
  font-weight: 600;
}

.pending .quiet {
  padding: 2px 8px;
  border-radius: var(--radius-sm);
  color: var(--text-faint);
  font-size: 11px;
}

.pending .quiet:hover {
  color: var(--text);
  background: var(--bg-hover);
}

/* A remark not yet sent, a size down from a comment on the page. */
.pending .md-body {
  font-size: 12px;
}

.pending .md-body :deep(p) {
  margin: 4px 0;
}

.line-extra {
  position: sticky;
  left: 0;
  margin-left: 98px;
  margin-right: 12px;
  max-width: min(760px, calc(100% - 110px));
  margin-top: 6px;
  margin-bottom: 6px;
  padding: 10px 12px;
  border-radius: var(--radius-lg);
  background: var(--bg);
  border: 1px solid var(--line);
  font-family: var(--font);
}
</style>
