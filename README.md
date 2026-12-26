# Lerevar

**Morrowind multiplayer, without the mod-list headaches.**

Lerevar is a desktop companion for [TES3MP](https://tes3mp.com/) that keeps everyone on the same mods, load order, and game data. Server owners can change a mod list and push updates to their group automatically. Players connect once and stay in sync. Lerevar handles the setup that used to require manual file copying, config editing, and hours of troubleshooting.

- **A friend invited you?** [Install Lerevar](#installing), then [join your first server](#your-first-server).
- **They gave you a co-admin token?** [Change the server's mods](#co-admins).
- **You want to host?** [From your own computer](#for-server-owners), or [on a Linux server](docs/headless-hosting.md#from-nothing-to-a-running-server).

---

## Important disclaimer notice — read before hosting or sharing mods

> **Server owners and instance hosts are solely responsible for any mods, assets, or game data distributed through their Lerevar instances.**
>
> Lerevar provides tools to share files between a host and connected players. **It does not grant permission to redistribute third-party content.** Many mods are governed by terms on sites such as [Nexus Mods](https://www.nexusmods.com/) and by individual author licenses that restrict or prohibit redistribution, require permission, or impose other conditions.
>
> **Before you host a server, publish a manifest, or allow players to sync your mod list, you must:**
>
> - Confirm that you have the **permissive rights** to share every mod and asset in that list with every person who connects.
> - Comply with **Nexus Mods terms** if applicable, author permissions, and any other applicable licenses or contracts if applicable.
> - Understand that **violating those terms is your responsibility**, not Lerevar’s. Lerevar is distributed as-is and is offered without any warranty or support and takes no responsibility for any actions taken by users of the application.
>
> Lerevar is built to make cooperative play easier. It is **not** a workaround for mod redistribution rules. When in doubt, contact mod authors or use only content you are explicitly allowed to share.

---

<p align="center">
  <img src="src/assets/screenshot-dark-mode.png" alt="Lerevar dashboard in dark mode" width="700" />
</p>

<p align="center">
  <img src="src/assets/screenshot-light-mode.png" alt="Lerevar dashboard in light mode" width="700" />
</p>

---

## Table of contents

- [Overview](#overview)
- [Why Lerevar exists](#why-lerevar-exists)
- [How it works](#how-it-works)
- [For server owners](#for-server-owners)
- [Headless hosting](#headless-hosting)
- [For players joining a server](#for-players-joining-a-server)
  - [Your first server](#your-first-server)
  - [When something goes wrong](#when-something-goes-wrong)
- [Installing](#installing)
- [First-time setup](#first-time-setup)
- [Dashboard and instances](#dashboard-and-instances)
- [Mod Organizer 2](#mod-organizer-2)
- [Settings](#settings)
- [Technical overview](#technical-overview)
- [Architecture](#architecture)
- [How sync works under the hood](#how-sync-works-under-the-hood)
- [Instance types](#instance-types)
- [Building from source](#building-from-source)
- [License](#license)

---

## Overview

Lerevar wraps the complexity of TES3MP mod management in a single application. You pick a data folder, point it at your Morrowind installation, and work from a dashboard instead of scattered config files and Discord links.

There are two roles, and you can do both on the same machine:

| Role             | What you do in Lerevar                                                                                                             |
| ---------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| **Server owner** | Create an **owned instance**, build a mod list, host a manifest, run the TES3MP server, and share connection details with friends. |
| **Player**       | Create a **synced instance** (saved connection), pull the host’s mod list, and launch the client when you want to play.            |

When the host updates mods, players sync the changes on their next launch or manual sync. No one has to manually rebuild load orders or chase down missing files.

---

## Why Lerevar exists

Playing Morrowind with friends on TES3MP should not require everyone to be a power user. Before Lerevar, keeping a group aligned often meant:

- Sending mod lists and hoping everyone installed the right versions
- Manually updating every player when the host changed one plugin
- Debugging mismatched load orders and corrupt installs over voice chat

Lerevar was built so **non-technical players can join and play**, and **server owners can experiment with mod lists in multiplayer** without becoming full-time IT for their friend group. You focus on the game; Lerevar handles instance setup, OpenMW configuration, manifest hosting, file sync, validation, and launching TES3MP from one place.

---

## How it works

At a high level, every session follows the same idea:

1. **The host defines the mod list** — folders, plugins, and load order stored as a manifest.
2. **Lerevar shares that manifest and the files** — over a local sync server using the port you chose during setup.
3. **Players download only what changed** — Lerevar verifies checksums and load order before launch.
4. **Everyone launches through Lerevar** — client and server use matching data so TES3MP can connect cleanly.

You do not need to understand manifests, HTTP, or OpenMW cfg files to use Lerevar day to day. The app walks you through setup and exposes only what you need on the dashboard.

---

## For server owners

This is hosting from the app, on your own computer. For a server that runs without you, see [Headless hosting](#headless-hosting).

1. **Create an owned instance:** **Owned Instances**, then **New Instance**. Choose the TES3MP release, a name and a server password.
2. **Open data manager** on the instance's page — scan mod folders, set load order, or import from Mod Organizer 2.
3. **Save & host manifest** — this activates sync for that instance and publishes your list to connected players.
4. **Launch server** on the instance's page. If nothing is hosted, as after a restart of Lerevar, this hosts your last manifest too. The server runs as long as Lerevar is open: closing the app stops it, so Lerevar asks before it closes. When Windows restarts or shuts down, Lerevar stops the server by itself first.
5. **Let your players reach it.** The game uses UDP port `25565`. The mods and the server password go through the sync port, TCP `25567`, and Lerevar does not encrypt that when you host from the app. So keep the sync port at home, or put a reverse proxy in front of it:
   - **On your own network,** or on a VPN that you share with your friends, such as WireGuard or Tailscale: open both ports in your firewall, and forward neither on your router. Players type your address in that network, such as `192.168.1.20`.
   - **Over the internet:** a reverse proxy adds the encryption. [Caddy](https://caddyserver.com/docs/quick-starts/reverse-proxy) is an easy one, as it fetches its certificate by itself. You need a domain name that points to you. Forward UDP `25565` to the game and TCP `80` and `443` to the proxy, but not `25567`. Players type the name with `https://` before it, such as `https://mw.example.org`. The [proxy's settings](docs/headless-hosting.md#reverse-proxy) are the same as for a server without a desktop.
6. **Give your players** the address and the server password. If your sync port is another one and there is no proxy, put it behind the address: `192.168.1.20:25570`. Lerevar tells their game the game port.

Under **Suggest this runtime to players** on the instance's page you can name the TES3MP release that you use. Players then get it with one button.

> **Windows Firewall:** Windows asks whether Lerevar and `tes3mp-server` may be reached from the network: about Lerevar when you create your first instance, and about `tes3mp-server` when you launch the server of an instance for the first time. Choose **Allow** for both, which takes an administrator. Otherwise nobody else can join, and neither program notices. Windows asks once for each. To change the answer, open **Windows Security → Firewall & network protection → Allow an app through firewall**.

> **Note:** Generating a manifest from the data manager will take a while depending on the size of your mod list, so be patient. Lerevar syncing works through checking the checksum of files so those checksums have to be generated. Lerevar will do this process in parallel and use all available CPU power but it can still take some time.

Under **Server settings** on the instance's page are the rules of the game, which hold for everybody. Its graphics and shaders are each player's own choice until you set one, such as the normal maps that your mods need, and only what you set is sent to your players.

Each change to the mod list is saved as you make it. But players get it, and changed server settings, only when you press **Save & host manifest** again. The data manager says when the list that they get is not the one you see. They pick up the changes on their next sync or launch.

You can also **launch the client from the same owned instance** to connect to your own server locally — Lerevar keeps client and server configs aligned.

---

## Headless hosting

A dedicated server usually has no desktop. `lerevar-host` is a small daemon that
hosts one owned instance, and more servers beside it if you like, without the
app: it rebuilds the instance's manifest, serves it and the mod files to Lerevar clients, and runs the TES3MP dedicated
server — the same `lerevar-core` code paths the app uses, the same config file
and manifest format.

There is a Debian package with a systemd service. **[From nothing to a running
server](docs/headless-hosting.md#from-nothing-to-a-running-server)** takes you
from a fresh Debian or Ubuntu to one that friends can join, in nine steps. The
rest of that guide covers the details, other distributions, HTTPS and co-admins.

### Co-admins

The owner of such a server can let others change its mods. Each of them gets a
token, and does the rest in the app. It takes no Morrowind on their computer:

1. Open the server under **Synced instances** and follow **Change the server's mods** at the bottom of its page. Someone who has not joined finds **Change its mods from here** under the list of synced instances, and on the first page where Lerevar is new. Press **Add a server** there and type the server's address.
2. Look at the address the token will be sent to, paste the token and press **Save and open**. Lerevar remembers it on this computer.
3. Upload mod archives (`.zip`, `.7z`, `.rar` or `.tar.gz`), turn packages and plugins on and off, move them, or remove them. All of this waits on the host, and players notice nothing yet. The page lists what would change.
4. **Apply for all players**, or throw the changes away. Players get the new mods at their next sync.
   **Undo**, or Ctrl+Z, takes back your last change, and the one before it, for as long as Lerevar stays open. That goes for what is applied too: the way back is listed as a change of its own, for you to apply. A mod that was removed or replaced comes back only if you had it from a sync of that server, and Lerevar asks before it applies something that cannot come back. Once somebody else has applied something, yours can no longer be taken back.
5. **Restart the game server** when the players are ready for it, since it throws everyone out. Until then it runs with the old mod list.

On a Linux host whose owner allows it, co-admins also choose **scripts** for the
server there, such as a bank, houses to buy or loot that comes back. The host tries a
choice apart from the server that people play on, and uses it from the next restart if it
works. Besides the scripts that Lerevar knows, the host finds others in the places that
its owner allows, and asks the co-admin what it cannot find out about one.

Several co-admins can work at the same time. The page also sets the link to where
the server's TES3MP can be downloaded, the server's name, player limit and
password, and whether TES3MP's server browser shows it. If the owner has opened
ports for it, co-admins make more servers on the same host there, each with its
own address, mods and world, and remove them again.
How to make a token, and how to do the same from a terminal, is in
[docs/headless-hosting.md](docs/headless-hosting.md#co-admins).

---

## For players joining a server

You need three things: **your own copy of Morrowind**, installed, with its two expansions (the Game of the Year Edition on Steam and GOG has them), and from your friend the **address** and the **password** of the server. A server never sends the game's own files.

### Your first server

1. **[Install Lerevar](#installing)** and start it. Choose **I'm joining a friend's server**.
2. **Your Morrowind.** Lerevar shows the copy it found: press **Use this**. If it found none, or the wrong one, press **Browse** (after **Choose another**) and pick the file `Morrowind.esm` in the game's `Data Files` folder.
3. **Continue** past the folder where Lerevar keeps things and a short guide.
4. **Paste the address, type the password** and press **Connect**. Lerevar shows the server's name and how much there is to download. **Download & join** gets the TES3MP that the server uses.
5. **Launch client** on the server's page. The first time it downloads the mods, which can take long, and then starts the game and connects by itself.
6. **In the game,** type a name for your character, and then a password **that you make up now**. It is for this character, and not the one your friend gave you. The server waits a minute for it. Both are asked for each time you play, so remember them. Then you make your character.

From then on it is **Launch client** alone: Lerevar looks for changed mods, downloads them and starts the game. **Sync from host** downloads them without playing.

If your copy of Morrowind lacks a file that the server needs, or is an edition it does not accept, Lerevar says so before it downloads anything. See [What Lerevar does not install](docs/installing.md#what-lerevar-does-not-install). On Linux the game may need a library that your system does not have: see [Runtime health check](#runtime-health-check).

### Another server

Open **Synced Instances**, then **New Connection**. Enter the address under **Lerevar host** and the **Sync password**, and press **Test connection**: that also chooses the TES3MP that the server suggests. Give the connection a name, press **Create & sync**, and then **Launch client** on its page.

Files you already have from another server you joined are not downloaded again, and take up room only once when both servers' folders are on the same drive. They are then the same file, so changing one by hand changes it for both.

Your graphics are yours on every server: only what a server's owner has set on purpose holds while you play there.

If the address or the password changes, change it under **Settings** on the server's page. You need not join again.

### The address

It can be a name or an IP address (`mw.example.org`), one with a port (`mw.example.org:25567`), or a full `https://` address. Paste it as your friend gave it. A name without a port is tried on the sync port, `25567` unless you changed it, and then over `https://`.

### When something goes wrong

Lerevar says what is wrong and what you can do. If that does not help, send its message to whoever invited you. If Lerevar itself is at fault, [report it](https://github.com/loragea/lerevar/issues/new): what you did, what you saw, Windows or which Linux, and these files if you can. Look through them for addresses and names that you do not want to be public.

- **Lerevar's log,** `Lerevar.log`, in `~/.local/share/io.github.loragea.lerevar/logs` on Linux and in `%LOCALAPPDATA%\io.github.loragea.lerevar\logs` on Windows. If there is a `Lerevar_….log` beside it, that is the part before it.
- **The game's log,** the newest `tes3mp-client-….log`. Press **Instance folder** on the server's page and look in `profile`, `config`, `openmw`. For official TES3MP 0.8.1 on Windows it is in `Documents\My Games\OpenMW`.

### Trusted runtime sources

Lerevar downloads and runs a TES3MP build, so **which repository that build comes from is your decision, never the server's**. The app trusts the official `tes3mp/tes3mp` repository and the MundusPatensMP fork (`loragea/MundusPatensMP`) out of the box, and **Settings → Trusted runtime sources** is where you add another — a fork whose releases you want to run — by typing its `owner/name` yourself.

A TES3MP server lets in only players whose TES3MP is the same build as its own. So at every sync, and before every launch, the server tells Lerevar which build it runs, and Lerevar compares that with your copy, wherever you got it from. If they differ, Lerevar holds the launch and says so. It also says so right after you join, before it downloads the server's mods, which you can do all the same. When the server also names a version you do not have, Lerevar offers to install it. Otherwise it shows you the download page the server links to, if it has one, or asks you to find out from its owner which build to use. Lerevar does not check that page and downloads nothing from it: you open it in your browser and judge for yourself. Once you have the build, choose it under **TES3MP** on the server's page in Lerevar. Your mods and settings stay as they are. A server that does not say which build it runs is compared by the name of the version alone.

That never decides where a build comes from. If the server also suggests a repository you have not trusted, Lerevar tells you so and downloads nothing from it — it looks for the required version in the repository your instance already uses instead. A server owner running a fork will tell you which repository to add.

When a server suggests a build from a repository you already trust, joining asks you to confirm that one build — its version, the repository it comes from and how much there is to download — instead of showing the runtime picker; **Choose a different runtime** opens the picker if you want it.

### Runtime health check

Every runtime install ends with two checks: that the expected files landed, and — on Linux — that the client actually starts, by running it once with `--version`. A Linux build can have every file in place and still fail to launch because the distribution is missing a shared library it links against, which otherwise shows up much later as a client that exits immediately. When that happens the server's page in Lerevar names the packages to install on Debian and Ubuntu, on Fedora and on Arch, until they are there or you put the notice away. Install them, for example with `sudo apt install <packages>`, and press **Check again**. Names can differ a little between releases of a distribution: if one is not found, search for it. A failed check never undoes the install — the files are fine, the machine is missing something. `lerevar-cli runtime-check <install-dir>` runs the same check on its own.

---

## Installing

Native packages for every supported platform, on the
[releases page](https://github.com/loragea/lerevar/releases):

| Platform                    | Download                                |
| --------------------------- | --------------------------------------- |
| Debian, Ubuntu, Mint        | `Lerevar_<version>_amd64.deb`           |
| Fedora, RHEL, openSUSE      | `Lerevar-<version>-1.x86_64.rpm`        |
| Arch                        | `packaging/arch/lerevar/PKGBUILD`       |
| Any other Linux             | `Lerevar_<version>_amd64.AppImage`      |
| Windows 10/11               | `Lerevar_<version>_x64-setup.exe`       |

Per-platform steps, where your settings and instances live, and how updates
reach you on each of them: **[docs/installing.md](docs/installing.md)**.

Running a dedicated server? The daemon is a package of its own —
**[docs/headless-hosting.md](docs/headless-hosting.md)**. To build either from
source instead, see [Building from source](#building-from-source).

---

## First-time setup

On first launch, Lerevar asks **How will you play?** You can do both later.

**I'm joining a friend's server** is described step by step under [Your first server](#your-first-server).

**I'm hosting** goes through:

1. **Data directory** — where instances, TES3MP files, and synced mod data live (separate from the app itself).
2. **Morrowind installation** — pick your `Morrowind.esm` and press **Generate Lerevar OpenMW scaffold**.
3. **Sync port** — default `25567`; used by Lerevar’s local sync server (not the TES3MP game port).
4. **In-app guide** — hosting and joining; scroll to the end of both tabs to go on.

The sync server runs on that port once you have an instance of your own to host. If you only join servers, Lerevar opens no port.

---

## Dashboard and instances

The dashboard is the home screen after setup:

- **Owned instances** — full control: data manager, manifest hosting, server launch, client launch, connection settings, and delete options.
- **Synced instances** — saved connections to remote hosts: sync, validate, and launch client.
- **Settings** — Lerevar-wide options such as sync port.
- **MO2 plugin** — workflow for exporting a Mod Organizer 2 mod list into Lerevar.
- **Co-admin** — the servers you can change with a [co-admin](#co-admins) token. Shown once you have saved one.

Each instance keeps its own TES3MP copy, data directory, OpenMW launch configuration, and settings, so different servers never overwrite each other and an OpenMW or TES3MP you installed yourself is left alone (with [one exception on Windows](docs/installing.md#what-lerevar-does-not-install)). When you create an instance you choose where that TES3MP build comes from — a GitHub release Lerevar downloads for you (the official TES3MP repository, or a custom one such as a fork that publishes its own builds), a folder you already have unpacked, or a release archive on disk. Lerevar copies or extracts it into the instance either way; nothing is run from the original location.

---

## Mod Organizer 2

If you use MO2, Lerevar includes an export plugin workflow (see the **MO2 Plugin** card on the dashboard). Export your mod list with directory paths, import the CSV in the instance data manager, and build your hosted manifest from there instead of hand-picking folders.

---

## Settings

From **Settings** you can change Lerevar’s sync port and related configuration. If you host, changing the sync port restarts the sync server on the new one. **Trusted runtime sources** lists the GitHub repositories Lerevar may download a TES3MP build from — the built-in ones (official TES3MP and the MundusPatensMP fork), which cannot be removed, plus any you add by typing its `owner/name`.

---

## Technical overview

The sections below are for contributors, server operators who want deeper context, or anyone curious about how Lerevar is built.

**Stack**

| Layer         | Technology                                         |
| ------------- | -------------------------------------------------- |
| Desktop shell | [Tauri 2](https://v2.tauri.app/)                   |
| UI            | React 19, TypeScript, Vite, Tailwind CSS           |
| Backend       | Rust                                               |
| Multiplayer   | TES3MP (bundled per instance)                      |
| Engine config | OpenMW / OpenMW cfg generation and launch overlays |

**Repository:** [github.com/loragea/lerevar](https://github.com/loragea/lerevar)

---

## Architecture

Lerevar splits responsibilities between a React frontend and a Rust backend invoked through Tauri commands.

**Frontend (`src/`)**

- Dashboard, onboarding, instance detail pages, data manager, settings, MO2 plugin UI
- Config state driven by `on_config_change` events from the backend
- Process status and sync progress via Tauri event listeners

**Backend (`src-tauri/`)**

| Module                | Role                                                                    |
| --------------------- | ----------------------------------------------------------------------- |
| `lerevar_server`      | Local HTTP sync server (manifest + file routes)                         |
| `sync_host`           | Active hosting instance and manifest publication                        |
| `sync_client`         | Remote fetch, incremental download, validation, cancel                  |
| `instance_data`       | Manifest build/load, load order, MO2 CSV import, OpenMW resolution      |
| `instance_setup`      | TES3MP server/client default cfg, instance layout                       |
| `process_manager`     | Launch/stop TES3MP client and server, stdout/stderr streaming           |
| `openmw_ini_importer` | OpenMW scaffold and per-instance launch cfg                             |
| `port_conflict`       | Detect processes blocking sync or game ports                            |
| `config`              | Persistent `config.json` (instances, paths, sync port, onboarding flag) |

User data lives under a configurable **root path** (chosen in onboarding). Each instance has a root folder, a `tes3mp` subdirectory, and a dedicated **data directory** for mod packages and manifests.

---

## How sync works under the hood

1. **Manifest** — JSON describing packages (mod folders), file paths, SHA-256 hashes, plugin load order, TES3MP server port, and optional password metadata.
2. **Hosting** — When the host uses **Save & host manifest**, Lerevar writes the manifest and registers the instance as the active sync host. The local sync server serves manifest and file endpoints to authenticated clients.
3. **Client sync** — Synced instances call the remote host’s Lerevar sync port (with optional `X-Lerevar-Sync-Password`). The client downloads only changed or missing files. It hashes a file once, and again only when its size or the time it was last written to has changed. A download that broke goes on where it stopped, by itself for about a minute and otherwise at the next sync.
4. **Validation** — Before launch, Lerevar verifies on-disk files against the manifest and resolves OpenMW load order from the synced data.
5. **Launch** — OpenMW launch cfg is written to an instance overlay, and the OpenMW settings that the host has set are put over the player's own until the game ends; TES3MP client cfg is updated with host, game port, and password. For owned instances connecting locally, client cfg targets `127.0.0.1` with settings read from the instance server cfg.

Sync is incremental: hosts republish after changes; clients pull deltas rather than full redownloads when possible.

**Ports (typical)**

| Port                                          | Purpose                              |
| --------------------------------------------- | ------------------------------------ |
| Lerevar sync port (default `25567`)           | HTTP sync server on the host machine |
| TES3MP game port (per instance, e.g. `25565`) | Actual multiplayer game connection   |

These are different ports serving different roles.

---

## Instance types

**Owned instance**

- Created locally with full server configuration
- Host manifest, run TES3MP server, manage mods via data manager
- Can launch client against the same instance (local server owner workflow)
- Stored in config as `ownedInstances`

**Synced instance**

- Created by connecting to a remote Lerevar host
- Stores remote host, sync port, sync password, and local copy of synced files
- Sync and launch client; no server hosting from this instance type
- Stored in config as `syncedInstances`

Both types use isolated directories under the user’s Lerevar data root so configs and mod files never collide.

---

## Building from source

**Prerequisites**

- [Node.js](https://nodejs.org/) (LTS recommended)
- [pnpm](https://pnpm.io/)
- [Rust](https://rustup.rs/) (stable toolchain)
- Platform dependencies for [Tauri 2](https://v2.tauri.app/start/prerequisites/)

**Development**

```bash
git clone https://github.com/loragea/lerevar.git
cd lerevar
pnpm install
pnpm tauri dev
```

**Production build**

```bash
pnpm tauri build
```

Installers and binaries are produced under `src-tauri/target/release/bundle/` (exact artifacts depend on OS and Tauri bundle targets).

**Useful scripts**

| Command            | Description                     |
| ------------------ | ------------------------------- |
| `pnpm dev`         | Vite frontend only              |
| `pnpm build`       | Typecheck and build frontend    |
| `pnpm tauri dev`   | Full desktop app in development |
| `pnpm tauri build` | Release build                   |
| `pnpm typecheck`   | TypeScript check                |
| `pnpm test`        | Tests of the frontend's rules   |

---

## License

Lerevar is a modified version of [Nerevar](https://github.com/kyaustad/nerevar-rs), which was created by Kyle Austad. It has been developed separately since July 2026, from version 0.1.10 of Nerevar. The two are different programs now: they do not sync with each other, and Lerevar's faults are not Kyle Austad's to answer for.

Both are licensed under the **GNU General Public License v3.0**. See [LICENSE](LICENSE) for the full text.

TES3MP, OpenMW, and Morrowind are separate projects with their own licenses and terms. Lerevar integrates with them but is not affiliated with or endorsed by their respective authors or rights holders.

---

_Lerevar is named for the figure at the center of Morrowind’s prophecy — the one who unites the Chimer and whose reincarnation brings the Ashlander tribes together against Dagoth Ur. This project tries to do something smaller but in the same spirit: bring a scattered group onto the same path so you can walk it together._
