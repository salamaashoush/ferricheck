import { Link } from "@tanstack/react-router";
import { queryOptions, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { DatabaseZap, FlaskConical, Pencil, Plus, Trash2 } from "lucide-react";
import { z } from "zod";
import { api, load, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys } from "#/api/queries";
import { CopyButton } from "#/components/app/code-block";
import { DataTable, Truncate, rowLink } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { DetailSheet, SheetField, SheetFields } from "#/components/app/detail-sheet";
import { ConfirmDialog, FormDialog, KEEP_OPEN } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { plural } from "#/components/app/locations";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";

type Store = Schemas["SecretStore"];
type Provider = Store["config"]["provider"];

export const PROVIDER: Record<Provider, string> = {
  vault: "Vault",
  aws: "AWS Secrets Manager",
  gcp: "GCP Secret Manager",
  azure: "Azure Key Vault",
  onepassword: "1Password",
};

/** A reference in each provider's form, for placeholders. */
const EXAMPLE: Record<Provider, string> = {
  vault: "web/stripe#api_key",
  aws: "prod/db#password",
  gcp: "stripe-key",
  azure: "db-password",
  onepassword: "Production/Stripe#password",
};

export const storesSearch = z.object({ store: z.string().optional() });
export type StoresSearch = z.infer<typeof storesSearch>;

export const secretStoresQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "variables", "stores"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/secret-stores", { params: { path: { org } } })),
  });

/** Where a store is, in a few words. */
function where(store: Store) {
  const config = store.config;
  switch (config.provider) {
    case "vault":
    case "onepassword":
      return config.address;
    case "aws":
      return config.region;
    case "gcp":
      return config.project;
    case "azure":
      return config.vaultUrl;
  }
}

function health(store: Store) {
  if (store.lastError) return <StatusBadge status="failed" label="Failing" />;
  if (store.lastFetchAt) return <StatusBadge status="passed" label="Answering" />;
  return <span className="text-faint">Not used yet</span>;
}

/** Signs in to a store and, with a reference, reads it, showing whether it worked but never the value. */
function TestStoreDialog({
  org,
  store,
  onOpenChange,
}: {
  org: string;
  store: Store | undefined;
  onOpenChange: (open: boolean) => void;
}) {
  const [reference, setReference] = useState("");
  const [result, setResult] = useState<Schemas["StoreTestResult"]>();
  const test = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/secret-stores/{id}/test", {
          params: { path: { org, id: store?.id ?? "" } },
          body: { reference: reference || null },
        }),
      ),
    { inline: true, onSuccess: setResult, invalidates: [[...keys.org(org), "variables", "stores"]] },
  );
  return (
    <FormDialog
      open={store !== undefined}
      onOpenChange={onOpenChange}
      title={`Test ${store?.name ?? ""}`}
      description="Signs in as a run would and, with a reference, reads it. The value is never shown."
      submitLabel="Test"
      errorTitle="Test failed"
      onSubmit={async () => {
        await test.mutateAsync(undefined);
        return KEEP_OPEN;
      }}
      result={
        result && (
          <p className={result.ok ? "text-ok-foreground" : "text-bad-foreground"} role="status">
            {result.message}
          </p>
        )
      }
    >
      <Field>
        <FieldLabel htmlFor="store-reference">Reference</FieldLabel>
        <Input
          id="store-reference"
          value={reference}
          placeholder={store ? EXAMPLE[store.config.provider] : undefined}
          onChange={(e) => setReference(e.target.value)}
          className="font-mono"
          autoComplete="off"
          spellCheck={false}
        />
        <FieldDescription>Optional: a secret to read as well as signing in.</FieldDescription>
      </Field>
    </FormDialog>
  );
}

