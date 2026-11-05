import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { LinkIcon } from "lucide-react";
import { api, errorMessage, unwrap } from "#/api/client";
import { meQuery, respondQuery } from "#/api/queries";
import { AuthHeader } from "#/components/app/auth-header";
import { EmptyState } from "#/components/app/empty-state";
import { Hydrated } from "#/components/app/hydrated";
import { InlineAlert } from "#/components/app/inline-alert";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Spinner } from "#/components/ui/spinner";
import { Textarea } from "#/components/ui/textarea";

export const Route = createFileRoute("/_auth/respond/$token")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(respondQuery(params.token)),
  head: ({ loaderData }) => ({ meta: [{ title: `${loaderData?.title ?? "Respond"} · ferricheck` }] }),
  component: Respond,
  notFoundComponent: () => (
    <>
      <Hydrated />
      <EmptyState
        icon={LinkIcon}
        title="This link no longer works"
        description="It expired, or was replaced by a newer page. Open the incident in ferricheck to respond."
      />
    </>
  ),
});

/**
 * Acknowledging or resolving from a page: a link sent to a person acts as
 * them; one posted to a room asks whoever opens it to sign in, then acts as
 * them through the project's own routes.
 */
function Respond() {
  const { token } = Route.useParams();
  const queryClient = useQueryClient();
  const { data: link } = useSuspenseQuery(respondQuery(token));
  const me = useQuery({ ...meQuery, retry: false });
  const [note, setNote] = useState("");
  const [pending, setPending] = useState<"acknowledge" | "resolve">();
  const [error, setError] = useState<string>();
  const signedIn = Boolean(me.data);
  const mayAct = link.person !== null || signedIn;
  const incidentPath = new URL(link.url).pathname;
  const act = async (action: "acknowledge" | "resolve") => {
    setPending(action);
    setError(undefined);
    try {
      const key = respondQuery(token).queryKey;
      if (link.person !== null) {
        // The answer is the incident as it now stands. Asked for again, a
        // resolved incident's link no longer answers.
        const answered = await unwrap(
          api.POST("/api/v1/respond/{token}", {
            params: { path: { token } },
            body: { action, note: action === "resolve" ? note.trim() || null : null },
          }),
        );
        queryClient.setQueryData(key, answered);
      } else {
        const path = { org: link.orgSlug, project: link.projectSlug, id: link.incidentId };
        if (action === "acknowledge") {
          await unwrap(
            api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/acknowledge", { params: { path } }),
          );
          await queryClient.invalidateQueries({ queryKey: key });
        } else {
          const resolved = await unwrap(
            api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/resolve", {
              params: { path },
              body: { note: note.trim() || null },
            }),
          );
          queryClient.setQueryData(key, {
            ...link,
            status: "resolved",
            resolvedAt: resolved.resolvedAt ?? new Date().toISOString(),
          });
        }
      }
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      setPending(undefined);
    }
  };
  return (
    <div className="flex flex-col gap-6">
      <AuthHeader title={link.title} description={`${link.organization} / ${link.project}`} />
      <dl className="grid grid-cols-[auto_1fr] gap-x-6 gap-y-2 type-body">
        <dt className="text-muted-foreground">Status</dt>
        <dd>
          <StatusBadge status={link.status} />
        </dd>
        <dt className="text-muted-foreground">Severity</dt>
        <dd>
          <StatusBadge status={link.severity} />
        </dd>
        <dt className="text-muted-foreground">Opened</dt>
        <dd>
          <Timestamp iso={link.openedAt} />
        </dd>
        {link.acknowledgedAt && (
          <>
            <dt className="text-muted-foreground">Acknowledged</dt>
            <dd>
              <Timestamp iso={link.acknowledgedAt} />
              {link.acknowledgedBy && ` by ${link.acknowledgedBy}`}
            </dd>
          </>
        )}
      </dl>
      {error && (
        <InlineAlert tone="bad" title="Nothing changed">
          {error}
        </InlineAlert>
      )}
      {link.status === "resolved" ? (
        <InlineAlert tone="ok" title="Resolved">
          {link.resolvedAt ? (
            <>
              It was resolved <Timestamp iso={link.resolvedAt} />. Nobody is paged for it any more.
            </>
          ) : (
            "Nobody is paged for it any more."
          )}
        </InlineAlert>
      ) : mayAct ? (
        <div className="flex flex-col gap-4">
          <p className="text-muted-foreground">
            {link.person !== null
              ? `You respond as ${link.person}. This link is yours: it works until the incident is resolved.`
              : `You respond as ${me.data?.user.name ?? "yourself"}.`}
          </p>
          {link.status === "open" && (
            <Button size="lg" disabled={pending !== undefined} onClick={() => void act("acknowledge")}>
              {pending === "acknowledge" && <Spinner />}
              Acknowledge
            </Button>
          )}
          <Field>
            <FieldLabel htmlFor="respond-note">What fixed it</FieldLabel>
            <Textarea
              id="respond-note"
              maxLength={5000}
              placeholder="Optional, recorded on the timeline"
              value={note}
              onChange={(event) => setNote(event.target.value)}
            />
          </Field>
          <Button
            size="lg"
            variant={link.status === "open" ? "outline" : "default"}
            disabled={pending !== undefined}
            onClick={() => void act("resolve")}
          >
            {pending === "resolve" && <Spinner />}
            Resolve
          </Button>
        </div>
      ) : (
        <div className="flex flex-col gap-3">
          <p className="text-muted-foreground">
            This link was posted to a room, so it acts as nobody. Sign in to respond.
          </p>
          <Button asChild size="lg">
            <Link to="/login" search={{ redirect: `/respond/${token}` }}>
              Sign in to respond
            </Link>
          </Button>
        </div>
      )}
      <a href={incidentPath} className="text-link hover:underline">
        Open the incident in ferricheck
      </a>
    </div>
  );
}
