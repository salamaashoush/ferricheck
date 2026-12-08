import { ArrowRight, ArrowUpRight, Check } from "lucide-react";
import { useEffect, useId, useState } from "react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { Closing } from "#/components/landing";
import { DocsLink, MoreLink, Section, SectionHeading } from "#/components/parts";
import { PlanComparison } from "#/components/plan-comparison";
import { Button } from "#/components/ui/button";
import { Slider } from "#/components/ui/slider";
import {
  FALLBACK_CATALOGUE,
  agentRate,
  amount,
  count,
  everyRun,
  fetchPublicPlans,
  minuteRate,
  money,
  overageMinor,
} from "#/lib/plans";
import type { PlanCatalogue, PlanEntry } from "#/lib/plans";
import { Link } from "#/lib/router";
import { GITHUB_URL, appUrl } from "#/lib/urls";

/** Minutes in the 30-day month every estimate on this page is for. */
const MONTH_MINUTES = 30 * 24 * 60;

function every(seconds: number): string {
  if (seconds < 60) return `${seconds} seconds`;
  if (seconds < 3600) return seconds === 60 ? "minute" : `${count(seconds / 60)} minutes`;
  return seconds === 3600 ? "hour" : `${count(seconds / 3600)} hours`;
}

/** What a plan holds, each line read from its limits and prices. */
function holds(plan: PlanEntry): string[] {
  const limits = plan.limits;
  const minutes = plan.price
    ? `${count(plan.price.includedMinutes)} browser minutes a ${plan.price.interval}, then ${minuteRate(plan.price)} a minute`
    : plan.browserMinutes != null
      ? `${count(plan.browserMinutes)} browser minutes a month`
      : plan.assigned
        ? "Browser minutes by agreement"
        : null;
  return [
    ...(minutes ? [minutes] : []),
    `${count(limits.maxChecks)} checks, ${count(limits.maxBrowserChecks)} of them in a browser`,
    `Checks as often as every ${every(limits.minIntervalSeconds)}`,
    `${count(limits.maxConcurrentJobs)} jobs at once at each of our locations, ${count(limits.maxConcurrentBrowserJobs)} of them in a browser`,
    `${count(limits.maxSessions)} browser sessions at once`,
    `${count(limits.maxMembers)} members`,
    `${count(limits.retentionDays)} days of run history, ${everyRun(limits)}`,
    `${count(limits.aiMonthlyCalls)} AI failure explanations a month`,
    `${money(limits.agentMonthlyCents, "usd")} of agent credit a month`,
  ];
}

const AUDIENCE: Record<PlanEntry["id"], string> = {
  free: "For a first monitor and for trying every part of the product.",
  pro: "For a product in production and the person on call for it.",
  team: "For a team with a test suite, agents and several services.",
  enterprise: "For an organization with its own terms, volume and review.",
};

function PlanCta({ plan, catalogue }: { plan: PlanEntry; catalogue: PlanCatalogue }) {
  if (plan.assigned)
    return catalogue.contact ? (
      <Button variant="outline" size="lg" className="w-full" asChild>
        <a href={catalogue.contact}>Talk to us</a>
      </Button>
    ) : (
      <Button variant="outline" size="lg" className="w-full" asChild>
        <Link to="/self-hosting">Self-host free</Link>
      </Button>
    );
  const trial = plan.price && catalogue.trialDays > 0;
  const href = plan.id === "free" ? appUrl("/signup") : appUrl(`/signup?plan=${plan.id}`);
  return (
    <Button
      variant={plan.id === "pro" || !catalogue.billing ? "default" : "outline"}
      size="lg"
      className="w-full"
      asChild
    >
      <a href={href}>{trial ? `Start ${catalogue.trialDays}-day trial` : "Start free"}</a>
    </Button>
  );
}

