import { Link } from "@tanstack/react-router";
import { ArrowRight } from "lucide-react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { Hydrated } from "#/components/app/hydrated";
import { SiteCode } from "#/components/site/code";
import type { SiteLanguage } from "#/components/site/code";
import { Closing } from "#/components/site/landing";
import { PRODUCT } from "#/components/site/nav";
import { CROPPED, DocsLink, MoreLink, Section, SectionHeading, Shot, SpecList } from "#/components/site/parts";
import type { ShotName } from "#/components/site/shots";
import { StartActions } from "#/components/site/shell";
import { Button } from "#/components/ui/button";

export type Snippet = { title: string; code: string; language?: SiteLanguage; prompt?: boolean };
export type Artefact = { shot: ShotName } | { code: Snippet } | { codes: Snippet[] };

export type SitePage = {
  path: string;
  /** The document title and the link preview's. */
  metaTitle: string;
  description: string;
  eyebrow: string;
  title: string;
  lede: ReactNode;
  docs: { path: string; label: string };
  opening: Artefact;
  features: { title: string; body: ReactNode; artefact: Artefact; more?: { path: string; label: string } }[];
  specsTitle: string;
  specs: { name: string; value: ReactNode }[];
  /** What the page's subject does not do, said plainly. */
  limits?: string[];
  closing: string;
};

function Snippets({ snippets }: { snippets: Snippet[] }) {
  return (
    <div className="flex min-w-0 flex-col gap-3">
      {snippets.map((snippet) => (
        <SiteCode key={snippet.title} {...snippet} />
      ))}
    </div>
  );
}

function Show({ artefact, crop, priority }: { artefact: Artefact; crop?: boolean | "narrow"; priority?: boolean }) {
  if ("shot" in artefact)
    return <Shot name={artefact.shot} crop={crop} sizes={crop === true ? CROPPED : undefined} priority={priority} />;
  return <Snippets snippets={"code" in artefact ? [artefact.code] : artefact.codes} />;
}

function Opening({ page }: { page: SitePage }) {
  const wide = "shot" in page.opening;
  return (
    <Section className="relative overflow-hidden" labelledBy="page-title">
      <div aria-hidden="true" className="site-dots pointer-events-none absolute inset-x-0 top-0 h-[28rem]" />
      <div
        className={cn(
          "site-pad relative grid gap-x-12 gap-y-10 pt-14 pb-12 md:pt-20 md:pb-16",
          !wide && "lg:grid-cols-[minmax(0,1.05fr)_minmax(0,0.95fr)] lg:items-center",
        )}
      >
        <div className="flex max-w-3xl flex-col items-start gap-5">
          <p className="site-eyebrow">{page.eyebrow}</p>
          <h1 id="page-title" className="site-title">
            {page.title}
          </h1>
          <p className="site-lede max-w-2xl">{page.lede}</p>
          <StartActions
            className="pt-1"
            secondary={
              <Button size="lg" variant="outline" asChild>
                <DocsLink path={page.docs.path}>{page.docs.label}</DocsLink>
              </Button>
            }
          />
        </div>
        {!wide && <Show artefact={page.opening} />}
      </div>
      {wide && (
        <div className="site-pad relative">
          <div className="[&_.site-shot]:rounded-b-none [&_.site-shot]:border-b-0 [&_.site-shot]:shadow-none">
            <Show artefact={page.opening} crop="narrow" priority />
          </div>
        </div>
      )}
    </Section>
  );
}

function Features({ page }: { page: SitePage }) {
  return (
    <Section labelledBy="features">
      <h2 id="features" className="sr-only">
        What it does
      </h2>
      {page.features.map((feature, index) => (
        <article
          key={feature.title}
          className={cn("grid lg:grid-cols-[minmax(0,5fr)_minmax(0,7fr)]", index > 0 && "border-t")}
        >
          <div className="site-pad flex flex-col items-start gap-4 py-10 lg:border-r lg:py-16">
            <span className="font-mono text-sm text-faint tabular-nums">{String(index + 1).padStart(2, "0")}</span>
            <h3 className="site-h2 text-[1.5rem] leading-8">{feature.title}</h3>
            <div className="site-copy flex flex-col gap-3">{feature.body}</div>
            {feature.more && <MoreLink path={feature.more.path}>{feature.more.label}</MoreLink>}
          </div>
          <div className="site-pad flex min-w-0 items-center bg-sunken/60 pb-10 lg:py-16">
            <div className="w-full min-w-0">
              <Show artefact={feature.artefact} crop />
            </div>
          </div>
        </article>
      ))}
    </Section>
  );
}

function Specs({ page }: { page: SitePage }) {
  return (
    <Section labelledBy="specs">
      <SectionHeading id="specs" eyebrow="In detail" title={page.specsTitle} className="md:py-16" />
      <SpecList items={page.specs} />
      {page.limits && (
        <div className="site-pad grid gap-3 border-t py-8 sm:grid-cols-[14rem_1fr] sm:gap-6">
          <h3 className="text-sm font-medium">What it does not do</h3>
          <ul className="site-copy flex flex-col gap-1.5 text-sm leading-6">
            {page.limits.map((limit) => (
              <li key={limit}>{limit}</li>
            ))}
          </ul>
        </div>
      )}
    </Section>
  );
}

/** The other product pages, so a reader never ends a page with nowhere to go. */
function Elsewhere({ path }: { path: string }) {
  const others = PRODUCT.filter((page) => page.to !== path).slice(0, 4);
  return (
    <Section labelledBy="elsewhere">
      <h2 id="elsewhere" className="sr-only">
        The rest of the product
      </h2>
      <ul className="grid sm:grid-cols-2 lg:grid-cols-4">
        {others.map((page, index) => (
          <li
            key={page.to}
            className={cn(
              "border-t first:border-t-0 sm:[&:nth-child(-n+2)]:border-t-0 lg:border-t-0",
              index % 2 === 1 && "sm:border-l",
              index > 0 && "lg:border-l",
            )}
          >
            <Link
              to={page.to}
              className="group site-pad flex h-full flex-col gap-2 py-8 transition-colors hover:bg-sunken"
            >
              <span className="flex items-center gap-2 text-sm font-medium">
                <page.icon className="size-4 text-muted-foreground" />
                {page.title}
                <ArrowRight className="ml-auto size-3.5 text-faint transition-transform duration-(--duration-fast) group-hover:translate-x-0.5" />
              </span>
              <span className="type-meta text-muted-foreground">{page.blurb}</span>
            </Link>
          </li>
        ))}
      </ul>
    </Section>
  );
}

/** A product page, and the self-hosting page: the same parts in the same order, from the page's own content. */
export function ProductPage({ page, origin }: { page: SitePage; origin: string }) {
  return (
    <>
      <Hydrated />
      <Opening page={page} />
      <Features page={page} />
      <Specs page={page} />
      <Elsewhere path={page.path} />
      <Closing origin={origin} title={page.closing} />
    </>
  );
}
