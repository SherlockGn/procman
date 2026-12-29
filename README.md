# ProcMan

A small self-hosted process manager: a Rust binary that supervises background
processes and a Vue 3 web UI to drive it. The frontend is embedded into the
binary, so the whole thing ships as a single `.exe`.

- Add / edit / delete managed programs
- Start / stop / restart, with a live status (pid, uptime, exit code, CPU, memory)
- Serve a folder of static files on its own port — no extra runtime needed
- Optional display-only port per process; clicking the name opens http://host:port
- Per-process argument list and environment variable list
- Background execution: no console window, detached from the terminal
- stdout / stderr captured to a log file per process, tailed live in the UI
- Optional auto-restart when a process exits unexpectedly
- No authentication (see [Security](#security))

## Build

Requires a Rust toolchain (`x86_64-pc-windows-gnu`) and Node.js.

```bash
cd web
npm install
npm run build          # emits web/dist

cd ..
cargo build --release  # emits target/release/procman.exe
```

The resulting `target/release/procman.exe` is standalone — it only depends on
Windows system DLLs.

## Download

Prebuilt binaries are published as GitHub releases. Every push to `main`
publishes a new release tagged with the short commit id; the fixed `latest`
tag always points at the newest build.

https://github.com/SherlockGn/procman/releases/latest/download/procman.exe

## Run

ProcMan runs as a hidden background daemon; the same `procman.exe` is also the
CLI. There is no login auto-start — the daemon is launched on demand by the
first CLI command and keeps running afterwards.

```bash
procman list                       # auto-starts the hidden daemon if needed
procman start C:\app\server.exe --name web --arg --port --arg 3000 --env RUST_LOG=info
procman start web                  # start an existing process by name or id
procman serve C:\www\site --port 8081   # serve a folder of static files
procman logs web -f                # follow logs
procman stop web
procman restart web
procman delete web
procman kill                       # stop all managed processes and the daemon
```

| Command | Description |
| ------- | ----------- |
| `procman` | ensure the daemon is running and print status |
| `procman list` (`ls`, `ps`, `status`) | table: id, name, type, state, pid, port, uptime, auto-restart, path |
| `procman start <exe> [options]` | add a process and start it: `--name`, `--cwd`, `--arg V` (repeatable), `--env K=V` (repeatable), `--port P`, `--auto-restart`, `-- <args...>` |
| `procman start <id\|name>` | start an already registered process |
| `procman serve <folder> --port P [--name N]` | add a static site (folder served by ProcMan) and start it |
| `procman stop <id\|name>` | stop it (kills the process tree) |
| `procman restart <id\|name>` | stop then start |
| `procman delete <id\|name>` (`rm`) | stop and remove the process and its log file |
| `procman logs <id\|name> [-f] [-n N]` | last N log lines (default 50); `-f` follows new output |
| `procman kill` | stop all running processes and shut the daemon down |
| `procman daemon` | run the daemon in the foreground (debugging) |
| `procman help` / `procman version` | usage / version |

`<id|name>` accepts a full id, a unique id prefix (4+ hex chars), or the exact
name. The daemon is spawned with `CREATE_NO_WINDOW` and its output goes to
`daemon.log` in the data directory. Open the web UI at
`http://127.0.0.1:8787` (or the LAN address printed by `procman daemon`).

| Environment variable   | Default                  | Meaning                                     |
| ---------------------- | ------------------------ | ------------------------------------------- |
| `PROCMAN_ADDR`         | `0.0.0.0:8787`           | Listen address. Use `127.0.0.1:8787` to restrict it to this machine. |
| `PROCMAN_DATA_DIR`     | `%LOCALAPPDATA%\procman` | Where `procman.db`, `logs/` and `daemon.log` live. |

State is persisted in SQLite (`procman.db`). Log files are rotated at 8 MB
(previous file is kept as `<id>.log.1`).

## Static sites

Besides executables, a managed entry can be a **static site**: a folder whose
files ProcMan serves itself on a port of its own. No Node.js, Python or any
other runtime has to be installed on the machine that holds the files.

Add one in the web UI with *Add process → Type: Static folder*, pick the folder
with *Browse*, and give it a port. From the command line:

```bash
procman serve C:\www\site --port 8081
procman stop site        # stops the server
procman delete site
```

A static site appears in the same list as the other processes, with the type
`static` and the served folder in the path column. The name links to the site.

How the server behaves:

- `/` serves `index.html` of the folder; a subfolder serves its own
  `index.html`.
- A folder without `index.html` gets a plain listing of its files.
- Unknown routes without a file extension fall back to `index.html`, so single
  page apps work.
- Content types are guessed from the file name.
- Requests that try to leave the served folder (`..` in the path) are rejected
  with 404.
- The port must be free; if the bind fails, the entry is marked `failed` with
  the error message.

## Development

```bash
# terminal 1 — backend
cargo run

# terminal 2 — frontend with hot reload (proxies /api to 127.0.0.1:8787)
cd web
npm run dev
```

In debug builds `rust-embed` reads `web/dist` from disk, so the backend serves
whatever was last built by `npm run build`.

## API

| Method | Path                              | Purpose                          |
| ------ | --------------------------------- | -------------------------------- |
| GET    | `/api/processes`                  | List processes with runtime state |
| POST   | `/api/processes`                  | Create                           |
| GET    | `/api/processes/{id}`             | Read one                         |
| PUT    | `/api/processes/{id}`             | Update                           |
| DELETE | `/api/processes/{id}`             | Stop and delete                  |
| POST   | `/api/processes/{id}/start`       | Start                            |
| POST   | `/api/processes/{id}/stop`        | Stop (kills the whole tree)      |
| POST   | `/api/processes/{id}/restart`     | Restart                          |
| GET    | `/api/processes/{id}/logs`        | Last N log lines                 |
| DELETE | `/api/processes/{id}/logs`        | Clear the log file               |
| GET    | `/api/processes/{id}/logs/stream` | SSE live log tail (`?tail=1`)    |
| GET    | `/api/fs?path=`                   | Browse directories and `.exe` files |
| GET    | `/api/status`                     | Daemon pid and data directory    |
| POST   | `/api/shutdown`                   | Stop all processes and exit the daemon |

The body of `POST /api/processes` and `PUT /api/processes/{id}` accepts
`kind` (`"exe"` or `"static"`), `root` (the folder of a static site) and
`port`. A static site needs `root` and `port`; an executable needs `exe_path`.

## Notes

**Log flushing.** Child stdout/stderr are pipes, so programs that use C-style
full buffering when not attached to a console (older C tools, `ping.exe`,
Python without `-u`) will not show output until their buffer fills or the
process exits. Workarounds: set `PYTHONUNBUFFERED=1` in the environment
variable list, or pass `-u` in the argument list. Rust, Node.js and Java programs
flush per line and are unaffected.

**Stopping.** `stop` runs `taskkill /PID <pid> /T /F`, which terminates the
process and everything it spawned.

**Auto-restart** is throttled to at most 5 restarts in a 10 second window, so a
crash loop cannot spin the CPU.

## Security

There is no authentication, by design. The server listens on all interfaces
(`0.0.0.0`) so it is reachable from the LAN — anyone who can reach the port can
start and stop arbitrary executables on this machine. Set
`PROCMAN_ADDR=127.0.0.1:8787` to restrict it to this machine, or put it behind
an authenticating reverse proxy if you need LAN access.

The Windows firewall is not touched by the program. Check it with
`Get-NetFirewallProfile` — if the Private profile is enabled you may need an
inbound rule for port 8787.
