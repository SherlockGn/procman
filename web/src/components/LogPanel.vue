<script setup lang="ts">
import { nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { api } from '../api'
import type { ProcView } from '../types'

const props = defineProps<{ proc: ProcView | null }>()
const emit = defineEmits<{ (e: 'close'): void }>()

const lines = ref<string[]>([])
const follow = ref(true)
const body = ref<HTMLElement | null>(null)
let source: EventSource | null = null

async function loadAll() {
  if (!props.proc) return
  const res = await api.logs(props.proc.id, 1000)
  lines.value = res.lines
  await nextTick()
  scrollToEnd()
}

function scrollToEnd() {
  if (follow.value && body.value) {
    body.value.scrollTop = body.value.scrollHeight
  }
}

function connect() {
  disconnect()
  if (!props.proc) return
  lines.value = []
  source = new EventSource(api.logStreamUrl(props.proc.id, false))
  source.onmessage = (ev) => {
    lines.value.push(ev.data)
    if (lines.value.length > 5000) lines.value.splice(0, lines.value.length - 5000)
    void nextTick().then(scrollToEnd)
  }
  source.onerror = () => {
    /* EventSource reconnects on its own */
  }
}

function disconnect() {
  source?.close()
  source = null
}

async function clear() {
  if (!props.proc) return
  await api.clearLogs(props.proc.id)
  lines.value = []
}

watch(() => props.proc?.id, () => {
  void loadAll()
  connect()
})

onMounted(() => {
  void loadAll()
  connect()
})

onBeforeUnmount(disconnect)
</script>

<template>
  <div class="drawer" v-if="proc">
    <header>
      <div>
        <h3>{{ proc.name }}</h3>
        <code class="path">{{ proc.exe_path }}</code>
      </div>
      <button class="btn small ghost" @click="$emit('close')">✕</button>
    </header>

    <div class="toolbar">
      <label class="check">
        <input type="checkbox" v-model="follow" />
        <span>Follow</span>
      </label>
      <button class="btn small" @click="clear">Clear log</button>
      <span class="muted count">{{ lines.length }} lines</span>
    </div>

    <pre class="log" ref="body">{{ lines.join('\n') }}</pre>
  </div>
</template>

<style scoped>
.drawer {
  position: fixed;
  top: 0;
  right: 0;
  bottom: 0;
  width: min(720px, 92vw);
  background: var(--panel);
  border-left: 1px solid var(--border);
  display: flex;
  flex-direction: column;
  z-index: 40;
  box-shadow: -12px 0 32px rgba(0, 0, 0, 0.35);
}
header {
  display: flex;
  justify-content: space-between;
  align-items: flex-start;
  gap: 12px;
  padding: 14px 16px;
  border-bottom: 1px solid var(--border);
}
h3 {
  margin: 0 0 4px;
  font-size: 15px;
}
.path {
  font-size: 11px;
  color: var(--muted);
  word-break: break-all;
}
.toolbar {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 8px 16px;
  border-bottom: 1px solid var(--border);
}
.count {
  margin-left: auto;
  font-size: 12px;
}
.log {
  flex: 1;
  margin: 0;
  padding: 12px 16px;
  overflow: auto;
  font-family: var(--mono);
  font-size: 12px;
  line-height: 1.55;
  white-space: pre-wrap;
  word-break: break-all;
  color: var(--fg-dim);
}

@media (max-width: 640px) {
  .drawer {
    width: 100vw;
  }

  header {
    padding: 12px 14px;
  }

  .toolbar {
    padding: 8px 14px;
    gap: 10px;
    flex-wrap: wrap;
  }

  .log {
    padding: 10px 14px;
    font-size: 11.5px;
  }
}
</style>