/** What each provider's own setup does with the issuer, subject and audience. */
const SETUP: Record<Provider, string> = {
  vault:
    "In Vault, enable the JWT auth method with the issuer as oidc_discovery_url, and give the role bound_audiences of this audience and bound_subject of this subject, with a policy that reads the secrets it may.",
  aws: "In IAM, add an OpenID Connect identity provider for the issuer with this audience, and let the role trust it for this subject alone. Give the role secretsmanager:GetSecretValue on the secrets it may read.",
  gcp: "In IAM, add an OIDC provider to a workload identity pool with the issuer, mapping google.subject to assertion.sub. Grant this subject's principal, or the service account it acts as, Secret Manager Secret Accessor on the secrets it may read.",
  azure:
    "In Microsoft Entra, add a federated credential to the application with the issuer, this subject and this audience. Grant the application Key Vault Secrets User on the vault, or a get permission on secrets.",
  onepassword: "ferricheck signs in with the Connect token kept for this store.",
};

/** What the store's own setup must accept, to copy into it. */
function TrustSetup({ store }: { store: Store }) {
  const value = (text: string) => (
    <span className="flex min-w-0 items-center gap-1">
      <Truncate className="font-mono type-meta">{text}</Truncate>
      <CopyButton value={text} label="Copy" />
    </span>
  );
  if (!store.trust || (store.config.provider === "vault" && store.hasToken && !store.config.role)) {
    return (
      <SheetField label="Signing in">
        {store.config.provider === "onepassword"
          ? SETUP.onepassword
          : "ferricheck signs in with the token kept for this store."}
      </SheetField>
    );
  }
  return (
    <>
      <SheetField label="Issuer">{value(store.trust.issuer)}</SheetField>
      <SheetField label="Subject">{value(store.trust.subject)}</SheetField>
      <SheetField label="Audience">{value(store.trust.audience)}</SheetField>
      <SheetField label="Setup">{SETUP[store.config.provider]}</SheetField>
    </>
  );
}

