//! GitHub token swap. The VM holds a fake token; for github.com and api.github.com the proxy
//! terminates TLS with a per-VM CA, and puts the real token only on allowed requests

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll};

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};

pub const HOSTS: [&str; 2] = ["github.com", "api.github.com"];
const MAX_HEAD: usize = 64 * 1024;

pub struct GithubAuth {
    pub real_token: String,
    pub fake_token: String,
    /// "owner/repo", lower case: the only repos that get writes
    pub repos: Vec<String>,
}

pub struct Mitm {
    ca_pem: String,
    issuer: Issuer<'static, KeyPair>,
    servers: Mutex<HashMap<String, Arc<ServerConfig>>>,
    client: Arc<ClientConfig>,
    auth: GithubAuth,
}

// ring avoids the cmake and nasm build of aws-lc-rs; it lacks only post-quantum key exchange
#[allow(deprecated)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// "owner/repo" from a GitHub https URL
pub fn repo_of_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://github.com/")?;
    let mut parts = rest.trim_end_matches('/').split('/');
    let (owner, repo) = (parts.next()?, parts.next()?);
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    (!owner.is_empty() && !repo.is_empty()).then(|| format!("{owner}/{repo}").to_ascii_lowercase())
}

pub fn fake_token() -> String {
    let mut b = [0u8; 16];
    // SAFETY: valid buffer and length
    unsafe { libc::getrandom(b.as_mut_ptr().cast(), b.len(), 0) };
    format!("roboport_fake_{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>())
}

/// Whether a request may carry the real token
pub fn token_allowed(host: &str, method: &str, target: &str, repos: &[String]) -> bool {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let path = path.to_ascii_lowercase();
    let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let read = matches!(method, "GET" | "HEAD");
    let allowed = |owner: &str, repo: &str| {
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        repos.iter().any(|r| r == &format!("{owner}/{repo}"))
    };
    match host {
        "github.com" => {
            if segs.len() < 3 {
                return false;
            }
            let rest = segs[2..].join("/");
            let push =
                rest == "git-receive-pack" || (rest == "info/refs" && query.contains("service=git-receive-pack"));
            let fetch = rest == "git-upload-pack" || (rest == "info/refs" && query.contains("service=git-upload-pack"));
            if push { allowed(segs[0], segs[1]) } else { fetch }
        }
        "api.github.com" => {
            if read || path == "/graphql" {
                return true;
            }
            segs.len() >= 3 && segs[0] == "repos" && allowed(segs[1], segs[2])
        }
        _ => false,
    }
}

/// New Authorization value: Some(real) for the fake token on an allowed request,
/// None to drop the header (fake token, not allowed), or the header unchanged
fn rewrite_auth(value: &str, auth: &GithubAuth, allowed: bool) -> Option<String> {
    let (scheme, cred) = value.split_once(' ').unwrap_or((value, ""));
    let is_fake = match scheme.to_ascii_lowercase().as_str() {
        "basic" => B64
            .decode(cred.trim())
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .is_some_and(|s| s.split_once(':').is_some_and(|(u, p)| p == auth.fake_token || u == auth.fake_token)),
        "token" | "bearer" => cred.trim() == auth.fake_token,
        _ => false,
    };
    if !is_fake {
        return Some(value.to_string());
    }
    if !allowed {
        return None;
    }
    Some(match scheme.to_ascii_lowercase().as_str() {
        "basic" => format!("Basic {}", B64.encode(format!("x-access-token:{}", auth.real_token))),
        _ => format!("token {}", auth.real_token),
    })
}

impl Mitm {
    pub fn new(auth: GithubAuth) -> Result<Self> {
        let key = KeyPair::generate()?;
        let mut params = CertificateParams::new(Vec::<String>::new())?;
        params.distinguished_name.push(DnType::CommonName, "roboport DevVM CA");
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let ca = params.self_signed(&key)?;
        let issuer = Issuer::new(params, key);
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let mut client = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        client.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Self { ca_pem: ca.pem(), issuer, servers: Mutex::default(), client: Arc::new(client), auth })
    }

    /// The CA certificate that the VM must trust
    pub fn ca_pem(&self) -> &str {
        &self.ca_pem
    }

    pub fn fake_token(&self) -> &str {
        &self.auth.fake_token
    }

    fn server_config(&self, host: &str) -> Result<Arc<ServerConfig>> {
        if let Some(c) = self.servers.lock().unwrap().get(host) {
            return Ok(Arc::clone(c));
        }
        let key = KeyPair::generate()?;
        let mut params = CertificateParams::new(vec![host.to_string()])?;
        params.distinguished_name.push(DnType::CommonName, host);
        let cert = params.signed_by(&key, &self.issuer)?;
        let chain = vec![CertificateDer::from(cert.der().to_vec())];
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
        let mut cfg = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(chain, key)?;
        // HTTP/1.1 only, so each request can be read and checked
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        let cfg = Arc::new(cfg);
        self.servers.lock().unwrap().insert(host.to_string(), Arc::clone(&cfg));
        Ok(cfg)
    }

    /// Handles one tunnel after CONNECT. `first` holds the ClientHello bytes that were read already
    pub async fn serve<S>(&self, client: S, first: Vec<u8>, host: &str, upstream: TcpStream) -> Result<()>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send,
    {
        let tls =
            TlsAcceptor::from(self.server_config(host)?).accept(Prefixed { prefix: first, inner: client }).await?;
        let name = ServerName::try_from(host.to_string())?;
        let up = TlsConnector::from(Arc::clone(&self.client)).connect(name, upstream).await?;
        let (cr, mut cw) = tokio::io::split(tls);
        let (mut ur, mut uw) = tokio::io::split(up);
        let responses = async {
            let _ = tokio::io::copy(&mut ur, &mut cw).await;
            let _ = cw.shutdown().await;
        };
        let requests = async {
            let mut cr = BufReader::new(cr);
            let res = self.requests(&mut cr, &mut uw, host).await;
            let _ = uw.shutdown().await;
            res
        };
        tokio::join!(responses, requests).1
    }

    async fn requests<R, W>(&self, cr: &mut BufReader<R>, uw: &mut W, host: &str) -> Result<()>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        loop {
            let mut lines = Vec::new();
            let mut size = 0;
            loop {
                let mut line = String::new();
                let n = cr.read_line(&mut line).await?;
                if n == 0 {
                    return Ok(());
                }
                size += n;
                if size > MAX_HEAD {
                    bail!("request head too large");
                }
                let line = line.trim_end_matches(['\r', '\n']).to_string();
                if line.is_empty() {
                    if lines.is_empty() {
                        continue;
                    }
                    break;
                }
                lines.push(line);
            }
            let mut first = lines[0].split(' ');
            let (method, target) = (first.next().unwrap_or("").to_string(), first.next().unwrap_or("").to_string());
            let allowed = token_allowed(host, &method, &target, &self.auth.repos);
            let mut out = format!("{}\r\n", lines[0]);
            let (mut length, mut chunked, mut close) = (None::<u64>, None::<bool>, false);
            let mut host_seen = false;
            for l in &lines[1..] {
                // Folded lines and odd names are where proxies and servers disagree
                let Some((k, v)) = l.split_once(':') else { bail!("bad header") };
                if k.is_empty() || k.bytes().any(|b| !(b.is_ascii_alphanumeric() || b"-_".contains(&b))) {
                    bail!("bad header name");
                }
                let v = v.trim();
                match k.to_ascii_lowercase().as_str() {
                    "authorization" => {
                        if let Some(v) = rewrite_auth(v, &self.auth, allowed) {
                            out.push_str(&format!("{k}: {v}\r\n"));
                        }
                        continue;
                    }
                    // One framing header only, with one plain value, so GitHub reads the same body
                    "content-length" => {
                        if length.replace(v.parse().context("bad content-length")?).is_some() {
                            bail!("more than one Content-Length");
                        }
                    }
                    "transfer-encoding" => {
                        if !v.eq_ignore_ascii_case("chunked") || chunked.replace(true).is_some() {
                            bail!("unsupported Transfer-Encoding");
                        }
                    }
                    "host" => {
                        let name = v.strip_suffix(":443").unwrap_or(v);
                        if host_seen || !name.eq_ignore_ascii_case(host) {
                            bail!("Host header does not match the TLS name");
                        }
                        host_seen = true;
                    }
                    "connection" => close = v.eq_ignore_ascii_case("close"),
                    _ => {}
                }
                out.push_str(&format!("{l}\r\n"));
            }
            if length.is_some() && chunked.is_some() {
                bail!("both Content-Length and Transfer-Encoding");
            }
            let (length, chunked) = (length.unwrap_or(0), chunked.unwrap_or(false));
            out.push_str("\r\n");
            uw.write_all(out.as_bytes()).await?;
            if chunked {
                copy_chunked(cr, uw).await?;
            } else if length > 0 {
                let n = tokio::io::copy(&mut (&mut *cr).take(length), uw).await?;
                if n != length {
                    bail!("body ended early");
                }
            }
            uw.flush().await?;
            if close {
                return Ok(());
            }
        }
    }
}

