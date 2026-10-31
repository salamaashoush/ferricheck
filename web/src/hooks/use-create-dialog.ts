import { useNavigate, useRouter, useSearch } from "@tanstack/react-router";
import { useState } from "react";

/**
 * The open state of a list page's create dialog. The top bar's Create menu
 * links to the page with `?create=true`, which opens it; closing it drops
 * the parameter again, and the `also` parameters the link set with it, so
 * Back and a reload do not reopen it.
 */
export function useCreateDialog(also: string[] = []) {
  const requested = useSearch({ strict: false, select: (search) => (search as { create?: boolean }).create === true });
  const navigate = useNavigate();
  const router = useRouter();
  const [open, setOpen] = useState(false);
  return [
    open || requested,
    (next: boolean) => {
      setOpen(next);
      // A dialog that navigated away on success closes after the page it
      // went to has no `create`; dropping it then would navigate back.
      const current = router.state.location.search as Record<string, unknown>;
      if (!next && current.create === true)
        void navigate({
          to: ".",
          search: (previous: Record<string, unknown>) => ({
            ...previous,
            create: undefined,
            ...Object.fromEntries(also.map((key) => [key, undefined])),
          }),
          replace: true,
        });
    },
  ] as const;
}
