import { createFileRoute, Link } from "@tanstack/react-router";
import { LegalPage } from "#/components/site/legal-page";
import type { LegalSection } from "#/components/site/legal-page";
import { SITE_META } from "#/components/site/meta";
import { C } from "#/components/site/parts";
import { seo } from "#/lib/site";

const PATH = "/terms";

export const Route = createFileRoute("/_site/terms")({
  loader: ({ context }) => context.site,
  head: ({ loaderData }) => {
    const page = SITE_META[PATH]!;
    return seo(loaderData, { title: page.metaTitle, description: page.description, path: PATH });
  },
  component: TermsPage,
});

const SECTIONS: LegalSection[] = [
  {
    id: "service",
    title: "The hosted service and self-hosted software",
    body: (
      <>
        <p>
          These Terms of Service govern your use of the hosted ferricheck cloud service at{" "}
          <strong>ferricheck.com</strong> (the &ldquo;Service&rdquo;). By creating an account or accessing the Service,
          you agree to these terms on behalf of yourself and any organization you administer.
        </p>
        <p>
          ferricheck&rsquo;s source code is published under the{" "}
          <a href="https://github.com/salamaashoush/ferricheck/blob/main/LICENSE" target="_blank" rel="noreferrer">
            Functional Source License, Version 1.1, Apache 2.0 Future License (FSL-1.1-ALv2)
          </a>
          . Self-hosted installations run under that license, which grants broad internal and commercial use rights
          while restricting competing hosted offerings until each version converts to Apache-2.0 two years after
          release.
        </p>
      </>
    ),
  },
  {
    id: "accounts",
    title: "Accounts, organizations and access",
    body: (
      <>
        <p>
          You are responsible for safeguarding your account credentials, passkeys, API keys, runner location keys,
          tunnel keys and OAuth tokens connected to <C>/mcp</C>. Organization owners control membership, roles, custom
          scopes, SSO/SCIM provisioning and billing settings for their organization.
        </p>
        <p>
          You must provide accurate account information and keep at least one verified email address on file for billing
          and security notices.
        </p>
      </>
    ),
  },
  {
    id: "acceptable-use",
    title: "Acceptable use",
    body: (
      <>
        <p>
          ferricheck runs synthetic checks, test suites and remote browsers against endpoints you configure. You may
          only target systems, domains, APIs and applications that you own or have explicit authorization to test.
        </p>
        <ul>
          <li>
            Do not use public runners or hosted browser sessions for denial-of-service traffic, credential stuffing,
            unauthorized vulnerability scanning, cryptocurrency mining or unlawful scraping.
          </li>
          <li>
            Do not attempt to bypass runner sandboxes, egress filters, rate limits or tenant isolation boundaries.
          </li>
          <li>
            We may throttle or suspend checks, sessions or organizations that endanger platform stability, abuse
            third-party targets or violate applicable law.
          </li>
        </ul>
      </>
    ),
  },
  {
    id: "billing",
    title: "Plans, Stripe billing and spend limits",
    body: (
      <>
        <p>
          Hosted plans on <strong>ferricheck.com</strong> include a Free tier and paid subscriptions billed through{" "}
          <strong>Stripe</strong>. Paid plans carry a flat monthly subscription plus metered overages for browser
          minutes used on hosted locations and built-in agent model usage beyond the included monthly credit, at the
          rates published on <Link to="/pricing">Pricing</Link>.
        </p>
        <p>
          Checks that do not launch a browser and all workloads executed on your own private runners are never metered.
          Organization owners can configure a monthly spend limit, switch plans, or cancel at any time in organization
          billing settings. Cancellations take effect at the end of the current billing period; deleting an organization
          cancels its Stripe subscription immediately and settles usage recorded up to the last closed hour.
        </p>
      </>
    ),
  },
  {
    id: "data-and-privacy",
    title: "Your data, artifacts and privacy",
    body: (
      <>
        <p>
          You retain ownership of all check definitions, scripts, test suites, variables, secrets, run logs, traces,
          screenshots, videos and status page content you submit to or generate on the Service. We process that data
          solely to operate, secure and support the Service in accordance with our{" "}
          <Link to="/privacy">Privacy Policy</Link>.
        </p>
        <p>
          You can export your organization&rsquo;s data or delete projects and organizations at any time from settings
          or the REST API.
        </p>
      </>
    ),
  },
  {
    id: "availability",
    title: "Availability, changes and liability",
    body: (
      <>
        <p>
          We work to keep <strong>ferricheck.com</strong> reliable and transparent, and provide unjudged-run handling so
          platform hiccups never trigger false incidents. Unless covered by a separate written Enterprise agreement, the
          Service is provided &ldquo;as is&rdquo; without warranties of uninterrupted availability, and our aggregate
          liability for any claim is limited to the fees you paid to us in the twelve months preceding the claim.
        </p>
        <p>
          We may update these terms as the Service evolves. Material changes will be announced via the web app or email
          before they take effect.
        </p>
      </>
    ),
  },
];

function TermsPage() {
  const site = Route.useLoaderData();
  return (
    <LegalPage
      eyebrow="Legal"
      title="Terms of Service"
      lede="Clear terms for using ferricheck.com, alongside the FSL-1.1-ALv2 license for self-hosted deployments."
      updated="December 2026"
      sections={SECTIONS}
      origin={site.origin}
    />
  );
}