async fn copy_chunked<R, W>(cr: &mut BufReader<R>, uw: &mut W) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    loop {
        let mut line = String::new();
        if cr.read_line(&mut line).await? == 0 {
            bail!("body ended early");
        }
        uw.write_all(line.as_bytes()).await?;
        let size = u64::from_str_radix(line.trim().split(';').next().unwrap_or("").trim(), 16).context("bad chunk")?;
        if size == 0 {
            // Trailers end with an empty line
            loop {
                let mut t = String::new();
                if cr.read_line(&mut t).await? == 0 {
                    return Ok(());
                }
                uw.write_all(t.as_bytes()).await?;
                if t.trim().is_empty() {
                    return Ok(());
                }
            }
        }
        let want = size.checked_add(2).context("bad chunk")?;
        let n = tokio::io::copy(&mut (&mut *cr).take(want), uw).await?;
        if n != want {
            bail!("body ended early");
        }
    }
}

/// A stream that first yields bytes already read from it
struct Prefixed<S> {
    prefix: Vec<u8>,
    inner: S,
}

impl<S: AsyncRead + Unpin> AsyncRead for Prefixed<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if !self.prefix.is_empty() {
            let n = self.prefix.len().min(buf.remaining());
            buf.put_slice(&self.prefix[..n]);
            self.prefix.drain(..n);
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Prefixed<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth() -> GithubAuth {
        GithubAuth { real_token: "REAL".into(), fake_token: "FAKE".into(), repos: vec!["me/proj".into()] }
    }

