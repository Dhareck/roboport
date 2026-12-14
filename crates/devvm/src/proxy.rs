//! Egress proxy for one DevVM. HTTP CONNECT and plain HTTP, domain allowlist,
//! no private or local addresses, SNI and Host must match the allowed name

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use roboport_core::config::Network;

use crate::github::{self, Mitm};
use std::path::Path;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use roboport_proto::guest::GUEST_PROXY_PORT;
use tokio::net::TcpStream;

const MAX_HEAD: usize = 16 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);

pub const PRESET_AGENT: &[&str] = &["api.anthropic.com", "claude.ai"];
pub const PRESET_GITHUB: &[&str] = &[
    "github.com",
    "api.github.com",
    "codeload.github.com",
    "objects.githubusercontent.com",
    "raw.githubusercontent.com",
];
pub const PRESET_REGISTRIES: &[&str] = &[
    "registry.npmjs.org",
    "pypi.org",
    "files.pythonhosted.org",
    "crates.io",
    "index.crates.io",
    "static.crates.io",
    "proxy.golang.org",
    "sum.golang.org",
    "dl-cdn.alpinelinux.org",
];

#[derive(Default)]
pub struct Policy {
    any: bool,
    exact: HashSet<String>,
    suffixes: Vec<String>,
    ports: Vec<u16>,
    /// GitHub token swap, when a GitHub token is set
    pub github: Option<Arc<Mitm>>,
}

impl Policy {
    pub fn new(net: &Network) -> Result<Self> {
        let mut p = Policy { ports: net.ports.clone(), ..Default::default() };
        for preset in &net.presets {
            let list: &[&str] = match preset.as_str() {
                "agent" => PRESET_AGENT,
                "github" => PRESET_GITHUB,
                "registries" => PRESET_REGISTRIES,
                "full" => {
                    p.any = true;
                    &[]
                }
                "none" => &[],
                other => bail!("unknown network preset {other:?}"),
            };
            list.iter().for_each(|d| p.add(d));
        }
        net.allow.iter().for_each(|d| p.add(d));
        Ok(p)
    }

    fn add(&mut self, domain: &str) {
        let d = domain.trim().trim_end_matches('.').to_ascii_lowercase();
        match d.strip_prefix("*.") {
            Some(rest) => self.suffixes.push(format!(".{rest}")),
            None => {
                self.exact.insert(d);
            }
        }
    }

    pub fn check(&self, host: &str, port: u16) -> Result<()> {
        if !self.ports.contains(&port) {
            bail!("port {port} is not allowed");
        }
        if host.parse::<IpAddr>().is_ok() || host.starts_with('[') {
            bail!("IP addresses are not allowed, use a domain name");
        }
        let h = host.trim_end_matches('.').to_ascii_lowercase();
        if !valid_hostname(&h) {
            bail!("bad host name");
        }
        if self.any || self.exact.contains(&h) || self.suffixes.iter().any(|s| h.ends_with(s.as_str())) {
            Ok(())
        } else {
            bail!("{h} is not in the allowlist")
        }
    }
}

fn valid_hostname(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.contains('.')
        && h.split('.')
            .all(|l| !l.is_empty() && l.len() <= 63 && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

/// Only addresses on the public internet
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_v4(v4);
            }
            let s = v6.segments();
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link local
                || (s[0] == 0x64 && s[1] == 0xff9b) // NAT64
                || (s[0] == 0x2001 && s[1] == 0xdb8)) // documentation
        }
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || o[0] == 0
        || o[0] >= 240
        || (o[0] == 100 && (o[1] & 0xc0) == 64) // CGNAT, Tailscale
        || (o[0] == 198 && (o[1] & 0xfe) == 18)) // benchmarking
}

