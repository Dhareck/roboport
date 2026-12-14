//! Claude Code hooks that tell the pane why the agent waits
//!
//! A hook has no controlling terminal, so a wrapper puts the pane TTY path in
//! `ROBOPORT_TTY` and the hook writes OSC 7701 there. The same path works on
//! the host and in a DevVM

/// Write one OSC 7701 status to the pane, and never print or fail, so the hook makes no decision
fn report(kind: &str) -> String {
    format!(r#"[ -w "$ROBOPORT_TTY" ] && printf '\033]7701;roboport;{kind}\007' > "$ROBOPORT_TTY"; exit 0"#)
}

fn hook(matcher: Option<&str>, kind: &str) -> serde_json::Value {
    let mut v = serde_json::json!({ "hooks": [{ "type": "command", "command": report(kind) }] });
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
            "UserPromptSubmit": [hook(None, "clear")],
            "Stop": [hook(None, "clear")],
        }
    })
    .to_string()
}

/// `claude ARGS` -> `sh -c 'ROBOPORT_TTY=$(tty) exec "$@"' sh claude --settings JSON ARGS`
pub fn wrap(argv: Vec<String>) -> Vec<String> {
    let mut it = argv.into_iter();
    let mut out: Vec<String> =
        ["/bin/sh", "-c", r#"ROBOPORT_TTY=$(tty) exec "$@""#, "sh"].map(String::from).into();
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
}
