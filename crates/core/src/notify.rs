//! Desktop notifications with `notify-send`

use std::io::Read;
use std::process::{Command, Stdio};

/// Name of the action that a click on the notification body runs
const ACTION: &str = "default";

fn args(title: &str, body: &str, action: bool) -> Vec<String> {
    let mut a = vec!["-a".to_owned(), "roboport".to_owned()];
    if action {
        a.push(format!("--action={ACTION}=Open"));
    }
    // "--" keeps a title that starts with "-" from being an option
    a.extend(["--".to_owned(), title.to_owned(), body.to_owned()]);
    a
}

fn command(args: &[String], pipe_stdout: bool) -> Command {
    let mut c = Command::new("notify-send");
    c.args(args).stdin(Stdio::null()).stderr(Stdio::null());
    c.stdout(if pipe_stdout { Stdio::piped() } else { Stdio::null() });
    c
}

/// Show a notification and do not wait for it, a missing notify-send is fine
pub fn send(title: &str, body: &str) {
    if let Ok(mut c) = command(&args(title, body, false), false).spawn() {
        std::thread::spawn(move || c.wait());
    }
}

/// Show a notification with an action, and call `on_click` when the user clicks it
///
/// This waits for the notification in a thread. A notify-send without
/// `--action` fails at once, and then the notification shows without the action.
pub fn send_clickable(title: &str, body: &str, on_click: impl FnOnce() + Send + 'static) {
    let title = title.to_owned();
    let body = body.to_owned();
    std::thread::spawn(move || {
        let Ok(mut child) = command(&args(&title, &body, true), true).spawn() else {
            return;
        };
        let mut out = String::new();
        if let Some(mut so) = child.stdout.take() {
            let _ = so.read_to_string(&mut out);
        }
        match child.wait() {
            Ok(st) if st.success() => {
                if out.trim() == ACTION {
                    on_click();
                }
            }
            // Old notify-send without --action
            _ => send(&title, &body),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_args() {
        assert_eq!(args("t", "b", false), ["-a", "roboport", "--", "t", "b"]);
    }

    #[test]
    fn action_args() {
        assert_eq!(args("-t", "b", true), ["-a", "roboport", "--action=default=Open", "--", "-t", "b"]);
    }
}
