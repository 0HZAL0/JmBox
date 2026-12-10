<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, reactive, ref, shallowRef, useTemplateRef, watch } from 'vue'
import { useQuery, useQueryClient } from '@tanstack/vue-query'
import { useEventListener } from '@vueuse/core'
import { useRoute, useRouter } from 'vue-router'
import { Bookmark, ChevronLeft, ChevronRight, Download, List, Settings2 } from '@lucide/vue'

import { commands, type Chapter, type Download as DownloadRecord, type ReaderPosition } from '../bindings'
import { loadReaderProgress, saveReaderProgress } from '../composables/readerProgress'
import { runBackHandlers, useBackIntercept } from '../composables/useBackHandler'
import { goBack } from '../router'
import { readerMode } from '../stores/reader'
import { toast, toastError } from '../stores/toast'
import { errorMessage } from '../utils/response'
import ReaderPage from '../components/ReaderPage.vue'
import Sheet from '../components/Sheet.vue'

const route = useRoute()
const router = useRouter()
const queryClient = useQueryClient()
const scroller = useTemplateRef<HTMLElement>('scroller')
const catalogList = useTemplateRef<HTMLElement>('catalogList')

interface ReaderSource { albumId: number; offline: boolean }
interface ChapterRequest extends ReaderSource { chapterId: number; page?: number }
interface Edge { loading: boolean; error: string }
type Direction = -1 | 1
type Layout = 'scroll' | 'single' | 'spread'
const layouts: { value: Layout; label: string }[] = [
  { value: 'scroll', label: '竖向滚动' },
  { value: 'single', label: '单页' },
  { value: 'spread', label: '双页' },
]
const layout = computed<Layout>(() => readerMode.value.startsWith('spread') ? 'spread'
  : readerMode.value.startsWith('single') ? 'single' : 'scroll')
const rtl = computed(() => readerMode.value.endsWith('-rtl'))
const vertical = computed(() => layout.value === 'scroll')
const spread = computed(() => layout.value === 'spread')

function chooseLayout(next: Layout): void {
  if (next === 'scroll') readerMode.value = 'scroll'
  else readerMode.value = rtl.value ? (next === 'single' ? 'single-rtl' : 'spread-rtl') : next
}

function chooseDirection(fromRight: boolean): void {
  if (layout.value === 'single') readerMode.value = fromRight ? 'single-rtl' : 'single'
  if (layout.value === 'spread') readerMode.value = fromRight ? 'spread-rtl' : 'spread'
}

const source = shallowRef<ReaderSource>({ albumId: Number(route.params.albumId), offline: route.query.offline === '1' })
const request = shallowRef<ChapterRequest>()
const sections = shallowRef<Chapter[]>([])
const directory = shallowRef<Chapter['series']>([])
const downloads = shallowRef<DownloadRecord[]>([])
const position = ref<ReaderPosition | null>(null)
const chapter = computed(() => sections.value.find(item => item.id === position.value?.chapterId))
const chapterIndex = computed(() => directory.value.findIndex(item => item.id === chapter.value?.id))
const pageCount = computed(() => chapter.value?.images.length ?? 0)
const pending = ref(true)
const loadError = ref('')
const edges = reactive<Record<Direction, Edge>>({
  '-1': { loading: false, error: '' },
  '1': { loading: false, error: '' },
})
let generation = 0

async function getChapter(state: ReaderSource, id: number, rows: DownloadRecord[]): Promise<Chapter> {
  if (!state.offline) {
    return queryClient.fetchQuery({
      queryKey: ['chapter', state.albumId, id, false],
      queryFn: () => commands.chapterGet(id),
      staleTime: 5 * 60_000,
      networkMode: 'always',
    })
  }
  const row = rows.find(item => item.chapter === id && item.status === 'ready')
  if (!row) throw new Error('该章节尚未下载完成')
  return {
    id, scrambleId: 0,
    series: rows.filter(item => item.status === 'ready')
      .map(item => ({ id: item.chapter, name: item.label, sort: String(item.position) })),
    images: Array.from({ length: row.total }, (_, index) => String(index)),
  }
}

