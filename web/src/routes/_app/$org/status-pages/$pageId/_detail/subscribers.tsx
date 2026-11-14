import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { Download, Mail, Plus, Trash2 } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, subscribersQuery } from "#/api/queries";
import { DataTable, LoadMore, Truncate } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { ConfirmDialog, DialogField, FormDialog, KEEP_OPEN } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { FacetFilter, FilterBar } from "#/components/app/filter-bar";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
import { useAction } from "#/hooks/use-action";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Tabs, TabsList, TabsTrigger } from "#/components/ui/tabs";

const search = z.object({
  state: z.enum(["all", "confirmed", "pending", "failing"]).default("all"),
  kind: z
    .array(z.enum(["email", "webhook"]))
    .optional()
    .catch(undefined),
  q: z.string().optional(),
  create: z.boolean().optional(),
});

export const Route = createFileRoute("/_app/$org/status-pages/$pageId/_detail/subscribers")({
  validateSearch: search,
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Subscribers") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: SubscribersTab,
});

type Subscriber = Schemas["Subscriber"];

function AddDialog({
  org,
  page,
  open,
  onOpenChange,
}: {
  org: string;
  page: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const [kind, setKind] = useState<"email" | "webhook">("email");
  const [address, setAddress] = useState("");
  const [answer, setAnswer] = useState<Schemas["Subscribed"]>();
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setAddress("");
          setAnswer(undefined);
        }
      }}
      title="Add a subscriber"
      description="An email address still confirms by the link it is sent; a webhook by answering a test delivery."
      submitLabel="Add subscriber"
      errorTitle="Subscriber not added"
      submitDisabled={!address.trim()}
      result={
        answer && (
          <div className="flex flex-col gap-3">
            <p>{answer.message}</p>
            {answer.secret && (
              <Field>
                <FieldLabel htmlFor="subscriber-secret">Signing secret, shown once</FieldLabel>
                <Input id="subscriber-secret" readOnly value={answer.secret} className="font-mono" />
              </Field>
            )}
          </div>
        )
      }
      onSubmit={async () => {
        const result = await unwrap(
          api.POST("/api/v1/orgs/{org}/status-pages/{id}/subscribers", {
            params: { path: { org, id: page } },
            body: kind === "email" ? { email: address.trim() } : { webhookUrl: address.trim() },
          }),
        );
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "status-pages"] });
        setAnswer(result);
        return KEEP_OPEN;
      }}
    >
      <Tabs value={kind} onValueChange={(value) => setKind(value as "email" | "webhook")}>
        <TabsList>
          <TabsTrigger value="email">Email</TabsTrigger>
          <TabsTrigger value="webhook">Webhook</TabsTrigger>
        </TabsList>
      </Tabs>
      <Field>
        <FieldLabel htmlFor="subscriber-address">{kind === "email" ? "Email address" : "Webhook URL"}</FieldLabel>
        <DialogField name={kind === "email" ? "email" : "webhookUrl"}>
          {(error) => (
            <Input
              id="subscriber-address"
              value={address}
              onChange={(event) => setAddress(event.target.value)}
              placeholder={kind === "email" ? "ops@example.com" : "https://hooks.example.com/status"}
              autoComplete="off"
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}

function SubscribersTab() {
  const { org, pageId } = Route.useParams();
  const { state, kind, q } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const set = (patch: Partial<z.infer<typeof search>>) =>
    void navigate({ search: (previous) => ({ ...previous, ...patch }), replace: true });
  const edit = useRights(org).org("status_pages.edit");
  const [adding, setAdding] = useCreateDialog();
  const [query, setQuery] = useState(q ?? "");
  useEffect(() => {
    const next = query.trim() || undefined;
    if (next === q) return;
    const timer = setTimeout(() => set({ q: next }), 250);
    return () => clearTimeout(timer);
  });
  const subscribers = useInfiniteQuery(
    subscribersQuery(org, pageId, {
      state: state === "all" ? undefined : state,
      kind: kind?.length === 1 ? kind[0] : undefined,
      q,
    }),
  );
  const remove = useAction(
    (subscriber: Subscriber) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/status-pages/{id}/subscribers/{subscriber}", {
          params: { path: { org, id: pageId, subscriber: subscriber.id } },
        }),
      ),
    { success: (_, subscriber) => `${subscriber.address} removed`, invalidates: [[...keys.org(org), "status-pages"]] },
  );
  const rows = subscribers.data?.pages.flatMap((result) => result.items);
  const active = [q, state !== "all", kind?.length].filter(Boolean).length;
  const add = edit && (
    <Button onClick={() => setAdding(true)}>
      <Plus /> Add subscriber
    </Button>
  );
  const columns: Column<Subscriber>[] = [
    {
      id: "address",
      header: "Subscriber",
      grow: true,
      cell: (s) => <Truncate className="font-medium">{s.address}</Truncate>,
    },
    {
      id: "kind",
      header: "Kind",
      width: "w-24",
      cell: (s) => <span className="text-muted-foreground">{s.kind === "email" ? "Email" : "Webhook"}</span>,
    },
    {
      id: "components",
      header: "Hears about",
      width: "w-56 max-w-56",
      hideBelow: "md",
      cell: (s) => (
        <Truncate className="text-muted-foreground">
          {s.components.length ? s.components.join(", ") : "Every component"}
        </Truncate>
      ),
    },
    {
      id: "state",
      header: "State",
      width: "w-32",
      cell: (s) =>
        s.state === "pending" ? (
          <StatusBadge status="pending" label="Not confirmed" />
        ) : s.state === "failing" ? (
          <StatusBadge status="failing" label="Stopped, failing" />
        ) : (
          <StatusBadge status="confirmed" label="Confirmed" tone="ok" />
        ),
    },
    {
      id: "since",
      header: "Since",
      align: "end",
      width: "w-32",
      hideBelow: "sm",
      cell: (s) => <Timestamp iso={s.createdAt} className="text-muted-foreground" />,
    },
    ...(edit
      ? [
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-12",
            cell: (s: Subscriber) => (
              <ConfirmDialog
                title={`Remove ${s.address}?`}
                description="They hear nothing more from this page, and can subscribe again."
                action="Remove subscriber"
                onConfirm={() => remove.mutateAsync(s)}
              >
                <Button variant="ghost" size="icon-sm" aria-label={`Remove ${s.address}`}>
                  <Trash2 />
                </Button>
              </ConfirmDialog>
            ),
          } satisfies Column<Subscriber>,
        ]
      : []),
  ];
  if (!edit) {
    return (
      <EmptyState
        icon={Mail}
        title="Only owners and admins see subscribers"
        description="Their addresses are personal data, so the list is kept to the people who manage the page."
      />
    );
  }
  return (
    <>
      <PanelToolbar description="Who hears about this page's reports by email or webhook.">
        <Button variant="outline" asChild>
          <a href={`/api/v1/orgs/${org}/status-pages/${pageId}/subscribers.csv`} download>
            <Download /> Export CSV
          </a>
        </Button>
        {rows && rows.length > 0 && add}
      </PanelToolbar>
      <FilterBar
        active={active}
        onClear={() => {
          setQuery("");
          set({ q: undefined, state: "all", kind: undefined });
        }}
      >
        <SegmentedControl
          label="State"
          value={state}
          onChange={(value) => set({ state: value })}
          items={[
            { value: "all", label: "All" },
            { value: "confirmed", label: "Confirmed", tone: "ok" },
            { value: "pending", label: "Not confirmed" },
            { value: "failing", label: "Failing", tone: "bad" },
          ]}
        />
        <SearchField value={query} onChange={setQuery} placeholder="Search subscribers" label="Filter subscribers" />
        <FacetFilter
          title="Kind"
          options={[
            { value: "email", label: "Email" },
            { value: "webhook", label: "Webhook" },
          ]}
          value={kind ?? []}
          onChange={(value) => set({ kind: value.length > 0 ? value : undefined })}
        />
      </FilterBar>
      <DataTable
        label="Subscribers"
        rows={rows}
        rowKey={(s) => s.id}
        loading={subscribers.isPending}
        error={subscribers.error}
        onRetry={() => void subscribers.refetch()}
        columns={columns}
        footer={
          rows && (
            <LoadMore
              shown={rows.length}
              hasMore={!!subscribers.hasNextPage}
              loading={subscribers.isFetchingNextPage}
              onLoad={() => void subscribers.fetchNextPage()}
            />
          )
        }
        empty={
          active > 0 ? (
            <EmptyState
              icon={Mail}
              title="No subscribers match these filters"
              description="Clear the filters to see every subscriber."
            />
          ) : (
            <EmptyState
              icon={Mail}
              title="No subscribers yet"
              description="Readers subscribe from the page's Subscribe button. You can add someone here too."
              action={add}
            />
          )
        }
      />
      <AddDialog org={org} page={pageId} open={adding} onOpenChange={setAdding} />
    </>
  );
}
