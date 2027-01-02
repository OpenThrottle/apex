# Secrets

How to give OpenThrottle, and the agents it runs, an API key, token or password without typing it into a chat. There are
two kinds of place for one:

- **A credential field in Settings** (an MCP server, source control, an issue tracker, background text, local models).
  It lasts until you change it.
- **A thread.** The agent gets a private file with the value, for 24 hours at most.

Either takes the value itself or a 1Password reference to it.

## What an agent and its model provider can still see

Read this first. A file keeps a key out of your message, the chat history and OpenThrottle's records. It does not hide the
key from the agent.

- **The agent can read the file.** That is what it is for. Whatever it reads can go to its model provider, and into the
  session files that the agent's own command-line tool keeps. OpenThrottle cannot clean either.
- **Other agents on this computer could too.** The files are for your user account only, and agents run as you. OpenThrottle
  gives a file's place to one thread, but it does not lock the others out of the folder.
- **OpenThrottle hides the value when the agent prints it.** In the chat, in plan output and in its log you see
  `[secret NAME]` instead. It looks for the exact value, its lines, and its base64, URL-encoded and JSON forms.
- **That has limits.** A value changed some other way (reversed, cut in half, encrypted) is not recognised, and one under 8
  characters is not looked for. Nor does OpenThrottle clean what an agent writes elsewhere: a file in your repository, a
  commit, a plan's or task's text, a note.

Give an agent a key that can do only what the job needs, and revoke it if you see it where it should not be.

## When an agent asks for a secret

An agent that can use OpenThrottle's tools can ask with `request_secret`. A card appears in the thread, and the thread is
listed under Needs you. It shows the secret's name, the agent's reason and where the value will go:

- **A private file for this thread** (the usual one). The agent is told the file's path, not the value.
- **A field of an MCP server** you have set up. It replaces what is saved there, and the agent is told only that it was
  saved.

Type or paste the value, or an `op://` reference, and press **Save securely**, or **Decline**. What you type is kept nowhere
until you save it, and it is cleared when the window is hidden. If the connection drops, nothing is sent later: save it again.

You can answer from a paired phone that has the Operate scope. An agent cannot answer through OpenThrottle's tools. The
request ends with the agent's turn. A plan's loop run or an automation never waits for one: it is refused at once, and the
agent is told to name the missing secret in its report.

## Giving a thread a secret yourself

- **Paste a key** into the message box. If OpenThrottle recognises it, such as an Anthropic, GitHub or Stripe key, it becomes a
  chip instead of text. Press **Secure key**, and the message names the file instead of the key. You cannot send while a chip
  is not secured. **Paste as is…** puts the key in the message after all, where it is saved with the chat and sent to the
  model provider. ⇧⌘V pastes any text as it is.
- **`/secret NAME`**, **Add a secret** in the + menu, or ⌘K opens a small form for a name and a value or reference. Use this for
  a key that is not recognised: an AWS secret access key, for example, looks like any other text. Never type the value after
  `/secret NAME`: it is cleared, not used.

In a new thread the files are made when you send, before the agent starts. If one cannot be made, nothing is sent.

The value field is one line, so a key of several lines, such as a PEM file, loses its line breaks.

## How long a secret lasts

A thread's file is deleted after 24 hours, or sooner when you press **Remove** (on its line in the thread, or in the thread's
details), or archive or delete the thread. Nothing is remembered: later, or in another thread, the agent asks again. For a key
you always need, use a credential field.

A thread's secrets are its own:

- **A thread it delegates to, or a fork**, gets none of them and has to ask. A fork or a moved thread has
  `(not in this thread: ask for NAME)` where the original names a file.
- **Continue on another machine** sends no file and no value.
- **The exceptions are the agent's.** An agent can write a file's path into the work it delegates. And where an agent's own tool
  makes the fork, the fork remembers the whole conversation, the path included. Remove the secret, or archive the first
  thread, if the other must not reach it.

The files are in `thread-secrets/` in OpenThrottle's data folder. Do not edit it: anything else in there is deleted.

## 1Password references

Any credential field takes a reference such as `op://Work/GitHub/token` instead of the value. OpenThrottle then stores only the
reference and asks 1Password's command-line tool, `op`, when it needs the value.