const ownLocations = new Set<string>()
async function updateLocation(value: ReaderPosition): Promise<void> {
  if (route.name !== 'reader' || Number(route.params.albumId) !== source.value.albumId
    || (route.query.offline === '1') !== source.value.offline
    || (Number(route.params.chapterId) === value.chapterId && route.query.page === undefined)) return
  const to = {
    name: 'reader',
    params: { albumId: source.value.albumId, chapterId: value.chapterId },
    query: source.value.offline ? { offline: '1' } : {},
  }
  const path = router.resolve(to).fullPath
  ownLocations.add(path)
  try {
    await router.replace(to)
  } finally {
    ownLocations.delete(path)
  }
}

let progressTimer: ReturnType<typeof setTimeout> | undefined
let queuedProgress: { albumId: number; position: ReaderPosition } | undefined

function flushProgress(): void {
  clearTimeout(progressTimer)
  const record = queuedProgress
  queuedProgress = undefined
  if (!record) return
  void saveReaderProgress(record.albumId, record.position).then(() => {
    void queryClient.invalidateQueries({ queryKey: ['progress', record.albumId] })
  })
}

function recordPosition(value: ReaderPosition): void {
  if (position.value?.chapterId === value.chapterId && position.value.page === value.page) return
  position.value = value
  if (!chapter.value?.images.length) {
    void updateLocation(value)
    return
  }
  queuedProgress = { albumId: source.value.albumId, position: value }
  clearTimeout(progressTimer)
  progressTimer = setTimeout(() => {
    flushProgress()
    void updateLocation(value)
  }, 180)
}

async function openChapter(target: ChapterRequest, resume = false): Promise<void> {
  flushProgress()
  const token = ++generation
  request.value = target
  source.value = { albumId: target.albumId, offline: target.offline }
  pending.value = true
  loadError.value = ''
  sections.value = []
  position.value = null
  ignoredScrollTop = null
  for (const edge of Object.values(edges)) {
    edge.loading = false
    edge.error = ''
  }
  try {
    const rows = target.offline
      ? (await commands.downloadList()).filter(item => item.album === target.albumId).sort((a, b) => a.position - b.position)
      : []
    const [data, saved] = await Promise.all([
      getChapter(target, target.chapterId, rows),
      resume && target.page === undefined ? loadReaderProgress(target.albumId).catch(() => null) : null,
    ])
    if (token !== generation) return
    downloads.value = rows
    directory.value = data.series
    sections.value = [data]
    pending.value = false
    const start = target.page ?? (saved?.chapterId === data.id ? saved.page : 0)
    await jump(data, start)
  } catch (error) {
    if (token !== generation) return
    pending.value = false
    loadError.value = errorMessage(error)
  }
}

function adjacent(edge: Chapter, direction: Direction): number | undefined {
  const index = directory.value.findIndex(item => item.id === edge.id)
  const target = index < 0 ? undefined : directory.value[index + direction]
  if (!target || !source.value.offline) return target?.id
  const currentDownload = downloads.value.find(item => item.chapter === edge.id)
  return currentDownload && Number(target.sort) === currentDownload.position + direction ? target.id : undefined
}

let ignoredScrollTop: number | null = null

async function extend(direction: Direction, retry = false): Promise<void> {
  const edge = direction === 1 ? sections.value[sections.value.length - 1] : sections.value[0]
  const id = edge ? adjacent(edge, direction) : undefined
  const state = edges[direction]
  if (!vertical.value || id === undefined || state.loading || (!retry && state.error)) return
  const token = generation
  state.loading = true
  state.error = ''
  try {
    const data = await getChapter(source.value, id, downloads.value)
    if (token !== generation || !vertical.value) return
    const root = scroller.value
    const anchor = root?.querySelector<HTMLElement>('[data-reader-chapter]')
    const before = anchor?.offsetTop ?? 0
    if (direction === -1) {
      if (root) root.style.overflowAnchor = 'none'
      sections.value = [data, ...sections.value]
    } else sections.value = [...sections.value, data]
    await nextTick()
    if (!root) return
    root.style.overflowAnchor = ''
    if (token !== generation || !vertical.value) return
    if (direction === -1 && anchor) {
      // 保留原章节的可视位置，插入前一话时不跳动。
      root.scrollTop += anchor.offsetTop - before
      ignoredScrollTop = root.scrollTop
    }
    if (direction === 1 && !data.images.length) scheduleScroll(false)
  } catch (error) {
    if (token === generation) state.error = errorMessage(error)
  } finally {
    if (token === generation) state.loading = false
  }
}