function PlanCards({ catalogue }: { catalogue: PlanCatalogue }) {
  return (
    <Section labelledBy="plans">
      <h2 id="plans" className="sr-only">
        Plans
      </h2>
      <ul className="grid sm:grid-cols-2 lg:grid-cols-4">
        {catalogue.plans.map((plan, index) => (
          <li
            key={plan.id}
            className={cn(
              "site-pad flex flex-col gap-6 border-t py-8 first:border-t-0 sm:[&:nth-child(-n+2)]:border-t-0 lg:border-t-0 lg:px-7",
              index % 2 === 1 && "sm:border-l",
              index > 0 && "lg:border-l",
            )}
          >
            <div className="flex flex-col gap-2">
              <h3 className="site-h3">{plan.name}</h3>
              <p className="flex min-h-12 items-baseline gap-1.5">
                {plan.price ? (
                  <>
                    <span className="text-[2.5rem] leading-none font-semibold tracking-[-0.04em] tabular-nums">
                      {money(plan.price.baseMinor, plan.price.currency)}
                    </span>
                    <span className="text-sm text-muted-foreground">a {plan.price.interval}</span>
                  </>
                ) : plan.assigned ? (
                  <span className="text-[1.75rem] leading-10 font-semibold tracking-[-0.03em]">By agreement</span>
                ) : catalogue.billing ? (
                  <span className="text-[2.5rem] leading-none font-semibold tracking-[-0.04em] tabular-nums">
                    {money(0, "usd")}
                  </span>
                ) : null}
              </p>
              <p className="site-copy text-sm leading-6">{AUDIENCE[plan.id]}</p>
            </div>
            <PlanCta plan={plan} catalogue={catalogue} />
            <ul className="flex flex-col gap-2.5 text-sm leading-5">
              {holds(plan).map((line) => (
                <li key={line} className="flex gap-2.5">
                  <Check aria-hidden className="mt-0.5 size-4 shrink-0 text-faint" />
                  <span>{line}</span>
                </li>
              ))}
            </ul>
          </li>
        ))}
      </ul>
      <p className="site-pad border-t py-4 text-sm text-muted-foreground">
        {catalogue.billing ? (
          <>
            Every plan has every kind of check, incidents, on-call, status pages, the CLI and the MCP server.
            {catalogue.trialDays > 0 &&
              ` Pro and Team start with a ${catalogue.trialDays}-day trial that includes the plan's browser minutes: a card starts it and nothing is charged until it ends.`}{" "}
            Billed through Stripe.
          </>
        ) : (
          "Self-hosted installs run unrestricted under FSL-1.1-ALv2 with no plan limits or browser-minute metering unless FERRICHECK_EDITION=cloud."
        )}
      </p>
    </Section>
  );
}

type Example = { title: string; lines: [what: string, value: string][]; minutes: number; plan: PlanEntry["id"] };

const EXAMPLES: Example[] = [
  {
    title: "A checkout journey, every 5 minutes from 2 locations",
    lines: [
      ["One run holds a browser for", "12 s"],
      ["Runs a day, both locations", "576"],
      ["Over a 30-day month", "17,280 runs"],
    ],
    minutes: (12 * 576 * 30) / 60,
    plan: "pro",
  },
  {
    title: "A suite of 120 tests on every push, 40 pushes a day",
    lines: [
      ["Its units hold browsers for", "10 min a run"],
      ["Runs a day", "40"],
      ["Over a 30-day month", "1,200 runs"],
    ],
    minutes: 10 * 40 * 30,
    plan: "team",
  },
];

function Ledger({ example, catalogue }: { example: Example; catalogue: PlanCatalogue }) {
  const plan = catalogue.plans.find((entry) => entry.id === example.plan);
  const price = plan?.price;
  const rows: [string, string][] = [...example.lines, ["Browser minutes", count(example.minutes)]];
  return (
    <div role="group" aria-label={example.title} className="flex flex-col rounded-xl border bg-background">
      <p className="border-b px-5 py-3.5 text-sm font-medium">{example.title}</p>
      <dl className="flex flex-col px-5 py-2 font-mono text-[0.8125rem] leading-6">
        {rows.map(([what, value], index) => (
          <div
            key={what}
            className={cn(
              "flex justify-between gap-6 py-1",
              index === rows.length - 1 && "mt-1 border-t pt-2 text-foreground",
            )}
          >
            <dt className="text-muted-foreground">{what}</dt>
            <dd className="tabular-nums">{value}</dd>
          </div>
        ))}
      </dl>
      {plan && price && (
        <dl className="flex flex-col border-t bg-sunken/60 px-5 py-3 font-mono text-[0.8125rem] leading-6">
          <div className="flex justify-between gap-6">
            <dt className="text-muted-foreground">
              {plan.name}, {count(price.includedMinutes)} included
            </dt>
            <dd className="tabular-nums">{amount(price.baseMinor, price.currency)}</dd>
          </div>
          <div className="flex justify-between gap-6">
            <dt className="text-muted-foreground">
              {count(Math.max(0, example.minutes - price.includedMinutes))} more at {minuteRate(price)}
            </dt>
            <dd className="tabular-nums">{amount(overageMinor(price, example.minutes), price.currency)}</dd>
          </div>
          <div className="mt-1 flex justify-between gap-6 border-t pt-2 font-medium">
            <dt>A month</dt>
            <dd className="tabular-nums">
              {amount(price.baseMinor + overageMinor(price, example.minutes), price.currency)}
            </dd>
          </div>
        </dl>
      )}
    </div>
  );
}

