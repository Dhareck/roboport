//! Claude Code hooks that tell the pane why the agent waits
//!
//! A hook has no controlling terminal, so a wrapper puts the pane TTY path in
//! `ROBOPORT_TTY` and the hook writes OSC 7701 there. The same path works on
//! the host and in a DevVM

/// Write one OSC 7701 status to the pane, and never print or fail, so the hook makes no decision
fn report(kind: &str) -> String {
    format!(r#"[ -w "$ROBOPORT_TTY" ] && printf '\033]7701;roboport;{kind}\007' > "$ROBOPORT_TTY"; exit 0"#)
}

/// Reads the JSON that Claude gives the hook on stdin and writes its `session_id` to the pane as OSC 7701.
/// Only a lower case UUID passes, and a failure stays silent, so the hook makes no decision
const REPORT_SESSION: &str = r#"sid=$(sed -n 's/.*"session_id" *: *"\([0-9a-f-]\{36\}\)".*/\1/p' | head -n 1); [ -n "$sid" ] && [ -w "$ROBOPORT_TTY" ] && printf '\033]7701;roboport;session=%s\007' "$sid" > "$ROBOPORT_TTY"; exit 0"#;

fn hook(matcher: Option<&str>, kind: &str) -> serde_json::Value {
    command_hook(matcher, &report(kind))
}

fn command_hook(matcher: Option<&str>, command: &str) -> serde_json::Value {
    let mut v = serde_json::json!({ "hooks": [{ "type": "command", "command": command }] });
    if let Some(m) = matcher {
        v["matcher"] = m.into();
    }
    v
}

pub fn settings() -> String {
    serde_json::json!({
        "hooks": {
            // All 3 dialogs are permission requests, the tool name gives the kind
            "PermissionRequest": [
                hook(Some("^AskUserQuestion$"), "question"),
                hook(Some("^ExitPlanMode$"), "plan"),
                hook(Some("^(?!AskUserQuestion$|ExitPlanMode$).*"), "permission"),
            ],
            "Notification": [hook(Some("^elicitation_dialog$"), "question")],
            "PostToolUse": [hook(None, "clear")],
            "PostToolUseFailure": [hook(None, "clear")],
            // The conversation id changes after /clear and after a resume, so each prompt reports it again
            "SessionStart": [command_hook(None, REPORT_SESSION)],
            "UserPromptSubmit": [hook(None, "clear"), command_hook(None, REPORT_SESSION)],
            "Stop": [hook(None, "clear")],
        }
    })
    .to_string()
}

/// `claude ARGS` -> `sh -c 'ROBOPORT_TTY=$(tty) exec "$@"' sh claude --settings JSON ARGS`
pub fn wrap(argv: Vec<String>) -> Vec<String> {
    let mut it = argv.into_iter();
    let mut out: Vec<String> = ["/bin/sh", "-c", r#"ROBOPORT_TTY=$(tty) exec "$@""#, "sh"].map(String::from).into();
    out.extend(it.next());
    out.push("--settings".into());
    out.push(settings());
    out.extend(it);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_keeps_args_after_settings() {
        let w = wrap(vec!["claude".into(), "--model".into(), "x".into()]);
        assert_eq!(&w[..5], ["/bin/sh", "-c", r#"ROBOPORT_TTY=$(tty) exec "$@""#, "sh", "claude"]);
        assert_eq!(w[5], "--settings");
        assert_eq!(&w[7..], ["--model", "x"]);
        let v: serde_json::Value = serde_json::from_str(&w[6]).unwrap();
        assert_eq!(v["hooks"]["PermissionRequest"].as_array().unwrap().len(), 3);
    }

    /// Runs the hook command of an event with `stdin` as the JSON of Claude; returns what reached the TTY file
    fn run_session_hook(event: &str, stdin: &str) -> String {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let v: serde_json::Value = serde_json::from_str(&settings()).unwrap();
        let cmd =
            v["hooks"][event].as_array().unwrap().last().unwrap()["hooks"][0]["command"].as_str().unwrap().to_owned();
        let tty = std::env::temp_dir().join(format!("roboport-hook-{}-{event}", std::process::id()));
        std::fs::write(&tty, "").unwrap();
        let mut child =
            Command::new("/bin/sh").args(["-c", &cmd]).env("ROBOPORT_TTY", &tty).stdin(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        assert!(child.wait().unwrap().success(), "the hook must never fail");
        let out = std::fs::read_to_string(&tty).unwrap();
        std::fs::remove_file(&tty).unwrap();
        out
    }

    #[test]
    fn session_hook_writes_the_conversation_id_to_the_tty() {
        let json = r#"{"session_id":"08ded164-0078-48e5-9104-466c4a74a73c","transcript_path":"/x","hook_event_name":"UserPromptSubmit"}"#;
        for event in ["SessionStart", "UserPromptSubmit"] {
            assert_eq!(
                run_session_hook(event, json),
                "\x1b]7701;roboport;session=08ded164-0078-48e5-9104-466c4a74a73c\x07",
                "{event}"
            );
        }
        // Spaces around the colon are fine; text that is not an id writes nothing
        let spaced = r#"{"a":1, "session_id" : "2873f671-3f3d-406e-8468-7aebb93747de"}"#;
        assert!(run_session_hook("SessionStart", spaced).contains("session=2873f671-3f3d-406e-8468-7aebb93747de"));
        assert_eq!(run_session_hook("SessionStart", r#"{"session_id":"x;rm -rf /"}"#), "");
        assert_eq!(run_session_hook("SessionStart", ""), "");
    }
}
