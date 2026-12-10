<script setup lang="ts">
import { computed, reactive, ref } from 'vue'
import { useQuery, useQueryClient } from '@tanstack/vue-query'
import { useRoute, useRouter } from 'vue-router'
import { Bookmark, Download, Eye, Heart, Pencil, Play, RotateCcw, Star } from '@lucide/vue'

import { commands, type AlbumDetail, type CommentInfo } from '../bindings'
import { choice, usePageState } from '../composables/usePageState'
import { compactCount, formatDate } from '../utils/format'
import { expectOk } from '../utils/response'
import { imageUrl } from '../utils/platform'
import { ensureLoggedIn, isLoggedIn, loginVisible } from '../stores/session'
import { toast, toastError } from '../stores/toast'
import AsyncState from '../components/AsyncState.vue'
import CommentsTab from '../components/CommentsTab.vue'
import PageShell from '../components/PageShell.vue'
import ScrollPane from '../components/ScrollPane.vue'
import Sheet from '../components/Sheet.vue'

const downloadOpen = ref(false)
const selected = ref<number[]>([])
const submitting = ref(false)

function openDownload() {
  selected.value = chapters.value.map(item => item.id)
  if (selected.value.length === 1) void submitDownload()
  else downloadOpen.value = true
}

async function submitDownload() {
  const info = album.value
  if (!info || submitting.value || !selected.value.length) return
  submitting.value = true
  try {
    const items = info.series.map((item, position) => ({ id: item.id, label: item.name, position }))
    await commands.downloadStart(info.id, info.name, items.filter(item => selected.value.includes(item.id)))
    downloadOpen.value = false
    toast('可在「我的下载」查看进度', 'success')
  } catch (error) { toastError(error) }
  finally { submitting.value = false }
}

const route = useRoute()
const router = useRouter()
const queryClient = useQueryClient()

const albumId = computed(() => Number(route.params.id))

const albumQuery = useQuery({
  queryKey: computed(() => ['album', albumId.value]),
  queryFn: () => commands.albumGet(albumId.value),
  staleTime: 5 * 60_000,
})
const progressQuery = useQuery({
  queryKey: computed(() => ['progress', albumId.value]),
  queryFn: () => commands.progressGet(albumId.value),
})
const shelfQuery = useQuery({
  queryKey: computed(() => ['bookshelf-contains', albumId.value]),
  queryFn: () => commands.bookshelfContains(albumId.value),
})

const album = computed(() => albumQuery.data.value)
const chapters = computed(() => album.value?.series ?? [])
const onShelf = computed(() => shelfQuery.data.value === true)

type TabKey = 'intro' | 'chapters' | 'comments'

// 当前标签进 URL，返回后仍在原标签，也可直接分享到某一栏。
const tab = usePageState({
  tab: choice<TabKey>('intro', ['intro', 'chapters', 'comments']),
}).field('tab')
const tabs = computed<{ key: TabKey; label: string }[]>(() => [
  { key: 'intro', label: '介绍' },
  { key: 'chapters', label: `目录 ${chapters.value.length}` },
  { key: 'comments', label: `评论 ${album.value?.commentTotal ?? 0}` },
])

const resumeChapter = computed(() => {
  const saved = progressQuery.data.value
  if (saved === null || saved === undefined) return null
  return chapters.value.some((chapter) => chapter.id === saved) ? saved : null
})

function patch(changes: Partial<AlbumDetail>): void {
  queryClient.setQueryData<AlbumDetail>(['album', albumId.value], (old) => (old ? { ...old, ...changes } : old))
}

function read(chapterId: number, page?: number): void {
  const info = album.value
  if (!info) return
  void commands
    .historyAdd({ id: info.id, name: info.name, author: info.author.join(' ') })
    .then(() => queryClient.invalidateQueries({ queryKey: ['history'] }))
    .catch(() => {})
  void router.push({
    name: 'reader',
    params: { albumId: info.id, chapterId },
    query: page === undefined ? undefined : { page },
  })
}

function startReading(): void {
  const info = album.value
  if (!info || chapters.value.length === 0) return
  read(resumeChapter.value ?? chapters.value[0].id)
}

function restartReading(): void {
  const firstChapter = chapters.value[0]
  if (firstChapter) read(firstChapter.id, 1)
}

// ---- 动作条 ----

const busy = reactive({ like: false, favorite: false, shelf: false })

/** 统一处理防重、登录与错误提示。 */
async function run(key: keyof typeof busy, task: () => Promise<void>, needLogin = true): Promise<void> {
  if (busy[key]) return
  if (needLogin && !(await ensureLoggedIn())) return
  busy[key] = true
  try {
    await task()
  } catch (error) {
    toastError(error)
  } finally {
    busy[key] = false
  }
}

function like(): Promise<void> {
  const info = album.value
  if (!info || info.liked) return Promise.resolve()
  return run('like', async () => {
    expectOk(await commands.likeAlbum(info.id))
    patch({ liked: true, likes: info.likes + 1 })
  })
}

