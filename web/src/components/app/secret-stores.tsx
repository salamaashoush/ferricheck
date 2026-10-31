import { queryOptions, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { DatabaseZap, FlaskConical, Plus, Trash2 } from "lucide-react";
import { z } from "zod";
import { api, load, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys } from "#/api/queries";
import { CopyButton } from "#/components/app/code-block";
import { DataTable, Truncate, rowLink } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { DetailSheet, SheetField, SheetFields } from "#/components/app/detail-sheet";
import { ConfirmDialog, DialogField, FormDialog, KEEP_OPEN } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { plural } from "#/components/app/locations";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { SegmentedControl } from "#/components/app/toolbar";
import { useAction } from "#/hooks/use-action";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";

type Store = Schemas["SecretStore"];
type Provider = Store["config"]["provider"];

const PROVIDER: Record<Provider, string> = { vault: "Vault", aws: "AWS Secrets Manager" };

export const storesSearch = z.object({ create: z.boolean().optional(), store: z.string().optional() });
export type StoresSearch = z.infer<typeof storesSearch>;

export const secretStoresQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "variables", "stores"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/secret-stores", { params: { path: { org } } })),
  });

/** Where a store is, in a few words. */
function where(store: Store) {
  return store.config.provider === "vault" ? store.config.address : store.config.region;
}

function health(store: Store) {
  if (store.lastError) return <StatusBadge status="failed" label="Failing" />;
  if (store.lastFetchAt) return <StatusBadge status="passed" label="Answering" />;
  return <span className="text-faint">Not used yet</span>;
}

