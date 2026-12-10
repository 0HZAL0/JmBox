<script setup lang="ts">
import { ref } from 'vue'
import { useQueryClient } from '@tanstack/vue-query'
import { Download, Upload } from '@lucide/vue'

import { commands, type BackupCounts } from '../bindings'
import { readerMode } from '../stores/reader'
import { autoCheckin } from '../stores/settings'
import { themeMode } from '../stores/theme'
import { toast, toastError } from '../stores/toast'

const queryClient = useQueryClient()
const busy = ref(false)
const result = ref<{ action: string; counts: BackupCounts }>()

async function exportBackup(): Promise<void> {
  busy.value = true
  result.value = undefined
  try {
    const counts = await commands.backupExport({
      theme: themeMode.value,
      readerMode: readerMode.value,
      autoCheckin: autoCheckin.value,
    })
    if (counts) {
      result.value = { action: '已导出', counts }
      toast('本地备份已导出', 'success')
    }
  } catch (error) {
    toastError(error)
  } finally {
    busy.value = false
  }
}

async function importBackup(): Promise<void> {
  busy.value = true
  result.value = undefined
  try {
    const restored = await commands.backupImport()
    if (!restored) return

    themeMode.value = restored.settings.theme
    readerMode.value = restored.settings.readerMode
    autoCheckin.value = restored.settings.autoCheckin

    const queryKeys = ['bookshelf', 'bookshelf-contains', 'history', 'progress', 'reader-bookmarks']
    await Promise.all(queryKeys.map((key) => queryClient.invalidateQueries({ queryKey: [key] })))
    result.value = { action: '已合并', counts: restored.counts }
    toast('本地备份已恢复', 'success')
  } catch (error) {
    toastError(error)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <section aria-labelledby="backup-heading" :aria-busy="busy">
    <h2 id="backup-heading" class="section-title mt-5 mb-2">本地备份</h2>
    <div class="overflow-hidden rounded-2xl bg-surface">
      <button class="menu-row disabled:opacity-50" :disabled="busy" @click="exportBackup">
        <Download :size="18" class="text-muted" />
        <span class="flex-1 text-left">
          <span class="block">导出 JSON 备份</span>
          <span class="block text-xs text-muted">保存书架、阅读历史、页级进度、页书签和可迁移设置</span>
        </span>
      </button>
      <button class="menu-row border-t border-line disabled:opacity-50" :disabled="busy" @click="importBackup">
        <Upload :size="18" class="text-muted" />
        <span class="flex-1 text-left">
          <span class="block">从 JSON 恢复</span>
          <span class="block text-xs text-muted">合并记录，保留较新的阅读进度，应用备份中的设置</span>
        </span>
      </button>
    </div>
    <p class="mt-2 px-1 text-xs text-muted">
      可迁移设置包括主题、阅读模式和自动签到。
    </p>
    <p v-if="result" role="status" class="mt-2 px-1 text-xs text-muted">
      {{ result.action }} {{ result.counts.bookshelf }} 条书架、{{ result.counts.history }} 条阅读历史、
      {{ result.counts.progress }} 条阅读进度、{{ result.counts.bookmarks }} 个页书签
    </p>
  </section>
</template>
