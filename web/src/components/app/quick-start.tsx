import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useId, useState } from "react";
import type { ReactNode } from "react";
import { Link } from "@tanstack/react-router";
import { ArrowRight } from "lucide-react";
import { toast } from "sonner";
import { api, errorMessage, unwrap } from "#/api/client";
import { keys, projectLocationsQuery } from "#/api/queries";
import { InlineAlert } from "#/components/app/inline-alert";
import { Checkbox } from "#/components/ui/checkbox";
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput } from "#/components/ui/input-group";
import { Spinner } from "#/components/ui/spinner";

/**
 * One field from nothing to monitored: an uptime check on the URL every
 * five minutes, and (optionally) a Web Vitals check every hour. It stays on
 * the page, where the setup guide shows the first run arriving.
 */
export function QuickStart({ org, project }: { org: string; project: string }) {
  const queryClient = useQueryClient();
  const { data: locations } = useSuspenseQuery(projectLocationsQuery(org, project));
  const vitalsId = useId();
  const [url, setUrl] = useState("");
  const [vitals, setVitals] = useState(true);
  const [error, setError] = useState<ReactNode>();
  const [busy, setBusy] = useState(false);
  const location = locations.find((l) => l.status === "online") ?? locations[0];

  const start = async () => {
    setError(undefined);
    let target: URL;
    try {
      target = new URL(/^https?:\/\//.test(url) ? url : `https://${url}`);
    } catch {
      setError("That does not look like a web address.");
      return;
    }
    if (!location) {
      setError(
        <>
          No location can run this project&rsquo;s checks yet; add a private location under{" "}
          <Link to="/$org/$project/locations" params={{ org, project }} className="text-link hover:underline">
            Locations
          </Link>
          .
        </>,
      );
      return;
    }
    setBusy(true);
    try {
      const common = { locations: [location.id], enabled: true };
      await unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/checks", {
          params: { path: { org, project } },
          body: { ...common, name: target.host, kind: "http", config: { url: target.href }, intervalSeconds: 300 },
        }),
      );
      if (vitals) {
        await unwrap(
          api.POST("/api/v1/orgs/{org}/projects/{project}/checks", {
            params: { path: { org, project } },
            body: {
              ...common,
              name: `${target.host} speed`,
              kind: "performance",
              config: { url: target.href },
              intervalSeconds: 3600,
            },
          }),
        ).catch((cause: unknown) =>
          // The uptime check stands on its own; say why its companion did not.
          toast.warning(`Web Vitals check not created: ${errorMessage(cause)}`),
        );
      }
      setUrl("");
      await queryClient.invalidateQueries({ queryKey: keys.org(org) });
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form
      method="post"
      className="flex w-full max-w-[42rem] flex-col gap-3"
      onSubmit={(event) => {
        event.preventDefault();
        void start();
      }}
    >
      <InputGroup>
        <InputGroupInput
          placeholder="www.example.com"
          value={url}
          onChange={(e) => setUrl(e.target.value)}
          aria-label="Address to monitor"
          autoFocus
        />
        <InputGroupAddon align="inline-end">
          <InputGroupButton type="submit" variant="default" disabled={!url.trim() || busy}>
            {busy ? <Spinner /> : <ArrowRight />}
            Monitor
          </InputGroupButton>
        </InputGroupAddon>
      </InputGroup>
      <label htmlFor={vitalsId} className="flex items-center gap-2 text-muted-foreground">
        <Checkbox id={vitalsId} checked={vitals} onCheckedChange={(on) => setVitals(on === true)} />
        Also track its Core Web Vitals every hour
      </label>
      {error && (
        <InlineAlert tone="bad" title="Not monitored yet" className="text-left">
          {error}
        </InlineAlert>
      )}
    </form>
  );
}
