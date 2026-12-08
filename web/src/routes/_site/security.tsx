import { createFileRoute, Link } from "@tanstack/react-router";
import { LegalPage } from "#/components/site/legal-page";
import type { LegalSection } from "#/components/site/legal-page";
import { SITE_META } from "#/components/site/meta";
import { C, DocsLink } from "#/components/site/parts";
import { seo } from "#/lib/site";

const PATH = "/security";

export const Route = createFileRoute("/_site/security")({
  loader: ({ context }) => context.site,
  head: ({ loaderData }) => {
    const page = SITE_META[PATH]!;
    return seo(loaderData, { title: page.metaTitle, description: page.description, path: PATH });
  },
  component: SecurityPage,
});

const SECTIONS: LegalSection[] = [
  {
    id: "reporting",
    title: "Reporting a vulnerability",
    body: (
      <>
        <p>
          If you discover a security vulnerability in <strong>ferricheck.com</strong> or in the ferricheck open-source
          codebase, please report it privately through{" "}
          <a
            href="https://github.com/salamaashoush/ferricheck/security/advisories/new"
            target="_blank"
            rel="noreferrer"
          >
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
          <a href="https://github.com/salamaashoush/ferricheck" target="_blank" rel="noreferrer">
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

function SecurityPage() {
  const site = Route.useLoaderData();
  return (
    <LegalPage
      eyebrow="Trust & Security"
      title="Security at ferricheck"
      lede="Sandboxed browser execution, envelope-encrypted secrets, scoped agent governance and private vulnerability reporting."
      updated="December 2026"
      sections={SECTIONS}
      origin={site.origin}
    />
  );
}
