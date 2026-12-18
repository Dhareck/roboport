//! One task per client connection

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use roboport_core::policy;
use roboport_proto::*;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::Instant;

use crate::state::{ImagesSeen, Runner, RunnerEvent, View};

/// Minimum time between two screen updates to one client
const FRAME: Duration = Duration::from_millis(8);

struct Conn {
    runner: Arc<Runner>,
    id: u64,
    profile: Profile,
    hello: bool,
    subscribed: bool,
    view: Option<View>,
    /// Images that the client has, for each pane. It stays over attach, so the runner can
    /// free the images of the thread that the client left
    images: HashMap<PaneId, ImagesSeen>,
    /// The view changed and needs a render now
    dirty: bool,
    out: Vec<ServerMsg>,
}

pub async fn serve<R, W>(runner: Arc<Runner>, mut rd: R, mut wr: W, profile: Profile) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut events = runner.subscribe();
    let mut generation = runner.generation();
    let mut shutdown = runner.shutdown_signal();
    let mut conn = Conn {
        id: runner.next_conn(),
        runner,
        profile,
        hello: false,
        subscribed: false,
        view: None,
        images: HashMap::new(),
        dirty: false,
        out: Vec::new(),
    };
    let mut dec = FrameDecoder::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut last_frame = Instant::now() - FRAME;
    // Replies of slow requests that run in their own task
    let (late_tx, mut late_rx) = tokio::sync::mpsc::unbounded_channel::<ServerMsg>();

    loop {
        tokio::select! {
            Some(m) = late_rx.recv() => conn.out.push(m),
            n = rd.read(&mut buf) => {
                let n = n?;
                if n == 0 {
                    break;
                }
                dec.push(&buf[..n]);
                while let Some(msg) = dec.next_msg::<ClientMsg>()? {
                    if let ClientMsg::Fetch(id) = msg && conn.hello {
                        let (r, p, tx) = (Arc::clone(&conn.runner), conn.profile, late_tx.clone());
                        tokio::spawn(async move {
                            let _ = tx.send(match r.fetch(p, id).await {
                                Ok(s) => ServerMsg::Fetched(s),
                                Err(e) => ServerMsg::Error(format!("{e:#}")),
                            });
                        });
                        continue;
                    }
                    if let ClientMsg::Review(id) = msg && conn.hello {
                        let (r, p, tx) = (Arc::clone(&conn.runner), conn.profile, late_tx.clone());
                        tokio::spawn(async move {
                            let _ = tx.send(match r.review(p, id).await {
                                Ok(v) => ServerMsg::Reviewed(v),
                                Err(e) => ServerMsg::Error(format!("{e:#}")),
                            });
                        });
                        continue;
                    }
                    if let ClientMsg::ArchiveThread(id) = msg && conn.hello {
                        let (r, p, tx) = (Arc::clone(&conn.runner), conn.profile, late_tx.clone());
                        tokio::spawn(async move {
                            let msg = match r.archive_by_user(p, id).await {
                                Ok(_) => match r.archive_list(p) {
                                    Ok(list) => ServerMsg::Archive(list),
                                    Err(e) => ServerMsg::Error(format!("{e:#}")),
                                },
                                Err(e) => ServerMsg::Error(format!("{e:#}")),
                            };
                            let _ = tx.send(msg);
                        });
                        continue;
                    }
                    if let Err(e) = conn.handle(msg) {
                        conn.out.push(ServerMsg::Error(e.to_string()));
                    }
                }
            }
            ev = events.recv() => match ev {
                Ok(ev) => conn.on_event(ev),
                Err(RecvError::Lagged(_)) => {
                    if conn.subscribed {
                        conn.out.push(ServerMsg::Threads(conn.runner.list(conn.profile)));
                    }
                }
                Err(RecvError::Closed) => break,
            },
            _ = generation.changed(), if conn.view.is_some() => {
                tokio::time::sleep_until(last_frame + FRAME).await;
                conn.dirty = true;
            }
            _ = shutdown.changed() => break,
        }
        if conn.dirty {
            conn.dirty = false;
            conn.render();
            last_frame = Instant::now();
        }
        if !conn.out.is_empty() {
            let mut bytes = Vec::new();
            for m in conn.out.drain(..) {
                bytes.extend(encode(&m));
            }
            wr.write_all(&bytes).await?;
            wr.flush().await?;
        }
    }
    Ok(())
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.runner.detach(self.id);
        if self.subscribed {
            self.runner.ide_connected(false);
        }
    }
}

