import type {
  AdminFoundScripts,
  AdminNewServer,
  AdminProblem,
  AdminScriptChanges,
  AdminScriptsBack,
  AdminScriptsChange,
  AdminScriptSettings,
  AdminScriptSources,
  AdminScriptVersion,
  AdminServerScripts,
  ApplyAnswer,
  ChosenArchive,
  EditedServer,
  FoundAddress,
  HostServer,
  HostServers,
  LoadOrderEdit,
  ManagedServer,
  SavedHost,
  AdminServerSettings,
  AdminServerSettingsChange,
  StagedPackage,
  UndoAnswer,
} from "@/types";
import { invoke } from "@tauri-apps/api/core";

/**
 * A change that was made: the server after it, or why that could not be read.
 * The Rust side of it is a `Result`.
 */
export type Made = { Ok: ManagedServer } | { Err: AdminProblem };

/**
 * One server of a saved host. The host is named by the id it is saved under, and
 * the server by the address that is on the page: what is done there goes to that
 * address or is refused, also if the host is saved with another one by now.
 */
export type ServerPlace = { hostId: string; address: string };

/** What a co-admin said about a script that the host could not work out. */
export type ScriptAnswers = {
  /** The line with `require` from its description. */
  line?: string;
  /** The names of the scripts that it needs. */
  needs?: string[];
};

/** For what is kept for each server. */
export const keyOf = ({ hostId, address }: ServerPlace) =>
  `${hostId} ${address}`;

/**
 * What the co-admin page asks the backend for. The backend adds the token, which
 * never comes back here.
 */
export const coAdminApi = {
  hosts: () => invoke<SavedHost[]>("list_co_admin_hosts"),
  findHost: (host: string, port: number) =>
    invoke<FoundAddress>("find_co_admin_host", { host, port }),
  addHost: ({ address, lookedFor }: FoundAddress, token: string) =>
    invoke<string>("add_co_admin_host", { address, lookedFor, token }),
  forgetHost: (hostId: string) =>
    invoke<void>("forget_co_admin_host", { hostId }),
  servers: (hostId: string) =>
    invoke<HostServers>("list_co_admin_servers", { hostId }),
  /**
   * `place` is the host's own address. Answered when the server is up, which can
   * take minutes.
   */
  makeServer: (place: ServerPlace, server: AdminNewServer) =>
    invoke<HostServer>("make_co_admin_server", { ...place, new: server }),
  removeServer: (place: ServerPlace) =>
    invoke<HostServer>("remove_co_admin_server", place),
  restoreServer: (place: ServerPlace) =>
    invoke<HostServer>("restore_co_admin_server", place),
  /** Returns what is left of the server, if anything. */
  purgeServer: (place: ServerPlace) =>
    invoke<string | null>("purge_co_admin_server", place),
  server: (place: ServerPlace) =>
    invoke<ManagedServer>("get_co_admin_server", place),
  edit: (place: ServerPlace, seen: string, edit: LoadOrderEdit) =>
    invoke<EditedServer>("edit_co_admin_load_order", { ...place, seen, edit }),
  /** Takes back the upload that was `stagedAt`, or removes what is installed. */
  removePackage: (place: ServerPlace, name: string, stagedAt: string | null) =>
    invoke<Made>("remove_co_admin_package", {
      ...place,
      package: name,
      stagedAt,
    }),
  /**
   * Applies nothing yet if that deletes mods which this computer cannot bring back, unless
   * the co-admin has agreed to it.
   */
  apply: (place: ServerPlace, seen: string, agreed: string[]) =>
    invoke<ApplyAnswer>("apply_co_admin_changes", {
      ...place,
      seen,
      agreed,
    }),
  discard: (place: ServerPlace, seen: string) =>
    invoke<Made>("discard_co_admin_changes", { ...place, seen }),
  /** Old files that have to be sent for it are an upload with `uploadId`. */
  undo: (place: ServerPlace, step: string, uploadId: string) =>
    invoke<UndoAnswer>("undo_co_admin_change", { ...place, step, uploadId }),
  restart: (place: ServerPlace) =>
    invoke<Made>("restart_co_admin_game_server", place),
  setDownloadPage: (place: ServerPlace, page: string) =>
    invoke<Made>("set_co_admin_download_page", { ...place, page }),
  /** `null` from a host that is older than these settings. */
  settings: (place: ServerPlace) =>
    invoke<AdminServerSettings | null>("get_co_admin_settings", place),
  changeSettings: (place: ServerPlace, change: AdminServerSettingsChange) =>
    invoke<AdminServerSettings>("change_co_admin_settings", {
      ...place,
      change,
    }),
  /** `null` from a host that is older than scripts. */
  scripts: (place: ServerPlace) =>
    invoke<AdminServerScripts | null>("get_co_admin_scripts", place),
  /** Answered when the host has tried them, which takes seconds. */
  changeScripts: (place: ServerPlace, change: AdminScriptsChange) =>
    invoke<AdminServerScripts>("change_co_admin_scripts", { ...place, change }),
  takeBackScripts: (place: ServerPlace, back: AdminScriptsBack) =>
    invoke<AdminServerScripts>("take_back_co_admin_scripts", {
      ...place,
      back,
    }),
  dismissScriptProblem: (place: ServerPlace) =>
    invoke<AdminServerScripts>("dismiss_co_admin_script_problem", place),
  scriptSettings: (place: ServerPlace, script: string) =>
    invoke<AdminScriptSettings>("get_co_admin_script_settings", {
      ...place,
      script,
    }),
  /** Of the whole host. `null` from one that is older than scripts. */
  scriptSources: (place: ServerPlace) =>
    invoke<AdminScriptSources | null>("get_co_admin_script_sources", place),
  scriptVersions: (place: ServerPlace, source: string, path: string) =>
    invoke<AdminScriptVersion[]>("list_co_admin_script_versions", {
      ...place,
      source,
      path,
    }),
  scriptChanges: (
    place: ServerPlace,
    script: { source: string; path: string; from: string; to: string },
  ) =>
    invoke<AdminScriptChanges>("get_co_admin_script_changes", {
      ...place,
      ...script,
    }),
  /**
   * What the host finds in a source at a version of all of it. With a `file` it is the
   * script that this file is by the co-admin's answers, and what it needs from there.
   */
  findScripts: (
    place: ServerPlace,
    asked: { source: string; commit: string; file?: string } & ScriptAnswers,
  ) =>
    invoke<AdminFoundScripts>("find_co_admin_scripts", { ...place, ...asked }),
  fetchScriptSources: (place: ServerPlace) =>
    invoke<AdminScriptSources>("fetch_co_admin_script_sources", place),
  pickArchives: () => invoke<ChosenArchive[]>("pick_co_admin_archives"),
  upload: (
    place: ServerPlace,
    uploadId: string,
    path: string,
    packageName: string,
  ) =>
    invoke<StagedPackage>("upload_co_admin_archive", {
      ...place,
      uploadId,
      path,
      packageName,
    }),
  cancelUpload: (uploadId: string) =>
    invoke<void>("cancel_co_admin_upload", { uploadId }),
};

/** What went wrong, from whatever a command failed with. */
export function problemOf(error: unknown): AdminProblem {
  if (typeof error === "object" && error !== null && "kind" in error) {
    return error as AdminProblem;
  }
  return { kind: "local", message: String(error) };
}
