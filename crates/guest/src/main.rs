//! Guest agent: PID 1 of a DevVM. Runs commands on PTYs for the runner over vsock,
//! and forwards the guest proxy port to the host. The VM has no network device

use std::collections::HashMap;
use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use roboport_proto::agent::{AGENT_SOCKET, AgentReply, MAX_AGENT_MSG, to_payload};
use roboport_proto::guest::*;
use roboport_proto::{FrameDecoder, PROTOCOL_VERSION, Size, encode};

const AGENT_UID: u32 = 1000;
const AGENT_HOME: &str = "/home/agent";

fn log(msg: &str) {
    eprintln!("roboport-guest: {msg}");
}

fn cstr(s: &str) -> CString {
    CString::new(s).unwrap()
}

// ---- system setup when running as PID 1 ----

fn mount(src: &str, target: &str, fstype: &str, data: &str) {
    let _ = std::fs::create_dir_all(target);
    let (s, t, f, d) = (cstr(src), cstr(target), cstr(fstype), cstr(data));
    // SAFETY: valid C strings for the duration of the call
    let rc = unsafe { libc::mount(s.as_ptr(), t.as_ptr(), f.as_ptr(), 0, d.as_ptr().cast()) };
    let err = std::io::Error::last_os_error();
    // EBUSY: the kernel mounted it already
    if rc != 0 && err.raw_os_error() != Some(libc::EBUSY) {
        log(&format!("mount {target}: {err}"));
    }
}

fn loopback_up() {
    // SAFETY: plain socket and ioctl calls on a zeroed ifreq
    unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
        if fd < 0 {
            return;
        }
        let mut req: libc::ifreq = std::mem::zeroed();
        for (i, b) in b"lo".iter().enumerate() {
            req.ifr_name[i] = *b as libc::c_char;
        }
        if libc::ioctl(fd, libc::SIOCGIFFLAGS as _, &mut req) == 0 {
            req.ifr_ifru.ifru_flags |= (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_short;
            libc::ioctl(fd, libc::SIOCSIFFLAGS as _, &req);
        }
        libc::close(fd);
    }
}

fn init_system() {
    mount("proc", "/proc", "proc", "");
    mount("sysfs", "/sys", "sysfs", "");
    mount("devtmpfs", "/dev", "devtmpfs", "mode=0755");
    mount("devpts", "/dev/pts", "devpts", "newinstance,ptmxmode=0666,mode=0620,gid=5");
    let _ = std::fs::remove_file("/dev/ptmx");
    let _ = std::os::unix::fs::symlink("pts/ptmx", "/dev/ptmx");
    mount("tmpfs", "/dev/shm", "tmpfs", "mode=1777");
    mount("tmpfs", "/tmp", "tmpfs", "mode=1777");
    mount("tmpfs", "/run", "tmpfs", "mode=0755");
    // Secrets for the agent live in RAM only
    mount("tmpfs", "/run/secrets", "tmpfs", "mode=0700,uid=1000,gid=1000,size=1m");
    let name = b"devvm";
    // SAFETY: valid buffer and length
    unsafe { libc::sethostname(name.as_ptr().cast(), name.len()) };
    loopback_up();
}

fn power_off() -> ! {
    // SAFETY: sync and reboot have no memory preconditions
    unsafe {
        libc::sync();
        libc::reboot(libc::RB_POWER_OFF);
    }
    std::process::exit(0)
}

// ---- vsock ----

fn vsock_addr(cid: u32, port: u32) -> libc::sockaddr_vm {
    // SAFETY: sockaddr_vm is plain data, zero is a valid start
    let mut a: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
    a.svm_family = libc::AF_VSOCK as libc::sa_family_t;
    a.svm_cid = cid;
    a.svm_port = port;
    a
}

fn vsock_listen(port: u32) -> std::io::Result<OwnedFd> {
    // SAFETY: standard socket/bind/listen with a correct address size
    unsafe {
        let fd = libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let fd = OwnedFd::from_raw_fd(fd);
        let addr = vsock_addr(libc::VMADDR_CID_ANY, port);
        let len = std::mem::size_of::<libc::sockaddr_vm>() as libc::socklen_t;
        if libc::bind(fd.as_raw_fd(), (&addr as *const libc::sockaddr_vm).cast(), len) != 0
            || libc::listen(fd.as_raw_fd(), 8) != 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(fd)
    }
}

