import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { CodeBlock } from "#/components/app/code-block";
import { Disclosure } from "#/components/app/disclosure";
import { InlineText } from "#/components/app/docs/inline";
import { DocsContent } from "#/components/app/docs/render";
import { SchemaFields, exampleOf, typeLabel } from "#/components/app/docs/schema";
import { useDocsValues } from "#/components/app/docs/values";
import { Badge } from "#/components/ui/badge";
import type {
  ApiOperation,
  ApiParameter,
  ApiSummary,
  Binary,
  CliArg,
  CliPage,
  CliSummary,
  DocsPage,
  McpTool,
  Schema,
} from "#/docs/shared";
import { commandPath } from "#/docs/shared";

/** A reference block's heading, with the anchor the build checks links against. */
export function RefHeading({ id, children }: { id: string; children: ReactNode }) {
  return (
    <h2 id={id} className="mt-10 mb-3 scroll-mt-20 type-heading first:mt-0">
      <a href={`#${id}`} className="focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none">
        {children}
      </a>
    </h2>
  );
}

/** A written introduction above a generated reference. */
export function Intro({ page }: { page: DocsPage }) {
  return (
    <div className="mb-10">
      <DocsContent tree={page.tree} />
    </div>
  );
}

function ArgRow({ arg }: { arg: CliArg }) {
  const name = arg.long && arg.value ? `${arg.name} <${arg.value}>` : arg.name;
  const facts = [
    arg.short && `-${arg.short}`,
    arg.required && "Required",
    arg.repeated && "Repeatable",
    arg.default && `Default ${arg.default}`,
    arg.env && `Env ${arg.env}`,
  ].filter(Boolean) as string[];
  return (
    <li
      id={`option-${(arg.long ?? arg.value ?? arg.name).toLowerCase().replace(/[^a-z0-9]+/g, "-")}`}
      className="flex scroll-mt-20 flex-col gap-1 border-b px-4 py-3 last:border-b-0"
    >
      <div className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5">
        <code className="font-mono type-meta font-medium">{name}</code>
        {facts.map((fact) => (
          <span key={fact} className="font-mono type-meta text-faint">
            {fact}
          </span>
        ))}
      </div>
      {arg.help && (
        <p className="max-w-[72ch] type-prose text-muted-foreground">
          <InlineText text={arg.help} />
        </p>
      )}
      {arg.values.length > 0 && (
        <ul className="mt-1 flex max-w-[72ch] flex-col gap-1 type-meta text-muted-foreground">
          {arg.values.map((value) => (
            <li key={value.name}>
              <code className="font-mono text-foreground">{value.name}</code>
              {value.help && (
                <>
                  : <InlineText text={value.help} />
                </>
              )}
            </li>
          ))}
        </ul>
      )}
    </li>
  );
}

export function ArgList({ args }: { args: CliArg[] }) {
  return (
    <ul className="rounded-lg border">
      {args.map((arg) => (
        <ArgRow key={arg.name} arg={arg} />
      ))}
    </ul>
  );
}

/** A binary's commands as a list: each one's name, a link to its page, and what it does. */
export function CommandList({ binary, commands }: { binary: Binary; commands: CliSummary[] }) {
  return (
    <ul className="rounded-lg border">
      {commands.map((command) => (
        <li
          key={command.path.join(" ")}
          className="flex flex-wrap items-baseline gap-x-4 gap-y-1 border-b px-4 py-3 last:border-b-0"
        >
          <Link
            to={commandPath(binary, command) as "/docs"}
            className="font-mono type-meta font-medium text-link hover:underline"
          >
            {binary.name} {command.path.join(" ")}
          </Link>
          <span className="min-w-0 flex-1 basis-80 type-prose text-muted-foreground">
            <InlineText text={command.about ?? ""} />
          </span>
        </li>
      ))}
    </ul>
  );
}

/** One command's page: usage, options and subcommands, examples beside. */
export function CliCommandView({ command }: { command: CliPage }) {
  return (
    <>
      <RefHeading id="usage">Usage</RefHeading>
      <CodeBlock code={command.usage} language="shell" label="Copy usage" unbounded />
      {command.longAbout && command.longAbout !== command.about && (
        <div className="mt-4 flex flex-col gap-3">
          {command.longAbout.split("\n\n").map((paragraph) => (
            <p key={paragraph} className="max-w-[72ch] type-prose">
              <InlineText text={paragraph} />
            </p>
          ))}
        </div>
      )}
      {command.args.length > 0 && (
        <>
          <RefHeading id="options">Options</RefHeading>
          <ArgList args={command.args} />
        </>
      )}
      {command.connection && (
        <p className="mt-3 max-w-[72ch] type-meta text-muted-foreground">
          It also takes the{" "}
          <Link to="/docs/cli" hash="connection-options" className="text-link hover:underline">
            connection options
          </Link>
          , which say which server, organization and credentials to use.
        </p>
      )}
      {command.subcommands.length > 0 && (
        <>
          <RefHeading id="commands">Commands</RefHeading>
          <CommandList binary={command.binary} commands={command.subcommands} />
        </>
      )}
    </>
  );
}

