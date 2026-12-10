<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from 'vue'
import { imageUrl } from '../utils/platform'

const props = defineProps<{
  path: string
  page: number
  vertical: boolean
  eager: boolean
  showLoading: boolean
  aspect?: number
}>()
const emit = defineEmits<{ loaded: [aspect: number] }>()

const attempt = ref(0)
const status = ref<'loading' | 'ready' | 'failed'>('loading')
const src = computed(() => imageUrl(props.path, attempt.value))
let retryTimer: ReturnType<typeof setTimeout> | undefined

function onLoad(event: Event): void {
  const image = event.target as HTMLImageElement
  status.value = 'ready'
  if (image.naturalWidth && image.naturalHeight) {
    emit('loaded', image.naturalWidth / image.naturalHeight)
  }
}

function onError(): void {
  if (attempt.value % 3 === 2) status.value = 'failed'
  else retryTimer = setTimeout(() => { attempt.value += 1 }, 500)
}

function retry(): void {
  status.value = 'loading'
  attempt.value += 1
}

onBeforeUnmount(() => clearTimeout(retryTimer))
</script>

<template>
  <div
    class="relative min-w-0"
    :class="vertical ? 'w-full bg-neutral-900' : 'h-full flex-1'"
    :style="vertical ? { aspectRatio: String(aspect ?? 1 / 1.42) } : undefined"
  >
    <img
      v-if="status !== 'failed'"
      :src="src"
      :alt="`第 ${page + 1} 页`"
      :loading="eager ? 'eager' : 'lazy'"
      decoding="async"
      draggable="false"
      class="absolute inset-0 size-full select-none object-contain"
      style="object-position: inherit"
      @load="onLoad"
      @error="onError"
    />
    <div
      v-if="status === 'loading' && showLoading"
      class="pointer-events-none absolute inset-0 grid place-items-center"
    >
      <div class="fade-in-delayed">
        <div class="size-5 animate-spin rounded-full border-2 border-white/20 border-t-white/80" />
      </div>
    </div>
    <button
      v-else-if="status === 'failed'"
      class="absolute inset-0 grid place-items-center text-xs text-white/70"
      @click.stop="retry"
    >
      第 {{ page + 1 }} 页加载失败，点击重试
    </button>
  </div>
</template>
