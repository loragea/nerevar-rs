import { AlertDialog } from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import {
  CO_ADMIN_TEXT_CLASS,
  ConfirmContent,
  Section,
} from "@/features/co-admin/components/co-admin-ui";
import {
  DirectoryList,
  PackagePluginList,
  PluginOrderList,
} from "@/features/instances/components/load-order-lists";
import {
  moveEntryByOffset,
  movePackageEdit,
  movePluginEdit,
  reorderLoadOrderEntries,
  setEntryPriority,
  sortLoadOrderEntries,
} from "@/features/instances/lib/load-order-utils";
import type { LoadOrderEdit, LoadOrderEntry, ManagedServer } from "@/types";
import { useState } from "react";

type Edit = (
  change: LoadOrderEdit,
  preview: (server: ManagedServer) => ManagedServer,
) => void;

/** `server` with `entries` as its packages, each with the state it had. */
function withEntries(server: ManagedServer, entries: LoadOrderEntry[]) {
  return {
    ...server,
    packages: sortLoadOrderEntries(entries).flatMap((entry) => {
      const known = server.packages.find(
        (item) => item.entry.relativeDir === entry.relativeDir,
      );
      return known ? [{ ...known, entry }] : [];
    }),
  };
}

function changeEntry(
  server: ManagedServer,
  relativeDir: string,
  change: (entry: LoadOrderEntry) => LoadOrderEntry,
) {
  return withEntries(
    server,
    server.packages.map(({ entry }) =>
      entry.relativeDir === relativeDir ? change(entry) : entry,
    ),
  );
}

