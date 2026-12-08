import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { MailCheck, SearchX } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import { subscriptionQuery } from "#/api/queries";
import { EmptyState } from "#/components/app/empty-state";
import { Hydrated } from "#/components/app/hydrated";
import { InlineAlert } from "#/components/app/inline-alert";
import { PublicFrame } from "#/components/app/public-status";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { RadioGroup, RadioGroupItem } from "#/components/ui/radio-group";
import { Chrome } from "#/components/app/chrome";

export const Route = createFileRoute("/status/$slug/subscription")({
  validateSearch: z.object({ token: z.string().optional() }),
  loaderDeps: ({ search }) => ({ token: search.token ?? "" }),
  loader: ({ context, deps }) => context.queryClient.ensureQueryData(subscriptionQuery(deps.token)),
  head: () => ({ meta: [{ title: "Your subscription" }] }),
  component: Manage,
  notFoundComponent: Gone,
  errorComponent: Gone,
});

function Gone() {
  return (
    <div className="mx-auto flex min-h-svh max-w-[720px] items-center px-4">
      <Hydrated />
      <EmptyState
        icon={SearchX}
        title="No subscription here"
        description="It was ended, or the link is not complete. Subscribe again from the status page."
      />
    </div>
  );
}

/** Where every email's link lands: confirm, choose components, or unsubscribe. */
function Manage() {
  return (
    <Chrome>
      <ManagePage />
    </Chrome>
  );
}

function ManagePage() {
  const { slug } = Route.useParams();
  const { token = "" } = Route.useSearch();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data } = useSuspenseQuery(subscriptionQuery(token));
  const [all, setAll] = useState(data.allComponents);
  const [chosen, setChosen] = useState(new Set(data.components.filter((c) => c.chosen).map((c) => c.id)));
  const [left, setLeft] = useState(false);
  const refresh = () => queryClient.invalidateQueries({ queryKey: subscriptionQuery(token).queryKey });
  const confirm = useAction(
    () => unwrap(api.POST("/api/v1/public/subscriptions/{token}/confirm", { params: { path: { token } } })),
    { success: "Subscription confirmed", onSuccess: () => void refresh() },
  );
  const save = useAction(
    () =>
      unwrap(
        api.PATCH("/api/v1/public/subscriptions/{token}", {
          params: { path: { token } },
          body: { componentIds: all ? [] : [...chosen] },
        }),
      ),
    { success: "Subscription saved", onSuccess: () => void refresh() },
  );
  const leave = useAction(
    () => unwrap(api.POST("/api/v1/public/subscriptions/{token}/unsubscribe", { params: { path: { token } } })),
    { onSuccess: () => setLeft(true) },
  );
  if (left) {
    return (
      <PublicFrame slug={slug} title={data.pageTitle} preview={false}>
        <div className="mt-8">
          <EmptyState
            icon={MailCheck}
            title="You are unsubscribed"
            description={`${data.address} hears nothing more from ${data.pageTitle}.`}
            action={
              <Button variant="outline" onClick={() => void navigate({ to: "/status/$slug", params: { slug } })}>
                Back to the status page
              </Button>
            }
          />
        </div>
      </PublicFrame>
    );
  }
  return (
    <PublicFrame slug={slug} title={data.pageTitle} preview={false}>
      <section className="mt-8 flex flex-col gap-6" aria-label="Your subscription">
        <div>
          <h2 className="type-heading">Your subscription</h2>
          <p className="text-muted-foreground">
            {data.kind === "email" ? "Emails" : "Webhook deliveries"} to{" "}
            <span className="font-medium">{data.address}</span>
          </p>
        </div>
        {!data.confirmed && (
          <InlineAlert tone="info" title="Confirm to start getting updates">
            <div className="mt-2">
              <Button onClick={() => confirm.mutate(undefined)} disabled={confirm.isPending}>
                Confirm subscription
              </Button>
            </div>
          </InlineAlert>
        )}
        {data.components.length > 0 && (
          <div className="flex flex-col gap-3">
            <h3 className="type-subheading">What you hear about</h3>
            <RadioGroup
              aria-label="What you hear about"
              value={all ? "all" : "some"}
              onValueChange={(v) => setAll(v === "all")}
            >
              <label htmlFor="sub-all" className="flex cursor-pointer items-center gap-3">
                <RadioGroupItem id="sub-all" value="all" />
                Every component
              </label>
              <label htmlFor="sub-some" className="flex cursor-pointer items-center gap-3">
                <RadioGroupItem id="sub-some" value="some" />
                Only the ones I pick
              </label>
            </RadioGroup>
            {!all && (
              <ul className="flex flex-col gap-2 rounded-lg border bg-card p-4">
                {data.components.map((component) => (
                  <li key={component.id}>
                    <label className="flex cursor-pointer items-center gap-3">
                      <Checkbox
                        checked={chosen.has(component.id)}
                        onCheckedChange={(on) => {
                          const next = new Set(chosen);
                          if (on) next.add(component.id);
                          else next.delete(component.id);
                          setChosen(next);
                        }}
                      />
                      {component.name}
                      {component.groupName && <span className="type-meta text-faint">{component.groupName}</span>}
                    </label>
                  </li>
                ))}
              </ul>
            )}
            <Button
              className="self-start"
              onClick={() => save.mutate(undefined)}
              disabled={save.isPending || (!all && chosen.size === 0)}
            >
              Save
            </Button>
          </div>
        )}
        <div className="border-t pt-6">
          <Button variant="outline" onClick={() => leave.mutate(undefined)} disabled={leave.isPending}>
            Unsubscribe
          </Button>
        </div>
      </section>
    </PublicFrame>
  );
}
