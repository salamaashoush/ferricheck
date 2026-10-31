import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { CircleAlert, CircleCheck, TriangleAlert } from "lucide-react";
import { api, errorMessage, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import type { Check } from "#/api/queries";
import { environmentsQuery, keys, tunnelsQuery } from "#/api/queries";
import { FormDialog } from "#/components/app/dialog";
import { InlineAlert } from "#/components/app/inline-alert";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Skeleton } from "#/components/ui/skeleton";

type Plan = Schemas["MovePlan"];

/** Select's value for "no environment": an item's value cannot be empty. */
const NONE = "-";

function plural(n: number, noun: string) {
  return `${n} ${noun}${n === 1 ? "" : "s"}`;
}

const OUTCOME = {
  moves: { icon: CircleCheck, className: "text-ok-foreground", label: "Moves" },
  warns: { icon: TriangleAlert, className: "text-warn-foreground", label: "Moves, with a change" },
  refused: { icon: CircleAlert, className: "text-bad-foreground", label: "Cannot move" },
} as const;

/** What the dry run says will happen to each check. */
function Preview({ plan }: { plan: Plan }) {
  const refused = plan.checks.filter((c) => c.outcome === "refused").length;
  return (
    <div className="flex flex-col gap-3">
      <p className="type-label text-muted-foreground">What changes</p>
      <ul className="flex flex-col divide-y rounded-md border">
        {plan.checks.map((check) => {
          const outcome = OUTCOME[check.outcome];
          const Icon = outcome.icon;
          const lines = check.refused ? [check.refused] : check.warnings;
          return (
            <li key={check.id} className="flex items-start gap-2.5 px-3 py-2.5">
              <Icon aria-label={outcome.label} className={`mt-0.5 size-4 shrink-0 ${outcome.className}`} />
              <div className="flex min-w-0 flex-col gap-0.5">
                <span className="font-medium">{check.name}</span>
                {lines.length > 0 ? (
                  lines.map((line) => (
                    <span key={line} className="type-meta text-muted-foreground">
                      {line[0]?.toUpperCase()}
                      {line.slice(1)}.
                    </span>
                  ))
                ) : (
                  <span className="type-meta text-muted-foreground">
                    {check.environment ? `Runs in ${check.environment}.` : "Moves as it is."}
                  </span>
                )}
              </div>
            </li>
          );
        })}
      </ul>
      {plan.notes.map((note) => (
        <p key={note} className="type-meta text-muted-foreground">
          {note}
        </p>
      ))}
      {refused > 0 && (
        <InlineAlert tone="bad" title={`${plural(refused, "check")} cannot move`}>
          Nothing moves until every check can; leave those out or fix what they need.
        </InlineAlert>
      )}
    </div>
  );
}

/**
 * Moves checks to another project with their history: a target the
 * caller is a member of, each environment mapped by name, a tunnel for
 * those going through one, and the dry run's verdict on each check before
 * anything moves.
 */
