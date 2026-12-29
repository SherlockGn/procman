import type { EnvVar, FsListing, ProcPayload, ProcView } from './types'

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(path, {
    ...init,
    headers: { 'Content-Type': 'application/json', ...(init?.headers ?? {}) },
  })
  if (!res.ok) {
    let msg = `${res.status} ${res.statusText}`
    try {
      const body = await res.json()
      if (body && body.error) msg = body.error
    } catch {
      /* keep status text */
    }
    throw new Error(msg)
  }
  return (await res.json()) as T
}

export const api = {
  list: () => request<ProcView[]>('/api/processes'),

  status: () =>
    request<{
      pid: number
      data_dir: string
      cpu: number | null
      memory_bytes: number | null
    }>('/api/status'),

  create: (payload: ProcPayload) =>
    request<ProcView>('/api/processes', {
      method: 'POST',
      body: JSON.stringify(payload),
    }),

  update: (id: string, payload: Partial<ProcPayload>) =>
    request<ProcView>(`/api/processes/${id}`, {
      method: 'PUT',
      body: JSON.stringify(payload),
    }),

  remove: (id: string) =>
    request<{ deleted: string }>(`/api/processes/${id}`, { method: 'DELETE' }),

  start: (id: string) =>
    request<{ started: string }>(`/api/processes/${id}/start`, { method: 'POST' }),

  stop: (id: string) =>
    request<{ stopped: string }>(`/api/processes/${id}/stop`, { method: 'POST' }),

  restart: (id: string) =>
    request<{ restarted: string }>(`/api/processes/${id}/restart`, { method: 'POST' }),

  logs: (id: string, lines = 500) =>
    request<{ id: string; lines: string[] }>(
      `/api/processes/${id}/logs?lines=${lines}`,
    ),

  clearLogs: (id: string) =>
    request<{ cleared: string }>(`/api/processes/${id}/logs`, { method: 'DELETE' }),

  fs: (path: string) =>
    request<FsListing>(`/api/fs?path=${encodeURIComponent(path)}`),

  logStreamUrl: (id: string, tail = true) =>
    `/api/processes/${id}/logs/stream?tail=${tail ? 1 : 0}`,
}

export type { EnvVar, FsListing, ProcPayload, ProcView }
