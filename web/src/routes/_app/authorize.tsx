import { createFileRoute } from "@tanstack/react-router";
import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { authorizationRequestQuery } from "#/api/queries";
import type { Scope } from "#/lib/scopes";
import { AuthHeader } from "#/components/app/auth-header";
import { Brand } from "#/components/app/brand";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { ScopePicker } from "#/components/app/scope-picker";
import { statusLabel } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";

export const Route = createFileRoute("/_app/authorize")({
  validateSearch: z.object({ request: z.string().optional(), error: z.string().optional() }),
  head: () => ({ meta: [{ title: "Connect an agent · ferricheck" }] }),
  component: Authorize,
});

/** Where an MCP client's sign-in lands: the person sees who is asking and
 * where the browser goes back to, picks an organization and scopes, and
 * allows or denies it. */
function Authorize() {
  const { request, error } = Route.useSearch();
  return (
    <div className="flex min-h-svh flex-col gap-4 p-6 md:p-10">
      <Brand className="text-lg" />
      <main className="flex flex-1 justify-center py-8 md:pt-[14vh]">
        <div className="flex w-full max-w-lg flex-col gap-6">
          {error || !request ? (
            <Refused message={error ?? "The link has no authorization request in it."} />
          ) : (
            <Consent id={request} />
          )}
        </div>
      </main>
    </div>
  );
}

function Refused({ message }: { message: string }) {
  return (
    <>
      <AuthHeader title="This agent can't connect" description="Nothing was shared with it." />
      <InlineAlert tone="bad" title="Request refused">
        {message}
      </InlineAlert>
      <p className="text-muted-foreground">Start the connection again from your agent.</p>
    </>
  );
}

function Consent({ id }: { id: string }) {
  const request = useQuery(authorizationRequestQuery(id));
  if (request.isPending) return <Spinner className="mx-auto" />;
  if (request.isError) return <Refused message={errorMessage(request.error)} />;
  if (request.data.organizations.length === 0)
    return <Refused message="You belong to no organization yet. Create one, then connect the agent again." />;
  return <ConsentForm request={request.data} />;
}

