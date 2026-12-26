import {
  coAdminApi,
  keyOf,
  problemOf,
  type Made,
  type ServerPlace,
} from "@/features/co-admin/lib/co-admin-api";
import { undoneInWords } from "@/features/co-admin/lib/undo";
import type { AdminProblem, LoadOrderEdit, ManagedServer } from "@/types";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { toast } from "sonner";

const READABLE_FOR_MS = 12_000;
const REFRESH_ON_FOCUS_AFTER_MS = 5_000;

export type ServerAction =
  | "remove"
  | "apply"
  | "discard"
  | "undo"
  | "restart"
  | "downloadPage";

/**
 * What is being done to each server, from the click on. It outlives the page,
 * since an apply goes on while the co-admin looks at something else.
 */
const underWay = new Map<
  string,
  { name: ServerAction; over: Promise<unknown> }
>();

/**
 * A server of a saved host, and what can be done to it. The host is asked
 * when the page opens, when the window is looked at again and after each
 * change. It is not polled, since it writes every request into its log.
 */
export function useManagedServer({ hostId, address }: ServerPlace) {
  const place = useMemo(() => ({ hostId, address }), [hostId, address]);
  const key = keyOf(place);
  const [server, setServer] = useState<ManagedServer | null>(null);
  const [problem, setProblem] = useState<AdminProblem | null>(null);
  const [action, setAction] = useState<ServerAction | null>(
    () => underWay.get(key)?.name ?? null,
  );
  const [refreshing, setRefreshing] = useState(false);
  const [editing, setEditing] = useState(0);

  // The last state that was on the screen or that this page's own edits led
  // to. The next edit is based on it.
  const known = useRef<ManagedServer | null>(null);
  // Requests go out one after the other, so that each knows the last answer.
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const waiting = useRef(0);
  const readAt = useRef(0);
  const failedEdits = useRef(0);

  const inTurn = useCallback(<T>(task: () => Promise<T>): Promise<T> => {
    waiting.current += 1;
    const turn = queue.current.then(task).finally(() => {
      waiting.current -= 1;
    });
    queue.current = turn.catch(() => undefined);
    return turn;
  }, []);

  /** Puts `known` on the screen, in the place of what an edit promised. */
  const show = useCallback(() => {
    // An older answer would take back what is still on its way.
    const last = waiting.current <= 1;
    setServer((current) => (last || !current ? known.current : current));
  }, []);

  const learn = useCallback(
    (next: ManagedServer) => {
      known.current = next;
      readAt.current = Date.now();
      setProblem(null);
      show();
    },
    [show],
  );

  const unread = useCallback(
    (error: unknown) => {
      setProblem(problemOf(error));
      show();
    },
    [show],
  );

  const read = useCallback(async () => {
    try {
      const next = await coAdminApi.server(place);
      // With an edit behind it this would never be on the screen, and what
      // somebody else has changed would go by unsaid.
      if (waiting.current <= 1 || !known.current) learn(next);
    } catch (error) {
      unread(error);
    }
  }, [place, learn, unread]);

  /** Tells what went wrong, and shows how the server is now. */
  const failed = useCallback(
    async (error: unknown) => {
      const { kind, message } = problemOf(error);
      if (kind !== "cancelled") {
        toast.error(message, { duration: READABLE_FOR_MS });
      }
      await read();
    },
    [read],
  );

  /**
   * Does one thing to the server, and nothing else until it is over. What
   * `request` is about has to be what was on the screen at the click: by the
   * time its turn comes, the page may know a newer state. It returns `null` if it
   * has done nothing.
   */
  const run = useCallback(
    (
      action: ServerAction,
      request: () => Promise<Made | null>,
      done?: string,
    ) => {
      if (underWay.has(key)) return;
      setAction(action);
      const over = inTurn(async () => {
        try {
          const made = await request();
          if (!made) return;
          if (done) toast.success(done);
          if ("Ok" in made) learn(made.Ok);
          else unread(made.Err);
        } catch (error) {
          await failed(error);
        }
      }).finally(() => {
        underWay.delete(key);
        setAction(null);
      });
      underWay.set(key, { name: action, over });
    },
    [key, inTurn, learn, unread, failed],
  );

  /**
   * Takes the last change back, also one that is still on its way to the host. `uploadId`
   * names the sending of old files.
   */
  const undo = useCallback(
    (uploadId: string) => {
      const failed = failedEdits.current;
      run("undo", async () => {
        const step = known.current?.undo;
        // Without the edit that it was meant for, it would take back the one before.
        if (!step || failedEdits.current !== failed) return null;
        const { made, stay } = await coAdminApi.undo(place, step.id, uploadId);
        const waits = !("Ok" in made) || made.Ok.status.pendingChanges !== null;
        const undone = undoneInWords(step.change, stay, waits);
        if (undone) toast.success(undone, { duration: READABLE_FOR_MS });
        return made;
      });
    },
    [place, run],
  );

  const refresh = useCallback(
    () =>
      inTurn(async () => {
        setRefreshing(true);
        await read();
        setRefreshing(false);
      }),
    [inTurn, read],
  );

  /**
   * Sends an edit of the load order. `preview` is how it will look, shown
   * until the host has answered.
   */
  const edit = useCallback(
    (
      change: LoadOrderEdit,
      preview: (server: ManagedServer) => ManagedServer,
    ) => {
      if (underWay.has(key)) return;
      setServer((current) => (current ? preview(current) : current));
      setEditing((count) => count + 1);
      void inTurn(async () => {
        try {
          const { server: next, changedByOthers } = await coAdminApi.edit(
            place,
            known.current?.seen ?? "",
            change,
          );
          learn(next);
          if (changedByOthers) {
            toast.info(
              "Somebody else has changed something too. The page now shows their changes and yours.",
              { duration: READABLE_FOR_MS },
            );
          }
        } catch (error) {
          failedEdits.current += 1;
          await failed(error);
        } finally {
          setEditing((count) => count - 1);
        }
      });
    },
    [place, key, inTurn, learn, failed],
  );

  useEffect(() => {
    void refresh();
    // Begun before this page was opened.
    const before = underWay.get(key);
    if (before) {
      void inTurn(async () => {
        await before.over;
        await read();
        setAction(null);
      });
    }
    const onFocus = () => {
      const old = Date.now() - readAt.current > REFRESH_ON_FOCUS_AFTER_MS;
      if (old && waiting.current === 0) void refresh();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [key, inTurn, read, refresh]);

  return {
    server,
    problem,
    action,
    refreshing,
    editing: editing > 0,
    run,
    refresh,
    edit,
    undo,
  };
}