/// Resolves on the host; refuses the name when any address is not public
async fn resolve(host: &str, port: u16) -> Result<Vec<SocketAddr>> {
    let addrs: Vec<SocketAddr> = tokio::time::timeout(TIMEOUT, tokio::net::lookup_host((host, port)))
        .await
        .map_err(|_| anyhow!("DNS timeout"))??
        .collect();
    if addrs.is_empty() {
        bail!("{host} has no address");
    }
    if let Some(bad) = addrs.iter().find(|a| !is_public(a.ip())) {
        bail!("{host} resolves to a non-public address {}", bad.ip());
    }
    Ok(addrs)
}

async fn connect(host: &str, port: u16) -> Result<TcpStream> {
    let mut last = anyhow!("no address");
    for addr in resolve(host, port).await? {
        match tokio::time::timeout(TIMEOUT, TcpStream::connect(addr)).await {
            Ok(Ok(s)) => return Ok(s),
            Ok(Err(e)) => last = e.into(),
            Err(_) => last = anyhow!("connect timeout"),
        }
    }
    Err(last)
}

/// One proxy decision, for the runner log and UI
#[derive(Debug, Clone)]
pub struct Event {
    pub host: String,
    pub port: u16,
    pub allowed: bool,
    pub reason: String,
}

pub type Logger = Arc<dyn Fn(Event) + Send + Sync>;

/// Answers a GuestToHost::ProxyOpen: dials the guest back and filters the stream
pub async fn pickup(socket: &Path, id: u64, policy: &Policy, log: &Logger) -> Result<()> {
    let mut stream = crate::guest::dial(socket, GUEST_PROXY_PORT).await?;
    stream.get_mut().write_all(&id.to_le_bytes()).await?;
    handle(stream, policy, log).await
}

struct Head {
    method: String,
    target: String,
    version: String,
    headers: Vec<(String, String)>,
    /// Bytes after the head that the client already sent
    rest: Vec<u8>,
}

async fn read_head<S: AsyncRead + Unpin>(s: &mut S) -> Result<Head> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            bail!("request head too large");
        }
        let n = tokio::time::timeout(TIMEOUT, s.read(&mut chunk)).await??;
        if n == 0 {
            bail!("client closed");
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let text = std::str::from_utf8(&buf[..end])?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (method, target, version) = match (first.next(), first.next(), first.next(), first.next()) {
        (Some(m), Some(t), Some(v), None) => (m.to_string(), t.to_string(), v.to_string()),
        _ => bail!("bad request line"),
    };
    let headers = lines
        .map(|l| {
            l.split_once(':')
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .ok_or_else(|| anyhow!("bad header"))
        })
        .collect::<Result<_>>()?;
    Ok(Head { method, target, version, headers, rest: buf[end + 4..].to_vec() })
}

fn split_host_port(s: &str, default: u16) -> Result<(String, u16)> {
    match s.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => Ok((h.to_string(), p.parse()?)),
        _ if s.contains(':') => bail!("IP addresses are not allowed, use a domain name"),
        _ => Ok((s.to_string(), default)),
    }
}

