import { Link } from "@tanstack/react-router";
import { CircleAlert, Info } from "lucide-react";
import { Children, Fragment, isValidElement } from "react";
import type { ReactElement, ReactNode } from "react";
import type { RenderableTreeNode } from "@markdoc/markdoc";
import { appHref, isTag } from "#/docs/shared";
import { cn } from "cn";
import { CodeBlock } from "#/components/app/code-block";
import { useDocsValues } from "#/components/app/docs/values";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import type { CodeLanguage } from "#/components/app/code/syntax";

/** A reader's value in running text. */
function Var({ name }: { name: string }) {
  const values = useDocsValues();
  return <>{values[name as keyof typeof values] ?? name}</>;
}

/** A fence's text with each reader's value in place, for highlighting and copying alike. */
function Fence({ language, parts }: { language: CodeLanguage; parts: RenderableTreeNode[] }) {
  const values = useDocsValues();
  const code = parts
    .map((part) =>
      isTag(part) && part.name === "Var"
        ? (values[String(part.attributes.primary) as keyof typeof values] ?? "")
        : typeof part === "string"
          ? part
          : "",
    )
    .join("")
    .replace(/\n$/, "");
  return <CodeBlock code={code} language={language} label="Copy code" className="my-4" unbounded />;
}

function Heading({ id, level, children }: { id: string; level: number; children: ReactNode }) {
  const Element = level === 2 ? "h2" : level === 3 ? "h3" : "h4";
  return (
    <Element
      id={id}
      className={cn(
        "group max-w-[72ch] scroll-mt-20",
        level === 2 ? "mt-10 mb-3 type-heading" : level === 3 ? "mt-8 mb-2 type-subheading" : "mt-6 mb-2 font-medium",
      )}
    >
      <a href={`#${id}`} className="focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none">
        {children}
      </a>
    </Element>
  );
}

function DocLink({ href, children }: { href: string; children: ReactNode }) {
  const className = "text-link underline-offset-4 hover:underline";
  const [to, hash] = href.split("#");
  // A file the docs serve (llms.txt) is a document, not a route to render.
  if (to!.startsWith("/docs") && !/\.[a-z]+$/.test(to!)) {
    return (
      <Link to={to as "/docs"} hash={hash} className={className}>
        {children}
      </Link>
    );
  }
  if (href.startsWith("#")) {
    return (
      <a href={href} className={className}>
        {children}
      </a>
    );
  }
  return (
    <a href={href} className={className} target="_blank" rel="noreferrer">
      {children}
    </a>
  );
}

function Callout({ tone, title, children }: { tone: "note" | "warn"; title?: string; children: ReactNode }) {
  const Icon = tone === "warn" ? CircleAlert : Info;
  return (
    <aside
      className={cn(
        "my-4 flex gap-3 rounded-lg border border-l-[3px] bg-card px-4 py-3",
        tone === "warn" ? "border-l-warn" : "border-l-info",
      )}
    >
      <Icon
        aria-hidden
        className={cn("mt-0.5 size-4 shrink-0", tone === "warn" ? "text-warn-foreground" : "text-info-foreground")}
      />
      <div className="min-w-0 [&>p:first-child]:mt-0 [&>p:last-child]:mb-0">
        {title && <p className="mb-1 max-w-[72ch] font-medium">{title}</p>}
        {children}
      </div>
    </aside>
  );
}

/** A `tabs` tag: one line tab per `tab`, switched in place. */
function DocTabs({ children }: { children: ReactNode }) {
  const tabs = Children.toArray(children).filter(isValidElement) as ReactElement<{
    label: string;
    children: ReactNode;
  }>[];
  const first = tabs[0]?.props.label ?? "";
  return (
    <Tabs defaultValue={first} className="my-4 gap-3">
      <TabsList variant="line" className="-mx-1 max-w-full overflow-x-auto">
        {tabs.map((tab) => (
          <TabsTrigger key={tab.props.label} value={tab.props.label}>
            {tab.props.label}
          </TabsTrigger>
        ))}
      </TabsList>
      {tabs.map((tab) => (
        <TabsContent
          key={tab.props.label}
          value={tab.props.label}
          className="[&>*:first-child]:mt-0 [&>*:last-child]:mb-0"
        >
          {tab.props.children}
        </TabsContent>
      ))}
    </Tabs>
  );
}

function Tab({ children }: { label: string; children: ReactNode }) {
  return <>{children}</>;
}

const PROSE = "max-w-[72ch] type-prose";

/** Plain Markdown's elements, in the design system's type and spacing. */
const ELEMENTS: Record<string, string> = {
  p: cn(PROSE, "my-3"),
  ul: cn(PROSE, "my-3 list-disc pl-5 [&_ul]:my-1"),
  ol: cn(PROSE, "my-3 list-decimal pl-5 [&_ol]:my-1"),
  li: "my-1 pl-1",
  strong: "font-semibold",
  em: "italic",
  blockquote: cn(PROSE, "my-4 border-l-2 pl-4 text-muted-foreground"),
  hr: "my-8 border-border",
  thead: "bg-sunken",
  tr: "border-b last:border-b-0",
  th: "h-9 px-4 text-left align-middle type-label text-muted-foreground",
  td: "px-4 py-2.5 align-top type-prose",
};

function render(node: RenderableTreeNode, key: number | string): ReactNode {
  if (node === null || node === undefined || typeof node === "boolean") return null;
  if (typeof node === "string" || typeof node === "number") return node;
  if (Array.isArray(node)) return node.map((child, i) => render(child as RenderableTreeNode, i));
  if (!isTag(node)) return null;
  const children = node.children.map((child, i) => render(child, i));
  const { attributes } = node;
  switch (node.name) {
    case "article":
      return <Fragment key={key}>{children}</Fragment>;
    case "Heading":
      return (
        <Heading key={key} id={String(attributes.id)} level={Number(attributes.level)}>
          {children}
        </Heading>
      );
    case "Fence":
      return <Fence key={key} language={attributes.language as CodeLanguage} parts={node.children} />;
    case "Code":
      return (
        <code
          key={key}
          className="rounded-sm bg-muted px-1 py-0.5 font-mono type-meta break-words [overflow-wrap:anywhere]"
        >
          {children}
        </code>
      );
    case "Link":
      return (
        <DocLink key={key} href={String(attributes.href)}>
          {children}
        </DocLink>
      );
    case "AppLink":
      return (
        <a key={key} href={appHref(String(attributes.path))} className="text-link underline-offset-4 hover:underline">
          {children}
        </a>
      );
    case "Var":
      return <Var key={key} name={String(attributes.primary)} />;
    case "Callout":
      return (
        <Callout key={key} tone={attributes.tone as "note" | "warn"} title={attributes.title as string | undefined}>
          {children}
        </Callout>
      );
    case "Tabs":
      return <DocTabs key={key}>{children}</DocTabs>;
    case "Tab":
      return (
        <Tab key={key} label={String(attributes.label)}>
          {children}
        </Tab>
      );
    case "table":
      return (
        <div key={key} className="my-4 overflow-x-auto rounded-lg border">
          <table className="w-full border-collapse">{children}</table>
        </div>
      );
    default: {
      const Element = node.name as "p";
      return (
        <Element key={key} className={ELEMENTS[node.name]}>
          {children.length > 0 ? children : undefined}
        </Element>
      );
    }
  }
}

/** A page's content, compiled at build by `docs/plugin.ts`. */
export function DocsContent({ tree }: { tree: RenderableTreeNode }) {
  return <div className="[&>*:first-child]:mt-0">{render(tree, 0)}</div>;
}