/** The packages and plugins of a server as they are after an apply. */
export function ModsSection({
  server,
  removing,
  disabled,
  onEdit,
  onRemove,
}: {
  server: ManagedServer;
  removing: boolean;
  disabled: boolean;
  onEdit: Edit;
  /** `stagedAt` names an upload that is to be taken back. */
  onRemove: (name: string, stagedAt: string | null) => void;
}) {
  const [asked, setAsked] = useState<string | null>(null);
  const [removed, setRemoved] = useState<string | null>(null);

  const entries = server.packages.map(({ entry }) => entry);
  const packageOf = (entry: LoadOrderEntry) =>
    server.packages.find(
      (item) => item.entry.relativeDir === entry.relativeDir,
    );

  /** Moves the package so that it has the place it has in `next`. */
  const move = (entry: LoadOrderEntry | undefined, next: LoadOrderEntry[]) => {
    const edit = movePackageEdit(entries, next, entry);
    if (edit) onEdit(edit, (current) => withEntries(current, next));
  };

  const remove = (entry: LoadOrderEntry) => {
    // An upload that is taken back can be uploaded again.
    const stagedAt = packageOf(entry)?.stagedAt;
    if (stagedAt) {
      setRemoved(entry.relativeDir);
      onRemove(entry.relativeDir, stagedAt);
    } else {
      setAsked(entry.relativeDir);
    }
  };

  return (
    <Section
      title="Mods"
      description="As the server will be after an apply. A package further down wins over those above it where both bring the same file."
    >
      <Tabs defaultValue="packages">
        <TabsList variant="line" className="w-full justify-start">
          <TabsTrigger value="packages">
            Packages ({entries.length})
          </TabsTrigger>
          <TabsTrigger value="plugins">
            Plugins ({server.pluginOrder.length})
          </TabsTrigger>
        </TabsList>

        <TabsContent value="packages" className="mt-4">
          {entries.length === 0 ? (
            <p className={CO_ADMIN_TEXT_CLASS}>
              This server has no mods yet. Upload the first one above.
            </p>
          ) : (
            <DirectoryList
              sortedEntries={entries}
              disabled={disabled}
              deletingEntryId={
                removing
                  ? (entries.find((entry) => entry.relativeDir === removed)
                      ?.id ?? null)
                  : null
              }
              renderState={(entry) => {
                const state = packageOf(entry)?.state;
                return state === "new" || state === "replaced" ? (
                  <Badge className="shrink-0 text-xs">
                    {state === "new" ? "New" : "Replaced"}
                  </Badge>
                ) : null;
              }}
              onToggle={(id) => {
                const entry = entries.find((item) => item.id === id);
                if (!entry) return;
                onEdit(
                  {
                    kind: "setPackageEnabled",
                    package: entry.relativeDir,
                    enabled: !entry.enabled,
                  },
                  (current) =>
                    changeEntry(current, entry.relativeDir, (item) => ({
                      ...item,
                      enabled: !entry.enabled,
                    })),
                );
              }}
              onMoveUp={(index) =>
                move(entries[index], moveEntryByOffset(entries, index, -1))
              }
              onMoveDown={(index) =>
                move(entries[index], moveEntryByOffset(entries, index, 1))
              }
              onReorder={(from, to) =>
                move(entries[from], reorderLoadOrderEntries(entries, from, to))
              }
              onPriorityChange={(id, priority) =>
                move(
                  entries.find((entry) => entry.id === id),
                  setEntryPriority(entries, id, priority),
                )
              }
              onRequestDelete={remove}
            />
          )}
        </TabsContent>

        <TabsContent value="plugins" className="mt-4 flex flex-col gap-5">
          <PluginOrder server={server} disabled={disabled} onEdit={onEdit} />
          <div className="flex flex-col gap-3">
            <h3 className="font-display text-sm tracking-[0.15em] text-accent uppercase">
              Turn plugins on and off
            </h3>
            <div className="flex max-h-[min(50vh,560px)] flex-col gap-3 overflow-y-auto pr-1">
              <PackagePluginList
                entries={entries}
                offLabel="Package is off"
                emptyText="No package on this server has plugins."
                disabled={disabled}
                onTogglePlugin={(entry, file) => {
                  const enabled = !entry.plugins.find(
                    (plugin) => plugin.file === file,
                  )?.enabled;
                  onEdit(
                    {
                      kind: "setPluginEnabled",
                      package: entry.relativeDir,
                      plugin: file,
                      enabled,
                    },
                    (current) =>
                      changeEntry(current, entry.relativeDir, (item) => ({
                        ...item,
                        plugins: item.plugins.map((plugin) =>
                          plugin.file === file
                            ? { ...plugin, enabled }
                            : plugin,
                        ),
                      })),
                  );
                }}
              />
            </div>
          </div>
        </TabsContent>
      </Tabs>

      <AlertDialog
        open={asked !== null}
        onOpenChange={(open) => {
          if (!open) setAsked(null);
        }}
      >
        <ConfirmContent
          title={`Remove ${asked ?? ""}?`}
          description="At the next apply it is deleted from the server, and from the players' copies at their next sync. Undo takes this back."
          confirm="Remove"
          onConfirm={() => {
            if (asked) {
              setRemoved(asked);
              onRemove(asked, null);
            }
          }}
        />
      </AlertDialog>
    </Section>
  );
}

function PluginOrder({
  server,
  disabled,
  onEdit,
}: {
  server: ManagedServer;
  disabled: boolean;
  onEdit: Edit;
}) {
  return (
    <div className="flex flex-col gap-3">
      <h3 className="font-display text-sm tracking-[0.15em] text-accent uppercase">
        Order in which the game loads them
      </h3>
      <p className={CO_ADMIN_TEXT_CLASS}>
        {server.pluginsSortedByHost
          ? "The host sorts the plugins, so that each comes after those it needs. Move one, and the order is yours to keep from then on."
          : "Somebody has set this order by hand. A new plugin comes last."}
      </p>
      {server.pluginsSortedByHost ? null : (
        <Button
          variant="outline"
          className="h-9 w-fit"
          disabled={disabled}
          onClick={() =>
            onEdit({ kind: "sortPluginsOnHost" }, (current) => ({
              ...current,
              pluginsSortedByHost: true,
            }))
          }
        >
          Let the host sort them
        </Button>
      )}
      <PluginOrderList
        order={server.pluginOrder}
        disabled={disabled}
        onReorder={(next, moved) =>
          onEdit(movePluginEdit(next, moved), (current) => ({
            ...current,
            pluginOrder: next,
            pluginsSortedByHost: false,
          }))
        }
      />
    </div>
  );
}