const pageElements = shallowRef<HTMLElement[]>([])
watch([vertical, sections, pending], () => {
  pageElements.value = Array.from(scroller.value?.querySelectorAll<HTMLElement>('[data-reader-page]') ?? [])
}, { flush: 'post' })

async function align(value: ReaderPosition): Promise<void> {
  await nextTick()
  const root = scroller.value
  if (!root || !vertical.value || position.value?.chapterId !== value.chapterId || position.value.page !== value.page) return
  const target = root.querySelector<HTMLElement>('[data-reader-chapter="' + value.chapterId + '"] [data-reader-page="' + value.page + '"]')
  if (!target) return
  root.scrollTop = target.offsetTop - Math.max(0, (root.clientHeight - target.offsetHeight) / 2)
  ignoredScrollTop = root.scrollTop
  checkEdges(root)
}

async function jump(data: Chapter, page: number, byReading = false): Promise<void> {
  const value = { chapterId: data.id, page: Math.max(0, Math.min(page, data.images.length - 1)) }
  recordPosition(value)
  if (byReading) markLastPage(data, value.page)
  if (vertical.value && data.images.length) await align(value)
}

function checkEdges(root: HTMLElement): void {
  const margin = root.clientHeight * 1.25
  const last = pageElements.value[pageElements.value.length - 1]
  if (root.scrollTop + root.clientHeight + margin >= (last ? last.offsetTop + last.offsetHeight : root.scrollHeight)) {
    void extend(1)
  }
  const first = sections.value[0]
  const current = position.value
  // 页面上方插入前一话只会在已读到这一话的开头时发生。
  if (root.scrollTop <= margin && current && first?.id === current.chapterId && current.page < 2) void extend(-1)
}

let scrollFrame = 0
let userScroll = false
let lastScrollInput = -Infinity

function noteScrollInput(): void {
  if (vertical.value) lastScrollInput = performance.now()
}

function scheduleScroll(fromScroll: boolean): void {
  userScroll ||= fromScroll
  if (scrollFrame) return
  scrollFrame = requestAnimationFrame(() => {
    scrollFrame = 0
    const interacted = userScroll
    userScroll = false
    const root = scroller.value
    if (!root || !vertical.value || !pageElements.value.length || pending.value) return
    const skipPosition = !interacted || ignoredScrollTop !== null && Math.abs(root.scrollTop - ignoredScrollTop) < 1
    ignoredScrollTop = null
    if (!skipPosition) readPosition(root)
    checkEdges(root)
  })
}

function readPosition(root: HTMLElement): void {
  const center = root.scrollTop + root.clientHeight / 2
  const pages = pageElements.value
  let low = 0
  let high = pages.length - 1
  while (low < high) {
    const middle = Math.floor((low + high) / 2)
    const element = pages[middle]!
    if (element.offsetTop + element.offsetHeight <= center) low = middle + 1
    else high = middle
  }
  const page = pages[low]
  if (!page) return
  const id = Number(page.closest<HTMLElement>('[data-reader-chapter]')?.dataset.readerChapter)
  const data = sections.value.find(item => item.id === id)
  if (!data) return
  const index = Number(page.dataset.readerPage)
  const byReading = performance.now() - lastScrollInput < 1500
  if (position.value?.chapterId !== id || position.value.page !== index) {
    recordPosition({ chapterId: id, page: index })
  }
  if (byReading) markLastPage(data, index)
}

const aspects = reactive(new Map<string, number>())
const eligible = new Set<string>()
const completed = new Map<number, Set<number>>()

function pageKey(id: number, page: number): string {
  return source.value.albumId + '/' + id + '/' + page
}

function markLastPage(data: Chapter, page: number): void {
  const last = data.images.length - 1
  const endOfSpread = spread.value && page % 2 === 0 && page + 1 === last
  if (last < 0 || (page !== last && !endOfSpread)) return
  const key = pageKey(data.id, last)
  eligible.add(key)
  if (aspects.has(key)) complete(data.id)
}

