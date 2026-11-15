import { notFound } from "@tanstack/react-router";
import { generated } from "virtual:docs";
import type { Binary, CliPage } from "#/docs/shared";
import { commandPath } from "#/docs/shared";

/**
 * A command's generated page under `binary`'s reference, with the trail to it
 * through its parent command. A route's loader runs on every page's first
 * load, so this imports nothing the page renders with.
 */
export async function loadCommandPage(binary: Binary, splat: string | undefined) {
  const path = `${binary.base}/${splat ?? ""}`.replace(/\/$/, "");
  const load = generated[path];
  if (!load) throw notFound();
  const page = (await load()).default;
  const command = page.data as CliPage;
  const crumbs = command.parent
    ? [
        {
          id: "parent",
          label: `${binary.name} ${command.parent.path.join(" ")}`,
          to: commandPath(binary, command.parent),
        },
        { id: path, label: page.title, to: path },
      ]
    : [{ id: path, label: page.title, to: path }];
  return { ...page, command, crumbs };
}
