# schelix

SuperCollider in [Helix](https://helix-editor.com), aiming for the comfort of
scnvim or SCIDE on **stock Helix**, with no plugin system needed.

- **Evaluate** the `( … )` block or line under the cursor, the selected lines,
  or any snippet. Results show in the statusline, and errors are underlined
  where they happened.
- **Stop all sound** (Cmd-.): this frees the synths *and* stops Routines and Patterns.
- **Language smarts** come from [sclang-lsp]: hover docs rendered from the
  help files (`space k`), completion, signature help, goto definition,
  references, rename, and syntax errors as you type.
- Tree-sitter **indentation** and **textobjects** (`maf` function, `mia` argument)
  for SuperCollider, which Helix doesn't ship.

[sclang-lsp]: https://github.com/jamiehodge/sclang-lsp

## How it works

```
 Helix ──LSP── sclang-lsp            static analysis, docs (no sclang needed)
   └────LSP── schelix lsp ──OSC/UDP──▶ sclang + Schelix class ──▶ scsynth
                                         (its terminal is your post window)
```

You start `sclang` yourself, in any terminal, tmux or zellij pane. Its output
*is* the post window: `postln`, errors, and scsynth's messages after
`s.boot`. The `Schelix` class inside sclang listens for OSC from localhost.
`schelix lsp` finds the code to run in the editor's copy of the buffer
(unsaved changes included) and sends it there. Helix keybindings trigger it
through `:lsp-workspace-command`.

Because sclang is independent of the editor, restarting or closing Helix never
stops the music.

## Install

### 1. Binaries

With Nix:

```sh
nix profile install github:<you>/schelix   # schelix + patched sclang-lsp
# or, in this checkout: nix build  → ./result/bin/{schelix,sclang-lsp}
```

With Cargo:

```sh
cargo install --path crates/schelix
# sclang-lsp: see its README (needs a recent stable Rust)
```

> **Note on sclang-lsp and non-standard prefixes (Nix, Homebrew, /opt):**
> upstream sclang-lsp only looks for the class library in `/usr/share` and
> `/usr/local/share`. `nix/patches/` has a small patch that also checks next to
> the `sclang` on your `PATH`, and the flake applies it. Without the patch, point
> it at the library yourself:
> `[language-server.sclang-lsp] config = { classLibraryPaths = ["/path/to/SCClassLibrary"] }`.

### 2. The Schelix class (inside SuperCollider)

```sh
schelix install          # writes Schelix.sc into your user Extensions folder
```

Then (re)start sclang. It prints `Schelix 0.1.0 listening on port 57120`. You
can instead add `sc/Schelix` to your class library with `Quarks.install("/path/to/sc/Schelix")`.
Run `schelix install` again after upgrading schelix; `space x p` warns when
the class and the binary don't match.

Every sclang loads the class, SCIDE's included. If several run, the editor
talks to the one started last.

### 3. Helix

- Merge [`helix/languages.toml`](helix/languages.toml) into `~/.config/helix/languages.toml`.
- Merge [`helix/config.toml`](helix/config.toml) into `~/.config/helix/config.toml`.
- Copy the queries:
  `cp -r helix/runtime ~/.config/helix/`

Check with `hx --health supercollider`.

## Use

Start `sclang` in a terminal next to Helix. Open a `.scd` file.

| Key (normal mode) | Action |
|---|---|
| `ret` | evaluate the `( … )` block around the cursor, otherwise the line (SCIDE Ctrl+Enter); with several lines selected (`x x`), those lines |
| `space x l` | evaluate just the current line, even inside a block (SCIDE Shift+Enter) |
| `space .` | **stop all sound** (SCIDE Ctrl+.) |
| `space x b` | evaluate the block, ignoring the selection |
| `space x B` / `space x Q` | boot / quit the server |
| `space x m` `t` `S` `f` | meter, node tree, scope, frequency scope |
| `space x r` | recompile the class library |
| `space x p` | ping: is sclang reachable? |
| `ret` (select mode) | evaluate the selected lines |
| `space k` | docs for the symbol under the cursor |
| `space a` | code actions, including opening the full help page as a runnable `.scd` |

Every action is also listed by `:lsp-workspace-command`, which opens a picker
when run without arguments.

Plain keys only, so none of these clash with tmux or zellij. Helix keymaps are
global, not per-language: in other buffers these keys only show
"not supported for any language server".

Results appear in the statusline (`-> a Synth`). A runtime error underlines
the evaluated lines and shows the message, receiver included, like the post
window. It moves along when you add or remove lines above it, and goes away
when you edit those lines, re-evaluate them successfully, or press `space .`. Parse errors are flagged too, and sclang-lsp
already marks the exact spot as you type.

### CLI

The same transport, for scripts and other editors:

```sh
schelix eval 's.boot'
echo '{ SinOsc.ar * 0.1 }.play' | schelix send
schelix stop
schelix ping
schelix eval-block song.scd 12       # block around line 12 (or that line)
```

## Configuration

`[language-server.schelix] config = { … }`, all optional:

| key | default | |
|---|---|---|
| `port` | from the state file | sclang's UDP port |
| `stateFile` | `$XDG_STATE_HOME/schelix/state` | where Schelix writes `<port> <token>` |
| `timeoutMs` | `3000` | how long to wait for sclang |

In SuperCollider: `Schelix.autoStart = false` (in `startup.scd`, then call
`Schelix.start` yourself), `Schelix.verbose = true`, `Schelix.maxResultLength = 500`.

## Security

sclang's OSC port is reachable from the network, and evaluation runs arbitrary
code. Schelix therefore only accepts messages from `127.0.0.1` that carry a
random token. The token is generated on each sclang start and written to
`~/.local/state/schelix/state` with mode `0600`.

## Limits

- Runtime errors don't carry source positions in SuperCollider, so the whole
  evaluated block is marked. Errors thrown later by scheduled code (Routines,
  Patterns) only appear in the post window.
- One OSC datagram per evaluation, which allows about 64 KB of code.
- If sclang is stuck in an infinite loop it can't read OSC. Press Ctrl-C in its terminal.
- No flash of the evaluated region. Stock Helix has no API for that.
- Linux and macOS. The class uses `od`, `umask` and `mv` to write the state file.

## Development

```sh
nix develop        # rust toolchain + sclang-lsp
cargo test
nix flake check    # builds both packages, runs the tests
```

Layout: `crates/schelix` (LSP + CLI: `region.rs` block finder, `osc.rs`
transport, `lsp/`), `sc/Schelix` (the SuperCollider side), `helix/` (config +
queries), `nix/`.

## Roadmap

- Deeper static analysis: try [sclang-lint](https://github.com/lucdoebereiner/sclang-lint)
  as a third server (unused/undeclared variables, unknown methods, arity), and
  contribute to sclang-lsp.
- Live completion from the running interpreter (`~envir`, `Ndef`/`Pdef` keys).
- When Helix's Steel plugin system lands: real `:sc-…` commands, keymaps
  scoped to `.scd` files, and a flash on evaluation.

License: GPL-3.0-or-later.
