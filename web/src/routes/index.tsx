import { createFileRoute, redirect } from "@tanstack/react-router";
import { meQuery } from "#/api/queries";
import { Landing } from "#/components/site/landing";
import { SiteShell } from "#/components/site/shell";
import siteCss from "#/components/site/site.css?url";
import { landing } from "#/lib/session";
import { knownSignedOut, seo, siteQuery } from "#/lib/site";

const TITLE = "ferricheck · Monitoring your coding agent can operate";
const DESCRIPTION =
  "Synthetic monitoring, on-call and status pages that your coding agent operates end to end: it writes the check, runs it in a real browser on our runners or inside your network, and works the incident.";

/**
 * Someone signed in goes where signing in would take them. Anyone else
 * gets the landing page where this server serves the public site, and the
 * sign-in page where it does not.
 */
export const Route = createFileRoute("/")({
  beforeLoad: async ({ context }) => {
    const site = await context.queryClient.ensureQueryData(siteQuery);
    const me =
      site.enabled && knownSignedOut() ? null : await context.queryClient.ensureQueryData(meQuery).catch(() => null);
    if (me) throw redirect({ to: landing(me) });
    if (!site.enabled) throw redirect({ to: "/login" });
    return { site };
  },
  loader: ({ context }) => context.site,
  head: ({ loaderData }) => {
    const head = seo(loaderData, { title: TITLE, description: DESCRIPTION, path: "/" });
    return {
      ...head,
      links: [...head.links, { rel: "stylesheet", href: siteCss }],
      scripts: [
        {
          type: "application/ld+json",
          children: JSON.stringify({
            "@context": "https://schema.org",
            "@type": "SoftwareApplication",
            name: "ferricheck",
            applicationCategory: "DeveloperApplication",
            operatingSystem: "Web, macOS, Linux",
            description: DESCRIPTION,
            url: `${loaderData?.origin ?? ""}/`,
            image: `${loaderData?.origin ?? ""}/site/og.png`,
            featureList: [
              "HTTP, multistep API, heartbeat, browser, performance, accessibility, TCP, DNS and SSL certificate checks",
              "Browser checks in Chromium, Firefox, WebKit and Lightpanda",
              "Private locations and tunnels into private networks",
              "Alert routes, escalation policies and on-call schedules",
              "Incidents, postmortems and public status pages",
              "Test suites on hosted workers with flaky test detection",
              "Hosted browser sessions over CDP and MCP",
              "An MCP server, a CLI and a REST API",
            ],
          }),
        },
      ],
    };
  },
  component: Home,
});

function Home() {
  const site = Route.useLoaderData();
  return (
    <SiteShell>
      <Landing origin={site.origin} />
    </SiteShell>
  );
}