1. [Install `op`](https://developer.1password.com/docs/cli).
2. Choose how it signs in, in **Settings › Secrets** (below).
3. In 1Password, copy the field's secret reference and paste it in the credential field. **Check** says whether it can be read.

A reference that is malformed or names nothing is refused. If 1Password is locked or does not answer, you can **Save anyway**.
Settings › Secrets lists every credential that uses a reference and says why the last read failed, if it did.

- A value that was read stays in memory for 5 minutes, so one start does not ask you several times. **Refresh** forgets it at
  once, after you changed a secret. Values of credential fields are never written to disk.
- `op` has 45 seconds to answer, which is also how long you have to approve.
- A reference is not itself a secret: references are in `secret-references.json` in the data folder, readable by your user
  only. A source control or issue tracker login keeps its username there too.
- An MCP server whose reference cannot be read is left out of the run, and the thread says why.
- Linux has no Keychain that OpenThrottle uses, so there a credential field takes only a reference.

### Signing in to 1Password

| | Asks you? | Good for |
| --- | --- | --- |
| **Desktop app** | Yes, as when you use `op` yourself | The computer you sit at. In the 1Password app, turn on Settings › Developer › Integrate with 1Password CLI |
| **Service account** | No | A computer you are not at. It can read only the vaults you gave it |
| **Connect server** | No | The same, with your own 1Password Connect server. Its address must be `https://`; `http://` works only for the same computer or a private IP address |

The token you enter is kept in the Keychain on a Mac and in Credential Manager on Windows. These settings can be changed only on the computer OpenThrottle runs on,
not from a paired phone or by an agent.

### On a remote host

On a server, set the token in the environment of `otd`, the daemon. Use one kind, not both:

- a service account: `OP_SERVICE_ACCOUNT_TOKEN`
- a Connect server: `OP_CONNECT_HOST` and `OP_CONNECT_TOKEN`

These win over what Settings says. They are passed only to `op`, never to an agent.

**Linux, with `ot service`.** Keep the token in a file of its own, which a later `ot service install` leaves alone:

```bash
mkdir -p ~/.config/openthrottle
(umask 077; cat > ~/.config/openthrottle/op.env)   # type OP_SERVICE_ACCOUNT_TOKEN=<token>, Return, then Ctrl+D
systemctl --user edit otd.service
```

In the editor, add these lines, then save:

```ini
[Service]
EnvironmentFile=%h/.config/openthrottle/op.env
```

```bash
systemctl --user restart otd.service
ot doctor
```

**macOS, with `ot service`.** Saving the token in Settings › Secrets is simpler. To use the environment, add the variable to
`EnvironmentVariables` in `~/Library/LaunchAgents/ai.openthrottle.otd.plist`, then load it again:

```bash
chmod 600 ~/Library/LaunchAgents/ai.openthrottle.otd.plist
launchctl bootout gui/$(id -u)/ai.openthrottle.otd
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/ai.openthrottle.otd.plist
```

`ot service install` writes that file again, so add the variable again after it.

Restarting `otd` interrupts the agents it is running. `ot doctor` has a `1Password CLI:` line that says which sign-in is used,
where its token comes from and what is wrong. `op` must be in a folder on `otd`'s PATH, such as `/usr/local/bin` or `/usr/bin`. To save a
reference from the host's shell, pipe it in, here for an MCP server called `github`:

```bash
printf %s 'op://Work/GitHub/token' | ot mcp set-secret github Authorization
```

## Sending a bug report

[Triage an issue](triage.md) gives an agent OpenThrottle's log and `ot doctor`, with anything that looks like a key masked. Read the
report before you send it.

## For developers

How it is built, and the rules for a new credential field or a new place a thread's text is stored, are in
[crates/AGENTS.md](../crates/AGENTS.md) (`secrets`, and "A thread's secrets"). The whole path is checked by
`applications/daemon/tests/it/secrets_end_to_end.rs`: the value goes in every way above, a scripted agent prints it, and the
test looks for it in everything OpenThrottle wrote. Plan `01a2c5bb`.
