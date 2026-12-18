# The roboport IDE demo. Regenerate the GIF with demos/generate.sh,
# which needs vhs, chromium, ttyd, ttyrec, ffmpeg and a built roboport.
# The demo runs in /tmp/roboport-demo, which generate.sh prepares:
# an isolated config, state and runtime folder, and a small git project.

Output ../docs/img/ide.gif
Set Shell bash
Set FontSize 15
Set Width 1440
Set Height 640
Set Framerate 15
Set TypingSpeed 40ms

# Setup, not recorded
Hide
Type "cd /tmp/roboport-demo/webapp"
Enter
Type "export PATH=/tmp/roboport-demo/bin:$PATH XDG_CONFIG_HOME=/tmp/roboport-demo/config XDG_STATE_HOME=/tmp/roboport-demo/state XDG_DATA_HOME=/tmp/roboport-demo/data ROBOPORT_RUNTIME_DIR=/tmp/roboport-demo/run"
Enter
Show

# The IDE opens; the first run starts the runner in the background
Type "roboport"
Enter
Sleep 3

# The composer: type a prompt, pick the demo harness, start
Ctrl+Space
Type "c"
Sleep 0.8
Type "add a hello world endpoint"
Tab
Right
Sleep 0.6
Enter
Sleep 2

# The sample agent works; the session plays by itself
Sleep 12

# Split the pane to the right and look at the history
Ctrl+Space
Type "v"
Sleep 1
Type "git --no-pager log --oneline"
Enter
Sleep 2

# Show the keys, then close the popup
Ctrl+Space
Type "?"
Sleep 3
Escape
Sleep 0.5

# Quit the IDE; the threads keep running
Ctrl+Space
Type "q"
Sleep 1