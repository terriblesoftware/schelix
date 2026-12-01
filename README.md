# schelix

SuperCollider support for the [Helix](https://helix-editor.com) editor,
similar to what scnvim does for Neovim. It works with an unmodified Helix
(25.07 or newer) and needs no plugin system.

With it you can:

- evaluate the `( … )` block or line under the cursor, or the selected lines,
  in a running sclang
- stop all sound, including running Routines and Patterns (like Ctrl+. in SCIDE)
- see the result of an evaluation in the statusline, and runtime errors as
  diagnostics on the evaluated lines
- boot and quit the server, open the meter, node tree and scopes, and
  recompile the class library from the keyboard

Hover documentation (`space k`), completion, signature help, goto definition,
references, rename and syntax errors come from a separate language server,
[sclang-lsp], which this setup runs next to schelix. This repository also
adds indentation and textobject queries for SuperCollider, which Helix does
not include.

[sclang-lsp]: https://github.com/jamiehodge/sclang-lsp

## How it works

```
Helix ──LSP── sclang-lsp     docs, completion, syntax errors (doesn't need sclang)
  │
  └───LSP── schelix lsp ──OSC over UDP──> sclang (with the Schelix class) ──> scsynth
```

You start `sclang` yourself in a terminal, or a tmux/zellij pane. Its output
is your post window: `postln`, error messages and the server's output after
`s.boot` all appear there. There is no post window inside Helix.

When sclang starts, the `Schelix` class (installed into SuperCollider's
Extensions folder) starts listening for OSC messages from localhost. Helix
runs `schelix lsp` as a language server. When you press a key, Helix sends a
command to it with `:lsp-workspace-command`. schelix takes the code from
Helix's copy of the buffer, so unsaved changes are included, and sends it to
sclang. sclang evaluates it and sends the result or error back.

Since sclang runs separately from the editor, closing or restarting Helix does
not stop the sound.

## Requirements

- Helix 25.07 or newer
- SuperCollider 3.x (`sclang` on your `PATH`)
- Linux or macOS
- Rust, if you build without Nix

## Installation

There are four steps:
1. Install the two binaries.
2. Install the SuperCollider class.
3. Configure Helix.
4. Check that it works.

### 1. Install `schelix` and `sclang-lsp`

**With Nix (flakes).** The flake builds `schelix` and `sclang-lsp`, with a
small patch so sclang-lsp finds SuperCollider's class library in the Nix
store. Until [jamiehodge/sclang-lsp#2](https://github.com/jamiehodge/sclang-lsp/pull/2)
is merged, the flake builds sclang-lsp from a fork that includes it: completion
then ignores case and matches words inside names, so `lowpass` finds
`BLowPass4`.

To try it, or for a one-off install:

```sh
nix profile install github:terriblesoftware/schelix
```

In a NixOS or home-manager configuration, add the flake as an input:

```nix
inputs.schelix.url = "github:terriblesoftware/schelix";
```

Then add the package:

```nix
home.packages = [ inputs.schelix.packages.${pkgs.stdenv.hostPlatform.system}.default ];
```

**Without Nix:**

```sh
cargo install --git https://github.com/terriblesoftware/schelix schelix
```

For `sclang-lsp`, download a binary from its
[releases page](https://github.com/jamiehodge/sclang-lsp/releases) or build it
as described in its README. It needs a recent stable Rust.

sclang-lsp looks for SuperCollider's class library in `/usr/share` and
`/usr/local/share`, plus your Extensions and downloaded-quarks folders. If
SuperCollider is installed somewhere else, such as Homebrew, `/opt` or a
custom build, hover and completion will be empty. In that case, tell it where
the library is in `languages.toml`:

```toml
[language-server.sclang-lsp]
command = "sclang-lsp"
config = { classLibraryPaths = ["/path/to/SCClassLibrary"] }
```

This list replaces the automatic search. If you set it, also list your
`Extensions` folder if you have one. The patch in
`nix/patches/` removes the need for this when `sclang` is on your `PATH`.

### 2. Install the Schelix class into SuperCollider

```sh
schelix install
```

This copies `Schelix.sc` and its help file to your user Extensions folder:
- Linux: `~/.local/share/SuperCollider/Extensions/Schelix`
- macOS: `~/Library/Application Support/SuperCollider/Extensions/Schelix`

Use `--dir` to choose another folder.

Then start sclang, or restart it if it was already running. During startup it
should print:

```
Schelix 0.1.0 listening on port 57120
```

Run `schelix install` again whenever you update schelix. `space x p` warns
you if the class and the binary are different versions.

### 3. Configure Helix

Helix reads its configuration from `~/.config/helix/`.

**languages.toml.** Add both language servers to the `supercollider`
language. Copy this into `~/.config/helix/languages.toml`; it is the same as
[`helix/languages.toml`](helix/languages.toml):

```toml
[language-server.sclang-lsp]
command = "sclang-lsp"

[language-server.schelix]
command = "schelix"
args = ["lsp"]

[[language]]
name = "supercollider"
language-servers = ["sclang-lsp", "schelix"]
block-comment-tokens = { start = "/*", end = "*/" }
```

The `block-comment-tokens` line is optional. Helix's built-in definition is
missing it, and adding it makes `space C` work.

**config.toml.** Copy the contents of
[`helix/config.toml`](helix/config.toml) into `~/.config/helix/config.toml`.
It does two things:
- It sets `editor.lsp.display-messages = true`. This is required: without it
  Helix does not show the results and errors schelix sends.
- It adds the key bindings listed under [Keys](#keys).

If your config already has `[keys.normal]`, `[keys.normal.space]` or
`[keys.select]` sections, add the lines to them rather than repeating the
headers. TOML does not allow the same section twice.

**Queries (optional).** These add automatic indentation and textobjects for
SuperCollider:

```sh
mkdir -p ~/.config/helix/runtime/queries
cp -r helix/runtime/queries/supercollider ~/.config/helix/runtime/queries/
```

### 4. Check the setup

```sh
hx --health supercollider
```

Both language servers should have a ✓. "Tree-sitter parser" should too, and
"Indent queries" and "Textobject queries" if you copied the queries.

Then start `sclang` in another terminal and open a `.scd` file in Helix.
Press `space x p`. The statusline should show:

```
sclang is up (Schelix 0.1.0, port 57120)
```

## First session

Put this in a file `test.scd`:

```supercollider
(
x = { SinOsc.ar(440) * 0.1 }.play;
)

nil.foo;

Pbind(\degree, Pseq([0, 2, 4, 7], inf), \dur, 0.25).play;
```

1. Press `space x b` to boot the server, and wait until the sclang terminal
   says the server is ready.
2. Put the cursor anywhere inside the `( … )` block and press `ret`. You
   hear a sine tone, and the statusline shows something like
   `-> Synth('temp__0' : 1000)`.
3. Press `space .` to stop it.
4. Press `ret` on `nil.foo;`. The line gets an error diagnostic:
   `Message 'foo' not understood. RECEIVER: nil`.
5. Press `ret` on the `Pbind` line, then `space .`. The pattern stops too.
6. Put the cursor on `SinOsc` and press `space k` to read its documentation.

## Keys

In normal mode:

| Key | Action |
|---|---|
| `ret` | Evaluate the `( … )` block around the cursor. If the cursor isn't inside a block, evaluate the current line. If the selection spans several lines (for example after `x x`), evaluate those lines. |
| `space .` | Stop all sound, Routines and Patterns (`CmdPeriod`) |
| `space x a` | Evaluate the block, ignoring the selection |
| `space x l` | Evaluate only the current line, even inside a block |
| `space x s` | Stop all sound (same as `space .`) |
| `space x b` | Boot the server (`s.boot`) |
| `space x Q` | Quit the server (`s.quit`) |
| `space x m` | Level meters (`s.meter`) |
| `space x t` | Node tree (`s.plotTree`) |
| `space x S` | Scope (`s.scope`) |
| `space x f` | Frequency scope (`FreqScope.new`) |
| `space x r` | Recompile the class library |
| `space x p` | Check that sclang is reachable |
| `space k` | Documentation for the word under the cursor (sclang-lsp) |
| `space a` | Code actions, including opening the full help page (sclang-lsp) |

In select mode (`v`), `ret` evaluates the selected lines and returns to
normal mode.

A block is a pair of parentheses where both the `(` and the `)` are the first
thing on their line, as in SCIDE. If the cursor is inside nested blocks, the
outermost one is used. Parentheses inside strings, symbols, comments and
character literals like `$(` are ignored.

Notes:
- Evaluation works on whole lines. Selecting part of a line and pressing `ret`
  evaluates the whole line, or the block when the selection is on a single
  line. Helix doesn't pass the selected text's columns to commands.
- Helix key bindings apply to all files, not only SuperCollider files. In
  other files these keys show "not supported for any language server" and do
  nothing else.
- In the `space` and `space x` menus, Helix shows the raw command for each
  key, not a description. Stock Helix has no way to label custom keys.
- `ret` and `space x` were chosen because Helix leaves them unbound, and plain
  keys don't conflict with tmux or zellij shortcuts. To use other keys, edit
  the bindings in `config.toml`.

All commands are also available without keys. Run `:lsp-workspace-command`
without arguments to pick one from a list, or type it out, for example:

```
:lsp-workspace-command schelix.eval "s.meter"
```

## Results and errors

- **Successful evaluation:** the statusline shows the result, for example
  `-> 42`. The sclang terminal shows the full result.
- **Runtime error:** the evaluated lines are marked as an error, with the
  message and receiver as sclang reports them. The statusline shows the first
  line. The full message and backtrace are in the sclang terminal.
- **Syntax error:** the statusline says "parse error". The details are in the
  sclang terminal, and sclang-lsp marks the exact spot as you type.

An error mark moves with the code when you add or remove lines above it. It
disappears when you edit the marked lines, evaluate them again without an
error, or stop with `space .`.

SuperCollider doesn't report line numbers for runtime errors, so the whole
evaluated block is marked. Errors thrown later by scheduled code (Routines,
Patterns, callbacks) only appear in the sclang terminal.

## Command line

The `schelix` binary can also be used from scripts or other editors:

```sh
schelix eval 's.boot'                            # evaluate code
echo '{ SinOsc.ar * 0.1 }.play' | schelix send   # evaluate code from stdin
schelix eval-block song.scd 12                   # the block around line 12 of a file
schelix stop                                     # stop all sound
schelix recompile
schelix ping
```

Options: `--timeout SECONDS` (default 3) and `--port PORT`. The exit status is
1 when the code raised an error or sclang couldn't be reached.

## Configuration

Options for the language server, all optional, in `languages.toml`:

```toml
[language-server.schelix]
command = "schelix"
args = ["lsp"]
config = { timeoutMs = 3000 }
```

| Key | Default | Meaning |
|---|---|---|
| `timeoutMs` | `3000` | How long to wait for sclang to answer |
| `port` | from the state file | sclang's UDP port |
| `stateFile` | `~/.local/state/schelix/state` | Where Schelix writes its port and token |

In SuperCollider, for example in `startup.scd`:

| Setting | Default | Meaning |
|---|---|---|
| `Schelix.autoStart = false` | `true` | Don't start listening at startup. Call `Schelix.start` yourself. |
| `Schelix.verbose = true` | `false` | Report rejected messages in the post window |
| `Schelix.maxResultLength = 1000` | `500` | Results longer than this many bytes are shortened before being sent to the editor |

`Schelix.stop` stops listening.

## Troubleshooting

**"sclang with Schelix has not been started"**
- schelix found no running sclang with the class loaded.
- Start sclang, and check that it prints `Schelix … listening on port …`.
- If it doesn't, run `schelix install` and restart sclang.

**"no answer from sclang on port …"**
- sclang is busy, for example in a long loop, or it stopped responding.
- Look at its terminal. If it is stuck, press Ctrl+C there (this quits
  sclang) and start it again.

**Nothing appears in the statusline**
- `editor.lsp.display-messages = true` is missing from `config.toml`.

**"`schelix.evalBlock` is not supported for any language server"**
- The `schelix` language server isn't running for this file.
- Check `hx --health supercollider`, and that the file is detected as
  SuperCollider (`.scd`, `.sc` or `.quark`).
- `:log-open` shows language server errors.

**Hover and completion are empty**
- sclang-lsp didn't find the class library. Set `classLibraryPaths` as
  described in [step 1](#1-install-schelix-and-sclang-lsp).

**"Tree-sitter parser" has a ✘**
- Run `hx --grammar fetch && hx --grammar build`. Helix packages from
  distributions and Nix usually include it already.

**Several sclang instances are running**
- Every sclang loads the class, including SCIDE's.
- The editor talks to the one started last.
- When that one quits, start the other again or run `Schelix.start` in it.

**The class and binary versions differ** (warning from `space x p`)
- Run `schelix install` and restart sclang.

## Security

sclang's OSC port can be reached from the network, and evaluation runs
arbitrary code, so Schelix only accepts messages that both:
- come from `127.0.0.1`
- carry a random token

sclang generates a new token at every start. It writes the token, with the
port, to `~/.local/state/schelix/state` (or `$XDG_STATE_HOME/schelix/state`).
The file is only readable by you, and sclang removes it when it quits.

## Limitations

- An evaluation is sent as one UDP packet, which allows about 64 KB of code.
- While sclang is stuck in an infinite loop it can't receive anything,
  including `space .`. Quit it with Ctrl+C in its terminal and start it again.
- The evaluated region isn't highlighted the way SCIDE flashes it. Stock Helix
  has no way to do that.
- Windows isn't supported. The class uses `od`, `umask` and `mv` to write the
  state file.

## Development

```sh
nix develop        # Rust toolchain, rust-analyzer and sclang-lsp
cargo test
nix flake check    # builds both packages and runs the tests
```

Layout:

| Path | Contents |
|---|---|
| `crates/schelix/src/main.rs` | command line |
| `crates/schelix/src/lsp/` | the language server: document sync, commands, diagnostics |
| `crates/schelix/src/region.rs` | finding the block, line or lines to evaluate |
| `crates/schelix/src/osc.rs` | the OSC client |
| `sc/Schelix/` | the SuperCollider class and its help file |
| `helix/` | Helix configuration and queries |
| `nix/patches/` | the sclang-lsp patch |

The protocol between schelix and the class is documented at the top of
`sc/Schelix/Schelix.sc`.

## License

GPL-3.0-or-later