function BrowserMinute({ catalogue }: { catalogue: PlanCatalogue }) {
  return (
    <Section labelledBy="browser-minute">
      <div className="grid lg:grid-cols-[minmax(0,5fr)_minmax(0,7fr)]">
        <div className="site-pad flex flex-col items-start gap-4 py-14 lg:border-r lg:py-20">
          <p className="site-eyebrow">The unit</p>
          <h2 id="browser-minute" className="site-h2">
            A browser minute is a minute a browser runs for you on our locations.
          </h2>
          <div className="site-copy flex flex-col gap-3">
            <p>
              It is counted to the second, from when a runner starts a job to when the job ends, for the work that holds
              a browser: browser, performance, accessibility, audit, heap and WebMCP checks, the units of a test suite,
              and browser sessions on Chromium, Firefox, WebKit or Lightpanda, which count for as long as they are open.
            </p>
            <p>
              HTTP, multistep, TCP, DNS, SSL, heartbeat, MCP and LLM checks are part of every plan and never metered.
              Anything on your own runners is never metered either, browsers included. A run the platform lost and ran
              again is counted once.
            </p>
          </div>
          <MoreLink path="/docs/administer/billing">How billing works</MoreLink>
        </div>
        <div className="site-pad grid content-center gap-4 bg-sunken/60 pb-14 lg:py-20">
          {EXAMPLES.map((example) => (
            <Ledger key={example.title} example={example} catalogue={catalogue} />
          ))}
        </div>
      </div>
    </Section>
  );
}

const INTERVALS = [60, 300, 600, 900, 1800, 3600];

type Estimate = { checks: number; interval: number; seconds: number; locations: number; sessionHours: number };

function Dial({
  label,
  value,
  shown,
  min,
  max,
  step = 1,
  onChange,
}: {
  label: string;
  value: number;
  shown: string;
  min: number;
  max: number;
  step?: number;
  onChange: (value: number) => void;
}) {
  const id = useId();
  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-baseline justify-between gap-4">
        <span id={id} className="text-sm font-medium">
          {label}
        </span>
        <output aria-labelledby={id} className="font-mono text-sm text-muted-foreground tabular-nums">
          {shown}
        </output>
      </div>
      <Slider
        aria-label={label}
        value={[value]}
        min={min}
        max={max}
        step={step}
        onValueChange={([next]) => onChange(next ?? value)}
      />
    </div>
  );
}

function holdsAtMost(plan: PlanEntry, estimate: Estimate, minutes: number): string | null {
  const limits = plan.limits;
  if (estimate.checks > limits.maxBrowserChecks) return `Holds ${count(limits.maxBrowserChecks)} browser checks`;
  if (estimate.checks > 0 && estimate.interval < limits.minBrowserIntervalSeconds)
    return `Browser checks every ${every(limits.minBrowserIntervalSeconds)}`;
  if (estimate.checks > 0 && estimate.locations > limits.maxLocationsPerCheck)
    return `${count(limits.maxLocationsPerCheck)} locations a check`;
  if (!plan.price && plan.browserMinutes != null && minutes > plan.browserMinutes)
    return `Includes ${count(plan.browserMinutes)} browser minutes`;
  return null;
}

