import { useEffect, useRef } from "react";
import { triggerSync } from "@/lib/api";
import { useAccountsQuery } from "@/hooks/queries";

const LAST_SYNC_KEY = "pebble:lastAutoSyncAt";
const MIN_INTERVAL_MS = 60_000;

async function syncAll(accountIds: string[]) {
  const now = Date.now();
  const last = Number(window.localStorage.getItem(LAST_SYNC_KEY) ?? "0");
  if (Number.isFinite(last) && now - last < MIN_INTERVAL_MS) return;
  window.localStorage.setItem(LAST_SYNC_KEY, String(now));
  await Promise.all(
    accountIds.map((accountId) => triggerSync(accountId, "window_focus").catch(() => undefined)),
  );
}

/**
 * Ask the server for a sync pass when the app is opened or when the tab becomes
 * visible again. Throttled so a reload storm cannot rebuild the workers.
 */
export function useAutoSyncOnOpen() {
  const { data: accounts = [] } = useAccountsQuery();
  const openedRef = useRef(false);
  const accountIds = accounts.map((account) => account.id).join(",");

  useEffect(() => {
    if (openedRef.current || !accountIds) return;
    openedRef.current = true;
    void syncAll(accountIds.split(","));
  }, [accountIds]);

  useEffect(() => {
    if (!accountIds) return;
    const onVisibilityChange = () => {
      if (document.visibilityState !== "visible") return;
      void syncAll(accountIds.split(","));
    };
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => document.removeEventListener("visibilitychange", onVisibilityChange);
  }, [accountIds]);
}
