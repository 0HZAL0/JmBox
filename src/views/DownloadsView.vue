<script setup lang="ts">
import { computed, ref } from 'vue'
import { useQuery } from '@tanstack/vue-query'
import { useRouter } from 'vue-router'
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
const books = computed(() => {
  const groups = new Map<number, Download[]>()
  for (const row of query.data.value ?? []) {
    const group = groups.get(row.album)
    if (group) group.push(row)
    else groups.set(row.album, [row])
  }
  return Array.from(groups.values())
})
const statusText: Record<string, string> = {
  queued: '等待下载', running: '下载中', paused: '已中断', failed: '下载失败', ready: '已下载',
}
const exportOpen = ref(false)
const exportRows = ref<Download[]>([])
const selected = ref<number[]>([])
const exporting = ref(false)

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
async function resume(row: Download) {
  try {
    await commands.downloadStart(row.album, row.title, [{ id: row.chapter, label: row.label, position: row.position }])
    await query.refetch()
  } catch (error) { toastError(error) }
}
</script>

<template>
  <PageShell title="我的下载">
    <div class="min-h-0 flex-1 overflow-y-auto px-4 pb-8">
      <p v-if="query.isPending.value" class="py-8 text-center text-muted">正在读取下载记录…</p>
      <div v-else-if="query.error.value" class="py-8 text-center">
        <p>{{ errorMessage(query.error.value) }}</p>
        <button class="btn btn-tint mt-2" @click="query.refetch()">重试</button>
      </div>
      <p v-else-if="!books.length" class="py-8 text-center text-muted">暂无下载，可在漫画详情页选择章节下载。</p>
      <section v-for="rows in books" :key="rows[0]!.album" class="mb-3 rounded-2xl bg-surface p-4">
        <header class="flex items-center gap-2">
          <h2 class="min-w-0 flex-1 font-medium">{{ rows[0]!.title }}</h2>
          <button class="btn btn-tint" :disabled="exporting || !rows.some(row => row.status === 'ready')" @click="chooseExport(rows)">导出 PDF</button>
        </header>
        <div v-for="row in rows" :key="row.chapter" class="mt-3 flex items-center gap-3 border-t border-line pt-3">
          <div class="min-w-0 flex-1">
            <p>{{ row.label }}</p>
            <p class="text-xs text-muted">{{ statusText[row.status] }} · {{ row.done }} / {{ row.total || '…' }} 页</p>
            <p v-if="row.error" class="break-words text-xs text-muted">{{ row.error }}</p>
          </div>
          <button v-if="row.status === 'ready'" class="btn btn-tint" @click="router.push({ path: '/reader/' + row.album + '/' + row.chapter, query: { offline: '1' } })">阅读</button>
          <button v-else-if="row.status === 'failed' || row.status === 'paused'" class="btn btn-tint" @click="resume(row)">继续下载</button>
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
    </template>
  </PageShell>
</template>
