//! Detect which TCP ports a managed process is listening on.
//!
//! On Windows this queries the TCP listener tables owned by PID
//! (`GetExtendedTcpTable`) and walks the process tree (`CreateToolhelp32Snapshot`)
//! so ports opened by child processes of a managed process are attributed to it
//! as well. No extra privileges are required.

use std::collections::{HashMap, HashSet, VecDeque};

/// Map each root pid (managed process) to the sorted list of TCP ports being
/// listened on by it or any of its descendants.
#[cfg(windows)]
pub fn listening_ports(roots: &[u32]) -> HashMap<u32, Vec<u16>> {
    if roots.is_empty() {
        return HashMap::new();
    }
    let children = win::snapshot_children();

    // Descendant pid set for each root.
    let mut trees: Vec<(u32, HashSet<u32>)> = Vec::with_capacity(roots.len());
    for &root in roots {
        let mut set = HashSet::new();
        let mut queue = VecDeque::new();
        if set.insert(root) {
            queue.push_back(root);
        }
        while let Some(pid) = queue.pop_front() {
            if let Some(kids) = children.get(&pid) {
                for &kid in kids {
                    if set.insert(kid) {
                        queue.push_back(kid);
                    }
                }
            }
        }
        trees.push((root, set));
    }

    let sockets = win::tcp_listeners();
    let mut result: HashMap<u32, Vec<u16>> = HashMap::new();
    for (root, set) in &trees {
        let mut ports: Vec<u16> = sockets
            .iter()
            .filter(|(pid, _)| set.contains(pid))
            .map(|(_, port)| *port)
            .collect();
        ports.sort_unstable();
        ports.dedup();
        if !ports.is_empty() {
            result.insert(*root, ports);
        }
    }
    result
}

#[cfg(not(windows))]
pub fn listening_ports(_roots: &[u32]) -> HashMap<u32, Vec<u16>> {
    HashMap::new()
}

#[cfg(windows)]
mod win {
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::mem::size_of;

    type Handle = *mut c_void;

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const AF_INET: u32 = 2;
    const AF_INET6: u32 = 23;
    const TCP_TABLE_OWNER_PID_LISTENER: u32 = 3;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    const MIB_TCP_STATE_LISTEN: u32 = 2;

    #[repr(C)]
    struct MibTcpRowOwnerPid {
        state: u32,
        local_addr: u32,
        local_port: u32,
        remote_addr: u32,
        remote_port: u32,
        pid: u32,
    }

    #[repr(C)]
    struct MibTcp6RowOwnerPid {
        local_addr: [u8; 16],
        local_scope: u32,
        local_port: u32,
        remote_addr: [u8; 16],
        remote_scope: u32,
        remote_port: u32,
        state: u32,
        pid: u32,
    }

    #[repr(C)]
    struct ProcessEntry32W {
        size: u32,
        usage: u32,
        pid: u32,
        default_heap: usize,
        module_id: u32,
        threads: u32,
        parent_pid: u32,
        pri_class: i32,
        flags: u32,
        exe_file: [u16; 260],
    }

    #[link(name = "iphlpapi")]
    extern "system" {
        fn GetExtendedTcpTable(
            table: *mut c_void,
            size: *mut u32,
            order: i32,
            af: u32,
            class: u32,
            reserved: u32,
        ) -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    /// Parent pid -> child pids for all processes on the machine.
    pub fn snapshot_children() -> HashMap<u32, Vec<u32>> {
        let mut map: HashMap<u32, Vec<u32>> = HashMap::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap.is_null() || snap as isize == -1 {
                return map;
            }
            let mut entry: ProcessEntry32W = std::mem::zeroed();
            entry.size = size_of::<ProcessEntry32W>() as u32;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    // Skip the root idle/system entries with pid 0.
                    if entry.pid != 0 && entry.pid != entry.parent_pid {
                        map.entry(entry.parent_pid).or_default().push(entry.pid);
                    }
                    entry.size = size_of::<ProcessEntry32W>() as u32;
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        map
    }

    fn query_table(af: u32) -> Vec<u8> {
        let mut size: u32 = 0;
        let mut buf: Vec<u8> = Vec::new();
        unsafe {
            let ret = GetExtendedTcpTable(
                std::ptr::null_mut(),
                &mut size,
                0,
                af,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            );
            if ret != ERROR_INSUFFICIENT_BUFFER || size == 0 {
                return buf;
            }
            buf.resize(size as usize, 0);
            let ret = GetExtendedTcpTable(
                buf.as_mut_ptr() as *mut c_void,
                &mut size,
                0,
                af,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            );
            if ret != 0 {
                buf.clear();
            }
        }
        buf
    }

    /// (owning pid, listening port) pairs for IPv4 and IPv6, deduplicated.
    pub fn tcp_listeners() -> Vec<(u32, u16)> {
        let mut out = Vec::new();

        // IPv4
        let buf = query_table(AF_INET);
        if buf.len() >= 4 {
            let count = u32::from_ne_bytes(buf[0..4].try_into().unwrap()) as usize;
            let row_size = size_of::<MibTcpRowOwnerPid>();
            for i in 0..count {
                let off = 4 + i * row_size;
                if off + row_size > buf.len() {
                    break;
                }
                let row = unsafe {
                    std::ptr::read_unaligned(buf.as_ptr().add(off) as *const MibTcpRowOwnerPid)
                };
                if row.state != MIB_TCP_STATE_LISTEN {
                    continue;
                }
                out.push((row.pid, port_from_net(row.local_port)));
            }
        }

        // IPv6
        let buf = query_table(AF_INET6);
        if buf.len() >= 4 {
            let count = u32::from_ne_bytes(buf[0..4].try_into().unwrap()) as usize;
            let row_size = size_of::<MibTcp6RowOwnerPid>();
            for i in 0..count {
                let off = 4 + i * row_size;
                if off + row_size > buf.len() {
                    break;
                }
                let row = unsafe {
                    std::ptr::read_unaligned(buf.as_ptr().add(off) as *const MibTcp6RowOwnerPid)
                };
                if row.state != MIB_TCP_STATE_LISTEN {
                    continue;
                }
                out.push((row.pid, port_from_net(row.local_port)));
            }
        }

        out.sort_unstable();
        out.dedup();
        out
    }

    /// The port is stored in network byte order in the low 16 bits of a u32.
    fn port_from_net(raw: u32) -> u16 {
        let b0 = (raw & 0xFF) as u16;
        let b1 = ((raw >> 8) & 0xFF) as u16;
        (b0 << 8) | b1
    }
}
