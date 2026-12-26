import { AlertDialog } from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader } from "@/components/ui/card";
import { Separator } from "@/components/ui/separator";
import {
  BackLink,
  CO_ADMIN_CARD_CLASS,
  CO_ADMIN_TEXT_CLASS,
  ConfirmContent,
  Section,
} from "@/features/co-admin/components/co-admin-ui";
import { CopyAddressButton } from "@/features/co-admin/components/copy-address";
import { GameServerSection } from "@/features/co-admin/components/game-server-section";
import { ModsSection } from "@/features/co-admin/components/mods-section";
import { NewServerSection } from "@/features/co-admin/components/new-server-section";
import {
  AskingTheHost,
  SavedHostPage,
} from "@/features/co-admin/components/saved-host-page";
import { RemoveServerButton } from "@/features/co-admin/components/server-row";
import { ScriptProblem } from "@/features/co-admin/components/script-problem";
import { ScriptsSection } from "@/features/co-admin/components/scripts-section";
import { SettingsSection } from "@/features/co-admin/components/settings-section";
import { StagedChangesSection } from "@/features/co-admin/components/staged-changes-section";
import {
  HostProblem,
  TokenSection,
} from "@/features/co-admin/components/token-section";
import { UploadSection } from "@/features/co-admin/components/upload-section";
import { useAbandonUploads } from "@/features/co-admin/context/upload-context";
import { useHostServers } from "@/features/co-admin/hooks/use-host-servers";
import { useManagedServer } from "@/features/co-admin/hooks/use-managed-server";
import { useServerScripts } from "@/features/co-admin/hooks/use-server-scripts";
import { useServerSettings } from "@/features/co-admin/hooks/use-server-settings";
import { useUndo } from "@/features/co-admin/hooks/use-undo";
import {
  coAdminApi,
  type ServerPlace,
} from "@/features/co-admin/lib/co-admin-api";
import { serversHref } from "@/features/co-admin/lib/co-admin-hrefs";
import { DownloadPageForm } from "@/features/instances/components/download-page-form";
import { OpenDownloadPageButton } from "@/features/instances/components/download-page-link";
import type { HostServer, ManagedServer, SavedHost } from "@/types";
import { RefreshCw } from "lucide-react";
import { useCallback, useRef, useState, type ReactNode } from "react";
import { useParams } from "wouter";
import { navigate } from "wouter/use-browser-location";

/** The server that the address of the page names, or the host's first. */
export function CoAdminServerPage() {
  const { server = "" } = useParams<{ server?: string }>();
  return (
    <SavedHostPage>
      {(host) => (
        <ServerPage
          key={server}
          host={host}
          name={server}
          address={server ? `${host.address}/${server}` : host.address}
        />
      )}
    </SavedHostPage>
  );
}

/**
 * `address` stays what it is while the page is open. The list may show meanwhile
 * that it is not the host's own but that of one of its servers.
 */
function ServerPage({
  host,
  name,
  address,
}: {
  host: SavedHost;
  name: string;
  address: string;
}) {
  const servers = useHostServers(host.id);
  const listed = servers.find(address);
  // The first server is at the host's address, whatever the host says of others.
  if (name === "" || listed?.state === "running") {
    return (
      <RunningServer
        host={host}
        name={name}
        address={address}
        servers={servers}
      />
    );
  }
  return (
    <ServerCard
      host={host}
      name={name}
      several
      title={listed?.displayName ?? name}
      address={address}
      refreshing={servers.reading}
      disabled={servers.reading || servers.action !== null}
      onRefresh={() => void servers.refresh()}
    >
      {servers.problem ? (
        <HostProblem host={host} problem={servers.problem} outdated={false} />
      ) : servers.list ? (
        <NotRunning server={listed} />
      ) : (
        <AskingTheHost />
      )}
    </ServerCard>
  );
}

/** For a server that cannot be changed now. Its row in the list has more. */
function NotRunning({ server }: { server: HostServer | undefined }) {
  const words = {
    making: "This server is still being made. That can take minutes.",
    starting: "This server is starting. That can take minutes.",
    failed: "This server could not be started.",
    notStarted: "This server has not been started.",
    removed: "This server is removed. You can restore it.",
    running: "",
  };
  return (
    <p className={`text-left ${CO_ADMIN_TEXT_CLASS}`}>
      {server ? words[server.state] : "This host has no such server."}
    </p>
  );
}

