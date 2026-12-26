import type { useManagedServer } from "@/features/co-admin/hooks/use-managed-server";
import {
  coAdminApi,
  keyOf,
  type ServerPlace,
} from "@/features/co-admin/lib/co-admin-api";
import { asksForUndo } from "@/features/co-admin/lib/undo";
import type { AdminUploadProgress } from "@/types";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useState } from "react";

/**
 * Takes the last change to a server back, by a button or with Ctrl+Z. For what was applied,
 * old files may have to be sent, which `sending` follows.
 */
export function useUndo(
  place: ServerPlace,
  { server, action, undo }: ReturnType<typeof useManagedServer>,
  disabled: boolean,
) {
  // Always the same, so that the page finds it again when it is opened later.
  const uploadId = `undo ${keyOf(place)}`;
  const [sending, setSending] = useState<AdminUploadProgress | null>(null);
  const undoing = action === "undo";
  const last = server?.undo ?? null;

  useEffect(() => {
    if (!undoing) return;
    const unlisten = listen<AdminUploadProgress>(
      "co-admin-upload",
      ({ payload }) => {
        if (payload.uploadId === uploadId) setSending(payload);
      },
    );
    return () => {
      void unlisten.then((stop) => stop());
      setSending(null);
    };
  }, [undoing, uploadId]);

  const start = useCallback(() => undo(uploadId), [undo, uploadId]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (disabled || !last || !asksForUndo(event)) return;
      // Whoever is asked something answers that first.
      if (document.querySelector("[role=dialog], [role=alertdialog]")) return;
      event.preventDefault();
      start();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [disabled, last, start]);

  return {
    last,
    undoing,
    sending,
    start,
    cancel: () => void coAdminApi.cancelUpload(uploadId),
  };
}
