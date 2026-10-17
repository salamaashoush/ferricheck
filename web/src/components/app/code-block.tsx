import { Check, Copy } from "lucide-react";
import { useState } from "react";
import { cn } from "cn";
import { Button } from "#/components/ui/button";

/** Code or a command, with a copy button; scrolls sideways rather than wrapping. */
export function CodeBlock({
  code,
  label = "Copy",
  className,
  wrap = false,
}: {
  code: string;
  label?: string;
  className?: string;
  /** Break long single values (keys, URLs) instead of scrolling. */
  wrap?: boolean;
}) {
  const [copied, setCopied] = useState(false);
  return (
    <div className={cn("group relative min-w-0 rounded-md border bg-sunken", className)}>
      <pre
        className={cn(
          "max-h-96 overflow-auto py-2.5 pr-11 pl-3 font-mono type-meta leading-5",
          wrap ? "break-all whitespace-pre-wrap" : "whitespace-pre",
        )}
      >
        {code}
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