export function CliExamples({ command }: { command: CliPage }) {
  if (!command.examples.length) return null;
  return (
    <section aria-labelledby="examples">
      <h2 id="examples" className="mb-3 scroll-mt-20 type-heading">
        Examples
      </h2>
      <CodeBlock code={command.examples.join("\n")} language="shell" label="Copy examples" unbounded />
    </section>
  );
}

function MethodBadge({ method }: { method: string }) {
  return (
    <Badge variant="outline" className="font-mono">
      {method}
    </Badge>
  );
}

/** Operations as a list: method, title linking to its page, and path. */
export function OperationList({ operations }: { operations: ApiSummary[] }) {
  return (
    <ul className="rounded-lg border">
      {operations.map((op) => (
        <li key={op.id} className="flex flex-wrap items-center gap-x-3 gap-y-1 border-b px-4 py-2.5 last:border-b-0">
          <span className="w-16 shrink-0">
            <MethodBadge method={op.method} />
          </span>
          <Link
            to="/docs/api/$tag/$operation"
            params={{ tag: op.tag, operation: op.slug }}
            className="font-medium text-link hover:underline"
          >
            {op.title}
          </Link>
          <code className="min-w-0 truncate font-mono type-meta text-faint">{op.path}</code>
        </li>
      ))}
    </ul>
  );
}

function ParameterList({ parameters, defs }: { parameters: ApiParameter[]; defs: Record<string, Schema> }) {
  return (
    <ul className="rounded-lg border px-4">
      {parameters.map((parameter) => (
        <li key={`${parameter.in}-${parameter.name}`} className="flex flex-col gap-1 border-b py-3 last:border-b-0">
          <div className="flex flex-wrap items-baseline gap-x-2">
            <code className="font-mono type-meta font-medium">{parameter.name}</code>
            <span className="font-mono type-meta text-faint">
              {parameter.schema ? typeLabel(parameter.schema, defs) : "string"}
            </span>
            <span className="type-meta text-faint">in {parameter.in}</span>
            {parameter.required && <span className="type-meta text-muted-foreground">Required</span>}
          </div>
          {parameter.description && (
            <p className="max-w-[72ch] type-prose text-muted-foreground">
              <InlineText text={parameter.description} />
            </p>
          )}
        </li>
      ))}
    </ul>
  );
}

/** One operation: what it needs, its parameters, its body and its responses. */
export function ApiOperationView({ operation }: { operation: ApiOperation }) {
  return (
    <>
      {operation.description && (
        <div className="mb-6 flex flex-col gap-3">
          {operation.description.split("\n\n").map((paragraph) => (
            <p key={paragraph} className="max-w-[72ch] type-prose">
              <InlineText text={paragraph} />
            </p>
          ))}
        </div>
      )}
      <p className="max-w-[72ch] type-prose text-muted-foreground">
        {operation.scope ? (
          <>
            An API key needs the <code className="font-mono type-meta text-foreground">{operation.scope}</code> scope; a
            signed-in person needs the role it implies.
          </>
        ) : operation.public ? (
          "Needs no credentials."
        ) : (
          "Any API key of the organization may call it."
        )}
      </p>
      {operation.parameters.length > 0 && (
        <>
          <RefHeading id="parameters">Parameters</RefHeading>
          <ParameterList parameters={operation.parameters} defs={operation.defs} />
        </>
      )}
      {operation.body && (
        <>
          <RefHeading id="request-body">Request body</RefHeading>
          <p className="mb-3 max-w-[72ch] type-meta text-muted-foreground">
            <code className="font-mono">{operation.body.contentType}</code>
            {operation.body.required ? ", required" : ", optional"}.
          </p>
          <div className="rounded-lg border px-4">
            <SchemaFields schema={operation.body.schema} defs={operation.defs} />
          </div>
        </>
      )}
      <RefHeading id="responses">Responses</RefHeading>
      <ul className="flex flex-col gap-3">
        {operation.responses.map((response) => (
          <li key={response.status} className="rounded-lg border">
            <div className="flex flex-wrap items-baseline gap-x-3 px-4 py-3">
              <code className="font-mono type-meta font-medium">{response.status}</code>
              <span className="type-prose text-muted-foreground">
                <InlineText text={response.description || (response.status.startsWith("2") ? "Success." : "")} />
              </span>
            </div>
            {response.schema && (
              <div className="border-t px-4 py-3">
                <Disclosure label={`Show the ${typeLabel(response.schema, operation.defs)} it answers`}>
                  <div className="rounded-md border px-4">
                    <SchemaFields schema={response.schema} defs={operation.defs} />
                  </div>
                </Disclosure>
              </div>
            )}
          </li>
        ))}
      </ul>
    </>
  );
}