function Estimator({ catalogue }: { catalogue: PlanCatalogue }) {
  const [estimate, setEstimate] = useState<Estimate>({
    checks: 5,
    interval: 600,
    seconds: 15,
    locations: 2,
    sessionHours: 10,
  });
  const set = (change: Partial<Estimate>) => setEstimate((current) => ({ ...current, ...change }));
  const minutes = Math.round(
    (estimate.checks * estimate.locations * (MONTH_MINUTES / (estimate.interval / 60)) * estimate.seconds) / 60 +
      estimate.sessionHours * 60,
  );
  const fits = catalogue.plans.filter((plan) => holdsAtMost(plan, estimate, minutes) === null);
  const cost = (plan: PlanEntry) => (plan.price ? plan.price.baseMinor + overageMinor(plan.price, minutes) : 0);
  const best =
    fits.filter((plan) => !plan.assigned).sort((a, b) => cost(a) - cost(b))[0] ?? fits.find((plan) => plan.assigned);
  return (
    <Section labelledBy="estimate">
      <SectionHeading id="estimate" eyebrow="Estimate" title="Work out a month.">
        Browser checks, how often and how long they run, and the hours your agents or CI keep a browser session open.
        Thirty days, on our locations.
      </SectionHeading>
      <div className="grid border-t lg:grid-cols-[minmax(0,6fr)_minmax(0,6fr)]">
        <form
          aria-label="What you run"
          className="site-pad flex flex-col justify-center gap-8 py-10 lg:border-r"
          onSubmit={(event) => event.preventDefault()}
        >
          <Dial
            label="Browser checks"
            value={estimate.checks}
            shown={count(estimate.checks)}
            min={0}
            max={300}
            onChange={(checks) => set({ checks })}
          />
          <Dial
            label="Each runs every"
            value={INTERVALS.indexOf(estimate.interval)}
            shown={every(estimate.interval)}
            min={0}
            max={INTERVALS.length - 1}
            onChange={(index) => set({ interval: INTERVALS[index] ?? 600 })}
          />
          <Dial
            label="A run holds a browser for"
            value={estimate.seconds}
            shown={`${estimate.seconds} s`}
            min={5}
            max={120}
            step={5}
            onChange={(seconds) => set({ seconds })}
          />
          <Dial
            label="Locations a check"
            value={estimate.locations}
            shown={count(estimate.locations)}
            min={1}
            max={6}
            onChange={(locations) => set({ locations })}
          />
          <Dial
            label="Browser session hours a month"
            value={estimate.sessionHours}
            shown={`${count(estimate.sessionHours)} h`}
            min={0}
            max={400}
            step={5}
            onChange={(sessionHours) => set({ sessionHours })}
          />
        </form>
        <div className="site-pad flex flex-col gap-6 bg-sunken/60 py-10" aria-live="polite">
          <div className="flex flex-col gap-1">
            <p className="site-eyebrow">Browser minutes a month</p>
            <p
              data-testid="estimate-minutes"
              className="text-[2.75rem] leading-none font-semibold tracking-[-0.04em] tabular-nums"
            >
              {count(minutes)}
            </p>
          </div>
          <ul className="flex flex-col overflow-hidden rounded-xl border bg-background">
            {catalogue.plans.map((plan) => {
              const held = holdsAtMost(plan, estimate, minutes);
              const chosen = plan.id === best?.id;
              return (
                <li
                  key={plan.id}
                  data-plan={plan.id}
                  data-chosen={chosen || undefined}
                  className={cn(
                    "flex items-center justify-between gap-4 border-t px-5 py-4 first:border-t-0",
                    held && "text-muted-foreground",
                  )}
                >
                  <div className="flex min-w-0 flex-col gap-0.5">
                    <span className="flex items-center gap-2 font-medium">
                      {plan.name}
                      {chosen && (
                        <span className="rounded-full bg-primary px-2 py-0.5 text-xs font-medium text-primary-foreground">
                          {plan.assigned ? "Holds this" : "Lowest for this"}
                        </span>
                      )}
                    </span>
                    <span className="text-sm text-muted-foreground">
                      {held ??
                        (plan.price
                          ? `${count(plan.price.includedMinutes)} included, ${count(Math.max(0, minutes - plan.price.includedMinutes))} at ${minuteRate(plan.price)}`
                          : plan.browserMinutes != null
                            ? `Inside its ${count(plan.browserMinutes)} minutes`
                            : "Within its limits")}
                    </span>
                  </div>
                  {plan.assigned
                    ? !held &&
                      (catalogue.contact ? (
                        <a
                          href={catalogue.contact}
                          className="shrink-0 text-sm font-medium underline underline-offset-4"
                        >
                          Talk to us
                        </a>
                      ) : (
                        <span className="shrink-0 text-sm text-muted-foreground">By agreement</span>
                      ))
                    : catalogue.billing &&
                      !held && (
                        <span className="shrink-0 font-mono text-lg tabular-nums">
                          {amount(cost(plan), plan.price?.currency ?? "usd")}
                        </span>
                      )}
                </li>
              );
            })}
          </ul>
          <p className="text-sm text-muted-foreground">
            An estimate from what you entered; an invoice counts the seconds that were used. Checks without a browser
            and work on your own runners add nothing to it.
          </p>
        </div>
      </div>
    </Section>
  );
}