/** A host, and under it one server it runs. */
function RunningServer({
  host,
  name,
  address,
  servers,
}: {
  host: SavedHost;
  name: string;
  address: string;
  servers: ReturnType<typeof useHostServers>;
}) {
  const place = { hostId: host.id, address };
  const managed = useManagedServer(place);
  const { server, problem, action, refreshing } = managed;
  const [refreshes, setRefreshes] = useState(0);
  const { list, several } = servers;
  const listed = servers.find(address);

  const refresh = () => {
    setRefreshes((count) => count + 1);
    void managed.refresh();
    void servers.refresh();
  };

  return (
    <ServerCard
      host={host}
      name={name}
      several={several}
      title={
        server?.status.instanceName ??
        listed?.displayName ??
        host.serverName ??
        "Server"
      }
      address={address}
      refreshing={refreshing}
      disabled={refreshing || action !== null}
      onRefresh={refresh}
    >
      {problem ? (
        <HostProblem host={host} problem={problem} outdated={server !== null} />
      ) : null}
      {server ? (
        <ServerPanel
          place={place}
          server={server}
          managed={managed}
          settingsAsOf={`${refreshes}/${server.status.tes3mpServerStartedAt}`}
          onSettings={refresh}
        />
      ) : problem ? null : (
        <AskingTheHost />
      )}
      {several && listed && !listed.first ? (
        <>
          <Separator className="bg-border/60" />
          <RemoveSection place={place} server={listed} servers={servers} />
        </>
      ) : null}
      {several || !list ? null : (
        <>
          <Separator className="bg-border/60" />
          <NewServerSection
            hostId={host.id}
            list={list}
            action={servers.action}
          />
        </>
      )}
      {/* With several servers it is on the page that lists them. */}
      {several ? null : (
        <>
          <Separator className="bg-border/60" />
          <TokenSection host={host} several={false} />
        </>
      )}
    </ServerCard>
  );
}

function ServerCard({
  host,
  name,
  several,
  title,
  address,
  refreshing,
  disabled,
  onRefresh,
  children,
}: {
  host: SavedHost;
  name: string;
  several: boolean;
  title: string;
  address: string;
  refreshing: boolean;
  disabled: boolean;
  onRefresh: () => void;
  children: ReactNode;
}) {
  const joined = host.joined.find(({ server }) => server === name);

  return (
    <div className="mx-auto flex w-full max-w-3xl flex-col gap-5 px-1 pb-10">
      <div className="flex flex-wrap gap-2">
        {joined ? (
          <BackLink
            href={`/instances/${encodeURIComponent(joined.instanceId)}`}
            label="Server"
          />
        ) : null}
        {several ? (
          <BackLink href={serversHref(host.id)} label="All servers" />
        ) : joined ? null : (
          <BackLink href="/co-admin" label="Co-admin" />
        )}
      </div>
      <Card className={CO_ADMIN_CARD_CLASS} disableHover disableTap>
        <CardHeader className="flex flex-col gap-2 border-b border-border/50 pt-5 pb-4 text-left">
          <h1 className="font-display text-3xl tracking-[0.08em] break-words text-gradient-gold">
            {title}
          </h1>
          <div className="flex w-full flex-wrap items-center gap-3">
            <p className="min-w-0 flex-1 basis-60 font-mono text-sm break-all text-foreground/65">
              Co-admin at {address}
            </p>
            {several ? <CopyAddressButton address={address} /> : null}
            <Button
              variant="outline"
              size="sm"
              disabled={disabled}
              onClick={onRefresh}
            >
              <RefreshCw
                className={refreshing ? "animate-spin" : undefined}
                data-icon="inline-start"
              />
              Refresh
            </Button>
          </div>
        </CardHeader>
        <CardContent className="flex flex-col gap-6 py-5">
          {children}
        </CardContent>
      </Card>
    </div>
  );
}

function RemoveSection({
  place,
  server,
  servers,
}: {
  place: ServerPlace;
  server: HostServer;
  servers: ReturnType<typeof useHostServers>;
}) {
  const abandon = useAbandonUploads();
  const remove = async () => {
    if (!(await servers.act("remove", server))) return;
    abandon(place.hostId, place.address);
    navigate(serversHref(place.hostId), { replace: true });
  };

  return (
    <Section
      title="Remove this server"
      description="The game stops, and nobody can join any more. Nothing is deleted, and any co-admin can restore it."
    >
      <RemoveServerButton
        server={server}
        removing={
          servers.action?.kind === "remove" &&
          servers.action.name === server.name
        }
        disabled={servers.action !== null}
        onRemove={() => void remove()}
      />
    </Section>
  );
}