function complete(id: number): void {
  const album = source.value.albumId
  const chapters = completed.get(album) ?? new Set<number>()
  chapters.add(id)
  completed.set(album, chapters)
}

function onPageLoad(data: Chapter, page: number, aspect: number): void {
  const key = pageKey(data.id, page)
  aspects.set(key, Math.max(0.05, Math.min(aspect, 20)))
  if (page === data.images.length - 1 && eligible.has(key) && position.value?.chapterId === data.id
    && (position.value.page === page || spread.value && position.value.page === page - 1 && page % 2 === 1)) complete(data.id)
  if (vertical.value) scheduleScroll(false)
}

function imagePath(data: Chapter, page: number): string {
  return source.value.offline ? ['offline', source.value.albumId, data.id, page].join('/')
    : ['photo', data.scrambleId, data.id, data.images[page]].join('/')
}

const prefetched = new Set<string>()
watch([position, chapter], () => {
  const data = chapter.value
  const current = position.value
  if (!data || !current || source.value.offline) return
  const names = data.images.slice(Math.max(0, current.page - 2), current.page + 6)
    .filter((name, index) => index + Math.max(0, current.page - 2) !== current.page && !prefetched.has(data.id + '/' + name))
  if (!names.length) return
  for (const name of names) prefetched.add(data.id + '/' + name)
  void commands.photoPrefetch(data.scrambleId, data.id, names).catch(() => {
    for (const name of names) prefetched.delete(data.id + '/' + name)
  })
})

watch(vertical, (scrolling) => {
  if (scrolling && position.value) void align(position.value)
})

watch(
  () => [route.name, route.params.albumId, route.params.chapterId, route.query.offline, route.query.page] as const,
  ([name, album, id, offline, page]) => {
    if (name !== 'reader' || ownLocations.has(route.fullPath)) return
    const number = Number(page)
    const requested = typeof page === 'string' && Number.isSafeInteger(number) && number > 0 ? number - 1 : undefined
    void openChapter({ albumId: Number(album), chapterId: Number(id), offline: offline === '1', page: requested }, true)
  },
  { immediate: true },
)

const controls = ref(true)
const sheet = ref<'catalog' | 'mode' | 'actions' | null>(null)
const catalog = computed({ get: () => sheet.value === 'catalog', set: (open) => { sheet.value = open ? 'catalog' : null } })
const modes = computed({ get: () => sheet.value === 'mode', set: (open) => { sheet.value = open ? 'mode' : null } })
const actions = computed({ get: () => sheet.value === 'actions', set: (open) => { sheet.value = open ? 'actions' : null } })

useBackIntercept(() => sheet.value !== null, () => {
  sheet.value = null
  return true
})

watch(catalog, async (open) => {
  if (!open) return
  await nextTick()
  await new Promise<void>(resolve => requestAnimationFrame(() => resolve()))
  const box = catalogList.value
  const active = box?.querySelector<HTMLElement>('[aria-current]')
  if (box && active) box.scrollTop += active.getBoundingClientRect().top - box.getBoundingClientRect().top
    - (box.clientHeight - active.offsetHeight) / 2
})

const draft = ref<number | null>(null)
const displayPage = computed(() => Math.min(draft.value ?? position.value?.page ?? 0, Math.max(0, pageCount.value - 1)))
const visiblePages = computed(() => {
  if (!position.value || vertical.value || !pageCount.value) return []
  const page = position.value.page
  if (!spread.value) return [page]
  const first = page - page % 2
  return first + 1 < pageCount.value ? [first, first + 1] : [first]
})
const percent = computed(() => {
  const visible = visiblePages.value
  const page = draft.value ?? visible[visible.length - 1] ?? displayPage.value
  return pageCount.value ? Math.floor((page + 1) * 100 / pageCount.value) : 0
})

function seek(event: Event, commit: boolean): void {
  const value = Number((event.target as HTMLInputElement).value)
  draft.value = commit ? null : value
  if (commit && chapter.value) void jump(chapter.value, value)
}

function selectChapter(id: number, page = 0, byReading = false): void {
  sheet.value = null
  draft.value = null
  const existing = sections.value.find(item => item.id === id)
  if (existing) void jump(existing, page, byReading)
  else void openChapter({ ...source.value, chapterId: id, page }).then(() => {
    if (byReading && chapter.value?.id === id && position.value) markLastPage(chapter.value, position.value.page)
  })
}