/** The Stores tab: the organization's external secret stores and how ferricheck signs in to each. */
export function StoresPanel({
  org,
  search,
  onSearch,
}: {
  org: string;
  search: StoresSearch;
  onSearch: (patch: Partial<StoresSearch>) => void;
}) {
  const can = useRights(org);
  const { data: stores } = useSuspenseQuery(secretStoresQuery(org));
  const [testing, setTesting] = useState<Store>();
  const editable = can.org("values.edit");
  const open = stores.find((store) => store.id === search.store);
  const remove = useAction(
    (store: Store) =>
      unwrap(api.DELETE("/api/v1/orgs/{org}/secret-stores/{id}", { params: { path: { org, id: store.id } } })),
    {
      success: (_, store) => `Store ${store.name} deleted`,
      invalidates: [[...keys.org(org), "variables", "stores"]],
      inline: true,
    },
  );
  const add = editable && (
    <Button size="sm" asChild>
      <Link to="/$org/variables/stores/new" params={{ org }}>
        <Plus /> Add store
      </Link>
    </Button>
  );
  const index = stores.findIndex((store) => store.id === search.store);
  useQuery({ ...secretStoresQuery(org), refetchInterval: open ? 10_000 : false });
  return (
    <>
      <PanelToolbar description="Vault, AWS Secrets Manager, GCP Secret Manager, Azure Key Vault or 1Password, for secrets that stay there: a secret names a value in one, read when a run needs it and never kept. ferricheck signs in with a short-lived token it signs wherever the store can trust one.">
        {stores.length > 0 && add}
      </PanelToolbar>
      <DataTable
        label="Secret stores"
        rows={stores}
        rowKey={(store) => store.id}
        activeKey={search.store}
        columns={[
          {
            id: "name",
            header: "Name",
            width: "w-56 max-w-56",
            cell: (store) => (
              <button
                type="button"
                className={`truncate font-mono type-meta font-medium ${rowLink}`}
                onClick={() => onSearch({ store: store.id })}
              >
                {store.name}
              </button>
            ),
          },
          {
            id: "provider",
            header: "Provider",
            width: "w-48",
            hideBelow: "md",
            cell: (store) => PROVIDER[store.config.provider],
          },
          {
            id: "where",
            header: "Where",
            grow: true,
            cell: (store) => <Truncate className="font-mono type-meta text-muted-foreground">{where(store)}</Truncate>,
          },
          { id: "status", header: "Status", width: "w-36", cell: health },
          {
            id: "used",
            header: "Secrets",
            align: "end",
            width: "w-24",
            cell: (store) => <span className="tabular-nums">{store.usedBy}</span>,
          },
          ...(editable
            ? [
                {
                  id: "actions",
                  header: <span className="sr-only">Actions</span>,
                  width: "w-20",
                  cell: (store: Store) => (
                    <div className="relative z-10 flex justify-end gap-1">
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        aria-label={`Test ${store.name}`}
                        onClick={() => setTesting(store)}
                      >
                        <FlaskConical />
                      </Button>
                      <ConfirmDialog
                        title={`Delete ${store.name}?`}
                        description={
                          store.usedBy > 0
                            ? `${plural(store.usedBy, "secret")} read from it, so it cannot be deleted until they have values of their own.`
                            : "Secrets can no longer name it. This cannot be undone."
                        }
                        action="Delete store"
                        onConfirm={() => remove.mutateAsync(store)}
                      >
                        <Button variant="ghost" size="icon-sm" aria-label={`Delete ${store.name}`}>
                          <Trash2 />
                        </Button>
                      </ConfirmDialog>
                    </div>
                  ),
                },
              ]
            : []),
        ]}
        empty={
          <EmptyState
            icon={DatabaseZap}
            title="No secret stores yet"
            description="Keep secrets in Vault, a cloud's secret manager or 1Password and let checks read them there, without a copy in ferricheck."
            action={add}
          />
        }
      />
      <DetailSheet
        open={Boolean(open)}
        onOpenChange={(next) => !next && onSearch({ store: undefined })}
        title={<span className="font-mono">{open?.name}</span>}
        description={open ? PROVIDER[open.config.provider] : undefined}
        onPrevious={index > 0 ? () => onSearch({ store: stores[index - 1]!.id }) : undefined}
        onNext={index >= 0 && index < stores.length - 1 ? () => onSearch({ store: stores[index + 1]!.id }) : undefined}
        footer={
          open &&
          editable && (
            <>
              <Button variant="outline" size="sm" onClick={() => setTesting(open)}>
                <FlaskConical /> Test
              </Button>
              <Button variant="outline" size="sm" asChild>
                <Link to="/$org/variables/stores/$storeId/edit" params={{ org, storeId: open.id }}>
                  <Pencil /> Edit
                </Link>
              </Button>
            </>
          )
        }
      >
        {open && (
          <SheetFields>
            <SheetField label="Where">
              <span className="font-mono type-meta break-all">{where(open)}</span>
            </SheetField>
            <SheetField label="Reached">
              {open.tunnel ? (
                <>
                  Through{" "}
                  <Link
                    to="/$org/$project/tunnels/$tunnelId"
                    params={{ org, project: open.tunnel.projectSlug, tunnelId: open.tunnel.id }}
                    className="font-mono text-link hover:underline"
                  >
                    {open.tunnel.name}
                  </Link>
                  , so only {open.tunnel.projectName}'s secrets read from it.
                </>
              ) : (
                "Over the internet"
              )}
              {open.caCertificate && (
                <span className="block text-muted-foreground">Trusting its own certificate authority.</span>
              )}
            </SheetField>
            <SheetField label="Shared with">
              {open.projects.length > 0
                ? open.projects.map((project) => project.name).join(", ")
                : "No project: only the organization's own secrets read from it"}
            </SheetField>
            <SheetField label="Status">
              {open.lastError ? (
                <>
                  <span className="block text-bad-foreground">{open.lastError}</span>
                  {open.lastErrorAt && <Timestamp iso={open.lastErrorAt} className="text-muted-foreground" />}
                </>
              ) : open.lastFetchAt ? (
                <>
                  Last read <Timestamp iso={open.lastFetchAt} />
                </>
              ) : (
                "Not read yet"
              )}
            </SheetField>
            <SheetField label="Kept for">
              {open.cacheSeconds > 0 ? `${open.cacheSeconds} seconds after each read` : "Read every time"}
            </SheetField>
            <TrustSetup store={open} />
          </SheetFields>
        )}
      </DetailSheet>
      <TestStoreDialog
        key={testing?.id ?? "none"}
        org={org}
        store={testing}
        onOpenChange={(next) => !next && setTesting(undefined)}
      />
    </>
  );
}