impl Conn {
    fn handle(&mut self, msg: ClientMsg) -> Result<()> {
        let r = Arc::clone(&self.runner);
        let p = self.profile;
        match msg {
            ClientMsg::Hello { version, .. } => {
                let hello = ServerMsg::Hello {
                    version: PROTOCOL_VERSION,
                    runner_version: env!("CARGO_PKG_VERSION").into(),
                    profile: p,
                    threads: r.list(p).len() as u32,
                };
                // The client reads the Hello and the Error, so it can tell the user what to do
                self.out.push(hello);
                if version != PROTOCOL_VERSION {
                    bail!("protocol version {version} is not supported, the runner uses {PROTOCOL_VERSION}");
                }
                self.hello = true;
                return Ok(());
            }
            ClientMsg::DeclareProfile(req) => {
                self.profile = policy::lower(p, req);
                return Ok(());
            }
            _ if !self.hello => bail!("send Hello first"),
            _ => {}
        }
        match msg {
            ClientMsg::Hello { .. } | ClientMsg::DeclareProfile(_) => {}
            ClientMsg::ListThreads => self.out.push(ServerMsg::Threads(r.list(p))),
            ClientMsg::Subscribe => {
                if !self.subscribed {
                    r.ide_connected(true);
                }
                self.subscribed = true;
                self.out.push(ServerMsg::Threads(r.list(p)));
                self.out.extend(r.approvals(p).into_iter().map(ServerMsg::Approval));
            }
            ClientMsg::CreateThread(req) => {
                let id = r.create_thread(p, req)?;
                self.out.push(ServerMsg::Created(id));
            }
            ClientMsg::KillThread { id, with_helpers } => r.kill_thread(p, id, with_helpers)?,
            ClientMsg::RenameThread { id, name } => r.rename(p, id, &name)?,
            ClientMsg::Attach { thread, viewport } => {
                let view = View { conn: self.id, thread, viewport: viewport.clamped(), seen: HashMap::new() };
                r.attach(p, &view)?;
                if let Some(info) = r.thread_info(p, thread) {
                    self.out.push(ServerMsg::ThreadUpdated(info));
                }
                self.view = Some(view);
                self.dirty = true;
            }
            ClientMsg::Detach => {
                self.view = None;
                r.detach(self.id);
            }
            ClientMsg::Resize { viewport } => {
                if let Some(v) = &mut self.view {
                    v.viewport = viewport.clamped();
                    r.attach(p, v)?;
                    self.dirty = true;
                }
            }
            ClientMsg::Input { pane, event } => r.input(p, pane, event)?,
            ClientMsg::PasteImage { pane, png } => r.paste_image(p, pane, png)?,
            ClientMsg::NewTab { thread, command } => r.new_tab(p, thread, command)?,
            ClientMsg::SelectTab { thread, index } => r.select_tab(p, thread, index)?,
            ClientMsg::MoveTab { thread, from, to } => r.move_tab(p, thread, from, to)?,
            ClientMsg::SwapTabs { thread, a, b } => r.swap_tabs(p, thread, a, b)?,
            ClientMsg::Split { pane, dir, command } => r.split(p, pane, dir, command)?,
            ClientMsg::ClosePane(pane) => r.close_pane(p, pane)?,
            ClientMsg::FocusPane(pane) => r.focus_pane(p, pane)?,
            ClientMsg::ToggleZoom(pane) => r.toggle_zoom(p, pane)?,
            ClientMsg::ResizePane { pane, dir, cells } => r.resize_pane(p, pane, dir, cells)?,
            ClientMsg::ResizeSplit { first, second, cells } => r.resize_split(p, first, second, cells)?,
            ClientMsg::Scroll { pane, delta } => r.scroll(p, pane, delta)?,
            ClientMsg::Search { pane, query } => r.search(p, pane, &query)?,
            ClientMsg::SearchStep { pane, forward } => r.search_step(p, pane, forward)?,
            ClientMsg::SearchEnd(pane) => r.search_end(p, pane)?,
            ClientMsg::OuterColors(c) => {
                if p == Profile::Owner {
                    r.set_outer_colors(c);
                }
            }
            ClientMsg::Approve { id, allow } => r.approve(p, id, allow)?,
            ClientMsg::ListSaved => self.out.push(ServerMsg::Saved(r.saved_list(p)?)),
            ClientMsg::RestoreSaved { ids } => {
                let result = r.restore_saved(p, &ids);
                // A failed restore still changes the offer
                if let Ok(list) = r.saved_list(p) {
                    self.out.push(ServerMsg::Saved(list));
                }
                result?
            }
            ClientMsg::DismissSaved => {
                r.dismiss_saved(p)?;
                self.out.push(ServerMsg::Saved(r.saved_list(p)?));
            }
            ClientMsg::Shutdown => {
                if p != Profile::Owner {
                    bail!("only the owner can stop the runner");
                }
                r.shutdown();
            }
            ClientMsg::Capture(id) => self.out.push(ServerMsg::Captured(r.capture(p, id)?)),
            ClientMsg::Fetch(_) | ClientMsg::Review(_) | ClientMsg::ArchiveThread(_) => bail!("send Hello first"),
            ClientMsg::MarkDone { thread, done, hint, recap } => {
                r.mark_done(p, thread, done, hint, recap.as_deref())?
            }
            ClientMsg::ListArchive => self.out.push(ServerMsg::Archive(r.archive_list(p)?)),
            ClientMsg::ShowArchive(id) => self.out.push(ServerMsg::Archive(vec![r.archive_show(p, id)?])),
            ClientMsg::RestoreArchive(id) => {
                let sid = r.archive_restore(p, id)?;
                self.out.push(ServerMsg::Created(sid));
            }
            ClientMsg::RemoveArchive(id) => self.out.push(ServerMsg::Archive(r.archive_remove(p, id)?)),
            ClientMsg::Ping => self.out.push(ServerMsg::Pong),
        }
        Ok(())
    }