function toggleFavorite(): Promise<void> {
  const info = album.value
  if (!info) return Promise.resolve()
  return run('favorite', async () => {
    const result = expectOk(await commands.favoriteToggle(info.id))
    if (result.action === null) throw new Error(result.msg || '收藏失败')
    patch({ isFavorite: result.action === 'add' })
    toast(result.msg || (result.action === 'add' ? '已收藏' : '已取消收藏'), 'success')
  })
}

// 书架是本地数据，无需登录。
function toggleShelf(): Promise<void> {
  const info = album.value
  if (!info) return Promise.resolve()
  const next = !onShelf.value
  return run(
    'shelf',
    async () => {
      if (next) await commands.bookshelfAdd({ id: info.id, name: info.name, author: info.author.join(' ') })
      else await commands.bookshelfRemove([info.id])
      queryClient.setQueryData(['bookshelf-contains', info.id], next)
      await queryClient.invalidateQueries({ queryKey: ['bookshelf'] })
      toast(next ? '已加入书架' : '已移出书架', 'success')
    },
    false,
  )
}

// ---- 评论 ----

const commentOpen = ref(false)
const commentText = ref('')
const replyTo = ref<CommentInfo | null>(null)
const posting = ref(false)

function openComment(target: CommentInfo | null = null): void {
  if (!isLoggedIn.value) {
    loginVisible.value = true
    return
  }
  replyTo.value = target
  commentText.value = ''
  commentOpen.value = true
}

async function postComment(): Promise<void> {
  const info = album.value
  const text = commentText.value.trim()
  if (!info || !text || posting.value) return
  posting.value = true
  try {
    const result = expectOk(await commands.commentPost(info.id, text, replyTo.value?.cid ?? null))
    await queryClient.invalidateQueries({ queryKey: ['comments', info.id] })
    patch({ commentTotal: info.commentTotal + 1 })
    toast(result.msg || '已发表', 'success')
    commentOpen.value = false
  } catch (error) {
    toastError(error)
  } finally {
    posting.value = false
  }
}
</script>

