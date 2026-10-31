import { useState } from "react";
import { Bell, Copy } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { DialogField, FormDialog, KEEP_OPEN } from "#/components/app/dialog";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Tabs, TabsList, TabsTrigger } from "#/components/ui/tabs";

type Kind = "email" | "webhook" | "feeds";

/** How a reader follows a page: an email, a webhook, or a feed, whichever the page offers. */
export function SubscribeDialog({
  slug,
  subscriptions,
  preview,
}: {
  slug: string;
  subscriptions: Schemas["PublicSubscriptions"];
  preview: boolean;
}) {
  const kinds = (["email", "webhook", "feeds"] as const).filter((kind) => subscriptions[kind]);
  const [open, setOpen] = useState(false);
  const [kind, setKind] = useState<Kind>(kinds[0] ?? "feeds");
  const [address, setAddress] = useState("");
  const [answer, setAnswer] = useState<Schemas["Subscribed"]>();
  const origin = typeof window === "undefined" ? "" : window.location.origin;
  const feed = (format: "atom" | "rss") => `${origin}/api/v1/public/status/${slug}/feed.${format}`;
  return (
    <>
      <Button variant="outline" onClick={() => setOpen(true)} className="shrink-0">
        <Bell /> Subscribe
      </Button>
      <FormDialog
        open={open}
        onOpenChange={(next) => {
          setOpen(next);
          if (!next) {
            setAddress("");
            setAnswer(undefined);
          }
        }}
        title="Get updates"
        description="Hear when the team reports an outage or maintenance, and when it is over."
        submitLabel={kind === "feeds" ? "Done" : "Subscribe"}
        errorTitle="Not subscribed"
        submitDisabled={kind !== "feeds" && (!address.trim() || preview)}
        result={
          answer && (
            <div className="flex flex-col gap-3">
              <p>{answer.message}</p>
              {answer.secret && (
                <Field>
                  <FieldLabel htmlFor="subscribe-secret">Signing secret, shown once</FieldLabel>
                  <Input id="subscribe-secret" readOnly value={answer.secret} className="font-mono" />
                  <FieldDescription>
                    Deliveries carry Standard Webhooks signature headers made with it.
                  </FieldDescription>
                </Field>
              )}
            </div>
          )
        }
        onSubmit={async () => {
          if (kind === "feeds") return;
          const result = await unwrap(
            api.POST("/api/v1/public/status/{slug}/subscriptions", {
              params: { path: { slug } },
              body: kind === "email" ? { email: address.trim() } : { webhookUrl: address.trim() },
            }),
          );
          setAnswer(result);
          return KEEP_OPEN;
        }}
      >
        {kinds.length > 1 && (
          <Tabs
            value={kind}
            onValueChange={(value) => {
              setKind(value as Kind);
              setAddress("");
            }}
          >
            <TabsList>
              {kinds.map((option) => (
                <TabsTrigger key={option} value={option}>
                  {option === "email" ? "Email" : option === "webhook" ? "Webhook" : "Feeds"}
                </TabsTrigger>
              ))}
            </TabsList>
          </Tabs>
        )}
        {kind === "feeds" ? (
          <div className="flex flex-col gap-3">
            {(["atom", "rss"] as const).map((format) => (
              <Field key={format}>
                <FieldLabel htmlFor={`feed-${format}`}>{format === "atom" ? "Atom" : "RSS"}</FieldLabel>
                <div className="flex gap-2">
                  <Input id={`feed-${format}`} readOnly value={feed(format)} className="font-mono" />
                  <Button
                    type="button"
                    variant="outline"
                    size="icon"
                    aria-label={`Copy the ${format === "atom" ? "Atom" : "RSS"} address`}
                    onClick={() => void navigator.clipboard.writeText(feed(format))}
                  >
                    <Copy />
                  </Button>
                </div>
              </Field>
            ))}
            <FieldDescription>Slack's RSS app posts each update to a channel.</FieldDescription>
          </div>
        ) : (
          <Field>
            <FieldLabel htmlFor="subscribe-address">{kind === "email" ? "Email address" : "Webhook URL"}</FieldLabel>
            <DialogField name={kind === "email" ? "email" : "webhookUrl"}>
              {(error) => (
                <Input
                  id="subscribe-address"
                  type={kind === "email" ? "email" : "url"}
                  value={address}
                  onChange={(event) => setAddress(event.target.value)}
                  placeholder={kind === "email" ? "you@example.com" : "https://hooks.example.com/status"}
                  autoComplete={kind === "email" ? "email" : "off"}
                  aria-invalid={Boolean(error) || undefined}
                />
              )}
            </DialogField>
            <FieldDescription>
              {preview
                ? "Subscribing opens once the page is published."
                : kind === "email"
                  ? "We send a link to confirm; nothing else until you do."
                  : "It is confirmed once it answers a test delivery with 2xx."}
            </FieldDescription>
          </Field>
        )}
      </FormDialog>
    </>
  );
}
