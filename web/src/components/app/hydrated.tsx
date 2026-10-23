import { useEffect, useLayoutEffect } from "react";
import { replayTypedInput } from "#/lib/typed-before-hydration";

/**
 * Takes over a page once React has hydrated it: text typed into its fields
 * before then is handed to their state, and the page is marked
 * interactive, so automated tests act after hydration. Rendered by each
 * leaf page's own content (its header) rather than by a layout or the
 * document shell: route content hydrates in its own Suspense boundary,
 * sometimes in a later commit than the layout around it.
 */
let hydrated = false;

export function Hydrated() {
  // Before any later render can put the rendered values back, and only for
  // the page the document loaded with: one reached by navigating was
  // rendered by React, never typed into ahead of it.
  useLayoutEffect(() => {
    if (hydrated) return;
    hydrated = true;
    replayTypedInput();
  }, []);
  useEffect(() => {
    document.documentElement.dataset.hydrated = "true";
  }, []);
  return null;
}