    fn attached_to(&self, thread: ThreadId) -> bool {
        self.view.as_ref().is_some_and(|v| v.thread == thread)
    }

    fn on_event(&mut self, ev: RunnerEvent) {
        if !self.hello {
            return;
        }
        match ev {
            RunnerEvent::Thread(id) => {
                if (self.subscribed || self.attached_to(id))
                    && let Some(info) = self.runner.thread_info(self.profile, id)
                {
                    self.out.push(ServerMsg::ThreadUpdated(info));
                }
            }
            RunnerEvent::Removed(id) => {
                if self.subscribed {
                    self.out.push(ServerMsg::ThreadRemoved(id));
                }
                if self.attached_to(id) {
                    self.view = None;
                    self.out.push(ServerMsg::Detached);
                }
            }
            RunnerEvent::Notify { thread, pane, title, body } => {
                let visible = self.runner.thread_info(self.profile, thread).is_some();
                if visible && (self.subscribed || self.attached_to(thread)) {
                    self.out.push(ServerMsg::Notify { thread, pane, title, body });
                }
            }
            RunnerEvent::Approval(info) => {
                if self.subscribed && self.profile == Profile::Owner {
                    self.out.push(ServerMsg::Approval(info));
                }
            }
            RunnerEvent::ApprovalDone(id) => {
                if self.subscribed && self.profile == Profile::Owner {
                    self.out.push(ServerMsg::ApprovalDone(id));
                }
            }
            RunnerEvent::Clipboard { thread, text } => {
                if self.attached_to(thread) {
                    self.out.push(ServerMsg::SetClipboard(text));
                }
            }
        }
    }

    fn render(&mut self) {
        let Some(view) = &mut self.view else { return };
        self.out.extend(self.runner.render_images(view, &mut self.images));
        match self.runner.render(view) {
            Some(updates) => self.out.extend(updates.into_iter().map(ServerMsg::PaneUpdate)),
            None => {
                self.view = None;
                self.out.push(ServerMsg::Detached);
            }
        }
    }
}
