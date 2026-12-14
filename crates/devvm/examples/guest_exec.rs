//! Debug tool: run one command through a guest agent and print its output
//! Usage: guest_exec <vsock socket> <program> [args...]

use std::time::Duration;

use roboport_devvm::guest;
use roboport_proto::Size;
use roboport_proto::guest::{Exec, GuestToHost, HostToGuest};
use tokio::io::AsyncWriteExt;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let socket = args.next().expect("socket path");
    let argv: Vec<String> = args.collect();
    let (mut r, mut w, version) = guest::connect(socket.as_ref(), Duration::from_secs(20)).await?;
    eprintln!("guest ready, protocol {version}");
    let env = vec![("PATH".into(), "/home/agent/.local/bin:/usr/local/bin:/usr/bin:/bin".into()), ("HOME".into(), "/home/agent".into())];
    w.send(&HostToGuest::Exec(Exec { id: 1, argv, env, cwd: "/home/agent".into(), size: Size { cols: 80, rows: 24 } })).await?;
    let mut out = tokio::io::stdout();
    while let Some(msg) = r.recv().await? {
        match msg {
            GuestToHost::Output { data, .. } => out.write_all(&data).await?,
            GuestToHost::Exited { code, .. } => {
                out.flush().await?;
                eprintln!("exit code {code}");
                break;
            }
            other => eprintln!("{other:?}"),
        }
    }
    w.send(&HostToGuest::Shutdown).await?;
    Ok(())
}
