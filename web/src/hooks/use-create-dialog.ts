import { useNavigate, useSearch } from "@tanstack/react-router";
import { useState } from "react";

/**
 * The open state of a list page's create dialog. The top bar's Create menu
 * links to the page with `?create=true`, which opens it; closing it drops
 * the parameter again, so Back and a reload do not reopen it.
 */
export function useCreateDialog() {
  const requested = useSearch({ strict: false, select: (search) => (search as { create?: boolean }).create === true });
  const navigate = useNavigate();
  const [open, setOpen] = useState(false);
  return [
    open || requested,
    (next: boolean) => {
      setOpen(next);
      if (!next && requested)
        void navigate({
          to: ".",
          search: (previous: Record<string, unknown>) => ({ ...previous, create: undefined }),
          replace: true,
        });
    },
  ] as const;
}
