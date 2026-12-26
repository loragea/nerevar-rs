# AGENTS.md — Lerevar

Guidance for coding agents (and new contributors) working in this repo.
Lerevar is a desktop companion for TES3MP (Morrowind multiplayer) that keeps
a host and its players synchronized on mods, load order, and game data. See
`README.md` for the full feature overview and the mod-redistribution
disclaimer — never weaken or remove that disclaimer.

## Architecture

Tauri 2 application, three parts:

- `src/` — React + TypeScript frontend (Vite, Tailwind, pnpm). Thin UI layer;
  it mostly invokes Tauri commands and renders state.
- `src-tauri/` — a Cargo workspace with three crates:
  - `crates/lerevar-core` (`lerevar-core`) — the Tauri-free engine: instance
    management (`instance_data/`, `instance_setup/`, `instance_settings/`),
    host/client sync (`sync_host/`, `sync_client/`, `sync_paths.rs`,
    `sync_auth.rs`), co-admin identity for the headless host (`admin/`: the
    `admins.json` token store and the role→capability table behind the
    server's `/admin` routes), the co-admin's side of those routes
    (`admin_client/`: the HTTP client, `server.rs` for what a co-admin sees and
    changes on one server, `settings.rs` for its name, player limit, password and
    public listing, `servers.rs` for the servers of a host, `saved_hosts.rs` for the tokens the app remembers — which never go
    to the web view, a log or an event — `upload.rs`, `repack.rs`, which makes a
    `.zip` of a `.7z` or `.rar` before it is sent, since a host unpacks neither, and `undo/`, which
    remembers what the app has changed on a server and takes it back: `order.rs` in the load
    order, `files.rs` by the old files that it puts aside before an apply), the embedded HTTP server (`lerevar_server/`),
    the servers a host runs beside its first one, each below its name in the
    address (`hosted_servers/`; `list.rs` is the format of `servers.json`,
    `list_file.rs` writes it, `manage.rs`, `making.rs` and `settings.rs` are what co-admins do
    to the servers, `copying.rs` copies one and `deletion.rs` is the only code that
    deletes one),
    how much of a disk uploads and copies may take (`disk_room.rs`; `admin/upload.rs` has
    the limits of co-admins),
    process management (`process_manager/`; `orderly_end.rs` asks a game server to
    end by itself before it is killed, and `fence/` is what a headless Linux host starts it
    in: `view.rs` says what it sees, `filter.rs` which system calls it may make, and
    `Fence::why_not` is the one place that knows whether there is a fence), the loop
    that starts a headless host's dead game server again (`game_server.rs`), the approved
    sources of server scripts (`server_scripts/sources/`: `list.rs` is what the owner has
    approved, `copy.rs` fetches a repository and takes it in, `read.rs` is all that comes out
    of one, and `git.rs` the only code that runs `git`, in a fence of its own), how a
    script without a recipe is loaded (`server_scripts/work_out/`: `mod.rs` decides,
    `lines.rs` and `prose.rs` read descriptions, `lua.rs` reads code;
    `server_scripts/tes3mp.rs` has the names that TES3MP itself uses), the scripts
    that co-admins choose from the sources (`server_scripts/sets/`: a set is written once,
    tried by `trial.rs` in `process_manager/trial.rs`, and counts from the next start of the
    game; `loader.lua` is what TES3MP loads, and `choice.rs` what makes a set of a choice;
    `server_scripts/settings/` finds what can be set in a script without running it, and
    `sets/settings.rs` keeps that with a set), config (`config/`), the client-pulled
    TES3MP runtime (`runtime/`: `RuntimeSource` says where an instance's
    build comes from — a release of any GitHub repository over the releases
    API (`github_getters.rs`; official `tes3mp/tes3mp` by default), a
    directory the user already has, or an archive on disk — `acquire`
    installs it *into* the instance's `tes3mp/`, `inspect` reports what
    landed, `build_hash` reads which commit an install was built from, which is
    what TES3MP admits a player by, `health` runs the installed Linux client
    once to see whether the machine has the shared libraries it needs, `trust`
    holds the client's trusted-repository list — the only
    thing that decides where a build may be downloaded from — and
    `version_lock`/`update` compare the host's build with the player's, by hash
    where both are known and otherwise by the TES3MP *tag* a host may pin,
    while its `runtime_hint`'s repository is honoured only when the player
    already trusts it), and the supervisor
    that wires them together (`supervisor.rs`, `app_state.rs`). No Tauri
    dependency, so it's reusable by non-GUI frontends — which is what
    `lerevar-host` is.
    Its `test-util` feature gates test-only helpers (e.g.
    `reporter::CollectingEventSink`) for use from integration tests in
    `crates/lerevar-core/tests/`.
  - `lerevar` (package root, `src-tauri/`) — the Tauri shell: command
    handlers, app/window wiring, GUI-only glue that must stay off of core
    (`file_actions.rs` for native file dialogs, `mo2_plugin.rs`,
    `app_update.rs` for self-update, `only_start.rs` for a second start of the app,
    `closing.rs` for its end, `session_end.rs` for that of Windows, `co_admin.rs` and
    `co_admin_scripts.rs` for the co-admin page in `src/features/co-admin/`, `TauriEventSink`).
  - `crates/lerevar-host` (`lerevar-host`) — headless daemon: hosts one owned
    instance (manifest rebuild, sync server, TES3MP dedicated server), and the
    servers that `servers.json` lists beside it (`servers.rs`), with no
    GUI, for dedicated Linux servers. Depends on `lerevar-core` plus
    clap/env_logger/tokio and — for native HTTPS on the sync port
    (`--tls-cert`/`--tls-key`) — axum-server/rustls/x509-parser; it must never
    gain a Tauri dependency, and core must never gain a clap one. The
    server-side TLS stack is scoped to this crate on purpose: core exposes the
    router and a `lerevar_server::Transport` trait, so the desktop app links no
    TLS server. Operator-facing docs (instance layout without the GUI, systemd,
    day-2 mod updates): `docs/headless-hosting.md` and
    `packaging/systemd/lerevar-host.service`.
  - `crates/lerevar-cli` (`lerevar-cli`) — the command-line client, a thin
    library plus a `main.rs` so its tests drive the same functions the binary
    does. Two surfaces: `lerevar-cli sync` is headless player-side sync (the
    rig's stand-in for the GUI, and a fallback for a Linux user with no
    desktop), `lerevar-cli admin` drives a headless host's `/admin` routes as
    a co-admin over a bearer token, and `lerevar-cli runtime-check` reports
    whether an installed TES3MP runtime can start on this machine. Like
    `lerevar-host` it is `lerevar-core`
    plus clap/tokio and no Tauri; unlike the desktop app it decides
    nothing — every rule about what a sync or an apply means stays in core or
    on the host.

Command handlers registered in `src-tauri/src/lib.rs` are the frontend/backend
boundary; most just resolve Tauri state and call straight into `lerevar-core`.
Shared types are exported to TypeScript with ts-rs into `src/types/` at the
repo root (see below) — not `src-tauri/bindings/`, which no longer exists.

## Build and check

- `pnpm install` — once, after clone.
- `pnpm tauri dev` — run the full desktop app.
- `pnpm tauri build` — release build.
- `pnpm dev` / `pnpm build` — frontend only.
- `pnpm typecheck` — TypeScript check; `pnpm format` — Prettier; `pnpm test` —
  the `*.test.ts` files beside the frontend's rules, which node runs by itself.
  Such a file imports its subject by a relative path with `.ts`, and types only by `@/`.
- `node scripts/draw-icons.mjs` — draws every file in `src-tauri/icons/` from the
  SVGs in `src/assets/icon/`, after a change to them.
- `cargo check --workspace` / `cargo test --workspace` inside `src-tauri/` for
  backend-only work. **Pass `--workspace`**: `src-tauri/` is both the workspace
  root and the `lerevar` package, so a bare `cargo test` runs only that
  package's handful of tests and a bare `cargo check` never compiles
  `lerevar-host` or `lerevar-cli`.
- `cargo check --workspace --target x86_64-pc-windows-gnu` compiles the
  Windows-only code from Linux (needs the target and mingw). It shows that the
  code builds, not that it works.
- Every crate inherits its version from `[workspace.package]` in
  `src-tauri/Cargo.toml`; bump it there (and in `package.json` and
  `src-tauri/tauri.conf.json`, which are separate). The tree's version is
  always a plain `X.Y.Z`.
- Releasing: push a tag. `vX.Y.Z` publishes a release, `vX.Y.Z-<suffix>`
  (`v0.2.0-rc`, `v0.2.0-rc.2`) a prerelease of the same tree, which the
  in-app updater ignores. Either way `X.Y.Z` must equal the tree's version
  or `.github/workflows/release.yml` stops before building.
- `cargo build --release -p lerevar-host` — just the headless daemon; needs no
  Node/Tauri toolchain, which is the point on a server.
- `cargo build --release -p lerevar-cli` — just the command-line client; same
  toolchain story as the daemon.
- `cargo run -p lerevar-cli -- sync --config <config.json> --instance <id>
  [--install-runtime] [--force] [--launch] [--onboard <Data Files>]` — headless
  client-side sync for one synced instance — optionally installing the
  instance's configured runtime first and launching the TES3MP client after —
  through the same core calls the app's sync/launch commands make. Prints core
  events as JSON lines; the module doc at the top of
  `crates/lerevar-cli/src/sync.rs` has the details. It is what a test rig
  drives instead of the GUI, and a fallback for a Linux user with no desktop.
- `cargo run -p lerevar-cli -- admin --host <address> --token-file <path>
  status` — the co-admin surface for a headless host: `status`, `upload`,
  `remove`, `load-order get|set`, `enable`, `disable`, `order`, `apply`,
  `discard`, `restart`, `download-page set|remove`, `settings [set]`,
  `scripts [available|add|remove|back|settings|dismiss]`,
  `server list|add|remove|restore|purge`.
  `docs/headless-hosting.md` is the operator guide.
- `cargo run -p lerevar-cli -- runtime-check <install-dir>` — runs the Linux
  library check `runtime::acquire` performs after every install
  (`crates/lerevar-core/src/runtime/health.rs`) against a runtime directory on
  its own, printing the missing shared libraries with their Debian/Fedora/Arch
  package names. Exits 1 when the runtime cannot start.

Rust stable toolchain; frontend uses pnpm (not npm/yarn).

## Ground rules

- Keep business logic in `lerevar-core`; the `lerevar` (Tauri) crate stays a
  thin command/wiring layer, and the frontend stays a thin caller of Tauri
  commands.
- Bindings generate into `src/types/` (repo root), not `src-tauri/bindings/`
  — don't hand-edit generated `.ts` files there, and don't recreate
  `src-tauri/bindings/`. The output path is set by `TS_RS_EXPORT_DIR` in
  `src-tauri/.cargo/config.toml`, which resolves relative to that config
  file. Hazard: that config only applies when cargo runs with `src-tauri/`
  as its working directory (e.g. `cargo test` from inside `src-tauri/`); a
  `--manifest-path` invocation from the repo root skips it and would write
  bindings to the wrong place.
- Watch for platform assumptions (executable names, `.exe` suffixes, process
  flags): the app targets Windows, Linux, and macOS.
- **Before a change is done, run what it can reach:** for Rust,
  `cargo test --workspace`, and the Windows check where the code differs by
  platform; for the frontend, `pnpm typecheck` and `pnpm test`. On every push to a branch
  other than `main`, and on pull requests, CI runs the tests on Linux and on
  Windows, clippy, the typecheck and the frontend's tests, and installs and starts the
  app on Windows. When `packaging/`, the fence or that job itself changed, it also follows
  `docs/headless-hosting.md` with the daemon's deb on fresh Debian and Ubuntu
  machines (`.github/scripts/host-package.sh`).
- **A rule the change adds, or a bug it fixes, gets a test** that fails without
  the change; watch it fail once. Plain wiring and wording need none.
- **What a host sends is untrusted input.** A host may be hijacked, so nothing
  in its manifest or summary may start a program on a player's computer or
  name a path outside the instance. A web address from a host is shown in full
  and opens only when the player clicks it.
- **What the game server writes is untrusted input too.** Its scripts are programs. On a
  headless host they run in a fence, and the daemon is outside it: whatever it does with
  `server/data` or `profile/` must not follow a link that a script may have put there. The
  `CI` environment variable makes the tests of the fence fail where they cannot run.
- **Never write into a synced mod file.** It may be a hard link that another joined
  server has too (`sync_client/shared_files.rs`). Put a new file in its place.
  Only the part of an unfinished download is written into, and a file with the name
  of one is never linked (`sync_client/part_file.rs`).
- **Every instance has its own settings folder,** `<instance>/profile`, shared with
  no other instance and no OpenMW installed outside Lerevar
  (`process_manager/profile.rs`). On Windows two things cannot be told to use it:
  OpenMW 0.47, for which the instance's files stand in for the player's own, and
  a TES3MP server.
- **What the player had comes back.** While TES3MP runs, the server's `openmw.cfg`
  and `settings.cfg` are in place in the folder it reads. A record is on disk
  before the first file is replaced, and nothing is put back before the game is
  gone, since it writes its settings as it quits
  (`openmw_ini_importer/global_cfg.rs`).
