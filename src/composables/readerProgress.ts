import { commands, type ReaderPosition } from '../bindings'

const pending = new Map<number, Promise<void>>()

export async function loadReaderProgress(albumId: number): Promise<ReaderPosition | null> {
  await pending.get(albumId)
  return commands.readerProgress(albumId)
}

export function saveReaderProgress(albumId: number, position: ReaderPosition): Promise<void> {
  const previous = pending.get(albumId) ?? Promise.resolve()
  const next = previous.then(async () => {
    await commands.readerSaveProgress(albumId, position.chapterId, position.page)
  }).catch(() => {})
  pending.set(albumId, next)
  void next.then(() => {
    if (pending.get(albumId) === next) pending.delete(albumId)
  })
  return next
}