/** A curl request for the operation, with this install's address and the reader's organization and project. */
export function ApiExample({ operation }: { operation: ApiOperation }) {
  const values = useDocsValues();
  const url = operation.path
    .replace("{org}", values.org)
    .replace("{project}", values.project)
    .replace(/\{([^}]+)\}/g, (_, name: string) => `{${name}}`);
  const query = operation.parameters
    .filter((parameter) => parameter.in === "query" && parameter.required)
    .map((parameter) => `${parameter.name}=…`)
    .join("&");
  const lines = [
    `curl${operation.method === "GET" ? "" : ` -X ${operation.method}`} "${values.origin}${url}${query ? `?${query}` : ""}"`,
    ...(operation.public ? [] : ['  -H "Authorization: Bearer $FERRICHECK_API_KEY"']),
  ];
  if (operation.body?.contentType === "application/json") {
    const body = JSON.stringify(exampleOf(operation.body.schema, operation.defs), null, 2);
    lines.push('  -H "Content-Type: application/json"', `  -d '${body.replace(/\n/g, "\n  ")}'`);
  }
  const success = operation.responses.find((response) => response.status.startsWith("2") && response.schema);
  return (
    <div className="flex flex-col gap-6">
      <section aria-labelledby="request">
        <h2 id="request" className="mb-3 type-heading">
          Request
        </h2>
        <CodeBlock code={lines.join(" \\\n")} language="shell" label="Copy request" unbounded />
      </section>
      {success?.schema && success.contentType === "application/json" && (
        <section aria-labelledby="response">
          <h2 id="response" className="mb-3 type-heading">
            Response
          </h2>
          <CodeBlock
            code={JSON.stringify(exampleOf(success.schema, operation.defs), null, 2)}
            language="json"
            label="Copy response"
            unbounded
          />
        </section>
      )}
    </div>
  );
}

function Traits({ tool }: { tool: McpTool }) {
  const traits = tool.readOnly
    ? ["Reads only"]
    : ["Changes things", ...(tool.destructive ? ["Destructive"] : []), ...(tool.idempotent ? ["Safe to repeat"] : [])];
  return (
    <>
      {traits.map((trait) => (
        <span key={trait} className="type-meta text-faint">
          {trait}
        </span>
      ))}
    </>
  );
}

/** The anchor of a group of tools on the MCP page. */
export function toolGroupId(group: string): string {
  return `tools-${group.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`;
}

/** Every tool, grouped by the area of the API operation it calls. */
export function McpTools({ tools }: { tools: McpTool[] }) {
  const groups = [...new Set(tools.map((tool) => tool.tagTitle))];
  return (
    <>
      {groups.map((group) => (
        <section key={group} aria-label={group}>
          <RefHeading id={toolGroupId(group)}>{group}</RefHeading>
          <ul className="rounded-lg border">
            {tools
              .filter((tool) => tool.tagTitle === group)
              .map((tool) => (
                <li
                  key={tool.name}
                  id={tool.name}
                  className="flex scroll-mt-20 flex-col gap-2 border-b px-4 py-4 last:border-b-0"
                >
                  <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1">
                    <a href={`#${tool.name}`} className="font-mono type-meta font-medium hover:underline">
                      {tool.name}
                    </a>
                    <Traits tool={tool} />
                    {tool.scope && <span className="font-mono type-meta text-faint">{tool.scope}</span>}
                    {tool.operation && (
                      <Link to={tool.operation as "/docs"} className="ml-auto type-meta text-link hover:underline">
                        API operation
                      </Link>
                    )}
                  </div>
                  {tool.description && (
                    <p className="max-w-[72ch] type-prose text-muted-foreground">
                      <InlineText text={tool.description} />
                    </p>
                  )}
                  {tool.arguments.length > 0 && (
                    <Disclosure
                      label={`Show ${tool.arguments.length} ${tool.arguments.length === 1 ? "argument" : "arguments"}`}
                    >
                      <ul className="rounded-md border px-4">
                        {tool.arguments.map((arg) => (
                          <li key={arg.name} className="flex flex-col gap-1 border-b py-2.5 last:border-b-0">
                            <div className="flex flex-wrap items-baseline gap-x-2">
                              <code className="font-mono type-meta font-medium">{arg.name}</code>
                              <span className="font-mono type-meta text-faint">{arg.type}</span>
                              {arg.required && <span className="type-meta text-muted-foreground">Required</span>}
                            </div>
                            {arg.description && (
                              <p className="max-w-[72ch] type-prose text-muted-foreground">
                                <InlineText text={arg.description} />
                              </p>
                            )}
                          </li>
                        ))}
                      </ul>
                    </Disclosure>
                  )}
                </li>
              ))}
          </ul>
        </section>
      ))}
    </>
  );
}
