import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { MessageSquare, Star } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { incidentQuery, keys } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { ActionError } from "#/components/app/inline-alert";
import { Timeline } from "#/components/app/timeline";
import { useAction } from "#/hooks/use-action";
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupTextarea } from "#/components/ui/input-group";
import { Spinner } from "#/components/ui/spinner";
import { EVENTS } from "../-incident";

export const Route = createFileRoute("/_app/$org/$project/incidents/$incidentId/_detail/")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches) }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: TimelineTab,
});

function TimelineTab() {
  const { org, project, incidentId } = Route.useParams();
  const { data: incident } = useSuspenseQuery(incidentQuery(org, project, incidentId));
  const [comment, setComment] = useState("");
  const post = useAction(
    (body: string) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/comments", {
          params: { path: { org, project, id: incidentId } },
          body: { body },
        }),
      ),
    { invalidates: [keys.incidents(org)], onSuccess: () => setComment(""), inline: true },
  );
  const mark = useAction(
    ({ event, key }: { event: string; key: boolean }) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/events/{event}/key", {
          params: { path: { org, project, id: incidentId, event } },
          body: { key },
        }),
      ),
    { invalidates: [keys.incidents(org)] },
  );
  const runLink = (runId: string) => (
    <Link
      to="/$org/$project/runs/$runId"
      params={{ org, project, runId }}
      className="font-medium text-link hover:underline"
    >
      View run
    </Link>
  );
  return (
    <>
      <Timeline
        events={incident.events.map((event) => {
          const kind = EVENTS[event.kind] ?? { icon: MessageSquare, verb: () => event.kind.replaceAll("_", " ") };
          return {
            id: event.id,
            icon: kind.icon,
            tone: kind.tone,
            at: event.createdAt,
            title: (
              <>
                <span className="font-medium">{event.author ?? "ferricheck"}</span>{" "}
                <span className="text-muted-foreground">{kind.verb(event)}</span>
                {(event.key || incident.can.includes("edit")) && (
                  <button
                    type="button"
                    disabled={!incident.can.includes("edit") || mark.isPending}
                    onClick={() => mark.mutate({ event: event.id, key: !event.key })}
                    aria-pressed={event.key}
                    aria-label={event.key ? "Key event; unmark it" : "Mark as a key event for the postmortem"}
                    className="ml-1.5 inline-flex size-5 items-center justify-center rounded-sm align-[-4px] text-faint hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none disabled:hover:text-faint aria-pressed:text-warn-foreground"
                  >
                    <Star className={event.key ? "size-3.5 fill-current" : "size-3.5"} aria-hidden />
                  </button>
                )}
              </>
            ),
            body:
              (event.body && !kind.quiet) || event.runId ? (
                <>
                  {event.body && !kind.quiet && <p className="whitespace-pre-wrap">{event.body}</p>}
                  {event.runId && <div className="mt-1 type-body">{runLink(event.runId)}</div>}
                </>
              ) : undefined,
          };
        })}
      />
      {incident.can.includes("comment") && (
        <form
          method="post"
          className="mt-6 flex flex-col gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            if (comment.trim()) post.mutate(comment);
          }}
        >
          <ActionError action={post} title="Comment not posted" />
          <InputGroup>
            <InputGroupTextarea
              aria-label="Comment"
              placeholder="Add a comment for your team"
              rows={2}
              className="min-h-16"
              value={comment}
              onChange={(e) => setComment(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                  e.preventDefault();
                  e.currentTarget.form?.requestSubmit();
                }
              }}
            />
            <InputGroupAddon align="block-end" className="justify-between">
              <span className="type-meta font-normal text-faint">Comments stay internal. ⌘ Enter sends.</span>
              <InputGroupButton
                type="submit"
                size="sm"
                variant="outline"
                disabled={!comment.trim() || post.isPending}
                aria-busy={post.isPending || undefined}
              >
                {post.isPending && <Spinner />}
                Comment
              </InputGroupButton>
            </InputGroupAddon>
          </InputGroup>
        </form>
      )}
    </>
  );
}
