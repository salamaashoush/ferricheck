// Where the end-to-end stack listens. Ports come from the environment so
// stacks running side by side do not collide; the defaults are what
// `just serve` and `just web` use.
export const apiPort = process.env.FERRICHECK_E2E_API_PORT || "8080";
export const webPort = process.env.FERRICHECK_E2E_WEB_PORT || "3000";
/** The mail sink takes SMTP here and lists what it got on the next port. */
export const mailPort = process.env.FERRICHECK_E2E_MAIL_PORT || "2525";

/** The control plane, as the runner and the specs reach it directly. */
export const apiUrl = `http://127.0.0.1:${apiPort}`;
/** What the mail sink received, as JSON (`scripts/mail-sink.ts`). */
export const mailUrl = `http://127.0.0.1:${Number(mailPort) + 1}`;
/** Protocol-level tunnel agents a spec connects (`scripts/tunnel-agent.ts`). */
export const agentUrl = `http://127.0.0.1:${Number(mailPort) + 2}`;
/** The stand-in language model the agent and failure explanations call (`scripts/fake-model.ts`). */
export const modelUrl = `http://127.0.0.1:${Number(mailPort) + 3}`;
/** What the operator does on the control plane's host, such as changing a plan (`scripts/operator.ts`). */
export const operatorUrl = `http://127.0.0.1:${Number(mailPort) + 4}`;
/** The Stripe the control plane bills through (`scripts/fake-stripe.ts`). */
export const stripeUrl = `http://127.0.0.1:${Number(mailPort) + 5}`;
export const STRIPE_WEBHOOK_SECRET = "whsec_e2e";
/** A real SAML identity provider, Keycloak in a container, its admin `admin` and `admin`. */
export const keycloakUrl = `http://127.0.0.1:${Number(mailPort) + 6}`;
/** The Twilio pages are texted and called through (`scripts/fake-twilio.ts`). */
export const twilioUrl = `http://127.0.0.1:${Number(mailPort) + 7}`;
export const TWILIO_AUTH_TOKEN = "twilio_e2e";
/** A Splunk HTTP Event Collector audit destinations deliver to (`scripts/fake-splunk.ts`). */
export const splunkUrl = `http://127.0.0.1:${Number(mailPort) + 8}`;
/** The web app, the origin every spec drives and every cookie belongs to. */
export const webUrl = `http://localhost:${webPort}`;
/**
 * The same build started a second time with the public site on
 * (`FERRICHECK_SITE=true`), against the same control plane. A browser sends
 * `localhost` cookies to every port, so a session made on `webUrl` is a
 * session here too.
 */
export const sitePort = String(Number(webPort) + 100);
export const siteUrl = `http://localhost:${sitePort}`;

/**
 * The database a control plane started here runs on. Deliberately not
 * `DATABASE_URL`, which a developer's `.env` sets for their own server:
 * specs sign up accounts and run checks, so they write only where they
 * are told to.
 */
export const databaseUrl = process.env.FERRICHECK_E2E_DATABASE_URL || undefined;

/** How long the stack's control plane keeps an invitation open. */
export const INVITATION_SECONDS = 60;
