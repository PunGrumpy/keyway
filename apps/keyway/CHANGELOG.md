# keyway

## 0.1.0

### Minor Changes

- e00da4c: `--help`, `ls` and errors use the picker's colours on a terminal: commands to type in cyan, matched letters in bold, quieter ENV and WHAT. Piped output is unchanged.
- 051319b: Initials find a host by its number: a digit after a letter starts a word, so `pc1` finds `prod-consul1`. A word some host contains still matches as before.
- 5de6c1f: `keyway doctor` on a terminal is an aligned checklist: a mark per check, details wrapped to the window, each fix on its own line and the counts last. Piped output is unchanged.
- 509cb18: The first release. Everything before it was installed from `main`.
  
  ### Breaking
  
  - `--non-interactive` connects only to an exact host name or alias; a lone fuzzy match now exits 1
    and names the host it would have guessed (#27).
  
  ### Added
  
  - A `candidates` array in `several_matches` JSON errors (#29).
  - A `timeout` reason when `ssh -G` gives no answer within 2 s; `doctor` reports it as `warn` (#28).
  - `skills/keyway/SKILL.md`, a guide for coding agents (#31).
  - Prebuilt binaries for Linux and macOS on each release.
  
  ### Changed
  
  - `--version` works after any command, and help is shorter (#23).
  - Under `--json`, a failure is one JSON line on stderr with a stable `reason` (#24).
  
  ### Fixed
  
  - A query equal to one host's name selects that host even when it also matches others (#27).
  - `ssh -G` returns within its 2 s bound and kills what it started (#28).
  - Error text is safe to print and to paste: control characters become spaces, queries in `Fix:`
    are shell-quoted, and a closed stderr no longer panics (#26).
- 1ae06b9: keyway warns about a `Host` name that ssh does not use as written: `ops@web` and `ssh://web`, which ssh looks up as `web`, and names it refuses, such as `we$b`, `-x` or `a,b`. The host stays in the list and keyway still tries to connect. In `ls --json` the warning has the kind `bad_host`.
- c6d18d6: Install keyway with `curl -fsSL https://raw.githubusercontent.com/PunGrumpy/keyway/main/install.sh | sh`.
  The script downloads the release for your platform, checks it against its SHA-256 and puts
  `keyway` and `kw` in `~/.local/bin` (or `KEYWAY_BIN`). Run it again to upgrade, with
  `--uninstall` to remove keyway, and with `--dry-run` to see each step without changing anything.
- fc7f53a: When nothing matches, the picker lists the hosts whose name is one typing slip away and says they are near names, not matches. keyway never connects to one until you press Enter on it, and without a terminal the `Fix:` line names them.
- 93c8919: PageUp and PageDown move the selection by a page of hosts, and Home and End jump to the first and last match.
- fc7f53a: Paste an ssh command into the picker, or run `keyway 'ssh -p 22 deploy@web uptime'`, and keyway searches for its host and says which parts it ignores. `keyway 'ssh web'` connects at once; a command that says more than a host always opens the picker first.
- 4ebf5b2: sshpick is now keyway, and its short name `sp` is now `kw`. Recent hosts live in
  `~/.local/state/keyway`, and the Rex integration is `integrations/rex/keyway.lua`, loaded with
  `require("keyway")`. See `docs/migrating.md` to move a machine over.
- 95813c7: Pick hosts from Rex's palette, list recent hosts first, and draw the picker as a Rex-style panel.
  
  ### Added
  
  - `keyway --print` prints the picked host instead of connecting, and `--print --json` prints its
    `{host, env, what, names}` object. The picker draws on `/dev/tty`, so `$(keyway --print)`
    captures only the host.
  - `integrations/rex/keyway.lua` lists the hosts in Rex's command palette from a key and opens the
    picked host in a new tab labelled `host · ENV`, the hosts you connected to last first. A Rex app
    too old for prompts gets keyway's picker in a floating layer. It needs a keyway with
    `ls --recent`. See `docs/rex.md`.
  - A host with no comment of its own takes the heading of its section as its WHAT: the first line
    of a comment block after a blank line, up to the next blank line or the next host with its own
    comment.
  - The picker remembers the hosts you connect to at a terminal. It lists them first with an empty
    filter, breaks ties between equal matches by last use, and shows when in a LAST column.
    `XDG_STATE_HOME` moves the history from `~/.local/state/keyway`.
  - `keyway ls --recent` lists hosts in the picker's order, the ones you connected to first, the
    latest first. It reads the history and never writes it, and changes the order only. Plain `ls`
    is unchanged.
  - An address, part of one, a user or `user@address` from shell history finds a host, from the
    `HostName` and `User` written in its `Host` block, or the `user@target` of its `RemoteCommand`.
  
  ### Changed
  
  - The picker is drawn like a `rex.ui.pick` prompt in the Rex terminal: a rounded panel nearly
    the whole window, centred, no wider than 110 columns, with the keys under a rule. Its size
    depends only on the terminal, so typing, moving and opening the key help move nothing but the
    selection bar and the text. A terminal narrower than 60 columns or shorter than 10 rows gets no
    border. The prompt is a strip a little lighter than the panel: the query or
    `Search host, ENV or what`, and the host count at its right. Every host is one line: HOST,
    WHAT, then LAST and ENV at the right. The selected host is a filled bar over the whole line
    (blue, or reverse video without colour), and matched characters are bold in the colour of their
    text, in WHAT as well as in HOST and ENV. There is no header row. The footer has the route at
    its left and the keys at its right, each a label and then a keycap: `Keys ?`, `Quit esc`,
    `Connect ↵`. The arrow keys are in the key help only. The colours are the fixed xterm grey
    ramp for the neutrals and ANSI 4 for the accent, so no look depends on what a theme calls
    black or white, and `NO_COLOR` turns them off.
  - Each search word matches inside one column. `git`, `ru` or `db` no longer find hosts by letters
    spread across ENV, HOST and WHAT, so look-alike hosts in other environments drop out. A word no
    host contains still matches when each letter starts a word: `pdb` finds `prod-db-primary`.
  
  ### Fixed
  
  - `^` and `$` anchor the start and end of each column, so `^prod-db` and `prod$` find hosts, and a
    capital `^PROD` or `API$` is no longer always empty.
  - An ENV label line such as `# PROD: production, VPN only` shows `PROD`. Before, the whole line
    filled the ENV column and pushed WHAT off the screen.
- 82b2801: keyway is written in Blood instead of Rust. Commands, keys, output and exit codes stay the same. The macOS binaries need macOS 15 or newer, and `cargo install` no longer builds keyway: use the install script, or `make install` from a checkout.

### Patch Changes

- 1ae06b9: keyway reads at most 1 MiB from `ssh -G`, so an `ssh` that never stops printing cannot fill the memory.
- 3799b6d: A missing `~/.ssh/config`, a missing home directory, an `ssh` that is not executable and a config line ssh rejects now end in a `Fix:` line that says what to do, and a mistyped option no longer suggests the hidden `--list`.
- 8916e96: The picker draws host names, WHAT and ENV to their last letter in every script: Arabic and halfwidth katakana no longer lose the end of the line, a match no longer moves a Thai mark to the next letter, and an emoji such as ⚠️ no longer shifts the rest of its row.
- 42fd523: A host named with `^`, `$` or `\` is picked by its exact name instead of being read as a search.
- b0df739: `keyway bastion` connects to `bastion` even when a later `Host bastion app1` line repeats the name, as `ssh bastion` does, instead of opening the picker or exiting 2.
- b8f6043: `keyway --help` lists `COLUMNS`, which sets the width of help when stdout is not a terminal.
- 88be88b: On a short terminal the picker's help is paged: `f1` shows the next keys and closes after the last page.
- fe3aa06: Text from the ssh config can no longer reorder or hide itself on screen with Unicode direction or separator characters.
- 1ae06b9: A history file that is a FIFO no longer hangs `keyway ls --recent`, the picker or a connection. keyway goes on without the recent hosts, as it does for a file it cannot read.
- d41bbd9: A host is no longer listed as recent when ssh could not start.
- 1ae06b9: Several keyway processes that fill the history file at once no longer throw away the older half of it, and a line cut short by a crash or a full disk no longer swallows the next connection.
- 8a34794: In a narrow picker a long ENV no longer pushes HOST off its row: HOST keeps eight columns, ENV is cut with `…` after that, and ENV goes when the list is too narrow for both.
- 1ae06b9: `Include` finds the files ssh does, in the same order: `**` is `*`, `\*` is a literal star, and `*/x.conf` sorts by the whole path. Files that all include each other no longer hang keyway.
- 1ae06b9: keyway lists the hosts ssh would match. A name that a `!pattern` on the same `Host` line excludes no longer gets a row, nor does a host whose file is included from inside another `Host` block, which now shows a warning. Single quotes, backslash escapes and quoted keywords read as ssh reads them.
- 437219c: A `Host` line whose name an earlier line used only as an alias now gets its own row, so `keyway <name>` connects to that name.
- ade84c2: A paste into the picker is added to the filter as text, so a copied line's trailing newline no longer connects to the best match before you see the list.
- 8916e96: In the picker, a host name or a query can no longer reorder or hide the text around it with Unicode direction or zero-width characters.
- 126901d: The route under the selected host appears sooner after `ssh -G` answers: up to about 6 ms less wait in the picker.
- a21e19d: `keyway --print --json` keeps stderr empty when a picked host cannot be saved to the recent hosts, as it already did for config warnings. Plain `--print` still warns.
- c2d2330: The `--print` recipes in the docs no longer run ssh after a cancel, and the agent skill describes `--json` failures correctly.
- 8916e96: In a narrow picker the cursor stays after the last letter of a long query in wide characters, and a host name on the prompt row that does not fit ends in `…`.
- b71aa27: When the system refuses a new thread while keyway reads `ssh -G`, the preview and `inspect` now report that ssh could not be run instead of printing a panic over the terminal.
- 78a0958: Commands that keyway suggests in `Fix:` lines and in `doctor` quote a host name that holds shell syntax and put `--` before one that starts with a dash, so they are safe to paste.
- 8916e96: The picker is drawn at the right size after a window is resized there and back in one go, together with a key, or while the picker opens, and the list shows the same hosts as before the resize or the help.
- e6d64fc: The picker's help, its footer, `keyway pick --help` and the docs write keys in Rex's notation: `enter`, `esc`, `ctrl+w`, `f1`.
- 70cdac9: The picker no longer redraws every few milliseconds while it waits for `ssh -G` to resolve the selected host.
- 0548700: Typing in the picker is faster on large configs. At 10,000 hosts on one machine, a key while typing `consul` takes 2.7 ms instead of 3.4 ms.
- 529ca9a: A mistyped command on a terminal now suggests the command in the picker instead of only showing no matches.
- 1ae06b9: A `Host` name with an invisible or text-reordering character, or bytes that are not UTF-8, is skipped, as one with a control character already was. The Arabic letter mark shows as a space.
- 051319b: A host whose whole name or alias you typed is the first row of the picker and of `ls`, so Enter no longer connects to a longer name you used last, such as `web-2` for `web`.
- 051319b: Search finds a word at the end of a WHAT that is not plain ASCII, a word such as `18a` at the end of a name, and initials whose nearest letter is inside a word. A missed host could leave one other match, and `keyway <query>` connected to that one.
