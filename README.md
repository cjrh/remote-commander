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
3. In **Permissions**, enter `printf`, leave **Ask every time**
   selected, and select **Save permission**.
4. Run `remote-command printf hello` in a terminal.
5. In **Activity**, select **Review**, check the command, and select
   **Allow once**. Your terminal should print `hello`.

You have 60 seconds to approve a request. Closing the window hides it in the
tray when available. Each new request needing approval opens **Activity**
if the window is hidden or in the background. Requests that run automatically
do not interrupt you. If you quit the app, reopen it to approve requests. The server keeps running until you select **Stop
server** or end your user session.

## Use GitHub with Playpen

Sign in to `gh` on the host. Save **gh** in **Permissions** and keep **Ask
every time** selected. Review the full request before approving it. A name
allows every subcommand, including those that can print credentials.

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

Choose **Always allow** in **Review** to approve this request and save that
choice for the entire displayed permission, including any wildcard and
project filter. In **Permissions**, switch a saved rule between **Ask every
time** and **Always allow**. This affects future requests. Other pending
requests still need a decision.

- Save one command name per entry. Use `*` for any number of characters
  or `?` for one, e.g. `git-*`. Arguments pass through unchanged.
- **Deny** applies last across all projects, after an Ask or Always allow
  match and before any prompt or execution. The server checks again after
  approval. Removing a denial leaves the original permission in place.
  A bare name blocks all arguments. Add literal, space-separated words for
  an exact argument match. A final `*` covers zero or more additional arguments.
  For example, `gh auth status *` also blocks plain `gh auth status`.
  This filters specific invocations and cannot guarantee credential isolation.
- Names match incoming requests even if the program isn’t installed yet.
  After approval, the server searches for an executable in order. A missing
  command returns 127. Existing absolute-path rules retain their argument
  restrictions. Rules requiring approval take priority.
- At startup the service reads the absolute directories on interactive
  Fish’s `PATH` (or its own `PATH` if `/usr/bin/fish` is absent). Restart
  after changing `PATH`. Newly installed programs in those directories
  work immediately. Aliases, functions and client-side PATH changes do not apply.
- After upgrading the GUI, use **Setup → Update server and client** before
  relying on deny rules. Older servers ignore them.
- Commands run as you. Output goes straight to the client. Avoid interpreters,
  programs the agent can modify, and commands that reveal secrets.
- The optional project filter uses a path supplied by the client. Any client
  running as your user with socket access can claim that path.
- **Activity** searches commands and statuses across the last eight hours.
  It loads at most 50 rows, including pending approvals first even during
  searches. History keeps roughly
  10,000 entries for up to eight hours. It records matched arguments but
  omits output. Keep secrets out of arguments.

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
