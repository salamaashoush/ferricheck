import type { ReactNode } from "react";
import { cn } from "cn";
import { Hydrated } from "#/components/app/hydrated";
import { Closing } from "#/components/site/landing";
import { Section } from "#/components/site/parts";

export type LegalSection = {
  id: string;
  title: string;
  body: ReactNode;
};

export function LegalPage({
  eyebrow,
  title,
  lede,
  updated,
  sections,
  origin,
  closingTitle,
}: {
  eyebrow: string;
  title: string;
  lede: ReactNode;
  updated: string;
  sections: LegalSection[];
  origin: string;
  closingTitle?: string;
}) {
  return (
    <>
      <Hydrated />
      <Section className="relative overflow-hidden" labelledBy="page-title">
        <div aria-hidden="true" className="site-dots pointer-events-none absolute inset-x-0 top-0 h-[24rem]" />
        <div className="site-pad relative flex max-w-4xl flex-col items-start gap-5 pt-14 pb-12 md:pt-20 md:pb-16">
          <p className="site-eyebrow">{eyebrow}</p>
          <h1 id="page-title" className="site-title">
            {title}
          </h1>
          <p className="site-lede max-w-2xl">{lede}</p>
          <p className="font-mono text-xs text-faint">Last updated {updated}</p>
        </div>
      </Section>
      <Section labelledBy="legal-sections">
        <h2 id="legal-sections" className="sr-only">
          {title}
        </h2>
        <div className="divide-y">
          {sections.map((section, index) => (
            <article
              key={section.id}
              id={section.id}
              className="grid scroll-mt-20 lg:grid-cols-[minmax(0,4fr)_minmax(0,8fr)]"
            >
              <div className="site-pad flex flex-col gap-2 pt-10 pb-3 lg:border-r lg:py-12">
                <span className="font-mono text-xs text-faint tabular-nums">{String(index + 1).padStart(2, "0")}</span>
                <h3 className="site-h3">{section.title}</h3>
              </div>
              <div
                className={cn(
                  "site-pad site-copy flex max-w-3xl flex-col gap-3 pb-10 text-sm leading-6 lg:py-12",
                  "[&_a]:text-foreground [&_a]:underline [&_a]:decoration-border-strong [&_a]:underline-offset-4 [&_a:hover]:decoration-foreground",
                  "[&_ul]:list-disc [&_ul]:space-y-1.5 [&_ul]:pl-5",
                )}
              >
                {section.body}
              </div>
            </article>
          ))}
        </div>
      </Section>
      <Closing origin={origin} title={closingTitle ?? "Start with one check."} />
    </>
  );
}
