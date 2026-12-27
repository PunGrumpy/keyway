Byte-exact inputs; `.gitattributes` and `.editorconfig` keep tools from rewriting them.
`commands.py` runs keyway on every directory here that has a `.ssh`.

- `home/.ssh/config`: exactly one literal host, so `keyway` with any query is a single match and
  the test sees it exec the fake `ssh` without a terminal. Its `User ops` comes from
  `Host *`, so `ls ops` shows that an inherited value is not searched.
- `config/.ssh/`: a synthetic config shaped like a real one (never copied from `~/.ssh`).
  `config.d/40-crlf.conf` is CRLF with a BOM; `9-late.conf` sorts after `40-crlf.conf` and
  includes itself. `config.d/.hidden.conf` is a dotfile that `*.conf` must not match, as with ssh's
  glob.
- `deep/.ssh/`: `config` includes `chain/d01.conf`, which includes `d02.conf`, and so on to
  `d17.conf`, each after `Match all`, because ssh applies an `Include` inside a `Host` block only to
  that host. ssh reads `d01` to `d16` and is fatal at `d17`; keyway lists `h01` to `h16` and warns.
- `ui/.ssh/`: three labelled hosts per environment file, for the `--list` tests.
- `flat/.ssh/config`: hosts in the root file only, so the ENV column hides.
- `many/.ssh/config`: forty hosts, `host-01` to `host-40`, more than one page of the list, for the
  page and jump keys.
- `what/.ssh/config`: two hosts whose WHAT comments are under eight columns, so a narrow list
  keeps WHAT whole instead of dropping it.
- `words/.ssh/config`: hosts named `list` and `web`, so `pick list` and `-- list` can be shown to
  reach a host whose name is also a command.
- `command-words/.ssh/`: hosts named `list` and `doctor`, an alias `ls`, and a labelled file.
- `cycle/.ssh/config`: one host and an `Include` of itself, so the run has one warning to show.
- `warns/.ssh/config`: two hosts and an `Include` of itself, so a run that does not connect shows
  one warning above its error, and the picker has something to open on.
- `inspect/.ssh/`: `stg-consul1` (alias `consul1.stg`, label STAGING), `stg-consul2`, `stg-broken`
  (the fake `ssh -G` fails for it) and a host named `list`, for `inspect` and `list --json`.
- `names/.ssh/config`: `web` and `web-2`, whose names prefix each other, and `db-prod` (alias
  `pg-primary`, WHAT "Postgres primary"), so `web` is an exact name that also matches another
  host, and `postgres` matches only `db-prod`, loosely, through its comment. Each has its own
  `HostName`, so `ls 192.0.2.3` finds `db-prod` by address.
- `repeated/.ssh/config`: `Host bastion`, then `Host bastion app1`, so two rows carry `bastion`
  (the second as an alias) and `keyway bastion` must still pick the row named `bastion`. `x-one`
  and `x-two` share only the alias `shared`, which keyway does not choose between.
- `aliased/.ssh/config`: `Host app1 bastion`, then `Host bastion` with its own `User`, so the
  second line still adds a row named `bastion` and `keyway bastion` connects to it, not to `app1`.
- `shell/.ssh/config`: `we$b`, whose name is shell syntax, and `-dash`, whose name looks like an
  option, so a command keyway suggests or logs must quote the first and put `--` before the second.
  ssh refuses both, so each has a warning.
- `empty/.ssh/config`: no literal host (only `Host *`), so `keyway` has nothing to pick.
- `tabs/.ssh/config`: a tab inside the WHAT comment, so `--list` must still print three columns.
- `named-doctor/.ssh/config`: a host named `doctor`, so `keyway doctor` is the command and
  `keyway pick doctor` is the host.
- `broken/.ssh/config`: one host, `stg-broken`, for which the fake `ssh -G` fails, so `doctor` has a
  failing `resolve` check.
- `slow/.ssh/config`: one host, `stg-slow`, for which the fake `ssh -G` never answers, so `inspect`
  times out and `doctor` warns on `resolve`.
- `controls/.ssh/`: an ESC and a BEL in the label line, the WHAT comment and a `Host` token, so
  `--list` must print them as spaces and drop the token.
- `bin/ssh`: stands in for `ssh` on `PATH`. `ssh -V` prints a version on stderr, as OpenSSH does.
  `ssh -G -- host` answers like ssh (fails for `stg-broken`, hangs for `stg-slow`); anything
  else prints how it was called. When its stdin is a terminal it first prints `COOKED` or `RAW`
  on stderr, from `stty -a`.
- `bin-read-only/ssh`: answers `-V` and `-G` like `bin/ssh` and exits 99 for anything else, so
  a test fails if a read-only command asks ssh to do more than read.
- `rex-long/.ssh/`: one host whose ENV label is longer than a Rex tab label may be, with a
  two-byte letter in it, so `rex.py` sees the label cut at a character boundary.
- `rex/rex`: stands in for the `rex` CLI in `rex.py`; it writes its arguments to
  `$REX_RECORD`, one per line, and exits with `$REX_EXIT`.
- `rex/keyway-exits`: stands in for keyway in the picker layer's hand-off; it exits with
  `$FAKE_EXIT`, as a cancel or a failure would.
- `rex/keyway-old`: stands in for a keyway older than `--print`; it answers every call with a
  text usage error and exit 2.
- `rex/keyway-no-recent`: stands in for a keyway that has `--print` but not `ls --recent`; it
  answers with the JSON usage error.
