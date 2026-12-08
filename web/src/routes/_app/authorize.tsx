import { createFileRoute } from "@tanstack/react-router";
import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { authorizationRequestQuery } from "#/api/queries";
import type { Scope } from "#/lib/scopes";
import { AuthHeader } from "#/components/app/auth-header";
import { AuthFrame } from "#/components/app/auth-frame";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { ScopePicker } from "#/components/app/scope-picker";
import { statusLabel } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { FieldDescription, FieldLegend, FieldSet } from "#/components/ui/field";
import { Spinner } from "#/components/ui/spinner";

export const Route = createFileRoute("/_app/authorize")({
  validateSearch: z.object({ request: z.string().optional(), error: z.string().optional() }),
  head: () => ({ meta: [{ title: "Connect an agent · ferricheck" }] }),
  component: Authorize,
});

/** Where an MCP client's sign-in lands: the person sees who is asking and
 * where the browser goes back to, picks the organizations and scopes, and
 * allows or denies it. */
function Authorize() {
  const { request, error } = Route.useSearch();
  return (
    <AuthFrame wide>
      {error || !request ? (
        <Refused message={error ?? "The link has no authorization request in it."} />
      ) : (
        <Consent id={request} />
      )}
    </AuthFrame>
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

type ConsentOrganization = Schemas["ConsentOrganization"];

const union = (orgs: ConsentOrganization[]) => [...new Set(orgs.flatMap((o) => o.allowed))];

function ConsentForm({ request }: { request: Schemas["AuthorizationRequest"] }) {
  const open = request.organizations.filter((o) => !o.blocked);
  // Several organizations are never picked for the person; one is the
  // obvious answer, and an endpoint narrowed to one leaves no choice.
  const [picked, setPicked] = useState<string[]>(open.length === 1 && open[0] ? [open[0].slug] : []);
  const chosen = request.organizations.filter((o) => picked.includes(o.slug));
  const offered = (allowed: Scope[]) => request.scopes.filter((scope) => allowed.includes(scope));
  const [scopes, setScopes] = useState<Scope[]>(offered(union(chosen.length > 0 ? chosen : open)));
  const allowed = union(chosen.length > 0 ? chosen : open);
  const capped = chosen
    .map((o) => ({ org: o, held: scopes.filter((scope) => o.allowed.includes(scope)) }))
    .filter(({ held }) => held.length < scopes.length);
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
          body: { orgs: picked, scopes },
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
        description={`${request.client.name}${where} is signed in to ${chosen.map((o) => o.name).join(", ")}. You can close this tab.`}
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
      value:
        request.resource === "api"
          ? "ferricheck's API, as the CLI uses it"
          : request.endpoint?.project
            ? `ferricheck's MCP endpoint for the project ${request.endpoint.project}`
            : request.endpoint
              ? `ferricheck's MCP endpoint for ${request.organizations[0]?.name ?? request.endpoint.org}`
              : "ferricheck's MCP endpoint",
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
        description="It will act as you in the organizations you tick, with what you leave ticked, until you disconnect it from your account's Connected agents."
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
      <FieldSet>
        <FieldLegend variant="label">{request.endpoint ? "Organization" : "Organizations"}</FieldLegend>
        <div className="divide-y rounded-md border">
          {request.organizations.map((o) => {
            const id = `org-${o.slug}`;
            const fixed = Boolean(request.endpoint);
            return (
              <div key={o.slug} className="flex items-start gap-3 px-3 py-2.5">
                <Checkbox
                  id={id}
                  aria-describedby={`${id}-description`}
                  className="mt-0.5"
                  disabled={Boolean(o.blocked) || (fixed && picked.includes(o.slug))}
                  checked={picked.includes(o.slug)}
                  onCheckedChange={(checked) =>
                    setPicked(checked ? [...picked, o.slug] : picked.filter((slug) => slug !== o.slug))
                  }
                />
                <div className="flex min-w-0 flex-col gap-0.5">
                  <label htmlFor={id} className={o.blocked ? "text-faint" : "cursor-pointer font-medium"}>
                    {o.name}
                  </label>
                  <span id={`${id}-description`} className="text-muted-foreground">
                    {o.blocked
                      ? `${o.blocked}. An owner or admin of ${o.name} changes this in its settings, under Connected agents.`
                      : `You are ${statusLabel(o.role).toLowerCase()} here.`}
                  </span>
                </div>
              </div>
            );
          })}
        </div>
        <FieldDescription>
          {request.endpoint
            ? `It connected to ${request.endpoint.project ? "one project's" : "one organization's"} endpoint, so it acts there alone.`
            : "Tick each organization it may act in. Disconnect it from any of them later."}
        </FieldDescription>
      </FieldSet>
      {open.length > 0 && (
        <FieldSet>
          <FieldLegend variant="label">What it may do</FieldLegend>
          <ScopePicker
            value={scopes}
            onChange={setScopes}
            allowed={allowed}
            blocked="Your role or the agent policy of every organization ticked does not include this."
            forAgent
            idPrefix="grant"
          />
          <FieldDescription>
            {request.client.name} asked for {request.scopes.join(", ")}. Writing a resource includes reading it.
          </FieldDescription>
          {capped.map(({ org, held }) => (
            <FieldDescription key={org.slug}>
              {held.length > 0
                ? `In ${org.name} it holds only ${held.join(", ")}, as your role or its policy allows.`
                : `None of these may be granted in ${org.name}; untick it or pick others.`}
            </FieldDescription>
          ))}
        </FieldSet>
      )}
      <div className="flex flex-col gap-2 sm:flex-row-reverse">
        <Button
          className="sm:flex-1"
          onClick={() => allow.mutate()}
          disabled={busy || scopes.length === 0 || picked.length === 0}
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
