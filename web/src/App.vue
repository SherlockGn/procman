<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { api } from './api'
import ProcessForm from './components/ProcessForm.vue'
import LogPanel from './components/LogPanel.vue'
import type { ProcPayload, ProcView } from './types'

const procs = ref<ProcView[]>([])
const daemon = ref<{ pid: number; cpu: number | null; memory_bytes: number | null } | null>(
  null,
)
const error = ref('')
const notice = ref('')
const showForm = ref(false)
const editing = ref<ProcView | null>(null)
const logTarget = ref<ProcView | null>(null)
let timer: number | undefined

const running = computed(() => procs.value.filter((p) => p.state === 'running').length)

function flash(msg: string) {
  notice.value = msg
  window.setTimeout(() => {
    if (notice.value === msg) notice.value = ''
  }, 2500)
}

async function refresh() {
  try {
    const [list, st] = await Promise.all([api.list(), api.status()])
    procs.value = list
    daemon.value = { pid: st.pid, cpu: st.cpu, memory_bytes: st.memory_bytes }
    error.value = ''
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  }
}

async function act(fn: () => Promise<unknown>, okMsg: string) {
  try {
    await fn()
    flash(okMsg)
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  }
  await refresh()
}

function openCreate() {
  editing.value = null
  showForm.value = true
}

function openEdit(p: ProcView) {
  editing.value = p
  showForm.value = true
}

function reload() {
  window.location.reload()
}

async function save(payload: ProcPayload) {
  showForm.value = false
  if (editing.value) {
    await act(() => api.update(editing.value!.id, payload), 'Saved')
  } else {
    await act(() => api.create(payload), 'Process added')
  }
  editing.value = null
}

function uptime(p: ProcView): string {
  if (p.uptime_secs === null) return '—'
  const s = p.uptime_secs
  if (s < 60) return `${s}s`
  if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`
  return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`
}

function mem(bytes: number): string {
  const mb = bytes / (1024 * 1024)
  if (mb >= 1024) return `${(mb / 1024).toFixed(2)} GB`
  if (mb >= 1) return `${mb.toFixed(1)} MB`
  return `${Math.round(bytes / 1024)} KB`
}

// Detected listening ports first; fall back to the manually configured port.
function procPorts(p: ProcView): number[] {
  if (p.ports && p.ports.length) return p.ports
  return p.port ? [p.port] : []
}

function procUrl(p: ProcView): string {
  const ports = procPorts(p)
  return `http://${window.location.hostname}:${ports[0] ?? p.port}/`
}

onMounted(() => {
  void refresh()
  timer = window.setInterval(() => void refresh(), 5000)
})

onBeforeUnmount(() => {
  if (timer) window.clearInterval(timer)
})
</script>

<template>
  <div class="page">
    <header class="topbar">
      <div class="brand">
        <h1>ProcMan</h1>
        <span class="muted">{{ procs.length }} processes · {{ running }} running</span>
        <span v-if="daemon && daemon.cpu !== null && daemon.memory_bytes !== null" class="muted small">
          daemon cpu {{ daemon.cpu.toFixed(1) }}% · mem {{ mem(daemon.memory_bytes) }}
        </span>
      </div>
      <div class="topbar-actions">
        <button class="btn" @click="reload">Refresh</button>
        <button class="btn primary" @click="openCreate">+ Add process</button>
      </div>
    </header>

    <p v-if="error" class="banner error">{{ error }}</p>
    <p v-if="notice" class="banner ok">{{ notice }}</p>

    <p v-if="!procs.length && !error" class="empty">
      No processes yet. Add one to get started.
    </p>

    <ul class="list">
      <li v-for="p in procs" :key="p.id" class="card">
        <div class="main">
          <div class="title">
            <span class="dot" :class="p.state"></span>
            <a
              v-if="procPorts(p).length"
              class="name-link"
              :href="procUrl(p)"
              target="_blank"
              rel="noopener"
              :title="procUrl(p)"
            >
              <strong>{{ p.name }}</strong>
            </a>
            <strong v-else>{{ p.name }}</strong>
            <span class="kind">{{ p.kind === 'static' ? 'static site' : 'executable' }}</span>
            <span v-if="procPorts(p).length" class="muted small">:{{ procPorts(p).join(', ') }}</span>
            <span class="state" :class="p.state">{{ p.state }}</span>
            <span v-if="p.pid" class="muted small">pid {{ p.pid }}</span>
            <span v-if="p.state === 'running'" class="muted small">up {{ uptime(p) }}</span>
            <span v-if="p.state === 'running' && p.cpu !== null" class="muted small">
              cpu {{ p.cpu.toFixed(1) }}%
            </span>
            <span v-if="p.state === 'running' && p.memory_bytes !== null" class="muted small">
              mem {{ mem(p.memory_bytes) }}
            </span>
            <span v-if="p.state === 'exited' && p.exit_code !== null" class="muted small">
              exit {{ p.exit_code }}
            </span>
          </div>
          <code class="path">{{ p.kind === 'static' ? p.root : p.exe_path }}</code>
          <div v-if="p.args.length" class="meta">
            <span class="muted small">args</span>
            <code>{{ p.args.join(' ') }}</code>
          </div>
          <div v-if="p.envs.length" class="meta">
            <span class="muted small">env</span>
            <code>{{ p.envs.map((e) => `${e.key}=${e.value}`).join('  ') }}</code>
          </div>
          <div v-if="p.error" class="meta error-text">{{ p.error }}</div>
        </div>

        <div class="actions">
          <button
            class="btn small"
            :disabled="p.state === 'running'"
            @click="act(() => api.start(p.id), 'Started')"
          >
            Start
          </button>
          <button
            class="btn small"
            :disabled="p.state !== 'running'"
            @click="act(() => api.stop(p.id), 'Stopped')"
          >
            Stop
          </button>
          <button class="btn small" @click="act(() => api.restart(p.id), 'Restarted')">
            Restart
          </button>
          <button class="btn small ghost" @click="logTarget = p">Logs</button>
          <button class="btn small ghost" @click="openEdit(p)">Edit</button>
          <button
            class="btn small danger"
            @click="act(() => api.remove(p.id), 'Deleted')"
          >
            Delete
          </button>
        </div>
      </li>
    </ul>

    <ProcessForm
      v-if="showForm"
      :proc="editing"
      @save="save"
      @close="showForm = false"
    />

    <LogPanel v-if="logTarget" :proc="logTarget" @close="logTarget = null" />
  </div>
