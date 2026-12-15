# Remote Commander

A Linux desktop manager and local command broker for sandboxed clients. The
client sends an argument vector over a Unix socket. A systemd user service
runs permitted operations with the host user's access. The GUI can quit
without stopping the service.

## Install

1. Keep the AppImage in a stable directory and launch it. It registers a
   desktop entry and icon for your account.
2. In **Setup**, select **Install server and client**. This copies
   `remote-command-server` and `remote-command` to `~/.local/bin`, installs
   `remote-commander.{service,socket}` under `$XDG_CONFIG_HOME/systemd/user`
   (normally `~/.config/systemd/user`), and reloads the systemd user manager.
   Make sure `~/.local/bin` is on PATH. Updating replaces those files and
   restarts a running server. Updates can interrupt requests.
3. Choose **Start server**. Both the socket and service run in your user session.
   **Stop server** stops both. Starting does not enable automatic login startup.
4. Save an exact permission in **Permissions**. Start with `/usr/bin/printf hello`
   and leave **Ask every time** checked. In a terminal run
   `remote-command printf hello`. In **Activity**, select **Review**, verify the command, then select **Allow once**.
   Without approval the request expires after 60 seconds.

Closing hides the window if a StatusNotifier tray host is available. Use
**Open Remote Commander** or **Quit** in the tray. New approvals reopen a
hidden window. Without a tray host, closing quits the GUI. A fully exited
GUI cannot display approvals until reopened.

## GitHub through Playpen

Authenticate with `gh` on the host. Use `command -v gh` to find its absolute
path. For example, save this permission after adjusting the executable path
and repository.

```text
/usr/bin/gh pr view {n} --repo owner/repo
```

With the server running, try the matching client command from your project.

```sh
remote-command gh pr view 42 --repo owner/repo
```

Expose only the installed client and the socket to Playpen. Run from a project
directory. Start a fresh sandbox after replacing the client or recreating the
socket because individual file mounts retain the old inode.

```sh
playpen --profile coding-agent \
  --ro "$HOME/.local/bin/remote-command" \
  --ro "$XDG_RUNTIME_DIR/remote-commander/control.sock" \
  -- remote-command gh pr view 42 --repo owner/repo
```

To launch an agent, replace the command after the final `--` with `codex`,
`claude`, `agy` or `pi`. Tell it to call `remote-command gh ...`. Do not
export GH_TOKEN or expose keyrings, SSH agents, credential files, broker
state, or writable host executables to the sandbox. Playpen can independently
expose gh config and agent state. Review its dry run and avoid file-backed
tokens if the goal is to keep credentials away from the agent.

## Permission model

- No commands are allowed initially. Enter an absolute trusted executable and
  exact arguments. Shell-style quoting groups words. There is no shell
  evaluation. The client supplies the basename and arguments in the same order.
  A whole argument `{n}` matches a positive decimal 32-bit unsigned integer
  with at most ten digits.
  Saving the same command replaces its project filter and approval setting.
- The reported project directory is a convenience filter for the named
  directory and descendants. A client can forge it. Every client able to
  connect as your UID can request any rule. Host commands run from `/` to
  avoid loading checkout-controlled configuration. Specify repositories
  explicitly. Only selected host variables are passed to commands.
- Review every permission as an operation performed with your account.
  Never allow token-printing commands, interpreters, agent-writable programs,
  or commands that load untrusted hooks. A permitted program can still
  reveal secrets or perform writes. No output redaction is applied.
- The socket at `$XDG_RUNTIME_DIR/remote-commander/control.sock` has mode
  0600. The service checks the peer UID. Read-only socket mounts still allow
  requests. Keep the manager and its database outside the client's sandbox.
- The protocol uses one length-prefixed JSON request and response. No stdin
  or interactive TTY is passed. The broker buffers up to 1 MiB per output
  stream, accepts 16 KiB requests, runs up to eight connections, and gives
  a command 30 seconds. The client returns the program exit code. Broker
  errors use 124 (timeout), 125 (failure) and 126 (denial).
- SQLite stores permissions and eight hours of history in
  `$XDG_STATE_HOME/remote-commander/history.sqlite3` (normally under
  `~/.local/state`). Matched command arguments are recorded. Never put
  secrets in rules. Unmatched arguments and command output are omitted.
  Activity shows up to 300 entries with pending requests first. Expired
  rows are pruned on database open and every minute while serving. History
  is capped at roughly 10,000 rows, with active requests retained until resolved.

## Build and test

Use Rust 2024 edition tooling. Cargo fetches a pinned revision of
[iced-themer](https://github.com/cjrh/iced-themer).
Build all three binaries together so the GUI can find its helpers.

```sh
cargo build --locked --bins
cargo test --locked
cargo clippy --all-targets -- -D warnings
just appimage
./target/appimage/remote-commander-x86_64.AppImage
```

The integration test uses systemd-socket-activate in a temporary directory.
The AppImage recipe requires just, appimagetool and curl. It builds for the
host architecture and libc, bundling all three executables and the desktop
assets. A compatible Linux system with a graphical session, GPU drivers and
a systemd user manager is required. The server runs outside the AppImage
mount after installation. Use `journalctl --user -u remote-commander.service`
for diagnostics.

## GitHub releases

From a clean, up-to-date `main` branch with cargo-release installed, preview
a patch release with `cargo release patch`. When ready, run
`cargo release patch --execute` to bump the version, commit and push to
`origin` with a `vX.Y.Z` tag. The package is never published to crates.io.

The tag triggers GitHub Actions to verify the version, run tests, build
and smoke-test the x86-64 AppImage on Ubuntu 24.04, and attach it to a
GitHub release before publishing. To test packaging without publishing,
run **Release AppImage** manually from the Actions tab.

## Licence

[MIT](LICENSE)
