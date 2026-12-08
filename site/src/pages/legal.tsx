import { LegalPage } from "#/components/legal-page";
import type { LegalSection } from "#/components/legal-page";
import { C, DocsLink } from "#/components/parts";
import { Link } from "#/lib/router";
import { GITHUB_URL } from "#/lib/urls";

const TERMS_SECTIONS: LegalSection[] = [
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
          <a href={`${GITHUB_URL}/blob/main/LICENSE`} target="_blank" rel="noreferrer">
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

const PRIVACY_SECTIONS: LegalSection[] = [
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

const SECURITY_SECTIONS: LegalSection[] = [
  {
    id: "reporting",
    title: "Reporting a vulnerability",
    body: (
      <>
        <p>
          If you discover a security vulnerability in <strong>ferricheck.com</strong> or in the ferricheck open-source
          codebase, please report it privately through{" "}
          <a href={`${GITHUB_URL}/security/advisories/new`} target="_blank" rel="noreferrer">
            GitHub Private Vulnerability Reporting
          </a>
          .
        </p>
        <p>
          Please do not open public GitHub issues for undisclosed vulnerabilities. Include reproduction steps, affected
          components and any proof-of-concept details so we can validate, patch and coordinate disclosure quickly.
        </p>
      </>
    ),
  },
  {
    id: "isolation",
    title: "Runner sandboxing and egress controls",
    body: (
      <>
        <p>
          Browser checks, test suite units and remote browser sessions execute inside isolated sandboxes (per-job
          containers on Docker or gVisor/Kata pods with strict <C>NetworkPolicy</C> on Kubernetes) with non-root
          execution, dropped Linux capabilities, read-only root filesystems and bounded CPU, memory and disk quotas.
        </p>
        <p>
          Outbound control-plane requests and tenant webhooks enforce granular SSRF egress controls that block private
          networks and cloud instance metadata endpoints (<C>169.254.169.254</C>, <C>169.254.170.2</C>,{" "}
          <C>100.100.100.200</C>, <C>fd00:ec2::254</C>) by default. Private networks are reached only via your own{" "}
          <DocsLink path="/docs/monitor/private-locations">private locations</DocsLink> or allowlisted outbound{" "}
          <DocsLink path="/docs/monitor/tunnels">tunnels</DocsLink>.
        </p>
      </>
    ),
  },
  {
    id: "encryption",
    title: "Envelope encryption and secret redaction",
    body: (
      <>
        <p>
          Organization secrets, browser storage states, persistent profiles, AI provider keys, Ed25519 Web Bot Auth
          signing keys and integration credentials are protected with envelope encryption: a per-organization data key
          wrapped by the operator key (<C>FERRICHECK_SECRET_KEY</C>), with zero-downtime key rotation via{" "}
          <C>FERRICHECK_SECRET_KEYS_PREVIOUS</C>.
        </p>
        <p>
          Secret values are decrypted only inside the runner executing the check, never exposed to MCP clients or AI
          models, and automatically redacted from traces, HAR logs, console output and session replays before upload.
        </p>
      </>
    ),
  },
  {
    id: "access-control",
    title: "Authentication, RBAC and agent governance",
    body: (
      <>
        <p>
          ferricheck supports passkeys (WebAuthn), TOTP two-factor authentication with recovery codes, OAuth sign-in,
          Enterprise SSO over OpenID Connect and SAML 2.0, SCIM directory provisioning, IP network allowlists and custom
          RBAC roles.
        </p>
        <p>
          CI pipelines can authenticate without long-lived secrets via OIDC trust policies (GitHub Actions, GitLab CI,
          Buildkite). Coding agents connecting over <C>/mcp</C> operate strictly within OAuth-granted scopes and require
          explicit human confirmation before destructive actions. Outbound synthetic HTTP checks can authenticate to
          your WAF or CDN using cryptographic{" "}
          <DocsLink path="/docs/administer/web-bot-auth">RFC 9421 Web Bot Auth</DocsLink> signatures.
        </p>
      </>
    ),
  },
  {
    id: "audit-and-compliance",
    title: "Audit logging and self-hosted transparency",
    body: (
      <>
        <p>
          Every administrative, authentication, billing, secret, session and agent action is recorded in the
          organization&rsquo;s immutable audit log and can be streamed continuously to Amazon S3, Splunk, Datadog,
          Elasticsearch or signed HTTPS webhooks.
        </p>
        <p>
          Because ferricheck is source-available under <C>FSL-1.1-ALv2</C> on{" "}
          <a href={GITHUB_URL} target="_blank" rel="noreferrer">
            GitHub
          </a>
          , security teams can inspect the control plane, runner sandbox and web app directly or self-host the entire
          stack inside their own VPC. See our <Link to="/privacy">Privacy Policy</Link> and{" "}
          <Link to="/terms">Terms of Service</Link> for data governance details.
        </p>
      </>
    ),
  },
];

export function TermsPage({ origin }: { origin: string }) {
  return (
    <LegalPage
      eyebrow="Legal"
      title="Terms of Service"
      lede="Clear terms for using ferricheck.com, alongside the FSL-1.1-ALv2 license for self-hosted deployments."
      updated="December 2026"
      sections={TERMS_SECTIONS}
      origin={origin}
    />
  );
}

export function PrivacyPage({ origin }: { origin: string }) {
  return (
    <LegalPage
      eyebrow="Privacy"
      title="Privacy Policy"
      lede="How ferricheck.com handles account data, monitoring artifacts, Stripe billing and GDPR data export and deletion."
      updated="December 2026"
      sections={PRIVACY_SECTIONS}
      origin={origin}
    />
  );
}

export function SecurityPage({ origin }: { origin: string }) {
  return (
    <LegalPage
      eyebrow="Trust & Security"
      title="Security at ferricheck"
      lede="Sandboxed browser execution, envelope-encrypted secrets, scoped agent governance and private vulnerability reporting."
      updated="December 2026"
      sections={SECURITY_SECTIONS}
      origin={origin}
    />
  );
}