function Compare({ catalogue }: { catalogue: PlanCatalogue }) {
  return (
    <Section labelledBy="compare">
      <SectionHeading id="compare" eyebrow="Side by side" title="What each plan holds.">
        Read from the same catalogue the product enforces, so this table is what the server allows.
      </SectionHeading>
      <div className="site-pad pb-14 md:pb-20">
        <PlanComparison catalogue={catalogue} />
      </div>
    </Section>
  );
}

function SelfHost() {
  return (
    <Section labelledBy="self-host">
      <div className="site-pad grid items-center gap-6 py-12 md:grid-cols-[minmax(0,1fr)_auto] md:py-14">
        <div className="flex max-w-2xl flex-col gap-2">
          <h2 id="self-host" className="site-h3">
            Running it yourself
          </h2>
          <p className="site-copy">
            The control plane, the web app and the runners run on your own machines with a single command (
            <code className="rounded-sm bg-muted px-1 py-0.5 font-mono text-[0.875em] text-foreground">
              ferricheck selfhost init --up
            </code>
            ), Docker Compose or the Helm chart. Self-hosted installs run unrestricted under FSL-1.1-ALv2 with zero
            paywalls or browser-minute metering unless configured for hosted cloud billing with{" "}
            <code className="rounded-sm bg-muted px-1 py-0.5 font-mono text-[0.875em] text-foreground">
              FERRICHECK_EDITION=cloud
            </code>
            .
          </p>
        </div>
        <Button variant="outline" size="lg" asChild>
          <Link to="/self-hosting">
            Self-hosting <ArrowRight />
          </Link>
        </Button>
      </div>
    </Section>
  );
}

function questions(catalogue: PlanCatalogue): { question: string; answer: ReactNode }[] {
  const free = catalogue.plans.find((plan) => plan.id === "free");
  const paid = catalogue.plans.find((plan) => plan.id === "pro");
  const trial = catalogue.trialDays;
  return [
    {
      question: "What happens when the Free plan's browser minutes are used?",
      answer: (
        <>
          Free has {free?.browserMinutes != null ? count(free.browserMinutes) : "its"} browser minutes a month and no
          card on file, so it never produces a bill. Once they are used, browser checks, suites and sessions on our
          locations wait for the next month, while every check without a browser keeps running and alerting. You can
          upgrade at that moment, or run browsers on a runner of your own.
        </>
      ),
    },
    {
      question: "How does the trial work?",
      answer: (
        <>
          Pro and Team start with {trial} days at no charge, with the plan's limits and its included browser minutes.
          Checkout takes a card to start it, and the first invoice is drawn up when the trial ends. Cancel before then
          and nothing is charged.
        </>
      ),
    },
    {
      question: "How is the agent billed?",
      answer: (
        <>
          Each plan includes agent credit every month: the agent's model cost at Anthropic's list prices, counted as it
          writes checks and works incidents.
          {paid?.price && agentRate(paid.price)
            ? ` On Pro and Team the agent carries on past the credit, and each dollar of model cost after it is billed at ${agentRate(paid.price)}.`
            : ""}{" "}
          On Free and during a trial it waits for the next month. An organization that brings its own AI provider key
          (Anthropic, OpenAI-compatible endpoints such as Ollama, vLLM, OpenRouter or LiteLLM, or Amazon Bedrock) in
          Settings &rarr; AI pays its provider directly, and its agent and failure explanations count against nothing.
        </>
      ),
    },
    {
      question: "Can I cap what a month costs?",
      answer: (
        <>
          Yes. An owner sets a spend limit on the billing page: when browser minutes beyond the included ones and the
          agent beyond its credit reach it together, browser work on our locations and the agent wait for the next
          period and everything else keeps running. The owners are emailed at 80% and 100% of the included minutes, and
          when a limit starts holding work back.
        </>
      ),
    },
    {
      question: "What does changing or cancelling a plan do?",
      answer: (
        <>
          A change between Pro and Team takes effect at once; Stripe prorates the monthly price, and minutes already
          used are billed at the plan they were used on. Cancelling keeps the plan until the period ends, then the
          organization moves to Free. Checks, members and sessions above a smaller plan's limits keep running until they
          are next edited.
        </>
      ),
    },
    {
      question: "Where do the minutes on an invoice come from?",
      answer: (
        <>
          From the same meter the billing page shows. Each hour's browser time is reported to Stripe once after the hour
          closes, and the invoice applies the plan's included minutes and per-minute price to the total. Invoices and
          receipts are in the billing portal.
        </>
      ),
    },
    {
      question: "Do private locations cost anything?",
      answer: (
        <>
          A private location is your own runner, inside your network or your cloud. Whatever runs there, browsers and
          sessions included, is never metered on any plan.{" "}
          <DocsLink path="/docs/monitor/private-locations" className="text-foreground underline underline-offset-4">
            Private locations
          </DocsLink>
        </>
      ),
    },
  ];
}