function ServerPanel({
  place,
  server,
  managed,
  settingsAsOf,
  onSettings,
}: {
  place: ServerPlace;
  server: ManagedServer;
  managed: ReturnType<typeof useManagedServer>;
  /** Changes when the settings are to be read again. */
  settingsAsOf: string;
  /** They were changed. */
  onSettings: () => void;
}) {
  const { action, editing, run, refresh, edit } = managed;
  const { settings, saving, save } = useServerSettings(place, settingsAsOf);
  const scripts = useServerScripts(place, settingsAsOf);
  const busy = action !== null || saving;
  const page = server.status.tes3mpDownloadPage ?? "";

  const changesRef = useRef<HTMLDivElement>(null);

  const restart = () =>
    run(
      "restart",
      () => coAdminApi.restart(place),
      "The game server is back. Players can connect again.",
    );

  // What an apply would delete for good, for the co-admin to agree to.
  const [asked, setAsked] = useState<{ seen: string; gone: string[] } | null>(
    null,
  );
  const apply = (seen: string, agreed: string[]) =>
    run(
      "apply",
      async () => {
        const { made, gone } = await coAdminApi.apply(place, seen, agreed);
        if (!made) setAsked({ seen, gone });
        return made;
      },
      "Applied. Players get the new mods at their next sync.",
    );
  const undo = useUndo(place, managed, busy);

  const onNews = useCallback(() => void refresh(), [refresh]);

  return (
    <>
      <ScriptProblem
        scripts={scripts}
        running={server.status.tes3mpServerRunning === true}
        restarting={action === "restart"}
        disabled={busy}
        onRestart={restart}
      />
      {/* One line in either case: what is above the lists must not grow while
          somebody clicks through them. */}
      <p className={`text-left ${CO_ADMIN_TEXT_CLASS}`}>
        {server.status.pendingChanges ? (
          <>
            Changes to the mods are waiting to be applied.{" "}
            <button
              type="button"
              className="text-accent underline underline-offset-4"
              onClick={() =>
                changesRef.current?.scrollIntoView({ behavior: "smooth" })
              }
            >
              Show them
            </button>
          </>
        ) : (
          "No changes to the mods are waiting to be applied."
        )}
      </p>
      <GameServerSection
        status={server.status}
        restarting={action === "restart"}
        // A restart in the middle of a change would take the scripts from before.
        disabled={busy || scripts.action !== null}
        onRestart={restart}
      />
      <Separator className="bg-border/60" />
      <UploadSection place={place} server={server} onNews={onNews} />
      <Separator className="bg-border/60" />
      <ModsSection
        server={server}
        removing={action === "remove"}
        disabled={busy}
        onEdit={edit}
        onRemove={(name, stagedAt) =>
          run("remove", () => coAdminApi.removePackage(place, name, stagedAt))
        }
      />
      <Separator className="bg-border/60" />
      <div ref={changesRef}>
        <StagedChangesSection
          server={server}
          applying={action === "apply"}
          discarding={action === "discard"}
          // Not before the list shows what the last edit came to.
          disabled={busy || editing}
          undo={undo}
          onApply={(seen) => apply(seen, [])}
          onDiscard={(seen) =>
            run(
              "discard",
              () => coAdminApi.discard(place, seen),
              "The waiting changes are thrown away.",
            )
          }
        />
      </div>
      <AlertDialog
        open={asked !== null}
        onOpenChange={(open) => {
          if (!open) setAsked(null);
        }}
      >
        <ConfirmContent
          title="Apply what cannot be undone?"
          description={`This removes or replaces ${asked?.gone.join(", ") ?? ""}, and Undo could not bring back what the server has now, since this computer has no copy to send. It has copies of the mods that were turned on when you last synced this server here, up to 4 GiB each.`}
          confirm="Apply all the same"
          onConfirm={() => {
            if (asked) apply(asked.seen, asked.gone);
          }}
        />
      </AlertDialog>
      <Separator className="bg-border/60" />
      <ScriptsSection
        place={place}
        scripts={scripts}
        asOf={settingsAsOf}
        restarting={action === "restart"}
        disabled={busy}
        onRestart={restart}
      />
      <Separator className="bg-border/60" />
      <Section
        title="Link to the server's TES3MP"
        description="Optional: the web page where the server's TES3MP can be downloaded. Players see it when they choose a TES3MP for this server. It changes at once, without an apply."
      >
        {page ? (
          <>
            <p className="font-mono text-sm break-all text-foreground/75">
              {page}
            </p>
            <p className="font-serif text-sm text-foreground/60">
              A co-admin has set this. Lerevar has not checked where it leads.
            </p>
            <OpenDownloadPageButton page={page} />
          </>
        ) : null}
        <DownloadPageForm
          stored={page}
          saving={action === "downloadPage"}
          disabled={busy}
          onWrite={(address) =>
            run(
              "downloadPage",
              () => coAdminApi.setDownloadPage(place, address),
              address ? "Download page saved" : "Download page removed",
            )
          }
        />
      </Section>
      {settings ? (
        <>
          <Separator className="bg-border/60" />
          <SettingsSection
            settings={settings}
            saving={saving}
            restarting={action === "restart"}
            disabled={busy}
            onSave={async (change) => {
              const saved = await save(change);
              if (saved) onSettings();
              return saved;
            }}
            onRestart={restart}
          />
        </>
      ) : null}
    </>
  );
}
