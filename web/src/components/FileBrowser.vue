<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { api } from '../api'
import type { FsEntry, FsListing } from '../types'

const props = withDefaults(
  defineProps<{
    /** 'file' picks a file, 'dir' picks a folder. */
    mode?: 'file' | 'dir'
  }>(),
  { mode: 'file' },
)

const emit = defineEmits<{ (e: 'select', path: string): void }>()

const listing = ref<FsListing>({ path: '', parent: null, dirs: [], files: [] })
const loading = ref(false)
const error = ref('')

async function load(path: string) {
  loading.value = true
  error.value = ''
  try {
    listing.value = await api.fs(path)
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    loading.value = false
  }
}

function open(entry: FsEntry) {
  if (entry.is_dir) {
    load(entry.path)
  } else {
    emit('select', entry.path)
  }
}

function pickCurrent() {
  if (listing.value.path) emit('select', listing.value.path)
}

onMounted(() => {
  void load('')
})

function up() {
  if (listing.value.parent !== null) load(listing.value.parent)
}
</script>

<template>
  <div class="browser">
    <div class="browser-bar">
      <button class="btn small" @click="up" :disabled="listing.parent === null">Up</button>
      <code class="browser-path">{{ listing.path || 'Drives' }}</code>
      <button
        v-if="mode === 'dir' && listing.path"
        class="btn small primary"
        @click="pickCurrent"
      >
        Select this folder
      </button>
    </div>

    <p v-if="error" class="error-text">{{ error }}</p>

    <ul class="browser-list">
      <li v-for="d in listing.dirs" :key="d.path">
        <button class="link" @click="open(d)">📁 {{ d.name }}</button>
      </li>
      <li v-for="f in listing.files" :key="f.path" v-show="mode === 'file'">
        <button class="link" @click="open(f)">▫ {{ f.name }}</button>
      </li>
    </ul>

    <p v-if="!loading && !listing.dirs.length && !listing.files.length" class="muted">
      Nothing here.
    </p>
  </div>
</template>

<style scoped>
.browser-bar {
  display: flex;
  gap: 8px;
  align-items: center;
  margin-bottom: 8px;
}
.browser-path {
  flex: 1;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 12px;
  color: var(--muted);
}
.browser-list {
  list-style: none;
  margin: 0;
  padding: 0;
  max-height: 320px;
  overflow-y: auto;
}
.browser-list li {
  padding: 1px 0;
}
.link {
  background: none;
  border: none;
  color: var(--fg);
  cursor: pointer;
  padding: 3px 4px;
  width: 100%;
  text-align: left;
  border-radius: 4px;
}
.link:hover {
  background: var(--hover);
}
</style>