function Questions({ catalogue }: { catalogue: PlanCatalogue }) {
  return (
    <Section labelledBy="questions">
      <div className="grid lg:grid-cols-[minmax(0,4fr)_minmax(0,8fr)]">
        <div className="site-pad flex flex-col gap-4 pt-14 pb-4 lg:py-8">
          <p className="site-eyebrow">Questions</p>
          <h2 id="questions" className="site-h2">
            Before you start.
          </h2>
        </div>
        <dl className="lg:border-l">
          {questions(catalogue).map((item, index) => (
            <div key={item.question} className={cn("site-pad flex flex-col gap-2 py-7", index > 0 && "border-t")}>
              <dt className="site-h3">{item.question}</dt>
              <dd className="site-copy max-w-2xl">{item.answer}</dd>
            </div>
          ))}
        </dl>
      </div>
    </Section>
  );
}

const SELF_HOSTED_FEATURES = [
  "All 14 check kinds: HTTP, multistep API, heartbeat, browser, performance, accessibility, audit, heap, MCP, LLM, WebMCP, TCP, DNS and SSL",
  "Chromium, Firefox, WebKit and Lightpanda browsers on your own runners with zero minute metering",
  "SLOs with multi-window burn-rate alerts, change events, incidents, on-call schedules and public status pages",
  "Full 129-tool MCP server, 9 in-band browser session tools, CLI, REST API and 15-resource Terraform provider",
  "BYOK AI for failure explanations and the built-in agent (Anthropic, OpenAI-compatible / Ollama / vLLM / OpenRouter / LiteLLM, and Amazon Bedrock)",
  "SSO (OIDC and SAML 2.0), SCIM, custom roles, audit log streaming (S3, Splunk, Datadog, Elastic and webhooks), and RFC 9421 Web Bot Auth",
];

