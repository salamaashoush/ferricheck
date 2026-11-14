import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { ArrowRight } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, projectsQuery, suitesQuery, trustPoliciesQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { DocsLink } from "#/components/app/docs-link";
import { ActionError, InlineAlert } from "#/components/app/inline-alert";
import { SecretReveal } from "#/components/app/secret-reveal";
import { Spinner } from "#/components/ui/spinner";
import { useAction } from "#/hooks/use-action";
import { FERRIDRIVER_INSTALL } from "#/lib/ferridriver";
import { Page, PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, StatusDot } from "#/components/app/status";
import { suiteStatus } from "#/components/app/suites";
import { Button } from "#/components/ui/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { suiteRunName } from "#/lib/suites";

export const Route = createFileRoute("/_app/$org/$project/suites/setup")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(trustPoliciesQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]),
  staticData: { crumb: "Set up CI" },
  pendingComponent: () => <PageSkeleton template="form" />,
  component: SetUpCi,
});

type Provider = "github" | "gitlab" | "buildkite";

const PROVIDERS: { value: Provider; label: string; file: string }[] = [
  { value: "github", label: "GitHub Actions", file: ".github/workflows/e2e.yml" },
  { value: "gitlab", label: "GitLab CI", file: ".gitlab-ci.yml" },
  { value: "buildkite", label: "Buildkite", file: ".buildkite/pipeline.yml" },
];

/**
 * A job running the suite in its directory, authenticated by OIDC when a
 * policy trusts the provider. It installs the ferricheck CLI from this
 * server, at the version it runs, and the ferridriver release it is built
 * against, which lists the suite.
 */
function job(
  provider: Provider,
  { url, org, project, oidc }: { url: string; org: string; project: string; oidc: boolean },
) {
  const key = oidc ? "" : "\n    FERRICHECK_API_KEY: ${{ secrets.FERRICHECK_API_KEY }}";
  const install = [`curl -fsSL ${url}/install.sh | sh`, FERRIDRIVER_INSTALL];
  const path = 'export PATH="$HOME/.local/bin:$PATH"';
  switch (provider) {
    case "github":
      return `on: [push, pull_request]
jobs:
  e2e:
    runs-on: ubuntu-latest
    permissions:
      contents: read${oidc ? "\n      id-token: write" : ""}
      statuses: write
      pull-requests: write
    env:
      FERRICHECK_URL: ${url}
      FERRICHECK_ORG: ${org}
      FERRICHECK_PROJECT: ${project}${key.replace("\n    ", "\n      ")}
      GITHUB_TOKEN: \${{ github.token }}
    steps:
      - uses: actions/checkout@v4
      - run: ${install[0]}
      - run: ${install[1]}
      - run: echo "$HOME/.local/bin" >> "$GITHUB_PATH"
      - run: npm ci
      - run: ferricheck run --github-status --pr-comment --reporter junit=results.xml`;
    case "gitlab":
      return `e2e:${oidc ? `\n  id_tokens:\n    FERRICHECK_ID_TOKEN:\n      aud: ${url}` : ""}
  variables:
    FERRICHECK_URL: ${url}
    FERRICHECK_ORG: ${org}
    FERRICHECK_PROJECT: ${project}
  script:
    - ${install[0]}
    - ${install[1]}
    - ${path}
    - npm ci
    - ferricheck run --reporter junit=results.xml
  artifacts:
    reports:
      junit: results.xml`;
    case "buildkite":
      return `steps:
  - label: e2e
    env:
      FERRICHECK_URL: ${url}
      FERRICHECK_ORG: ${org}
      FERRICHECK_PROJECT: ${project}
    commands:
      - ${install[0]}
      - ${install[1]}
      - ${path}
      - npm ci
      - ferricheck run --reporter junit=results.xml`;
  }
}

