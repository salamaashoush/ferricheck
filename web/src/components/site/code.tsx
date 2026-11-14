import { Check, Copy } from "lucide-react";
import { useState } from "react";
import type { ReactNode } from "react";
import { cn } from "cn";

export type SiteLanguage = "shell" | "toml" | "typescript" | "yaml" | "json" | "text";

type Rule = [pattern: RegExp, className: string | ((match: RegExpExecArray) => string | undefined)];

const STRING = /"(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'|`(?:[^`\\]|\\.)*`/y;

// The site's pages must not carry the editor's parsers (see `highlight` in
// components/app/code, which loads CodeMirror's languages), so the few
// languages its snippets use are coloured by these rules instead, into the
// same `tok-*` classes.
const RULES: Record<SiteLanguage, Rule[]> = {
  text: [],
  shell: [
    [/#.*/y, "tok-comment"],
    [STRING, "tok-string"],
    [/\$\{?[A-Za-z_][\w]*\}?|\$\(/y, "tok-number"],
    [/--?[A-Za-z][\w-]*/y, "tok-property"],
    [/(?<=^\s*|[|&;]\s*|\$\(\s*)[A-Za-z_][\w.-]*(?==)/my, "tok-property"],
    [/(?<=^\s*|[|&;]\s*|\$\(\s*)[\w./-]+/my, "tok-function"],
  ],
  toml: [
    [/#.*/y, "tok-comment"],
    [STRING, "tok-string"],
    [/^\s*\[\[?[^\]\n]+\]\]?/my, "tok-type"],
    [/[A-Za-z_][\w.-]*(?=\s*=)/y, "tok-property"],
    [/\b(?:true|false|\d+(?:\.\d+)?)\b/y, "tok-number"],
  ],
  yaml: [
    [/#.*/y, "tok-comment"],
    [STRING, "tok-string"],
    [/[A-Za-z_][\w.-]*(?=:(?:\s|$))/my, "tok-property"],
    [/\$\{\{[^}]*\}\}/y, "tok-number"],
  ],
  json: [
    [/"(?:[^"\\\n]|\\.)*"(?=\s*:)/y, "tok-property"],
    [STRING, "tok-string"],
    [/\b(?:true|false|null|-?\d+(?:\.\d+)?)\b/y, "tok-number"],
  ],
  typescript: [
    [/\/\/.*/y, "tok-comment"],
    [STRING, "tok-string"],
    [
      /\b(?:await|async|const|let|import|from|export|function|return|new|if|else|for|of|true|false|null)\b/y,
      (match) => (/^(?:true|false|null)$/.test(match[0]) ? "tok-number" : "tok-keyword"),
    ],
    [/\b\d+(?:\.\d+)?\b/y, "tok-number"],
    [/[A-Za-z_$][\w$]*(?=\()/y, "tok-function"],
    [/(?<=\.)[A-Za-z_$][\w$]*/y, "tok-property"],
  ],
};

function tokens(code: string, language: SiteLanguage): ReactNode[] {
  const rules = RULES[language];
  const out: ReactNode[] = [];
  let plain = "";
  let at = 0;
  scan: while (at < code.length) {
    for (const [pattern, className] of rules) {
      pattern.lastIndex = at;
      const match = pattern.exec(code);
      if (!match || match[0].length === 0) continue;
      const name = typeof className === "string" ? className : className(match);
      if (plain) out.push(plain);
      plain = "";
      out.push(
        <span key={at} className={name}>
          {match[0]}
        </span>,
      );
      at += match[0].length;
      continue scan;
    }
    plain += code[at];
    at += 1;
  }
  if (plain) out.push(plain);
  return out;
}

function CopyCode({ value, label }: { value: string; label: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      aria-label={copied ? "Copied" : label}
      title={copied ? "Copied" : label}
      className="inline-flex size-8 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors duration-(--duration-fast) hover:bg-accent hover:text-foreground"
      onClick={() =>
        void navigator.clipboard.writeText(value).then(() => {
          setCopied(true);
          setTimeout(() => setCopied(false), 1500);
        })
      }
    >
      {copied ? <Check className="size-4" /> : <Copy className="size-4" />}
    </button>
  );
}

/**
 * Code or a terminal command as text, in the app's code styling, with a
 * copy button. `title` names the file or the place it is typed; `prompt`
 * draws a `$` the copy leaves out.
 */
export function SiteCode({
  code,
  language = "text",
  title,
  prompt = false,
  wrap = language === "text" || language === "shell",
  className,
  copyLabel = "Copy",
}: {
  code: string;
  language?: SiteLanguage;
  title?: string;
  prompt?: boolean;
  /** Break long lines instead of scrolling sideways: prose, and a command that must be read whole. */
  wrap?: boolean;
  className?: string;
  copyLabel?: string;
}) {
  return (
    <figure className={cn("group relative min-w-0 overflow-hidden rounded-lg border bg-sunken text-left", className)}>
      {title && (
        <figcaption className="flex h-10 items-center justify-between border-b pr-1 pl-4 font-mono type-label text-faint">
          <span className="truncate">{title}</span>
          <CopyCode value={code} label={copyLabel} />
        </figcaption>
      )}
      <pre
        tabIndex={0}
        className={cn(
          "py-3.5 pl-4 font-mono type-meta leading-[1.375rem] text-foreground",
          wrap ? "break-words whitespace-pre-wrap" : "overflow-x-auto whitespace-pre",
          title ? "pr-4" : "pr-12",
        )}
      >
        {prompt
          ? code.split("\n").map((line, index) => (
              <span key={index} className="block">
                <span aria-hidden="true" className="mr-2 text-faint select-none">
                  {/^\s/.test(line) ? " " : "$"}
                </span>
                {tokens(line, language)}
              </span>
            ))
          : tokens(code, language)}
      </pre>
      {!title && (
        <div className="absolute top-1.5 right-1.5">
          <CopyCode value={code} label={copyLabel} />
        </div>
      )}
    </figure>
  );
}