fn vsock_accept(listener: &OwnedFd) -> std::io::Result<File> {
    // SAFETY: accept on a listening socket, peer address not needed
    let fd =
        unsafe { libc::accept4(listener.as_raw_fd(), std::ptr::null_mut(), std::ptr::null_mut(), libc::SOCK_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: fd is a new socket that we own
    Ok(unsafe { File::from_raw_fd(fd) })
}

// ---- egress: guest 127.0.0.1:3128 -> runner, which dials back over vsock ----

fn pipe(mut from: impl Read, mut to: impl Write) {
    let mut buf = [0u8; 32 * 1024];
    loop {
        match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        }
    }
}

fn random_id() -> u64 {
    let mut b = [0u8; 8];
    // SAFETY: valid buffer and length
    unsafe { libc::getrandom(b.as_mut_ptr().cast(), b.len(), 0) };
    u64::from_ne_bytes(b)
}

type Pending = Arc<Mutex<HashMap<u64, TcpStream>>>;
type Control = Arc<Mutex<Option<Sender<GuestToHost>>>>;

fn proxy_listener(pending: Pending, control: Control) {
    let listener = match TcpListener::bind(("127.0.0.1", PROXY_PORT)) {
        Ok(l) => l,
        Err(e) => return log(&format!("proxy listen: {e}")),
    };
    for stream in listener.incoming().flatten() {
        let id = random_id();
        let Some(tx) = control.lock().unwrap().clone() else {
            continue;
        };
        pending.lock().unwrap().insert(id, stream);
        if tx.send(GuestToHost::ProxyOpen { id }).is_err() {
            pending.lock().unwrap().remove(&id);
            continue;
        }
        // Drop the client if the runner does not dial back in time
        let pending = Arc::clone(&pending);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(10));
            pending.lock().unwrap().remove(&id);
        });
    }
}

fn proxy_pickup(pending: Pending) {
    let listener = match vsock_listen(GUEST_PROXY_PORT) {
        Ok(l) => l,
        Err(e) => return log(&format!("proxy vsock listen: {e}")),
    };
    loop {
        let Ok(mut host) = vsock_accept(&listener) else {
            continue;
        };
        let pending = Arc::clone(&pending);
        std::thread::spawn(move || {
            let mut id = [0u8; 8];
            if host.read_exact(&mut id).is_err() {
                return;
            }
            let Some(client) = pending.lock().unwrap().remove(&u64::from_le_bytes(id)) else {
                return;
            };
            let (Ok(c2), Ok(h2)) = (client.try_clone(), host.try_clone()) else {
                return;
            };
            let t = std::thread::spawn(move || {
                pipe(&client, &host);
                let _ = client.shutdown(std::net::Shutdown::Read);
            });
            pipe(&h2, &c2);
            let _ = c2.shutdown(std::net::Shutdown::Write);
            let _ = t.join();
        });
    }
}

// ---- agent API: `roboport-agent` -> guest -> runner ----

/// Open `roboport-agent` connections at a time
const MAX_AGENT_CONNS: usize = 4;
/// The runner can wait up to 5 minutes for the user
const AGENT_WAIT: Duration = Duration::from_secs(330);

fn write_payload(mut to: &UnixStream, data: &[u8]) -> std::io::Result<()> {
    let mut msg = (data.len() as u32).to_le_bytes().to_vec();
    msg.extend_from_slice(data);
    to.write_all(&msg)
}

/// One request per connection; the guest forwards the bytes and does not decode them
fn agent_conn(mut conn: UnixStream, state: Shared, control: Control, id: u64) -> std::io::Result<()> {
    conn.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut len = [0u8; 4];
    conn.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_AGENT_MSG {
        let err = AgentReply::Error(format!("request larger than {MAX_AGENT_MSG} bytes"));
        return write_payload(&conn, &to_payload(&err));
    }
    let mut data = vec![0u8; len];
    conn.read_exact(&mut data)?;
    let (tx, rx) = channel();
    state.lock().unwrap().agent.insert(id, tx);
    let sent = control.lock().unwrap().as_ref().is_some_and(|c| c.send(GuestToHost::Agent { id, data }).is_ok());
    let reply = if sent { rx.recv_timeout(AGENT_WAIT).ok() } else { None };
    state.lock().unwrap().agent.remove(&id);
    let reply = reply.unwrap_or_else(|| to_payload(&AgentReply::Error("no answer from the runner".into())));
    write_payload(&conn, &reply)
}