<template>
  <PageShell :title="album?.name ?? '详情'">
    <AsyncState :pending="albumQuery.isPending.value" :error="albumQuery.error.value" @retry="albumQuery.refetch()">
      <div v-if="album" class="flex min-h-0 flex-1 flex-col">
        <div class="shrink-0 px-4">
          <div class="flex gap-4">
            <img
              :src="imageUrl(`cover/${album.id}`)"
              alt=""
              class="aspect-3/4 w-28 shrink-0 rounded-xl bg-surface-2 object-cover"
            />
            <div class="flex min-w-0 flex-1 flex-col gap-1.5 pt-1 text-sm">
              <p class="flex gap-2">
                <span class="w-12 shrink-0 text-muted">车号</span>
                <span>JM{{ album.id }}</span>
              </p>
              <p class="flex gap-2">
                <span class="w-12 shrink-0 text-muted">作者</span>
                <span class="flex min-w-0 flex-1 flex-wrap gap-x-2 gap-y-0.5">
                  <button
                    v-for="author in album.author"
                    :key="author"
                    class="text-primary"
                    @click="router.push({ path: '/search', query: { q: author } })"
                  >
                    {{ author }}
                  </button>
                  <span v-if="album.author.length === 0" class="text-muted">未知作者</span>
                </span>
              </p>
              <p class="flex gap-2">
                <span class="w-12 shrink-0 text-muted">章节</span>
                <span>{{ chapters.length }} 话</span>
              </p>
              <p class="flex gap-2">
                <span class="w-12 shrink-0 text-muted">页数</span>
                <span>{{ album.totalPhotos }} 页</span>
              </p>
              <p class="flex gap-2">
                <span class="w-12 shrink-0 text-muted">更新</span>
                <span>{{ formatDate(album.addtime) }}</span>
              </p>
            </div>
          </div>

          <div class="mt-3 flex items-stretch gap-1">
            <div class="flex flex-1 flex-col items-center gap-1 py-1 text-[11px] text-muted">
              <Eye :size="20" />
              {{ compactCount(album.totalViews) }}
            </div>
            <button
              class="flex flex-1 flex-col items-center gap-1 py-1 text-[11px]"
              :class="album.liked ? 'text-primary' : 'text-muted'"
              :disabled="album.liked || busy.like"
              @click="like"
            >
              <Heart :size="20" :fill="album.liked ? 'currentColor' : 'none'" />
              {{ compactCount(album.likes) }}
            </button>
            <button
              class="flex flex-1 flex-col items-center gap-1 py-1 text-[11px]"
              :class="album.isFavorite ? 'text-primary' : 'text-muted'"
              :disabled="busy.favorite"
              @click="toggleFavorite"
            >
              <Star :size="20" :fill="album.isFavorite ? 'currentColor' : 'none'" />
              {{ album.isFavorite ? '已收藏' : '收藏' }}
            </button>
            <button class="flex flex-1 flex-col items-center gap-1 py-1 text-[11px] text-muted"
              :disabled="submitting || !chapters.length" @click="openDownload">
              <Download :size="20" />下载
            </button>
            <button
              class="flex flex-1 flex-col items-center gap-1 py-1 text-[11px]"
              :class="onShelf ? 'text-primary' : 'text-muted'"
              :disabled="busy.shelf"
              @click="toggleShelf"
            >
              <Bookmark :size="20" :fill="onShelf ? 'currentColor' : 'none'" />
              {{ onShelf ? '在书架' : '书架' }}
            </button>
          </div>

          <div class="mt-2 flex gap-1 rounded-xl bg-surface p-1">
            <button
              v-for="item in tabs"
              :key="item.key"
              class="flex-1 rounded-lg py-1.5 text-sm"
              :class="tab === item.key ? 'bg-surface-2 font-medium text-fg' : 'text-muted'"
              @click="tab = item.key"
            >
              {{ item.label }}
            </button>
          </div>
        </div>

        <div class="mt-2 flex min-h-0 flex-1 flex-col">
          <ScrollPane v-if="tab === 'intro'" :storage-key="`${route.path}:intro`" class="px-4 pb-18">
            <h2 class="text-sm font-medium">简介</h2>
            <p class="mt-1.5 text-sm leading-relaxed whitespace-pre-wrap">
              {{ album.description || '暂无简介' }}
            </p>
            <template v-if="album.tags.length > 0">
              <h2 class="mt-4 text-sm font-medium">标签</h2>
              <div class="mt-2 flex flex-wrap gap-2">
                <button
                  v-for="tag in album.tags"
                  :key="tag"
                  class="chip text-fg"
                  @click="router.push({ path: '/search', query: { q: tag } })"
                >
                  {{ tag }}
                </button>
              </div>
            </template>
          </ScrollPane>

          <ScrollPane v-else-if="tab === 'chapters'" :storage-key="`${route.path}:chapters`" class="px-4 pt-4 pb-18">
            <div class="jm-grid">
              <button
                v-for="chapter in chapters"
                :key="chapter.id"
                class="truncate rounded-lg px-2 py-2.5 text-center text-sm"
                :class="chapter.id === resumeChapter ? 'bg-primary text-primary-fg' : 'bg-surface-2 text-fg'"
                @click="read(chapter.id)"
              >
                {{ chapter.name }}
              </button>
            </div>
          </ScrollPane>

          <CommentsTab v-else :album-id="album.id" @reply="openComment" />
        </div>

        <div class="absolute right-4 bottom-[calc(16px+env(safe-area-inset-bottom))] flex items-center gap-2">
          <button
            v-if="tab !== 'comments' && resumeChapter !== null"
            class="flex h-12 items-center gap-2 rounded-2xl bg-surface-2 px-4 text-sm font-medium text-fg shadow-lg"
            @click="restartReading"
          >
            <RotateCcw :size="18" />
            从头开始
          </button>
          <button
            class="flex h-12 items-center gap-2 rounded-2xl bg-primary px-5 text-sm font-medium text-primary-fg shadow-lg"
            @click="tab === 'comments' ? openComment(null) : startReading()"
          >
            <Pencil v-if="tab === 'comments'" :size="18" />
            <Play v-else :size="18" />
            {{ tab === 'comments' ? '发表评论' : resumeChapter !== null ? '继续阅读' : '开始阅读' }}
          </button>
        </div>
      </div>
    </AsyncState>

    <template #overlay>
      <Sheet v-model="downloadOpen" title="选择下载章节">
        <button class="btn btn-tint my-2" @click="selected = selected.length === chapters.length ? [] : chapters.map(c => c.id)">
          {{ selected.length === chapters.length ? '取消全选' : '全选' }}
        </button>
        <label v-for="item in chapters" :key="item.id" class="flex items-center gap-3 py-2">
          <input v-model="selected" type="checkbox" :value="item.id" />{{ item.name }}
        </label>
        <button class="btn btn-primary mt-3 w-full" :disabled="submitting || !selected.length" @click="submitDownload">
          下载所选章节（{{ selected.length }}）
        </button>
      </Sheet>
      <Sheet
        v-model="commentOpen"
        :title="replyTo ? `回复 ${replyTo.username}` : '发表评论'"
        :description="replyTo ? replyTo.content.slice(0, 60) : undefined"
      >
        <form class="mt-3 flex flex-col gap-3" @submit.prevent="postComment">
          <textarea
            v-model="commentText"
            class="field min-h-24 resize-none"
            :placeholder="replyTo ? `回复 ${replyTo.username}…` : '说点什么…'"
          />
          <button class="btn btn-primary" type="submit" :disabled="posting || !commentText.trim()">
            {{ posting ? '发送中…' : '发送' }}
          </button>
        </form>
      </Sheet>
    </template>
  </PageShell>
</template>
