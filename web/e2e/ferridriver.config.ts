import {
  agentUrl,
  apiPort,
  apiUrl,
  databaseUrl,
  mailPort,
  mailUrl,
  modelUrl,
  operatorUrl,
  sitePort,
  siteUrl,
  webPort,
  webUrl,
  INVITATION_SECONDS,
} from "./stack";

// Servers already answering are reused; otherwise both are started here.
// Only the control plane needs a database, and it gets one only when it is
// named: a run without FERRICHECK_E2E_DATABASE_URL and no control plane
// already up fails here, before anything is written anywhere.
const controlPlane = databaseUrl
  ? "cargo run -q -p ferricheck -- serve --embedded-runner"
  : `echo "no control plane answers on ${apiUrl}, and FERRICHECK_E2E_DATABASE_URL does not name a database to start one on" >&2; exit 1`;

export default {
  test: {
    baseUrl: webUrl,
    webServer: [
      {
        // Started before the control plane, which sends its email here.
        name: "mail",
        command: `bun scripts/mail-sink.ts ${mailPort} ${Number(mailPort) + 1}`,
        cwd: "..",
        url: `${mailUrl}/messages`,
        reuseExistingServer: true,
        timeout: 30000,
      },
      {
        name: "tunnel agents",
        command: `bun scripts/tunnel-agent.ts ${Number(mailPort) + 2}`,
        cwd: "..",
        url: `${agentUrl}/health`,
        reuseExistingServer: true,
        timeout: 30000,
      },
      {
        // Started before the control plane, which writes AI drafts with it.
        name: "model",
        command: `bun scripts/fake-model.ts ${Number(mailPort) + 3}`,
        cwd: "..",
        url: `${modelUrl}/health`,
        reuseExistingServer: true,
        timeout: 30000,
      },
      {
        name: "operator",
        command: `bun scripts/operator.ts ${Number(mailPort) + 4}`,
        cwd: "..",
        url: `${operatorUrl}/health`,
        reuseExistingServer: true,
        timeout: 30000,
        env: { DATABASE_URL: databaseUrl ?? "" },
      },
      {
        name: "control plane",
        command: controlPlane,
        cwd: "../..",
        url: `${apiUrl}/readyz`,
        reuseExistingServer: true,
        timeout: 600000,
        env: {
          DATABASE_URL: databaseUrl ?? "",
          // The schema is new on a fresh database, so queries are checked
          // against the committed query data rather than the database.
          SQLX_OFFLINE: "true",
          FERRICHECK_BIND: `127.0.0.1:${apiPort}`,
          // A fixed key for this throwaway stack only.
          FERRICHECK_SECRET_KEY: "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
          FERRICHECK_PUBLIC_URL: webUrl,
          FERRICHECK_SMTP_URL: `smtp://127.0.0.1:${mailPort}`,
          FERRICHECK_ALLOW_PRIVATE_EGRESS: "true",
          // Every spec signs up from the same address.
          FERRICHECK_AUTH_ATTEMPTS: "100000",
          // Long enough for every spec to accept the invitations it sends,
          // short enough for invitations.test.ts to see one really expire.
          FERRICHECK_INVITATION_SECONDS: String(INVITATION_SECONDS),
          ANTHROPIC_API_KEY: "e2e",
          FERRICHECK_AI_URL: modelUrl,
        },
      },
      {
        // The production build, not `vite dev`: what ships, and no route
        // compiling on first request while a spec is already waiting on it.
        name: "web",
        command: "bun run build && bun run start",
        cwd: "..",
        url: `${webUrl}/login`,
        reuseExistingServer: true,
        timeout: 300000,
        // The public URL tells the app's own address from a status page's
        // custom domain.
        env: { PORT: webPort, FERRICHECK_API_URL: apiUrl, FERRICHECK_PUBLIC_URL: webUrl },
      },
      {
        // The build the server above made, with the public site on, for
        // site.test.ts; every other spec runs against the server without it.
        name: "site",
        command: "bun run start",
        cwd: "..",
        url: `${siteUrl}/robots.txt`,
        reuseExistingServer: true,
        timeout: 60000,
        env: { PORT: sitePort, FERRICHECK_API_URL: apiUrl, FERRICHECK_PUBLIC_URL: siteUrl, FERRICHECK_SITE: "true" },
      },
    ],
  },
};
