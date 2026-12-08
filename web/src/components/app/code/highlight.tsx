import { highlightCode } from "@lezer/highlight";
import type { ReactNode } from "react";
import { codeHighlighter, syntaxTree } from "#/components/app/code/syntax";
import type { CodeLanguage } from "#/components/app/code/syntax";

/** Past this size a preview is shown plain: parsing it would stall the page for text nobody reads whole. */
const LIMIT = 200_000;

/**
 * `code` as one array of highlighted spans per line, with the classes the
 * editor uses. The whole text is parsed at once, so a comment or string that
 * spans lines keeps its colour on each. Pure, so it renders on the server.
 */
export function highlightLines(code: string, language: CodeLanguage): ReactNode[][] {
  const tree = code.length > LIMIT ? undefined : syntaxTree(code, language);
  if (!tree) return code.split("\n").map((line) => [line]);
  const lines: ReactNode[][] = [[]];
  let key = 0;
  highlightCode(
    code,
    tree,
    codeHighlighter,
    (text, classes) => {
      const line = lines[lines.length - 1];
      if (!line) return;
      line.push(
        classes ? (
          <span key={key++} className={classes}>
            {text}
          </span>
        ) : (
          text
        ),
      );
    },
    () => {
      lines.push([]);
    },
  );
  return lines;
}

/** `code` as highlighted spans, line breaks kept. */
export function highlight(code: string, language: CodeLanguage): ReactNode {
  if (language === "text") return code;
  return highlightLines(code, language).flatMap((line, i) => (i === 0 ? line : ["\n", ...line]));
}
