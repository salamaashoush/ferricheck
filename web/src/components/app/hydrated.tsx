import { useEffect } from "react";

/**
 * Marks the page interactive, so automated tests act after hydration.
 * Rendered with each page's own content rather than in the document
 * shell: route content hydrates in its own Suspense boundary, sometimes in
 * a later commit, and input typed before then is reset by React.
 */
export function Hydrated() {
  useEffect(() => {
    document.documentElement.dataset.hydrated = "true";
  }, []);
  return null;
}