fn agent_listener(state: Shared, control: Control) {
    let path = Path::new(AGENT_SOCKET);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o755));
    }
    let _ = std::fs::remove_file(path);
    let listener = match UnixListener::bind(path) {
        Ok(l) => l,
        Err(e) => return log(&format!("agent socket: {e}")),
    };
    // Every program in the VM may ask; the runner checks each request
    let _ = std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o666));
    let active = Arc::new(AtomicUsize::new(0));
    let next = AtomicU64::new(1);
    for conn in listener.incoming().flatten() {
        if active.load(Ordering::Relaxed) >= MAX_AGENT_CONNS {
            let _ = write_payload(&conn, &to_payload(&AgentReply::Denied("too many open requests".into())));
            continue;
        }
        active.fetch_add(1, Ordering::Relaxed);
        let (state, control, active) = (Arc::clone(&state), Arc::clone(&control), Arc::clone(&active));
        let id = next.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            let _ = agent_conn(conn, state, control, id);
            active.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

// ---- processes ----

struct Proc {
    pid: i32,
    master: File,
    /// Input for the program; a thread writes it, so a full PTY never blocks the link
    input: Sender<Vec<u8>>,
}

#[derive(Default)]
struct State {
    procs: HashMap<ProcId, Proc>,
    exits: HashMap<i32, i32>,
    /// Open `roboport-agent` requests, by id
    agent: HashMap<u64, Sender<Vec<u8>>>,
}

type Shared = Arc<Mutex<State>>;

fn set_size(fd: RawFd, size: Size) {
    let ws = libc::winsize { ws_row: size.rows.max(1), ws_col: size.cols.max(2), ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: TIOCSWINSZ with a valid winsize
    unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &ws) };
}

/// PID 1 must reap every child, including orphans of agent processes
fn reaper(state: Shared) {
    loop {
        let mut status = 0;
        // SAFETY: waitpid with a valid status pointer
        let pid = unsafe { libc::waitpid(-1, &mut status, 0) };
        if pid < 0 {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        let code = if libc::WIFEXITED(status) { libc::WEXITSTATUS(status) } else { 128 + libc::WTERMSIG(status) };
        state.lock().unwrap().exits.insert(pid, code);
    }
}

fn exec(state: &Shared, out: &Sender<GuestToHost>, e: Exec) -> std::io::Result<()> {
    let (mut master, mut slave) = (0, 0);
    let ws = libc::winsize { ws_row: e.size.rows.max(1), ws_col: e.size.cols.max(2), ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: openpty fills two fds; name and termios are optional
    if unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), &ws) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: we own both new fds
    let (master, slave) = unsafe { (File::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    let (prog, args) = e.argv.split_first().ok_or_else(|| std::io::Error::other("empty command"))?;
    let mut cmd = Command::new(prog);
    cmd.args(args)
        .env_clear()
        .envs(e.env.iter().cloned())
        .current_dir(if Path::new(&e.cwd).is_dir() { e.cwd.as_str() } else { AGENT_HOME })
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave));
    // SAFETY: only async-signal-safe calls between fork and exec
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::setgroups(0, std::ptr::null()) != 0 || libc::setgid(AGENT_UID) != 0 || libc::setuid(AGENT_UID) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    // Hold the lock so the reaper cannot see the exit before the pid is known
    let mut st = state.lock().unwrap();
    let child = cmd.spawn()?;
    let pid = child.id() as i32;
    let reader = master.try_clone()?;
    let mut writer = master.try_clone()?;
    let (input, input_rx) = channel::<Vec<u8>>();
    st.procs.insert(e.id, Proc { pid, master, input });
    drop(st);
    std::thread::spawn(move || {
        for data in input_rx {
            if writer.write_all(&data).is_err() {
                break;
            }
        }
    });

    let (state, out, id) = (Arc::clone(state), out.clone(), e.id);
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if out.send(GuestToHost::Output { id, data: buf[..n].to_vec() }).is_err() {
                        break;
                    }
                }
            }
        }
        // The PTY closed; wait for the exit code from the reaper
        let mut code = -1;
        for _ in 0..100 {
            if let Some(c) = state.lock().unwrap().exits.remove(&pid) {
                code = c;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        state.lock().unwrap().procs.remove(&id);
        let _ = out.send(GuestToHost::Exited { id, code });
    });
    Ok(())
}