async fn deny<S: AsyncWrite + Unpin>(s: &mut S, why: &str) {
    let body = format!("roboport: blocked: {why}\n");
    let msg = format!(
        "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = s.write_all(msg.as_bytes()).await;
}

async fn handle<S: AsyncRead + AsyncWrite + Unpin + Send>(mut client: S, policy: &Policy, log: &Logger) -> Result<()> {
    let head = read_head(&mut client).await?;
    let connect_mode = head.method.eq_ignore_ascii_case("CONNECT");
    let (host, port, path) = if connect_mode {
        let (h, p) = split_host_port(&head.target, 443)?;
        (h, p, String::new())
    } else {
        let Some(rest) = head.target.strip_prefix("http://") else {
            deny(&mut client, "only CONNECT and http:// requests").await;
            bail!("bad target");
        };
        let (authority, path) = rest.split_once('/').map(|(a, p)| (a, format!("/{p}"))).unwrap_or((rest, "/".into()));
        let (h, p) = split_host_port(authority, 80)?;
        (h, p, path)
    };
    let host = host.to_ascii_lowercase();
    let mut ev = Event { host: host.clone(), port, allowed: false, reason: String::new() };

    let checked = async {
        policy.check(&host, port)?;
        if !connect_mode {
            let h = head.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("host")).map(|(_, v)| v.as_str());
            if h.and_then(|h| split_host_port(h, 80).ok()).map(|(h, _)| h.to_ascii_lowercase()) != Some(host.clone()) {
                bail!("Host header does not match the URL");
            }
        }
        connect(&host, port).await
    }
    .await;
    let mut upstream = match checked {
        Ok(s) => s,
        Err(e) => {
            ev.reason = e.to_string();
            log(ev);
            deny(&mut client, &e.to_string()).await;
            return Ok(());
        }
    };

    if connect_mode {
        client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await?;
        let mut first = head.rest;
        if port == 443 {
            // TLS: the server name in the ClientHello must be the allowed name
            match read_client_hello(&mut client, &mut first).await.and_then(|b| sni(b).ok_or_else(|| anyhow!("no SNI")))
            {
                Ok(name) if name.eq_ignore_ascii_case(&host) => {}
                Ok(name) => {
                    ev.reason = format!("TLS name {name} does not match {host}");
                    log(ev);
                    return Ok(());
                }
                Err(e) => {
                    ev.reason = format!("bad TLS start: {e}");
                    log(ev);
                    return Ok(());
                }
            }
        }
        if port == 443
            && let Some(m) = policy.github.as_ref().filter(|_| github::HOSTS.contains(&host.as_str()))
        {
            ev.allowed = true;
            ev.reason = "GitHub token swap".into();
            log(ev);
            return m.serve(client, first, &host, upstream).await;
        }
        upstream.write_all(&first).await?;
    } else {
        let mut out = format!("{} {} {}\r\n", head.method, path, head.version);
        for (k, v) in &head.headers {
            if !k.to_ascii_lowercase().starts_with("proxy-") {
                out.push_str(&format!("{k}: {v}\r\n"));
            }
        }
        out.push_str("\r\n");
        upstream.write_all(out.as_bytes()).await?;
        upstream.write_all(&head.rest).await?;
    }
    ev.allowed = true;
    log(ev);
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    Ok(())
}

/// Reads until `buf` holds one full TLS record
async fn read_client_hello<'a, S: AsyncRead + Unpin>(s: &mut S, buf: &'a mut Vec<u8>) -> Result<&'a [u8]> {
    let mut chunk = [0u8; 4096];
    loop {
        if buf.len() >= 5 {
            if buf[0] != 0x16 {
                bail!("not TLS");
            }
            let len = 5 + u16::from_be_bytes([buf[3], buf[4]]) as usize;
            if buf.len() >= len {
                return Ok(&buf[..len]);
            }
        }
        let n = tokio::time::timeout(TIMEOUT, s.read(&mut chunk)).await??;
        if n == 0 {
            bail!("client closed");
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 5 + 16 * 1024 {
            bail!("TLS record too large");
        }
    }
}

