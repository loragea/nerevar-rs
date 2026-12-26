# Headless hosting with `lerevar-host`

The desktop app is one way to host a Lerevar instance; `lerevar-host` is the
other. It is a small foreground daemon that hosts **an owned instance** on a
machine with no desktop: it rebuilds the instance's manifest, serves it (and the
mod files) to Lerevar clients over HTTP, and runs the instance's TES3MP
dedicated server. Everything it does, it does through the same `lerevar-core`
code paths the GUI uses — same config file, same manifest format, same load
order — so a host can be managed from the app on a desktop and then handed to a
server, or run headless from the start. It can run
[more servers](#more-than-one-server) beside that one, under the same address.

It is Linux-first (that is where dedicated servers live) and expects a service
manager to own it: no daemonizing, no PID files, no log files. It logs to
stderr, exits on SIGTERM, and lets systemd do the rest.

- [From nothing to a running server](#from-nothing-to-a-running-server): start here
- [Install the package](#install-the-package)
- [Set up an instance without the GUI](#set-up-an-instance-without-the-gui)
- [Run it](#run-it)
- [More than one server](#more-than-one-server)
- [Co-admins](#co-admins)
- [The fence round the game server](#the-fence-round-the-game-server)
- [Run it under systemd](#run-it-under-systemd)
- [Day-2 operations](#day-2-operations)
- [Ports](#ports)
- [Gotchas](#gotchas)

## From nothing to a running server

This takes a fresh Debian or Ubuntu server to one that friends can join, with the
official TES3MP 0.8.1 and one server, called `mundus` here. You need `sudo` on it and your
own copy of Morrowind. Everything after this part is for looking things up.

**1. Install the package.** Download `lerevar-host_<version>_amd64.deb` from the
[releases page](https://github.com/loragea/lerevar/releases). TES3MP's server needs one
library that a fresh system lacks, `libluajit-5.1-2`:

```sh
sudo apt update
sudo apt install ./lerevar-host_<version>_amd64.deb libluajit-5.1-2 curl
```

**2. Unpack TES3MP.** The archive with `tes3mp-server` in its name is enough for a host:

```sh
sudo -u lerevar mkdir -p /srv/lerevar/mundus/tes3mp /srv/lerevar/mundus/data/.lerevar /srv/lerevar/morrowind-data
curl -fL "https://github.com/TES3MP/TES3MP/releases/download/tes3mp-0.8.1/tes3mp-server-GNU+Linux-x86_64-release-0.8.1-68954091c5-6da3fdea59.tar.gz" \
  | sudo -u lerevar tar -xz -C /srv/lerevar/mundus/tes3mp
```

`A lone zero block` is a remark of `tar` about this archive and no error.

**3. Set the password.** Open the server's settings:

```sh
sudo nano /srv/lerevar/mundus/tes3mp/TES3MP-server/tes3mp-server-default.cfg
```

Under `[General]`, write a password behind `password =`, and set `maximumPlayers` and
`hostname` as you like. Under `[MasterServer]`, set `enabled = false`, or the server is
listed for everybody in TES3MP's server browser.

**4. Bring the game's three `.esm` files.** They are in the `Data Files` folder of your
Morrowind. The host only compares them with those of the players, and never sends them to
anybody. From your own computer, in that folder:

```sh
scp Morrowind.esm Tribunal.esm Bloodmoon.esm you@your-server:
```

Then on the server:

```sh
sudo install -o lerevar -g lerevar -m 0644 Morrowind.esm Tribunal.esm Bloodmoon.esm /srv/lerevar/morrowind-data/
```

**5. Write the two files that Lerevar reads.** Copy both commands as they are. Only `name` and
`description` are yours to choose: players see the name.

```sh
sudo tee /etc/lerevar/config.json >/dev/null <<'END'
{
  "onboardingComplete": true,
  "ownedInstances": [
    {
      "id": "mundus",
      "name": "Mundus Patens",
      "description": "Friend-group server",
      "path": "/srv/lerevar/mundus",
      "dataDir": "/srv/lerevar/mundus/data",
      "runtimeHint": {
        "kind": "githubRelease",
        "repo": "tes3mp/tes3mp",
        "releaseId": "",
        "tag": "tes3mp-0.8.1"
      }
    }
  ],
  "syncedInstances": null,
  "rootPath": "/srv/lerevar",
  "syncPort": 25567
}
END
sudo -u lerevar tee /srv/lerevar/mundus/data/.lerevar/load-order.json >/dev/null <<'END'
{
  "version": 1,
  "baseGameData": "/srv/lerevar/morrowind-data",
  "entries": []
}
END
```

The `runtimeHint` is what lets a player get the right TES3MP with one button.

**6. Check, then start.**

```sh
sudo -u lerevar lerevar-host --check
sudo systemctl enable --now lerevar-host
sudo journalctl -u lerevar-host -f
```

The check has to end with `result:         OK`, and its `fence:` line with `works, game
servers run away from the rest of the host`. If the fence does not work, see
[what is in the way](#see-that-it-works). In the log, `TES3MP dedicated server launched`
says that the game is up. Its complaint `Could not find Lua CJSON` is harmless. Ctrl+C leaves
the log, and the server runs on.

**7. Let your friends reach it.** The game uses **UDP 25565**: open it in the server's firewall,
and forward it if the server is behind a router. The mods and the password go through **TCP
25567**, which is not encrypted as it is now. So choose:

- **All of you are on one network or VPN.** Open TCP 25567 there, and not to the internet. The
  server's address is the one it has in that network, such as `192.168.1.20`.
- **Your friends come over the internet.** Put a [reverse proxy](#reverse-proxy) in front of it,
  Caddy for one, and open the proxy's ports instead: TCP 443, and TCP 80 for its certificate. The
  server needs a domain name, and its address is `https://mw.example.org`.

From another computer, `http://192.168.1.20:25567/health` or `https://mw.example.org/health` then
shows `ok` in a browser. The game's port cannot be seen that way: join once the way your friends
will before you invite anybody.

**8. Invite your friends.** Send them that address, the password from step 3, and a link to the
[releases page](https://github.com/loragea/lerevar/releases).

**9. Put mods on it.** Make a token for yourself, and one for each friend who may change the
mods:

```sh
sudo -u lerevar lerevar-host admin add ada
```

The long line it prints is the token. Whoever has it does the rest from their own computer, in
the desktop app: [Co-admins](#in-the-desktop-app). Mods can also be
[copied into the server's folder](#3-mod-packages) by hand.

## Install the package

Every release publishes a Debian package of the daemon and a plain tarball:
<https://github.com/loragea/lerevar/releases>.

```sh
sudo apt update
sudo apt install ./lerevar-host_<version>_amd64.deb
```

That gives you:

| Path | What |
| ---- | ---- |
| `/usr/bin/lerevar-host` | the daemon |
| `/usr/bin/lerevar-cli` | the command-line client and co-admin tool |
| `/lib/systemd/system/lerevar-host.service` | the unit, **installed disabled** |
| `/etc/lerevar/` | where the daemon looks for `config.json` |
| `/usr/share/doc/lerevar-host/headless-hosting.md` | this guide |

plus a `lerevar` system user with its home at `/srv/lerevar`, which is where
the instance layout below assumes the instances live.

Nothing is started. The daemon refuses to invent a config file, so set an
instance up first ([below](#set-up-an-instance-without-the-gui)) and then
`systemctl enable --now lerevar-host`.

`lerevar-host --version` should answer straight away.

`apt` installs three packages along that this one recommends. The daemon runs without them, but

- without `bubblewrap` a game server can reach whatever the daemon can:
  [The fence round the game server](#the-fence-round-the-game-server);
- without `git` or without `bubblewrap` co-admins can choose no
  [server scripts](#which-server-scripts-co-admins-may-choose);
- without `libluajit-5.1-2` official TES3MP does not start. `apt` finds it only after an
  `apt update`, and says nothing when it does not. `--check` names every library that is missing.

**To upgrade,** install the newer package the same way. A daemon that runs is then restarted,
which ends the game for everyone who is playing, so choose the hour. One that you have stopped
stays stopped.

The prerelease `v0.2.0-rc` was called `nerevar-host`. That is another package, and this one does
not take its place or its servers. Remove it first, since both want the same ports.

**To remove it,** `sudo apt remove lerevar-host` ends the game servers in order and takes the
programs away. Your config in `/etc/lerevar/`, the user `lerevar` and everything in
`/srv/lerevar` stay, after `apt purge` too. After `remove`, a new installation is enabled as
before and starts at the next boot. After `purge` it is disabled.

**Not on a Debian derivative?** Three other routes, same contents:

- **Arch** — `packaging/arch/lerevar-host/PKGBUILD`; `makepkg -si` from that
  directory.
- **rpm** — `packaging/rpm/lerevar-host.spec`; `rpmbuild -ba` it against the
  release tarball. No prebuilt rpm is published.
- **Tarball** — `lerevar-host-<version>-linux-x86_64.tar.gz` carries both
  binaries, this guide, and the unit file. Unpack it, put the binaries where
  you want them, and do the service user and the unit by hand as below.

### From source

The daemon needs the Rust stable toolchain and nothing else — no Tauri, no
Node, because it does not depend on the GUI crate:

```sh
cd src-tauri
cargo build --release -p lerevar-host -p lerevar-cli
sudo install -m 0755 target/release/lerevar-host /usr/local/bin/
sudo install -m 0755 target/release/lerevar-cli /usr/local/bin/
```

A from-source install owns none of the paths in the table above, so the service
user, `/etc/lerevar/`, and the systemd unit are yours to create — see
[Run it under systemd](#run-it-under-systemd). The example unit's `ExecStart`
points at `/usr/local/bin`, which is where the commands above put the binary;
the packages rewrite it to `/usr/bin`. Install `bubblewrap` too, for
[the fence](#the-fence-round-the-game-server), `git`, for
[server scripts](#which-server-scripts-co-admins-may-choose), and LuaJIT, which official
TES3MP needs: `libluajit-5.1-2` on Debian and Ubuntu, `luajit` on Fedora and Arch.

## Set up an instance without the GUI

An instance is a directory tree plus an entry in a config file. Nothing in
either is GUI-specific, so both can be created by hand.
[The short way](#from-nothing-to-a-running-server) is above; this is each part of it
in full.

### 1. A service user and a home for the instances

The Debian package has made the user and `/srv/lerevar`. Without it, do that first:

```sh
sudo useradd --system --home-dir /srv/lerevar --create-home lerevar
```

Then make the folders of the instance:

```sh
sudo -u lerevar mkdir -p /srv/lerevar/mundus/tes3mp /srv/lerevar/mundus/data
```

The layout the daemon expects, using `/srv/lerevar/mundus` as the instance root:

```
/srv/lerevar/mundus/
├── tes3mp/            # the TES3MP install (tes3mp-server, its cfg, server/)
├── profile/           # made at the first start: the server's logs
└── data/              # one directory per mod package
    ├── Better Bodies/
    ├── Tamriel Rebuilt/
    └── .lerevar/      # Lerevar's own state: load-order.json, manifest.json
```

### 2. A TES3MP server install

Unpack a TES3MP release into `tes3mp/`. Of the
[official releases](https://github.com/TES3MP/TES3MP/releases), take the archive with
`tes3mp-server` in its name. It is the same build as the one that players get, and of what a
fresh Debian or Ubuntu lacks it needs only `libluajit-5.1-2`. The full archive has the game
in it too, whose libraries (Qt and OpenGL among them) its server also asks for. All of it has to
belong to the daemon's user, which writes in there:

```sh
sudo -u lerevar tar -xz -C /srv/lerevar/mundus/tes3mp < tes3mp-server-*.tar.gz
```

Any layout works as long as
`tes3mp-server`, `tes3mp-server-default.cfg` and `server/data/` are somewhere
below it — the daemon searches a few levels deep, so
`tes3mp/TES3MP-server/tes3mp-server` is fine. It does not look for them inside
`server/data/` itself: the server's scripts write there.

If `home` under `[Plugins]` in the cfg names another folder than `./server`, the
daemon goes by that, for `data/` as for `scripts/config.lua`. That folder, its
`data/` and the whole of `tes3mp/` may each be a link to another place. Links
that lie inside `data/` are not followed.

Then edit `tes3mp-server-default.cfg`. This file — not the Lerevar config — is
the source of truth for the game port, the server password, and the player cap:

```ini
[General]
# UDP game port clients connect to
port = 25565
maximumPlayers = 8
hostname = Mundus Patens
# doubles as the sync password (see below)
password = choose-something

[MasterServer]
# true lists the server in TES3MP's public server browser
enabled = false
```

The official cfg comes with no password and with `enabled = true`.

A comment needs a line of its own. TES3MP takes everything after the `=` as the
value, so one behind the password becomes part of it.

The `[General] password` value is what Lerevar clients must send to sync
(`X-Lerevar-Sync-Password`), and it is what the game client asks for on connect.

The daemon does not start without a password, since anyone who finds an open
server can join it and download its mods. To host one all the same, put
`"allowServersWithoutPassword": true` in the Lerevar config. Only the owner of the
machine can: co-admins have no way to change it.

### 3. Mod packages

One directory per package under `data/`, each shaped like a Morrowind data
directory (loose `meshes/`, `textures/`, `.esp`/`.esm` files at the package
root, and so on) — exactly what the app's data manager builds. Copy them in
however you like, so that they belong to the user of the daemon. With `rsync`:

```sh
sudo rsync -a --delete --chown=lerevar:lerevar "Better Bodies/" /srv/lerevar/mundus/data/"Better Bodies"/
```

Do not put base-game data files in a package — see the mod-redistribution notice
in the [README](../README.md#important-disclaimer-notice--read-before-hosting-or-sharing-mods).
The host enforces this for the six official files (`Morrowind.esm`,
`Tribunal.esm`, `Bloodmoon.esm` and their three `.bsa` archives, matched by name
at any depth): an admin upload containing one is refused, and the manifest
build leaves any it finds in `data/` out of the manifest with a warning, so they
are never served.
The three `.esm` files have to be on the host all the same, in a folder outside the
instance that [the load order](#5-a-load-order) names in `baseGameData`. The host reads
them to compare them with the players' and never serves them. It does not need the `.bsa`
archives.

Your players need their own copy of each of the three `.esm` files that is in
that folder, and it has to be an edition your server accepts: the English or the
Russian Game of the Year Edition, or the same files as yours. TES3MP compares
them when a player connects and closes the connection on a difference. So
Lerevar makes the comparison first, when a player joins and at every sync. A
player whose files will not do downloads nothing and is told which file it is
and what to do about it.

`config.enforceDataFiles = false` in the server's `server/scripts/config.lua`
switches TES3MP's comparison off. Lerevar then lets in any edition too, from the
next player on, but still asks for the files themselves: a player without an
expansion would be in another world than the rest. The TES3MP server reads the
setting when it starts, so restart it after a change.

### 4. The Lerevar config file

`/etc/lerevar/config.json`, the service-account default the daemon looks for
when `--config` is not given (a desktop user's per-user GUI config is checked
first — see [Run it](#run-it)). The daemon **never creates it**: unlike the app,
there is no onboarding to walk you through. Write it as root, with
`sudo nano /etc/lerevar/config.json` for example. The user of the daemon has to be able to read
it.

```json
{
  "onboardingComplete": true,
  "ownedInstances": [
    {
      "id": "mundus",
      "name": "Mundus Patens",
      "description": "Friend-group server",
      "path": "/srv/lerevar/mundus",
      "dataDir": "/srv/lerevar/mundus/data"
    }
  ],
  "syncedInstances": null,
  "rootPath": "/srv/lerevar",
  "syncPort": 25567
}
```

Every key shown is required (`syncedInstances`/`rootPath` may be `null`).
`syncPort` is the TCP port the manifest/file server listens on — Lerevar's own
port, distinct from the TES3MP game port. `id` is what `--instance` matches
(name works too).

#### The TES3MP build your players need

TES3MP admits a player only when their TES3MP was built from the same commit
as the server's. The daemon therefore tells every client which build this
instance runs. There is nothing to set: it reads the commit hash from the
second line of `resources/version`, beside the server program that it starts.
It reads it anew for every client, so restart the TES3MP server after you
replace the install.

At every sync a client compares that hash with its own copy of TES3MP, whether
it came from a release, a folder or an archive. The same hash is the same build,
whatever the release tags say. A different one holds the launch, since TES3MP
would turn the player away. The player is offered an update when your
`runtimeHint` below names a tag they do not have, and is otherwise told to ask
you which build you run. So set the hint, or
[link to the page](#linking-to-where-your-tes3mp-can-be-downloaded) where they can
download it.

`--check` prints the hash that players will be told:

```
  tes3mp build:   68954091c54d0596037c4fb54d2812313b7582a1
```

When the install holds no commit hash there, `--check` says so and players are
told nothing about the build.

#### Suggesting a TES3MP runtime to players (optional)

Players pull their own TES3MP build; the host never sends one. If your server
needs a particular build — a fork that publishes its runtime as GitHub
releases in its own repository, say — add a `runtimeHint` to the instance and
the daemon advertises it in the manifest summary.

**What a host controls is the version, not where it comes from.** A client
ships its own list of trusted runtime repositories (the official
`tes3mp/tes3mp` and the MundusPatensMP fork `loragea/MundusPatensMP`, plus
any a player has added under **Settings → Trusted runtime sources**), and a
hint may only *select among* those. Hint a
repository the player trusts and their picker preselects it with the release
you named; hint anything else and the client says your suggestion was not one
of its trusted sources, preselects the official repository with no release
chosen, and downloads nothing from yours. That is deliberate: a host that
could name the repository could name one whose "TES3MP" is any executable it
likes.

The `tag`, though, is honoured either way. At every sync a client that does
not already have the build this host runs compares the tag against the version
it has installed and, when they differ, offers to install the required version
— from *its* repository for this instance — and refuses to launch until it
has. So a fork server's players need to add
the fork's repository once, in Settings, before the hint does anything;
without that they get the message and no download. Tell them the repository
slug out of band, alongside your address and password.

```json
{
  "id": "mundus",
  "name": "Mundus Patens",
  "description": "Friend-group server",
  "path": "/srv/lerevar/mundus",
  "dataDir": "/srv/lerevar/mundus/data",
  "runtimeHint": {
    "kind": "githubRelease",
    "repo": "owner/name",
    "releaseId": "",
    "tag": "0.8.1",
    "platformAssets": {
      "windows": "mymp.Win64.release.0.8.1.zip",
      "linux": "mymp-GNU+Linux-x86_64-release-0.8.1.tar.gz"
    }
  }
}
```

`repo` is `owner/name`; `tag` is the release tag exactly as published there
(the official repository's tags read `tes3mp-0.8.1`, not `0.8.1`), and is
what the client matches against the repository's releases (`releaseId` may be
left empty) *and*, for a player whose build is not known to be this host's,
what it enforces against the installed runtime. Only `"kind": "githubRelease"` can be advertised — a path on this
machine means nothing on a player's — and the repository must be public, since
Lerevar does not sign in to GitHub. Omit the key entirely to suggest nothing,
which is the default; omit `tag` and you pin no version.

`platformAssets` is optional and only for a repository whose release files are
not named the way the official TES3MP ones are. A client works out on its own
which file of a release is the build for its platform, by the official naming;
name a file here — one per platform, any of `windows`, `linux`, `macos`, each
a plain file name with no path in it — and clients on that platform download
that file instead. Leave a platform out and it falls back to the naming rules,
so a fork that follows them needs none of this. A client whose release does not
contain the file you named is told which name was missing from which release.

`--check` reports what will be advertised, including any asset names, and says
so when a hint is unusable and will be ignored:

```
  runtime hint:   suggests owner/name 0.8.1 to players
  runtime asset:  windows players download mymp.Win64.release.0.8.1.zip
  runtime asset:  linux players download mymp-GNU+Linux-x86_64-release-0.8.1.tar.gz
```

### 5. A load order

The load order (`data/.lerevar/load-order.json`) decides which packages are
served, in what order, with which plugins enabled. Build it from what is on disk:

```sh
sudo -u lerevar lerevar-host --config /etc/lerevar/config.json --scan --check
```

`--scan` scans `data/` and merges the result into `load-order.json` — new
package directories are appended (enabled, lowest priority), directories that
have disappeared are dropped, plugin lists are refreshed. It is the headless
equivalent of the data manager's rescan in the app. A scan reads directory
entries and filenames only; it hashes nothing, so it stays fast on a large
`data/`. Checksums are computed by the manifest rebuild that every normal run
does at startup. `--check` then prints what would be hosted and exits without
starting anything:

```
lerevar-host --check
  config path:    /etc/lerevar/config.json
  instance:       Mundus Patens (mundus)
  instance root:  /srv/lerevar/mundus
  data dir:       /srv/lerevar/mundus/data
  sync port:      25567 (http)
  tes3mp runtime: OpenMW 0.47 at /srv/lerevar/mundus/tes3mp
  tes3mp server:  found (/srv/lerevar/mundus/tes3mp/tes3mp-server)
  tes3mp build:   68954091c54d0596037c4fb54d2812313b7582a1
  password:       set
  load order:     4 package(s), 4 enabled, 3 plugin(s)
  manifest:       none yet (…/data/.lerevar/manifest.json) — a run rebuilds it
  fence:          works, game servers run away from the rest of the host
  result:         OK
```

To reorder packages, enable/disable one, or turn an individual plugin off, edit
`load-order.json` (`priority` ascending = load order; `enabled` on the entry and
on each plugin). Base-game data goes in `baseGameData`:

```json
{
  "version": 1,
  "baseGameData": "/srv/lerevar/morrowind-data",
  "entries": [ … ]
}
```

Leave it out and the list names no game files: the server starts, but no
player's game does. `--check` and every start warn about it.

### 6. Instance settings (optional)

`data/.lerevar/instance-settings.json` holds the per-instance game and OpenMW
settings that the app's settings page edits. Every manifest rebuild reads it:
at daemon start (unless `--no-manifest-rebuild`) and on each
`POST /admin/apply`. `--scan` on its own does not read it; the rebuild that
follows does. A missing file means the defaults of the gameplay settings, and that each
player chooses their own graphics. A rebuild writes the file back normalized: gameplay
settings that are missing get their defaults, and blank or `#` lines are dropped from
`openmwCfgOverrides`. Invalid JSON fails the rebuild.

The fields:

- `version`: `2`. A file of version 1 holds a default for every graphics setting, whether
  you had touched it or not. The first rebuild takes out of its `openmwSettings` what
  equals such a default, and `[Graphics]`, which never did anything. The log names once
  what went and what is still sent.
- `tes3mpGameSettings`: gameplay settings TES3MP enforces, written into the
  `config.gameSettings` block of the server's `server/scripts/config.lua`, e.g.
  `[{"name": "best attack", "value": {"boolean": false}}]`.
- `openmwSettings`: the `settings.cfg` values that are to hold for every player, by
  section and key, e.g. `{"Shaders": {"auto use object normal maps": {"boolean": true}}}`.
  Each player keeps their own value of any setting that is not here. To give one back
  to them, take it out.
- `openmwCfgOverrides`: extra `openmw.cfg` lines, one string each, e.g.
  `["fallback=Weather_Clear_Sky_Night_Color,0,0,0"]`. Only `content`,
  `encoding`, `fallback`, `fallback-archive` and `groundcover` are taken. Other
  keys are left out with a warning in the log, since they could point a player's
  game at other folders, its saves included.
- `openmwSettingsCfgOverrides`: raw `settings.cfg` text appended after
  `openmwSettings`, e.g. `"[Cells]\nviewing distance = 7168"`.

A player's client leaves out three `settings.cfg` settings, which name things
on the player's own disk: `screenshot format` in `[General]`, and `nav mesh path
prefix` and `recast mesh path prefix` in `[Navigator]`.

The manifest carries the whole file, so players receive changes on their next
sync. Their client applies the OpenMW settings only while TES3MP runs and takes
them out of the player's own afterwards.

The TES3MP server reads `config.lua` only when it starts, so a change to
`tes3mpGameSettings` takes effect after a server restart.

## Run it

```
lerevar-host [--config <path>] [--instance <id-or-name>] [--port <n>]
             [--scan] [--no-manifest-rebuild] [--sync-only] [--check]
             [--tls-cert <path> --tls-key <path>]
```

With no subcommand it runs as the daemon, as below. `lerevar-host admin …`
manages co-admin tokens and exits without binding anything — see
[Co-admins](#co-admins). So does `lerevar-host scripts …`, which says
[which server scripts co-admins may choose](#which-server-scripts-co-admins-may-choose).

| Flag | Effect |
| --- | --- |
| `--config <path>` | Config file to read. Default: the per-user GUI config (`$XDG_DATA_HOME/io.github.loragea.lerevar/config.json`) if it exists, else `/etc/lerevar/config.json`. Never created automatically. |
| `--instance <id-or-name>` | Which owned instance to host (id first, then name). Optional when the config has exactly one. |
| `--port <n>` | Sync-port override for this run only; the config file is not touched. |
| `--scan` | Rescan `data/` and merge into `load-order.json` before hosting. The first server's only, on a host with [several](#more-than-one-server). |
| `--no-manifest-rebuild` | Serve the `manifest.json` already on disk instead of rebuilding it. |
| `--sync-only` | Host sync only; don't launch the TES3MP server. |
| `--check` | Print the summary above and exit 0/1 without starting anything. |
| `--tls-cert <path>` | PEM certificate chain; serves the sync port over HTTPS. Requires `--tls-key`. Also read from `LEREVAR_TLS_CERT`. See [HTTPS](#https). |
| `--tls-key <path>` | PEM private key for that certificate. Requires `--tls-cert`. Also read from `LEREVAR_TLS_KEY`. |

`RUST_LOG` sets the log level (`info` by default; `RUST_LOG=debug` adds sync and
scan progress events).

A normal run does this, in order:

1. Load the config, pick the instance.
2. Rebuild `manifest.json` from the load order — hashing every file in every
   enabled package — and rewrite TES3MP's `requiredDataFiles.json` so the
   server enforces exactly the plugins the manifest ships. This is what the
   app's *Save & host* button does, and why clients never see a manifest that
   disagrees with the host's disk.
3. Start the sync server on the sync port and activate hosting.
4. Launch the TES3MP dedicated server in [its fence](#the-fence-round-the-game-server),
   piping its output into the log.
5. Wait, and [start the game server again](#when-the-game-server-goes-down) if it
   goes down. On SIGTERM, Ctrl+C, or SIGHUP when its terminal is closed:
   [end the game server](#how-a-game-server-ends), deactivate hosting, exit 0. Started
   with `nohup`, it goes on when the terminal is closed.

Rebuilding costs a checksum pass over the whole data directory at every start
(seconds for a small list, longer for a big one). `--no-manifest-rebuild` skips
it — a fast restart, at the price of possibly serving a stale mod list, which
the daemon warns about when the load order is newer than the manifest.

Exit codes: `0` asked to stop, `1` startup or config failure. A bad config or
certificate, a sync port that is taken, a missing load order, a server without a
password, a `gameServerFence` that cannot be used and a TES3MP server program that is missing or not executable all end the
daemon at its start, with the reason in the log. The example systemd unit then starts it
again every five seconds, so a port that comes free is enough. A game server that dies or
does not start does not end it.

### When the game server goes down

The daemon starts a TES3MP server that died again after 5 seconds, and then every
30 seconds until it stays up. One that stops within 30 seconds of its launch has
not stayed up. Meanwhile players can go on syncing and co-admins can still get in.

Each death and each start that failed is one line in the log:

```
The TES3MP server stopped on its own (exit status: 139). Starting it again in 5s; players can sync meanwhile
The TES3MP server did not start, next try in 5s: Another program on the host uses its game port, UDP 25565.
```

So **an active service does not mean that the game server is up.** `lerevar-cli admin
status` and the app's co-admin page say since when it is down and why the last start
failed. TES3MP is run by a script, so a crash shows as an exit status above 128: 139 is a
segmentation fault.

Every start reads `tes3mp-server-default.cfg` again. What has changed in it is in force from
then on, for the game and for syncing alike. Until then players sync with the password that
the game asks for. If the password is gone from it, the server stays down until there is one,
unless [the config allows servers without one](#2-a-tes3mp-server-install). After a change of
the game port, restart the daemon: players are told the new one only then, or when a
co-admin applies.

A start does not look for changed mods. The game server requires the plugins of the
manifest that players are served, until a restart of the daemon or an apply builds a new
one.

TES3MP also begins a log file of its own at every start,
`<instance>/profile/config/openmw/tes3mp-server-<time>.log`. The daemon keeps the ten newest
of each server. What they say is in the daemon's log too, for as long as that goes back.

A game server that you stop by hand comes back too. Stop the daemon instead, or run it
with `--sync-only`.

### How a game server ends

When the daemon stops a game server, for a restart, a removal or its own end, it asks the
server to end by itself: TES3MP does so when it reads a line break on its input. That runs
`OnServerExit`, in which server scripts save what they have only in memory. A server that has
not ended after 20 seconds, because a script hangs for example, is killed, and the log says
so. Either way everything that it started goes with it. Several servers end at the same time,
so the end of the daemon takes a little over 20 seconds at most.

**If the daemon itself is killed,** its game servers go on. The players notice nothing, and the
world is saved as always. Under systemd they then get a SIGTERM each, end in order as well,
and the daemon starts anew. Keep `KillMode=control-group`, the default, for that: with `mixed`
or `process` they are killed or left behind. Without a service manager, end what is left with
`kill <pid of tes3mp-server.x86_64>` before you start the daemon again. It finds the
game port taken until then.

## More than one server

One daemon can run several TES3MP servers under one address. The instance of the
config file is the **first server** and stays where it is, at the bare address.
Another one has a name, and its players enter that behind the address:

```
https://mw.example.org/friday          http://myhost:25567/friday
```

It has to be a full address, with `http://` or `https://`, and the port if there is
one to give. Each server has its own mods, world, password and TES3MP, and none of
them opens or stops another. All of them have the same [co-admins](#co-admins).

The name is 1 to 32 characters of `a-z`, `0-9` and `-`, and begins with a letter or
a digit. `admin`, `health`, `ping`, `manifest`, `download` and `packages` are taken
by the host itself. The name is also the folder, in the config's `rootPath`. Choose
it well: players have it in their address.

### Let co-admins make servers

You do this once, on Linux. After that, [co-admins make servers](#making-a-server) and
[remove them](#removing-a-server) without you and without a restart.

1. Open some UDP ports in the firewall, one for each server that there may be beside the
   first. The sync port stays the only TCP port.
2. Name them in the config, and a folder for the servers if there is none yet:

   ```json
   "rootPath": "/srv/lerevar",
   "gamePorts": "25566-25570"
   ```

   The daemon's user has to be allowed to write in the `rootPath`. The daemon does not
   start with a range that is none.
3. Restart the daemon. `--check` says what is missing, if anything is.

The number of ports is the limit on servers, removed ones included. The other limit is the
disk: each server has its own copy of TES3MP and of the mods. Without `gamePorts` nobody
can make a server, and everything else works as before.

Behind a reverse proxy, see that it waits long enough: making a server is one request that
takes as long as copying and hashing the mods, and so does [applying](#changing-the-mod-list-over-http)
a change to them. If the proxy gives up, the host finishes all the same, and the list of
servers shows it.

### Set up another server by hand

You can also do it yourself, for example for a server with another TES3MP than the first.

**1. Make the folder.** It is laid out like [the first](#1-a-service-user-and-a-home-for-the-instances),
and nothing in it may be shared with another server or be a link to its files. A link
to another disk is fine, if no other server uses what it leads to:

```sh
sudo -u lerevar mkdir -p /srv/lerevar/friday/tes3mp /srv/lerevar/friday/data
```

Unpack a TES3MP release into `tes3mp/` and [set its cfg](#2-a-tes3mp-server-install):
a password, and a `port` that no other server has. Open that UDP port in the firewall.

**2. Give it a load order.** Either copy the mods of the first server:

```sh
sudo -u lerevar rsync -a --exclude .lerevar /srv/lerevar/mundus/data/ /srv/lerevar/friday/data/
sudo -u lerevar mkdir -p /srv/lerevar/friday/data/.lerevar
sudo -u lerevar cp /srv/lerevar/mundus/data/.lerevar/load-order.json /srv/lerevar/friday/data/.lerevar/
```

or begin without mods, with this as `/srv/lerevar/friday/data/.lerevar/load-order.json`,
and have a co-admin upload them to `https://mw.example.org/friday`:

```json
{
  "version": 1,
  "baseGameData": "/srv/lerevar/morrowind-data",
  "entries": []
}
```

**3. Put it on the list,** `servers.json` in the config's `rootPath`, here
`/srv/lerevar/servers.json`:

```json
{
  "version": 1,
  "servers": [
    {
      "name": "friday",
      "id": "8a1f0c52-6d0e-4a55-9f0b-3f1c5a2b7d10",
      "displayName": "Friday evenings"
    }
  ]
}
```

`name`, `id` and `displayName` are required. The `id` is any text that no other server
has; the app uses a UUID. `displayName` is what players' apps call the server.
`createdAt`, `createdBy`, `removedAt` and `removedBy` may be given too. Leave `createdAt`
out for a world that you bring along: a co-admin may [delete](#removing-a-server) a server
that was made less than a day ago without waiting. A server with a
`removedAt` is not hosted, and its address answers as if it had never been; its folder
stays. [Co-admins](#removing-a-server) set these two when they remove a server. `removedAt` is a time as in RFC 3339, `"2026-05-31T18:00:00Z"`. With anything
else there, the server is not hosted either, and the log says why. Of two entries with
one name the first counts.

**4. Look, and restart.** `--check` then also prints every server:

```
  servers:        listed in /srv/lerevar/servers.json
    /             the first server, game port 25565
    /friday       "Friday evenings", game port 25566
```

The first server is up first. The others follow one by one, in the order of the list,
as their mods are hashed, and until then their addresses answer that they are starting.
So a server on a disk that does not answer holds up those after it on the list. The log
says whose turn it is: `[friday] Making this server ready`. `--check` looks at the other
servers for 10 seconds at most, and then says which it has not looked at and passes.

**A server that cannot be started** does not keep the rest from running: one without a
password, a TES3MP or a load order that can be read, with the port, the `id` or a
folder of another, or with a name that will not do. Its address says that it could not
be started, and the log and `--check` say why. Repair it and restart the daemon. If
`servers.json` itself cannot be read, the first server runs alone. So it does without
a word if the daemon's user may not enter the `rootPath`, as with one in somebody's
home: that is a host without a list. Only a fault of the first server
[ends the daemon](#run-it).

In the log, nearly every line about another server begins with its name: `[friday] …`.
The exceptions are a few from the building of its manifest, and they name a folder or a
package of it.

**One daemon hosts the list.** A second one with the same `rootPath` runs its first
server alone, says so in the log, and lets co-admins change nothing. The daemon holds a
lock on `.servers.lock` beside the list for that, and only on a host that has a list. If
the lock cannot be made at all, as on some network disks, the log says so and the servers
run, but co-admins cannot change which there are. Then see to it yourself that no second
daemon has that `rootPath`.

**You may edit `servers.json` while the daemon runs.** It reads the file again for every
change that a co-admin makes, and keeps what it does not know. A server that you add is
listed as not started. It starts with the daemon, or when a co-admin
[restores](#removing-a-server) it. A new `displayName` is what players are told from the next
start of that server's game on, as when a [co-admin changes
it](#changing-the-settings-of-a-server). The `hostname` in the server's cfg,
which TES3MP itself shows, is yours to change then. If the file cannot be read, the daemon
changes nothing in it and refuses with that reason.

**What differs from the first server:** `--scan` leaves the others alone, so mods that
you copy into their folders by hand have to be put into `load-order.json` by hand too.
A [`runtimeHint`](#suggesting-a-tes3mp-runtime-to-players-optional) is given to the
players of another server as long as it runs the same TES3MP build as the first.

## Co-admins

A co-admin is somebody you let change the host's mod list and the
[settings](#changing-the-settings-of-a-server) of its servers, as the name and the password, and
[make](#making-a-server) and [remove](#removing-a-server) servers beside the first, without
giving them a shell. On a host with [several servers](#more-than-one-server) they are co-admins of all
of them. They do it [in the desktop app](#in-the-desktop-app), with
[`lerevar-cli`](#the-lerevar-cli-command), or with plain HTTP requests. They
authenticate with a **named bearer token**, separate
from the sync password players use — so `admin list` and the daemon's log say
*who* did something, and revoking one person does not change anyone else's
credentials.

Create one, as the daemon's user:

```
sudo -u lerevar lerevar-host [--config <path>] [--instance <id-or-name>] admin add ada
```

As root it would write a file that the daemon cannot read, and no token would work.

The token — 64 hex characters, 32 random bytes — is printed to **stdout,
alone**, so `… admin add ada > ada.token` captures the secret and
nothing else. Everything else the command says goes to stderr. It is shown
once and cannot be recovered: only its SHA-256 is stored. If it is lost,
revoke the name and add it again.

```
sudo -u lerevar lerevar-host admin list         # name, role, created-at (never hashes)
sudo -u lerevar lerevar-host admin revoke ada   # the token stops working immediately
```

The store is `<data dir>/.lerevar/admins.json` of the first server, owned by the daemon and
written `0600`. The GUI never touches it, so a desktop user editing the same
instance will not wipe it. The daemon re-reads it on every admin request, so
`admin add` and `admin revoke` take effect against a running daemon — no
restart, no signal. These commands exit `0` on success and `1` on failure
(unknown instance, duplicate name, unknown role), like every other non-daemon
path.

On a host with several servers, `https://mw.example.org/friday` is the address to change
`friday` at, in the app, with `lerevar-cli admin --host` and in every request below. An
`admins.json` in another server's folder is not read.

Co-admins can also choose server scripts, once you have said where from:
[Which server scripts co-admins may choose](#which-server-scripts-co-admins-may-choose).

### In the desktop app

This is all a co-admin needs, on Windows and on Linux. Give them the token over a
private channel, and the host's address if they have not joined the server. They need
neither Morrowind nor TES3MP for it.

- **They have joined:** on the server's page in the app, at the bottom, *Change
  the server's mods*. The address is filled in.
- **They have not:** *Synced instances*, *Change its mods from here*, *Add a
  server*. Where Lerevar is new, *Change its mods from here* is on its first page.

The app shows the full address the token will be sent to, and warns when it is
`http://`, before it asks for the token. It keeps the token once the host has
accepted it, in `co-admin-hosts.json` beside the app's `config.json`, readable
only by that user on Linux. After that the token goes to that address and to the
servers of the same host, and nowhere else: a redirect is reported and not followed.

**One token opens every server of the host.** It does not matter which server's
address it was entered for: at `https://mw.example.org/friday` the app looks for the
host one step up. It takes that for the host only if the token is good there and
`friday` is on the host's list.

A host with one server opens on that server's page. With
[several](#more-than-one-server) it opens on their list, which shows how each one is
and has a button that copies the address for players.

On a server's page a co-admin sees whether the game server runs and with which mod
list, uploads archives, edits the load order, applies or throws away what is staged, takes
back what they changed, restarts the game server, sets the TES3MP download page, and [changes the name, the
player limit, the password and whether TES3MP's server browser shows the
server](#changing-the-settings-of-a-server).
The page says when a restart is due for a change to count.

Under **Scripts** on the same page they choose what else the server has: scripts for
TES3MP from the places that you allow. As long as you allow none, the page shows them the
line to send to you, `lerevar-host scripts approve --suggested`, and it writes one for the
address of any other collection that they ask you for. They add scripts that Lerevar knows,
or have the host look for others in the same places. Nobody at Lerevar has tried those. If
the host cannot find out how one is loaded or what it needs, the page asks them. They take
scripts out, choose another version after reading what its author wrote about it, and change settings.
All of this is collected on their page, and other co-admins do not see it. **Try and use
these scripts** sends it, the host tries the scripts apart from the server that people play
on, and what works counts from the next restart. If somebody else has changed the scripts
meanwhile, the page shows who it was and what they did, and keeps the co-admin's own changes to send again.
When a script stops the game, the page says so on top, with the error and two ways out: to
turn that script off, or to go back to the last scripts with which no script stopped it.

On the list, or at the bottom of the one server's page, **New server**
[makes another one](#making-a-server), if you have [opened ports for
that](#let-co-admins-make-servers); otherwise it says what is missing. The co-admin
chooses the name in the address, the name players see, the password, the player limit,
the server it is made from, and whether it gets that one's mods. They can close the app
meanwhile, since the host finishes by itself. The password is not kept by the app and
cannot be read there later.

[Removing a server](#removing-a-server) is at the bottom of its page. Restoring it and
deleting it for good are on the list. Removing and deleting ask for the server's name.

Three things to know:

- **Undo** is the app's, which remembers what it has changed since it was opened. The host
  keeps no history. The mods that an apply deletes are gone from it, and come back when the
  app sends them again. It has them if that co-admin had synced the server on the same
  computer, and otherwise asks before it applies. Until Lerevar is closed, those old files
  take up room there. An apply can be taken back until somebody else has applied something,
  or has changed the mods on the host itself.
- The page works with a host older than itself, and leaves out what that host cannot
  do, or says so when it is asked for. Such a host cannot refuse a change that is based
  on an outdated state either, so the app looks once more right before it sends one.
- A forgotten token is forgotten for all servers of the host.

### Using a token

Send it as a bearer header on the sync port:

```
curl -H "Authorization: Bearer $(cat ada.token)" http://myhost:25567/admin/status
```

`GET /admin/status` reports whether hosting is active, the instance, load-order
counts, when the manifest was generated and how old it is, the pending change
set (`pendingChanges`: staged packages, packages marked for removal, whether a
load order is waiting — `null` when nothing is staged), whether a running
TES3MP server is behind the served manifest (`tes3mpPluginListStale`), the page
players are pointed to for TES3MP (`tes3mpDownloadPage`), and —
when the daemon supervises the game server — whether TES3MP is running
(`tes3mpServerRunning`) and when it was launched (`tes3mpServerStartedAt`,
RFC 3339, `null` when it is not running). While the game server is
[down](#when-the-game-server-goes-down), `tes3mpServerDown` holds `since` and
`lastStartError`, which is `null` until a start has failed; otherwise it is
`null`. A missing or
unrecognised token is `401`; a valid token whose role does not grant the route's
capability is `403`. Both come back as `{"error": "..."}`. Every authenticated
request is logged with the admin's name, the method, the path, the response
status and, if it failed, the reason, at `info`, so
`journalctl -u lerevar-host` is the audit trail. A request that has reached the
host whole is finished and logged even if its caller goes away.

### Changing the mod list over HTTP

Co-admin writes are **staged, then applied**. Everything a co-admin uploads or
marks lands in `<data dir>/.lerevar/staging/` — never in `data/` — and one
`POST /admin/apply` turns the whole set into a new `data/`, a new
`load-order.json` and a new `manifest.json`. So a co-admin can stage over
several days, another admin can review `GET /admin/status` first, and one
approval publishes the lot. `POST /admin/discard` throws the pending set away.

Assume `H="http://myhost:25567"` and `A="Authorization: Bearer $(cat ada.token)"`.

**Upload a package.** The body is the archive itself — `.zip` or `.tar.gz`,
detected from its content — and the URL's last segment is the directory name
the package will take in `data/`. The host unpacks no `.7z` and no `.rar`; the
app and `lerevar-cli` make a `.zip` of one before they send it:

```
curl -X PUT -H "$A" --upload-file "Better Bodies.zip" "$H/admin/packages/Better%20Bodies"
```

The reply says what landed: `name`, `kind` (`mod` or `replacer`), the `plugins`
found, `archiveBytes`, `extractedBytes`, and `replacesExisting`. If the archive
holds **exactly one entry and it is a directory**, that wrapper is stripped and
its contents become the package; anything else is taken as-is, and only one
level is ever removed. A name that already exists in `data/` means *replace at
apply*, which `status` reports. A name is one plain path segment: no `/`, no
`..`, no `.`-leading or reserved names (`data`, `tes3mp`, `.lerevar`), at most
128 characters. An archive with a symbolic link in it is refused. If you front the
daemon with a reverse proxy, raise its body limit for `PUT /admin/packages/*`, and for
`PUT /<name>/admin/packages/*` with [more servers](#more-than-one-server). Others can
go on changing and applying things while an upload is on its way. One that is
broken off before all of it has arrived leaves nothing behind, and so does one that is
refused. One of which nothing arrives for ten minutes is broken off.

**How much of the disk uploads can take.** An archive can have 4 GiB and 200,000 files. All
that is uploaded to one server and not applied yet can take 20 GiB together: what is staged,
as it is unpacked, and the archives that are on their way. More than that is a `413`. To
change it, say how many GiB in [the config](#4-the-lerevar-config-file) and restart the
daemon:

```json
"uploadLimitGib": 40
```

2 GiB of the disk stay free besides, so that the world can still be saved. An upload that
would take of those is a `507`, before its first byte where that can be known: the archive
and what is in it are both there while it is unpacked. The answer says how much is free and
how much it takes. An apply moves what is staged and needs next to no room. It is refused,
with nothing changed, if less than 256 MiB are free and it deletes nothing that makes room.

**Set the load order.** The body is exactly the `load-order.json` document the
desktop app writes, so the rules are that file's rules; on top of them an entry
may name a staged package, and may not name a package that will exist nowhere
after apply. Fetch, edit, post back:

```
curl -H "$A" "$H/admin/load-order" > order.json     # {"current": ..., "pending": ...}
jq .current order.json | ... > proposed.json
curl -X POST -H "$A" -H 'Content-Type: application/json' \
     --data @proposed.json "$H/admin/load-order"
```

An order that says the same as the one on disk is not a change, and nothing waits for it.
The answer to the `GET` also has `packageChecksums`, one for the files of each package that
players get, and `lastApply`, the id of the last apply. Both show whether somebody has changed
something since. An apply can bring its id, a UUID, in an `X-Lerevar-Apply-Id` header.

**Two co-admins at once.** The order is posted whole, so a second one would
undo the first. `GET /admin/load-order` therefore also answers with a
`revision`, which names the order on disk and everything staged as they were
then. Send it back in an `X-Lerevar-Expected-Revision` header with
`POST /admin/load-order`, `/admin/discard` or `/admin/apply`, or with
`DELETE /admin/packages/<name>`, and the host answers `412` and changes nothing
if somebody has changed them since. The app does this; without the header a
request is taken as it comes.

What others only stage may be no reason to stop. An `X-Lerevar-Expected-Apply` header
with the `lastApply` of the `GET`, or with nothing in it if that is `null`, is refused in
the same way, and only after another apply. Those routes take it, and so do uploads and `keep`. An upload is checked when all
of it has arrived.

**Remove a package.** A staged upload is dropped outright; a package in `data/`
is *marked*, and apply is what deletes it. `404` if it is neither.

```
curl -X DELETE -H "$A" "$H/admin/packages/Old%20Mod"
```

To keep one that is marked, and leave the rest of what is staged as it is:

```
curl -X POST -H "$A" "$H/admin/packages/Old%20Mod/keep"
```

`409` if an apply that stopped halfway has deleted it already. Another apply finishes that one.

**Apply, or throw it away.**

```
curl -X POST -H "$A" "$H/admin/apply"      # returns the new manifest summary
curl -X POST -H "$A" "$H/admin/discard"    # clears staging and the pending set
```

Apply is serialized: a second one while the first is running is a `409`.
Applying with nothing pending is a `200` that still rebuilds — that is how you
regenerate a manifest after changing files on the host by hand. Do it right away:
until then no co-admin can see the change, and one who replaces the mod, or takes
back an earlier change to it, deletes yours. Players pick the new manifest up on
their next sync.

**Apply does not restart TES3MP.** The dedicated server reads its plugin list
once, at start, so after an apply the running game server is still enforcing
the old one. The daemon logs a warning and `status` reports
`tes3mpPluginListStale: true`.

**Restart the game server when the players are ready.** This is a separate
call because it **kicks everyone connected** — the game server stops and comes
back, and clients have to reconnect — so an apply publishes the new mod list
and you choose the moment it takes effect:

```
curl -X POST -H "$A" "$H/admin/restart"
```

The reply is `{"restarted": true, "pid": ..., "startedAt": ..., "wasRunning":
...}` with the new process's pid and launch time. The daemon has the old
server [end in order](#how-a-game-server-ends), waits for the game port to be
released, and relaunches with the `requiredDataFiles.json` the apply wrote, and
`tes3mpPluginListStale` goes back to `false`. A game server that is down, also one that never came up, is started
at once instead of at [the daemon's next try](#when-the-game-server-goes-down).
`systemctl restart lerevar-host` remains the equivalent from a
shell, at the cost of also dropping sync hosting for the few seconds the
manifest rebuild takes. A restart is serialized with apply: a `409` means one
of the two is already running. It is also a `409` on a `--sync-only` daemon,
which has no game server to restart.

### Changing the settings of a server

At a server's own address, so `$H/admin/settings` for the first server and
`$H/friday/admin/settings` for `friday`:

```
curl -H "$A" "$H/friday/admin/settings"                          # shows them
curl -X POST -H "$A" -H 'Content-Type: application/json' \
     --data @change.json "$H/friday/admin/settings"              # changes them
```

with one or more of these in `change.json`:

```json
{
  "displayName": "Friday evenings",
  "password": "...",
  "maxPlayers": 8,
  "listedPublicly": false
}
```

Both answer with the settings as they are now:

```json
{
  "displayName": "Friday evenings",
  "displayNameFixedBecause": null,
  "maxPlayers": 8,
  "hasPassword": true,
  "listedPublicly": false,
  "waitForRestart": true
}
```

`listedPublicly` is `enabled` under `[MasterServer]` in the cfg: whether the server is in
TES3MP's public server browser, where strangers see it. It cannot be set to `true` for a server
without a password, unless the owner [allows open servers](#2-a-tes3mp-server-install).

**A change is in force from the next start of the game,** all of it together. Until then the
game and syncing both ask for the old password, players are told the old name, and whoever
plays stays in. A change restarts nothing: choose the moment, and
[restart the game server](#changing-the-mod-list-over-http). A game that stops on its own
before that comes back with the new settings.

`waitForRestart` is `true` while the game runs with other settings than these. That is also so
after you have edited the cfg, or the server's `displayName` in `servers.json`, yourself. It is
`false` while the game is down, as its next start needs nobody.

**A `--sync-only` daemon** has no game to restart, so there a change is in force for syncing at
once, and `waitForRestart` is always `false`. If you run the game server beside it yourself,
restart that right after, or players sync with one password and are asked for another.
What you write into the cfg or the list yourself is in force for syncing with the next such
change, or when the daemon starts, and nothing tells co-admins that it is not yet.

The settings are written to the server's `tes3mp-server-default.cfg`, and nothing else in it
changes. The display name of a server beside the first is also written to `servers.json`. If
the daemon is stopped between the two, it finishes that when it starts: `renamedFrom` in the
list is its note for that.

**What stays the owner's:** the name of the first server, which is in the config, and
`displayNameFixedBecause` says so; the address and the game port; and whether a server may be
without a password (`allowServersWithoutPassword`).
`maxPlayers` is `null` when the cfg does not say how many can play.

It answers `400` to a value that will not do and to a field that it does not know, and `409` to
a new name for the first server, to listing a server that has no password, and while another
change is made. Then nothing is changed. On a
server that the desktop app hosts it is `409` too. No answer has the password and nor does the
log, which says who changed the one of which server. TES3MP's own log file in the server's
`profile/` is another matter: TES3MP writes there what a refused player gave as the password,
which after a change is often the old one. The new one travels in the request, so use [HTTPS](#https).

### Changing the server scripts

At a server's own address, as for the settings. Co-admins choose from the repositories that
the owner of the host has approved:

```
curl -H "$A" "$H/friday/admin/scripts"                           # shows them
curl -X POST -H "$A" -H 'Content-Type: application/json' \
     --data @scripts.json "$H/friday/admin/scripts"              # changes them
```

`scripts.json` names all the scripts that the server is to have, each with its version, and in
`set` the number that the first answer gave:

```json
{
  "set": 4,
  "scripts": [
    {
      "name": "welcome",
      "source": "https://github.com/…",
      "commit": "0123456789abcdef0123456789abcdef01234567"
    }
  ]
}
```

A script that is not on Lerevar's own list needs a `recipe` as well, which says how it is loaded.
[`found`](#the-sources-over-http) has it. What a script needs is added, and goes again with the
last that needs it.

**A choice is tried before it counts.** The host starts the server once more beside the real
one, with the new scripts: in the [fence](#the-fence-round-the-game-server) and without any
network, with an empty world, another password and copies of the files in `server/data/custom`.
It has 20 seconds to start and then has to stay up for three. There is a second such start if
scripts keep settings in files of their own: the first shows what each version sets by itself. The
game goes on meanwhile. If the server does not come up, the answer is `409` with the script and its
error, and nothing is changed. What a script does later, as when a player joins, no trial can tell.

Your own `customScripts.lua` runs in the trial too. Without a network, and with the folders that
you have opened with `write` only readable, it may fail there. That keeps nobody from choosing
scripts as long as it fails in the same way with the scripts from before, which one more start
shows. If it ends the server or never comes to an end, the answer says that the cause is this file
and none of the chosen scripts.

**The scripts count from the next start of the game,** also one after a crash. A change restarts
nothing. `waitForRestart` is `true` while a game runs that was started with another choice.

**Going back.** The last ten choices are kept, and `earlier` lists them. This makes the one
with the number `to` count again, as a new choice and without a trial:

```
curl -X POST -H "$A" -H 'Content-Type: application/json' \
     --data '{"set": 5, "to": 4}' "$H/friday/admin/scripts/back"
```

A choice with a script that stopped the game has `stoppedTheGame` in that list. One with a script
from a source that you have withdrawn cannot be taken, and `cannotGoBackBecause` says so, unless
the server has that script now at the same version.

The settings go back with the scripts. The world does not, and neither does anything else that
scripts keep in `server/data/custom`.

**A script's settings.** This lists what can be set in one script, each with a `key`, its `value`
and the version's own as `default`:

```
curl -H "$A" "$H/friday/admin/scripts/welcome/settings"
```

To change some, add them to the script in `scripts.json`, by their keys. A value keeps its type,
and `null` takes the version's own again. What is not named stays:

```json
"settings": {"config.price": 20, "config.greeting": null}
```

There are two kinds. Most scripts have constants at the top of their Lua. Lerevar offers those
that are one number, one text, `true` or `false`, and that have a comment or lie in a table
that is called a configuration. It leaves out the numbers of menus. Other scripts have a file
`server/data/custom/__config_….json`, made by the script DataManager. There a key is the way to the
value, as `/progression/threshold`, and a list is changed as a whole. For the rest, the settings
are only in the script's code.

Settings stay when a script gets another version. The file becomes that version's own with what
differs in yours, whether a co-admin, you or the game set it. What the new version has no
place for is listed as `dropped`. Lerevar writes the file once, at the first start with a choice.
After that you may change it by hand as before, while the server is down.

**If a script stops the game later,** `problem` names it with its error, until another choice
counts or somebody has seen it:

```
curl -X POST -H "$A" "$H/friday/admin/scripts/dismiss"
```

**A copy of the world** is made at the first start with other scripts, and `worldCopies` says
from when there is one. With a large world that start takes longer. Only you can
[put a copy back](#day-2-operations).

**Where they are:** in `data/.lerevar/scripts/` of the server, each choice in a folder of
`sets/`. Do not change anything there. The game sees the scripts as `/lerevar/scripts`, which
it cannot write. `server/scripts/customScripts.lua` and `server/scripts/custom` stay yours and
are loaded first. A co-admin's script is refused if you have one of its name there. Data files
that come with a script are put into `server/data/custom` once, and stay when the script goes.

**A server with such scripts starts only in the fence.** Where there is none, a server that has
some stays down until the fence works or a co-admin has taken all of them out.

Besides the `409` of a trial there is one for scripts that cannot be together and for a host that
takes none. It answers `412` when somebody else has changed the scripts since, `404` for a version
or a choice that is not there and for a source that you do not allow, `400` for a choice that it
cannot read, and `507` when the disk has no room. The log says who chose which scripts.

### Making a server

A co-admin can make a server on a host whose owner has [opened ports for
that](#let-co-admins-make-servers), in [the app](#in-the-desktop-app) or with a request to the
host's own address, not to that of a server:

```
curl -X POST -H "$A" -H 'Content-Type: application/json' --data @friday.json "$H/admin/servers"
```

with this in `friday.json`:

```json
{
  "name": "friday",
  "displayName": "Friday evenings",
  "password": "...",
  "maxPlayers": 8,
  "copyOf": null,
  "withMods": true
}
```

`copyOf` is the server that the new one is made from, and `null` is the first. `maxPlayers`
and `copyOf` may be left out. The answer is `201` with the server as the list has it, once
players can sync and its game has been started. That can take minutes, and
`GET /admin/servers` shows it as `making` until then. The address for players is the host's
with the name behind it, `https://mw.example.org/friday`.

**What it gets:**

- The TES3MP of the other server, with its scripts, `config.lua` and ban list. So nothing is
  downloaded, and nobody brings a program to the host. **It begins with an empty world:** of
  `server/data` only `banlist.json` is copied. Scripts write in that folder, and a link that
  one puts there could lead to any file of the host. A script that needs a file of its own in
  there does not find it in the new server, and the owner has to put it there. A script that
  writes to a full path writes there for both.
- The [server scripts](#changing-the-server-scripts) that co-admins have chosen for the other
  server.
- With `withMods`, a copy of the other server's mods, its load order and its settings.
  Without, an empty mod list, and co-admins upload the mods. The game's own files are named by
  their path in the load order (`baseGameData`) and never copied.
- The lowest of the `gamePorts` that no server has, and the password and the display name
  from the request. Co-admins can [change these two](#changing-the-settings-of-a-server).
  It is not listed publicly, whatever the other one is, until a co-admin changes that there too.
- The page where players find the TES3MP, if there is one.

Links are copied as what they lead to, so the new server shares no file with the other. One
that leads to something inside `server/data` stays a link or is left out.
While the mods are copied nobody can change those of the other server. Its players notice
nothing, and nor does anybody on the rest.

**What is refused,** before anything is written: a name that is taken, also by a removed
server or another folder in the `rootPath`; a server without a password, unless
`allowServersWithoutPassword` is set; no port left; mods with a link that leads nowhere, whose
path is in the log; a server that keeps its world outside its folder, or whose `banlist.json`
is a link, no file or larger than 4 MiB; and `507` when there is no room for the copy and
2 GiB besides. If it fails later, or the daemon is stopped, nothing is left of it.

The password is in the cfg of the server and in its manifest, as with every server, and
nowhere in the log or an answer. It travels in the request, so use [HTTPS](#https).

### Removing a server

On a host with [several servers](#more-than-one-server), on Linux, co-admins can stop one,
start it again and in the end delete it. These requests go to the host's own address and
not to that of a server. The first server cannot be removed.

```
curl -H "$A" "$H/admin/servers"                            # every server, and how it is
curl -X DELETE -H "$A" "$H/admin/servers/friday"           # stops it
curl -X POST -H "$A" "$H/admin/servers/friday/restore"     # starts it again
curl -X POST -H "$A" "$H/admin/servers/friday/purge"       # deletes it for good
```

**The list** has for each server its `name`, which is empty for the first, its
`displayName`, `gamePort`, `state` and `error`, and whether its game runs
(`gameServerRunning`). The states are `making`, `starting`, `running`, `failed`, `notStarted` and
`removed`. `deletable` and `deletableFrom` say whether and from when on a removed server
may be deleted. `canMake`, `cannotMakeBecause` and `freePorts` say whether there can be
another server.

**Remove** stops the game and turns its players away at once. Nothing is deleted: the
folder, the name and the game port stay the server's. It answers `409` while the server
is starting or its mods are being changed.

**Restore** makes the server ready and starts it, with its world as it was. It also starts
one that failed, once what was wrong with it is repaired, and one that you have added to
the list. If it cannot be started the answer says why, and a removed server stays removed.

**Purge** deletes the server's folder: its world, its characters and its mods. That frees
the name and the port. It has to be removed first, and is then kept for 30 days, counted
from the removal or from when its world was last written, whichever is later. Until then the
answer is `409` with `deletableFrom`. A server that was made less than a day ago may go at
once, and so may one whose folder is gone. The daemon deletes no server by itself.

What it never deletes:

- What a link leads to. If the server's folder is a link, the link goes, what it leads to
  stays, and the answer says so.
- A folder that does not look like a server's, that something is mounted in, or that holds
  files of the config, the certificate, the base game or another server. The answer says
  which, and it is yours to sort out.

A server is moved to `.making/` in the `rootPath` before it is deleted. **Everything in
`.making/` is deleted when the daemon starts,** so keep nothing there.

The 30 days are counted with the machine's clock. A clock that is set wrong while the
daemon runs deletes nothing early. One that is already a month ahead when the daemon
starts does: keep it right, with NTP.

One change is made at a time. Another one meanwhile is refused with `409`. Players, and
changes to the mods of other servers, wait for none of this.

### Linking to where your TES3MP can be downloaded

If the server runs a build that Lerevar cannot fetch for its players, give them
the web page it can be downloaded from. A co-admin sets it:

```
curl -X POST -H "$A" -H 'Content-Type: application/json' \
     --data '{"address": "https://github.com/owner/name/releases"}' "$H/admin/download-page"
curl -X DELETE -H "$A" "$H/admin/download-page"      # removes it
```

A player sees it where they choose a TES3MP for the server, and when theirs turns
out to be another build. They are shown the whole address, are told that Lerevar
has not checked it, and open it in their browser themselves. Lerevar downloads
nothing from it. Players see no link when none is set.

The address has to start with `https://`, may hold no user name or password, and
can be at most 300 characters long. Players are told of a change from their next
sync on: there is nothing to apply or restart. The daemon's log says which co-admin
set which address.

It is kept in `<data dir>/.lerevar/tes3mp-download-page.json`, which the desktop app
of an owner writes too. `--check` prints the link, or says why it is ignored:

```
  download page:  points players to https://github.com/owner/name/releases
```

### The lerevar-cli command

`lerevar-cli admin` is the same routes with the `curl` removed. It is
for scripts and for machines without a desktop. It ships from
this repo (`cargo build --release -p lerevar-cli`), needs no Node or Tauri
toolchain, and runs on the co-admin's own machine — the host does not have to
have it. The `--host` address is the one the desktop app's connection form
takes: a hostname or IP plus `--port` (default 25567), or a full `http(s)://`
URL, which then carries its own port.

The token goes in `--token-file <path>`, or in `LEREVAR_ADMIN_TOKEN`, or —
last resort, because the process list is not private — in `--token`. It is
never printed and never appears in an error message.

On the host, once:

```
sudo -u lerevar lerevar-host admin add ada > ada.token     # hand the file to Ada, privately
```

Then, from anywhere Ada is:

```
export LEREVAR_ADMIN_TOKEN=$(cat ada.token)
export H=https://mw.example.org            # or: --host myhost --port 25567

lerevar-cli admin --host $H status
lerevar-cli admin --host $H upload "Better Bodies.zip"
lerevar-cli admin --host $H enable "Better Bodies"
lerevar-cli admin --host $H apply
lerevar-cli admin --host $H restart
lerevar-cli admin --host $H download-page set https://github.com/owner/name/releases
```

`upload` streams the archive off disk, so a multi-gigabyte package never lands
in memory at either end, and names the package after the archive's file name
unless `--name` says otherwise. Of a `.7z` or `.rar` it first makes a `.zip`,
in a file that is gone afterwards. It can need as much room on Ada's disk as the
unpacked mod, and 4 GiB at most.
`enable`, `disable` and `order <name>…` are
the fetch-edit-post above done for you: each reads the load order the next
apply will start from — the staged one if there is one, the one on disk
otherwise — changes it, and stages the result. `order` moves the names it is
given to the front, in that sequence, and leaves everything else in its
existing relative order behind them. `load-order get [--pending]` and
`load-order set <file.json>` are there for an edit none of those cover.

`settings` shows the display name, the player limit, whether there is a password and whether the
server is listed publicly, and `settings set` [changes them](#changing-the-settings-of-a-server):

```
lerevar-cli admin --host $H settings
lerevar-cli admin --host $H settings set --max-players 12 --password-file new.password
lerevar-cli admin --host $H --server friday settings set --display-name "Friday evenings"
lerevar-cli admin --host $H --server friday settings set --listed true
```

`--password-from-env` takes the new password from `LEREVAR_SERVER_PASSWORD` instead of a file.
Afterwards the command says whether a restart is due, and how to ask for it.

On a host with [several servers](#more-than-one-server), `--server friday` sends any of
these to that server, as the address `https://mw.example.org/friday` does. The servers
themselves are changed [at the host's address](#removing-a-server):

```
lerevar-cli admin --host $H server list
lerevar-cli admin --host $H server add friday --display-name "Friday evenings" \
    --password-file friday.password
lerevar-cli admin --host $H server remove friday
lerevar-cli admin --host $H server restore friday
lerevar-cli admin --host $H server purge friday
```

`add` makes it from the first server and with its mods; `--copy-of <name>` names another one,
`--without-mods` leaves them out, and `--max-players <n>` sets how many can play. The password
is read from the file, or from `LEREVAR_SERVER_PASSWORD`, and is never an argument: every user
of a machine can read those. `remove` and `purge` say what will happen and ask first; `--yes`
skips that.

`scripts` is about the server scripts, small programs that change how the game plays: looted
places fill up again, players own houses. The owner of the host decides where they may come
from, and co-admins choose from that:

```
lerevar-cli admin --host $H scripts available          # what there is, and what it does
lerevar-cli admin --host $H scripts add noteWriting    # with all that it needs
lerevar-cli admin --host $H restart                    # from here on it counts
lerevar-cli admin --host $H scripts                    # what the server has
```

`add` first has the host start a server of its own with the scripts, which takes some seconds
and which players do not notice. If that fails, the command says which script it was, and the
server keeps what it had. Otherwise the game has the scripts from its next start on. `add` takes
the version that `scripts available` shows; `--version <tag or commit>` takes another one, also
of a script that is there already. `remove <name>` takes a script out, with all that does not
work without it, and `remove --all` takes out all of them. A server that has scripts does not
start on a host that has lost its fence. `remove --all` still works there, and lets it start.

Lerevar does not know every script. This has the host look for others at one of the addresses
that the owner allows, and adds one of them:

```
lerevar-cli admin --host $H scripts available --source https://github.com/…
lerevar-cli admin --host $H scripts add arenaBets --source https://github.com/…
```

Where the host cannot find out how a script is loaded, the list says what to add to the second
line: `--line` with the line from the script's description that has `require` in it, or
`--needs` with the names of the other scripts that it needs. `--file` names a file that the host
does not take for a script.

A script can still fail later, with players in the game, and then the game stops and is started
again. `scripts` then begins with the name of the script, its error and what to do:

```
lerevar-cli admin --host $H scripts remove noteWriting # take it out,
lerevar-cli admin --host $H scripts back               # or go back to the choice from before
lerevar-cli admin --host $H restart
lerevar-cli admin --host $H scripts dismiss            # or keep it, and put the message away
```

`scripts back` goes to the last choice that can still be had and with which no script stopped the
game, and `scripts back 6` to the one with that number in the list that `scripts` prints, with the
settings from then. What a script has done to the world stays in each case. The owner can
[put back the world](#day-2-operations) from before the change.

`scripts settings <name>` lists what can be set in a script, and `set` changes it, which is tried
and counts from the next start as well:

```
lerevar-cli admin --host $H scripts settings kanaBank
lerevar-cli admin --host $H scripts settings kanaBank set 'denyBankerDelete=false'
```

A value keeps its kind: true or false, a number, a text. A list or a table is written as JSON.

No change to the mods is live until `apply`, and a running TES3MP server keeps the old
plugin list until `restart` — which prompts first, because it kicks everyone
connected; `--yes` skips the prompt for a script.

Every command takes `--json`, which prints the host's response body verbatim
instead of a summary, for scripting. `scripts` prints as JSON what it read of the
host's answer. A non-2xx prints the host's own `error`
string and exits 1; a request that never reached a server names the address it
tried.


### Roles

Each admin record carries a **role**, and a role is a named set of
capabilities (`status`, `stage`, `apply`, `restart`, `settings`, `servers`,
`scripts`, `manage-admins`) declared in one table in the code. Only `admin` exists today and it
grants all of them, which is why `--role` can be left off. Routes ask for a capability, never for
"is this an admin", so narrower roles are a table entry rather than a rewrite.
A role name in `admins.json` that this build does not know authenticates
nothing — the daemon warns once and treats those records as inert.

### HTTPS

Over a LAN or a VPN, plain HTTP is fine. Over the internet it is not: both the
sync password and a co-admin's bearer token travel in plaintext headers,
readable by anything on the path. Two ways to fix that: a [reverse
proxy](#reverse-proxy) can terminate TLS, which is the easier one if you have no
certificate yet, or the daemon can do it itself with yours. Lerevar neither makes
nor fetches certificates.

Either way, players and co-admins then enter the `https://` URL as the **host
address** in the desktop app's connection form — the same field that otherwise
takes a hostname or IP. When the address is a URL the sync port field is
ignored: the URL carries its own port, explicitly
(`https://mw.example.org:8443`) or by its scheme.

A bare hostname works too: the app and `lerevar-cli` try it on the sync port
first and, only if nothing answers there, once more as `https://<hostname>`
on port 443, then keep whichever address answered. A full URL skips that
guess, and is the only way to reach a proxy on another port or under a path.

Only the *sync* port is ever HTTPS. TES3MP is UDP straight to the game port, so
that port stays open on the host and is reached by hostname; Lerevar derives
that hostname from the URL for you.

Clients verify the certificate against the operating system's trust store, and
there is no way to pin or override that today. **A self-signed certificate will
be rejected** — every sync and every admin call fails at the handshake. Use a
publicly trusted certificate from a CA the platform already knows. (Pinning a
host's own certificate is a possible follow-up; it does not exist yet.)

#### Native TLS

Point the daemon at a PEM certificate chain and its private key:

```
lerevar-host --config /etc/lerevar/config.json \
             --tls-cert /etc/letsencrypt/live/mw.example.org/fullchain.pem \
             --tls-key  /etc/letsencrypt/live/mw.example.org/privkey.pem
```

Both flags or neither — one without the other is a startup error (exit 1).
`LEREVAR_TLS_CERT` and `LEREVAR_TLS_KEY` set the same two paths, which is the
tidier form inside a systemd unit. They are command-line/environment settings
rather than config-file keys because `config.json` is the desktop app's file and
is shared with GUI users; certificate paths belong to this host only.

- `--tls-cert` takes the **full chain** in PEM (`-----BEGIN CERTIFICATE-----`,
  leaf first, then intermediates) — certbot's `fullchain.pem`, not `cert.pem`.
  A client that only gets the leaf cannot build a path to the root.
- `--tls-key` takes a PKCS#8 (`-----BEGIN PRIVATE KEY-----`) or RSA
  (`-----BEGIN RSA PRIVATE KEY-----`) key in PEM. Certbot writes PKCS#8.
- With TLS configured, the sync port serves **HTTPS only**. There is no
  cleartext fallback and no second port; a plain `http://` request to it is
  refused at the handshake.

`--check` loads and validates the pair before anything binds, which is why the
example systemd unit runs it as `ExecStartPre`:

```
$ lerevar-host --config /etc/lerevar/config.json --check \
      --tls-cert /etc/letsencrypt/live/mw.example.org/fullchain.pem \
      --tls-key  /etc/letsencrypt/live/mw.example.org/privkey.pem
lerevar-host --check
  config path:    /etc/lerevar/config.json
  instance:       Mundus Patens (mundus)
  …
  sync port:      25567 (https)
  tls cert:       /etc/letsencrypt/live/mw.example.org/fullchain.pem
  tls key:        /etc/letsencrypt/live/mw.example.org/privkey.pem
  tls identity:   CN=mw.example.org (mw.example.org), not after Nov 12 09:41:03 2026 +00:00
  result:         OK
```

A certificate or key that cannot be read, or a key that does not go with the
certificate, fails the check and, on a real run, exits 1 as any other config
failure does. Startup logs one line naming the address and the certificate:

```
lerevar-host[2451]: [INFO  lerevar_core::lerevar_server] LEREVAR SERVER: serving HTTPS on 0.0.0.0:25567 with certificate /etc/letsencrypt/live/mw.example.org/fullchain.pem
```

**Getting a certificate with certbot.** The daemon does not speak ACME; obtain
the certificate separately. Standalone mode needs port 80 free for the
challenge:

```sh
sudo certbot certonly --standalone -d mw.example.org
sudo setfacl -R -m u:lerevar:rX /etc/letsencrypt/live /etc/letsencrypt/archive
sudo systemctl restart lerevar-host
```

The daemon runs as an unprivileged user, so it needs read access to
`/etc/letsencrypt/live/…` and the `archive/` directory the symlinks point into —
the ACL above is one way; a deploy hook that copies the pair somewhere the
service user owns is another.

**Renewal needs a restart.** There is no hot reload: the daemon reads the
certificate once, at startup. Add the restart to the renewal:

```sh
sudo certbot renew --deploy-hook 'systemctl restart lerevar-host'
```

A restart drops connected clients mid-sync. They try again by themselves for
about a minute, and go on where they stopped.
If the certificate is within 14 days of expiring, both startup and `--check`
say so — which, with no hot reload, means renewal has silently stopped
happening.

#### Reverse proxy

The alternative: leave the daemon on plain HTTP, and put nginx or Caddy in
front of the sync port. The daemon listens on every interface and has no
bind-address option, so when the proxy runs on another machine the plain
sync port is still reachable from that network: keep it firewalled from
anywhere but the proxy. This is the better fit when the host
already sits behind a web server, when TLS should be mounted under a subpath
(`https://example.org/lerevar` works as a host address; a path prefix is
preserved), or when you want certificate renewal to need no service restart.

The proxy has three jobs beyond TLS:

- **Pass `Authorization` and `X-Lerevar-Sync-Password` through unchanged.** Both
  are how the daemon knows who is calling; a proxy that strips or rewrites them
  turns every request into a `401`.
- **Allow large request bodies** on every `PUT …/admin/packages/*`, which uploads a mod
  package. nginx defaults to 1 MB (`client_max_body_size`); Caddy's default is
  unlimited but `request_body max_size` caps it if you set one.
- **Allow long read timeouts.** A player's first sync streams every file in the
  manifest, which can run for many minutes on a large mod list.

nginx:

```nginx
server {
    listen 443 ssl;
    server_name mw.example.org;

    ssl_certificate     /etc/letsencrypt/live/mw.example.org/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/mw.example.org/privkey.pem;

    location / {
        proxy_pass http://127.0.0.1:25567;
        proxy_set_header Host $host;

        client_max_body_size 0;      # mod package uploads are large
        proxy_read_timeout 3600s;    # first sync streams for a long time
        proxy_request_buffering off;
    }
}
```

Caddy:

```caddy
mw.example.org {
    reverse_proxy 127.0.0.1:25567 {
        transport http {
            read_timeout 3600s
        }
    }
}
```

Caddy needs no body-size directive unless you add one; if you do, give
`request_body max_size` room for your largest package.

Caddy writes the request headers to its log, the password among them, whenever the
daemon does not answer, and for every request if you turn on the access log. This, at
the top of the Caddyfile, leaves it out of both:

```caddy
{
    log {
        format filter {
            wrap json
            fields {
                request>headers>X-Lerevar-Sync-Password delete
            }
        }
    }
}
```

For an access log, add a plain `log` to the site. One with settings of its own needs
the same `format`.

How to install Caddy and point a domain name at it is in [its own
guide](https://caddyserver.com/docs/quick-starts/reverse-proxy). It fetches and renews
the certificate by itself.

Only the *sync* traffic goes through the proxy. TES3MP itself is UDP straight to
the game port, so that port stays open on the host and the game connection is
made to the proxy's hostname, not its URL — Lerevar derives that for you when
you enter a URL address.

## The fence round the game server

Server scripts are programs. TES3MP lets them call anything that the user of the daemon may
call, and the game server faces the internet. So the daemon starts every TES3MP server, with
scripts of its own or without, in a fence: `bwrap` from the package `bubblewrap`, and a filter
of system calls. No root is needed for it.

**In the fence a game server**

- reads the system's programs in `/usr` and its own TES3MP folder;
- writes its world in `server/data`, its logs in `profile/`, and 64 MB each in a `/tmp` and a
  `/dev/shm` of its own. With a `bwrap` older than 0.7, which knows no limit, it has neither;
- uses the network by UDP, as the game does. One that is
  [listed publicly](#2-a-tes3mp-server-install) can also look up the names of hosts;
- runs 200 processes and threads at most, and none of them outlives it.

**It cannot** read the tokens of co-admins, the key of the certificate, the config, another
server's files or anybody's home; change its own programs, scripts and settings; make a
program that runs as the daemon's user for whoever starts it (setuid); make a TCP
connection, to the daemon or anywhere else; talk to other programs on the host through a local
socket; or see or signal their processes.

**What the fence does not stop.** A script can still

- change or delete all that is in `server/data`: the world of its own server, and
  `requiredDataFiles.json`, which the daemon writes anew before each start;
- read that server's password and what the server knows of its players, and send it anywhere by
  UDP;
- send UDP to other programs on the host and to other machines in its network, and take the
  game port of another server while that one is down;
- crash the game or hang it, use all of the processor and the memory, and fill the disk;
- send players' games whatever a server can send;
- use a fault in the kernel.

So install scripts from people you trust, all the same.

### See that it works

`--check` tries it, and so does the daemon at its start. Run the check as the user of the
daemon, since root may be allowed more:

```sh
sudo -u lerevar lerevar-host --config /etc/lerevar/config.json --check
```

```
  fence:          works, game servers run away from the rest of the host
```

Where it does not work, game servers run without it. The daemon warns about that at every
start, and the check says the same:

```
  fence:          NONE, game servers would run without (bubblewrap is not installed on this host. …)
```

What is in the way, as a rule:

| Host | What to do |
| --- | --- |
| `bubblewrap` is missing | Install it. |
| Ubuntu 24.04 (`setting up uid map: Permission denied`) | Ubuntu keeps programs from making namespaces unless they have an AppArmor profile, and the one for `bwrap` is not in place there. Install `apparmor-profiles`, then `sudo cp /usr/share/apparmor/extra-profiles/bwrap-userns-restrict /etc/apparmor.d/` and `sudo systemctl reload apparmor`. |
| A system that keeps users from making namespaces | The message names the setting, `kernel.unprivileged_userns_clone` or `user.max_user_namespaces`. |
| A container | Docker's usual settings do not allow namespaces. LXC with nesting does. |
| Another processor than x86-64 | There is no filter for it yet, and so no fence. |

Restart the daemon after a change. What the service itself found, with the limits of its unit,
is in its log: `journalctl -u lerevar-host | grep fence`. Once the fence has worked at its start,
the daemon starts no game server without it.

### Scripts of your own that need more

`gameServerFence` in the [config](#4-the-lerevar-config-file) opens the fence, for all servers
of the host:

```json
"gameServerFence": {"write": ["/srv/shared"], "tcp": true}
```

- `write` names folders that game servers see and write as well, for a script that keeps its
  files outside `server/data`. A folder is refused when it holds what no server may see: the
  whole host, a folder with a server in it, the config. So is one with the TES3MP folder or a
  link that decides what a server sees, since a script could then choose that itself.
- `tcp` allows TCP connections, both ways. A bridge to Discord needs it. A script can then
  also reach the sync port, and whatever else listens on the host.
- `"gameServerFence": false` turns the fence off.

The daemon does not start with a value that it cannot use.

A script that the fence holds back gets the error of a missing file or permission, and most
write that into the log. `Read-only file system` is one that writes elsewhere, and
`Operation not permitted` for a socket is one that wants TCP.

**Links in the TES3MP folder.** Where `home` in `tes3mp-server-default.cfg` and its `data` lead,
the server follows. Any other link to a place outside the TES3MP folder leads nowhere in the
fence, and `--check` lists them. Move the files into the folder, or open theirs with `write`.

**A TES3MP build that writes beside its program,** into `userprofile/`, writes into the server's
`profile/` in the fence. What is in `userprofile/` from before stays there and is not read, a
`tes3mp-server.cfg` in it included. A build that writes elsewhere in its folder says
`Read-only file system` and does not start: open that one folder with `write`.

**A `tes3mp-server.cfg` in `profile/`** (`config/openmw` or `.config/openmw`) is one that TES3MP
or its start script would read before the server's own. A script could leave one there and so
choose the settings of the next start. In the fence it does not count, and is renamed to
`tes3mp-server.cfg.unused`.

## Which server scripts co-admins may choose

Co-admins can give a server scripts, without a shell. They choose from repositories that you
have approved, and nobody can approve one but whoever has a shell on this host. Until you do,
they can choose none.

The host needs [the fence](#the-fence-round-the-game-server) for it, and `git`. The packages
recommend both. If `git` is not there: `sudo apt install git`.

Lerevar knows the scripts that groups most often want, and what each needs. This approves the
repositories that they are in and fetches a copy of each:

```sh
sudo -u lerevar lerevar-host --config /etc/lerevar/config.json scripts approve --suggested
```

It prints each address that is approved then, and why one is not. Run it as the user of the
daemon, `lerevar` here, as the daemon could not read what root writes. A daemon that runs need
not be started again.

| Command | What it does |
| --- | --- |
| `scripts approve <address>…` | Approves other repositories, by the addresses that a browser shows, such as `https://github.com/ada/scripts`. For one that is approved already it fetches what is new. |
| `scripts list` | Shows what is approved, when it was fetched, and what is wrong. |
| `scripts withdraw <address>` | Takes an approval back and deletes the copy. A server keeps the scripts that it has from there. Co-admins can change their settings or take them out, and then not bring them back. |
| `scripts accept-rewritten <address>` | See [below](#when-the-history-of-a-repository-has-changed). |
| `scripts save-copies <folder> <address>…` | For [a host without internet](#a-host-without-internet). |

A repository of your own choice needs nothing but its scripts. The host reads in their code and
descriptions how each is loaded, and asks the co-admin where that does not say it.

**To approve a repository is to trust its author** with what they publish now and later, and
whoever gets into the author's account. Scripts are programs. The fence keeps them from the rest
of the host, and [does not stop everything](#the-fence-round-the-game-server).

**The copies** lie in `data/.lerevar/script-sources/` of the first server, with all versions, so
that a script can still be had when its author deletes it. The list is `script-sources.json`
beside `admins.json`. The host looks for news when a co-admin asks for it, at most once in ten
minutes for one repository, and never by itself. A server goes on with the version it has until
a co-admin chooses another.

A copy may have 50 MB and take two minutes to fetch. For a larger repository say so when you
approve it: `--limit 200`. `git` runs in a fence of its own, which shows it that one copy and no
other file of yours.

`--check` says how many are approved, and what is wrong with one:

```
  scripts:        8 sources approved
```

What a message means, as a rule:

| It says | What to do |
| --- | --- |
| `There is no public repository at …` | The address has a mistake in it, or the repository is private or gone. |
| `cannot find the server of …`, `cannot connect to the server of …` | The host has no way to the internet. Let it connect to `github.com` on port 443, or see [below](#a-host-without-internet). |
| `The proxy … does not let this host through` | Allow `github.com:443` in the proxy. |
| `git is not installed on this host` | Install `git`. |
| `taken only where there is a fence` | [See that it works](#see-that-it-works). |

**If the host needs a proxy,** the command and the daemon each have to be told, since `sudo`
and systemd pass nothing on. The command: `sudo -u lerevar env https_proxy=http://proxy:3128
lerevar-host …`. The daemon: `sudo systemctl edit lerevar-host`, and in there

```ini
[Service]
Environment=https_proxy=http://proxy:3128
```

### A host without internet

Fetch the copies on another Linux machine and bring them over. It needs internet, `git` and the
same `lerevar-host`, which is one file from the tarball of the release and needs no setup there.
On that machine:

```sh
lerevar-host scripts save-copies script-copies --suggested
rsync -r script-copies/ you@your-host:/tmp/script-copies/
```

It makes the folder `script-copies` with one file for each repository, about 1 MB in all. You can
name addresses in place of `--suggested`. Then on the host:

```sh
sudo -u lerevar lerevar-host --config /etc/lerevar/config.json \
    scripts approve --suggested --from /tmp/script-copies
rm -r /tmp/script-copies
```

Say the same after `approve` as after `save-copies`: `--suggested`, or the same addresses. The
files are checked as if they came from the internet. If `lerevar` cannot read the folder, run
`chmod -R a+rX /tmp/script-copies` first.

For newer versions do the same again. A co-admin who asks this host for news is told that it has
no way to the internet, and the copies that are there go on serving. When the host gets one
later, it goes on from them, and nothing has to be done again.

### When the history of a repository has changed

A new version goes on from the one before. If the versions that were there are not in the
history any more, the author has rewritten it, or somebody else has the address now. The host
then keeps its copy as it was, and `scripts list` says `REWRITTEN`. Look at the address in a
browser. If it is still the author's, accept it. The versions from before stay as well:

```sh
sudo -u lerevar lerevar-host --config /etc/lerevar/config.json \
    scripts accept-rewritten https://github.com/ada/scripts
```

If it is not, `scripts withdraw` it.

### The sources over HTTP

What the app and `lerevar-cli` ask, with `$A` and `$H` as [above](#using-a-token). It is about the
whole host and so has no server's name in it:

```
curl -H "$A" "$H/admin/script-sources"                      # what is approved, and the scripts in it
curl -G -H "$A" "$H/admin/script-sources/versions" \
     --data-urlencode "source=https://github.com/ada/scripts" --data-urlencode "path=bank.lua"
curl -G -H "$A" "$H/admin/script-sources/found" \
     --data-urlencode "source=https://github.com/ada/scripts" --data-urlencode "commit=…"
curl -X POST -H "$A" -H 'Content-Type: application/json' \
     --data '{"source": null}' "$H/admin/script-sources/fetch"   # looks for news in all of them
```

`versions` has up to 100, the newest first. `path` is a file or a folder, and empty for the whole
repository. `changes`, with `from` and `to` besides, has what is different between two versions.
`found` has the scripts that the host finds in one version of the whole repository, each with how
it is loaded, or with the question that is open. It reads the code and runs nothing of it. To
answer the question, add `file=`, and `line=` with the line from the script's description that has
`require` in it, or `needs=` with the names of the scripts that it needs, with commas between them.
What is shown is not tried yet: that comes when a server chooses it.
`fetch` answers `202` at once, and the list says `fetching` until it is done. A source or a version
that is not there is a `404`, and a script that the host does not take, for its size or the names
of its files, a `409`.

The host works on two of `versions`, `changes` and `found` at a time. Another one waits, and gets a
`503` with `Retry-After` if neither is done within ten seconds.

## Run it under systemd

[`packaging/systemd/lerevar-host.service`](../packaging/systemd/lerevar-host.service)
is a complete example unit: `ExecStartPre` runs `--check` so a broken config
fails the unit before any port is bound, `Restart=on-failure` covers a crash of
the daemon itself ([the game server's](#when-the-game-server-goes-down) it handles
on its own), and the filesystem-hardening block assumes the instances live under
`/srv/lerevar`. If you harden the unit further, leave user, mount, process, IPC and host name
namespaces allowed: [the fence](#the-fence-round-the-game-server) is made of them. Leave
`RestrictSUIDSGID=` out too: `bubblewrap` 0.12, which Debian 12 and 13 have, does not work with it.

```sh
sudo install -m 0644 packaging/systemd/lerevar-host.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now lerevar-host
journalctl -u lerevar-host -f
```

If you installed [the package](#install-the-package), the unit is already
there (at `/lib/systemd/system/lerevar-host.service`, with `ExecStart` pointing
at `/usr/bin`) and only the last two commands apply. Edit it with
`systemctl edit lerevar-host` rather than in place, so a package upgrade does
not overwrite your changes.

The daemon's own lines and the TES3MP server's output both land in the journal;
server output is tagged with the `tes3mp` log target:

```
lerevar-host[2451]: [INFO  lerevar_host::manifest] Built manifest: 4 package(s), 664 file(s), 70.3 MiB, 6 required plugin(s)
lerevar-host[2451]: [INFO  lerevar_host] Sync hosting active for instance "Mundus Patens" (mundus) on port 25567
lerevar-host[2451]: [INFO  tes3mp] [INFO]: TES3MP dedicated server 0.8.1 (Linux 64-bit)
```

To try it without root, the same unit works as a user unit — drop it in
`~/.config/systemd/user/`, remove `User=`/`Group=`/`ProtectHome=` and point the
paths at a directory you own, then `systemctl --user daemon-reload && systemctl
--user start lerevar-host`.

## Day-2 operations

**Add or update mods.** Copy the package directories in, rescan, restart:

```sh
sudo rsync -a --chown=lerevar:lerevar "New Mod/" /srv/lerevar/mundus/data/"New Mod"/
sudo -u lerevar lerevar-host --config /etc/lerevar/config.json --scan --check
sudo systemctl restart lerevar-host
```

The restart rebuilds the manifest, so connected clients pick the changes up on
their next sync. There is no hot reload — a restart is the way to apply
anything, including config changes.

A co-admin with no shell does the same thing over HTTP instead — upload,
`apply`, then restart when convenient. See
[Changing the mod list over HTTP](#changing-the-mod-list-over-http).

**Remove a mod.** Delete the directory and rescan; `--scan` drops entries whose
directory is gone. Clients prune the files on their next sync.

**Disable something without deleting it.** Set `"enabled": false` on the entry
(or on a single plugin) in `load-order.json` and restart. Disabled packages are
not hashed, not served, and not required of clients.

**Change the game port, password, or player cap.** Edit
`tes3mp-server-default.cfg` and restart. The new values propagate to clients
through the manifest. Co-admins change the last two
[without a shell](#changing-the-settings-of-a-server).

**Put back the world from before a change of scripts.** A script can spoil a world, and the
scripts from before do not bring it back. So the first start after co-admins changed a server's
scripts copies `server/data` to `data/.lerevar/scripts/worlds/<number>/data`. There is one copy
for a day, from before that day's first change, and the last seven stay. A day begins at six in
the morning by the host's clock, so an evening that goes on past midnight is one day. `copy.json`
beside `data` says when the copy was made. Only somebody with a shell can put one back:

```sh
cd /srv/lerevar/mundus
sudo systemctl stop lerevar-host
sudo -u lerevar mv tes3mp/server/data tes3mp/server/data.spoilt
sudo -u lerevar cp -a data/.lerevar/scripts/worlds/3/data tes3mp/server/data
sudo systemctl start lerevar-host
```

Everything that players did since is only in `data.spoilt` then. Go back to the earlier scripts
too, or the same happens again.

Links in `server/data` are not copied. There is no copy of a world larger than 4 GB, or if less
than 2 GB of the disk would stay free. The server starts all the same, and the log and the
co-admins' page say why there is none.

**Change the sync port.** Edit `syncPort` in the config and restart, or pass
`--port` for a one-off (e.g. to test a second instance without touching the
config).

**Check what is being served** without disturbing the running service:

```sh
curl -H "X-Lerevar-Sync-Password: <server password>" http://localhost:25567/
curl http://localhost:25567/health      # no password needed; "ok" if hosting is up
```

## Ports

| Port | Protocol | Who connects | Notes |
| --- | --- | --- | --- |
| `syncPort` (e.g. 25567) | TCP | Lerevar clients, co-admins | HTTP, or HTTPS when `--tls-cert`/`--tls-key` are set (never both on one port). Manifest + mod-file downloads, password-protected when the server password is set; also the `/admin` routes, which take a bearer token instead. |
| `[General] port` (e.g. 25565) | UDP | TES3MP game clients | The game itself. Each [server](#more-than-one-server) has its own, those that co-admins make out of the config's `gamePorts`. |

Friends need to reach the game port from where they are, and the sync port over your own
network, a VPN or [HTTPS](#https); `/health` on the sync port is a cheap external liveness check.

## Gotchas

- **One TES3MP install per instance.** The daemon writes *inside* the install —
  `requiredDataFiles.json` on every launch, which replaces a file or link of that
  name, and the game settings in `server/scripts/config.lua` on every manifest
  build. Two instances sharing one install (or sharing files through
  hardlinks/symlinks) will fight over those files.
- **The daemon never creates or edits the config file.** If it cannot find one
  it exits with the list of paths it tried. `--port` is runtime-only by design.
- **A missing load order is an error, not an empty mod list.** The daemon
  refuses to guess; run `--scan` once.
- **Manifest rebuild is a full checksum pass.** On a large mod list that is real
  work at every restart. Prefer restarting when nobody is playing, or use
  `--no-manifest-rebuild` when you know nothing changed.
- **The GUI and the daemon share the config file.** Running both against the
  same instance at once means two processes trying to bind the same ports and
  hash the same tree — pick one.
