# CodeDeck

CodeDeck is zerodeck's client for [T3 Code](https://github.com/pingdotgg/t3code)
servers. It is unofficial and not affiliated with T3 Code. It lists your
threads, follows them as they run, sends messages and answers approvals.
The code is in `rust/crates/codedeck`.

Press D on the desk launcher or run `codedeck` to open the app.

| Screen | Keys |
|---|---|
| Inbox | Left/Right switch between Needs you, Working, Done, Snoozed and Settled. Up/Down select rows across environments. Pinned threads appear first within each filter. Enter opens the selected row. N starts a thread. E opens environment settings. |
| Environments | Select a machine, add an SSH environment, or display the device public key. |
| Add environment | Enter a name and one or more SSH destinations separated by spaces. Tab switches fields. |
| Projects | Enter selects a project or **No Project**. P opens the project form. A lists archived threads. |
| Create project | Enter a title and an existing absolute folder path on the selected machine. Tab switches fields. |
| New thread | Type a first message and press Enter. Tab, or Up from the message, reaches the Project, Environment, Model and Settings rows; Up and Down move between them. Left and Right change a row in place, and Enter opens its list. From the message, Ctrl+P, Ctrl+E, Ctrl+M and Ctrl+T open the same lists. Choose No Project for a scratch thread on any environment. A project on several environments asks which one; a project on one does not. CodeDeck remembers the destination after launch. |
| Lists | The first nine rows are numbered: press the number to pick a row. Up/Down and Enter also work. Esc goes back. |
| Model list | S stars or unstars a model. D makes it the default, or clears the default. Shift+Up/Down reorders the starred models. |
| Archived threads | Select a thread and press Enter to restore it. |
| Thread | Type a message and press Enter to send. Fn arrows scroll a line, PgUp/PgDn scroll a page and End follows new text. Ctrl+K stops the run. Ctrl+A archives the thread. Tab opens thread actions, including Thread settings. A bar marks your messages, a dot starts each reply (lit while it arrives), `$` a command and `~` a file change. |
| Approval | Y accepts, A accepts for the session, D declines. N starts a new thread. Up/Down scroll the request a line, and can be held; Space or PgDn and PgUp scroll a page, Home and End jump. Esc dismisses it. Reopen the thread to see it again. |

An approval shows everything it asks for: the provider's prompt, the whole
command (or the file and its diff, or the tool and its arguments) and the
provider's reason. When it is longer than the screen, the corner shows which
lines are visible, such as `1-7 of 23`, and a scrollbar runs down the right
edge. Y, A and D work at any point.

F/Z/X/C act as Up/Left/Down/Right in lists and approvals. They type letters in
text fields and the thread composer. Esc goes back one screen. Brightness,
volume, mute and the desk's dim and blank timeouts work inside CodeDeck.

Starred models lead the model list in your order. A new thread starts with
the model D chose, when its environment offers it. Otherwise it starts with
the first starred model the environment offers, and with the server's default
only when it offers none of them. D stars the model if needed and leaves the
order alone; starring another model never moves the default off the one D
chose. D on that model clears the choice, and so does removing its star. The
list marks the model new threads will use as Default. The Model row names it,
and Left and Right step through the starred ones. Stars, their order and the default are saved with the other
preferences in `/data/codedeck/preferences.json` and apply to every environment.

Thread settings include the model, its provider-specific options, permissions and interaction mode. For a Git project, open Workspace and branch to select a checkout, switch branches, or create a worktree from a base branch. New threads start in Auto permissions. Settings in an existing thread apply on the server when selected.

In either composer, hold Fn+Enter to dictate using the default microphone. Release to finish transcription on the selected environment. Left/Right move the cursor. Edit the result before pressing Enter. Run `codedeck --host NAME voice-status` to check the transcription model and configured cloud providers. Streaming dictation uses the local model on that environment.

Run `codedeck --screenshot DIR` to render the app with canned data.
The reference images live in `rust/crates/codedeck/tests/screenshots/`.

## Pairing

The deck connects to each environment over SSH. T3 can keep listening on its
loopback interface. Run `codedeck key` on the deck, or select **Device key**
in environment settings. On first use this generates an Ed25519 key under
`/data/codedeck`. Copy the public key to a file on the environment.

Copy `tools/codedeck/codedeck-gate` and `tools/codedeck/install-gate` into
the same directory on that machine, then run as the account that runs T3:

```sh
./install-gate /path/to/t3 < /path/to/deck-public-key
```

The helper copies the gate to `~/.local/bin/codedeck-gate`, backs up an
existing `~/.ssh/authorized_keys` before editing it and appends this entry:

```text
command="<absolute-gate-path> <absolute-t3-path>",no-user-rc,no-pty,no-agent-forwarding,no-X11-forwarding,permitopen="127.0.0.1:3773",permitlisten="127.0.0.1:1" <deck-public-key> codedeck
```

