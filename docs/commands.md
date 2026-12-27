# Commands

| Command                  | What it does                                                      |
|--------------------------|-------------------------------------------------------------------|
| `pick [query]...`        | The default. Connect when one host matches, else open the picker  |
| `list`, `ls [query]...`  | Print the hosts that match, best first                            |
| `inspect <query>...`     | Show where the one matching host resolves, as `ssh -G` sees it    |
| `doctor`                 | Check the config, ssh and this terminal; changes nothing          |
| `help [command]`         | Show help for a command; `keyway help ls` is `keyway ls --help` |

`pick`, `list`, `ls`, `inspect`, `doctor` and `help` are command words when they come first. Any other
first word is query text, so `keyway consul` still searches. A host named exactly like a command
word is reached with `keyway pick list`, `keyway pick doctor` or `keyway -- list`; when `list`,
`inspect` or `doctor` is also a host or an alias, a terminal gets a note saying so. `doctor` takes
no query: `keyway doctor extra` is a usage error, and `help` takes one command, so
`keyway help list extra` is too. `-h` and `--help` work anywhere and win over every other error.
`--version` and `-V` work anywhere, after a command too, and lose only to `--help`; `-v` is the
same flag.

Options go anywhere before a bare `--`:

| Option              | Effect                                                                 |
|---------------------|------------------------------------------------------------------------|
| `-h`, `--help`      | Show help; wins over every other error                                 |
| `-V`, `--version`   | Print the version and exit 0; loses only to `--help`                   |
| `--no-color`        | Same as `NO_COLOR=1`                                                   |
| `--json`            | Print one JSON document; `ls`, `inspect`, `doctor` and `pick --print` take it |
| `--non-interactive` | Never open the picker: an exact host name or alias connects, a loose single match exits 1, none exits 1, several exit 2 |
| `--recent`          | `ls` only: list the hosts you connected to last first, as the picker does. Reads the history; see [Scripting](scripting.md) |
| `--print`           | `pick` only: print the picked host's name instead of connecting; with `--json`, its `{host, env, what, names}` object. The picker draws on the terminal, so `$(keyway --print)` works |

## Print instead of connect

`keyway --print` resolves a query exactly as `pick` does and prints the host instead of running
ssh: the host's first name and a newline on stdout, exit 0. The `pick` word is not needed. An
exact name or alias wins, one loose match prints on a terminal and exits 1 under
`--non-interactive`, several open the picker (or exit 2 without one), and Esc exits 130 with
stdout empty. The picker draws on the terminal (`/dev/tty`), not on stdout, so a command
substitution captures only the host. Keep the host in a variable and chain with `&&`, so a cancel
or a miss stops there instead of running ssh with an empty name:

    host=$(keyway --print) && ssh "$host" uptime
    host=$(keyway --print) && scp notes.txt "$host:"

With `--json` it prints the host as one JSON object, the same shape as one element of
`ls --json`'s `hosts`. `--json` on `pick` without `--print` is a usage error.

## Search

Words are AND terms and use fzf's extended syntax with smart case (a capital makes that word
case-sensitive). Each word must match inside one field of the host: ENV, HOST, WHAT, or one of the
other names on the `Host` line. A word never takes letters from two fields, so `git` does not find
`NEW STAGING newstg-bastion`.

| Term      | Matches                                                     |
|-----------|-------------------------------------------------------------|
| `consul`  | substring; word starts when no host contains it (see below) |
| `'consul` | substring                                                   |
| `^stg`    | the start of a field: `^prod-db` is a host, `^PROD` an ENV  |
| `1$`      | the end of a field: `prod$` finds `api-prod`                |
| `!ui`     | hosts with no field that contains `ui`                      |

A word with no operator matches as a substring when some host has it in a field. When none does,
its letters may skip, but each must start a word (the start of the field, after a character that is
not a letter or digit, such as `-` or `.`, or a digit after a letter) or follow the letter before
it: `pdb` finds `prod-db-primary` and not `prod-bastion`, and `pc1` finds `prod-consul1`.

The `HostName` and `User` written in a host's `Host` block are searchable too, so an address, part
of one, or a user finds the host. So is the target of a `RemoteCommand` that hops on, such as
`10.0.0.5` in `sudo ssh -t root@10.0.0.5`. `ubuntu@10.13.1.9` from shell history means
`10.13.1.9`: the user is how you log in, not which host, and is usually inherited from `Host *`.
A word looks in these values only when no ENV, HOST, WHAT or alias of any
host matches it, so the `1` in `consul 1` means `consul1`, not every address with a 1 in it. These
fields are never highlighted. [Configuration](configuration.md#what-it-searches) says which values
count.

Hosts that match equally well are listed with the one you connected to last first. `ls` does not
do this unless you pass `--recent`.

A query equal to one host's name or alias selects that host, even when it also matches other rows.
In the picker and in `ls` that host is the first row, above a longer name you connected to later, so
Enter takes the host `keyway <query>` connects to. `deploy@web` puts `web` first the same way.
A host's own name always selects it, even when another `Host` line, earlier or later, lists the
name as another row's alias. An alias that several rows share selects none of them: keyway lists
the matches as it does for any other query.
Any other query that leaves one row connects on a terminal, and exits 1 under `--non-interactive`.

When a query matches nothing, `keyway` (`pick`) reads it in two more ways, first as a pasted ssh
command and then as a name with a typing slip. [Picker](picker.md#when-nothing-matches) describes
both. `ls` and `inspect` never do: `keyway ls <typo>` prints no rows and exits 1.

| Query                         | On a terminal                              | Without the picker                          |
|-------------------------------|--------------------------------------------|---------------------------------------------|
| `'ssh web'`                   | connects, as `web` does                    | connects                                    |
| `'ssh -p 22 me@web uptime'`   | opens the picker, which says what it ignores | exits 2 and names what it would ignore    |
| `'ssh we'`, not a whole name  | opens the picker, even with one match      | exits 2 with the matches                    |
| `wbe`, one slip from `web`    | opens the picker, even with one near name  | exits 1; the `Fix:` line names the near hosts |

A pasted command connects at once only when its destination is a whole host name, or an alias of one
host, and there is nothing in it for keyway to ignore. A near name never does. "Without the picker"
is `--non-interactive`, a pipe or `TERM=dumb`, with `--print` and `--json` too:

    $ keyway 'ssh -p 22 stg-consul1' < /dev/null
    Error: 1 host matches "stg-consul1" in the ssh command, keyway would ignore -p 22, and the picker needs an interactive terminal
    Fix: connect with `keyway stg-consul1`, or list candidates with `keyway ls stg-consul1`.

Quote the command, or put `--` before it: `keyway -- ssh -p 22 web`. Without either, `-p` is an
option of keyway's own.

There is no `a | b` OR.

An argument that starts with `-` is an option. To search for text that starts with `-`, put
`--` before it: `keyway -- -bastion`. Everything after `--` is query text.

## Inspect

`keyway inspect` is a dry run of `pick`: it takes the same query, needs exactly one match, and
shows what `ssh -G` says about the host and the command that would connect. Nothing is
connected.

    $ keyway inspect stg-consul1
      General

        host   stg-consul1
        env    STAGING
        what   consul server 1
        names  stg-consul1, consul1.stg

      Resolved

        user       ubuntu
        hostname   192.0.2.11
        port       22
        proxyjump  stg-bastion

      Command

        ssh -- stg-consul1

`names` is the first name on the `Host` line and then the others. The `Resolved` rows are the
keys the picker's route line shows in short. Several matches exit 2 and name the candidates; no
match exits 1; a failing `ssh -G` exits 2 with ssh's own message.