function SelfHostedPricing({ catalogue, origin }: { catalogue: PlanCatalogue | null; origin: string }) {
  return (
    <>
      <Section className="relative overflow-hidden" labelledBy="page-title">
        <div aria-hidden="true" className="site-dots pointer-events-none absolute inset-x-0 top-0 h-[24rem]" />
        <div className="site-pad relative flex max-w-4xl flex-col items-start gap-5 pt-14 pb-12 md:pt-20 md:pb-16">
          <p className="site-eyebrow">Self-Hosting &amp; Cloud Pricing</p>
          <h1 id="page-title" className="site-title">
            Free to self-host, unrestricted under FSL-1.1-ALv2.
          </h1>
          <p className="site-lede max-w-2xl">
            Every self-hosted ferricheck install includes the entire product with zero paywalls, no check caps and no
            browser-minute metering. Hosted cloud billing is enabled explicitly with{" "}
            <code className="rounded-sm bg-muted px-1 py-0.5 font-mono text-[0.875em] text-foreground">
              FERRICHECK_EDITION=cloud
            </code>
            .
          </p>
          <div className="flex flex-wrap items-center gap-3 pt-1">
            <Button size="lg" asChild>
              <Link to="/self-hosting">
                Self-hosting guide <ArrowRight />
              </Link>
            </Button>
            <Button size="lg" variant="outline" asChild>
              <DocsLink path="/docs/self-hosting/deploying">Deploying with Compose &amp; Helm</DocsLink>
            </Button>
            <Button size="lg" variant="outline" asChild>
              <a href={GITHUB_URL} target="_blank" rel="noreferrer">
                View on GitHub <ArrowUpRight />
              </a>
            </Button>
          </div>
        </div>
      </Section>
      <Section labelledBy="self-hosted-included">
        <div className="grid lg:grid-cols-[minmax(0,5fr)_minmax(0,7fr)]">
          <div className="site-pad flex flex-col items-start gap-4 py-14 lg:border-r lg:py-20">
            <p className="site-eyebrow">FSL-1.1-ALv2</p>
            <h2 id="self-hosted-included" className="site-h2">
              Every feature, zero paywalls.
            </h2>
            <p className="site-copy">
              Start a single-box install with{" "}
              <code className="rounded-sm bg-muted px-1 py-0.5 font-mono text-[0.875em] text-foreground">
                ferricheck selfhost init --up
              </code>
              , pull public images from{" "}
              <code className="rounded-sm bg-muted px-1 py-0.5 font-mono text-[0.875em] text-foreground">ghcr.io</code>,
              or deploy multi-replica on Docker Compose and Kubernetes with Helm.
            </p>
            <MoreLink path="/docs/self-hosting/billing">Configuring Stripe for Cloud deployments</MoreLink>
          </div>
          <ul className="site-pad flex flex-col justify-center gap-3.5 bg-sunken/60 py-12 text-sm leading-6 lg:py-20">
            {SELF_HOSTED_FEATURES.map((item) => (
              <li key={item} className="flex gap-3">
                <Check aria-hidden className="mt-1 size-4 shrink-0 text-faint" />
                <span>{item}</span>
              </li>
            ))}
          </ul>
        </div>
      </Section>
      {catalogue && <Compare catalogue={catalogue} />}
      <Closing origin={origin} title="Start with one check, or run it on your own servers." />
    </>
  );
}

/**
 * The pricing page: fetches live plans from `${APP_URL}/api/v1/public/plans`,
 * starting from the published static catalogue so it renders cleanly offline
 * or when self-hosted.
 */
export function Pricing({ origin }: { origin: string }) {
  const [catalogue, setCatalogue] = useState<PlanCatalogue>(FALLBACK_CATALOGUE);

  useEffect(() => {
    const controller = new AbortController();
    void fetchPublicPlans(controller.signal).then((live) => {
      if (live) setCatalogue(live);
    });
    return () => controller.abort();
  }, []);

  if (!catalogue.billing) {
    return <SelfHostedPricing catalogue={catalogue} origin={origin} />;
  }

  return (
    <>
      <Section className="relative overflow-hidden" labelledBy="page-title">
        <div aria-hidden="true" className="site-dots pointer-events-none absolute inset-x-0 top-0 h-[24rem]" />
        <div className="site-pad relative flex max-w-4xl flex-col items-start gap-5 pt-14 pb-12 md:pt-20 md:pb-16">
          <p className="site-eyebrow">Pricing</p>
          <h1 id="page-title" className="site-title">
            A flat price for the plan. Browser time by the minute.
          </h1>
          <p className="site-lede max-w-2xl">
            Start free. Paid plans include browser minutes on our locations and agent credit, and bill what comes after
            them at a published price. Checks without a browser, and anything on your own runners, are never metered.
          </p>
        </div>
      </Section>
      <PlanCards catalogue={catalogue} />
      <BrowserMinute catalogue={catalogue} />
      <Estimator catalogue={catalogue} />
      <Compare catalogue={catalogue} />
      <SelfHost />
      <Questions catalogue={catalogue} />
      <Closing origin={origin} title="Start on Free. Upgrade when a browser needs to." />
    </>
  );
}