Here `<deck-public-key>` is the algorithm and encoded public key, without
its trailing comment. The key's restrictions:

- the forced command allows only `pair`;
- `-L` only to 127.0.0.1:3773;
- `-R` blocked via permitlisten on port 1;
- no PTY, agent or X11 forwarding.

Port forwarding needs no session, so the forced command alone wouldn't limit
it. It's port 1 rather than `none` because OpenSSH rejects
`permitlisten="none"` in authorized_keys and then ignores the whole line,
while port 1 can't be bound by a non-root account. For that reason the
helper refuses to install for root, or where
`net.ipv4.ip_unprivileged_port_start` is 1 or lower. Run on a machine that
has the earlier line without `permitlisten`, it upgrades that line in place.

The gate's `pair` mints a five-minute pairing code and prints it. The
sessions it leads to get `orchestration:read` for subscriptions and server
configuration, `orchestration:operate` for thread and project actions, and
`source-control:write` for switching branches and creating worktrees.
Existing installations need the updated gate and a fresh pairing session for
those Git operations. In particular there's no `access:write`, which would let the
key revoke other clients' sessions and approve T3 Connect devices. So the
deck doesn't revoke its previous session when it re-pairs: it deletes the
old token, and since it re-pairs only in a session's last 7 days, the old
session lapses within a week. `install-gate` replaces a gate from before this
change in place.

On the deck, add destinations in the order CodeDeck should try them:

```text
codedeck add NAME [--jump USER@JUMP] USER@PRIMARY [USER@ALTERNATE ...]
```

A jump host needs an SSH identity authorized for forwarding to the
destination's SSH port. CodeDeck uses its device key for both hops.
OpenSSH records first-seen host keys in `/data/codedeck/known_hosts` and
rejects changed keys. CodeDeck keeps each tunnel open while connected, tries
alternate addresses on connection failure and retries offline machines with
backoff. It re-pairs when under seven days remain or a ticket request rejects
its token. The new token is saved before it requests revocation of its old
session ID. Rotation runs while CodeDeck is connected. Environment settings
and session files live under `/data/codedeck/environments` and
`/data/codedeck/sessions`.

## Commands

| Command | Action |
|---|---|
| `codedeck key` | Show the device public key |
| `codedeck hosts` | List SSH environments and legacy HTTP pairings |
| `codedeck threads` | List threads across environments, newest activity first |
| `codedeck projects` | List project IDs, titles and folders |
| `codedeck project PATH TITLE` | Create a project in an existing folder |
| `codedeck new PROJECT TEXT` | Start a thread in a project |
| `codedeck new - TEXT` | Start a No Project thread in the server's scratch project |
| `codedeck watch THREAD` | Follow a thread and show pending approval requests |
| `codedeck say THREAD TEXT` | Send a message |
| `codedeck approve THREAD REQUEST [accept\|session\|decline\|cancel] [FEEDBACK]` | Answer an approval |
| `codedeck stop THREAD` | Interrupt the active run |
| `codedeck archived` | List archived threads |
| `codedeck archive THREAD` / `codedeck unarchive THREAD` | Archive or restore a thread |
| `codedeck forget NAME` | Remove an environment from the list |

Use `--host NAME` before a command to select an environment. Legacy
direct HTTP pairings in `/data/codedeck/hosts` can still be used with
`codedeck pair URL CODE`. SSH environments handle pairing automatically.

When building a test image in a separate worktree, set `ZERODECK_LOCAL`
to the original checkout's private `local` directory before running make.
The build uses its existing test credentials to enable remote disk unlock.

## Protocol

T3 Code's RPC runs over one WebSocket at `/ws` and uses Effect RPC's JSON
encoding:

- **Auth.** The pairing code is exchanged at `/oauth/token` (OAuth token
  exchange) for a bearer session. Each connection first buys a five-minute
  ticket from `/api/auth/websocket-ticket` and passes it as `wsTicket`, with
  `orchestrationProtocol=2`.
- **Messages.** Each text frame holds one message or an array of them. A
  request is `{"_tag":"Request","id","tag":METHOD,"payload","headers":[]}`.
- **Replies.** Streams answer with `Chunk` messages, and the server waits
  for an `Ack` after each one. A request ends with an `Exit` holding a
  `Success` value or a `Failure` cause.
- **Keepalive.** `Ping`/`Pong` every 5 s.
- **Methods.** CodeDeck uses:
  - `orchestration.subscribeShell` (the thread list)
  - `orchestration.subscribeThread` (a bounded snapshot of recent history, then `<entity>.updated`
    events that carry the whole entity)
  - `orchestration.dispatchCommand` (`message.dispatch`,
    `runtime-request.respond`, `run.interrupt`)
  - `orchestration.launchThread`

CodeDeck decodes only the fields it uses and ignores the rest, so new server
fields don't break it.
