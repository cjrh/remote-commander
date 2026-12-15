# Remote Commander

Let a sandboxed coding agent run specific commands on your Linux desktop.
For example, the agent can look up a pull request using your host’s GitHub
login while you keep the credentials outside the sandbox.

```sh
remote-command gh pr view 42 --repo owner/repo
```

You choose which commands to allow and whether to approve each request.
The server denies everything else.

## Get started

You need a Linux desktop with a systemd user session and `~/.local/bin` on
your `PATH`.

1. Download the [latest AppImage](https://github.com/cjrh/remote-commander/releases/latest),
   save it somewhere permanent, make it executable, and launch it.
2. In **Setup**, select **Install server and client**, then **Start server**.
3. In **Permissions**, enter `/usr/bin/printf hello`, leave **Ask every time**
   checked, and select **Save permission**.
4. Run `remote-command printf hello` in a terminal.
5. In **Activity**, select **Review**, check the command, and select
   **Allow once**. Your terminal should print `hello`.

You have 60 seconds to approve a request. Closing the window hides it in the
tray when available, and new requests reopen it. If you quit the app, reopen
it to approve requests. The server keeps running until you select **Stop
server** or end your user session.

## Use GitHub with Playpen

Sign in to `gh` on the host. Find its path with `command -v gh`, then save
this permission using your path and repository. Keep `{n}` as written to
allow any positive pull request number.

```text
/usr/bin/gh pr view {n} --repo owner/repo
```

From your project directory, start an agent with access to the client and
the server’s Unix socket. Replace `codex` with `claude`, `agy`, or `pi` as needed.

```sh
playpen --profile coding-agent \
  --ro "$HOME/.local/bin/remote-command" \
  --ro "$XDG_RUNTIME_DIR/remote-commander/control.sock" \
  -- codex
```

Ask the agent to run the example at the top with your repository and PR
number. Commands run from `/` on the host, so include `--repo` explicitly.
Restart the sandbox after updating the client or recreating the socket.

**Check what Playpen shares.** Its coding-agent profile can expose `GH_TOKEN`
and `gh` config files independently. Unset `GH_TOKEN` before launch and check
the dry run for credential files, SSH sockets, and broker state.

## Permissions and history

- Save an absolute executable path and exact arguments. The client uses the
  program name. Quoting groups arguments, and no shell runs.
- Commands run as you. Output goes straight to the client. Avoid interpreters,
  programs the agent can modify, and commands that reveal secrets.
- The optional project filter uses a path supplied by the client. Any client
  running as your user with socket access can claim that path.
- **Activity** shows up to 300 requests, pending first. History keeps roughly
  10,000 entries for up to eight hours. It records matched arguments but
  omits output. Keep secrets out of rules.

Commands have 30 seconds to finish and 1 MiB each for stdout and stderr.
They receive no interactive input. For server logs, run
`journalctl --user -u remote-commander.service`.

## Development

Use Rust 2024 tooling and build all three binaries together. Tests use
`systemd-socket-activate`. Packaging requires `just`, `appimagetool`, and `curl`.

```sh
cargo build --locked --bins
cargo test --locked
cargo clippy --all-targets -- -D warnings
just appimage
```

The AppImage in `target/appimage/` bundles the GUI, server, and client.

To release from a clean, up-to-date `main`, preview with `cargo release patch`.
Run `cargo release patch --execute` to push the commit and tag. GitHub Actions
tests, builds, and publishes the x86-64 AppImage. Running **Release AppImage**
manually tests packaging without publishing.

[MIT licence](LICENSE)