function SetUpCi() {
  const { org, project } = Route.useParams();
  const { data: policies } = useSuspenseQuery(trustPoliciesQuery(org, project));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const suites = useQuery({ ...suitesQuery(org, project, {}), refetchInterval: 5000 });
  const here = projects.find((p) => p.slug === project);
  const canTrust = here?.can.includes("project.edit") ?? false;
  const url = typeof window === "undefined" ? "https://ferricheck.example.com" : window.location.origin;
  const trusted = new Set(policies.policies.filter((policy) => policy.enabled).map((policy) => policy.provider));
  const first = suites.data?.find((suite) => suite.latestRun) ?? suites.data?.[0];
  const keyName = `${here?.name ?? project} CI`;
  const mint = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/api-keys", {
          params: { path: { org, project: here?.id ?? project } },
          body: { name: keyName, role: "member", expiresAt: null },
        }),
      ),
    {
      invalidates: [
        [...keys.org(org), "api-keys"],
        [...keys.org(org), "projects"],
      ],
      inline: true,
    },
  );
  return (
    <Page>
      <PageHeader
        title="Set up CI"
        description={
          <>
            A suite is a directory of ferridriver tests; ferricheck run ships it to {here?.name ?? "the project"}
            &rsquo;s runners and reports every test here. Its first run makes the suite.{" "}
            <DocsLink to="/docs/automate/ci-without-api-keys">CI without API keys</DocsLink> explains trust policies.
          </>
        }
      />
      <div className="flex flex-col gap-6">
        <SettingsCard
          title="Run it from your terminal"
          description="Try the suite once before CI does: install the CLI, sign it in, then run it in the suite's directory with the ferridriver you write it with."
        >
          <div className="flex flex-col gap-3">
            <CodeBlock language="shell" code={`curl -fsSL ${url}/install.sh | sh`} label="Copy the install command" />
            <CodeBlock
              language="shell"
              code={`ferricheck login --url ${url}\nferricheck run --org ${org} --project ${project}`}
              label="Copy the commands"
            />
          </div>
        </SettingsCard>
        <SettingsCard
          title="Let CI in"
          description="A trust policy lets a pipeline exchange its provider's id token for a short-lived one, so no API key sits in CI. Without one, the job reads an API key."
          hint={
            canTrust
              ? "On GitHub, conditions on repository_id and repository_owner_id survive a rename."
              : "Only project admins add trust policies and keys; ask one for a key for CI."
          }
          actions={
            canTrust && (
              <>
                <Button size="sm" variant="outline" onClick={() => mint.mutate(undefined)} disabled={mint.isPending}>
                  {mint.isPending && <Spinner />}
                  Create API key
                </Button>
                <Button asChild size="sm" variant={policies.policies.length > 0 ? "outline" : "default"}>
                  <Link to="/$org/$project/settings/ci/new" params={{ org, project }}>
                    New trust policy
                  </Link>
                </Button>
              </>
            )
          }
        >
          <ActionError action={mint} title="Key not created" />
          {mint.data && (
            <SecretReveal
              title={`${mint.data.key.name}, for this project alone`}
              value={mint.data.token}
              hint="Copy it now into the CI's secrets as FERRICHECK_API_KEY; it is not shown again."
            />
          )}
          {policies.policies.length === 0 ? (
            <p className="text-muted-foreground">
              No trust policy yet. The jobs below read an API key from the CI's secrets instead.
            </p>
          ) : (
            <ul className="flex flex-col gap-2">
              {policies.policies.map((policy) => (
                <li key={policy.id} className="flex items-baseline gap-3">
                  <Link
                    to="/$org/$project/settings/ci/$policyId"
                    params={{ org, project, policyId: policy.id }}
                    className="font-medium text-link hover:underline"
                  >
                    {policy.name}
                  </Link>
                  <span className="text-muted-foreground">{policy.provider}</span>
                  {!policy.enabled && <span className="type-meta text-faint">Off</span>}
                </li>
              ))}
            </ul>
          )}
        </SettingsCard>
        <SettingsCard
          title="Run the suite"
          description="Add a job to the repository that holds the suite, in its directory. A re-attempt of the build reruns only what failed."
        >
          <Tabs defaultValue="github" className="gap-4">
            <TabsList variant="line" className="-mx-1">
              {PROVIDERS.map((provider) => (
                <TabsTrigger key={provider.value} value={provider.value}>
                  {provider.label}
                </TabsTrigger>
              ))}
            </TabsList>
            {PROVIDERS.map((provider) => (
              <TabsContent key={provider.value} value={provider.value} className="flex flex-col gap-3">
                <p className="type-meta text-muted-foreground">
                  {trusted.has(provider.value)
                    ? `In ${provider.file}, signed in by your trust policy.`
                    : `In ${provider.file}, with the API key in the CI's secrets as FERRICHECK_API_KEY.`}
                </p>
                <CodeBlock
                  code={job(provider.value, { url, org, project, oidc: trusted.has(provider.value) })}
                  label={`Copy the ${provider.label} job`}
                />
              </TabsContent>
            ))}
          </Tabs>
        </SettingsCard>
        <SettingsCard title="First run" description="The suite appears here the moment its first run arrives.">
          {first?.latestRun ? (
            <InlineAlert
              tone="ok"
              title={`${first.name} ran on ${first.latestRun.branch ?? "a branch"}`}
              action={
                <Link
                  to="/$org/$project/suites/$suiteId/runs/$runId"
                  params={{ org, project, suiteId: first.id, runId: first.latestRun.id }}
                  className="inline-flex items-center gap-1 font-medium text-link"
                >
                  Open run <ArrowRight className="size-3.5" />
                </Link>
              }
            >
              <StatusBadge status={suiteStatus(first)} />{" "}
              {suiteRunName({ id: first.latestRun.id, ci: first.latestRun })}
            </InlineAlert>
          ) : (
            <p className="flex items-center gap-2 text-muted-foreground">
              <StatusDot tone="info" /> Waiting for the first run…
            </p>
          )}
        </SettingsCard>
      </div>
    </Page>
  );
}
