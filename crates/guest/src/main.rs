//! Guest agent: PID 1 of a DevVM. Runs commands on PTYs for the runner over vsock,
//! and forwards the guest proxy port to the host. The VM has no network device

use std::collections::HashMap;
use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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

// ---- processes ----

struct Proc {
    pid: i32,
    master: File,
}

#[derive(Default)]
struct State {
    procs: HashMap<ProcId, Proc>,
    exits: HashMap<i32, i32>,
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
    st.procs.insert(e.id, Proc { pid, master });
    drop(st);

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

/// No directory on the way may be a symlink that the agent planted
fn no_symlink_parents(p: &Path) -> std::io::Result<()> {
    for dir in p.ancestors().skip(1).take_while(|d| d.starts_with(AGENT_HOME)) {
        if std::fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(std::io::Error::other("symlink in path"));
        }
    }
    Ok(())
}

fn write_file(path: &str, data: &[u8], append: bool) -> std::io::Result<()> {
    let p = safe_home_path(path).ok_or_else(|| std::io::Error::other("path outside agent home"))?;
    let chown = |p: &Path| {
        let c = cstr(&p.to_string_lossy());
        // SAFETY: lchown with a valid C string; no symlink following
        unsafe { libc::lchown(c.as_ptr(), AGENT_UID, AGENT_UID) };
    };
    if let Some(parent) = p.parent() {
        no_symlink_parents(p)?;
        std::fs::create_dir_all(parent)?;
        for dir in parent.ancestors().take_while(|d| d.starts_with(AGENT_HOME)) {
            chown(dir);
        }
    }
    if !append {
        let _ = std::fs::remove_file(p);
    }
    let mut f =
        std::fs::OpenOptions::new().create(true).append(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(p)?;
    f.write_all(data)?;
    chown(p);
    Ok(())
}

const CHUNK: usize = 4 * 1024 * 1024;

fn read_file(id: u64, path: &str, out: &Sender<GuestToHost>) {
    let res = (|| -> std::io::Result<()> {
        let p = safe_home_path(path).ok_or_else(|| std::io::Error::other("path outside agent home"))?;
        no_symlink_parents(p)?;
        let mut f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(p)?;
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
            let st = state.lock().unwrap();
            if let Some(p) = st.procs.get(&id) {
                let _ = (&p.master).write_all(&data);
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
        HostToGuest::AgentReply { .. } => {}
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
}
