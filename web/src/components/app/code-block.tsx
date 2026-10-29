import { Check, Copy } from "lucide-react";
import { useMemo, useState } from "react";
import { cn } from "cn";
import { highlight } from "#/components/app/code/highlight";
import type { CodeLanguage } from "#/components/app/code/languages";
import { Button } from "#/components/ui/button";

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
  language = "text",
}: {
  code: string;
  label?: string;
  className?: string;
  /** Break long single values (keys, URLs) instead of scrolling. */
  wrap?: boolean;
  language?: CodeLanguage;
}) {
  const content = useMemo(() => highlight(code, language), [code, language]);
  return (
    <div className={cn("group relative min-w-0 rounded-md border bg-sunken", className)}>
      <pre
        className={cn(
          "max-h-96 overflow-auto py-2.5 pr-11 pl-3 font-mono type-meta leading-5",
          wrap ? "break-all whitespace-pre-wrap" : "whitespace-pre",
        )}
      >
        {content}
      </pre>
      <CopyButton value={code} label={label} className="absolute top-1 right-1" />
    </div>
  );
}