/// Only plain paths inside the agent home
fn safe_home_path(path: &str) -> Option<&Path> {
    let p = Path::new(path);
    let inside =
        p.starts_with(AGENT_HOME) && p.components().all(|c| matches!(c, Component::RootDir | Component::Normal(_)));
    inside.then_some(p)
}

fn cvt(rc: libc::c_int) -> std::io::Result<libc::c_int> {
    if rc < 0 { Err(std::io::Error::last_os_error()) } else { Ok(rc) }
}

/// The directory of a home path, opened one level at a time with O_NOFOLLOW, and the file name.
/// The agent owns these directories, so a path check before the open could race with a symlink swap
fn open_parent(path: &str, create: bool) -> std::io::Result<(OwnedFd, CString)> {
    let p = safe_home_path(path).ok_or_else(|| std::io::Error::other("path outside agent home"))?;
    let rel = p.strip_prefix(AGENT_HOME).map_err(std::io::Error::other)?;
    walk(Path::new(AGENT_HOME), rel, create)
}

fn walk(base: &Path, rel: &Path, create: bool) -> std::io::Result<(OwnedFd, CString)> {
    let names: Vec<CString> = rel
        .components()
        .map(|c| CString::new(c.as_os_str().as_encoded_bytes()).map_err(std::io::Error::other))
        .collect::<Result<_, _>>()?;
    let Some((file, dirs)) = names.split_last() else { return Err(std::io::Error::other("no file name")) };
    let flags = libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_RDONLY;
    let home = cstr(&base.to_string_lossy());
    // SAFETY: valid C strings; every new fd is owned at once
    let mut dir = unsafe { OwnedFd::from_raw_fd(cvt(libc::open(home.as_ptr(), flags))?) };
    for name in dirs {
        // SAFETY: valid dir fd and C string
        if create && unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o755) } == 0 {
            // SAFETY: as above; no symlink following
            unsafe { libc::fchownat(dir.as_raw_fd(), name.as_ptr(), AGENT_UID, AGENT_UID, libc::AT_SYMLINK_NOFOLLOW) };
        }
        // SAFETY: as above
        dir = unsafe { OwnedFd::from_raw_fd(cvt(libc::openat(dir.as_raw_fd(), name.as_ptr(), flags))?) };
    }
    Ok((dir, file.clone()))
}

fn write_file(path: &str, data: &[u8], append: bool) -> std::io::Result<()> {
    let (dir, name) = open_parent(path, true)?;
    // SAFETY: valid dir fd and C strings; the new fd is owned at once
    let mut f = unsafe {
        if !append {
            libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0);
        }
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        File::from_raw_fd(cvt(libc::openat(dir.as_raw_fd(), name.as_ptr(), flags, 0o600))?)
    };
    f.write_all(data)?;
    // SAFETY: fd that we own
    unsafe { libc::fchown(f.as_raw_fd(), AGENT_UID, AGENT_UID) };
    Ok(())
}

const CHUNK: usize = 4 * 1024 * 1024;

fn read_file(id: u64, path: &str, out: &Sender<GuestToHost>) {
    let res = (|| -> std::io::Result<()> {
        let (dir, name) = open_parent(path, false)?;
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: valid dir fd and C string; the new fd is owned at once
        let mut f = unsafe { File::from_raw_fd(cvt(libc::openat(dir.as_raw_fd(), name.as_ptr(), flags))?) };
        let mut buf = vec![0u8; CHUNK];
        loop {
            let mut n = 0;
            while n < CHUNK {
                match f.read(&mut buf[n..])? {
                    0 => break,
                    k => n += k,
                }
            }
            let last = n < CHUNK;
            let _ = out.send(GuestToHost::FileData { id, data: buf[..n].to_vec(), last, error: None });
            if last {
                return Ok(());
            }
        }
    })();
    if let Err(e) = res {
        let _ = out.send(GuestToHost::FileData { id, data: Vec::new(), last: true, error: Some(e.to_string()) });
    }
}

