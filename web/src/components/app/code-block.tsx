import { Check, Copy } from "lucide-react";
import { useMemo, useState } from "react";
import { cn } from "cn";
import { highlight } from "#/components/app/code/highlight";
import type { CodeLanguage } from "#/components/app/code/languages";
import { Button } from "#/components/ui/button";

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
  const [copied, setCopied] = useState(false);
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
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label={copied ? "Copied" : label}
        className="absolute top-1 right-1 text-muted-foreground"
        onClick={() =>
          void navigator.clipboard.writeText(code).then(() => {
            setCopied(true);
            setTimeout(() => setCopied(false), 1500);
          })
        }
      >
        {copied ? <Check /> : <Copy />}
      </Button>
    </div>
  );
}