function turnChapter(index: number): void {
  const target = directory.value[index]
  if (target) selectChapter(target.id)
}

function turnPage(direction: Direction): void {
  const data = chapter.value
  const current = position.value
  if (!data || !current || !pageCount.value) return
  if (direction === 1) markLastPage(data, current.page)
  const offset = spread.value ? current.page - current.page % 2 + 2 * direction : current.page + direction
  if (offset >= 0 && offset < pageCount.value) {
    void jump(data, offset, true)
    return
  }
  if (vertical.value) {
    const target = adjacent(data, direction)
    const next = sections.value.find(item => item.id === target)
    if (next?.images.length) void jump(next, direction === 1 ? 0 : next.images.length - 1, true)
    else void extend(direction)
    return
  }
  const target = directory.value[chapterIndex.value + direction]
  if (target) selectChapter(target.id, direction === 1 ? 0 : Number.MAX_SAFE_INTEGER, direction === 1)
}

function turnPhysical(side: Direction): void {
  turnPage(rtl.value ? (side === -1 ? 1 : -1) : side)
}

function onTap(event: MouseEvent): void {
  const rect = scroller.value?.getBoundingClientRect()
  if (!rect || event.defaultPrevented) return
  const x = (event.clientX - rect.left) / rect.width
  const y = (event.clientY - rect.top) / rect.height
  if (vertical.value) {
    if (x >= 0.25 && x <= 0.75 && y >= 0.25 && y <= 0.75) controls.value = !controls.value
  } else if (x < 0.25) turnPhysical(-1)
  else if (x > 0.75) turnPhysical(1)
  else controls.value = !controls.value
}

let touchStart: Touch | undefined
function onTouchStart(event: TouchEvent): void {
  touchStart = !vertical.value && event.touches.length === 1 ? event.touches[0] : undefined
}

function onTouchEnd(event: TouchEvent): void {
  const start = touchStart
  touchStart = undefined
  const end = event.changedTouches[0]
  if (!start || !end || vertical.value) return
  const dx = end.clientX - start.clientX
  const dy = end.clientY - start.clientY
  if (Math.abs(dx) < 45 || Math.abs(dx) <= Math.abs(dy) * 1.5) return
  event.preventDefault()
  turnPhysical(dx < 0 ? 1 : -1)
}

useEventListener(window, 'keydown', (event) => {
  if (event.defaultPrevented || route.name !== 'reader') return
  if (event.key === 'Escape') {
    if (!runBackHandlers()) goBack()
    event.preventDefault()
    return
  }
  if (sheet.value || (event.target instanceof HTMLElement && event.target.matches('input'))) return
  if (event.key === 'ArrowRight' || event.key === 'ArrowLeft') {
    turnPhysical(event.key === 'ArrowRight' ? 1 : -1)
    event.preventDefault()
  }
})

const bookmarks = useQuery({
  queryKey: computed(() => ['reader-bookmarks', source.value.albumId]),
  queryFn: () => commands.readerBookmarks(source.value.albumId),
  networkMode: 'always',
})
const actionPage = ref(0)
const actionChapter = ref<number>()
const selectedPages = ref<number[]>([])
const bookmarkBusy = ref(false)
const saveBusy = ref(false)

function hasBookmark(id: number, page: number): boolean {
  return bookmarks.data.value?.some(item => item.chapterId === id && item.page === page) ?? false
}

function openActions(): void {
  const value = position.value
  if (!value) return
  actionChapter.value = value.chapterId
  actionPage.value = value.page
  selectedPages.value = visiblePages.value.length ? visiblePages.value : [value.page]
  actions.value = true
}

async function toggleBookmark(): Promise<void> {
  const chapterId = actionChapter.value
  if (chapterId === undefined || bookmarkBusy.value || bookmarks.isPending.value || bookmarks.error.value) return
  const id = source.value.albumId
  const page = actionPage.value
  const next = !hasBookmark(chapterId, page)
  bookmarkBusy.value = true
  try {
    await commands.readerSetBookmark(id, chapterId, page, next)
    queryClient.setQueryData<ReaderPosition[]>(['reader-bookmarks', id], (items = []) =>
      next ? [...items, { chapterId, page }] : items.filter(item => item.chapterId !== chapterId || item.page !== page),
    )
    void queryClient.invalidateQueries({ queryKey: ['reader-bookmarks', id] })
    toast(next ? '已添加书签' : '已移除书签', 'success')
  } catch (error) {
    toastError(error)
  } finally {
    bookmarkBusy.value = false
  }
}

