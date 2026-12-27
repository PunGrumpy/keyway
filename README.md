<p align="center">
  <img src="assets/keyway-icon.svg" width="128" height="128" alt="">
</p>

<p align="center">
  <h1 align="center">keyway</h1>
</p>

<p align="center">
  <a aria-label="CI status" href="https://github.com/PunGrumpy/keyway/actions/workflows/ci.yml"><img alt="" src="https://img.shields.io/github/actions/workflow/status/PunGrumpy/keyway/ci.yml?branch=main&style=for-the-badge&labelColor=000000&label=CI"></a>
  <a aria-label="Blood version" href="https://github.com/PunGrumpy/keyway/blob/main/apps/keyway/package.blood"><img alt="" src="https://img.shields.io/badge/Blood-0.0.24-000000.svg?style=for-the-badge&labelColor=000000"></a>
  <a aria-label="License" href="https://github.com/PunGrumpy/keyway/blob/main/LICENSE"><img alt="" src="https://img.shields.io/github/license/PunGrumpy/keyway.svg?style=for-the-badge&labelColor=000000&color="></a>
</p>

keyway is a fuzzy picker for the hosts in your ssh config, with a live `ssh -G` preview of where
each host really goes. It runs on macOS and Linux.

## Quickstart

1. Install `keyway` and its short name `kw` into `~/.local/bin`:

   ```bash
   curl -fsSL https://raw.githubusercontent.com/PunGrumpy/keyway/main/install.sh | sh
   ```

   The script downloads the latest release for your platform, checks it against the `.sha256`
   beside it, and prints each step. To see what it would do first, add `-s -- --dry-run` after
   `sh`. `--version 0.1.0` installs another release, and `KEYWAY_BIN` another directory.

2. Run `keyway` and pick a host. Enter connects.
3. If a host is missing or something looks wrong, run `keyway doctor`. It checks the config, ssh
   and this terminal.

The binaries need macOS 15 or newer, or any Linux on x86-64 or arm64. To build one yourself, see
[Building keyway](CONTRIBUTING.md#building-keyway).

More ways to start it:

```bash
keyway                       # every host in ~/.ssh/config and its Includes
keyway consul                # pre-filtered; exactly one match connects at once
keyway ls consul             # print the matching hosts instead
keyway inspect stg-consul1   # where a host resolves, without connecting
keyway doctor                # check the config, ssh and this terminal
```

```text
~/work $ keyway
╭──────────────────────────────────────────────────────────────────────────╮
│  Search host, ENV or what                                       5 hosts  │
│                                                                          │
│  lab-a           LAB — personal VMs                                 LAB  │
│  lab-b           build box                                          LAB  │
│  newstg-consul1  consul server 1 — mgmt                     NEW STAGING  │
│  newstg-consul2                                             NEW STAGING  │
│  newstg-bastion  bastion                                    NEW STAGING  │
│                                                                          │
│                                                                          │
│                                                                          │
│                                                                          │
│                                                                          │
│                                                                          │
│                                                                          │
│                                                                          │
│                                                                          │
│                                                                          │
│                                                                          │
├──────────────────────────────────────────────────────────────────────────┤
│  ubuntu@10.11.212.191:22 via newstg-bastion         Keys ?    Connect ↵  │
╰──────────────────────────────────────────────────────────────────────────╯
```

The picker is a panel nearly the whole window, with one line per host. It
remembers the hosts you connect to. They come first, with a muted LAST column that says
how long ago, so the host you used last is one Enter away.

## Upgrading

Run the install command again. It replaces `keyway` and `kw` with the latest release and leaves
everything else alone. `keyway --version` prints the version you have.

## Removing

```bash
curl -fsSL https://raw.githubusercontent.com/PunGrumpy/keyway/main/install.sh | sh -s -- --uninstall
```

This removes `keyway` and `kw` from `~/.local/bin`, or from `KEYWAY_BIN` if you installed there.
The hosts you connected to stay in `~/.local/state/keyway`; delete that directory too to forget
them.

## For coding agents

List the hosts with `keyway ls --json`, see where one resolves with
`keyway inspect <host> --json`, and check the setup with `keyway doctor --json`. These three
change nothing and never prompt, so run them freely.

Take the exact host name or alias from `ls --json`, never from memory. Under `--non-interactive`
an exact name connects, a loose match or no match exits 1, and several exit 2.

`keyway <query> --non-interactive` replaces itself with an interactive `ssh -- <host>`, which
needs a terminal. Without one, read `.host` from `keyway inspect <host> --json` and run `ssh`
yourself with the remote command.

Results go to stdout and nothing else does. Errors are an `Error:` line and, when there is a next
step, a `Fix:` line on stderr. Under `--json` a failure is one JSON line on stderr instead, with a
stable `reason`, and `candidates` when several hosts match. `pick` takes `--json` only with
`--print`, which prints the picked host's `{host, env, what, names}` instead of connecting.

Exit codes: 0 success (after a pick, ssh's own), 1 no match, 2 usage, config or ssh error
or a failed `doctor` check, 127 ssh could not be run, 130 cancelled. The JSON shapes are in
[Scripting](docs/scripting.md).

The full guide for agents is [`skills/keyway/SKILL.md`](skills/keyway/SKILL.md). Copy or symlink
that directory into your agent's skills folder, for example `~/.claude/skills/`.

Only run `keyway` with no query when a person is at the keyboard: it opens a picker.

## Documentation

See the [documentation](docs/README.md) for the config conventions, every command and key, and the
output formats for scripts. When something does not work, start with `keyway doctor` and
[Troubleshooting](docs/troubleshooting.md). To pick hosts from a key in the Rex terminal, see
[Rex](docs/rex.md). The same pages make up the website in [`apps/web`](apps/web/README.md).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for more information.

## Security

If you believe you have found a security vulnerability in keyway, please do not open a public
issue. Report it privately through
[GitHub security advisories](https://github.com/PunGrumpy/keyway/security/advisories/new).

## License

[MIT](LICENSE), except [`apps/keyway/src/nucleo.blood`](apps/keyway/src/nucleo.blood), which is under
MPL-2.0. [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) lists the work of others in keyway.