function ConsentForm({ request }: { request: Schemas["AuthorizationRequest"] }) {
  const [org, setOrg] = useState((request.organizations.find((o) => !o.blocked) ?? request.organizations[0]).slug);
  const chosen = request.organizations.find((o) => o.slug === org) ?? request.organizations[0];
  const offered = (allowed: Scope[]) => request.scopes.filter((scope) => allowed.includes(scope));
  const [scopes, setScopes] = useState<Scope[]>(offered(chosen.allowed));
  // A device authorization returns nowhere: the client is polling.
  const [answered, setAnswered] = useState<"allowed" | "denied" | null>(null);
  const leave = (answer: Schemas["ConsentAnswer"], outcome: "allowed" | "denied") => {
    if (answer.redirectTo) window.location.assign(answer.redirectTo);
    else setAnswered(outcome);
  };
  const allow = useMutation({
    mutationFn: () =>
      unwrap(
        api.POST("/api/v1/oauth/requests/{id}/approve", {
          params: { path: { id: request.id } },
          body: { org: chosen.slug, scopes },
        }),
      ),
    onSuccess: (answer) => leave(answer, "allowed"),
  });
  const deny = useMutation({
    mutationFn: () => unwrap(api.POST("/api/v1/oauth/requests/{id}/deny", { params: { path: { id: request.id } } })),
    onSuccess: (answer) => leave(answer, "denied"),
  });
  const failure = allow.error ?? deny.error;
  const busy = allow.isPending || deny.isPending || allow.isSuccess || deny.isSuccess;
  const where = request.deviceName ? ` on ${request.deviceName}` : "";
  if (answered === "allowed")
    return (
      <AuthHeader
        title="Return to your terminal"
        description={`${request.client.name}${where} is signed in to ${chosen.name}. You can close this tab.`}
      />
    );
  if (answered === "denied")
    return (
      <AuthHeader
        title="Sign-in declined"
        description={`Nothing was shared with ${request.client.name}${where}. You can close this tab.`}
      />
    );
  const items = [
    {
      label: "Application",
      value: request.client.host ? (
        <>
          {request.client.name} <span className="text-muted-foreground">from {request.client.host}</span>
        </>
      ) : (
        <>
          {request.client.name} <span className="text-muted-foreground">(a name the application gave itself)</span>
        </>
      ),
    },
    ...(request.deviceName
      ? [
          {
            label: "Machine",
            value: (
              <>
                {request.deviceName} <span className="text-muted-foreground">(as it names itself)</span>
              </>
            ),
          },
        ]
      : []),
    {
      label: "Access to",
      value: request.resource === "api" ? "ferricheck's API, as the CLI uses it" : "ferricheck's MCP endpoint",
    },
    ...(request.redirectHost
      ? [{ label: "Returns to", value: <span className="font-mono type-meta">{request.redirectHost}</span> }]
      : []),
    ...(request.userCode
      ? [{ label: "Code", value: <span className="font-mono type-meta">{request.userCode}</span> }]
      : []),
  ];
  return (
    <>
      <AuthHeader
        title={`Connect ${request.client.name} to ferricheck?`}
        description="It will act as you in the organization you pick, with what you leave ticked, until you disconnect it from your account's Connected agents."
      />
      <KeyValue items={items} />
      {request.userCode && (
        <InlineAlert tone="warn" title={`Check that your terminal shows ${request.userCode}`}>
          Someone else may have sent you this code. Allow access only if you just ran the sign-in yourself.
        </InlineAlert>
      )}
      {request.local && (
        <InlineAlert tone="warn" title="This application runs on your computer">
          Any program here could receive this access. Continue only if you just started the connection from your agent.
        </InlineAlert>
      )}
      {failure && (
        <InlineAlert tone="bad" title="Not connected">
          {errorMessage(failure)}
        </InlineAlert>
      )}
      <Field>
        <FieldLabel htmlFor="organization">Organization</FieldLabel>
        <Select
          value={chosen.slug}
          onValueChange={(slug) => {
            setOrg(slug);
            const next = request.organizations.find((o) => o.slug === slug);
            if (next) setScopes(offered(next.allowed));
          }}
        >
          <SelectTrigger id="organization" aria-label="Organization" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {request.organizations.map((o) => (
              <SelectItem key={o.slug} value={o.slug}>
                {o.name}
                {o.blocked && <span className="text-faint">Agents not allowed</span>}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <FieldDescription>You are {statusLabel(chosen.role).toLowerCase()} here.</FieldDescription>
      </Field>
      {chosen.blocked ? (
        <InlineAlert tone="warn" title={`${request.client.name} cannot connect to ${chosen.name}`}>
          {chosen.blocked}. An owner or admin of {chosen.name} changes this in its settings, under Connected agents.
        </InlineAlert>
      ) : (
        <FieldSet>
          <FieldLegend variant="label">What it may do</FieldLegend>
          <ScopePicker
            value={scopes}
            onChange={setScopes}
            allowed={chosen.allowed}
            blocked="Your role or this organization's agent policy does not include this."
            forAgent
            idPrefix="grant"
          />
          <FieldDescription>
            {request.client.name} asked for {request.scopes.join(", ")}. Writing a resource includes reading it.
          </FieldDescription>
        </FieldSet>
      )}
      <div className="flex flex-col gap-2 sm:flex-row-reverse">
        <Button
          className="sm:flex-1"
          onClick={() => allow.mutate()}
          disabled={busy || scopes.length === 0 || Boolean(chosen.blocked)}
        >
          {allow.isPending && <Spinner />}
          Allow access
        </Button>
        <Button variant="outline" className="sm:flex-1" onClick={() => deny.mutate()} disabled={busy}>
          {deny.isPending && <Spinner />}
          Deny access
        </Button>
      </div>
    </>
  );
}