/** Adds a store: where it is, and the role or token ferricheck signs in with. */
function AddStoreDialog({
  org,
  open,
  onOpenChange,
  onAdded,
}: {
  org: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onAdded: (id: string) => void;
}) {
  const [provider, setProvider] = useState<Provider>("vault");
  const [name, setName] = useState("");
  const [address, setAddress] = useState("");
  const [role, setRole] = useState("ferricheck");
  const [token, setToken] = useState("");
  const [region, setRegion] = useState("");
  const [roleArn, setRoleArn] = useState("");
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/secret-stores", {
          params: { path: { org } },
          body: {
            name,
            token: provider === "vault" && token ? token : undefined,
            config:
              provider === "vault" ? { provider, address, role: role.trim() || null } : { provider, region, roleArn },
          },
        }),
      ),
    {
      success: (store) => `Store ${store.name} added`,
      invalidates: [[...keys.org(org), "variables", "stores"]],
      inline: true,
      onSuccess: (store) => onAdded(store.id),
    },
  );
  const field = (
    id: string,
    label: string,
    value: string,
    set: (v: string) => void,
    hint: string,
    placeholder: string,
  ) => (
    <Field>
      <FieldLabel htmlFor={id}>{label}</FieldLabel>
      <DialogField name={id === "store-name" ? "name" : `config.${id.replace("store-", "")}`} description={hint}>
        {(error) => (
          <Input
            id={id}
            value={value}
            placeholder={placeholder}
            onChange={(e) => set(e.target.value)}
            className="font-mono"
            autoComplete="off"
            spellCheck={false}
            aria-invalid={Boolean(error) || undefined}
          />
        )}
      </DialogField>
    </Field>
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title="Add a secret store"
      description="Secrets can then name a value in it rather than hold one. ferricheck reads it when a run needs it and never keeps it."
      submitLabel="Add store"
      errorTitle="Store not added"
      submitDisabled={!name.trim() || (provider === "vault" ? !address.trim() : !region.trim() || !roleArn.trim())}
      onSubmit={() => create.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel>Provider</FieldLabel>
        <SegmentedControl
          label="Provider"
          size="sm"
          value={provider}
          onChange={setProvider}
          items={[
            { value: "vault", label: PROVIDER.vault },
            { value: "aws", label: PROVIDER.aws },
          ]}
        />
      </Field>
      {field(
        "store-name",
        "Name",
        name,
        (v) => setName(v.toLowerCase().replace(/[^a-z0-9_-]/g, "-")),
        "How secrets name it.",
        "vault-prod",
      )}
      {provider === "vault" ? (
        <>
          {field(
            "store-address",
            "Address",
            address,
            setAddress,
            "Where Vault answers.",
            "https://vault.example.com:8200",
          )}
          {field(
            "store-role",
            "JWT role",
            role,
            setRole,
            "The role of Vault's JWT auth that trusts ferricheck; its setup is shown once the store is added.",
            "ferricheck",
          )}
          <Field>
            <FieldLabel htmlFor="store-token">Token</FieldLabel>
            <DialogField
              name="token"
              description="Optional. Only for a Vault that cannot trust ferricheck's tokens; it is encrypted and never shown again."
            >
              {(error) => (
                <Input
                  id="store-token"
                  type="password"
                  value={token}
                  onChange={(e) => setToken(e.target.value)}
                  autoComplete="off"
                  aria-invalid={Boolean(error) || undefined}
                />
              )}
            </DialogField>
          </Field>
        </>
      ) : (
        <>
          {field("store-region", "Region", region, setRegion, "Where the secrets are.", "eu-west-1")}
          {field(
            "store-roleArn",
            "Role ARN",
            roleArn,
            setRoleArn,
            "The role ferricheck assumes; its trust policy is shown once the store is added.",
            "arn:aws:iam::123456789012:role/ferricheck",
          )}
        </>
      )}
    </FormDialog>
  );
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
          placeholder={store?.config.provider === "aws" ? "prod/db#password" : "web/stripe#api_key"}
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

/** What the store's own setup must accept, to copy into it. */
function TrustSetup({ store }: { store: Store }) {
  const value = (text: string) => (
    <span className="flex min-w-0 items-center gap-1">
      <Truncate className="font-mono type-meta">{text}</Truncate>
      <CopyButton value={text} label="Copy" />
    </span>
  );
  return (
    <>
      <SheetField label="Issuer">{value(store.issuer)}</SheetField>
      <SheetField label="Subject">{value(store.subject)}</SheetField>
      <SheetField label="Audience">{value(store.audience)}</SheetField>
      <SheetField label="Setup">
        {store.config.provider === "aws"
          ? "In IAM, add an OpenID Connect identity provider for the issuer with this audience, and let the role trust it for this subject alone. Give the role secretsmanager:GetSecretValue on the secrets it may read."
          : store.hasToken
            ? "ferricheck signs in with the token kept for this store."
            : "In Vault, enable the JWT auth method with the issuer as oidc_discovery_url, and give the role bound_audiences of this audience and bound_subject of this subject, with a policy that reads the secrets it may."}
      </SheetField>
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
  const [adding, setAdding] = useCreateDialog();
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
    <Button size="sm" onClick={() => setAdding(true)}>
      <Plus /> Add store
    </Button>
  );
  const index = stores.findIndex((store) => store.id === search.store);
  useQuery({ ...secretStoresQuery(org), refetchInterval: open ? 10_000 : false });
  return (
    <>
      <PanelToolbar description="Vault or AWS Secrets Manager, for secrets that stay there: a secret names a value in one, read when a run needs it and never kept. ferricheck signs in with a short-lived token it signs, so no credential is stored.">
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
            description="Keep secrets in Vault or AWS Secrets Manager and let checks read them there, without a copy in ferricheck."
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
      >
        {open && (
          <SheetFields>
            <SheetField label="Where">
              <span className="font-mono type-meta break-all">{where(open)}</span>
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
      {editable && (
        <AddStoreDialog org={org} open={adding} onOpenChange={setAdding} onAdded={(id) => onSearch({ store: id })} />
      )}
      <TestStoreDialog
        key={testing?.id ?? "none"}
        org={org}
        store={testing}
        onOpenChange={(next) => !next && setTesting(undefined)}
      />
    </>
  );
}