export function MoveChecksDialog({
  org,
  project,
  checks,
  open,
  onOpenChange,
  onMoved,
}: {
  org: string;
  /** The project the checks are in, by slug. */
  project: string;
  checks: Check[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onMoved?: (plan: Plan) => void;
}) {
  const rights = useRights(org);
  const targets = rights
    .projectsWhere("checks.edit")
    .filter((p) => p.slug !== project && !p.archivedAt)
    .sort((a, b) => a.name.localeCompare(b.name));
  const [to, setTo] = useState<string>();
  const [mapped, setMapped] = useState<Record<string, string>>({});
  const [tunnel, setTunnel] = useState<string>();
  const target = targets.find((p) => p.slug === to);
  const ours = useQuery({ ...environmentsQuery(org, project), enabled: open });
  const theirs = useQuery({ ...environmentsQuery(org, to ?? ""), enabled: open && Boolean(to) });
  const theirTunnels = useQuery({ ...tunnelsQuery(org, to ?? ""), enabled: open && Boolean(to) });
  const used = (ours.data ?? []).filter((env) => checks.some((check) => check.environmentId === env.id));
  const tunnelled = checks.some((check) => check.tunnelId);
  const tunnels = (theirTunnels.data ?? []).filter((t) => !t.ephemeral);
  const environments: Record<string, string | null> = Object.fromEntries(
    used.map((env) => {
      const choice = mapped[env.name];
      const same = theirs.data?.some((t) => t.name === env.name) ? env.name : NONE;
      const value = choice ?? same;
      return [env.name, value === NONE ? null : value];
    }),
  );
  const request = {
    checks: checks.map((check) => check.id),
    to: to ?? "",
    environments,
    tunnel: tunnelled ? (tunnel ?? null) : null,
  };
  const preview = useQuery({
    queryKey: [...keys.checks(org), "move", project, request],
    queryFn: () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/checks/move", {
          params: { path: { org, project } },
          body: { ...request, dryRun: true },
        }),
      ),
    enabled: open && Boolean(to) && theirs.isSuccess,
    retry: false,
  });
  const move = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/checks/move", {
          params: { path: { org, project } },
          body: { ...request, dryRun: false },
        }),
      ),
    {
      success: (plan) => `Moved ${plural(plan.checks.length, "check")} to ${target?.name ?? plan.to}`,
      invalidates: [keys.checks(org), [...keys.org(org), "projects"]],
      onSuccess: (plan) => onMoved?.(plan),
      inline: true,
    },
  );
  const refused = preview.data?.checks.some((c) => c.outcome === "refused") ?? true;
  const close = (next: boolean) => {
    onOpenChange(next);
    if (!next) {
      setTo(undefined);
      setMapped({});
      setTunnel(undefined);
    }
  };
  const subject = checks.length === 1 ? checks[0]!.name : plural(checks.length, "check");
  return (
    <FormDialog
      open={open}
      onOpenChange={close}
      title={target ? `Move ${subject} to ${target.name}` : `Move ${subject} to another project`}
      description="Their runs, incidents and status page components move with them, and their old links lead to the new project."
      size="lg"
      submitLabel={checks.length === 1 ? "Move check" : `Move ${plural(checks.length, "check")}`}
      errorTitle="Not moved"
      submitDisabled={!to || preview.isFetching || refused}
      onSubmit={() => move.mutateAsync(undefined)}
    >
      <FieldGroup>
        <Field>
          <FieldLabel htmlFor="move-target">Project</FieldLabel>
          <Select value={to ?? ""} onValueChange={setTo}>
            <SelectTrigger id="move-target" className="max-w-sm">
              <SelectValue placeholder="Choose a project" />
            </SelectTrigger>
            <SelectContent>
              {targets.map((p) => (
                <SelectItem key={p.id} value={p.slug}>
                  {p.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <FieldDescription>
            {targets.length === 0
              ? "You are a member of no other project to move them to."
              : "Projects you are a member of, where checks can be changed."}
          </FieldDescription>
        </Field>
        {to && used.length > 0 && (
          <Field>
            <FieldLabel>Environments</FieldLabel>
            <div className="flex flex-col gap-2">
              {used.map((env) => (
                <div key={env.id} className="flex flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
                  <span className="truncate font-mono type-meta sm:w-32">{env.name}</span>
                  <span aria-hidden className="hidden text-faint sm:inline">
                    to
                  </span>
                  <Select
                    value={environments[env.name] ?? NONE}
                    onValueChange={(value) => setMapped((prev) => ({ ...prev, [env.name]: value }))}
                  >
                    <SelectTrigger aria-label={`${env.name} in ${target?.name ?? to}`} className="w-full sm:w-56">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {(theirs.data ?? []).map((t) => (
                        <SelectItem key={t.id} value={t.name}>
                          {t.name}
                        </SelectItem>
                      ))}
                      <SelectItem value={NONE}>No environment</SelectItem>
                    </SelectContent>
                  </Select>
                </div>
              ))}
            </div>
            <FieldDescription>Each maps to the environment of the same name, when there is one.</FieldDescription>
          </Field>
        )}
        {to && tunnelled && (
          <Field>
            <FieldLabel htmlFor="move-tunnel">Tunnel</FieldLabel>
            <Select value={tunnel ?? ""} onValueChange={setTunnel}>
              <SelectTrigger id="move-tunnel" className="max-w-sm">
                <SelectValue placeholder={tunnels.length === 0 ? "No tunnel there" : "Choose a tunnel"} />
              </SelectTrigger>
              <SelectContent>
                {tunnels.map((t) => (
                  <SelectItem key={t.id} value={t.name}>
                    {t.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <FieldDescription>For the checks that go through a tunnel here.</FieldDescription>
          </Field>
        )}
        {to &&
          (preview.isPending || (preview.isFetching && !preview.data) ? (
            <div className="flex flex-col gap-2" aria-busy>
              <Skeleton className="h-4 w-1/3" />
              <Skeleton className="h-16 w-full" />
            </div>
          ) : preview.error ? (
            <InlineAlert tone="bad" title="Could not check the move">
              {errorMessage(preview.error)}
            </InlineAlert>
          ) : (
            preview.data && <Preview plan={preview.data} />
          ))}
      </FieldGroup>
    </FormDialog>
  );
}