fn handle(state: &Shared, out: &Sender<GuestToHost>, msg: HostToGuest) {
    match msg {
        HostToGuest::Exec(e) => {
            let id = e.id;
            if let Err(err) = exec(state, out, e) {
                let _ = out.send(GuestToHost::Error { id: Some(id), msg: err.to_string() });
                let _ = out.send(GuestToHost::Exited { id, code: 127 });
            }
        }
        HostToGuest::Input { id, data } => {
            if let Some(p) = state.lock().unwrap().procs.get(&id) {
                let _ = p.input.send(data);
            }
        }
        HostToGuest::Resize { id, size } => {
            if let Some(p) = state.lock().unwrap().procs.get(&id) {
                set_size(p.master.as_raw_fd(), size);
            }
        }
        HostToGuest::Kill { id } => {
            if let Some(p) = state.lock().unwrap().procs.get(&id) {
                // SAFETY: signal to the process group of our own child
                unsafe { libc::kill(-p.pid, libc::SIGKILL) };
            }
        }
        HostToGuest::ReadFile { id, path } => {
            let out = out.clone();
            std::thread::spawn(move || read_file(id, &path, &out));
        }
        HostToGuest::WriteFile { path, data, append } => {
            if let Err(e) = write_file(&path, &data, append) {
                let _ = out.send(GuestToHost::Error { id: None, msg: format!("write {path}: {e}") });
            }
        }
        HostToGuest::AgentReply { id, data } => {
            if let Some(tx) = state.lock().unwrap().agent.remove(&id) {
                let _ = tx.send(data);
            }
        }
        HostToGuest::Shutdown => power_off(),
    }
}

fn serve(state: &Shared, control: &Control, conn: File) {
    let (tx, rx) = channel::<GuestToHost>();
    let mut writer = match conn.try_clone() {
        Ok(w) => w,
        Err(_) => return,
    };
    let writer_thread = std::thread::spawn(move || {
        for msg in rx {
            if writer.write_all(&encode(&msg)).is_err() {
                break;
            }
        }
    });
    let _ = tx.send(GuestToHost::Ready { version: PROTOCOL_VERSION });
    *control.lock().unwrap() = Some(tx.clone());
    let mut reader = conn;
    let mut dec = FrameDecoder::new();
    let mut buf = vec![0u8; 64 * 1024];
    'outer: loop {
        let n = match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        dec.push(&buf[..n]);
        loop {
            match dec.next_msg::<HostToGuest>() {
                Ok(Some(msg)) => handle(state, &tx, msg),
                Ok(None) => break,
                Err(e) => {
                    log(&format!("bad frame: {e}"));
                    break 'outer;
                }
            }
        }
    }
    *control.lock().unwrap() = None;
    // Requests of this link get no answer anymore
    state.lock().unwrap().agent.clear();
    drop(tx);
    let _ = writer_thread.join();
}

fn main() {
    let pid1 = std::process::id() == 1;
    if pid1 {
        init_system();
    }
    let state: Shared = Arc::default();
    if pid1 {
        let s = Arc::clone(&state);
        std::thread::spawn(move || reaper(s));
    }
    let control: Control = Arc::default();
    let pending: Pending = Arc::default();
    {
        let (p, c) = (Arc::clone(&pending), Arc::clone(&control));
        std::thread::spawn(move || proxy_listener(p, c));
        std::thread::spawn(move || proxy_pickup(pending));
        let (s, c) = (Arc::clone(&state), Arc::clone(&control));
        std::thread::spawn(move || agent_listener(s, c));
    }
    let listener = match vsock_listen(GUEST_PORT) {
        Ok(l) => l,
        Err(e) => {
            log(&format!("vsock listen: {e}"));
            if pid1 {
                power_off();
            }
            std::process::exit(1);
        }
    };
    log("ready");
    // One runner connection at a time; processes survive a reconnect
    loop {
        match vsock_accept(&listener) {
            Ok(conn) => serve(&state, &control, conn),
            Err(e) => {
                log(&format!("accept: {e}"));
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_paths_only() {
        assert!(safe_home_path("/home/agent/.claude/settings.json").is_some());
        assert!(safe_home_path("/home/agent/../root/x").is_none());
        assert!(safe_home_path("/etc/passwd").is_none());
        assert!(safe_home_path("home/agent/x").is_none());
    }

    #[test]
    fn walk_never_follows_symlinks() {
        let base = std::env::temp_dir().join(format!("roboport-walk-test-{}", std::process::id()));
        let outside = base.join("outside");
        let home = base.join("home");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::os::unix::fs::symlink(&outside, home.join("link")).unwrap();
        assert!(walk(&home, Path::new("link/x"), true).is_err());
        let (_, name) = walk(&home, Path::new("a/b/file"), true).unwrap();
        assert_eq!(name.as_bytes(), b"file");
        assert!(home.join("a/b").is_dir());
        assert!(walk(&home, Path::new("c/file"), false).is_err());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