async function savePage(): Promise<void> {
  if (actionChapter.value === undefined || saveBusy.value) return
  saveBusy.value = true
  try {
    if (await commands.readerSavePage(source.value.albumId, actionChapter.value, actionPage.value, source.value.offline)) {
      toast('图片已保存', 'success')
    }
  } catch (error) {
    toastError(error)
  } finally {
    saveBusy.value = false
  }
}

function bookmarkLabel(item: ReaderPosition): string {
  const index = directory.value.findIndex(chapter => chapter.id === item.chapterId)
  return (directory.value[index]?.name || (index < 0 ? 'JM' + item.chapterId : '第 ' + (index + 1) + ' 话'))
    + ' · 第 ' + (item.page + 1) + ' 页'
}

function finishReading(): void {
  flushProgress()
  for (const [album, ids] of completed) {
    void Promise.allSettled(Array.from(ids, id => commands.downloadMarkRead(album, id)))
      .then(() => queryClient.invalidateQueries({ queryKey: ['downloads'] }))
  }
  completed.clear()
}

useEventListener(window, 'pagehide', (event) => {
  if (!event.persisted) finishReading()
})

onBeforeUnmount(() => {
  generation += 1
  cancelAnimationFrame(scrollFrame)
  finishReading()
})
</script>

<template>
  <div class="fixed inset-0 z-30 bg-neutral-950 text-white">
    <div
      ref="scroller"
      class="relative h-full overscroll-contain"
      :class="vertical ? 'overflow-y-auto' : 'touch-pan-y overflow-hidden'"
      @scroll.passive="scheduleScroll(true)"
      @wheel.passive="noteScrollInput"
      @touchmove.passive="noteScrollInput"
      @pointerdown.passive="noteScrollInput"
      @click="onTap"
      @touchstart.passive="onTouchStart"
      @touchend="onTouchEnd"
    >
      <div v-if="pending" class="grid h-full place-items-center" role="status" aria-label="加载中">
        <div class="size-6 animate-spin rounded-full border-2 border-white/20 border-t-white" />
      </div>

      <div v-else-if="loadError" class="grid h-full place-items-center px-8 text-center text-sm text-white/70">
        <div class="flex flex-col items-center gap-3">
          <span>{{ loadError }}</span>
          <button v-if="request" class="rounded-full bg-white/15 px-4 py-2" @click.stop="openChapter(request, true)">重试</button>
        </div>
      </div>

      <p v-else-if="!pageCount && sections.length === 1" class="grid h-full place-items-center text-sm text-white/70">
        本章没有可阅读的图片
      </p>

      <div v-else-if="vertical" class="mx-auto w-full max-w-3xl">
        <button
          v-if="edges[-1].error"
          class="w-full px-4 py-6 text-sm text-white/70"
          @click.stop="extend(-1, true)"
        >
          上一话加载失败，点击重试
        </button>
        <section v-for="data in sections" :key="data.id" :data-reader-chapter="data.id">
          <ReaderPage
            v-for="(_, page) in data.images"
            :key="page"
            :data-reader-page="page"
            :path="imagePath(data, page)"
            :page="page"
            vertical
            :eager="position?.chapterId === data.id && Math.abs(page - position.page) < 2"
            :show-loading="position?.chapterId === data.id && Math.abs(page - position.page) < 3"
            :aspect="aspects.get(pageKey(data.id, page))"
            @loaded="onPageLoad(data, page, $event)"
          />
        </section>
        <button
          v-if="edges[1].error"
          class="w-full px-4 py-6 text-sm text-white/70"
          @click.stop="extend(1, true)"
        >
          下一话加载失败，点击重试
        </button>
        <div v-else-if="edges[1].loading" class="grid h-16 place-items-center" role="status" aria-label="正在加载下一话">
          <div class="size-5 animate-spin rounded-full border-2 border-white/20 border-t-white/80" />
        </div>
        <div class="h-[50dvh]" aria-hidden="true" />
      </div>

      <div v-else-if="chapter" class="flex h-full w-full items-center" :class="{ 'flex-row-reverse': rtl }">
        <ReaderPage
          v-for="(page, index) in visiblePages"
          :key="pageKey(chapter.id, page)"
          :path="imagePath(chapter, page)"
          :page="page"
          :vertical="false"
          eager
          show-loading
          :style="{ objectPosition: visiblePages.length < 2 ? 'center' : (index === 0) !== rtl ? 'right center' : 'left center' }"
          @loaded="onPageLoad(chapter!, page, $event)"
        />
      </div>
    </div>

    <div v-show="controls" class="pointer-events-none absolute inset-0">
      <header
        class="pointer-events-auto absolute inset-x-0 top-0 flex items-center gap-1 bg-black/70 px-2 pb-2"
        :style="{ paddingTop: 'var(--jm-safe-top)' }"
      >
        <button class="grid size-10 shrink-0 place-items-center rounded-full" aria-label="返回" @click="goBack()">
          <ChevronLeft :size="22" />
        </button>
        <div class="min-w-0 flex-1">
          <p class="truncate text-sm">{{ chapterIndex >= 0 ? '第 ' + (chapterIndex + 1) + ' / ' + directory.length + ' 话' : '阅读器' }}</p>
          <p class="truncate text-xs text-white/60">{{ directory[chapterIndex]?.name }}</p>
        </div>
        <button
          v-if="position && pageCount"
          class="grid size-10 shrink-0 place-items-center rounded-full"
          aria-label="本页书签与保存图片"
          title="本页书签与保存图片"
          @click="openActions"
        >
          <Bookmark :size="20" :fill="hasBookmark(position.chapterId, position.page) ? 'currentColor' : 'none'" />
        </button>
        <button class="grid size-10 shrink-0 place-items-center rounded-full" aria-label="阅读模式" title="阅读模式" @click="modes = true">
          <Settings2 :size="20" />
        </button>
      </header>

      <footer class="pointer-events-auto absolute inset-x-0 bottom-0 bg-black/70 px-6 pt-2 pb-[calc(8px+var(--jm-safe-bottom))]">
        <div v-if="pageCount" class="flex justify-between text-xs text-white/60">
          <span>{{ visiblePages.length > 1 && draft === null ? (visiblePages[0]! + 1) + '–' + (visiblePages[1]! + 1) : displayPage + 1 }} / {{ pageCount }}</span>
          <span>{{ percent }}%</span>
        </div>
        <input
          v-if="pageCount > 1"
          class="my-1 w-full accent-white"
          type="range"
          aria-label="跳转页码"
          min="0"
          :max="pageCount - 1"
          :value="displayPage"
          :dir="rtl ? 'rtl' : 'ltr'"
          @input="seek($event, false)"
          @change="seek($event, true)"
        />

        <div class="grid grid-cols-3 items-center" :dir="rtl ? 'rtl' : 'ltr'">
          <button
            class="grid size-10 place-items-center justify-self-center rounded-full disabled:opacity-30"
            :disabled="pending || chapterIndex <= 0"
            aria-label="上一话"
            @click="turnChapter(chapterIndex - 1)"
          >
            <ChevronRight v-if="rtl" :size="24" />
            <ChevronLeft v-else :size="24" />
          </button>
          <button class="flex items-center justify-self-center gap-1 rounded-full px-3 py-2 text-xs" @click="catalog = true">
            <List :size="18" />目录
          </button>
          <button
            class="grid size-10 place-items-center justify-self-center rounded-full disabled:opacity-30"
            :disabled="pending || chapterIndex < 0 || chapterIndex >= directory.length - 1"
            aria-label="下一话"
            @click="turnChapter(chapterIndex + 1)"
          >
            <ChevronLeft v-if="rtl" :size="24" />
            <ChevronRight v-else :size="24" />
          </button>
        </div>
      </footer>
    </div>

    <Sheet v-model="catalog" title="目录">
      <div ref="catalogList" class="mt-2 flex max-h-[40vh] flex-col gap-0.5 overflow-y-auto">
        <button
          v-for="(item, index) in directory"
          :key="item.id"
          :aria-current="index === chapterIndex ? 'true' : undefined"
          class="shrink-0 truncate rounded-lg px-3 py-2.5 text-left text-sm"
          :class="index === chapterIndex ? 'bg-primary text-primary-fg' : 'text-fg'"
          @click="selectChapter(item.id)"
        >
          {{ item.name || '第 ' + (index + 1) + ' 话' }}
        </button>
      </div>
      <section class="mt-3 border-t border-line pt-3">
        <h3 class="text-sm font-medium text-fg">书签</h3>
        <p v-if="bookmarks.error.value" class="mt-2 text-sm text-muted">
          书签加载失败 <button class="text-primary" @click="bookmarks.refetch()">重试</button>
        </p>
        <p v-else-if="!bookmarks.data.value?.length" class="mt-2 text-sm text-muted">
          {{ bookmarks.isPending.value ? '加载中…' : '暂无书签' }}
        </p>
        <div v-else class="mt-1 flex max-h-[24vh] flex-col overflow-y-auto">
          <button
            v-for="item in bookmarks.data.value"
            :key="item.chapterId + '/' + item.page"
            class="rounded-lg px-3 py-2 text-left text-sm text-fg disabled:text-muted"
            :disabled="source.offline && !directory.some(chapter => chapter.id === item.chapterId)"
            @click="selectChapter(item.chapterId, item.page)"
          >
            {{ bookmarkLabel(item) }}
            <span v-if="source.offline && !directory.some(chapter => chapter.id === item.chapterId)">（未下载）</span>
          </button>
        </div>
      </section>
    </Sheet>

    <Sheet v-model="modes" title="阅读模式">
      <div class="mt-3 flex gap-2" role="group" aria-label="页面布局">
        <button
          v-for="item in layouts"
          :key="item.value"
          class="btn flex-1"
          :class="layout === item.value ? 'btn-primary' : 'btn-tint'"
          :aria-pressed="layout === item.value"
          @click="chooseLayout(item.value)"
        >
          {{ item.label }}
        </button>
      </div>
      <div v-if="!vertical" class="mt-4">
        <p class="text-sm text-muted">翻页方向</p>
        <div class="mt-2 flex gap-2" role="group" aria-label="翻页方向">
          <button class="btn flex-1" :class="rtl ? 'btn-tint' : 'btn-primary'" :aria-pressed="!rtl" @click="chooseDirection(false)">从左到右</button>
          <button class="btn flex-1" :class="rtl ? 'btn-primary' : 'btn-tint'" :aria-pressed="rtl" @click="chooseDirection(true)">从右到左</button>
        </div>
      </div>
    </Sheet>

    <Sheet v-model="actions" title="页面操作">
      <div class="mt-3 flex gap-2" role="group" aria-label="选择页码">
        <button
          v-for="page in selectedPages"
          :key="page"
          class="btn"
          :class="actionPage === page && selectedPages.length > 1 ? 'btn-primary' : 'btn-tint'"
          :aria-pressed="actionPage === page"
          :disabled="bookmarkBusy || saveBusy || selectedPages.length === 1"
          @click="actionPage = page"
        >
          <Bookmark v-if="actionChapter !== undefined && hasBookmark(actionChapter, page)" :size="14" fill="currentColor" />
          第 {{ page + 1 }} 页
        </button>
      </div>
      <div v-if="actionChapter !== undefined" class="mt-3 grid grid-cols-2 gap-2">
        <button
          class="btn btn-tint"
          :disabled="bookmarkBusy || bookmarks.isPending.value || Boolean(bookmarks.error.value)"
          @click="toggleBookmark"
        >
          <Bookmark :size="16" />
          {{ hasBookmark(actionChapter, actionPage) ? '移除书签' : '添加书签' }}
        </button>
        <button class="btn btn-tint" :disabled="saveBusy" @click="savePage">
          <Download :size="16" />{{ saveBusy ? '正在保存…' : '保存图片' }}
        </button>
      </div>
      <p v-if="bookmarks.error.value" class="mt-2 text-sm text-muted">
        书签加载失败 <button class="text-primary" @click="bookmarks.refetch()">重试</button>
      </p>
    </Sheet>
  </div>
</template>
