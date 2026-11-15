import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useTheme } from "next-themes";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import { api, errorMessage, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { meQuery } from "#/api/queries";

export type ThemeChoice = Schemas["Theme"];

export const THEMES: { value: ThemeChoice; label: string }[] = [
  { value: "system", label: "System" },
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
];

/**
 * Applies the theme saved on the account. next-themes keeps the last choice
 * in this browser so a reload does not flash; the account wins once it has
 * loaded, so a choice made elsewhere follows the person here. It follows
 * the account as the cache has it, not as the page loaded it: a choice made
 * here before this first applied is saved there, and is applied once saved.
 */
export function ThemeSync({ saved: loaded }: { saved: ThemeChoice }) {
  const { setTheme } = useTheme();
  const saved = useQuery(meQuery).data?.user.preferences.theme ?? loaded;
  const [applied, setApplied] = useState<ThemeChoice>();
  useEffect(() => {
    if (applied === saved) return;
    setApplied(saved);
    setTheme(saved);
  }, [saved, applied, setTheme]);
  return null;
}

/** The person's theme, changed here and on their account at once. */
export function useThemePreference() {
  const { theme, setTheme } = useTheme();
  const queryClient = useQueryClient();
  const save = useMutation({
    mutationFn: (next: ThemeChoice) => unwrap(api.PATCH("/api/v1/me", { body: { theme: next } })),
    onSuccess: (me) => queryClient.setQueryData(meQuery.queryKey, me),
    onError: (error) => toast.error(`Theme not saved. ${errorMessage(error)}`),
  });
  return {
    theme: (theme ?? "system") as ThemeChoice,
    setTheme: (next: ThemeChoice) => {
      setTheme(next);
      save.mutate(next);
    },
  };
}
