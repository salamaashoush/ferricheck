import { useQueryClient } from "@tanstack/react-query";
import { useRouter } from "@tanstack/react-router";
import { useEffect, useRef, useState } from "react";
import { statusLabel } from "#/components/app/status";

const listeners = new Set<(message: string) => void>();

/** Says `message` to screen readers through the page's one polite live region. */
export function announce(message: string) {
  for (const listener of listeners) listener(message);
}

/** The polite live region `announce` speaks through, rendered once by the shell. */
export function Announcer() {
  const [message, setMessage] = useState("");
  useEffect(() => {
    // The same words twice in a row are only spoken again if the text changes.
    const listener = (next: string) => setMessage((current) => (current === next ? `${next} ` : next));
    listeners.add(listener);
    return () => void listeners.delete(listener);
  }, []);
  return (
    <div role="status" aria-live="polite" className="sr-only">
      {message}
    </div>
  );
}

/**
 * After navigating to another page, focus moves to its heading and its
 * title is announced, as a full page load would. A routed tab of the same
 * page keeps focus on the tab that was chosen.
 */
export function RouteFocus() {
  const router = useRouter();
  const heading = useRef<string | null>(null);
  useEffect(() => {
    heading.current = document.querySelector("#main h1")?.textContent ?? null;
    return router.subscribe("onResolved", ({ pathChanged }) => {
      if (!pathChanged) return;
      requestAnimationFrame(() => {
        const main = document.getElementById("main");
        const h1 = main?.querySelector("h1");
        const title = h1?.textContent ?? null;
        if (title !== null && title === heading.current) return;
        heading.current = title;
        // A page that put focus in itself (a field with autofocus) keeps it there.
        const focused = document.activeElement;
        if (main && focused && focused !== main && main.contains(focused)) {
          if (title) announce(title);
          return;
        }
        if (h1) {
          h1.tabIndex = -1;
          h1.focus({ preventScroll: true });
        } else main?.focus({ preventScroll: true });
        if (title) announce(title);
      });
    });
  }, [router]);
  return null;
}

type Judged = { id: string; name: string; status: string };

function judged(value: unknown): value is Judged {
  if (typeof value !== "object" || value === null) return false;
  const record = value as Record<string, unknown>;
  return typeof record.id === "string" && typeof record.name === "string" && typeof record.status === "string";
}

const NEWS = new Set(["failing", "degraded", "passing"]);

/** The checks a query holds: one, a list, or the pages of a paged list. */
function checksIn(data: unknown): unknown[] {
  if (Array.isArray(data)) return data;
  const pages = (data as { pages?: unknown } | null)?.pages;
  if (Array.isArray(pages)) return pages.flatMap((page) => (page as { items?: unknown[] }).items ?? []);
  return [data];
}

/**
 * Speaks a check's change of state as live data brings it: "Checkout is
 * now failing". Only checks this tab has loaded are known, which is what is
 * on screen or was a moment ago.
 */
export function LiveChanges({ org }: { org: string }) {
  const queryClient = useQueryClient();
  useEffect(() => {
    const known = new Map<string, string>();
    const remember = (data: unknown, speak: boolean) => {
      for (const check of checksIn(data)) {
        if (!judged(check)) continue;
        const before = known.get(check.id);
        known.set(check.id, check.status);
        if (speak && before !== undefined && before !== check.status && NEWS.has(check.status))
          announce(`${check.name} is now ${statusLabel(check.status).toLowerCase()}`);
      }
    };
    const isChecks = (key: readonly unknown[]) => key[0] === "org" && key[1] === org && key[2] === "checks";
    for (const query of queryClient.getQueryCache().findAll({ queryKey: ["org", org, "checks"] }))
      remember(query.state.data, false);
    return queryClient.getQueryCache().subscribe((event) => {
      if (event.type !== "updated" || event.action.type !== "success" || !isChecks(event.query.queryKey)) return;
      remember(event.query.state.data, true);
    });
  }, [queryClient, org]);
  return null;
}
