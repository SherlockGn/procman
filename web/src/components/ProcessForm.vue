<script setup lang="ts">
import { ref, watch } from 'vue'
import FileBrowser from './FileBrowser.vue'
import type { EnvVar, ProcPayload, ProcView } from '../types'

const props = defineProps<{ proc: ProcView | null }>()
const emit = defineEmits<{
  (e: 'save', payload: ProcPayload): void
  (e: 'close'): void
}>()

const kind = ref<'exe' | 'static'>('exe')
const name = ref('')
const exePath = ref('')
const root = ref('')
const port = ref('')
const portError = ref('')
const args = ref<string[]>([])
const envs = ref<EnvVar[]>([])
const cwd = ref('')
const autoRestart = ref(false)
const showBrowser = ref(false)

watch(
  () => props.proc,
  (p) => {
    kind.value = p?.kind ?? 'exe'
    name.value = p?.name ?? ''
    exePath.value = p?.exe_path ?? ''
    root.value = p?.root ?? ''
    port.value = p?.port != null ? String(p.port) : ''
    portError.value = ''
    args.value = p ? [...p.args] : []
    envs.value = p ? p.envs.map((e) => ({ ...e })) : []
    cwd.value = p?.cwd ?? ''
    autoRestart.value = p?.auto_restart ?? false
  },
  { immediate: true },
)

function addArg() {
  args.value.push('')
}
function removeArg(i: number) {
  args.value.splice(i, 1)
}
function addEnv() {
  envs.value.push({ key: '', value: '' })
}
function removeEnv(i: number) {
  envs.value.splice(i, 1)
}
function pickFile(path: string) {
  exePath.value = path
  showBrowser.value = false
}
function pickDir(path: string) {
  root.value = path
  showBrowser.value = false
}

function save() {
  portError.value = ''
  const rawPort = port.value.trim()
  let portValue: number | null = null
  if (rawPort !== '') {
    const n = Number(rawPort)
    if (!Number.isInteger(n) || n < 1 || n > 65535) {
      portError.value = 'Port must be a whole number between 1 and 65535'
      return
    }
    portValue = n
  }
  if (kind.value === 'static') {
    if (!root.value.trim()) {
      portError.value = 'A folder is required for a static site'
      return
    }
    if (portValue === null) {
      portError.value = 'A port is required for a static site'
      return
    }
  }
  emit('save', {
    name: name.value.trim(),
    kind: kind.value,
    exe_path: kind.value === 'exe' ? exePath.value.trim() : '',
    root: kind.value === 'static' ? root.value.trim() : null,
    port: portValue,
    args:
      kind.value === 'exe'
        ? args.value.map((a) => a.trim()).filter((a) => a.length > 0)
        : [],
    envs:
      kind.value === 'exe'
        ? envs.value.filter((e) => e.key.trim().length > 0)
        : [],
    cwd: kind.value === 'exe' ? cwd.value.trim() || null : null,
    auto_restart: kind.value === 'exe' ? autoRestart.value : false,
  })
}
</script>

<template>
  <div class="overlay" @click.self="$emit('close')">
    <div class="modal">
      <h2>{{ proc ? 'Edit process' : 'Add process' }}</h2>

      <div class="field">
        <span>Type</span>
        <div class="kinds">
          <label class="kind">
            <input type="radio" value="exe" v-model="kind" />
            <span>Executable</span>
          </label>
          <label class="kind">
            <input type="radio" value="static" v-model="kind" />
            <span>Static folder</span>
          </label>
        </div>
      </div>

      <label class="field">
        <span>Name</span>
        <input
          v-model="name"
          :placeholder="kind === 'static' ? 'folder name if empty' : 'derived from file name if empty'"
        />
      </label>

      <template v-if="kind === 'exe'">
        <label class="field">
          <span>Executable</span>
          <div class="row">
            <input v-model="exePath" placeholder="C:\\path\\to\\app.exe" />
            <button class="btn small" @click="showBrowser = !showBrowser">
              Browse
            </button>
          </div>
        </label>

        <div v-if="showBrowser" class="browser-box">
          <FileBrowser @select="pickFile" />
        </div>
      </template>

      <template v-else>
        <label class="field">
          <span>Folder</span>
          <div class="row">
            <input v-model="root" placeholder="C:\\www\\mysite" />
            <button class="btn small" @click="showBrowser = !showBrowser">
              Browse
            </button>
          </div>
        </label>

        <div v-if="showBrowser" class="browser-box">
          <FileBrowser mode="dir" @select="pickDir" />
        </div>
      </template>

      <label class="field">
        <span>Port{{ kind === 'static' ? ' (required)' : ' (optional)' }}</span>
        <input
          v-model="port"
          type="number"
          min="1"
          max="65535"
          :placeholder="
            kind === 'static'
              ? 'e.g. 8081 — the port this site is served on'
              : 'e.g. 8080 — fallback for the name link when no listening port is detected'
          "
        />
        <span v-if="portError" class="error-text port-error">{{ portError }}</span>
      </label>

      <template v-if="kind === 'exe'">
        <div class="field">
          <span>Arguments</span>
          <div v-for="(_, i) in args" :key="i" class="row">
            <input v-model="args[i]" placeholder="argument" />
            <button class="btn small ghost" @click="removeArg(i)">✕</button>
          </div>
          <button class="btn small" @click="addArg">+ Add argument</button>
        </div>

        <div class="field">
          <span>Environment variables</span>
          <div v-for="(_, i) in envs" :key="i" class="row">
            <input v-model="envs[i].key" placeholder="KEY" class="key" />
            <input v-model="envs[i].value" placeholder="value" />
            <button class="btn small ghost" @click="removeEnv(i)">✕</button>
          </div>
          <button class="btn small" @click="addEnv">+ Add variable</button>
        </div>

        <label class="field">
          <span>Working directory (optional)</span>
          <input v-model="cwd" placeholder="C:\\path\\to\\cwd" />
        </label>

        <label class="check">
          <input type="checkbox" v-model="autoRestart" />
          <span>Restart automatically when the process exits</span>
        </label>
      </template>

      <div class="actions">
        <button class="btn ghost" @click="$emit('close')">Cancel</button>
        <button class="btn primary" @click="save">Save</button>
      </div>
    </div>
  </div>
</template>

<style scoped>
.field {
  display: flex;
  flex-direction: column;
  gap: 4px;
  margin-bottom: 14px;
}
.field > span {
  font-size: 12px;
  color: var(--muted);
  text-transform: uppercase;
  letter-spacing: 0.04em;
}
.row {
  display: flex;
  gap: 6px;
  align-items: center;
}
.row input {
  flex: 1;
}
.row input.key {
  max-width: 40%;
}
.browser-box {
  border: 1px solid var(--border);
  border-radius: 6px;
  padding: 10px;
  margin: -6px 0 14px;
  background: var(--panel-2);
}
.kinds {
  display: flex;
  gap: 16px;
}
.kind {
  display: flex;
  gap: 6px;
  align-items: center;
  font-size: 13px;
  cursor: pointer;
}
.check {
  display: flex;
  gap: 8px;
  align-items: center;
  font-size: 13px;
  margin-bottom: 16px;
  cursor: pointer;
}
.field > span.port-error {
  font-size: 12px;
  text-transform: none;
  letter-spacing: 0;
  color: var(--danger);
}
.actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}
</style>