/// Server name from a TLS ClientHello record
pub fn sni(rec: &[u8]) -> Option<String> {
    let mut r = Reader(rec);
    if r.u8()? != 0x16 {
        return None;
    }
    r.take(4)?; // version, length
    if r.u8()? != 0x01 {
        return None; // not ClientHello
    }
    r.take(3)?; // handshake length
    r.take(2 + 32)?; // version, random
    let sid = r.u8()? as usize;
    r.take(sid)?;
    let cs = r.u16()? as usize;
    r.take(cs)?;
    let cm = r.u8()? as usize;
    r.take(cm)?;
    let ext_len = r.u16()? as usize;
    let mut ext = Reader(r.take(ext_len)?);
    while !ext.0.is_empty() {
        let (kind, len) = (ext.u16()?, ext.u16()? as usize);
        let body = ext.take(len)?;
        if kind == 0 {
            let mut b = Reader(body);
            b.u16()?; // list length
            if b.u8()? != 0 {
                return None;
            }
            let n = b.u16()? as usize;
            return String::from_utf8(b.take(n)?.to_vec()).ok();
        }
    }
    None
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(presets: &[&str], allow: &[&str]) -> Policy {
        Policy::new(&Network {
            presets: presets.iter().map(|s| s.to_string()).collect(),
            allow: allow.iter().map(|s| s.to_string()).collect(),
            ports: vec![443, 80],
        })
        .unwrap()
    }

    #[test]
    fn allowlist() {
        let p = policy(&["agent"], &["*.example.org", "docs.rs"]);
        assert!(p.check("api.anthropic.com", 443).is_ok());
        assert!(p.check("API.Anthropic.com.", 443).is_ok());
        assert!(p.check("evil.com", 443).is_err());
        assert!(p.check("api.anthropic.com.evil.com", 443).is_err());
        assert!(p.check("a.b.example.org", 443).is_ok());
        assert!(p.check("example.org", 443).is_err());
        assert!(p.check("docs.rs", 22).is_err());
        assert!(p.check("1.1.1.1", 443).is_err());
        assert!(p.check("localhost", 443).is_err());
        assert!(Policy::new(&Network { presets: vec!["nope".into()], ..Default::default() }).is_err());
        let full = policy(&["full"], &[]);
        assert!(full.check("anything.net", 443).is_ok());
        assert!(full.check("10.0.0.1", 443).is_err());
    }

    #[test]
    fn public_addresses() {
        for bad in [
            "10.1.2.3",
            "192.168.1.1",
            "172.16.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "100.100.1.1",
            "0.0.0.0",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:192.168.0.1",
            "224.0.0.1",
        ] {
            assert!(!is_public(bad.parse().unwrap()), "{bad}");
        }
        for good in ["1.1.1.1", "160.79.104.10", "2606:4700::1111"] {
            assert!(is_public(good.parse().unwrap()), "{good}");
        }
    }

    fn client_hello(name: &str) -> Vec<u8> {
        let n = name.as_bytes();
        let mut sni_ext = vec![0, 0];
        sni_ext.extend(((n.len() + 5) as u16).to_be_bytes());
        sni_ext.extend(((n.len() + 3) as u16).to_be_bytes());
        sni_ext.push(0);
        sni_ext.extend((n.len() as u16).to_be_bytes());
        sni_ext.extend(n);
        let mut body = vec![3, 3];
        body.extend([0u8; 32]);
        body.push(0); // session id
        body.extend([0, 2, 0x13, 0x01]); // one cipher suite
        body.extend([1, 0]); // compression
        body.extend((sni_ext.len() as u16).to_be_bytes());
        body.extend(sni_ext);
        let mut hs = vec![1, 0];
        hs.extend((body.len() as u16).to_be_bytes());
        hs.extend(body);
        let mut rec = vec![0x16, 3, 1];
        rec.extend((hs.len() as u16).to_be_bytes());
        rec.extend(hs);
        rec
    }

    #[test]
    fn sni_parse() {
        assert_eq!(sni(&client_hello("api.anthropic.com")).as_deref(), Some("api.anthropic.com"));
        assert_eq!(sni(&client_hello("api.anthropic.com")[..20]), None);
        assert_eq!(sni(b"GET / HTTP/1.1\r\n"), None);
    }

    #[tokio::test]
    async fn denies_before_connecting() {
        let (mut a, b) = tokio::io::duplex(4096);
        let p = policy(&["agent"], &[]);
        let log: Logger = Arc::new(|_| {});
        let t = tokio::spawn(async move { handle(b, &p, &log).await });
        a.write_all(b"CONNECT 192.168.1.1:443 HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
        let mut out = String::new();
        a.read_to_string(&mut out).await.unwrap();
        assert!(out.starts_with("HTTP/1.1 403"), "{out}");
        t.await.unwrap().unwrap();
    }
}
