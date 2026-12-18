//! A pi extension that tells the pane the session id, so a restore can continue that session.
//! pi reports its own state with OSC 7501, so the extension does nothing else
//!
//! pi loads an extension from a file only, so a wrapper writes it to a fixed file in the cache folder
//! of the user. The rename makes the write atomic, so pi never reads half a file, and no temporary
//! folder stays behind. The same wrapper works on the host and in a DevVM

/// Writes OSC 7701 `session=<id>` on each session start: the id changes after `/new`, `/fork` and `/resume`.
/// Only a lower case UUID passes, and a failure stays silent, so pi never stops because of it
pub const EXTENSION: &str = r#"export default function (pi) {
  pi.on("session_start", (_event, ctx) => {
    try {
      const id = ctx.sessionManager.getSessionId();
      if (/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id)) {
        process.stdout.write("\u001b]7701;roboport;session=" + id + "\u0007");
      }
    } catch {}
  });
}
"#;

/// `$1` is the extension, `$2` the program, `$3` the message when the program is missing
const SCRIPT: &str = r#"command -v "$2" >/dev/null || { echo "roboport: $3" >&2; exit 127; }; d="${XDG_CACHE_HOME:-$HOME/.cache}/roboport/pi" && mkdir -p "$d" && printf %s "$1" > "$d/roboport.js.$$" && mv -f "$d/roboport.js.$$" "$d/roboport.js" && c=$2 && shift 3 && exec "$c" -e "$d/roboport.js" "$@""#;

fn missing(program: &str, in_vm: bool) -> String {
    if in_vm {
        format!(
            "'{program}' is not installed in the VM. Add pi to the [devvm] setup script; see 'pi in a DevVM' in docs/devvm.md"
        )
    } else {
        format!(
            "'{program}' is not on your PATH. Install pi; a shell function or an alias named '{program}' is not used"
        )
    }
}

/// `pi ARGS` -> `sh -c SCRIPT sh EXTENSION pi MESSAGE ARGS`, which runs `pi -e FILE ARGS`
pub fn wrap(argv: Vec<String>, in_vm: bool) -> Vec<String> {
    let mut it = argv.into_iter();
    let program = it.next().unwrap_or_default();
    let mut out: Vec<String> = ["/bin/sh", "-c", SCRIPT, "sh", EXTENSION].map(String::from).into();
    out.push(missing(&program, in_vm));
    out.insert(5, program);
    out.extend(it);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// Runs the wrapper with a fake `pi` that prints its arguments and the extension file
    #[test]
    fn wrapper_writes_the_extension_and_puts_it_first() {
        let fake = std::env::temp_dir().join(format!("roboport-fake-pi-{}", std::process::id()));
        std::fs::write(&fake, "#!/bin/sh\nfor a in \"$@\"; do echo \"ARG:$a\"; done; cat \"$2\"\n").unwrap();
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let mut argv = wrap(vec![fake.to_string_lossy().into_owned(), "--continue".into()], false);
        argv.push("fix the tests".into());
        let cache = std::env::temp_dir().join(format!("roboport-pi-cache-{}", std::process::id()));
        let out = Command::new(&argv[0]).args(&argv[1..]).env("XDG_CACHE_HOME", &cache).output().unwrap();
        std::fs::remove_file(&fake).unwrap();
        let files: Vec<_> =
            std::fs::read_dir(cache.join("roboport/pi")).unwrap().map(|e| e.unwrap().file_name()).collect();
        std::fs::remove_dir_all(&cache).unwrap();
        assert_eq!(files, ["roboport.js"], "no temporary file stays");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let text = String::from_utf8(out.stdout).unwrap();
        let (args, file) = text.split_at(text.find("export default").unwrap());
        let args: Vec<&str> = args.lines().collect();
        assert_eq!(args[0], "ARG:-e");
        assert!(args[1].ends_with("/roboport/pi/roboport.js"), "{args:?}");
        assert_eq!(&args[2..], ["ARG:--continue", "ARG:fix the tests"]);
        assert_eq!(file, EXTENSION);
    }

    #[test]
    fn a_missing_program_gives_a_message_for_the_place() {
        let run = |in_vm| {
            let argv = wrap(vec!["roboport-no-such-pi".into()], in_vm);
            let out = Command::new(&argv[0]).args(&argv[1..]).output().unwrap();
            assert_eq!(out.status.code(), Some(127));
            String::from_utf8(out.stderr).unwrap()
        };
        let host = run(false);
        assert!(
            host.contains("'roboport-no-such-pi' is not on your PATH") && host.contains("shell function"),
            "{host}"
        );
        let vm = run(true);
        assert!(vm.contains("not installed in the VM") && vm.contains("docs/devvm.md"), "{vm}");
    }

    /// Loads the extension in node with a fake `pi` and returns what it wrote for a session id
    fn run_extension(id: &str) -> Option<String> {
        if Command::new("node").arg("--version").output().is_err() {
            eprintln!("node is not installed; skipping");
            return None;
        }
        let dir = std::env::temp_dir().join(format!("roboport-pi-ext-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ext.mjs"), EXTENSION).unwrap();
        let main = format!(
            r#"import ext from "./ext.mjs";
const handlers = {{}};
ext({{ on: (name, f) => (handlers[name] = f) }});
handlers.session_start({{ reason: "startup" }}, {{ sessionManager: {{ getSessionId: () => {id:?} }} }});
handlers.session_start({{}}, {{}});"#
        );
        std::fs::write(dir.join("main.mjs"), main).unwrap();
        let out = Command::new("node").arg(dir.join("main.mjs")).output().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        Some(String::from_utf8(out.stdout).unwrap())
    }

    #[test]
    fn extension_writes_only_a_valid_session_id() {
        let id = "019b2f6e-6c1a-7d3e-9a4b-2c8d1e0f3a5b";
        let Some(out) = run_extension(id) else { return };
        assert_eq!(out, format!("\x1b]7701;roboport;session={id}\x07"));
        assert_eq!(run_extension("x;rm -rf").unwrap(), "");
        assert_eq!(run_extension("019B2F6E-6C1A-7D3E-9A4B-2C8D1E0F3A5B").unwrap(), "");
    }
}
