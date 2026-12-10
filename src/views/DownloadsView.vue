<script setup lang="ts">
import { computed, ref } from 'vue'
import { useQuery } from '@tanstack/vue-query'
import { useRouter } from 'vue-router'
import { ArrowDown, ArrowUp } from '@lucide/vue'
import { commands, type Download } from '../bindings'
import PageShell from '../components/PageShell.vue'
import Sheet from '../components/Sheet.vue'
import { toast, toastError } from '../stores/toast'
import { errorMessage } from '../utils/response'

const router = useRouter()
const query = useQuery({
  queryKey: ['downloads'],
  queryFn: () => commands.downloadList(),
  networkMode: 'always',
  refetchOnMount: 'always',
  refetchInterval: ({ state }) => state.data?.some(row => ['queued', 'running'].includes(row.status)) ? 900 : false,
})
const cleanup = useQuery({
  queryKey: ['download-auto-cleanup'],
  queryFn: () => commands.downloadCleanupGet(),
  networkMode: 'always',
  refetchOnMount: 'always',
})

const rows = computed(() => query.data.value ?? [])
const queued = computed(() => rows.value.filter(row => row.status === 'queued'))
const queue = computed(() => [...rows.value.filter(row => row.status === 'running'), ...queued.value])
const readCount = computed(() => rows.value.filter(row => row.status === 'ready' && row.read).length)
const books = computed(() => {
  const groups = new Map<number, Download[]>()
  for (const row of rows.value) {
    if (row.status === 'queued' || row.status === 'running') continue
    const group = groups.get(row.album)
    if (group) group.push(row)
    else groups.set(row.album, [row])
  }
  return Array.from(groups.values())
})

const statusText: Record<string, string> = {
  queued: '等待下载', running: '下载中', paused: '已暂停', failed: '下载失败', ready: '已下载', removing: '待清理',
}
const exportOpen = ref(false)
const exportRows = ref<Download[]>([])
const selected = ref<number[]>([])
const exporting = ref(false)
const busy = ref(false)
const confirmOpen = ref(false)
type Removal = { kind: 'cleanup' } | { kind: 'cancel' | 'delete'; row: Download }
const removal = ref<Removal>()
const removalTitle = computed(() => {
  if (removal.value?.kind === 'cancel') return '取消下载'
  if (removal.value?.kind === 'cleanup') return '清理已读下载'
  return '删除本地下载'
})
const removalDescription = computed(() => {
  const action = removal.value
  if (!action) return ''
  if (action.kind === 'cleanup') return `将删除 ${readCount.value} 个已读章节的本地图片，保留阅读记录。`
  if (action.kind === 'cancel') return `将取消「${action.row.label}」并删除已下载的页面。`
  return `将删除「${action.row.label}」的本地图片，保留阅读记录。`
})

function chooseExport(rows: Download[]) {
  exportRows.value = rows.filter(row => row.status === 'ready')
  selected.value = exportRows.value.map(row => row.chapter)
  exportOpen.value = true
}

async function exportPdf() {
  const first = exportRows.value[0]
  if (!first || exporting.value || !selected.value.length) return
  exporting.value = true
  try {
    if (await commands.downloadExport(first.album, selected.value)) {
      exportOpen.value = false
      toast('PDF 已保存', 'success')
    }
  } catch (error) { toastError(error) }
  finally { exporting.value = false }
}

async function runAction(action: () => Promise<unknown>) {
  if (busy.value) return
  busy.value = true
  try {
    await action()
  } catch (error) {
    toastError(error)
  } finally {
    await query.refetch()
    busy.value = false
  }
}

function resume(row: Download) {
  return runAction(() => commands.downloadStart(
    row.album, row.title, [{ id: row.chapter, label: row.label, position: row.position }],
  ))
}

function pause(row: Download) {
  return runAction(() => commands.downloadPause(row.album, row.chapter))
}

function move(row: Download, earlier: boolean) {
  return runAction(() => commands.downloadMove(row.album, row.chapter, earlier))
}

function toggleCleanup() {
  return runAction(async () => {
    await commands.downloadCleanupSet(!cleanup.data.value)
    await cleanup.refetch()
  })
}

function askRemoval(action: Removal) {
  removal.value = action
  confirmOpen.value = true
}

function confirmRemoval() {
  const action = removal.value
  if (!action) return
  return runAction(async () => {
    // 批量删除可能部分成功，刷新前先关闭确认框。
    confirmOpen.value = false
    if (action.kind === 'cleanup') {
      const count = await commands.downloadCleanupRead()
      toast(count ? `已清理 ${count} 个已读章节` : '暂无已读章节可清理', 'success')
    } else {
      const remove = action.kind === 'cancel' ? commands.downloadCancel : commands.downloadDelete
      await remove(action.row.album, action.row.chapter)
    }
  })
}
</script>