</template>

<style scoped>
.topbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  margin-bottom: 18px;
}
.brand {
  display: flex;
  align-items: baseline;
  gap: 12px;
}
.topbar-actions {
  display: flex;
  gap: 8px;
  align-items: center;
}
h1 {
  margin: 0;
  font-size: 20px;
  letter-spacing: -0.01em;
}
.list {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.card {
  display: flex;
  justify-content: space-between;
  gap: 16px;
  align-items: flex-start;
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 12px 14px;
}
.main {
  min-width: 0;
  flex: 1;
}
.title {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-bottom: 4px;
  flex-wrap: wrap;
}
.name-link {
  color: inherit;
  text-decoration: none;
}
.name-link:hover strong {
  color: var(--accent);
  text-decoration: underline;
}
.path {
  display: block;
  font-size: 11.5px;
  color: var(--muted);
  word-break: break-all;
}
.kind {
  font-size: 10.5px;
  text-transform: uppercase;
  letter-spacing: 0.05em;
  color: var(--fg-dim);
  border: 1px solid var(--border);
  border-radius: 4px;
  padding: 1px 5px;
}
.meta {
  margin-top: 4px;
  font-size: 12px;
  display: flex;
  gap: 6px;
  align-items: baseline;
}
.meta code {
  word-break: break-all;
  color: var(--fg-dim);
}
.actions {
  display: flex;
  gap: 6px;
  flex-wrap: wrap;
  justify-content: flex-end;
}
.dot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: var(--muted);
  display: inline-block;
}
.dot.running {
  background: #3fb950;
}
.dot.exited {
  background: #d29922;
}
.dot.failed {
  background: #f85149;
}
.state {
  font-size: 11px;
  text-transform: uppercase;
  letter-spacing: 0.05em;
  color: var(--muted);
}
.state.running {
  color: #3fb950;
}
.state.failed {
  color: #f85149;
}
.empty {
  color: var(--muted);
  text-align: center;
  padding: 48px 0;
}

/* On phones the action buttons would squeeze the details column to nothing,
   so the card becomes a single vertical stack. */
@media (max-width: 640px) {
  .topbar {
    flex-wrap: wrap;
    gap: 10px;
  }

  .brand {
    flex-wrap: wrap;
    row-gap: 4px;
    width: 100%;
  }

  .topbar-actions {
    width: 100%;
  }

  .topbar-actions .btn {
    flex: 1 1 0;
    width: auto;
  }

  .card {
    flex-direction: column;
    align-items: stretch;
    gap: 10px;
    padding: 12px;
  }

  .title {
    gap: 6px 10px;
  }

  .actions {
    justify-content: flex-start;
    gap: 8px;
  }

  .actions .btn {
    flex: 1 1 auto;
    padding: 9px 10px;
  }

  .path {
    word-break: break-all;
  }
}
</style>
