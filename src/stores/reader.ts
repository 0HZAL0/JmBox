import { useStorage } from '@vueuse/core'

export type ReaderMode = 'scroll' | 'single' | 'spread' | 'single-rtl' | 'spread-rtl'

export const readerMode = useStorage<ReaderMode>('jm.reader.mode', 'scroll')