<template>
  <PageShell title="我的下载">
    <div class="min-h-0 flex-1 overflow-y-auto px-4 pb-8">
      <section class="mb-3 rounded-2xl bg-surface p-4">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <label class="flex min-h-10 items-center gap-2 text-sm">
            <input
              type="checkbox"
              :checked="cleanup.data.value ?? false"
              :disabled="busy || cleanup.data.value === undefined"
              @click.prevent="toggleCleanup"
            />
            退出阅读器后自动清理本次已读下载
          </label>
          <button class="btn btn-tint" :disabled="busy || !readCount" @click="askRemoval({ kind: 'cleanup' })">清理已读</button>
        </div>
        <div v-if="cleanup.error.value" class="flex items-center gap-2 text-xs text-muted">
          <p>{{ errorMessage(cleanup.error.value) }}</p>
          <button class="btn btn-tint" @click="cleanup.refetch()">重试读取设置</button>
        </div>
      </section>

      <p v-if="query.isPending.value" class="py-8 text-center text-muted">正在读取下载记录…</p>
      <div v-else-if="query.error.value" class="py-8 text-center">
        <p>{{ errorMessage(query.error.value) }}</p>
        <button class="btn btn-tint mt-2" @click="query.refetch()">重试</button>
      </div>
      <p v-else-if="!rows.length" class="py-8 text-center text-muted">暂无下载，可在漫画详情页选择章节下载。</p>

      <section v-if="queue.length" class="mb-3 rounded-2xl bg-surface p-4">
        <h2 class="font-medium">下载队列</h2>
        <div v-for="row in queue" :key="`${row.album}:${row.chapter}`" class="mt-3 flex flex-wrap items-center gap-2 border-t border-line pt-3">
          <div class="min-w-36 flex-1">
            <p class="break-words">{{ row.title }} · {{ row.label }}</p>
            <p class="text-xs text-muted">{{ statusText[row.status] }} · {{ row.done }} / {{ row.total || '…' }} 页</p>
          </div>
          <div class="flex flex-wrap items-center gap-1">
            <template v-if="row.status === 'queued'">
              <button class="icon-btn disabled:opacity-40" title="提前下载" :aria-label="`提前下载 ${row.label}`" :disabled="busy || row === queued[0]" @click="move(row, true)">
                <ArrowUp :size="16" />
              </button>
              <button class="icon-btn disabled:opacity-40" title="推后下载" :aria-label="`推后下载 ${row.label}`" :disabled="busy || row === queued[queued.length - 1]" @click="move(row, false)">
                <ArrowDown :size="16" />
              </button>
            </template>
            <button class="btn btn-tint" :disabled="busy" @click="pause(row)">暂停</button>
            <button class="btn" :disabled="busy" @click="askRemoval({ kind: 'cancel', row })">取消</button>
          </div>
        </div>
      </section>

      <section v-for="chapters in books" :key="chapters[0]!.album" class="mb-3 rounded-2xl bg-surface p-4">
        <header class="flex items-center gap-2">
          <h2 class="min-w-0 flex-1 break-words font-medium">{{ chapters[0]!.title }}</h2>
          <button class="btn btn-tint" :disabled="exporting || !chapters.some(row => row.status === 'ready')" @click="chooseExport(chapters)">导出 PDF</button>
        </header>
        <div v-for="row in chapters" :key="row.chapter" class="mt-3 flex flex-wrap items-center gap-2 border-t border-line pt-3">
          <div class="min-w-36 flex-1">
            <p class="break-words">{{ row.label }}</p>
            <p class="text-xs text-muted">
              {{ statusText[row.status] }} · {{ row.done }} / {{ row.total || '…' }} 页<span v-if="row.read"> · 已读</span>
            </p>
            <p v-if="row.error" class="break-words text-xs text-muted">{{ row.error }}</p>
          </div>
          <div class="flex flex-wrap items-center gap-1">
            <template v-if="row.status === 'ready'">
              <button class="btn btn-tint" :disabled="busy" @click="router.push({ path: '/reader/' + row.album + '/' + row.chapter, query: { offline: '1' } })">阅读</button>
              <button class="btn" :disabled="busy" @click="askRemoval({ kind: 'delete', row })">删除</button>
            </template>
            <template v-else-if="row.status === 'failed' || row.status === 'paused'">
              <button class="btn btn-tint" :disabled="busy" @click="resume(row)">继续下载</button>
              <button class="btn" :disabled="busy" @click="askRemoval({ kind: 'cancel', row })">取消</button>
            </template>
            <button v-else-if="row.status === 'removing'" class="btn btn-tint" :disabled="busy" @click="runAction(() => commands.downloadDelete(row.album, row.chapter))">重试删除</button>
          </div>
        </div>
      </section>
    </div>
    <template #overlay>
      <Sheet v-model="exportOpen" title="选择导出章节">
        <label v-for="row in exportRows" :key="row.chapter" class="flex items-center gap-3 py-2">
          <input v-model="selected" type="checkbox" :value="row.chapter" />{{ row.label }}
        </label>
        <button class="btn btn-primary mt-3 w-full" :disabled="exporting || !selected.length" @click="exportPdf">
          {{ exporting ? '正在导出…' : '保存 PDF' }}
        </button>
      </Sheet>
      <Sheet v-model="confirmOpen" centered :title="removalTitle" :description="removalDescription">
        <div class="mt-4 flex justify-end gap-2">
          <button class="btn btn-tint" @click="confirmOpen = false">返回</button>
          <button class="btn btn-danger" :disabled="busy" @click="confirmRemoval">确认{{ removalTitle }}</button>
        </div>
      </Sheet>
    </template>
  </PageShell>
</template>
