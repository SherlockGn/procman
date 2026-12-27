export interface EnvVar {
  key: string
  value: string
}

export interface ProcView {
  id: string
  name: string
  kind: 'exe' | 'static'
  exe_path: string
  root: string | null
  port: number | null
  args: string[]
  envs: EnvVar[]
  cwd: string | null
  auto_restart: boolean
  created_at: string
  state: 'stopped' | 'running' | 'exited' | 'failed'
  pid: number | null
  exit_code: number | null
  error: string | null
  started_at: string | null
  uptime_secs: number | null
  cpu: number | null
  memory_bytes: number | null
  ports: number[]
}

export interface FsEntry {
  name: string
  path: string
  is_dir: boolean
}

export interface FsListing {
  path: string
  parent: string | null
  dirs: FsEntry[]
  files: FsEntry[]
}

export interface ProcPayload {
  name: string
  kind: 'exe' | 'static'
  exe_path: string
  root: string | null
  port: number | null
  args: string[]
  envs: EnvVar[]
  cwd: string | null
  auto_restart: boolean
}