    #[test]
    fn rules() {
        let r = vec!["me/proj".to_string()];
        assert!(token_allowed("github.com", "POST", "/me/proj.git/git-receive-pack", &r));
        assert!(token_allowed("github.com", "GET", "/Me/Proj/info/refs?service=git-receive-pack", &r));
        assert!(!token_allowed("github.com", "POST", "/evil/repo.git/git-receive-pack", &r));
        assert!(!token_allowed("github.com", "GET", "/evil/repo.git/info/refs?service=git-receive-pack", &r));
        assert!(token_allowed("github.com", "GET", "/other/repo.git/info/refs?service=git-upload-pack", &r));
        assert!(!token_allowed("github.com", "GET", "/settings/tokens", &r));
        assert!(token_allowed("api.github.com", "POST", "/repos/me/proj/pulls", &r));
        assert!(!token_allowed("api.github.com", "POST", "/repos/evil/repo/issues", &r));
        assert!(!token_allowed("api.github.com", "POST", "/gists", &r));
        assert!(!token_allowed("api.github.com", "DELETE", "/repos/evil/repo", &r));
        assert!(token_allowed("api.github.com", "GET", "/user", &r));
        assert_eq!(repo_of_url("https://github.com/Me/Proj.git").as_deref(), Some("me/proj"));
        assert_eq!(repo_of_url("https://gitlab.com/me/proj"), None);
    }

    #[test]
    fn auth_rewrite() {
        let a = auth();
        let basic_fake = format!("Basic {}", B64.encode("x-access-token:FAKE"));
        let real = rewrite_auth(&basic_fake, &a, true).unwrap();
        assert_eq!(B64.decode(real.strip_prefix("Basic ").unwrap()).unwrap(), b"x-access-token:REAL");
        assert_eq!(rewrite_auth(&basic_fake, &a, false), None);
        assert_eq!(rewrite_auth("token FAKE", &a, true).as_deref(), Some("token REAL"));
        assert_eq!(rewrite_auth("Bearer FAKE", &a, false), None);
        assert_eq!(rewrite_auth("token OTHER", &a, true).as_deref(), Some("token OTHER"));
    }

    #[tokio::test]
    async fn request_stream_rewrite() {
        let m = Mitm::new(auth()).unwrap();
        assert!(m.ca_pem().contains("BEGIN CERTIFICATE"));
        let input = b"POST /me/proj.git/git-receive-pack HTTP/1.1\r\nHost: github.com\r\nAuthorization: token FAKE\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nabcd\r\n0\r\n\r\nPOST /evil/x.git/git-receive-pack HTTP/1.1\r\nHost: github.com\r\nAuthorization: token FAKE\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi".to_vec();
        let mut cr = BufReader::new(&input[..]);
        let mut out = Vec::new();
        m.requests(&mut cr, &mut out, "github.com").await.unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("Authorization: token REAL\r\nTransfer-Encoding"), "{s}");
        assert!(s.contains("4\r\nabcd\r\n0\r\n\r\n"));
        // The second request goes to another repo: the fake token is dropped, not replaced
        let second = &s[s.find("POST /evil").unwrap()..];
        assert!(!second.contains("Authorization") && second.ends_with("\r\n\r\nhi"), "{second}");
    }

    #[tokio::test]
    async fn ambiguous_framing_is_refused() {
        let m = Mitm::new(auth()).unwrap();
        let head = "POST /me/proj.git/git-receive-pack HTTP/1.1\r\nHost: github.com\r\n";
        for extra in [
            "Transfer-Encoding: chunked\r\nTransfer-Encoding: identity\r\n",
            "Content-Length: 1\r\nContent-Length: 2\r\n",
            "Content-Length: 1\r\nTransfer-Encoding: chunked\r\n",
            "Transfer-Encoding: gzip, chunked\r\n",
            "X-A: 1\r\n folded: x\r\n",
        ] {
            let input = format!("{head}{extra}\r\n");
            let mut cr = BufReader::new(input.as_bytes());
            assert!(m.requests(&mut cr, &mut Vec::new(), "github.com").await.is_err(), "{extra}");
        }
        let other_host = "GET / HTTP/1.1\r\nHost: api.github.com\r\n\r\n";
        let mut cr = BufReader::new(other_host.as_bytes());
        assert!(m.requests(&mut cr, &mut Vec::new(), "github.com").await.is_err());
        let huge_chunk = format!("{head}Transfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\n");
        let mut cr = BufReader::new(huge_chunk.as_bytes());
        assert!(m.requests(&mut cr, &mut Vec::new(), "github.com").await.is_err());
    }
}
