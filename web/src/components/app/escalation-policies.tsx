import { Link, useNavigate } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { MoreHorizontal, Pencil, Plus, Siren, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { escalationPoliciesQuery, keys, orgQuery, routesQuery } from "#/api/queries";
import { DataTable, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { ConfirmDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { describePolicy, useTargetNames } from "#/components/app/policy-form";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";

type Policy = Schemas["EscalationPolicy"];

/** Deleting: what happens to incidents it is paging, and what refuses it. */
export const DELETE_POLICY = "Open incidents it is paging carry on. A policy a route sends to cannot be deleted.";

export function useDeletePolicy(org: string) {
  return useAction(
    (id: string) =>
      unwrap(api.DELETE("/api/v1/orgs/{org}/escalation-policies/{id}", { params: { path: { org, id } } })),
    {
      success: "Policy deleted",
      invalidates: [
        [...keys.org(org), "escalation-policies"],
        [...keys.org(org), "alert-routes"],
      ],
      inline: true,
    },
  );
}

function PolicyMenu({ org, policy }: { org: string; policy: Policy }) {
  const navigate = useNavigate();
  const remove = useDeletePolicy(org);
  const [removing, setRemoving] = useState(false);
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="ghost" size="icon-sm" aria-label={`Actions for ${policy.name}`} className={aboveRowLink}>
            <MoreHorizontal />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          <DropdownMenuItem
            onSelect={() =>
              void navigate({ to: "/$org/alerts/escalation/$policyId", params: { org, policyId: policy.id } })
            }
          >
            <Pencil /> Edit
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem variant="destructive" onSelect={() => setRemoving(true)}>
            <Trash2 /> Delete…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <ConfirmDialog
        open={removing}
        onOpenChange={setRemoving}
        title={`Delete ${policy.name}?`}
        description={DELETE_POLICY}
        action="Delete policy"
        onConfirm={() => remove.mutateAsync(policy.id)}
      />
    </>
  );
}

/**
 * Who is paged when, the organization's: each policy opens its own page at
 * organization level for those who manage alerting; inside a project the
 * tab lists the policies its routes start, read-only.
 */
export function EscalationPanel({ org, project }: { org: string; project: string | null }) {
  const can = useRights(org);
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: policies } = useSuspenseQuery(escalationPoliciesQuery(org));
  const routes = useQuery({ ...routesQuery(org, project), enabled: project !== null });
  const nameOf = useTargetNames(org);
  const editable = project === null && can.org("alerts.edit");
  const started = new Set((routes.data ?? []).flatMap((route) => (route.policyId ? [route.policyId] : [])));
  const rows = project === null ? policies : policies.filter((policy) => started.has(policy.id));
  const add = editable && (
    <Button asChild size="sm">
      <Link to="/$org/alerts/escalation/new" params={{ org }}>
        <Plus /> New policy
      </Link>
    </Button>
  );
  return (
    <>
      <PanelToolbar
        description={
          project === null ? (
            "Who is paged when, until someone acknowledges: whoever is on call, members and channels, in steps. A route sends incidents to a policy."
          ) : (
            <>
              {organization.name}'s escalation policies this project's routes start. Read-only here. Change them in{" "}
              <Link to="/$org/alerts/escalation" params={{ org }} className="text-link hover:underline">
                {organization.name}'s Alerts
              </Link>
              .
            </>
          )
        }
      >
        {rows.length > 0 && add}
      </PanelToolbar>
      <DataTable
        label="Escalation policies"
        rows={rows}
        loading={project !== null && routes.isPending}
        rowKey={(p) => p.id}
        empty={
          <EmptyState
            icon={Siren}
            title={project === null ? "No escalation policies yet" : "No route here starts a policy"}
            description={
              project !== null
                ? "Send a route to a policy under Routes to page a second line."
                : "A policy pages whoever is on call, a member or a channel, then a second line after a delay, until the incident is acknowledged."
            }
            action={add}
          />
        }
        columns={[
          {
            id: "name",
            header: "Policy",
            width: "w-56 max-w-56",
            cell: (policy) =>
              editable ? (
                <Link
                  to="/$org/alerts/escalation/$policyId"
                  params={{ org, policyId: policy.id }}
                  className={`block max-w-full ${rowLink}`}
                >
                  <Truncate className="font-medium">{policy.name}</Truncate>
                </Link>
              ) : (
                <Truncate className="font-medium">{policy.name}</Truncate>
              ),
          },
          {
            id: "steps",
            header: "Steps",
            grow: true,
            cell: (policy) => <Truncate className="text-muted-foreground">{describePolicy(policy, nameOf)}</Truncate>,
          },
          {
            id: "used",
            header: "Used by",
            width: "w-32",
            hideBelow: "md",
            cell: (policy) => (
              <span className="text-muted-foreground">
                {policy.routes === 0 ? "" : `${policy.routes} ${policy.routes === 1 ? "route" : "routes"}`}
              </span>
            ),
          },
          ...(editable
            ? [
                {
                  id: "actions",
                  header: <span className="sr-only">Actions</span>,
                  width: "w-10",
                  cell: (policy: Policy) => <PolicyMenu org={org} policy={policy} />,
                },
              ]
            : []),
        ]}
      />
    </>
  );
}
