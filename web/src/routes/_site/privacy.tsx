import { createFileRoute, Link } from "@tanstack/react-router";
import { LegalPage } from "#/components/site/legal-page";
import type { LegalSection } from "#/components/site/legal-page";
import { SITE_META } from "#/components/site/meta";
import { C } from "#/components/site/parts";
import { seo } from "#/lib/site";

const PATH = "/privacy";

export const Route = createFileRoute("/_site/privacy")({
  loader: ({ context }) => context.site,
  head: ({ loaderData }) => {
    const page = SITE_META[PATH]!;
    return seo(loaderData, { title: page.metaTitle, description: page.description, path: PATH });
  },
  component: PrivacyPage,
});

const SECTIONS: LegalSection[] = [
  {
    id: "what-we-collect",
    title: "Information we collect",
    body: (
      <>
        <p>
          When you use <strong>ferricheck.com</strong>, we collect only the information needed to authenticate you, run
          your monitoring workloads and bill paid subscriptions:
        </p>
        <ul>
          <li>
            <strong>Account and organization details</strong>: name, email address, password hash or passkey/SSO
            identifiers, organization memberships, roles and notification preferences (including optional phone numbers
            for SMS/voice paging).
          </li>
          <li>
            <strong>Monitoring and operational data</strong>: check configurations, scripts, test suites, SLOs, change
            events, incidents, run results, traces, HAR files, screenshots, videos, session replays and audit log
            entries.
          </li>
          <li>
            <strong>Secrets and browser states</strong>: encrypted with per-organization envelope encryption keys and
            redacted from logs, traces and replays before artifacts leave the runner.
          </li>
          <li>
            <strong>Billing details</strong>: subscription state, plan tier and metered usage totals. Payment card
            numbers are collected and stored directly by <strong>Stripe</strong>, never by ferricheck servers.
          </li>
        </ul>
      </>
    ),
  },
  {
    id: "how-we-use",
    title: "How we use your data",
    body: (
      <>
        <p>We use your information strictly to deliver, secure and improve the Service:</p>
        <ul>
          <li>Scheduling and executing checks, test suites, browser sessions, SLO evaluations and alert deliveries.</li>
          <li>Authenticating sign-ins, API keys, OIDC CI tokens and MCP clients, and preventing abuse.</li>
          <li>
            Generating AI failure explanations or running the built-in agent only when enabled for your organization,
            using either our hosted model provider or the BYOK provider you configure in <C>Settings → AI</C>. We do not
            use your check data or artifacts to train AI models.
          </li>
          <li>Processing invoices and metered billing through Stripe and sending transactional alerts and receipts.</li>
        </ul>
      </>
    ),
  },
  {
    id: "subprocessors",
    title: "Subprocessors and third-party services",
    body: (
      <>
        <p>
          <strong>ferricheck.com</strong> relies on a focused set of infrastructure and service providers to operate the
          hosted platform, including cloud compute and object storage providers, <strong>Stripe</strong> for billing,
          transactional email delivery, optional <strong>Twilio</strong> for SMS and voice paging, and configured AI
          model providers when AI features are invoked.
        </p>
        <p>
          If you self-host ferricheck under <C>FSL-1.1-ALv2</C>, all data remains inside your own infrastructure and no
          telemetry or monitoring data is sent to ferricheck.com.
        </p>
      </>
    ),
  },
  {
    id: "retention",
    title: "Retention and cookies",
    body: (
      <>
        <p>
          Run history, artifacts, videos, session replays and audit logs are retained according to your
          organization&rsquo;s plan and data-control settings (for example, ended browser sessions and their replays are
          purged after 30 days, and run partitions are dropped automatically once they pass retention).
        </p>
        <p>
          We use essential <C>HttpOnly</C> session cookies for authentication and local storage for UI preferences such
          as theme selection. We do not use third-party advertising cookies or cross-site tracking pixels.
        </p>
      </>
    ),
  },
  {
    id: "gdpr-rights",
    title: "GDPR rights, data export and deletion",
    body: (
      <>
        <p>
          Whether you are located in the European Economic Area, the UK, California or elsewhere, you have the right to
          access, correct, export and delete your personal data:
        </p>
        <ul>
          <li>
            <strong>Self-service data export</strong>: organization administrators can export organization records and
            audit logs directly from Data controls or the REST API.
          </li>
          <li>
            <strong>Account and organization deletion</strong>: you can delete projects, organizations or your account
            at any time. Deleting an organization cancels any active Stripe subscription immediately and queues full
            purging of its database records and stored artifacts.
          </li>
          <li>
            <strong>Security and privacy inquiries</strong>: for privacy requests or data-processing questions, see our{" "}
            <Link to="/security">Security</Link> page or contact us through the repository&rsquo;s security channel.
          </li>
        </ul>
      </>
    ),
  },
];

function PrivacyPage() {
  const site = Route.useLoaderData();
  return (
    <LegalPage
      eyebrow="Privacy"
      title="Privacy Policy"
      lede="How ferricheck.com handles account data, monitoring artifacts, Stripe billing and GDPR data export and deletion."
      updated="December 2026"
      sections={SECTIONS}
      origin={site.origin}
    />
  );
}
