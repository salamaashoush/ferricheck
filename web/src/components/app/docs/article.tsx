import { Link } from "@tanstack/react-router";
import { ArrowLeft, ArrowRight, Copy, MoreHorizontal, FileText } from "lucide-react";
import { useState } from "react";
import type { ReactNode } from "react";
import { DocsContent } from "#/components/app/docs/render";
import { useDocsValues } from "#/components/app/docs/values";
import { Page, PageHeader } from "#/components/app/page";
import { SectionIndex } from "#/components/app/section-index";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { docsEntries } from "#/docs/nav";
import { fill, markdownPath } from "#/docs/shared";
import type { DocsPage, Heading } from "#/docs/shared";

/** Copy page, and the page as Markdown for an agent. */
function CopyPage({ path, markdown }: { path: string; markdown: string }) {
  const values = useDocsValues();
  const [copied, setCopied] = useState(false);
  return (
    <>
      <Button
        variant="outline"
        onClick={() =>
          void navigator.clipboard.writeText(fill(markdown, values)).then(() => {
            setCopied(true);
            setTimeout(() => setCopied(false), 1500);
          })
        }
      >
        <Copy />
        {copied ? "Copied" : "Copy page"}
      </Button>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="outline" size="icon" aria-label="More ways to read this page" title="More">
            <MoreHorizontal />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          <DropdownMenuItem asChild>
            <a href={markdownPath(path)}>
              <FileText />
              View as Markdown
            </a>
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </>
  );
}

/** The pages before and after this one in sidebar order. */
function Neighbours({ path }: { path: string }) {
  const entries = docsEntries();
  const at = entries.findIndex((entry) => entry.path === path);
  const previous = at > 0 ? entries[at - 1] : undefined;
  const next = at >= 0 ? entries[at + 1] : undefined;
  if (!previous && !next) return null;
  const card =
    "flex min-w-0 flex-1 basis-60 flex-col gap-1 rounded-lg border px-4 py-3 transition-colors hover:bg-muted";
  return (
    <nav aria-label="Previous and next pages" className="mt-16 flex flex-wrap gap-4 border-t pt-8">
      {previous ? (
        <Link to={previous.path as "/docs"} className={card}>
          <span className="flex items-center gap-1 type-meta text-faint">
            <ArrowLeft className="size-3.5" /> Previous
          </span>
          <span className="truncate font-medium">{previous.title}</span>
        </Link>
      ) : (
        <span className="flex-1 basis-60" />
      )}
      {next ? (
        <Link to={next.path as "/docs"} className={`${card} items-end text-right`}>
          <span className="flex items-center gap-1 type-meta text-faint">
            Next <ArrowRight className="size-3.5" />
          </span>
          <span className="truncate font-medium">{next.title}</span>
        </Link>
      ) : (
        <span className="flex-1 basis-60" />
      )}
    </nav>
  );
}

/**
 * One docs page in the page box: its header, then the article beside its
 * "On this page" index from `xl`, which sits at the box's end edge. Prose
 * keeps 72ch; code, tables and callouts fill the article's column.
 */
export function DocsArticle({
  path,
  title,
  summary,
  headings,
  markdown,
  meta,
  aside,
  children,
}: {
  path: string;
  title: string;
  summary: string;
  headings: Heading[];
  markdown?: string;
  /** Facts under the title: an operation's method and path. */
  meta?: ReactNode[];
  /**
   * A reference's second pane: usage and examples, or a request and its
   * response. From `2xl` it sits beside the article, sticky, filling the
   * rest of the box; below, it follows the article. A page with one has no
   * "On this page" index.
   */
  aside?: ReactNode;
  children: ReactNode;
}) {
  if (aside) {
    return (
      <Page>
        <PageHeader
          title={title}
          meta={meta}
          description={summary}
          actions={markdown ? <CopyPage path={path} markdown={markdown} /> : undefined}
        />
        <div className="grid gap-x-12 gap-y-10 2xl:grid-cols-[44rem_minmax(0,1fr)]">
          <article className="min-w-0">{children}</article>
          <aside aria-label="Examples" className="min-w-0 2xl:sticky 2xl:top-22 2xl:self-start">
            {aside}
          </aside>
        </div>
        <Neighbours path={path} />
      </Page>
    );
  }
  const sections = headings.filter((heading) => heading.level <= 3);
  return (
    <Page>
      <div className="grid gap-x-12 xl:grid-cols-[minmax(0,1fr)_200px]">
        <article className="min-w-0">
          <PageHeader
            title={title}
            meta={meta}
            description={summary}
            actions={markdown ? <CopyPage path={path} markdown={markdown} /> : undefined}
          />
          {children}
          <Neighbours path={path} />
        </article>
        {sections.length > 0 && <SectionIndex sections={sections} label="On this page" title="On this page" />}
      </div>
    </Page>
  );
}

/** A written page, as its route loaded it. */
export function DocsPageView({ page }: { page: DocsPage }) {
  return (
    <DocsArticle
      path={page.path}
      title={page.title}
      summary={page.summary}
      headings={page.headings}
      markdown={page.markdown}
    >
      <DocsContent tree={page.tree} />
    </DocsArticle>
  );
}
