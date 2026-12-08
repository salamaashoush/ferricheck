import { Fragment } from "react";

/**
 * Text from a doc comment or a CLI help, whose `code` spans are the only
 * Markdown it carries: each span renders as code, the rest as text.
 */
export function InlineText({ text }: { text: string }) {
  const parts = text.split("`");
  return (
    <>
      {parts.map((part, i) =>
        i % 2 === 1 && i < parts.length - 1 ? (
          <code
            key={i}
            className="rounded-sm bg-muted px-1 font-mono type-meta break-words text-foreground [overflow-wrap:anywhere]"
          >
            {part}
          </code>
        ) : (
          <Fragment key={i}>{i % 2 === 1 ? `\`${part}` : part}</Fragment>
        ),
      )}
    </>
  );
}
