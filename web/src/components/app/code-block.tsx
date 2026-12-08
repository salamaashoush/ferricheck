import { Check, Copy } from "lucide-react";
import { useMemo, useState } from "react";
import { cn } from "cn";
import { highlight } from "#/components/app/code/highlight";
import { Button } from "#/components/ui/button";
import type { CodeLanguage } from "#/components/app/code/syntax";

/** Copies `value` and says so for a moment; the one copy control, in a code block or beside an inline value. */
export function CopyButton({
  value,
  label = "Copy",
  className,
}: {
  value: string;
  label?: string;
  className?: string;
}) {
  const [copied, setCopied] = useState(false);
  return (
    <Button
      type="button"
      variant="ghost"
      size="icon-sm"
      aria-label={copied ? "Copied" : label}
      title={copied ? "Copied" : label}
      className={cn("text-muted-foreground", className)}
      onClick={() =>
        void navigator.clipboard.writeText(value).then(() => {
          setCopied(true);
          setTimeout(() => setCopied(false), 1500);
        })
      }
    >
      {copied ? <Check /> : <Copy />}
    </Button>
  );
}

/** Code or a command, with a copy button; scrolls sideways rather than wrapping. */
export function CodeBlock({
  code,
  label = "Copy",
  className,
  wrap = false,
  unbounded = false,
  language = "text",
}: {
  code: string;
  label?: string;
  className?: string;
  /** Break long single values (keys, URLs) instead of scrolling. */
  wrap?: boolean;
  /** Render the full block height without a vertical scroll cap (for documentation). */
  unbounded?: boolean;
  language?: CodeLanguage;
}) {
  const content = useMemo(() => highlight(code, language), [code, language]);
  return (
    <div className={cn("group flex min-w-0 items-start rounded-md border bg-sunken", className)}>
      <pre
        className={cn(
          "min-w-0 flex-1 overflow-auto py-2.5 pr-2 pl-3 font-mono type-meta leading-5",
          !unbounded && "max-h-96",
          wrap ? "break-all whitespace-pre-wrap" : "whitespace-pre",
        )}
      >
        {content}
      </pre>
      <div className="shrink-0 p-1 pl-0">
        <CopyButton value={code} label={label} />
      </div>
    </div>
  );
}
